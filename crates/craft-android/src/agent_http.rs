//! HTTPS helpers for in-app AI assistants on Android (webpki roots; no platform verifier AAR).
//!
//! Each app adapts these into its own chat UI types. Tool lists stay with the app (MCP / control
//! commands), not in this crate.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

static USER_AGENT: OnceLock<&'static str> = OnceLock::new();

/// Set the User-Agent for assistant HTTPS (call once from the product entry).
pub fn set_user_agent(agent: &'static str) {
    let _ = USER_AGENT.set(agent);
}

fn user_agent() -> &'static str {
    USER_AGENT.get().copied().unwrap_or(crate::HostConfig::SOLIDCRAFT.user_agent)
}

/// One outbound HTTP request (app chat backends map their own types onto this).
#[derive(Clone, Debug)]
pub struct Request {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub timeout_s: u64,
}

/// A completed response.
#[derive(Clone, Debug)]
pub struct Response {
    pub status: u16,
    pub content_type: String,
    /// True when the body was consumed as an SSE stream via [`request_stream`].
    pub streamed: bool,
    pub body: Vec<u8>,
}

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

    pub fn get(&self, id: &str) -> Result<Option<String>, String> {
        Ok(self.read_map()?.get(id).cloned())
    }

    pub fn set(&self, id: &str, secret: &str) -> Result<(), String> {
        let mut map = self.read_map()?;
        map.insert(id.to_string(), secret.to_string());
        self.write_map(&map)
    }

    pub fn delete(&self, id: &str) -> Result<(), String> {
        let mut map = self.read_map()?;
        map.remove(id);
        self.write_map(&map)
    }
}

fn call(r: &Request) -> Result<ureq::http::Response<ureq::Body>, String> {
    let tls = ureq::tls::TlsConfig::builder()
        .root_certs(ureq::tls::RootCerts::WebPki)
        .unversioned_rustls_crypto_provider(std::sync::Arc::new(rustls::crypto::ring::default_provider()))
        .build();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .tls_config(tls)
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(r.timeout_s.clamp(1, 3600))))
        .timeout_connect(Some(Duration::from_secs(10)))
        .user_agent(user_agent())
        .max_redirects(0)
        .build()
        .into();
    if r.method.eq_ignore_ascii_case("POST") {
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

/// Send `r` and return status + body (capped at 16 MiB).
pub fn request(r: &Request) -> Result<Response, String> {
    let mut response = call(r)?;
    let status = response.status().as_u16();
    let content_type = response.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let body = response.body_mut().with_config().limit(16 << 20).read_to_vec().map_err(|e| e.to_string())?;
    Ok(Response { status, content_type, streamed: false, body })
}

/// Send `r`; if the reply is `text/event-stream`, call `on_line` for each SSE line until it
/// returns false. Otherwise return the body like [`request`].
pub fn request_stream(r: &Request, on_line: &mut dyn FnMut(&str) -> bool) -> Result<Response, String> {
    let mut response = call(r)?;
    let status = response.status().as_u16();
    let content_type = response.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    if status == 200 && content_type.to_ascii_lowercase().contains("text/event-stream") {
        let reader = response.body_mut().with_config().limit(64 << 20).reader();
        read_sse_lines(reader, on_line)?;
        Ok(Response { status, content_type, streamed: true, body: Vec::new() })
    } else {
        let body = response.body_mut().with_config().limit(16 << 20).read_to_vec().map_err(|e| e.to_string())?;
        Ok(Response { status, content_type, streamed: false, body })
    }
}

/// Read SSE-ish lines from `reader`, invoking `on_line` for each (including empty). Stops when
/// `on_line` returns false or the stream ends.
pub fn read_sse_lines(mut reader: impl std::io::Read, on_line: &mut dyn FnMut(&str) -> bool) -> Result<(), String> {
    use std::io::BufRead;
    let mut lines = std::io::BufReader::new(&mut reader);
    let mut buf = String::new();
    loop {
        buf.clear();
        let n = lines.read_line(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        let line = buf.trim_end_matches(['\r', '\n']);
        if !on_line(line) {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_secrets_round_trip_in_a_temp_dir() {
        let dir = std::env::temp_dir().join(format!("craft-android-secrets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("keys.json");
        let secrets = FileSecrets::new(path);
        assert_eq!(secrets.get("a").unwrap(), None);
        secrets.set("a", "secret").unwrap();
        assert_eq!(secrets.get("a").unwrap().as_deref(), Some("secret"));
        secrets.delete("a").unwrap();
        assert_eq!(secrets.get("a").unwrap(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
