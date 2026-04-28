use crate::{
    error::AppError,
    models::{ContentBlock, ScrapeRequest, ScrapeResponse},
    scraper::scrape_url,
    state::AppState,
};
use chrono::{DateTime, Utc};
use clap::{Parser, Subcommand};
use std::{
    fmt::Write as _,
    fs,
    io::{self, IsTerminal, Write},
    env,
    path::{Path, PathBuf},
    time::Duration,
};
use url::Url;

#[derive(Parser, Debug)]
#[command(name = "vexis", version, about = "Extract anything. Instantly.")]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Start the guided, friendly flow.
    Start {
        /// URL to scrape immediately instead of prompting.
        #[arg(value_name = "URL")]
        url: Option<String>,

        /// Preselect a JSON download path for the post-scrape menu.
        #[arg(long = "json-file", value_name = "PATH")]
        json_file: Option<PathBuf>,
    },
    /// Scrape a single URL and print the result.
    Scrape {
        #[arg(value_name = "URL")]
        url: String,

        /// Print raw JSON instead of the terminal report.
        #[arg(short, long)]
        json: bool,

        /// Save the raw JSON payload to a file.
        #[arg(long = "json-file", value_name = "PATH")]
        json_file: Option<PathBuf>,
    },
}

enum StartChoice {
    PasteUrl,
    Exit,
}

enum PostScrapeChoice {
    ViewReport,
    DownloadJson,
    ScrapeAnother,
    Exit,
}

enum FailureChoice {
    ScrapeAnother,
    Exit,
}

pub async fn run() -> anyhow::Result<i32> {
    let cli = Cli::parse();
    let use_color = io::stdout().is_terminal();
    let state = AppState::new(build_client()?);

    match cli.command.unwrap_or(Command::Start {
        url: None,
        json_file: None,
    }) {
        Command::Start { url, json_file } => {
            run_start_flow(&state, url, json_file, use_color).await
        }
        Command::Scrape {
            url,
            json,
            json_file,
        } => run_direct_scrape(&state, &url, json, json_file, use_color).await,
    }
}

async fn run_direct_scrape(
    state: &AppState,
    url: &str,
    json: bool,
    json_file: Option<PathBuf>,
    use_color: bool,
) -> anyhow::Result<i32> {
    match scrape_once(state, url).await {
        Ok(result) => {
            let report = render_result_to_string(&result, url, use_color);
            let json_payload = serde_json::to_string_pretty(&result)?;

            if json {
                println!("{json_payload}");
            } else {
                print!("{report}");
            }

            if let Some(path) = json_file {
                write_output(&path, &json_payload)?;
                eprintln!("saved JSON to {}", path.display());
            }

            Ok(0)
        }
        Err(error) => {
            eprintln!("{}", render_error_to_string(&error, use_color));
            Ok(1)
        }
    }
}

