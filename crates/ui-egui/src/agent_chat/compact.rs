//! Keep API chat requests under the model's context window before they are sent.
//!
//! Token estimate: character count / 2.5 until the first server `prompt_tokens` calibrates a
//! running chars-per-token ratio. Base64 image payloads in tool results are counted separately
//! at ~4 chars/token (vision APIs burn far more than plain text). Every request counts the
//! system note, the tools JSON, and every message (including tool-call arguments). Budget =
//! learned window − max output − 15%. Trim order: replace images in older tool results → stub
//! old tool results → truncate oversized results (including recent) → fold old turns → drop
//! oldest turns → hard-truncate while keeping system, latest user, and the latest tool
//! call/result pair. Overflow retries target 60%/40%/25% of the *overflowing request's*
//! estimated tokens (capped by the window budget).

use serde_json::{Value, json};

/// Default context window for local flash-next / gtrpro-style endpoints.
pub const DEFAULT_CONTEXT_WINDOW: u64 = 131_072;
/// Fewest tokens we accept as a configured window (2048 so QA can force a small limit
/// against a real server without building a 131k chat).
pub const MIN_CONTEXT_WINDOW: u64 = 2_048;
/// Most tokens we accept as a configured window.
pub const MAX_CONTEXT_WINDOW: u64 = 1_048_576;
/// Env var QA uses to force a small effective context window (tokens), e.g. `2048`.
pub const QA_CONTEXT_LIMIT_ENV: &str = "SOLIDCRAFT_ASSISTANT_CONTEXT_LIMIT";
/// Tokens reserved for the model's answer (matches Anthropic `max_tokens` in the API client).
pub const MAX_OUTPUT_TOKENS: u64 = 8_192;
/// How many newest turns keep full tool results when stubbing older ones.
pub const KEEP_RECENT_TURNS: usize = 2;
/// Conservative chars-per-token until the first calibration (chars / 2.5).
pub const DEFAULT_CHARS_PER_TOKEN: f64 = 2.5;
/// Vision / base64 image payloads: denser than text (~1 token per 4 base64 chars).
pub const IMAGE_CHARS_PER_TOKEN: f64 = 4.0;
/// Soft cap for a single tool result body (characters) before head/tail truncation.
pub const MAX_TOOL_RESULT_CHARS: usize = 4_000;
/// How many characters of head and of tail to keep when truncating an oversized tool result.
pub const TOOL_RESULT_KEEP_EACH: usize = 1_500;
/// Overflow retry budgets as fractions of the overflowing request's estimated tokens (attempt 1, 2, 3).
pub const OVERFLOW_RETRY_BUDGET_FRACTIONS: [f64; 3] = [0.60, 0.40, 0.25];
/// Extra margin below the hard context limit for each overflow retry budget (percent).
pub const RETRY_LIMIT_SAFETY_PERCENT: u64 = 5;
/// Placeholder left when an older tool-result image is stripped to free context.
pub const IMAGE_REMOVED_PLACEHOLDER: &str = "[image removed to free context]";
/// Note prepended when the latest user message is truncated from the front to fit the budget.
pub const USER_TRUNCATED_PREFIX: &str = "[Earlier part of this message trimmed to fit context]\n";
/// User message inserted when compaction would otherwise leave no user query.
pub const SYNTHETIC_USER_AFTER_COMPACT: &str =
    "[Continued after compaction] Please continue the current task with the tool results below.";
/// Safety margin taken off the usable window (percent).
const BUDGET_SAFETY_PERCENT: u64 = 15;
/// Extra estimate margin on top of the calibrated (or default) chars-per-token (percent).
const ESTIMATE_MARGIN_PERCENT: u64 = 10;
/// When the estimate is within this percent of the hard limit, switch to a denser chars/token
/// (matches the mock server's `bytes/2` counting more closely so we do not under-send).
const NEAR_LIMIT_PERCENT: u64 = 10;
/// Conservative chars-per-token used near the hard limit (ASCII ≈ bytes/2).
const CONSERVATIVE_CHARS_PER_TOKEN: f64 = 2.0;

/// Running estimate state: chars-per-token ratio and the best-known context limit.
#[derive(Clone, Debug)]
pub struct EstimateState {
    /// Characters per token; starts at [`DEFAULT_CHARS_PER_TOKEN`], then tracks the server.
    pub chars_per_token: f64,
    /// Best-known hard context limit (tokens).
    pub learned_window: u64,
    /// Samples used to refine `chars_per_token`.
    pub samples: u32,
}

impl Default for EstimateState {
    fn default() -> Self {
        Self {
            chars_per_token: DEFAULT_CHARS_PER_TOKEN,
            learned_window: DEFAULT_CONTEXT_WINDOW,
            samples: 0,
        }
    }
}

impl EstimateState {
    /// Seed from the configured preference (0 → default), honouring the QA env override.
    pub fn from_config(raw_window: u64) -> Self {
        Self {
            chars_per_token: DEFAULT_CHARS_PER_TOKEN,
            learned_window: effective_context_window(raw_window),
            samples: 0,
        }
    }

    /// Fold in a successful response's `prompt_tokens` against the characters we estimated from.
    pub fn calibrate(&mut self, request_chars: usize, prompt_tokens: u64) {
        if prompt_tokens == 0 || request_chars == 0 {
            return;
        }
        let observed = (request_chars as f64) / (prompt_tokens as f64);
        // Ignore absurd outliers (e.g. cache hits that report tiny prompt_tokens).
        if !(0.5..=16.0).contains(&observed) {
            return;
        }
        if self.samples == 0 {
            self.chars_per_token = observed;
        } else {
            // Exponential moving average: favour recent reality.
            self.chars_per_token = self.chars_per_token * 0.7 + observed * 0.3;
        }
        self.samples = self.samples.saturating_add(1);
    }

    /// Tighten the learned window from an overflow message and/or `/props` n_ctx.
    /// A QA env override always wins as the ceiling (and floor when set).
    pub fn learn_limit(&mut self, from_error: Option<u64>, from_props: Option<u64>, configured: u64) {
        let configured = effective_context_window(configured);
        let mut best = configured;
        for candidate in [from_error, from_props, Some(self.learned_window)] {
            if let Some(n) = candidate.filter(|n| *n >= MIN_CONTEXT_WINDOW) {
                best = best.min(context_window(n));
            }
        }
        // Never raise above a QA force-limit.
        best = best.min(configured);
        self.learned_window = best;
    }

    /// Prompt budget for the next request (window − output − 15%).
    /// `overflow_attempt` 0 = full budget; 1..=3 = 60% / 40% / 25% of that *window* budget
    /// (used only for pre-send compaction). Overflow *retries* use [`Self::retry_budget`].
    pub fn prompt_budget(&self, overflow_attempt: u32) -> u64 {
        let base = token_budget(self.learned_window, MAX_OUTPUT_TOKENS);
        if overflow_attempt == 0 {
            return base;
        }
        let idx = (overflow_attempt as usize - 1).min(OVERFLOW_RETRY_BUDGET_FRACTIONS.len() - 1);
        ((base as f64) * OVERFLOW_RETRY_BUDGET_FRACTIONS[idx]).floor() as u64
    }

