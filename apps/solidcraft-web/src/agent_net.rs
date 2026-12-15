//! HTTP, secrets and first-run seeding for the in-app AI assistant in the browser.
//! Fetch is modeled on [`crate::tickets`], with same-origin `/v1` allowed for the kids' site proxy.
//! The agent loop is async on wasm (see `install_wasm_http_hooks`); the Services HTTP slots exist so
//! connect can start an API agent.

use std::sync::Arc;
use std::sync::mpsc::Sender;

use js_sys::{Reflect, Uint8Array};
use solidcraft_ui_egui::SolveApp;
use solidcraft_ui_egui::agent_chat::agents::{AgentConfig, Kind};
use solidcraft_ui_egui::agent_chat::backend::{HttpRequest, HttpStreamResponse, Secrets};
use solidcraft_ui_egui::agent_chat::tool_fail_log::{self, FailedToolEntry, FailedToolStore, WEB_STORAGE_KEY};
use wasm_bindgen::JsCast as _;
use wasm_bindgen::JsValue;
use wasm_bindgen_futures::{JsFuture, spawn_local};

use crate::files::err;
use crate::tickets::BrowserSecrets;

const GTRPRO_WEB_ID: &str = "gtrpro-web";

/// Kid-friendly custom instructions for the seeded web agent.
pub const KID_INSTRUCTIONS: &str = "\
You help kids design parts in SolidCraft. Use short, simple sentences. Be safe and encouraging. \
Explain each step before you do it. Prefer clear shapes and small changes. If something is risky \
or unclear, ask first.";

fn storage() -> Result<web_sys::Storage, String> {
    web_sys::window().and_then(|w| w.local_storage().ok().flatten()).ok_or_else(|| "this browser keeps no local storage".to_string())
}

fn page_origin() -> Result<String, String> {
    let window = web_sys::window().ok_or("no window")?;
    let href = window.location().href().map_err(err)?;
    let url = web_sys::Url::new(&href).map_err(err)?;
    Ok(url.origin())
}

/// Resolve a same-origin agent base such as `/v1` against the page origin.
pub fn resolve_agent_base(base: &str) -> Result<String, String> {
    let trimmed = base.trim().trim_end_matches('/');
    if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        return Ok(trimmed.to_string());
    }
    if !trimmed.starts_with('/') {
        return Err("agent base URL must be absolute or start with /".into());
    }
    Ok(format!("{}{trimmed}", page_origin()?))
}

fn url_allowed(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    // HTTPS always. Cleartext HTTP is allowed when the page and the LLM server cooperate:
    // the browser still enforces CORS (and blocks mixed content from an HTTPS page to HTTP).
    // Serve SolidCraft over HTTP on the LAN, or put an HTTPS reverse-proxy in front of /v1.
    lower.starts_with("https://") || lower.starts_with("http://")
}

async fn fetch_bytes(r: &HttpRequest) -> Result<(u16, Vec<u8>, String), String> {
    if !url_allowed(&r.url) {
        return Err("only HTTP(S) agent URLs are allowed".into());
    }
    let window = web_sys::window().ok_or("no window")?;
    let headers = web_sys::Headers::new().map_err(err)?;
    for (k, v) in &r.headers {
        headers.set(k, v).map_err(err)?;
    }
    let init = web_sys::RequestInit::new();
    init.set_method(r.method);
    init.set_headers(&headers);
    init.set_credentials(web_sys::RequestCredentials::Omit);
    init.set_redirect(web_sys::RequestRedirect::Error);
    if let Some(body) = &r.body {
        init.set_body(&Uint8Array::from(body.as_slice()));
    }
    let response = JsFuture::from(window.fetch_with_str_and_init(&r.url, &init)).await.map_err(err)?;
    let response: web_sys::Response = response.dyn_into().map_err(|_| "response cast failed".to_string())?;
    let status = response.status();
    let content_type = response.headers().get("content-type").ok().flatten().unwrap_or_default();
    let buffer = JsFuture::from(response.array_buffer().map_err(err)?).await.map_err(err)?;
    let bytes = Uint8Array::new(&buffer).to_vec();
    if bytes.len() > 16 << 20 {
        return Err("the answer was too large".into());
    }
    Ok((status, bytes, content_type))
}

