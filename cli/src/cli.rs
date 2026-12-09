use std::path::PathBuf;

use clap::{Parser, ValueEnum};
use figment::{
    Figment,
    providers::{Env, Format, Serialized, Toml},
};
use serde::{Deserialize, Serialize};

/// Random Photo from Pexels :`city_sunset`
#[derive(Parser, Debug)]
#[command(author, version, about, long_about = None)]
pub struct Cli {
    /// Directory containing wallpapers
    #[arg(short, long)]
    pub wallpaper_dir: Option<PathBuf>,

    /// Time interval for wallpaper updates (e.g., "5m", "1h")
    #[arg(short, long)]
    pub time: Option<String>,

    /// Which backend to use for Monitor Detection
    #[arg(short, long, value_enum)]
    pub backend: Option<BackendType>,

    /// Which tool to use to set the wallpaper
    #[arg(short, long, value_enum)]
    pub renderer: Option<RendererType>,

    /// Optional: Force specific outputs for Sway
    #[arg(short, long)]
    pub outputs: Option<Vec<String>>,

    #[arg(short = 'T', long)]
    pub transition_type: Option<String>,

    #[arg(short = 's', long)]
    pub transition_step: Option<u8>,

    #[arg(short = 'f', long)]
    pub transition_fps: Option<u8>,

    /// Path to config file
    #[arg(long)]
    pub config: Option<PathBuf>,

    /// If true, run as a persistent daemon. Requires `time` to be set.
    #[arg(long, default_value_t = false)]
    pub daemon: bool,

    #[command(subcommand)]
    pub command: Option<Command>,

    /// Apply the same wallpaper to all outputs
    #[arg(long)]
    pub sync_outputs: Option<bool>,
}

// Merge CLI Overrides
// We manually map CLI args to the config structure to ensure CLI always wins
// but only if the user actually provided the flag (Option::Some).
#[derive(Serialize)]
struct CliOverrides {
    #[serde(skip_serializing_if = "Option::is_none")]
    wallpaper_dir: Option<PathBuf>,

    #[serde(skip_serializing_if = "Option::is_none")]
    time: Option<String>,

    #[serde(skip_serializing_if = "Option::is_none")]
    backend: Option<BackendType>,

    #[serde(skip_serializing_if = "Option::is_none")]
    renderer: Option<RendererType>,

    #[serde(skip_serializing_if = "Option::is_none")]
    outputs: Option<Vec<String>>,

    #[serde(skip_serializing_if = "Option::is_none")]
    transition_type: Option<String>,

    #[serde(skip_serializing_if = "Option::is_none")]
    transition_step: Option<u8>,

    #[serde(skip_serializing_if = "Option::is_none")]
    transition_fps: Option<u8>,

    daemon: bool,

    #[serde(skip_serializing_if = "Option::is_none")]
    sync_outputs: Option<bool>,
}

#[derive(clap::Subcommand, Debug)]
pub enum Command {
    Next,
    Pause,
    Resume,
    Status,
}

#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, ValueEnum, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BackendType {
    Hyprland,
    Sway,
    Mango,
}

#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, ValueEnum, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RendererType {
    Swaybg,
    #[clap(alias = "swww")]
    #[serde(alias = "swww")]
    Awww,
    #[cfg(feature = "native-renderer")]
    Native,
}

/// The final configuration used by the application
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct Config {
    pub wallpaper_dir: PathBuf,
    pub time: Option<String>,
    pub backend: BackendType,
    pub renderer: RendererType,
    pub outputs: Vec<String>,
    pub transition_type: String,
    pub transition_step: u8,
    pub transition_fps: u8,
    pub daemon: bool,
    pub sync_outputs: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            wallpaper_dir: PathBuf::from("."),
            time: None,
            backend: BackendType::Sway,
            renderer: RendererType::Swaybg,
            outputs: Vec::new(),
            transition_type: "simple".to_string(),
            transition_step: 90,
            transition_fps: 30,
            daemon: false,
            sync_outputs: false,
        }
    }
}

impl Config {
    pub fn from_cli(cli: Cli) -> anyhow::Result<Self> {
        let mut builder = Figment::new().merge(Serialized::defaults(Self::default()));

        // 1. Determine config file path
        // Priority: CLI arg > XDG Config > None
        let config_file = cli.config.or_else(|| {
            // with_prefix returns BaseDirectories directly in your version
            let xdg_dirs = xdg::BaseDirectories::with_prefix("randpaper");
            xdg_dirs.find_config_file("config.toml")
        });
        // 2. Load Config File if found
        if let Some(path) = config_file {
            builder = builder.merge(Toml::file(path));
        }

        // 3. CLI overrides
        let overrides = CliOverrides {
            wallpaper_dir: cli.wallpaper_dir,
            time: cli.time,
            backend: cli.backend,
            renderer: cli.renderer,
            outputs: cli.outputs,
            transition_type: cli.transition_type,
            transition_step: cli.transition_step,
            transition_fps: cli.transition_fps,
            daemon: cli.daemon,
            sync_outputs: cli.sync_outputs,
        };

        builder = builder.merge(Serialized::defaults(overrides));

        // 4. Merge Environment Variables (optional, but good practice)
        builder = builder.merge(Env::prefixed("RANDPAPER_"));

        Ok(builder.extract()?)
    }
}

#[cfg(test)]
mod tests {
    use super::Cli;
    use clap::CommandFactory;

    #[test]
    fn verify_cli() {
        Cli::command().debug_assert();
    }
}