    /// Overflow-retry budget: `fraction` of the overflowing request's estimated tokens,
    /// capped by the normal window budget and by ~95% of the hard context limit so a retry
    /// never aims at or above the server's reject threshold.
    pub fn retry_budget(&self, overflowing_tokens: u64, attempt: u32) -> u64 {
        let window = self.prompt_budget(0);
        let hard_cap = self
            .learned_window
            .saturating_mul(100u64.saturating_sub(RETRY_LIMIT_SAFETY_PERCENT))
            / 100;
        let cap = window.min(hard_cap).max(1);
        if attempt == 0 || overflowing_tokens == 0 {
            return cap;
        }
        let idx = (attempt as usize - 1).min(OVERFLOW_RETRY_BUDGET_FRACTIONS.len() - 1);
        let sized = ((overflowing_tokens as f64) * OVERFLOW_RETRY_BUDGET_FRACTIONS[idx]).floor() as u64;
        sized.min(cap).max(256.min(cap))
    }
}

/// A configured context window in range; `0` means the default.
pub fn context_window(raw: u64) -> u64 {
    if raw == 0 {
        return DEFAULT_CONTEXT_WINDOW;
    }
    raw.clamp(MIN_CONTEXT_WINDOW, MAX_CONTEXT_WINDOW)
}

/// Effective context window for a session: optional QA env override, else the configured value.
/// `SOLIDCRAFT_ASSISTANT_CONTEXT_LIMIT=2048` forces a small limit against a real server for QA.
pub fn effective_context_window(configured: u64) -> u64 {
    #[cfg(not(target_arch = "wasm32"))]
    if let Ok(raw) = std::env::var(QA_CONTEXT_LIMIT_ENV) {
        let trimmed = raw.trim();
        if !trimmed.is_empty()
            && let Ok(n) = trimmed.parse::<u64>()
            && n > 0
        {
            return context_window(n);
        }
    }
    context_window(configured)
}

/// How many prompt tokens may go out: window − reserved output − 15% safety.
/// Output reservation is capped at a quarter of the window so small limits (e.g. 8k QA
/// mocks) still leave a usable prompt budget.
pub fn token_budget(context_window: u64, max_output: u64) -> u64 {
    let quarter = context_window.saturating_div(4).max(256);
    let reserved = max_output.min(quarter).min(context_window.saturating_sub(1));
    let usable = context_window.max(1).saturating_sub(reserved);
    usable.saturating_sub(usable.saturating_mul(BUDGET_SAFETY_PERCENT) / 100)
}

/// Estimate tokens from a character count using `chars_per_token`, plus margin.
pub fn estimate_tokens_with(chars: usize, chars_per_token: f64) -> u64 {
    if chars == 0 {
        return 0;
    }
    let cpt = if chars_per_token.is_finite() && chars_per_token > 0.1 { chars_per_token } else { DEFAULT_CHARS_PER_TOKEN };
    let base = ((chars as f64) / cpt).ceil() as u64;
    base.saturating_add(base.saturating_mul(ESTIMATE_MARGIN_PERCENT) / 100).max(1)
}

/// Legacy helper: chars / 2.5 with margin (the conservative default before calibration).
pub fn estimate_tokens(chars: usize) -> u64 {
    estimate_tokens_with(chars, DEFAULT_CHARS_PER_TOKEN)
}

/// Character count for everything that goes on the wire: system, tools JSON, history.
pub fn request_char_count(system: &str, tools: Option<&Value>, history: &[Value]) -> usize {
    let mut chars = system.chars().count();
    if let Some(tools) = tools {
        chars = chars.saturating_add(tools.to_string().chars().count());
    }
    for message in history {
        chars = chars.saturating_add(message.to_string().chars().count());
    }
    // Role wrappers / separators the serializer adds.
    chars = chars.saturating_add(32usize.saturating_mul(history.len().saturating_add(1)));
    chars
}

/// Base64 payload length (characters) of *image* parts in history, including `tool_images`.
/// PDFs / file parts are ignored here (they have their own media-byte budget).
pub fn image_base64_chars(history: &[Value]) -> usize {
    history.iter().map(image_base64_in_message).sum()
}

/// Base64 payload length of PDF / file / document parts. Counted out of the context-window
/// estimate: [`crate::agent_chat::api_client`] already caps them with `MAX_REQUEST_MEDIA`, and
/// treating megabytes of base64 as text tokens would preemptively fold the chat and erase the
/// dropped-document notes that media trimming just wrote.
pub fn document_base64_chars(history: &[Value]) -> usize {
    history.iter().map(document_base64_in_message).sum()
}

fn document_base64_in_message(message: &Value) -> usize {
    match message.get("content") {
        Some(Value::Array(blocks)) => blocks.iter().map(document_part_base64_len).sum(),
        _ => 0,
    }
}

fn document_part_base64_len(part: &Value) -> usize {
    let kind = part.get("type").and_then(Value::as_str).unwrap_or("");
    match kind {
        // OpenAI Chat Completions file part: `{ type: "file", file: { file_data: "data:...;base64,..." } }`.
        "file" => part
            .pointer("/file/file_data")
            .and_then(Value::as_str)
            .map(document_data_uri_payload_len)
            .unwrap_or(0),
        // Anthropic document block: `{ type: "document", source: { type: "base64", data } }`.
        "document" => part.pointer("/source/data").and_then(Value::as_str).map(str::len).unwrap_or(0),
        _ => 0,
    }
}

fn document_data_uri_payload_len(s: &str) -> usize {
    let Some(rest) = s.strip_prefix("data:") else {
        return s.len();
    };
    rest.split_once(";base64,").map(|(_, data)| data.len()).unwrap_or(0)
}

fn image_base64_in_message(message: &Value) -> usize {
    let mut n = 0usize;
    if let Some(images) = message.get("tool_images").and_then(Value::as_array) {
        n = n.saturating_add(images.iter().map(image_part_base64_len).sum());
    }
    if let Some(content) = message.get("content") {
        n = n.saturating_add(image_base64_in_content(content));
    }
    n
}

fn image_base64_in_content(content: &Value) -> usize {
    match content {
        Value::Array(blocks) => blocks
            .iter()
            .map(|block| {
                let mut n = image_part_base64_len(block);
                // Anthropic tool_result content may nest image blocks.
                if block.get("type").and_then(Value::as_str) == Some("tool_result")
                    && let Some(inner) = block.get("content")
                {
                    n = n.saturating_add(image_base64_in_content(inner));
                }
                n
            })
            .sum(),
        _ => 0,
    }
}

fn image_part_base64_len(part: &Value) -> usize {
    let kind = part.get("type").and_then(Value::as_str).unwrap_or("");
    // OpenAI Chat Completions / Responses image parts.
    if matches!(kind, "image_url" | "input_image") || part.get("image_url").is_some() {
        let url = part
            .pointer("/image_url/url")
            .and_then(Value::as_str)
            .or_else(|| part.get("image_url").and_then(Value::as_str))
            .or_else(|| part.get("url").and_then(Value::as_str));
        if let Some(url) = url {
            return image_data_uri_payload_len(url);
        }
    }
    // Anthropic image block: { type: "image", source: { type: "base64", data } }.
    if kind == "image" {
        if let Some(data) = part.pointer("/source/data").and_then(Value::as_str) {
            return data.len();
        }
        if let Some(url) = part.pointer("/source/url").and_then(Value::as_str) {
            return image_data_uri_payload_len(url);
        }
    }
    0
}

fn image_data_uri_payload_len(s: &str) -> usize {
    let Some(rest) = s.strip_prefix("data:") else {
        return 0;
    };
    let Some((meta, data)) = rest.split_once(";base64,") else {
        return 0;
    };
    // Only image/* data URIs — not application/pdf file payloads.
    if meta.starts_with("image/") {
        data.len()
    } else {
        0
    }
}

