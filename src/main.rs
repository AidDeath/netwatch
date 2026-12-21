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

    /// Use ASCII-only glyphs for borders, markers, and sparklines
    #[arg(long, conflicts_with = "unicode")]
    ascii: bool,

    /// Force Unicode glyphs even on limited terminals
    #[arg(long, conflicts_with = "ascii")]
    unicode: bool,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let ascii = if cli.ascii {
        true
    } else if cli.unicode {
        false
    } else {
        ui::detect_ascii()
    };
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

    match app::run(config, config_path, ascii) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("netwatch: {}", error);
            ExitCode::from(1)
        }
    }
}
