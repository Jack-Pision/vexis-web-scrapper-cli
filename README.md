# vexis

Extract anything. Instantly.

Vexis is a terminal-based web scraper CLI:

- Rust CLI with Tokio, reqwest, and scraper
- Browser-rendered extraction with robots.txt and SSRF protection
- Friendly guided `start` flow and direct `scrape` command
- Structured output in the terminal or raw JSON for piping
- JSON export to a local file from either flow
- Default JSON saves land in `Downloads`

This repository is source code only. Clone it locally and run the CLI on your own machine.

## Prerequisites

- Git
- Rust toolchain with `cargo` and `rustc`
- Google Chrome or Chromium, or another compatible browser binary
- If your browser binary is not named `google-chrome`, set `VEXIS_BROWSER_PATH` to its full path

Install Rust with `rustup` if you do not already have it:

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
source "$HOME/.cargo/env"
```

Then install a browser package from your system package manager, such as Google Chrome or Chromium.

The scraper launches `google-chrome` by default. You can override it like this:

```bash
export VEXIS_BROWSER_PATH=/path/to/chrome
```

## Clone

```bash
git clone git@github.com:Jack-Pision/vexis-web-scrapper-cli.git
cd vexis/backend
```

## Run

```bash
cargo run -- start
```

That opens the guided flow. Paste a URL, scrape it, then choose whether to view the report, download JSON, scrape another URL, or exit.

For a direct one-shot scrape:

```bash
cargo run -- scrape https://example.com
```

Useful options:

```bash
cargo run -- scrape https://example.com --json
cargo run -- scrape https://example.com --json-file ~/Downloads/report.json
cargo run -- start --json-file ~/Downloads/report.json
```

After the first build, you can run the binary directly:

```bash
cargo build
./target/debug/vexis start
```

## Notes

- The backend validates URLs and blocks common SSRF targets such as localhost and private IP ranges.
- Robots.txt is enforced by default.
- The scraper uses a real browser render path when possible.
- Default JSON exports go to `~/Downloads` when you do not supply a path.
- If you want a different browser, set `VEXIS_BROWSER_PATH`.

## License

MIT

## Author

- Jack Pision
- X: https://x.com/Jack_pision
- LinkedIn: https://www.linkedin.com/in/jack-pision-201764377