/// Estimate tokens for system + tools + history with the running ratio.
/// Image base64 is estimated at [`IMAGE_CHARS_PER_TOKEN`] so vision payloads are not undercounted.
/// PDF / file base64 is omitted (see [`document_base64_chars`]): the media-byte budget owns it.
/// When the normal estimate (or a denser `chars/2` estimate) sits within 10% of the hard limit,
/// the denser estimate wins so overflow mocks that use `bytes/2` are not under-counted.
pub fn estimate_request_tokens(system: &str, tools: Option<&Value>, history: &[Value], state: &EstimateState) -> u64 {
    let total_chars = request_char_count(system, tools, history);
    let image_chars = image_base64_chars(history).min(total_chars);
    let doc_chars = document_base64_chars(history).min(total_chars.saturating_sub(image_chars));
    let text_chars = total_chars.saturating_sub(image_chars).saturating_sub(doc_chars);
    let text_tokens = estimate_tokens_with(text_chars, state.chars_per_token);
    let image_tokens = estimate_tokens_with(image_chars, IMAGE_CHARS_PER_TOKEN);
    let normal = text_tokens.saturating_add(image_tokens);
    let limit = state.learned_window.max(1);
    let near = |tokens: u64| tokens.saturating_mul(100) >= limit.saturating_mul(100 - NEAR_LIMIT_PERCENT);
    if near(normal) {
        let dense_cpt = state.chars_per_token.min(CONSERVATIVE_CHARS_PER_TOKEN);
        let dense_text = estimate_tokens_with(text_chars, dense_cpt);
        return dense_text.saturating_add(image_tokens).max(normal);
    }
    // Preemptive: if a denser count would already be near the limit, use it now.
    let dense_text = estimate_tokens_with(text_chars, CONSERVATIVE_CHARS_PER_TOKEN);
    let dense = dense_text.saturating_add(image_tokens);
    if near(dense) {
        return dense.max(normal);
    }
    normal
}

/// True when history is only the latest user turn (no tool results / assistant turns left).
pub fn is_minimum_history(history: &[Value]) -> bool {
    let users = history.iter().filter(|m| starts_a_turn(m)).count();
    let non_user = history.iter().filter(|m| !starts_a_turn(m)).count();
    users <= 1 && non_user == 0
}

/// Drop the synthetic `[Continued after compaction]` wrapper when the request is already at its
/// minimum (system + latest user only), so the final retry is not inflated by that note.
pub fn drop_synthetic_continued_if_minimum(history: &mut Vec<Value>) -> bool {
    if !is_minimum_history(history) {
        return false;
    }
    let Some(msg) = history.iter_mut().find(|m| starts_a_turn(m)) else {
        return false;
    };
    let Some(text) = msg.get("content").and_then(Value::as_str).map(str::to_owned) else {
        return false;
    };
    let trimmed = text
        .strip_prefix(SYNTHETIC_USER_AFTER_COMPACT)
        .or_else(|| {
            text.strip_prefix("[Continued after compaction]")
                .map(|s| s.trim_start_matches([' ', '\n']))
        })
        .map(str::trim_start);
    let Some(rest) = trimmed.filter(|s| !s.is_empty() && *s != text.as_str()) else {
        // Also strip a "Current task: " line left by emergency_shrink.
        if let Some(task) = text
            .lines()
            .find_map(|l| l.strip_prefix("Current task: "))
            .filter(|s| !s.is_empty())
        {
            msg["content"] = Value::String(task.to_owned());
            return true;
        }
        return false;
    };
    let cleaned = rest
        .strip_prefix("Current task:")
        .map(str::trim_start)
        .unwrap_or(rest);
    if cleaned.is_empty() || cleaned == text {
        return false;
    }
    msg["content"] = Value::String(cleaned.to_owned());
    true
}

/// Parse `N` from overflow text like `prompt exceeds the 131072-token context`.
pub fn parse_overflow_limit(error: &str) -> Option<u64> {
    let lower = error.to_lowercase();
    // "exceeds the N-token" / "exceeds the N token"
    for needle in ["exceeds the ", "exceed context of ", "maximum context length is ", "context length of ", "context window of "] {
        if let Some(rest) = lower.split(needle).nth(1) {
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(n) = digits.parse::<u64>()
                && n >= MIN_CONTEXT_WINDOW
            {
                return Some(n);
            }
        }
    }
    // "X tokens > Y maximum" / "X + Y > Z"
    if let Some(rest) = lower.split('>').nth(1) {
        let digits: String = rest.chars().skip_while(|c| !c.is_ascii_digit()).take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(n) = digits.parse::<u64>()
            && n >= MIN_CONTEXT_WINDOW
        {
            return Some(n);
        }
    }
    None
}

/// Read `default_generation_settings.n_ctx` (or `n_ctx`) from a llama.cpp-style `/props` body.
pub fn n_ctx_from_props(body: &Value) -> Option<u64> {
    body.pointer("/default_generation_settings/n_ctx")
        .or_else(|| body.get("n_ctx"))
        .or_else(|| body.pointer("/default_generation_settings/n_keep"))
        .and_then(Value::as_u64)
        .filter(|n| *n >= MIN_CONTEXT_WINDOW)
}

/// Origin for `/props`: strip a trailing `/v1` (or `/v1/...`) from an OpenAI-style base URL.
pub fn props_url(base_url: &str) -> String {
    let base = base_url.trim_end_matches('/');
    let lower = base.to_ascii_lowercase();
    let root = if let Some(i) = lower.rfind("/v1") {
        &base[..i]
    } else {
        base
    };
    format!("{}/props", root.trim_end_matches('/'))
}

/// Whether a history message starts a user turn (not only tool results).
pub fn starts_a_turn(message: &Value) -> bool {
    message.get("role").and_then(Value::as_str) == Some("user")
        && !message.get("content").and_then(Value::as_array).is_some_and(|blocks| blocks.iter().any(|b| b.get("type").and_then(Value::as_str) == Some("tool_result")))
}

/// Indices where each turn begins, plus `history.len()` as a sentinel.
fn turn_bounds(history: &[Value]) -> Vec<usize> {
    let mut bounds: Vec<usize> = history.iter().enumerate().filter(|(_, m)| starts_a_turn(m)).map(|(i, _)| i).collect();
    if bounds.first() != Some(&0) && !history.is_empty() {
        bounds.insert(0, 0);
    }
    bounds.push(history.len());
    bounds
}

fn stub_for_tool(name: &str, chars: usize) -> String {
    let tool = if name.is_empty() { "tool" } else { name };
    format!("[tool output trimmed: {tool} ok, {chars} chars]")
}

fn truncate_tool_body(text: &str, max_chars: usize) -> String {
    let total = text.chars().count();
    if total <= max_chars {
        return text.to_string();
    }
    let keep = TOOL_RESULT_KEEP_EACH.min(max_chars / 2).max(64);
    let head: String = text.chars().take(keep).collect();
    let tail: String = text.chars().skip(total.saturating_sub(keep)).collect();
    format!("{head}\n…[truncated {total} chars; kept head+tail]…\n{tail}")
}

fn tool_name_for_call(history: &[Value], call_id: &str) -> String {
    for message in history.iter().rev() {
        if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
            for call in calls {
                if call.get("id").and_then(Value::as_str) == Some(call_id) {
                    return call.pointer("/function/name").and_then(Value::as_str).unwrap_or("tool").to_string();
                }
            }
        }
        if let Some(blocks) = message.get("content").and_then(Value::as_array) {
            for block in blocks {
                if block.get("type").and_then(Value::as_str) == Some("tool_use") && block.get("id").and_then(Value::as_str) == Some(call_id) {
                    return block.get("name").and_then(Value::as_str).unwrap_or("tool").to_string();
                }
            }
        }
    }
    String::new()
}