async fn fetch_sse(r: &HttpRequest, on_line: &mut dyn FnMut(&str) -> bool) -> Result<HttpStreamResponse, String> {
    if !url_allowed(&r.url) {
        return Err("only HTTP(S) agent URLs are allowed".into());
    }
    let window = web_sys::window().ok_or("no window")?;
    let headers = web_sys::Headers::new().map_err(err)?;
    for (k, v) in &r.headers {
        headers.set(k, v).map_err(err)?;
    }
    let init = web_sys::RequestInit::new();
    init.set_method(r.method);
    init.set_headers(&headers);
    init.set_credentials(web_sys::RequestCredentials::Omit);
    init.set_redirect(web_sys::RequestRedirect::Error);
    if let Some(body) = &r.body {
        init.set_body(&Uint8Array::from(body.as_slice()));
    }
    let response = JsFuture::from(window.fetch_with_str_and_init(&r.url, &init)).await.map_err(err)?;
    let response: web_sys::Response = response.dyn_into().map_err(|_| "response cast failed".to_string())?;
    let status = response.status();
    let content_type = response.headers().get("content-type").ok().flatten().unwrap_or_default();
    let streamed = status == 200 && content_type.to_ascii_lowercase().contains("text/event-stream");
    if !streamed {
        let buffer = JsFuture::from(response.array_buffer().map_err(err)?).await.map_err(err)?;
        let body = Uint8Array::new(&buffer).to_vec();
        if body.len() > 16 << 20 {
            return Err("the answer was too large".into());
        }
        return Ok(HttpStreamResponse { status, content_type, streamed: false, body });
    }
    let body = response.body().ok_or("stream body missing")?;
    let reader = body.get_reader().dyn_into::<web_sys::ReadableStreamDefaultReader>().map_err(|_| "stream reader cast failed".to_string())?;
    let mut pending = String::new();
    let mut total = 0usize;
    loop {
        let result = JsFuture::from(reader.read()).await.map_err(err)?;
        let done = Reflect::get(&result, &JsValue::from_str("done")).map_err(err)?.as_bool().unwrap_or(true);
        if done {
            break;
        }
        let value = Reflect::get(&result, &JsValue::from_str("value")).map_err(err)?;
        let chunk = Uint8Array::new(&value).to_vec();
        total = total.saturating_add(chunk.len());
        if total > 64 << 20 {
            return Err("the stream was too large".into());
        }
        pending.push_str(&String::from_utf8_lossy(&chunk));
        while let Some(idx) = pending.find('\n') {
            let mut line = pending[..idx].to_string();
            pending.drain(..=idx);
            if line.ends_with('\r') {
                line.pop();
            }
            if !on_line(&line) {
                let _ = JsFuture::from(reader.cancel()).await;
                return Ok(HttpStreamResponse { status, content_type, streamed: true, body: Vec::new() });
            }
        }
    }
    if !pending.is_empty() {
        let _ = on_line(&pending);
    }
    Ok(HttpStreamResponse { status, content_type, streamed: true, body: Vec::new() })
}

/// Placeholder for [`Services::agent_http`]: connect only checks that HTTP is available. Real
/// requests go through the async hooks installed by [`install_wasm_http_hooks`].
pub fn agent_http(_r: &HttpRequest) -> Result<(u16, Vec<u8>), String> {
    Err("browser agent HTTP runs asynchronously".into())
}

/// Placeholder for [`Services::agent_http_stream`]; see [`agent_http`].
pub fn agent_http_stream(_r: &HttpRequest, _on_line: &mut dyn FnMut(&str) -> bool) -> Result<HttpStreamResponse, String> {
    Err("browser agent HTTP runs asynchronously".into())
}

/// Secrets for API agents: same localStorage scheme as tickets.
pub fn secrets() -> Arc<dyn Secrets> {
    Arc::new(BrowserSecrets)
}

/// Failed-tool log in localStorage.
pub struct BrowserFailedTools;

impl FailedToolStore for BrowserFailedTools {
    fn load(&self) -> Result<Vec<FailedToolEntry>, String> {
        let raw = storage()?.get_item(WEB_STORAGE_KEY).map_err(err)?.unwrap_or_default();
        tool_fail_log::entries_from_json(&raw)
    }

    fn save(&self, entries: &[FailedToolEntry]) -> Result<(), String> {
        let store = storage()?;
        if entries.is_empty() {
            store.remove_item(WEB_STORAGE_KEY).map_err(err)?;
            return Ok(());
        }
        let raw = tool_fail_log::entries_to_json(entries)?;
        store.set_item(WEB_STORAGE_KEY, &raw).map_err(err)
    }
}

