use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use forgetrace_core::{sync_instance, Config, ForgeProvider, ProviderKind, SyncOptions, SyncStore};
use forgetrace_gitea::GiteaProvider;
use forgetrace_github::GitHubProvider;
use forgetrace_store::SqliteStore;
use forgetrace_web::{router, AppState, ProviderHandle};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tracing::{error, info};
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(
    name = "forgetrace",
    version,
    about = "Self-hosted multi-forge repository analytics"
)]
struct Cli {
    /// Path to the TOML configuration file.
    #[arg(
        long,
        global = true,
        env = "FORGETRACE_CONFIG",
        default_value = "forgetrace.toml"
    )]
    config: PathBuf,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run the HTTP server and periodic sync scheduler.
    Serve,
    /// Run one synchronization pass for all configured instances and print a JSON summary.
    Sync,
    /// Apply database migrations and exit.
    Migrate,
    /// Print the binary version.
    Version,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    init_tracing();

    match cli.command {
        Command::Version => {
            println!("forgetrace {}", env!("CARGO_PKG_VERSION"));
        }
        Command::Migrate => {
            let config = load_config(&cli.config)?;
            let store = SqliteStore::open(Path::new(&config.database))
                .with_context(|| format!("failed to open database {}", config.database))?;
            store.migrate()?;
            println!("migrations applied: {}", config.database);
        }
        Command::Sync => {
            let config = load_config(&cli.config)?;
            let store = SqliteStore::open(Path::new(&config.database))
                .with_context(|| format!("failed to open database {}", config.database))?;
            let handles = build_providers(&config, &store)?;
            let options = SyncOptions::from_config(&config, None)?;

            let mut summaries = Vec::with_capacity(handles.len());
            for handle in &handles {
                let summary = sync_instance(
                    handle.provider.as_ref(),
                    &store,
                    handle.instance_id,
                    &handle.name,
                    &options,
                )
                .await;
                for error in &summary.errors {
                    error!(instance = %handle.name, "{error}");
                }
                summaries.push(summary);
            }

            println!("{}", serde_json::to_string_pretty(&summaries)?);
            if summaries
                .iter()
                .any(|summary| !summary.errors.is_empty() || summary.repos_failed > 0)
            {
                anyhow::bail!("sync completed with errors");
            }
        }
        Command::Serve => {
            let config = load_config(&cli.config)?;
            let sync_interval = config
                .sync_interval_duration()
                .context("invalid sync_interval in config")?;
            let store = Arc::new(
                SqliteStore::open(Path::new(&config.database))
                    .with_context(|| format!("failed to open database {}", config.database))?,
            );
            let handles = Arc::new(build_providers(&config, store.as_ref())?);
            let options = Arc::new(SyncOptions::from_config(&config, None)?);
            let state = AppState {
                store: store.clone(),
                providers: handles.clone(),
                sync_options: options.clone(),
                api_token: config.api_token(),
                sync_lock: Arc::new(tokio::sync::Mutex::new(())),
            };

            let sync_state = state.clone();
            let bind_addr = config.listen.clone();
            let scheduler = tokio::spawn(async move {
                let mut ticker = tokio::time::interval(sync_interval);
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    ticker.tick().await;
                    for handle in sync_state.providers.iter() {
                        let summary = sync_instance(
                            handle.provider.as_ref(),
                            sync_state.store.as_ref(),
                            handle.instance_id,
                            &handle.name,
                            sync_state.sync_options.as_ref(),
                        )
                        .await;
                        if !summary.errors.is_empty() {
                            error!(
                                instance = %handle.name,
                                errors = %summary.errors.join("; "),
                                "sync completed with errors"
                            );
                        }
                    }
                }
            });

            let listener = tokio::net::TcpListener::bind(&bind_addr)
                .await
                .with_context(|| format!("failed to bind {bind_addr}"))?;
            info!("ForgeTrace listening on http://{}", listener.local_addr()?);
            axum::serve(listener, router(state))
                .with_graceful_shutdown(shutdown_signal())
                .await
                .context("HTTP server failed")?;
            scheduler.abort();
            let _ = scheduler.await;
        }
    }

    Ok(())
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .try_init();
}

fn load_config(path: &Path) -> Result<Config> {
    Config::from_path(path)
}

fn build_providers(config: &Config, store: &SqliteStore) -> Result<Vec<ProviderHandle>> {
    let mut handles = Vec::new();
    for instance in config.resolved_instances()? {
        let instance_id =
            store.ensure_instance(instance.kind, &instance.name, &instance.base_url)?;
        let provider: Arc<dyn ForgeProvider> = match instance.kind {
            ProviderKind::GitHub => Arc::new(GitHubProvider::new(
                instance.name.clone(),
                instance.base_url.clone(),
                instance.token.clone(),
                instance.owners.clone(),
            )?),
            ProviderKind::Gitea | ProviderKind::Forgejo => Arc::new(GiteaProvider::new(
                instance.name.clone(),
                instance.kind,
                instance.base_url.clone(),
                instance.token.clone(),
                instance.owners.clone(),
            )?),
        };
        handles.push(ProviderHandle {
            instance_id,
            name: instance.name,
            provider,
        });
    }
    Ok(handles)
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}
