mod acp_proxy;
mod commands;
mod t3_settings;

use std::env;
use std::process::ExitCode;

use agypool_core::config::AppConfig;
use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "agypool",
    version,
    about = "Native ACP multi-account router and quota aggregator for Google Antigravity (agy)"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Start the resident pool daemon (IPC + quota poller + T3 HTTP Quota Source)
    Daemon,
    /// Manage isolated Antigravity accounts
    Account {
        #[command(subcommand)]
        action: AccountAction,
    },
    /// Print `ANTIGRAVITY_DATA_DIR` for T3 Code Usage (cost/tokens) history
    T3Env,
    /// Run diagnostic checks for runtime, isolation, daemon, and T3 Code integration
    Doctor {
        /// Repair account directories and usage-home token symlinks for all registered accounts
        #[arg(long)]
        fix: bool,
    },
    /// Print daemon and pool status (accounts, cooldowns, quotas)
    Status {
        /// Output raw JSON
        #[arg(long)]
        json: bool,
    },
    /// List recent ACP sessions: owning account, model and reasoning level
    Sessions {
        /// How many of the newest sessions to show
        #[arg(long, short = 'n', default_value_t = 20)]
        limit: usize,
    },
    /// Force an immediate `antigravity usage --json` refresh across accounts
    Refresh {
        /// Optional single account ID to refresh
        account: Option<String>,
    },
    /// Reload `config.toml` in the running daemon without dropping active sessions
    Reload,
    /// Clear the pool-wide TOS pause circuit breaker
    ClearTosPause,
    /// Manage background user service integration (systemd user unit)
    Service {
        #[command(subcommand)]
        action: ServiceAction,
    },
}

#[derive(Debug, Subcommand)]
enum AccountAction {
    /// Add a new isolated Antigravity account and run interactive `antigravity acp --login`
    Add {
        /// Account identifier (alphanumeric, '-', '_')
        id: String,
        /// Optional human-readable label
        #[arg(long)]
        label: Option<String>,
        /// Optional routing priority (lower = higher priority for fill-first)
        #[arg(long, default_value_t = 10)]
        priority: i32,
        /// Skip launching interactive browser login immediately
        #[arg(long)]
        no_login: bool,
    },
    /// Import an already signed-in T3 Code Antigravity profile token into agypool
    ImportT3 {
        /// Account identifier to create
        id: String,
        /// Optional human-readable label
        #[arg(long)]
        label: Option<String>,
        /// Optional explicit path to an antigravity-oauth-token file
        #[arg(long)]
        token_path: Option<String>,
    },
    /// List configured and discovered accounts
    List,
    /// Enable an account in routing rotation
    Enable { id: String },
    /// Disable an account without deleting its login or history
    Disable { id: String },
    /// Clear transient cooldown and restore active status for an account
    ClearCooldown { id: String },
    /// Remove an account from SQLite (pass --purge to also delete its directory)
    Remove {
        id: String,
        #[arg(long)]
        purge: bool,
    },
}

#[derive(Debug, Subcommand)]
enum ServiceAction {
    /// Render or install the user-level systemd service unit (`~/.config/systemd/user/agypoold.service`)
    Install {
        /// Print the generated unit file to stdout without writing to disk
        #[arg(long)]
        dry_run: bool,
    },
}

#[tokio::main]
async fn main() -> ExitCode {
    let raw_args: Vec<String> = env::args().skip(1).collect();

    // Fast-path T3 Code / official `antigravity` CLI contract BEFORE clap parsing
    // so arbitrary flags passed by T3 Code (`acp --stdio --log-file ...`, `usage --json`, `--version`)
    // work with zero argument-parsing friction.
    if let Some(first) = raw_args.first().map(String::as_str) {
        match first {
            "--version" => return commands::handle_version().await,
            "acp" => return acp_proxy::run_acp(&raw_args[1..]).await,
            "usage" => return commands::handle_usage(&raw_args[1..]).await,
            "login" | "logout" | "models" => {
                return commands::passthrough_official(&raw_args).await;
            }
            _ => {}
        }
    }

    init_logging();

    let cli = Cli::parse();
    let config = match AppConfig::load_default() {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("agypool: {err}");
            return ExitCode::FAILURE;
        }
    };

    match cli.command {
        Command::Daemon => {
            if let Err(err) = agypool_daemon::run_daemon(config).await {
                eprintln!("agypool daemon error: {err}");
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        Command::Account { action } => match action {
            AccountAction::Add {
                id,
                label,
                priority,
                no_login,
            } => commands::account_add(&config, &id, label.as_deref(), priority, no_login).await,
            AccountAction::ImportT3 {
                id,
                label,
                token_path,
            } => commands::account_import_t3(&config, &id, label.as_deref(), token_path.as_deref()),
            AccountAction::List => commands::account_list(&config),
            AccountAction::Enable { id } => commands::account_set_enabled(&config, &id, true),
            AccountAction::Disable { id } => commands::account_set_enabled(&config, &id, false),
            AccountAction::ClearCooldown { id } => {
                commands::account_clear_cooldown(&config, &id).await
            }
            AccountAction::Remove { id, purge } => commands::account_remove(&config, &id, purge),
        },
        Command::T3Env => commands::print_t3_env(&config),
        Command::Doctor { fix } => commands::doctor(&config, fix).await,
        Command::Status { json } => commands::status(&config, json).await,
        Command::Sessions { limit } => commands::sessions(&config, limit),
        Command::Refresh { account } => commands::refresh(&config, account).await,
        Command::Reload => commands::reload(&config).await,
        Command::ClearTosPause => commands::clear_tos_pause(&config).await,
        Command::Service { action } => match action {
            ServiceAction::Install { dry_run } => commands::service_install(dry_run),
        },
    }
}

fn init_logging() {
    use tracing_subscriber::EnvFilter;
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
}