async fn run_start_flow(
    state: &AppState,
    initial_url: Option<String>,
    json_file: Option<PathBuf>,
    use_color: bool,
) -> anyhow::Result<i32> {
    print_welcome(use_color);

    let mut had_success = false;
    let mut next_url = initial_url;

    loop {
        let url = match next_url.take() {
            Some(url) => {
                println!();
                println!("{}", step_line("Step 1/3", "URL preloaded from command line", use_color));
                url
            }
            None => match prompt_start_choice(use_color)? {
                StartChoice::PasteUrl => {
                    println!();
                    println!("{}", step_line("Step 1/3", "Paste a URL to begin", use_color));
                    prompt_for_url()?
                }
                StartChoice::Exit => return Ok(if had_success { 0 } else { 1 }),
            },
        };

        println!();
        println!("{}", step_line("Step 2/3", "Scraping page", use_color));

        match scrape_once(state, &url).await {
            Ok(result) => {
                had_success = true;
                let report = render_result_to_string(&result, &url, use_color);
                let json_payload = serde_json::to_string_pretty(&result)?;
                let default_json_path = suggested_json_path(&result.canonical_url);

                println!("{}", success_summary_to_string(&result, &url, use_color));

                loop {
                    match prompt_post_scrape_choice(
                        &default_json_path,
                        json_file.as_deref(),
                        use_color,
                    )? {
                        PostScrapeChoice::ViewReport => {
                            println!();
                            print!("{report}");
                        }
                        PostScrapeChoice::DownloadJson => {
                            let path = json_file
                                .clone()
                                .unwrap_or_else(|| default_json_path.clone());
                            write_output(&path, &json_payload)?;
                            println!("{}", success_line("JSON downloaded", &path.display().to_string(), use_color));
                        }
                        PostScrapeChoice::ScrapeAnother => {
                            next_url = None;
                            break;
                        }
                        PostScrapeChoice::Exit => return Ok(0),
                    }
                }
            }
            Err(error) => {
                println!("{}", render_error_to_string(&error, use_color));

                match prompt_failure_choice(use_color)? {
                    FailureChoice::ScrapeAnother => {
                        next_url = None;
                        continue;
                    }
                    FailureChoice::Exit => return Ok(if had_success { 0 } else { 1 }),
                }
            }
        }
    }
}

async fn scrape_once(state: &AppState, url: &str) -> Result<ScrapeResponse, AppError> {
    scrape_url(state, ScrapeRequest { url: url.to_string() }).await
}

fn build_client() -> anyhow::Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent("vexis/1.0 (+https://github.com)")
        .redirect(reqwest::redirect::Policy::limited(5))
        .timeout(Duration::from_secs(10))
        .build()?)
}

fn print_welcome(use_color: bool) {
    println!("{}", banner("VEXIS", "Extract anything. Instantly.", use_color));
    println!();
    println!(
        "{}",
        wrap_paragraph(
            "Welcome to Vexis. Paste a URL, scrape the page, then decide what to do next.",
            76,
        )
    );
    println!("{}", dim("Type `1` to start, or `2` to exit.", use_color));
}

fn prompt_start_choice(use_color: bool) -> anyhow::Result<StartChoice> {
    loop {
        println!();
        println!("{}", accent_line("Choose your next move", use_color));
        println!("  1) Paste a URL and start scraping");
        println!("  2) Exit");
        print!("Selection [1]: ");
        io::stdout().flush()?;

        let input = read_line()?;
        match input.trim() {
            "" | "1" => return Ok(StartChoice::PasteUrl),
            "2" => return Ok(StartChoice::Exit),
            _ => println!("Please choose `1` or `2`."),
        }
    }
}

fn prompt_post_scrape_choice(
    default_json_path: &Path,
    json_file: Option<&Path>,
    use_color: bool,
) -> anyhow::Result<PostScrapeChoice> {
    loop {
        println!();
        println!("{}", accent_line("Result ready", use_color));
        println!("  1) View full report");
        println!(
            "  2) Download JSON{}",
            json_file
                .map(|path| format!(" (preset: {})", path.display()))
                .unwrap_or_else(|| format!(" (default: {})", default_json_path.display()))
        );
        println!("  3) Scrape another URL");
        println!("  4) Exit");
        print!("Selection [1]: ");
        io::stdout().flush()?;

        let input = read_line()?;
        match input.trim() {
            "" | "1" => return Ok(PostScrapeChoice::ViewReport),
            "2" => return Ok(PostScrapeChoice::DownloadJson),
            "3" => return Ok(PostScrapeChoice::ScrapeAnother),
            "4" => return Ok(PostScrapeChoice::Exit),
            _ => println!("Please choose `1`, `2`, `3`, or `4`."),
        }
    }
}

fn prompt_failure_choice(use_color: bool) -> anyhow::Result<FailureChoice> {
    loop {
        println!();
        println!("{}", accent_line("What next?", use_color));
        println!("  1) Try another URL");
        println!("  2) Exit");
        print!("Selection [1]: ");
        io::stdout().flush()?;

        let input = read_line()?;
        match input.trim() {
            "" | "1" => return Ok(FailureChoice::ScrapeAnother),
            "2" => return Ok(FailureChoice::Exit),
            _ => println!("Please choose `1` or `2`."),
        }
    }
}

