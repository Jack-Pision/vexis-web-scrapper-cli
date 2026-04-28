use crate::{
    error::AppError,
    models::{ContentBlock, ContentDocument, ImageItem, LinkItem, ScrapeRequest, ScrapeResponse},
    robots,
    state::AppState,
};
use chrono::{DateTime, NaiveDate, Utc};
use scraper::{ElementRef, Html, Selector};
use std::{net::IpAddr, path::Path, process::Stdio, time::Duration};
use tokio::{process::Command, time::timeout};
use url::Url;

pub async fn scrape_url(
    state: &AppState,
    request: ScrapeRequest,
) -> Result<ScrapeResponse, AppError> {
    let parsed_url = validate_url(&request.url).await?;

    robots::enforce(
        &state.client,
        &state.robots_cache,
        &parsed_url,
        &state.browser_user_agent,
        state.robots_override,
        state.robots_cache_ttl,
    )
    .await?;

    let rendered = render_page(
        &state.browser_path,
        &parsed_url,
        &state.browser_user_agent,
        state.render_timeout,
        state.virtual_time_budget,
    )
    .await?;

    parse_document(&parsed_url, &rendered)
}

async fn validate_url(input: &str) -> Result<Url, AppError> {
    let parsed = Url::parse(input)
        .map_err(|error| AppError::bad_request("INVALID_URL", format!("Invalid URL: {error}")))?;

    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err(AppError::bad_request(
            "INVALID_URL",
            "URL must start with http:// or https://",
        ));
    }

    let host = parsed
        .host_str()
        .ok_or_else(|| AppError::bad_request("INVALID_URL", "URL must include a host"))?
        .to_string();

    if is_blocked_host(&host) {
        return Err(AppError::bad_request(
            "SSRF_BLOCKED",
            "Local and private targets are not allowed",
        ));
    }

    if let Ok(ip) = host.parse::<IpAddr>() {
        if is_blocked_ip(ip) {
            return Err(AppError::bad_request(
                "SSRF_BLOCKED",
                "Local and private targets are not allowed",
            ));
        }
        return Ok(parsed);
    }

    let port = parsed.port_or_known_default().unwrap_or(80);
    let mut resolved = tokio::net::lookup_host((host.as_str(), port))
        .await
        .map_err(|error| {
            AppError::bad_request("INVALID_URL", format!("Failed to resolve host: {error}"))
        })?;

    if resolved.any(|socket_addr| is_blocked_ip(socket_addr.ip())) {
        return Err(AppError::bad_request(
            "SSRF_BLOCKED",
            "Local and private targets are not allowed",
        ));
    }

    Ok(parsed)
}

fn is_blocked_host(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "localhost" | "127.0.0.1" | "0.0.0.0" | "::1"
    ) || lower.ends_with(".localhost")
}

fn is_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_broadcast()
                || ip.is_multicast()
                || ip.is_documentation()
                || ip.is_unspecified()
                || ip.octets()[0] == 100 && (64..=127).contains(&ip.octets()[1])
        }
        IpAddr::V6(ip) => {
            ip.is_loopback()
                || ip.is_unique_local()
                || ip.is_unicast_link_local()
                || ip.is_multicast()
                || ip.is_unspecified()
        }
    }
}

