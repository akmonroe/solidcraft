//! HTTP and secret storage for the in-app AI assistant on Android (the desktop uses the system
//! keychain in `apps/solidcraft/src/main.rs`).

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use solidcraft_ui_egui::agent_chat::backend::{HttpRequest, HttpStreamResponse, Secrets};
use solidcraft_ui_egui::agent_chat::tool_fail_log::{FailedToolEntry, FailedToolStore};

/// API keys for agents, stored as JSON `{"agent_id":"key"}` in app-private settings (never logged).
pub struct FileSecrets {
    path: PathBuf,
}

impl FileSecrets {
    pub fn new(path: PathBuf) -> FileSecrets {
        FileSecrets { path }
    }

    fn read_map(&self) -> Result<HashMap<String, String>, String> {
        if !self.path.is_file() {
            return Ok(HashMap::new());
        }
        let bytes = std::fs::read(&self.path).map_err(|e| e.to_string())?;
        if bytes.is_empty() {
            return Ok(HashMap::new());
        }
        serde_json::from_slice(&bytes).map_err(|e| e.to_string())
    }

    fn write_map(&self, map: &HashMap<String, String>) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let bytes = serde_json::to_vec(map).map_err(|e| e.to_string())?;
        crate::write_atomic(&self.path, &bytes).map_err(|e| e.to_string())
    }
}

impl Secrets for FileSecrets {
    fn get(&self, id: &str) -> Result<Option<String>, String> {
        Ok(self.read_map()?.get(id).cloned())
    }

    fn set(&self, id: &str, secret: &str) -> Result<(), String> {
        let mut map = self.read_map()?;
        map.insert(id.to_string(), secret.to_string());
        self.write_map(&map)
    }

    fn delete(&self, id: &str) -> Result<(), String> {
        let mut map = self.read_map()?;
        map.remove(id);
        self.write_map(&map)
    }
}

fn agent_http_response(r: &HttpRequest) -> Result<ureq::http::Response<ureq::Body>, String> {
    let tls = ureq::tls::TlsConfig::builder()
        .root_certs(ureq::tls::RootCerts::WebPki)
        .unversioned_rustls_crypto_provider(std::sync::Arc::new(rustls::crypto::ring::default_provider()))
        .build();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .tls_config(tls)
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(r.timeout_s.clamp(1, 3600))))
        .timeout_connect(Some(Duration::from_secs(10)))
        .user_agent("SolidCraft")
        .max_redirects(0)
        .build()
        .into();
    if r.method == "POST" {
        let mut req = agent.post(&r.url);
        for (k, v) in &r.headers {
            req = req.header(k, v);
        }
        req.send(r.body.as_deref().unwrap_or_default())
    } else {
        let mut req = agent.get(&r.url);
        for (k, v) in &r.headers {
            req = req.header(k, v);
        }
        req.call()
    }
    .map_err(|e| e.to_string())
}

pub fn agent_http(r: &HttpRequest) -> Result<(u16, Vec<u8>), String> {
    let mut response = agent_http_response(r)?;
    let status = response.status().as_u16();
    let body = response.body_mut().with_config().limit(16 << 20).read_to_vec().map_err(|e| e.to_string())?;
    Ok((status, body))
}

pub fn agent_http_stream(r: &HttpRequest, on_line: &mut dyn FnMut(&str) -> bool) -> Result<HttpStreamResponse, String> {
    let mut response = agent_http_response(r)?;
    let status = response.status().as_u16();
    let content_type = response.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    if status == 200 && content_type.to_ascii_lowercase().contains("text/event-stream") {
        let reader = response.body_mut().with_config().limit(64 << 20).reader();
        solidcraft_ui_egui::agent_chat::backend::read_sse_lines(reader, on_line)?;
        Ok(HttpStreamResponse { status, content_type, streamed: true, body: Vec::new() })
    } else {
        let body = response.body_mut().with_config().limit(16 << 20).read_to_vec().map_err(|e| e.to_string())?;
        Ok(HttpStreamResponse { status, content_type, streamed: false, body })
    }
}