fn prompt_for_url() -> anyhow::Result<String> {
    loop {
        print!("Paste a URL: ");
        io::stdout().flush()?;

        let input = read_line()?;
        let url = input.trim();
        if url.is_empty() {
            println!("URL cannot be empty.");
            continue;
        }

        return Ok(url.to_string());
    }
}

fn write_output(path: &Path, contents: &str) -> anyhow::Result<()> {
    if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }

    fs::write(path, contents)?;
    Ok(())
}

fn render_result_to_string(result: &ScrapeResponse, source_url: &str, use_color: bool) -> String {
    let mut out = String::new();
    let title = if result.title.trim().is_empty() {
        "Untitled"
    } else {
        &result.title
    };

    out.push_str(&banner("VEXIS CLI", "Extract anything. Instantly.", use_color));
    out.push_str("\n\n");

    print_section(&mut out, "SOURCE", use_color);
    print_kv(&mut out, "Input", source_url, use_color);
    print_kv(&mut out, "Canonical", &result.canonical_url, use_color);
    print_kv(&mut out, "Title", title, use_color);
    if let Some(description) = result.description.as_deref().filter(|value| !value.trim().is_empty()) {
        print_kv(&mut out, "Description", description, use_color);
    }
    if let Some(author) = result.author.as_deref().filter(|value| !value.trim().is_empty()) {
        print_kv(&mut out, "Author", author, use_color);
    }
    if let Some(published_at) = result.published_at {
        print_kv(&mut out, "Published", &format_datetime(published_at), use_color);
    }
    if let Some(updated_at) = result.updated_at {
        print_kv(&mut out, "Updated", &format_datetime(updated_at), use_color);
    }

    out.push('\n');
    print_section(&mut out, "METRICS", use_color);
    print_kv(&mut out, "Word count", &result.word_count.to_string(), use_color);
    print_kv(&mut out, "Blocks", &result.content.blocks.len().to_string(), use_color);
    print_kv(&mut out, "Links", &result.links.len().to_string(), use_color);
    print_kv(&mut out, "Images", &result.images.len().to_string(), use_color);

    out.push('\n');
    print_section(&mut out, "CONTENT", use_color);
    if result.content.blocks.is_empty() {
        let _ = writeln!(out, "  {}", dim("(no content blocks)", use_color));
    } else {
        for (index, block) in result.content.blocks.iter().enumerate() {
            render_block(&mut out, index + 1, block, use_color);
        }
    }

    out.push('\n');
    print_section(&mut out, "LINKS", use_color);
    if result.links.is_empty() {
        let _ = writeln!(out, "  {}", dim("(none)", use_color));
    } else {
        for (index, link) in result.links.iter().enumerate() {
            let _ = writeln!(
                out,
                "  {} {}",
                accent(&format!("{:02}", index + 1), use_color),
                bold(&link.text, use_color)
            );
            let _ = writeln!(out, "      {}", link.href);
        }
    }

    out.push('\n');
    print_section(&mut out, "IMAGES", use_color);
    if result.images.is_empty() {
        let _ = writeln!(out, "  {}", dim("(none)", use_color));
    } else {
        for (index, image) in result.images.iter().enumerate() {
            let _ = writeln!(
                out,
                "  {} {}",
                accent(&format!("{:02}", index + 1), use_color),
                bold(&image.alt, use_color)
            );
            if let Some(caption) = image.caption.as_deref().filter(|value| !value.trim().is_empty()) {
                let _ = writeln!(out, "      {}", caption);
            }
            let _ = writeln!(out, "      {}", image.src);
        }
    }

    out.push('\n');
    out
}

