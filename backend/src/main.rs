mod cli;
mod error;
mod models;
mod robots;
mod scraper;
mod state;

use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt, EnvFilter};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::registry()
        .with(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .with(tracing_subscriber::fmt::layer())
        .init();

    match cli::run().await {
        Ok(exit_code) => {
            std::process::exit(exit_code);
        }
        Err(error) => {
            eprintln!("fatal: {error}");
            std::process::exit(1);
        }
    }
}
