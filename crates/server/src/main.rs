use std::process::ExitCode;

use anyhow::{Context, bail};
use tokio::net::TcpListener;
use tokio::signal::unix::{Signal, SignalKind, signal};
use tracing_subscriber::EnvFilter;

use crate::app::App;
use crate::config::{Config, Environment};

mod app;
mod config;

enum Command {
    Serve,
    Migrate,
}

fn main() -> ExitCode {
    match start() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("server: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn start() -> anyhow::Result<()> {
    let command = command(std::env::args().skip(1))?;
    // Changing the environment is unsafe once other threads run, so this precedes the runtime.
    load_dotenv()?;
    let config =
        Config::from_lookup(|name| std::env::var(name).ok()).context("invalid configuration")?;
    init_logging(&config);
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("cannot start the runtime")?
        .block_on(run(command, config))
}

fn command(mut args: impl Iterator<Item = String>) -> anyhow::Result<Command> {
    let command = match args.next().as_deref() {
        None => Command::Serve,
        Some("migrate") => Command::Migrate,
        Some(_) => bail!("usage: server [migrate]"),
    };
    if args.next().is_some() {
        bail!("usage: server [migrate]");
    }
    Ok(command)
}

fn load_dotenv() -> anyhow::Result<()> {
    match dotenvy::from_path(".env") {
        Err(error) if !error.not_found() => {
            // The original error quotes the line, which can hold a password.
            bail!("cannot read .env")
        }
        _ => Ok(()),
    }
}

fn init_logging(config: &Config) {
    let logs = tracing_subscriber::fmt().with_env_filter(EnvFilter::new(&config.log_filter));
    match config.environment {
        Environment::Development => logs.init(),
        Environment::Production => logs.json().flatten_event(true).init(),
    }
}

async fn run(command: Command, config: Config) -> anyhow::Result<()> {
    if matches!(command, Command::Migrate) {
        app::migrate_only(&config).await?;
        tracing::info!("migration finished");
        return Ok(());
    }
    let interrupt = signal(SignalKind::interrupt()).context("cannot listen for SIGINT")?;
    let terminate = signal(SignalKind::terminate()).context("cannot listen for SIGTERM")?;
    let (app_name, address) = (config.app_name.clone(), config.address);
    let app = App::build(config).await?;
    let listener = TcpListener::bind(address)
        .await
        .with_context(|| format!("cannot listen on {address}"))?;
    tracing::info!(app_name, %address, "listening");
    app.serve(listener, any_signal(interrupt, terminate))
        .await?;
    tracing::info!("stopped");
    Ok(())
}

async fn any_signal(mut interrupt: Signal, mut terminate: Signal) {
    tokio::select! {
        _ = interrupt.recv() => {}
        _ = terminate.recv() => {}
    }
}
