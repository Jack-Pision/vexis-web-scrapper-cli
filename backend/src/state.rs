use crate::robots::CachedRobots;
use reqwest::Client;
use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::RwLock;

#[derive(Clone)]
pub struct AppState {
    pub client: Client,
    pub robots_cache: Arc<RwLock<HashMap<String, CachedRobots>>>,
    pub browser_path: PathBuf,
    pub browser_user_agent: String,
    pub render_timeout: Duration,
    pub virtual_time_budget: Duration,
    pub robots_override: bool,
    pub robots_cache_ttl: Duration,
}

impl AppState {
    pub fn new(client: Client) -> Self {
        Self {
            client,
            robots_cache: Arc::new(RwLock::new(HashMap::new())),
            browser_path: std::env::var("VEXIS_BROWSER_PATH")
                .map(PathBuf::from)
                .unwrap_or_else(|_| PathBuf::from("google-chrome")),
            browser_user_agent: std::env::var("VEXIS_USER_AGENT")
                .unwrap_or_else(|_| "VexisBot/1.0 (+https://github.com)".to_string()),
            render_timeout: Duration::from_secs(
                std::env::var("VEXIS_RENDER_TIMEOUT_SECS")
                    .ok()
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(100),
            ),
            virtual_time_budget: Duration::from_secs(
                std::env::var("VEXIS_VIRTUAL_TIME_BUDGET_SECS")
                    .ok()
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(50),
            ),
            robots_override: matches!(
                std::env::var("VEXIS_ROBOTS_OVERRIDE")
                    .unwrap_or_else(|_| "false".to_string())
                    .to_ascii_lowercase()
                    .as_str(),
                "1" | "true" | "yes" | "on"
            ),
            robots_cache_ttl: Duration::from_secs(
                std::env::var("VEXIS_ROBOTS_CACHE_TTL_SECS")
                    .ok()
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(86_400),
            ),
        }
    }
}
