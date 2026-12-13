//! SolidCraft Android assistant transport: [`craft_android::agent_http`] adapted to the chat
//! backend types, plus the product's default agent seed (gtrpro / hosted).
//!
//! Tool lists stay in SolidCraft's in-process control/MCP path (`agent_chat`), not in craft-android.

use solidcraft_ui_egui::SolveApp;
use solidcraft_ui_egui::agent_chat::backend::{HttpRequest, HttpStreamResponse, Secrets};

pub use craft_android::agent_http::{FileSecrets as CraftFileSecrets, set_user_agent};

/// Failed tool commands next to agent-keys.json (atomic JSON under app settings).
pub use solidcraft_ui_egui::agent_chat::tool_fail_log::JsonFileStore as FileFailedTools;

/// Context-window compaction used by the shared API client (prefs: Assistant agent settings).
pub use solidcraft_ui_egui::agent_chat::compact;

/// API keys for agents, stored via [`craft_android::agent_http::FileSecrets`].
pub struct FileSecrets {
    inner: CraftFileSecrets,
}

impl FileSecrets {
    pub fn new(path: std::path::PathBuf) -> FileSecrets {
        FileSecrets { inner: CraftFileSecrets::new(path) }
    }
}

impl Secrets for FileSecrets {
    fn get(&self, id: &str) -> Result<Option<String>, String> {
        self.inner.get(id)
    }

    fn set(&self, id: &str, secret: &str) -> Result<(), String> {
        self.inner.set(id, secret)
    }

    fn delete(&self, id: &str) -> Result<(), String> {
        self.inner.delete(id)
    }
}

fn to_craft(r: &HttpRequest) -> craft_android::agent_http::Request {
    craft_android::agent_http::Request {
        method: r.method.to_string(),
        url: r.url.clone(),
        headers: r.headers.clone(),
        body: r.body.clone(),
        timeout_s: r.timeout_s,
    }
}

pub fn agent_http(r: &HttpRequest) -> Result<(u16, Vec<u8>), String> {
    let response = craft_android::agent_http::request(&to_craft(r))?;
    Ok((response.status, response.body))
}

pub fn agent_http_stream(r: &HttpRequest, on_line: &mut dyn FnMut(&str) -> bool) -> Result<HttpStreamResponse, String> {
    let response = craft_android::agent_http::request_stream(&to_craft(r), on_line)?;
    Ok(HttpStreamResponse {
        status: response.status,
        content_type: response.content_type,
        streamed: response.streamed,
        body: response.body,
    })
}

/// Default API agents on a fresh install when nothing is configured yet. When agents are already
/// stored, an untouched 0.58.x gtrpro seed is moved onto the logging proxy (see [`crate::agent_seed`]).
pub fn seed_default_agents(solve: &mut SolveApp) {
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
