use crate::error::AppError;
use reqwest::{Client, StatusCode};
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::RwLock;
use url::Url;

#[derive(Clone)]
pub struct CachedRobots {
    pub fetched_at: Instant,
    pub policy: RobotsPolicy,
}

#[derive(Clone, Debug)]
pub struct RobotsPolicy {
    allow_all: bool,
    groups: Vec<RobotsGroup>,
}

#[derive(Clone, Debug)]
struct RobotsGroup {
    agents: Vec<String>,
    rules: Vec<RobotsRule>,
}

#[derive(Clone, Debug)]
struct RobotsRule {
    allow: bool,
    path: String,
}

pub async fn enforce(
    client: &Client,
    cache: &Arc<RwLock<HashMap<String, CachedRobots>>>,
    url: &Url,
    user_agent: &str,
    override_enabled: bool,
    cache_ttl: Duration,
) -> Result<(), AppError> {
    if override_enabled {
        tracing::warn!(url = %url, "robots override enabled");
        return Ok(());
    }

    let origin_key = origin_key(url);

    if let Some(entry) = {
        let guard = cache.read().await;
        guard.get(&origin_key).cloned()
    } {
        if entry.fetched_at.elapsed() <= cache_ttl {
            if !entry.policy.is_allowed(user_agent, url) {
                return Err(AppError::forbidden(
                    "ROBOTS_BLOCKED",
                    "robots.txt disallows this URL for the current crawler",
                ));
            }
            return Ok(());
        }
    }

    let policy = fetch_policy(client, url, user_agent).await?;

    if !policy.is_allowed(user_agent, url) {
        return Err(AppError::forbidden(
            "ROBOTS_BLOCKED",
            "robots.txt disallows this URL for the current crawler",
        ));
    }

    let entry = CachedRobots {
        fetched_at: Instant::now(),
        policy: policy.clone(),
    };

    let mut guard = cache.write().await;
    guard.insert(origin_key, entry);

    Ok(())
}

async fn fetch_policy(
    client: &Client,
    url: &Url,
    user_agent: &str,
) -> Result<RobotsPolicy, AppError> {
    let robots_url = robots_url(url)?;

    let response = client
        .get(robots_url.clone())
        .header(reqwest::header::USER_AGENT, user_agent)
        .send()
        .await
        .map_err(|error| AppError::fetch_failed(format!("Failed to fetch robots.txt: {error}")))?;

    match response.status() {
        StatusCode::NOT_FOUND | StatusCode::GONE => {
            return Ok(RobotsPolicy::allow_all());
        }
        status if status.is_success() => {
            let body = response.text().await.map_err(|error| {
                AppError::fetch_failed(format!("Failed to read robots.txt: {error}"))
            })?;
            return parse_robots(&body)
                .map_err(|error| AppError::bad_request("ROBOTS_PARSE_FAILED", error));
        }
        status => {
            return Err(AppError::forbidden(
                "ROBOTS_FETCH_FAILED",
                format!("robots.txt unavailable at {robots_url}: {status}"),
            ));
        }
    }
}

fn robots_url(url: &Url) -> Result<Url, AppError> {
    let mut robots = url.clone();
    robots.set_path("/robots.txt");
    robots.set_query(None);
    robots.set_fragment(None);
    Ok(robots)
}