/// Failed tool commands next to agent-keys.json.
pub struct FileFailedTools {
    path: PathBuf,
}

impl FileFailedTools {
    pub fn new(path: PathBuf) -> FileFailedTools {
        FileFailedTools { path }
    }
}

impl FailedToolStore for FileFailedTools {
    fn load(&self) -> Result<Vec<FailedToolEntry>, String> {
        if !self.path.is_file() {
            return Ok(Vec::new());
        }
        let bytes = std::fs::read(&self.path).map_err(|e| e.to_string())?;
        if bytes.is_empty() {
            return Ok(Vec::new());
        }
        serde_json::from_slice(&bytes).map_err(|e| e.to_string())
    }

    fn save(&self, entries: &[FailedToolEntry]) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let bytes = serde_json::to_vec(entries).map_err(|e| e.to_string())?;
        crate::write_atomic(&self.path, &bytes).map_err(|e| e.to_string())
    }
}

/// Default API agents on a fresh install when nothing is configured yet. When agents are already
/// stored, an untouched 0.58.x gtrpro seed is moved onto the logging proxy (see [`crate::agent_seed`]).
pub fn seed_default_agents(solve: &mut solidcraft_ui_egui::SolveApp) {
    use crate::agent_seed::{self, GTRPRO_ID};
    use solidcraft_ui_egui::agent_chat::agents::{AgentConfig, Kind};

    if !solve.preferences.agents.is_empty() {
        migrate_seeded_gtrpro(&mut solve.preferences.agents);
        return;
    }
    let gtrpro = agent_seed::gtrpro_urls();
    solve.preferences.agents.push(AgentConfig {
        id: GTRPRO_ID.into(),
        name: "gtrpro (local)".into(),
        kind: Kind::Api,
        base_url: gtrpro.base_url.into(),
        alternate_base_url: gtrpro.alternate_base_url.into(),
        model: "flash-next".into(),
        key: true,
        // The proxy is HTTPS; the alternate direct endpoint is HTTP, so consent stays on.
        allow_insecure_http: true,
        max_steps: solidcraft_ui_egui::agent_chat::agents::DEFAULT_MAX_STEPS,
        ..Default::default()
    });
    solve.preferences.agents.push(AgentConfig {
        id: "hosted".into(),
        name: "Hosted".into(),
        kind: Kind::Api,
        base_url: "https://api.openai.com/v1".into(),
        model: "gpt-4o".into(),
        key: true,
        max_steps: solidcraft_ui_egui::agent_chat::agents::DEFAULT_MAX_STEPS,
        ..Default::default()
    });
    if solve.preferences.agent_default.is_empty() {
        solve.preferences.agent_default = GTRPRO_ID.into();
    }
    solve.preferences.ai_features = true;
    if let Some(secrets) = &solve.services.secrets
        && let Err(e) = secrets.set(GTRPRO_ID, "local")
    {
        log::warn!("Android: the local agent key was not stored: {e}");
    }
    log::info!("Android: seeded default AI assistant agents");
}

/// Move an untouched 0.58.x gtrpro seed onto the logging proxy. A user-edited agent is left alone.
/// The direct `:8000` URL becomes the alternate so a connect failure retries there once.
fn migrate_seeded_gtrpro(agents: &mut [solidcraft_ui_egui::agent_chat::agents::AgentConfig]) {
    for agent in agents {
        let Some(urls) = crate::agent_seed::migrate_gtrpro_urls(&agent.id, &agent.base_url) else {
            continue;
        };
        agent.base_url = urls.base_url.into();
        agent.alternate_base_url = urls.alternate_base_url.into();
        agent.allow_insecure_http = true;
        log::info!("Android: moved seeded gtrpro agent to the logging proxy");
    }
}