fn content_char_len(content: &Value) -> usize {
    match content {
        Value::String(s) => s.chars().count(),
        Value::Array(blocks) => blocks
            .iter()
            .map(|b| {
                b.get("text")
                    .and_then(Value::as_str)
                    .map(|t| t.chars().count())
                    .or_else(|| b.get("content").map(content_char_len))
                    .unwrap_or(0)
            })
            .sum(),
        other => other.to_string().chars().count(),
    }
}

fn set_string_content(slot: &mut Value, text: String) -> bool {
    if slot.as_str() == Some(text.as_str()) {
        return false;
    }
    *slot = Value::String(text);
    true
}

/// Replace images in tool results older than the last `keep_turns` turns with a short placeholder.
/// Runs before dropping messages so vision payloads free budget first.
/// `keep_turns == 0` strips images from every message (overflow emergency).
pub fn stub_old_tool_images(history: &mut [Value], keep_turns: usize) -> bool {
    let bounds = turn_bounds(history);
    let turn_count = bounds.len().saturating_sub(1);
    let cut = if keep_turns == 0 {
        history.len()
    } else if turn_count <= keep_turns {
        return false;
    } else {
        bounds[turn_count.saturating_sub(keep_turns)]
    };
    let mut changed = false;
    for (index, message) in history.iter_mut().enumerate() {
        if index >= cut {
            break;
        }
        changed |= strip_images_in_message(message);
    }
    changed
}

fn strip_images_in_message(message: &mut Value) -> bool {
    let mut changed = false;
    if let Some(obj) = message.as_object_mut() {
        if obj.remove("tool_images").is_some() {
            changed = true;
            // Note beside the text so the model knows a picture was dropped.
            if let Some(Value::String(content)) = obj.get_mut("content") {
                if !content.contains(IMAGE_REMOVED_PLACEHOLDER) {
                    if content.is_empty() {
                        *content = IMAGE_REMOVED_PLACEHOLDER.to_string();
                    } else {
                        content.push('\n');
                        content.push_str(IMAGE_REMOVED_PLACEHOLDER);
                    }
                    changed = true;
                }
            } else if !obj.contains_key("content") {
                obj.insert("content".into(), Value::String(IMAGE_REMOVED_PLACEHOLDER.to_string()));
                changed = true;
            }
        }
        if let Some(content) = obj.get_mut("content") {
            changed |= strip_images_in_content(content);
        }
    }
    changed
}

fn strip_images_in_content(content: &mut Value) -> bool {
    match content {
        Value::Array(blocks) => {
            let mut changed = false;
            let mut i = 0;
            while i < blocks.len() {
                let is_image = matches!(
                    blocks[i].get("type").and_then(Value::as_str),
                    Some("image_url" | "image" | "input_image")
                ) || blocks[i].get("image_url").is_some()
                    || blocks[i].pointer("/source/type").and_then(Value::as_str) == Some("base64");
                if is_image {
                    blocks[i] = json!({"type": "text", "text": IMAGE_REMOVED_PLACEHOLDER});
                    changed = true;
                } else if blocks[i].get("type").and_then(Value::as_str) == Some("tool_result") {
                    if let Some(inner) = blocks[i].get_mut("content") {
                        changed |= strip_images_in_content(inner);
                    }
                }
                i += 1;
            }
            changed
        }
        _ => false,
    }
}

/// Replace tool outputs older than the last `keep_turns` turns with short stubs.
pub fn stub_old_tool_results(history: &mut [Value], keep_turns: usize) -> bool {
    let bounds = turn_bounds(history);
    let turn_count = bounds.len().saturating_sub(1);
    if turn_count <= keep_turns {
        return false;
    }
    let cut = bounds[turn_count.saturating_sub(keep_turns)];
    let snapshot: Vec<Value> = history.to_vec();
    let mut changed = false;
    for (index, message) in history.iter_mut().enumerate() {
        if index >= cut {
            break;
        }
        match message.get("role").and_then(Value::as_str) {
            Some("tool") => {
                let id = message.get("tool_call_id").and_then(Value::as_str).unwrap_or("");
                let name = tool_name_for_call(&snapshot, id);
                let chars = message.get("content").map(content_char_len).unwrap_or(0);
                let stub = stub_for_tool(&name, chars);
                if let Some(content) = message.get_mut("content")
                    && set_string_content(content, stub)
                {
                    message.as_object_mut().map(|o| o.remove("tool_images"));
                    changed = true;
                }
            }
            Some("user") => {
                if let Some(blocks) = message.get_mut("content").and_then(Value::as_array_mut) {
                    for block in blocks.iter_mut() {
                        if block.get("type").and_then(Value::as_str) != Some("tool_result") {
                            continue;
                        }
                        let id = block.get("tool_use_id").and_then(Value::as_str).unwrap_or("");
                        let name = tool_name_for_call(&snapshot, id);
                        let chars = block.get("content").map(content_char_len).unwrap_or(0);
                        let stub = stub_for_tool(&name, chars);
                        if let Some(content) = block.get_mut("content")
                            && set_string_content(content, stub)
                        {
                            changed = true;
                        }
                    }
                }
            }
            _ => {}
        }
    }
    changed
}