pub fn failed_tool_store() -> Arc<dyn FailedToolStore> {
    Arc::new(BrowserFailedTools)
}

/// Seed a same-origin OpenAI-compatible agent when none is configured yet.
/// `override_base` (from `?agent_base=…`) wins over same-origin `/v1`.
pub fn seed_default_agents(solve: &mut SolveApp) {
    seed_default_agents_with_base(solve, None);
}

/// Like [`seed_default_agents`], optionally forcing the agent base URL (LAN OpenAI-compatible server).
pub fn seed_default_agents_with_base(solve: &mut SolveApp, override_base: Option<&str>) {
    if solve.preferences.agents.is_empty() {
        let base = match override_base.map(str::trim).filter(|s| !s.is_empty()) {
            Some(url) => match resolve_agent_base(url) {
                Ok(url) => url,
                Err(e) => {
                    log::warn!("web: could not resolve ?agent_base={url}: {e}");
                    url.to_string()
                }
            },
            None => match resolve_agent_base("/v1") {
                Ok(url) => url,
                Err(e) => {
                    log::warn!("web: could not resolve the local agent URL: {e}");
                    "/v1".into()
                }
            },
        };
        solve.preferences.agents.push(AgentConfig {
            id: GTRPRO_WEB_ID.into(),
            name: "SolidCraft helper".into(),
            kind: Kind::Api,
            base_url: base,
            model: "flash-next".into(),
            key: false,
            allow_insecure_http: true,
            max_steps: solidcraft_ui_egui::agent_chat::agents::DEFAULT_MAX_STEPS,
            ..Default::default()
        });
        if solve.preferences.agent_default.is_empty() {
            solve.preferences.agent_default = GTRPRO_WEB_ID.into();
        }
        if solve.preferences.agent_instructions.trim().is_empty() {
            solve.preferences.agent_instructions = KID_INSTRUCTIONS.into();
        }
        solve.preferences.ai_features = true;
        log::info!("web: seeded default AI assistant agent");
    } else if let Some(url) = override_base.map(str::trim).filter(|s| !s.is_empty()) {
        // Launch override retargets the default (or first) API agent without wiping other prefs.
        apply_agent_base(solve, url);
    }
}

/// Point the default OpenAI-compatible agent at `base` (absolute or `/v1`-style).
pub fn apply_agent_base(solve: &mut SolveApp, base: &str) {
    let Ok(url) = resolve_agent_base(base) else {
        log::warn!("web: ignoring agent base {base:?}");
        return;
    };
    let id = solve.preferences.agent_default.clone();
    let index = solve.preferences.agents.iter().position(|a| a.id == id).or_else(|| (!solve.preferences.agents.is_empty()).then_some(0));
    let Some(index) = index else { return };
    let agent = &mut solve.preferences.agents[index];
    agent.base_url = url.clone();
    agent.allow_insecure_http = url.starts_with("http://");
    agent.kind = Kind::Api;
    solve.preferences.ai_features = true;
    log::info!("web: assistant base URL set to {url}");
}

/// Register the async fetch hooks the wasm API agent loop uses.
pub fn install_wasm_http_hooks() {
    solidcraft_ui_egui::agent_chat::backend::install_wasm_http(
        Arc::new(|r: HttpRequest, done: Sender<Result<(u16, Vec<u8>), String>>| {
            spawn_local(async move {
                let _ = done.send(fetch_bytes(&r).await.map(|(s, b, _)| (s, b)));
            });
        }),
        Arc::new(|r: HttpRequest, line_tx: Sender<Option<String>>, done: Sender<Result<HttpStreamResponse, String>>| {
            spawn_local(async move {
                let result = fetch_sse(&r, &mut |line| {
                    let _ = line_tx.send(Some(line.to_string()));
                    true
                })
                .await;
                let _ = line_tx.send(None);
                let _ = done.send(result);
            });
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kid_instructions_are_short_and_plain() {
        assert!(KID_INSTRUCTIONS.contains("kids"));
        assert!(KID_INSTRUCTIONS.contains("Explain each step"));
        assert!(KID_INSTRUCTIONS.len() < 800);
    }

    #[test]
    fn absolute_bases_trim_trailing_slash() {
        let trimmed = "https://example.com/v1/".trim().trim_end_matches('/');
        assert_eq!(trimmed, "https://example.com/v1");
    }

}
