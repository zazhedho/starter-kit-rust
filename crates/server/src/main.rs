use std::io::BufRead;
use std::process::ExitCode;

use anyhow::{Context, bail};
use tokio::net::TcpListener;
use tokio::signal::unix::{Signal, SignalKind, signal};
use tracing_subscriber::EnvFilter;

use crate::app::App;
use crate::config::{Config, Environment};

mod app;
mod config;
mod sender;

enum Command {
    Serve,
    Migrate,
    CreateSuperadmin { email: String, name: String },
    SetPassword { email: String },
}

const USAGE: &str =
    "usage: server [migrate | create-superadmin <email> <name> | set-password <email>]";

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
    let password = match &command {
        Command::CreateSuperadmin { .. } | Command::SetPassword { .. } => {
            let stdin = std::io::stdin();
            Some(read_password(&mut stdin.lock())?)
        }
        Command::Serve | Command::Migrate => None,
    };
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("cannot start the runtime")?
        .block_on(run(command, config, password))
}

fn command(mut args: impl Iterator<Item = String>) -> anyhow::Result<Command> {
    let command = match args.next().as_deref() {
        None => Command::Serve,
        Some("migrate") => Command::Migrate,
        Some("create-superadmin") => {
            let Some(email) = args.next() else {
                bail!("{USAGE}");
            };
            let Some(name) = args.next() else {
                bail!("{USAGE}");
            };
            Command::CreateSuperadmin { email, name }
        }
        Some("set-password") => {
            let Some(email) = args.next() else {
                bail!("{USAGE}");
            };
            Command::SetPassword { email }
        }
        Some(_) => bail!("{USAGE}"),
    };
    if args.next().is_some() {
        bail!("{USAGE}");
    }
    Ok(command)
}

fn read_password(reader: &mut impl BufRead) -> anyhow::Result<String> {
    let mut password = String::new();
    if reader
        .read_line(&mut password)
        .context("cannot read password from stdin")?
        == 0
    {
        bail!("password input is empty");
    }
    if password.ends_with('\n') {
        password.pop();
        if password.ends_with('\r') {
            password.pop();
        }
    }
    if password.is_empty() {
        bail!("password input is empty");
    }
    Ok(password)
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

async fn run(command: Command, config: Config, password: Option<String>) -> anyhow::Result<()> {
    match command {
        Command::Migrate => {
            app::migrate_only(&config).await?;
            tracing::info!("migration finished");
            return Ok(());
        }
        Command::CreateSuperadmin { email, name } => {
            let password = password.as_deref().context("password input is empty")?;
            let (pool, kit) = app::account_kit(config).await?;
            let result = kit.create_superadmin(&name, &email, password).await;
            kit.close().await;
            pool.close().await;
            result?;
            tracing::info!("superadmin created");
            return Ok(());
        }
        Command::SetPassword { email } => {
            let password = password.as_deref().context("password input is empty")?;
            let (pool, kit) = app::account_kit(config).await?;
            let result = kit.set_password(&email, password).await;
            kit.close().await;
            pool.close().await;
            result?;
            tracing::info!("password updated");
            return Ok(());
        }
        Command::Serve => {}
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

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::{Command, USAGE, command, read_password};

    #[test]
    fn incomplete_account_commands_show_usage() {
        let error = command(["create-superadmin".to_owned()].into_iter()).err();
        assert_eq!(error.unwrap().to_string(), USAGE);
    }

    #[test]
    fn account_commands_parse_their_arguments() {
        assert!(matches!(
            command(
                [
                    "create-superadmin".to_owned(),
                    "admin@example.test".to_owned(),
                    "Test Admin".to_owned(),
                ]
                .into_iter()
            )
            .unwrap(),
            Command::CreateSuperadmin { email, name }
                if email == "admin@example.test" && name == "Test Admin"
        ));
        assert!(matches!(
            command(["set-password".to_owned(), "admin@example.test".to_owned()].into_iter())
                .unwrap(),
            Command::SetPassword { email } if email == "admin@example.test"
        ));
    }

    #[test]
    fn password_input_removes_only_the_line_ending() {
        let mut input = Cursor::new("  password  \r\nignored\n");
        assert_eq!(read_password(&mut input).unwrap(), "  password  ");
    }

    #[test]
    fn empty_or_missing_password_input_is_rejected() {
        for value in ["", "\n", "\r\n"] {
            assert_eq!(
                read_password(&mut Cursor::new(value))
                    .err()
                    .unwrap()
                    .to_string(),
                "password input is empty"
            );
        }
    }
}