fn parse_robots(input: &str) -> Result<RobotsPolicy, String> {
    let mut groups = Vec::new();
    let mut current_agents: Vec<String> = Vec::new();
    let mut current_rules: Vec<RobotsRule> = Vec::new();

    for raw_line in input.lines() {
        let line = strip_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }

        let (field, value) = line
            .split_once(':')
            .ok_or_else(|| format!("invalid robots.txt line: {raw_line}"))?;
        let field = field.trim().to_ascii_lowercase();
        let value = value.trim().to_string();

        match field.as_str() {
            "user-agent" => {
                if !current_rules.is_empty() && !current_agents.is_empty() {
                    groups.push(RobotsGroup {
                        agents: std::mem::take(&mut current_agents),
                        rules: std::mem::take(&mut current_rules),
                    });
                }
                current_agents.push(value.to_ascii_lowercase());
            }
            "allow" => {
                if !current_agents.is_empty() {
                    current_rules.push(RobotsRule {
                        allow: true,
                        path: value,
                    });
                }
            }
            "disallow" => {
                if !current_agents.is_empty() {
                    current_rules.push(RobotsRule {
                        allow: false,
                        path: value,
                    });
                }
            }
            _ => {}
        }
    }

    if !current_agents.is_empty() {
        groups.push(RobotsGroup {
            agents: current_agents,
            rules: current_rules,
        });
    }

    Ok(RobotsPolicy {
        allow_all: groups.is_empty(),
        groups,
    })
}

fn strip_comment(line: &str) -> &str {
    line.split_once('#').map(|(head, _)| head).unwrap_or(line)
}

fn origin_key(url: &Url) -> String {
    let port =
        url.port_or_known_default()
            .unwrap_or_else(|| if url.scheme() == "https" { 443 } else { 80 });
    format!("{}://{}:{port}", url.scheme(), url.host_str().unwrap_or(""))
}

impl RobotsPolicy {
    fn allow_all() -> Self {
        Self {
            allow_all: true,
            groups: Vec::new(),
        }
    }

    fn is_allowed(&self, user_agent: &str, url: &Url) -> bool {
        if self.allow_all {
            return true;
        }

        let path = path_for_matching(url);
        let ua = user_agent.to_ascii_lowercase();

        let matched_groups: Vec<&RobotsGroup> = self
            .groups
            .iter()
            .filter(|group| group.agents.iter().any(|agent| agent_matches(agent, &ua)))
            .collect();

        let groups_to_use: Vec<&RobotsGroup> = if matched_groups.is_empty() {
            let wildcard_groups: Vec<&RobotsGroup> = self
                .groups
                .iter()
                .filter(|group| group.agents.iter().any(|agent| agent == "*"))
                .collect();

            if wildcard_groups.is_empty() {
                return true;
            }

            wildcard_groups
        } else {
            matched_groups
        };

        let mut best: Option<(usize, bool)> = None;

        for group in groups_to_use {
            for rule in &group.rules {
                if rule_matches(rule, &path) {
                    let len = rule.path.len();
                    match best {
                        None => best = Some((len, rule.allow)),
                        Some((best_len, best_allow)) => {
                            if len > best_len || (len == best_len && rule.allow && !best_allow) {
                                best = Some((len, rule.allow));
                            }
                        }
                    }
                }
            }
        }

        best.map(|(_, allow)| allow).unwrap_or(true)
    }
}

fn agent_matches(agent: &str, user_agent: &str) -> bool {
    let agent = agent.trim();
    agent == "*" || user_agent.contains(agent)
}

fn path_for_matching(url: &Url) -> String {
    match url.query() {
        Some(query) => format!("{}?{query}", url.path()),
        None => url.path().to_string(),
    }
}

fn rule_matches(rule: &RobotsRule, path: &str) -> bool {
    if rule.path.is_empty() {
        return true;
    }

    path.starts_with(&rule.path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_matches_rules() {
        let policy = parse_robots(
            r#"
            User-agent: VexisBot
            Disallow: /private
            Allow: /private/public
            "#,
        )
        .unwrap();

        let private = Url::parse("https://example.com/private/one").unwrap();
        let public = Url::parse("https://example.com/private/public/article").unwrap();

        assert!(!policy.is_allowed("VexisBot/1.0", &private));
        assert!(policy.is_allowed("VexisBot/1.0", &public));
    }

    #[test]
    fn wildcard_group_applies_when_no_specific_match_exists() {
        let policy = parse_robots(
            r#"
            User-agent: *
            Disallow: /tmp
            "#,
        )
        .unwrap();

        let tmp = Url::parse("https://example.com/tmp").unwrap();
        assert!(!policy.is_allowed("VexisBot/1.0", &tmp));
    }
}