/// Truncate any single oversized tool result (including recent turns) to head + tail.
pub fn truncate_oversized_tool_results(history: &mut [Value], max_chars: usize) -> bool {
    let mut changed = false;
    for message in history.iter_mut() {
        match message.get("role").and_then(Value::as_str) {
            Some("tool") => {
                if let Some(Value::String(s)) = message.get("content") {
                    let next = truncate_tool_body(s, max_chars);
                    if next != *s {
                        message["content"] = Value::String(next);
                        changed = true;
                    }
                }
            }
            Some("user") => {
                if let Some(blocks) = message.get_mut("content").and_then(Value::as_array_mut) {
                    for block in blocks.iter_mut() {
                        if block.get("type").and_then(Value::as_str) != Some("tool_result") {
                            continue;
                        }
                        match block.get("content") {
                            Some(Value::String(s)) => {
                                let next = truncate_tool_body(s, max_chars);
                                if next != *s {
                                    block["content"] = Value::String(next);
                                    changed = true;
                                }
                            }
                            Some(Value::Array(inner)) => {
                                // Anthropic tool_result content can be an array of text blocks.
                                let mut text = String::new();
                                for part in inner {
                                    if let Some(t) = part.get("text").and_then(Value::as_str) {
                                        text.push_str(t);
                                    } else if let Some(t) = part.as_str() {
                                        text.push_str(t);
                                    }
                                }
                                if text.chars().count() > max_chars {
                                    block["content"] = Value::String(truncate_tool_body(&text, max_chars));
                                    changed = true;
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            _ => {}
        }
    }
    changed
}

fn turn_summary_line(messages: &[Value]) -> String {
    let mut user_bits = Vec::new();
    let mut assistant_bits = Vec::new();
    for message in messages {
        match message.get("role").and_then(Value::as_str) {
            Some("user") => {
                if let Some(text) = message.get("content").and_then(Value::as_str) {
                    let clipped: String = text.chars().take(120).collect();
                    if !clipped.is_empty() {
                        user_bits.push(clipped);
                    }
                }
            }
            Some("assistant") => {
                if let Some(text) = message.get("content").and_then(Value::as_str) {
                    let clipped: String = text.chars().take(80).collect();
                    if !clipped.is_empty() {
                        assistant_bits.push(clipped);
                    }
                } else if let Some(blocks) = message.get("content").and_then(Value::as_array) {
                    for block in blocks {
                        if block.get("type").and_then(Value::as_str) == Some("text")
                            && let Some(text) = block.get("text").and_then(Value::as_str)
                        {
                            let clipped: String = text.chars().take(80).collect();
                            if !clipped.is_empty() {
                                assistant_bits.push(clipped);
                                break;
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    let user = user_bits.join(" / ");
    let assistant = assistant_bits.join(" / ");
    match (user.is_empty(), assistant.is_empty()) {
        (false, false) => format!("User: {user}. Assistant: {assistant}."),
        (false, true) => format!("User: {user}."),
        (true, false) => format!("Assistant: {assistant}."),
        (true, true) => "Earlier turn (tool calls only).".to_string(),
    }
}

/// Fold turns older than the last `keep_turns` into one user summary message.
pub fn fold_old_turns(history: &mut Vec<Value>, keep_turns: usize) -> bool {
    let bounds = turn_bounds(history);
    let turn_count = bounds.len().saturating_sub(1);
    if turn_count <= keep_turns {
        return false;
    }
    let cut = bounds[turn_count.saturating_sub(keep_turns)];
    if cut == 0 {
        return false;
    }
    let mut lines = Vec::new();
    for window in bounds.windows(2) {
        let (start, end) = (window[0], window[1]);
        if start >= cut {
            break;
        }
        lines.push(turn_summary_line(&history[start..end]));
    }
    if lines.is_empty() {
        return false;
    }
    let summary = format!("[Earlier conversation compacted: {} turn(s)]\n{}", lines.len(), lines.join("\n"));
    let mut kept = vec![json!({"role": "user", "content": summary})];
    kept.extend(history.drain(cut..));
    *history = kept;
    true
}

/// Drop the oldest turn when a later turn remains. Returns how many messages went.
pub fn drop_oldest_turn(history: &mut Vec<Value>) -> usize {
    let Some(next) = history.iter().enumerate().skip(1).find(|(_, m)| starts_a_turn(m)).map(|(i, _)| i) else {
        return 0;
    };
    history.drain(..next);
    next
}

/// Whether history contains a real user query (not only tool-result user blocks).
pub fn has_user_query(history: &[Value]) -> bool {
    history.iter().any(starts_a_turn)
}

fn assistant_tool_call_ids(message: &Value) -> Vec<String> {
    let mut ids = Vec::new();
    if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
        for call in calls {
            if let Some(id) = call.get("id").and_then(Value::as_str) {
                ids.push(id.to_string());
            }
        }
    }
    if let Some(blocks) = message.get("content").and_then(Value::as_array) {
        for block in blocks {
            if block.get("type").and_then(Value::as_str) == Some("tool_use")
                && let Some(id) = block.get("id").and_then(Value::as_str)
            {
                ids.push(id.to_string());
            }
        }
    }
    // OpenAI Responses history stores calls under `responses_output`, not `tool_calls`.
    if let Some(items) = message.get("responses_output").and_then(Value::as_array) {
        for item in items {
            if item.get("type").and_then(Value::as_str) == Some("function_call")
                && let Some(id) = item.get("call_id").or_else(|| item.get("id")).and_then(Value::as_str)
            {
                ids.push(id.to_string());
            }
        }
    }
    ids
}

fn tool_call_id_of(message: &Value) -> Option<&str> {
    message.get("tool_call_id").and_then(Value::as_str)
}

/// Rebuild history so OpenAI chat templates accept it: a user query first, then only
/// assistant/tool pairs whose `tool_call_id`s match. Orphan tool or assistant messages go.
/// If the latest user query was lost, inserts [`SYNTHETIC_USER_AFTER_COMPACT`].
pub fn ensure_chat_shape(history: &mut Vec<Value>) -> bool {
    let before = history.clone();
    if history.is_empty() {
        history.push(json!({"role": "user", "content": SYNTHETIC_USER_AFTER_COMPACT}));
        return true;
    }
    // Keep every turn from the first user query; only drop orphan tool rows and
    // unfinished tool_calls. Using the last user alone would erase earlier turns
    // on every prepare_request.
    let user_idx = history.iter().position(starts_a_turn);
    let (prefix, rest_start) = match user_idx {
        Some(i) => (history[..=i].to_vec(), i + 1),
        None => {
            let summary = turn_summary_line(history);
            (
                vec![json!({"role": "user", "content": format!("{SYNTHETIC_USER_AFTER_COMPACT}\n{summary}")})],
                0,
            )
        }
    };
    let rest = history.get(rest_start..).unwrap_or(&[]).to_vec();
    let mut out = prefix;
    let mut i = 0usize;
    while i < rest.len() {
        let msg = &rest[i];
        match msg.get("role").and_then(Value::as_str) {
            Some("assistant") => {
                let ids = assistant_tool_call_ids(msg);
                if ids.is_empty() {
                    out.push(msg.clone());
                    i += 1;
                    continue;
                }
                let mut remaining: std::collections::HashSet<String> = ids.into_iter().collect();
                let mut tools = Vec::new();
                let mut j = i + 1;
                while j < rest.len() && rest[j].get("role").and_then(Value::as_str) == Some("tool") {
                    if let Some(tid) = tool_call_id_of(&rest[j])
                        && remaining.remove(tid)
                    {
                        tools.push(rest[j].clone());
                    }
                    j += 1;
                    if remaining.is_empty() {
                        break;
                    }
                }
                if tools.is_empty() {
                    // Drop orphan tool_calls; keep plain text if any.
                    let mut cleaned = msg.clone();
                    if let Some(obj) = cleaned.as_object_mut() {
                        obj.remove("tool_calls");
                        if let Some(items) = obj.get_mut("responses_output").and_then(Value::as_array_mut) {
                            items.retain(|item| item.get("type").and_then(Value::as_str) != Some("function_call"));
                        }
                        let empty = match obj.get("content") {
                            None | Some(Value::Null) => true,
                            Some(Value::String(s)) => s.trim().is_empty(),
                            Some(Value::Array(a)) => a.is_empty(),
                            _ => false,
                        };
                        let responses_empty = obj.get("responses_output").and_then(Value::as_array).is_none_or(|a| a.is_empty());
                        if empty && responses_empty {
                            obj.insert("content".into(), Value::String("[tool call removed during compaction]".into()));
                        }
                    }
                    out.push(cleaned);
                    i = j.max(i + 1);
                } else {
                    out.push(msg.clone());
                    out.extend(tools);
                    i = j;
                }
            }
            Some("tool") => {
                // Orphan tool without a matching assistant call — skip.
                i += 1;
            }
            Some("user") => {
                out.push(msg.clone());
                i += 1;
            }
            _ => {
                out.push(msg.clone());
                i += 1;
            }
        }
    }
    if !out.first().is_some_and(starts_a_turn) {
        out.insert(0, json!({"role": "user", "content": SYNTHETIC_USER_AFTER_COMPACT}));
    }
    let changed = out != before;
    *history = out;
    changed
}

/// Last-resort: keep the latest user message and at most the latest tool call/result pair.
/// Never drops the user query (inserts a synthetic one if needed).
pub fn hard_truncate_keep_latest(history: &mut Vec<Value>) -> bool {
    let before = history.clone();
    let user_idx = history.iter().rposition(starts_a_turn);
    let (user, rest) = match user_idx {
        Some(i) => (history[i].clone(), history[i + 1..].to_vec()),
        None => {
            ensure_chat_shape(history);
            return true;
        }
    };
    let mut kept_tail = Vec::new();
    if let Some(last_asst) = rest.iter().rposition(|m| {
        m.get("role").and_then(Value::as_str) == Some("assistant") && !assistant_tool_call_ids(m).is_empty()
    }) {
        let ids = assistant_tool_call_ids(&rest[last_asst]);
        let mut remaining: std::collections::HashSet<String> = ids.into_iter().collect();
        kept_tail.push(rest[last_asst].clone());
        for m in rest.iter().skip(last_asst + 1) {
            match m.get("role").and_then(Value::as_str) {
                Some("tool") => {
                    if let Some(tid) = tool_call_id_of(m)
                        && remaining.remove(tid)
                    {
                        kept_tail.push(m.clone());
                    }
                }
                Some("assistant") => kept_tail.push(m.clone()),
                _ => {}
            }
        }
    } else if let Some(last) = rest.last().filter(|m| m.get("role").and_then(Value::as_str) == Some("assistant")) {
        kept_tail.push(last.clone());
    }
    *history = std::iter::once(user).chain(kept_tail).collect();
    ensure_chat_shape(history);
    *history != before
}

/// When system + tools + the latest user message alone still exceed `budget`, drop the oldest
/// characters of that user message (keeping a short note) rather than sending an oversized request.
pub fn truncate_latest_user_to_budget(
    system: &str,
    tools: Option<&Value>,
    history: &mut [Value],
    budget: u64,
    state: &EstimateState,
) -> bool {
    if estimate_request_tokens(system, tools, history, state) <= budget {
        return false;
    }
    let Some(idx) = history.iter().rposition(starts_a_turn) else {
        return false;
    };
    let Some(content) = history[idx].get_mut("content") else {
        return false;
    };
    let Some(text) = content.as_str().map(str::to_owned) else {
        // Non-string user content (e.g. multimodal): leave shape repair to callers.
        return false;
    };
    if text.chars().count() <= 32 {
        return false;
    }
    let mut lo = 0usize;
    let mut hi = text.chars().count();
    let mut best = text.clone();
    let mut changed = false;
    // Binary search the smallest suffix that fits with the rest of the request.
    while lo + 1 < hi {
        let mid = (lo + hi) / 2;
        let suffix: String = text.chars().skip(mid).collect();
        let candidate = if mid == 0 {
            text.clone()
        } else {
            format!("{USER_TRUNCATED_PREFIX}{suffix}")
        };
        history[idx]["content"] = Value::String(candidate.clone());
        if estimate_request_tokens(system, tools, history, state) <= budget {
            best = candidate;
            changed = true;
            hi = mid;
        } else {
            lo = mid;
        }
    }
    // Final attempt: keep only a short tail if still over.
    if estimate_request_tokens(system, tools, history, state) > budget {
        let tail: String = text.chars().rev().take(240).collect::<String>().chars().rev().collect();
        best = format!("{USER_TRUNCATED_PREFIX}{tail}");
        changed = true;
    }
    history[idx]["content"] = Value::String(best);
    changed
}

/// Aggressively shrink for an overflow retry that did not get smaller on its own.
pub fn force_shrink_for_retry(history: &mut Vec<Value>, max_tool_chars: usize) -> bool {
    let mut changed = false;
    changed |= stub_old_tool_images(history, 1);
    changed |= truncate_oversized_tool_results(history, max_tool_chars);
    changed |= stub_old_tool_results(history, 1);
    changed |= stub_old_tool_images(history, 0);
    changed |= hard_truncate_keep_latest(history);
    changed |= truncate_oversized_tool_results(history, max_tool_chars.min(500).max(200));
    changed |= ensure_chat_shape(history);
    changed
}

/// Replace history with a single synthetic user message summarizing what was there.
/// Always keeps the latest user query text so the server still sees a real task.
/// When history is already at its minimum (only the latest user message), keep that text
/// without wrapping it in the `[Continued after compaction]` note.
pub fn emergency_shrink(history: &mut Vec<Value>) -> bool {
    let already_minimum = is_minimum_history(history);
    let latest_user = history
        .iter()
        .rev()
        .find(|m| starts_a_turn(m))
        .and_then(|m| m.get("content").and_then(Value::as_str))
        .map(|s| s.chars().take(500).collect::<String>())
        .filter(|s| !s.trim().is_empty());
    let summary = match latest_user {
        Some(task) if already_minimum => {
            // Already system+user only — do not inflate with the Continued note.
            let without_wrap = task
                .strip_prefix(SYNTHETIC_USER_AFTER_COMPACT)
                .or_else(|| task.strip_prefix("[Continued after compaction]"))
                .map(str::trim_start)
                .unwrap_or(task.as_str());
            let without_task = without_wrap
                .strip_prefix("Current task:")
                .map(str::trim_start)
                .unwrap_or(without_wrap);
            if without_task.is_empty() {
                task
            } else {
                without_task.to_owned()
            }
        }
        Some(task) if task.contains("Continued after compaction") => {
            // Already synthetic — keep it, don't nest forever.
            task
        }
        Some(task) => format!("{SYNTHETIC_USER_AFTER_COMPACT}\nCurrent task: {task}"),
        None if history.is_empty() => SYNTHETIC_USER_AFTER_COMPACT.to_string(),
        None => format!("{SYNTHETIC_USER_AFTER_COMPACT}\n{}", turn_summary_line(history)),
    };
    *history = vec![json!({"role": "user", "content": summary})];
    true
}

/// What [`compact_to_budget`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CompactOutcome {
    pub changed: bool,
    pub stubbed: bool,
    pub truncated: bool,
    pub folded: bool,
    pub dropped_turns: u32,
    pub hard_truncated: bool,
}

/// Bring `history` under `budget` tokens. `tools` is counted with the estimate. `aggressive`
/// stubs all but the latest turn. `force` always removes at least one older turn (overflow retry).
pub fn compact_to_budget(
    system: &str,
    tools: Option<&Value>,
    history: &mut Vec<Value>,
    budget: u64,
    state: &EstimateState,
    aggressive: bool,
    force: bool,
) -> CompactOutcome {
    let mut outcome = CompactOutcome::default();
    if history.is_empty() {
        return outcome;
    }
    let keep = if aggressive { 1 } else { KEEP_RECENT_TURNS };
    let under = |history: &[Value]| estimate_request_tokens(system, tools, history, state) <= budget;
    if !force && under(history) {
        return outcome;
    }
    // Drop older tool-result images before stubbing or dropping whole turns.
    if stub_old_tool_images(history, keep) {
        outcome.changed = true;
        outcome.stubbed = true;
        if !force && under(history) {
            return outcome;
        }
    }
    if stub_old_tool_results(history, keep) {
        outcome.changed = true;
        outcome.stubbed = true;
        if !force && under(history) {
            return outcome;
        }
    }
    if truncate_oversized_tool_results(history, MAX_TOOL_RESULT_CHARS) {
        outcome.changed = true;
        outcome.truncated = true;
        if !force && under(history) {
            return outcome;
        }
    }
    if fold_old_turns(history, keep) {
        outcome.changed = true;
        outcome.folded = true;
        if !force && under(history) {
            return outcome;
        }
    }
    let mut forced = force && !outcome.changed;
    loop {
        if !forced && under(history) {
            break;
        }
        let removed = drop_oldest_turn(history);
        if removed == 0 {
            break;
        }
        outcome.changed = true;
        outcome.dropped_turns = outcome.dropped_turns.saturating_add(1);
        forced = false;
        if force && outcome.dropped_turns >= 1 && under(history) {
            break;
        }
    }
    if !under(history) && hard_truncate_keep_latest(history) {
        outcome.changed = true;
        outcome.hard_truncated = true;
    }
    if !under(history) && truncate_latest_user_to_budget(system, tools, history, budget, state) {
        outcome.changed = true;
        outcome.truncated = true;
    }
    if drop_synthetic_continued_if_minimum(history) {
        outcome.changed = true;
    }
    // Always leave a valid OpenAI chat shape (user query + paired tool results).
    if ensure_chat_shape(history) {
        outcome.changed = true;
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tool_msg(id: &str, name: &str, body: &str) -> (Value, Value) {
        let assistant = json!({
            "role": "assistant",
            "content": null,
            "tool_calls": [{"id": id, "type": "function", "function": {"name": name, "arguments": "{}"}}]
        });
        let tool = json!({"role": "tool", "tool_call_id": id, "content": body});
        (assistant, tool)
    }

    #[test]
    fn estimate_tokens_uses_chars_over_two_point_five_by_default() {
        assert_eq!(estimate_tokens(0), 0);
        // 250 chars / 2.5 = 100, +10% = 110.
        assert_eq!(estimate_tokens(250), 110);
        assert!(estimate_tokens(5) >= 2);
    }

    #[test]
    fn tools_json_counts_toward_the_estimate() {
        let state = EstimateState::default();
        let history = vec![json!({"role": "user", "content": "hi"})];
        let tools = json!([{"type": "function", "function": {"name": "x", "parameters": {"type": "object"}}}]);
        let without = estimate_request_tokens("sys", None, &history, &state);
        let with = estimate_request_tokens("sys", Some(&tools), &history, &state);
        assert!(with > without, "with={with} without={without}");
    }

    #[test]
    fn calibration_raises_estimate_when_server_uses_more_tokens() {
        let mut state = EstimateState::default();
        let chars = 10_000;
        // Server says 8000 tokens for 10000 chars → 1.25 chars/token (dense JSON).
        state.calibrate(chars, 8_000);
        assert!(state.chars_per_token < 2.0, "cpt={}", state.chars_per_token);
        let est = estimate_tokens_with(chars, state.chars_per_token);
        assert!(est > estimate_tokens(chars), "calibrated={est} default={}", estimate_tokens(chars));
    }

    #[test]
    fn parse_overflow_limit_reads_gtrpro_message() {
        let msg = r#"HTTP 400: {"error":{"message":"prompt exceeds the 131072-token context; increase --context or shorten the conversation","type":"invalid_request_error","code":"context_length_exceeded"}}"#;
        assert_eq!(parse_overflow_limit(msg), Some(131_072));
        assert_eq!(parse_overflow_limit("prompt is too long: 267259 tokens > 262135 maximum"), Some(262_135));
    }

    #[test]
    fn n_ctx_from_props_reads_llama_cpp_shape() {
        let body = json!({"default_generation_settings": {"n_ctx": 131072}});
        assert_eq!(n_ctx_from_props(&body), Some(131_072));
        assert_eq!(props_url("http://127.0.0.1:8080/v1"), "http://127.0.0.1:8080/props");
        assert_eq!(props_url("http://127.0.0.1:8080/v1/"), "http://127.0.0.1:8080/props");
    }

    #[test]
    fn token_budget_reserves_output_and_fifteen_percent() {
        assert_eq!(token_budget(DEFAULT_CONTEXT_WINDOW, MAX_OUTPUT_TOKENS), 104_448);
        assert_eq!(context_window(0), DEFAULT_CONTEXT_WINDOW);
        assert_eq!(context_window(100), MIN_CONTEXT_WINDOW);
    }

    #[test]
    fn stub_old_tool_results_keeps_the_latest_turns_verbatim() {
        let (a1, t1) = tool_msg("c1", "inspect_design", &"X".repeat(500));
        let (a2, t2) = tool_msg("c2", "list_features", &"Y".repeat(500));
        let (a3, t3) = tool_msg("c3", "capture_view", &"Z".repeat(500));
        let mut history = vec![
            json!({"role": "user", "content": "one"}),
            a1,
            t1.clone(),
            json!({"role": "user", "content": "two"}),
            a2,
            t2.clone(),
            json!({"role": "user", "content": "three"}),
            a3,
            t3.clone(),
        ];
        assert!(stub_old_tool_results(&mut history, 2));
        assert!(history[2]["content"].as_str().unwrap().starts_with("[tool output trimmed: inspect_design ok, 500 chars]"));
        assert_eq!(history[5]["content"], t2["content"], "second-to-last turn stays");
        assert_eq!(history[8]["content"], t3["content"], "latest turn stays");
    }

    #[test]
    fn truncate_oversized_cuts_recent_tool_results() {
        let big = "A".repeat(20_000);
        let (a, t) = tool_msg("c1", "inspect_design", &big);
        let mut history = vec![json!({"role": "user", "content": "one"}), a, t];
        assert!(truncate_oversized_tool_results(&mut history, MAX_TOOL_RESULT_CHARS));
        let body = history[2]["content"].as_str().unwrap();
        assert!(body.contains("truncated"));
        assert!(body.chars().count() < 20_000);
        assert!(body.starts_with('A') && body.ends_with('A'));
    }

    #[test]
    fn compact_to_budget_stubs_then_folds_then_drops() {
        let big = "word ".repeat(8_000);
        let mut history = Vec::new();
        for n in 0..6 {
            let (a, t) = tool_msg(&format!("c{n}"), "inspect_design", &big);
            history.push(json!({"role": "user", "content": format!("ask {n}")}));
            history.push(a);
            history.push(t);
            history.push(json!({"role": "assistant", "content": format!("done {n}")}));
        }
        let state = EstimateState::default();
        let before = estimate_request_tokens("system", None, &history, &state);
        let budget = before / 4;
        let outcome = compact_to_budget("system", None, &mut history, budget, &state, false, false);
        assert!(outcome.changed);
        assert!(outcome.stubbed || outcome.truncated || outcome.folded || outcome.dropped_turns > 0 || outcome.hard_truncated);
        assert!(starts_a_turn(history.first().unwrap()) || history.is_empty());
        let after = estimate_request_tokens("system", None, &history, &state);
        assert!(
            after <= budget || turn_bounds(&history).len().saturating_sub(1) <= 1 || outcome.hard_truncated,
            "after={after} budget={budget} turns={}",
            turn_bounds(&history).len()
        );
    }

    #[test]
    fn fold_old_turns_keeps_the_latest_user_message() {
        let mut history = vec![
            json!({"role": "user", "content": "old question"}),
            json!({"role": "assistant", "content": "old answer"}),
            json!({"role": "user", "content": "new question"}),
            json!({"role": "assistant", "content": "new answer"}),
        ];
        assert!(fold_old_turns(&mut history, 1));
        assert_eq!(history.len(), 3);
        assert!(history[0]["content"].as_str().unwrap().contains("old question"));
        assert_eq!(history[1]["content"], "new question");
    }

    #[test]
    fn anthropic_tool_result_blocks_are_stubbed() {
        let mut history = vec![
            json!({"role": "user", "content": "one"}),
            json!({"role": "assistant", "content": [{"type": "tool_use", "id": "t1", "name": "measure", "input": {}}]}),
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1", "content": "A".repeat(200)}]}),
            json!({"role": "user", "content": "two"}),
            json!({"role": "assistant", "content": [{"type": "tool_use", "id": "t2", "name": "measure", "input": {}}]}),
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t2", "content": "B".repeat(200)}]}),
            json!({"role": "user", "content": "three"}),
        ];
        assert!(stub_old_tool_results(&mut history, 2));
        let stub = history[2]["content"][0]["content"].as_str().unwrap();
        assert!(stub.contains("measure") && stub.contains("200 chars"), "{stub}");
        assert_eq!(history[5]["content"][0]["content"].as_str().unwrap().chars().count(), 200);
    }

    #[test]
    fn overflow_retry_budgets_escalate_downward() {
        let state = EstimateState::from_config(DEFAULT_CONTEXT_WINDOW);
        let full = state.prompt_budget(0);
        assert_eq!(state.prompt_budget(1), ((full as f64) * 0.60).floor() as u64);
        assert_eq!(state.prompt_budget(2), ((full as f64) * 0.40).floor() as u64);
        assert_eq!(state.prompt_budget(3), ((full as f64) * 0.25).floor() as u64);
        assert!(state.prompt_budget(1) > state.prompt_budget(2));
        assert!(state.prompt_budget(2) > state.prompt_budget(3));
        // Retry budgets track the overflowing request size, not only the window.
        let overflowing = 20_000u64;
        assert_eq!(state.retry_budget(overflowing, 1), ((overflowing as f64) * 0.60).floor() as u64);
        assert_eq!(state.retry_budget(overflowing, 2), ((overflowing as f64) * 0.40).floor() as u64);
        assert_eq!(state.retry_budget(overflowing, 3), ((overflowing as f64) * 0.25).floor() as u64);
        assert!(state.retry_budget(overflowing, 1) > state.retry_budget(overflowing, 2));
        assert!(state.retry_budget(overflowing, 2) > state.retry_budget(overflowing, 3));
        // Never aim above the window budget or the 95% hard-limit cap.
        assert!(state.retry_budget(full.saturating_mul(4), 1) <= full);
        let small = EstimateState::from_config(2_048);
        let hard = small.learned_window.saturating_mul(95) / 100;
        assert!(small.retry_budget(8_000, 3) <= hard, "retry stays under 95% of limit");
        assert!(small.retry_budget(8_000, 3) < 2_048);
    }

    #[test]
    fn truncate_latest_user_brings_oversized_user_under_budget() {
        let state = EstimateState::from_config(2_048);
        let budget = state.prompt_budget(0);
        let huge = "word ".repeat(20_000);
        let mut history = vec![json!({"role": "user", "content": huge})];
        assert!(estimate_request_tokens("sys", None, &history, &state) > budget);
        assert!(truncate_latest_user_to_budget("sys", None, &mut history, budget, &state));
        assert!(estimate_request_tokens("sys", None, &history, &state) <= budget);
        let body = history[0]["content"].as_str().unwrap();
        assert!(body.contains("trimmed to fit context") || body.chars().count() < 20_000);
    }

    #[test]
    fn near_limit_estimate_uses_denser_chars_per_token() {
        let state = EstimateState::from_config(2_048);
        // ~1900 chars → normal (~chars/2.5+10%) stays under 90% of 2048, but chars/2 does not.
        let body = "a".repeat(3_800);
        let history = vec![json!({"role": "user", "content": body})];
        let tokens = estimate_request_tokens("sys", None, &history, &state);
        let loose = estimate_tokens_with(request_char_count("sys", None, &history), DEFAULT_CHARS_PER_TOKEN);
        assert!(tokens >= loose, "near-limit estimate should be at least as high: dense={tokens} loose={loose}");
        assert!(tokens >= 1_900, "dense estimate should track bytes/2 style, got {tokens}");
    }

    #[test]
    fn emergency_shrink_at_minimum_drops_continued_note() {
        let mut history = vec![json!({"role": "user", "content": "draw a flange"})];
        assert!(is_minimum_history(&history));
        assert!(emergency_shrink(&mut history));
        let body = history[0]["content"].as_str().unwrap();
        assert!(!body.contains("Continued after compaction"), "{body}");
        assert!(body.contains("flange"), "{body}");
    }

    #[test]
    fn drop_synthetic_continued_strips_wrapper_on_minimum_history() {
        let mut history = vec![json!({
            "role": "user",
            "content": format!("{SYNTHETIC_USER_AFTER_COMPACT}\nCurrent task: keep going")
        })];
        assert!(drop_synthetic_continued_if_minimum(&mut history));
        assert_eq!(history[0]["content"].as_str().unwrap(), "keep going");
    }

    #[test]
    fn image_base64_in_tool_results_raises_the_estimate() {
        let state = EstimateState::default();
        let b64 = format!("data:image/png;base64,{}", "A".repeat(40_000));
        let (a, mut t) = tool_msg("c1", "capture_view", "ok");
        t["tool_images"] = json!([{"type": "image_url", "image_url": {"url": b64}}]);
        let history = vec![json!({"role": "user", "content": "shot"}), a, t];
        let with_images = estimate_request_tokens("sys", None, &history, &state);
        let mut stripped = history.clone();
        assert!(stub_old_tool_images(&mut stripped, 0));
        assert!(stripped[2].get("tool_images").is_none());
        assert!(stripped[2]["content"].as_str().unwrap().contains(IMAGE_REMOVED_PLACEHOLDER));
        let without = estimate_request_tokens("sys", None, &stripped, &state);
        assert!(with_images > without + 1_000, "with={with_images} without={without}");
        assert!(image_base64_chars(&history) >= 40_000);
    }

    #[test]
    fn hard_truncate_never_drops_the_latest_user_message() {
        let (a1, t1) = tool_msg("c1", "inspect", &"X".repeat(500));
        let (a2, t2) = tool_msg("c2", "inspect", &"Y".repeat(500));
        let (a3, t3) = tool_msg("c3", "inspect", &"Z".repeat(500));
        let mut history = vec![
            json!({"role": "user", "content": "build a bracket"}),
            a1,
            t1,
            a2,
            t2,
            a3,
            t3,
        ];
        assert!(hard_truncate_keep_latest(&mut history));
        assert!(has_user_query(&history), "{history:?}");
        assert_eq!(history[0]["content"], "build a bracket");
        assert!(history.iter().any(|m| m["role"] == "tool"));
        // Orphan tools without matching assistant are removed.
        let mut orphan = vec![
            json!({"role": "tool", "tool_call_id": "x", "content": "orphan"}),
            json!({"role": "assistant", "content": "hi"}),
        ];
        assert!(ensure_chat_shape(&mut orphan));
        assert!(has_user_query(&orphan));
        assert!(!orphan.iter().any(|m| m["role"] == "tool" && m["tool_call_id"] == "x"));
    }

    #[test]
    fn force_shrink_for_retry_reduces_chars() {
        let big = "G".repeat(20_000);
        let (a1, t1) = tool_msg("c1", "inspect", &big);
        let (a2, t2) = tool_msg("c2", "inspect", &big);
        let mut history = vec![json!({"role": "user", "content": "task"}), a1, t1, a2, t2];
        let before = request_char_count("sys", None, &history);
        assert!(force_shrink_for_retry(&mut history, 800));
        let after = request_char_count("sys", None, &history);
        assert!(after < before, "before={before} after={after}");
        assert!(has_user_query(&history));
    }
}
