//! Seeded gtrpro assistant endpoint: the logging proxy, and the rule that moves an untouched
//! 0.58.x seed onto it without changing a user-edited agent.

/// The seeded local assistant's id.
pub const GTRPRO_ID: &str = "gtrpro";

/// Logging proxy on gtrpro: injects auth and records tool calls (`flash-next`).
pub const GTRPRO_PROXY_BASE_URL: &str = "https://akmonroe-gtrpro.taile42652.ts.net:9443/v1";

/// Direct model endpoint. Used as the alternate URL when the proxy cannot be reached, and as the
/// base URL the 0.58.x seed wrote.
pub const GTRPRO_DIRECT_BASE_URL: &str = "http://akmonroe-gtrpro.taile42652.ts.net:8000/v1";

/// The URLs to store for a fresh or migrated gtrpro agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GtrproUrls {
    pub base_url: &'static str,
    pub alternate_base_url: &'static str,
}

/// Fresh-install and post-migration URLs: proxy first, direct endpoint as fallback.
pub fn gtrpro_urls() -> GtrproUrls {
    GtrproUrls { base_url: GTRPRO_PROXY_BASE_URL, alternate_base_url: GTRPRO_DIRECT_BASE_URL }
}

fn same_endpoint(a: &str, b: &str) -> bool {
    a.trim().trim_end_matches('/') == b.trim().trim_end_matches('/')
}

/// True when `id` and `base_url` still match the untouched 0.58.x seeded gtrpro agent.
pub fn is_untouched_gtrpro_seed(id: &str, base_url: &str) -> bool {
    id == GTRPRO_ID && same_endpoint(base_url, GTRPRO_DIRECT_BASE_URL)
}

/// When the saved agent is still the untouched 0.58.x seed, the URLs to write. `None` when the
/// agent was edited or is already on the proxy.
pub fn migrate_gtrpro_urls(id: &str, base_url: &str) -> Option<GtrproUrls> {
    is_untouched_gtrpro_seed(id, base_url).then(gtrpro_urls)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untouched_seed_moves_to_the_proxy_and_keeps_the_direct_fallback() {
        let urls = migrate_gtrpro_urls(GTRPRO_ID, GTRPRO_DIRECT_BASE_URL).expect("untouched seed migrates");
        assert_eq!(urls.base_url, GTRPRO_PROXY_BASE_URL);
        assert_eq!(urls.alternate_base_url, GTRPRO_DIRECT_BASE_URL);
        assert!(migrate_gtrpro_urls(GTRPRO_ID, "http://akmonroe-gtrpro.taile42652.ts.net:8000/v1/").is_some());
        assert!(migrate_gtrpro_urls(GTRPRO_ID, "  http://akmonroe-gtrpro.taile42652.ts.net:8000/v1  ").is_some());
    }

    #[test]
    fn a_user_edited_or_already_migrated_agent_is_left_alone() {
        assert!(migrate_gtrpro_urls(GTRPRO_ID, GTRPRO_PROXY_BASE_URL).is_none());
        assert!(migrate_gtrpro_urls(GTRPRO_ID, "https://example.com/v1").is_none());
        assert!(migrate_gtrpro_urls(GTRPRO_ID, "http://100.91.116.22:8000/v1").is_none());
        assert!(migrate_gtrpro_urls("hosted", GTRPRO_DIRECT_BASE_URL).is_none());
        assert!(migrate_gtrpro_urls("gtrpro-custom", GTRPRO_DIRECT_BASE_URL).is_none());
    }
}
