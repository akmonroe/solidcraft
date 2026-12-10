//! HTTP and secret storage for the in-app AI assistant on Android (the desktop uses the system
//! keychain in `apps/solidcraft/src/main.rs`).

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use solidcraft_ui_egui::agent_chat::backend::{HttpRequest, HttpStreamResponse, Secrets};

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
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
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
    use std::io::BufRead;
    let mut response = agent_http_response(r)?;
    let status = response.status().as_u16();
    let content_type = response.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    if status == 200 && content_type.to_ascii_lowercase().contains("text/event-stream") {
        let reader = response.body_mut().with_config().limit(64 << 20).reader();
        let mut lines = std::io::BufReader::new(reader);
        let mut line = String::new();
        loop {
            line.clear();
            match lines.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {
                    let trimmed = line.trim_end_matches(['\r', '\n']);
                    if !on_line(trimmed) {
                        break;
                    }
                }
                Err(e) => return Err(e.to_string()),
            }
        }
        Ok(HttpStreamResponse { status, content_type, streamed: true, body: Vec::new() })
    } else {
        let body = response.body_mut().with_config().limit(16 << 20).read_to_vec().map_err(|e| e.to_string())?;
        Ok(HttpStreamResponse { status, content_type, streamed: false, body })
    }
}

/// Default API agents on a fresh install when nothing is configured yet.
pub fn seed_default_agents(solve: &mut solidcraft_ui_egui::SolveApp) {
    use solidcraft_ui_egui::agent_chat::agents::{AgentConfig, Kind};
    if !solve.preferences.agents.is_empty() {
        return;
    }
    solve.preferences.agents.push(AgentConfig {
        id: "gtrpro".into(),
        name: "gtrpro (local)".into(),
        kind: Kind::Api,
        base_url: "http://akmonroe-gtrpro.taile42652.ts.net:8000/v1".into(),
        alternate_base_url: "http://100.91.116.22:8000/v1".into(),
        model: "flash-next".into(),
        key: true,
        allow_insecure_http: true,
        ..Default::default()
    });
    solve.preferences.agents.push(AgentConfig {
        id: "hosted".into(),
        name: "Hosted".into(),
        kind: Kind::Api,
        base_url: "https://api.openai.com/v1".into(),
        model: "gpt-4o".into(),
        key: true,
        ..Default::default()
    });
    if solve.preferences.agent_default.is_empty() {
        solve.preferences.agent_default = "gtrpro".into();
    }
    if solve.preferences.agent_chat_turn_limit == 0 {
        solve.preferences.agent_chat_turn_limit = 25;
    }
    solve.preferences.ai_features = true;
    if let Some(secrets) = &solve.services.secrets
        && let Err(e) = secrets.set("gtrpro", "local")
    {
        log::warn!("Android: the local agent key was not stored: {e}");
    }
    log::info!("Android: seeded default AI assistant agents");
}