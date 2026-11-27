use clap::Parser;
use std::path::PathBuf;
#[derive(Parser)]
#[command(name = "ana-server", version, about = "Media library service")]
struct Cli {
    #[arg(long)]
    root: PathBuf,
}
#[tokio::main]
async fn main() -> std::process::ExitCode {
    let cli = Cli::parse();
    let path = cli.root.join("config/config.json");
    let result = match ana_server::config::Config::from_root_sources(&cli.root, &path) {
        Ok(config) => ana_server::serve(config).await,
        Err(error) => Err(error),
    };
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("ana-server could not start: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}
