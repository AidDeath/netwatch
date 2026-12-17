mod app;
mod config;
mod monitor;
mod probe;
mod route;
mod ui;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;

use crate::config::Config;

/// TUI monitor of network resource availability.
#[derive(Debug, Parser)]
#[command(name = "netwatch", version, about, long_about = None)]
struct Cli {
    /// Path to the configuration file (TOML). Default:
    /// $XDG_CONFIG_HOME/netwatch/config.toml or ~/.config/netwatch/config.toml
    #[arg(short, long, value_name = "FILE")]
    config: Option<PathBuf>,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let explicit_config = cli.config.is_some();
    let config_path = match config::resolve_config_path(cli.config) {
        Ok(path) => path,
        Err(error) => {
            eprintln!("netwatch: {}", error);
            return ExitCode::from(2);
        }
    };

    let loaded = if explicit_config {
        Config::load_or_create(&config_path)
    } else {
        Config::load_or_create_default(&config_path)
    };
    let config = match loaded {
        Ok(config) => config,
        Err(error) => {
            eprintln!("netwatch: {}", error);
            return ExitCode::from(2);
        }
    };

    match app::run(config, config_path) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("netwatch: {}", error);
            ExitCode::from(1)
        }
    }
}
