//! Keep API chat requests under the model's context window before they are sent.
//!
//! Token estimate: character count / 3.5 with a small overhead, or the server's last
//! `prompt_tokens` when that is larger. Budget = configured window − max output − 15%.
//! When over budget: stub older tool results, then fold older turns into one summary
//! message, then drop oldest turns. System note and the latest user message stay.

use serde_json::{Value, json};

/// Default context window for local flash-next / gtrpro-style endpoints.
pub const DEFAULT_CONTEXT_WINDOW: u64 = 131_072;
/// Fewest tokens we accept as a configured window.
pub const MIN_CONTEXT_WINDOW: u64 = 4_096;
/// Most tokens we accept as a configured window.
pub const MAX_CONTEXT_WINDOW: u64 = 1_048_576;
/// Tokens reserved for the model's answer (matches Anthropic `max_tokens` in the API client).
pub const MAX_OUTPUT_TOKENS: u64 = 8_192;
/// How many newest turns keep full tool results when compacting.
pub const KEEP_RECENT_TURNS: usize = 2;
/// Extra estimate margin on top of chars/3.5 (percent).
const ESTIMATE_MARGIN_PERCENT: u64 = 10;
/// Safety margin taken off the usable window (percent).
const BUDGET_SAFETY_PERCENT: u64 = 15;

/// A configured context window in range; `0` means the default.
pub fn context_window(raw: u64) -> u64 {
    if raw == 0 {
        return DEFAULT_CONTEXT_WINDOW;
    }
    raw.clamp(MIN_CONTEXT_WINDOW, MAX_CONTEXT_WINDOW)
}

/// How many prompt tokens may go out: window − max output − 15% safety.
pub fn token_budget(context_window: u64, max_output: u64) -> u64 {
    let usable = context_window.max(1).saturating_sub(max_output.min(context_window.saturating_sub(1)));
    usable.saturating_sub(usable.saturating_mul(BUDGET_SAFETY_PERCENT) / 100)
}

/// Estimate tokens from a character count: chars / 3.5, plus [`ESTIMATE_MARGIN_PERCENT`].
pub fn estimate_tokens(chars: usize) -> u64 {
    if chars == 0 {
        return 0;
    }
    // chars/3.5 = chars*2/7; then +10%.
    let base = (chars as u64).saturating_mul(2).div_ceil(7);
    base.saturating_add(base.saturating_mul(ESTIMATE_MARGIN_PERCENT) / 100).max(1)
}

/// Estimate tokens for the system note plus the OpenAI-shaped history.
pub fn estimate_request_tokens(system: &str, history: &[Value]) -> u64 {
    let mut chars = system.chars().count();
    for message in history {
        chars = chars.saturating_add(message.to_string().chars().count());
    }
    // Small fixed overhead for role wrappers / separators the serializer adds.
    chars = chars.saturating_add(32usize.saturating_mul(history.len().saturating_add(1)));
    estimate_tokens(chars)
}

/// Prefer the larger of the character estimate and the last server `prompt_tokens`.
pub fn prompt_tokens_estimate(system: &str, history: &[Value], last_prompt_tokens: Option<u64>) -> u64 {
    let est = estimate_request_tokens(system, history);
    match last_prompt_tokens {
        Some(reported) => est.max(reported),
        None => est,
    }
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
        Value::Array(blocks) => blocks.iter().map(|b| {
            b.get("text").and_then(Value::as_str).map(|t| t.chars().count())
                .or_else(|| b.get("content").map(content_char_len))
                .unwrap_or(0)
        }).sum(),
        other => other.to_string().chars().count(),
    }
}

/// Replace tool outputs older than the last `keep_turns` turns with short stubs.
/// Returns whether anything changed.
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
                if message.get("content").and_then(Value::as_str) != Some(stub.as_str()) {
                    message["content"] = Value::String(stub);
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
                        if block.get("content").and_then(Value::as_str) != Some(stub.as_str()) {
                            block["content"] = Value::String(stub);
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
/// Returns whether anything changed.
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
    let summary = format!(
        "[Earlier conversation compacted: {} turn(s)]\n{}",
        lines.len(),
        lines.join("\n")
    );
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

/// What [`compact_to_budget`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CompactOutcome {
    pub changed: bool,
    pub stubbed: bool,
    pub folded: bool,
    pub dropped_turns: u32,
}

/// Bring `history` under `budget` tokens. `aggressive` stubs all but the latest turn and
/// folds more eagerly. `force` always removes at least one older turn (server overflow retry)
/// even when the local estimate still looks under budget. Keeps the system note and the latest
/// user message.
pub fn compact_to_budget(
    system: &str,
    history: &mut Vec<Value>,
    budget: u64,
    last_prompt_tokens: Option<u64>,
    aggressive: bool,
    force: bool,
) -> CompactOutcome {
    let mut outcome = CompactOutcome::default();
    if history.is_empty() {
        return outcome;
    }
    let keep = if aggressive { 1 } else { KEEP_RECENT_TURNS };
    let mut reported = last_prompt_tokens;
    let under = |history: &[Value], reported: Option<u64>| prompt_tokens_estimate(system, history, reported) <= budget;
    if !force && under(history, reported) {
        return outcome;
    }
    if stub_old_tool_results(history, keep) {
        outcome.changed = true;
        outcome.stubbed = true;
        reported = None;
        if !force && under(history, reported) {
            return outcome;
        }
    }
    if fold_old_turns(history, keep) {
        outcome.changed = true;
        outcome.folded = true;
        reported = None;
        if !force && under(history, reported) {
            return outcome;
        }
    }
    // Drop oldest turns until under budget, or at least once when `force` (overflow retry).
    let mut forced = force && !outcome.changed;
    loop {
        if !forced && under(history, reported) {
            break;
        }
        let removed = drop_oldest_turn(history);
        if removed == 0 {
            break;
        }
        outcome.changed = true;
        outcome.dropped_turns = outcome.dropped_turns.saturating_add(1);
        reported = None;
        forced = false;
        if force && outcome.dropped_turns >= 1 && under(history, reported) {
            break;
        }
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
    fn estimate_tokens_follows_chars_over_three_point_five_with_margin() {
        assert_eq!(estimate_tokens(0), 0);
        // 350 chars / 3.5 = 100, +10% = 110.
        assert_eq!(estimate_tokens(350), 110);
        assert!(estimate_tokens(7) >= 2);
    }

    #[test]
    fn token_budget_reserves_output_and_fifteen_percent() {
        // 131072 − 8192 = 122880; −15% = 104448.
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
        let before = estimate_request_tokens("system", &history);
        let budget = before / 4;
        let outcome = compact_to_budget("system", &mut history, budget, None, false, false);
        assert!(outcome.changed);
        assert!(outcome.stubbed || outcome.folded || outcome.dropped_turns > 0);
        assert!(starts_a_turn(history.first().unwrap()) || history.is_empty());
        assert!(history.last().is_some_and(|m| m["role"] == "assistant" || m["role"] == "tool" || m["role"] == "user"));
        let after = estimate_request_tokens("system", &history);
        assert!(after <= budget || turn_bounds(&history).len().saturating_sub(1) <= 1, "after={after} budget={budget} turns={}", turn_bounds(&history).len());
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
}