fn success_summary_to_string(result: &ScrapeResponse, source_url: &str, use_color: bool) -> String {
    let mut out = String::new();
    let title = if result.title.trim().is_empty() {
        "Untitled"
    } else {
        &result.title
    };
    out.push_str(&banner("SCRAPE COMPLETE", "Your result is ready.", use_color));
    out.push_str("\n\n");
    print_section(&mut out, "SUMMARY", use_color);
    print_kv(&mut out, "Input", source_url, use_color);
    print_kv(&mut out, "Title", title, use_color);
    print_kv(&mut out, "Words", &result.word_count.to_string(), use_color);
    print_kv(&mut out, "Links", &result.links.len().to_string(), use_color);
    print_kv(&mut out, "Images", &result.images.len().to_string(), use_color);
    out.push('\n');
    out.push_str("  Next: view the report, download JSON, scrape another URL, or exit.\n");
    out
}

fn render_block(out: &mut String, index: usize, block: &ContentBlock, use_color: bool) {
    let kind = block.kind.to_ascii_lowercase();
    let label = match kind.as_str() {
        "heading" => format!("H{}", block.level.unwrap_or(1)),
        "paragraph" => "P".to_string(),
        "quote" => "QUOTE".to_string(),
        "code" => "CODE".to_string(),
        "list" => "LIST".to_string(),
        "table" => "TABLE".to_string(),
        "image" => "IMAGE".to_string(),
        "caption" => "CAPTION".to_string(),
        other => other.to_uppercase(),
    };

    let _ = writeln!(
        out,
        "  {} {}",
        accent(&format!("{:02}", index), use_color),
        bold(&label, use_color)
    );

    match kind.as_str() {
        "code" => {
            for line in block.text.lines() {
                let _ = writeln!(out, "      │ {}", line);
            }
        }
        "list" => {
            if let Some(items) = &block.items {
                for (item_index, item) in items.iter().enumerate() {
                    let marker = if block.ordered.unwrap_or(false) {
                        format!("{}.", item_index + 1)
                    } else {
                        "•".to_string()
                    };
                    let _ = writeln!(out, "      {} {}", marker, item);
                }
            } else {
                for line in wrap_text(&block.text, 72) {
                    let _ = writeln!(out, "      {}", line);
                }
            }
        }
        "table" => {
            if let Some(rows) = &block.rows {
                for row in rows {
                    let _ = writeln!(out, "      {}", row.join("  |  "));
                }
            } else {
                for line in wrap_text(&block.text, 72) {
                    let _ = writeln!(out, "      {}", line);
                }
            }
        }
        "image" => {
            if let Some(alt) = block.alt.as_deref().filter(|value| !value.trim().is_empty()) {
                let _ = writeln!(out, "      alt: {}", alt);
            }
            if let Some(src) = block.src.as_deref().filter(|value| !value.trim().is_empty()) {
                let _ = writeln!(out, "      src: {}", src);
            }
        }
        _ => {
            for line in wrap_text(&block.text, 72) {
                let _ = writeln!(out, "      {}", line);
            }
        }
    }
}

fn wrap_text(text: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();

    for paragraph in text.split('\n') {
        let mut current = String::new();

        for word in paragraph.split_whitespace() {
            if current.is_empty() {
                current.push_str(word);
                continue;
            }

            if current.len() + 1 + word.len() <= width {
                current.push(' ');
                current.push_str(word);
            } else {
                lines.push(current);
                current = word.to_string();
            }
        }

        if !current.is_empty() {
            lines.push(current);
        } else if paragraph.is_empty() {
            lines.push(String::new());
        }
    }

    if lines.is_empty() {
        lines.push(String::new());
    }

    lines
}

fn format_datetime(value: DateTime<Utc>) -> String {
    value.format("%Y-%m-%d %H:%M UTC").to_string()
}