async fn render_page(
    browser_path: &Path,
    url: &Url,
    user_agent: &str,
    render_timeout: Duration,
    virtual_time_budget: Duration,
) -> Result<String, AppError> {
    let profile_dir = BrowserProfileDir(create_profile_dir()?);
    let timeout_ms = duration_to_millis(render_timeout);
    let budget_ms = duration_to_millis(virtual_time_budget);

    let mut command = Command::new(browser_path);
    command
        .arg("--headless")
        .arg("--no-sandbox")
        .arg("--disable-gpu")
        .arg("--disable-dev-shm-usage")
        .arg("--disable-extensions")
        .arg("--disable-background-networking")
        .arg("--disable-default-apps")
        .arg("--disable-sync")
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg("--run-all-compositor-stages-before-draw")
        .arg("--hide-scrollbars")
        .arg("--window-size=1440,2400")
        .arg(format!("--user-agent={user_agent}"))
        .arg(format!("--user-data-dir={}", profile_dir.path().display()))
        .arg(format!("--timeout={timeout_ms}"))
        .arg(format!("--virtual-time-budget={budget_ms}"))
        .arg("--dump-dom")
        .arg(url.as_str())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let output = timeout(render_timeout, command.output())
        .await
        .map_err(|_| {
            AppError::render_failed(format!("Browser render timed out after {} ms", timeout_ms))
        })?
        .map_err(|error| AppError::render_failed(format!("Failed to launch browser: {error}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let message = if stderr.is_empty() {
            format!("Browser exited with status {}", output.status)
        } else {
            format!("Browser failed: {stderr}")
        };
        return Err(AppError::render_failed(message));
    }

    let dom = String::from_utf8(output.stdout).map_err(|error| {
        AppError::render_failed(format!("Browser returned invalid UTF-8: {error}"))
    })?;

    if dom.trim().is_empty() {
        return Err(AppError::render_failed(
            "Browser returned an empty document",
        ));
    }

    Ok(dom)
}

struct BrowserProfileDir(std::path::PathBuf);

impl BrowserProfileDir {
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for BrowserProfileDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn create_profile_dir() -> Result<std::path::PathBuf, AppError> {
    let profile_dir = std::env::temp_dir().join(format!(
        "vexis-browser-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|error| AppError::render_failed(format!(
                "Failed to create browser profile: {error}"
            )))?
            .as_millis()
    ));

    std::fs::create_dir_all(&profile_dir).map_err(|error| {
        AppError::render_failed(format!("Failed to create browser profile: {error}"))
    })?;

    Ok(profile_dir)
}

fn duration_to_millis(duration: Duration) -> u64 {
    duration
        .as_millis()
        .min(u128::from(u64::MAX))
        .try_into()
        .unwrap_or(u64::MAX)
}

fn parse_document(url: &Url, body: &str) -> Result<ScrapeResponse, AppError> {
    let document = Html::parse_document(body);
    let root = select_content_root(&document);

    let canonical_url = extract_canonical_url(&document, url);
    let title = extract_title(&document, &root);
    let description = extract_description(&document);
    let author = extract_author(&document, &root);
    let published_at = extract_published_at(&document, &root);
    let updated_at = extract_updated_at(&document, &root);
    let content = collect_content(&root, url);
    let links = collect_links(&root, url);
    let images = collect_images(&root, url);

    if content.blocks.is_empty() || content.text.trim().is_empty() {
        return Err(AppError::bad_request(
            "EMPTY_CONTENT",
            "No readable content could be extracted from this page",
        ));
    }

    let word_count = content.text.split_whitespace().count();

    Ok(ScrapeResponse {
        canonical_url,
        title,
        description,
        author,
        published_at,
        updated_at,
        content: ContentDocument {
            text: content.text,
            blocks: content.blocks,
        },
        links,
        images,
        word_count,
    })
}

struct SelectorQuery {
    selector: &'static str,
    attr: Option<&'static str>,
}

fn select_content_root(document: &Html) -> ElementRef<'_> {
    for selector in ["article", "main", "[role='main']"] {
        if let Ok(selector) = Selector::parse(selector) {
            if let Some(element) = document.select(&selector).next() {
                return element;
            }
        }
    }

    if let Ok(selector) = Selector::parse("body") {
        if let Some(element) = document.select(&selector).next() {
            return element;
        }
    }

    document.root_element()
}

fn extract_title(document: &Html, root: &ElementRef<'_>) -> String {
    first_value_document(
        document,
        &[SelectorQuery {
            selector: "title",
            attr: None,
        }],
    )
    .or_else(|| first_text_root(root, &["h1"]))
    .unwrap_or_default()
}

