use ana_server_installer::{AdminAction, CompiledLifecycle};
use clap::{Parser, Subcommand};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const DEFAULT_ROOT: &str = "/opt/isarmg/ana-server";

#[derive(Parser)]
#[command(
    name = "ana-server",
    version,
    about = "Media backup service",
    arg_required_else_help = true
)]
struct Cli {
    /// Physical absolute root prepared by the administrator.
    #[arg(long, global = true)]
    root: Option<PathBuf>,
    #[command(subcommand)]
    command: Operation,
}

#[derive(Subcommand)]
enum Operation {
    /// Start the HTTP service as the configured service user.
    Serve,
    /// Initialize the database and the first administrator, without changing systemd.
    Init {
        #[arg(long)]
        username: String,
    },
    /// Check the installed configuration, state and media while the service is stopped.
    Verify,
    /// Reset an existing administrator password and invalidate their sessions offline.
    ResetPassword {
        #[arg(long)]
        username: String,
    },
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    let root = cli.root.unwrap_or_else(|| PathBuf::from(DEFAULT_ROOT));
    let action = match cli.command {
        Operation::Init { username } => AdminAction::Init { username },
        Operation::Verify => AdminAction::Verify,
        Operation::ResetPassword { username } => AdminAction::ResetPassword { username },
        Operation::Serve => return serve(&root).await,
    };
    let config = match ana_server::config::Config::from_root_sources(
        &root,
        &root.join("config/config.json"),
    ) {
        Ok(config) => config,
        Err(error) => {
            eprintln!("ana-server offline configuration rejected: {error}");
            return ExitCode::FAILURE;
        }
    };
    let material = CompiledLifecycle {
        contract: include_bytes!(concat!(env!("OUT_DIR"), "/ana-native-install.json")),
        schema: include_bytes!("../../../schema/generated/current_schema.sql"),
        sha256: env!("ANA_SERVER_INSTALL_CONTRACT_SHA256"),
    };
    match ana_server_installer::admin(
        &root,
        &config.data_dir,
        &config.storage_dir,
        config.bind,
        material,
        action,
    )
    .await
    {
        Ok(report) => {
            println!("{report}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("ana-server offline operation failed: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn serve(root: &Path) -> ExitCode {
    let path = root.join("config/config.json");
    let result = match ana_server::config::Config::from_root_sources(root, &path) {
        Ok(config) => ana_server::serve(config).await,
        Err(error) => Err(error),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("ana-server could not start: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_explicit_operation_and_accepts_a_global_root() {
        assert!(Cli::try_parse_from(["ana-server", "--root", "/srv/ana"]).is_err());
        let cli = Cli::try_parse_from(["ana-server", "serve", "--root", "/srv/ana"]).unwrap();
        assert!(matches!(cli.command, Operation::Serve));
        assert_eq!(cli.root, Some(PathBuf::from("/srv/ana")));
    }

    #[test]
    fn offline_commands_have_simple_explicit_inputs() {
        let cli = Cli::try_parse_from([
            "ana-server",
            "init",
            "--username",
            "admin@example.test",
            "--root",
            "/srv/ana",
        ])
        .unwrap();
        assert!(matches!(
            cli.command,
            Operation::Init { username } if username == "admin@example.test"
        ));
        assert!(Cli::try_parse_from(["ana-server", "reset-password"]).is_err());
        assert!(Cli::try_parse_from(["ana-server", "verify", "--password", "secret"]).is_err());
    }
}