fn suggested_json_path(source_url: &str) -> PathBuf {
    let timestamp = Utc::now().format("%Y%m%d-%H%M%S").to_string();
    let host = Url::parse(source_url)
        .ok()
        .and_then(|url| url.host_str().map(|host| host.to_string()))
        .unwrap_or_else(|| "vexis".to_string());
    let host = sanitize_filename_segment(&host);
    downloads_dir().join(format!("vexis-{host}-{timestamp}.json"))
}

fn downloads_dir() -> PathBuf {
    if let Some(home) = env::var_os("HOME").or_else(|| env::var_os("USERPROFILE")) {
        PathBuf::from(home).join("Downloads")
    } else {
        PathBuf::from("Downloads")
    }
}

fn sanitize_filename_segment(input: &str) -> String {
    let mut out = String::new();
    let mut last_was_dash = false;

    for ch in input.chars() {
        let keep = ch.is_ascii_alphanumeric();
        let mapped = if keep { ch.to_ascii_lowercase() } else { '-' };

        if mapped == '-' {
            if !last_was_dash {
                out.push(mapped);
                last_was_dash = true;
            }
        } else {
            out.push(mapped);
            last_was_dash = false;
        }
    }

    out.trim_matches('-').to_string()
}

fn banner(title: &str, subtitle: &str, use_color: bool) -> String {
    let width = 64usize.max(title.len().max(subtitle.len()) + 4);
    let title = bold(title, use_color);
    let subtitle = dim(subtitle, use_color);
    let mut out = String::new();
    let _ = writeln!(out, "╭{}╮", "─".repeat(width.saturating_sub(2)));
    let _ = writeln!(
        out,
        "│ {:<width$} │",
        title,
        width = width.saturating_sub(4)
    );
    let _ = writeln!(
        out,
        "│ {:<width$} │",
        subtitle,
        width = width.saturating_sub(4)
    );
    let _ = write!(out, "╰{}╯", "─".repeat(width.saturating_sub(2)));
    out
}

fn print_section(out: &mut String, title: &str, use_color: bool) {
    let _ = writeln!(
        out,
        "{} {}",
        accent(title, use_color),
        "─".repeat(72usize.saturating_sub(title.len()).max(8))
    );
}

fn print_kv(out: &mut String, label: &str, value: &str, use_color: bool) {
    let _ = writeln!(out, "  {:<12} {}", dim(label, use_color), value);
}

fn render_error_to_string(error: &AppError, use_color: bool) -> String {
    let mut out = String::new();
    out.push('\n');
    out.push_str(&banner("SCRAPE FAILED", &error.code.to_string(), use_color));
    out.push_str("\n\n");
    let _ = writeln!(out, "  {:<12} {}", dim("Code", use_color), accent(error.code, use_color));
    let _ = writeln!(out, "  {:<12} {}", dim("Message", use_color), error.message);
    out
}

fn step_line(step: &str, message: &str, use_color: bool) -> String {
    format!("{} {}", accent(step, use_color), message)
}

fn accent_line(message: &str, use_color: bool) -> String {
    format!("{} {}", accent(">", use_color), message)
}

fn success_line(title: &str, value: &str, use_color: bool) -> String {
    format!("{} {}", accent(title, use_color), value)
}

fn wrap_paragraph(text: &str, width: usize) -> String {
    wrap_text(text, width).join("\n")
}

fn accent(value: &str, use_color: bool) -> String {
    paint(value, "32;1", use_color)
}

fn bold(value: &str, use_color: bool) -> String {
    paint(value, "1", use_color)
}

fn dim(value: &str, use_color: bool) -> String {
    paint(value, "2", use_color)
}

fn paint(value: &str, code: &str, use_color: bool) -> String {
    if use_color {
        format!("\x1b[{code}m{value}\x1b[0m")
    } else {
        value.to_string()
    }
}

fn read_line() -> anyhow::Result<String> {
    let mut input = String::new();
    let bytes = io::stdin().read_line(&mut input)?;
    if bytes == 0 {
        anyhow::bail!("Input stream closed");
    }
    Ok(input)
}