fn extract_description(document: &Html) -> Option<String> {
    first_value_document(
        document,
        &[
            SelectorQuery {
                selector: "meta[name='description']",
                attr: Some("content"),
            },
            SelectorQuery {
                selector: "meta[property='og:description']",
                attr: Some("content"),
            },
            SelectorQuery {
                selector: "meta[name='twitter:description']",
                attr: Some("content"),
            },
        ],
    )
}

fn extract_canonical_url(document: &Html, base: &Url) -> String {
    let canonical = first_value_document(
        document,
        &[
            SelectorQuery {
                selector: "link[rel='canonical']",
                attr: Some("href"),
            },
            SelectorQuery {
                selector: "meta[property='og:url']",
                attr: Some("content"),
            },
        ],
    );

    canonical
        .and_then(|value| {
            resolve_url(base, &value)
                .map(|url| url.to_string())
                .or(Some(value))
        })
        .unwrap_or_else(|| base.as_str().to_string())
}

fn extract_author(document: &Html, root: &ElementRef<'_>) -> Option<String> {
    first_value_document(
        document,
        &[
            SelectorQuery {
                selector: "meta[name='author']",
                attr: Some("content"),
            },
            SelectorQuery {
                selector: "meta[property='article:author']",
                attr: Some("content"),
            },
            SelectorQuery {
                selector: "meta[name='parsely-author']",
                attr: Some("content"),
            },
        ],
    )
    .or_else(|| {
        first_text_root(
            root,
            &[
                "[rel='author']",
                "[itemprop='author']",
                "[data-author]",
                ".author",
                ".byline",
            ],
        )
    })
}

fn extract_published_at(document: &Html, root: &ElementRef<'_>) -> Option<DateTime<Utc>> {
    extract_datetime(
        document,
        root,
        &[
            SelectorQuery {
                selector: "meta[property='article:published_time']",
                attr: Some("content"),
            },
            SelectorQuery {
                selector: "meta[property='og:published_time']",
                attr: Some("content"),
            },
            SelectorQuery {
                selector: "meta[name='published_time']",
                attr: Some("content"),
            },
        ],
    )
}

fn extract_updated_at(document: &Html, root: &ElementRef<'_>) -> Option<DateTime<Utc>> {
    extract_datetime(
        document,
        root,
        &[
            SelectorQuery {
                selector: "meta[property='article:modified_time']",
                attr: Some("content"),
            },
            SelectorQuery {
                selector: "meta[property='og:updated_time']",
                attr: Some("content"),
            },
            SelectorQuery {
                selector: "meta[name='lastupdated']",
                attr: Some("content"),
            },
        ],
    )
}

fn extract_datetime(
    document: &Html,
    root: &ElementRef<'_>,
    selectors: &[SelectorQuery],
) -> Option<DateTime<Utc>> {
    first_value_document(document, selectors)
        .or_else(|| {
            first_value_root(
                root,
                &[SelectorQuery {
                    selector: "time[datetime]",
                    attr: Some("datetime"),
                }],
            )
        })
        .and_then(|value| parse_datetime_candidate(&value))
}

fn parse_datetime_candidate(value: &str) -> Option<DateTime<Utc>> {
    let trimmed = value.trim();

    if let Ok(parsed) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(parsed.with_timezone(&Utc));
    }

    if let Ok(date) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
        let naive = date.and_hms_opt(0, 0, 0)?;
        return Some(DateTime::<Utc>::from_naive_utc_and_offset(naive, Utc));
    }

    None
}

fn first_value_document(document: &Html, selectors: &[SelectorQuery]) -> Option<String> {
    for query in selectors {
        let Ok(selector) = Selector::parse(query.selector) else {
            continue;
        };

        for element in document.select(&selector) {
            let value = match query.attr {
                Some(attr) => element.value().attr(attr).map(normalize_whitespace),
                None => Some(normalize_whitespace(
                    &element.text().collect::<Vec<_>>().join(" "),
                )),
            };

            if let Some(value) = value.filter(|value| !value.trim().is_empty()) {
                return Some(value);
            }
        }
    }

    None
}

