mod app;
mod config;
mod monitor;
mod probe;
mod route;
mod ui;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;

use crate::config::{Config, DEFAULT_CONFIG_PATH};

/// TUI-монитор доступности сетевых ресурсов.
#[derive(Debug, Parser)]
#[command(name = "netwatch", version, about, long_about = None)]
struct Cli {
    /// Путь к файлу конфигурации (TOML)
    #[arg(short, long, value_name = "FILE", default_value = DEFAULT_CONFIG_PATH)]
    config: PathBuf,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let config = match Config::load_or_create(&cli.config) {
        Ok(config) => config,
        Err(error) => {
            eprintln!("netwatch: {}", error);
            return ExitCode::from(2);
        }
    };

    match app::run(config, cli.config) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("netwatch: {}", error);
            ExitCode::from(1)
        }
    }
}