fn first_value_root(root: &ElementRef<'_>, selectors: &[SelectorQuery]) -> Option<String> {
    for query in selectors {
        let Ok(selector) = Selector::parse(query.selector) else {
            continue;
        };

        for element in root.select(&selector) {
            let value = match query.attr {
                Some(attr) => element.value().attr(attr).map(normalize_whitespace),
                None => Some(normalize_whitespace(
                    &element.text().collect::<Vec<_>>().join(" "),
                )),
            };

            if let Some(value) = value.filter(|value| !value.trim().is_empty()) {
                return Some(value);
            }
        }
    }

    None
}

fn first_text_root(root: &ElementRef<'_>, selectors: &[&str]) -> Option<String> {
    for selector in selectors {
        let Ok(selector) = Selector::parse(selector) else {
            continue;
        };

        for element in root.select(&selector) {
            let text = normalize_whitespace(&element.text().collect::<Vec<_>>().join(" "));
            if !text.is_empty() {
                return Some(text);
            }
        }
    }

    None
}

fn collect_content(root: &ElementRef<'_>, base: &Url) -> ContentDocument {
    let Ok(selector) = Selector::parse(
        "h1, h2, h3, h4, h5, h6, p, blockquote, pre, ul, ol, table, figcaption, img",
    ) else {
        return ContentDocument {
            text: String::new(),
            blocks: Vec::new(),
        };
    };

    let mut blocks = Vec::new();
    let mut text_parts = Vec::new();

    for element in root.select(&selector) {
        let name = element.value().name();

        match name {
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                let level = name[1..].parse::<u8>().ok();
                let text = normalize_whitespace(&element.text().collect::<Vec<_>>().join(" "));
                if text.is_empty() {
                    continue;
                }
                text_parts.push(text.clone());
                blocks.push(ContentBlock {
                    kind: "heading".to_string(),
                    text,
                    level,
                    ordered: None,
                    items: None,
                    rows: None,
                    src: None,
                    alt: None,
                });
            }
            "p" => {
                let text = normalize_whitespace(&element.text().collect::<Vec<_>>().join(" "));
                if text.is_empty() {
                    continue;
                }
                text_parts.push(text.clone());
                blocks.push(ContentBlock {
                    kind: "paragraph".to_string(),
                    text,
                    level: None,
                    ordered: None,
                    items: None,
                    rows: None,
                    src: None,
                    alt: None,
                });
            }
            "blockquote" => {
                let text = normalize_whitespace(&element.text().collect::<Vec<_>>().join(" "));
                if text.is_empty() {
                    continue;
                }
                text_parts.push(text.clone());
                blocks.push(ContentBlock {
                    kind: "quote".to_string(),
                    text,
                    level: None,
                    ordered: None,
                    items: None,
                    rows: None,
                    src: None,
                    alt: None,
                });
            }
            "pre" => {
                let text = element.text().collect::<Vec<_>>().join("");
                let text = text.trim_matches('\n').to_string();
                if text.trim().is_empty() {
                    continue;
                }
                text_parts.push(text.clone());
                blocks.push(ContentBlock {
                    kind: "code".to_string(),
                    text,
                    level: None,
                    ordered: None,
                    items: None,
                    rows: None,
                    src: None,
                    alt: None,
                });
            }
            "ul" | "ol" => {
                let items = collect_list_items(&element);
                if items.is_empty() {
                    continue;
                }
                text_parts.push(items.join("\n"));
                blocks.push(ContentBlock {
                    kind: "list".to_string(),
                    text: items.join("\n"),
                    level: None,
                    ordered: Some(name == "ol"),
                    items: Some(items),
                    rows: None,
                    src: None,
                    alt: None,
                });
            }
            "table" => {
                let rows = collect_table_rows(&element);
                if rows.is_empty() {
                    continue;
                }
                let table_text = rows
                    .iter()
                    .map(|row| row.join(" | "))
                    .collect::<Vec<_>>()
                    .join("\n");
                text_parts.push(table_text.clone());
                blocks.push(ContentBlock {
                    kind: "table".to_string(),
                    text: table_text,
                    level: None,
                    ordered: None,
                    items: None,
                    rows: Some(rows),
                    src: None,
                    alt: None,
                });
            }
            "figcaption" => {
                let text = normalize_whitespace(&element.text().collect::<Vec<_>>().join(" "));
                if text.is_empty() {
                    continue;
                }
                text_parts.push(text.clone());
                blocks.push(ContentBlock {
                    kind: "caption".to_string(),
                    text,
                    level: None,
                    ordered: None,
                    items: None,
                    rows: None,
                    src: None,
                    alt: None,
                });
            }
            "img" => {
                let src = element
                    .value()
                    .attr("src")
                    .and_then(|value| resolve_url(base, value));
                let alt = element.value().attr("alt").unwrap_or("").trim().to_string();
                let caption = element.value().attr("title").map(normalize_whitespace);
                let text = if !alt.is_empty() {
                    alt.clone()
                } else {
                    caption.clone().unwrap_or_default()
                };
                if text.is_empty() && src.is_none() {
                    continue;
                }
                if !text.is_empty() {
                    text_parts.push(text.clone());
                }
                blocks.push(ContentBlock {
                    kind: "image".to_string(),
                    text,
                    level: None,
                    ordered: None,
                    items: None,
                    rows: None,
                    src: src.map(|value| value.to_string()),
                    alt: if alt.is_empty() { None } else { Some(alt) },
                });
            }
            _ => {}
        }
    }

    ContentDocument {
        text: text_parts.join("\n\n"),
        blocks,
    }
}

fn collect_links(root: &ElementRef<'_>, base: &Url) -> Vec<LinkItem> {
    let Ok(selector) = Selector::parse("a[href]") else {
        return Vec::new();
    };

    root.select(&selector)
        .filter_map(|element| {
            let href = element.value().attr("href")?;
            let resolved = resolve_url(base, href)?;
            let text = normalize_whitespace(&element.text().collect::<Vec<_>>().join(" "));
            if text.is_empty() {
                return None;
            }
            Some(LinkItem {
                text,
                href: resolved.to_string(),
            })
        })
        .collect()
}

fn collect_images(root: &ElementRef<'_>, base: &Url) -> Vec<ImageItem> {
    let Ok(selector) = Selector::parse("img") else {
        return Vec::new();
    };

    root.select(&selector)
        .filter_map(|element| {
            let src = element.value().attr("src")?;
            let resolved = resolve_url(base, src)?;
            let alt = element.value().attr("alt").unwrap_or("").trim().to_string();
            let caption = element.value().attr("title").map(normalize_whitespace);
            if alt.is_empty() && caption.is_none() {
                return None;
            }
            Some(ImageItem {
                alt,
                caption,
                src: resolved.to_string(),
            })
        })
        .collect()
}

fn collect_list_items(element: &ElementRef<'_>) -> Vec<String> {
    let Ok(selector) = Selector::parse("li") else {
        return Vec::new();
    };

    element
        .select(&selector)
        .map(|item| normalize_whitespace(&item.text().collect::<Vec<_>>().join(" ")))
        .filter(|item| !item.is_empty())
        .collect()
}

fn collect_table_rows(element: &ElementRef<'_>) -> Vec<Vec<String>> {
    let Ok(row_selector) = Selector::parse("tr") else {
        return Vec::new();
    };
    let Ok(cell_selector) = Selector::parse("th, td") else {
        return Vec::new();
    };

    element
        .select(&row_selector)
        .map(|row| {
            row.select(&cell_selector)
                .map(|cell| normalize_whitespace(&cell.text().collect::<Vec<_>>().join(" ")))
                .filter(|cell| !cell.is_empty())
                .collect::<Vec<_>>()
        })
        .filter(|row| !row.is_empty())
        .collect()
}

fn resolve_url(base: &Url, value: &str) -> Option<Url> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.starts_with("javascript:") || trimmed.starts_with("mailto:") {
        return None;
    }

    base.join(trimmed).ok()
}

fn normalize_whitespace(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}
