pub mod awww;
#[cfg(feature = "native-renderer")]
pub mod native;
mod swaybg;

use tokio::process::Child;

use crate::cli::{Config, RendererType};
#[cfg(feature = "native-renderer")]
use crate::daemon::render::native::NativeRenderer;
use randpaper_lib::wallpaper::WallpaperCache;

/// Manages the lifecycle and execution of wallpaper rendering backends.
///
/// The `Renderer` abstracts over different wallpaper utilities (like `awww` or `swaybg`),
/// handling process management for long-running children and binary detection.
pub struct Renderer {
    /// Holds a reference to the active `swaybg` process, if running.
    /// This allows the renderer to kill the old process before starting a new one.
    swaybg_child: Option<Child>,
    /// The path to the detected `awww` binary.
    awww_bin: Option<String>,
    /// Handles for the per-monitor native renderer threads.
    #[cfg(feature = "native-renderer")]
    native: NativeRenderer,
}

impl Renderer {
    /// Creates a new `Renderer` instance based on the user's CLI configuration.
    ///
    /// If the `Awww` renderer is selected, this method will:
    /// 1. Detect the `awww` binary in the system path.
    /// 2. Ensure the `awww` daemon is initialized and running.
    ///
    /// # Errors
    ///
    /// Returns an error if the renderer initialization (e.g., starting the daemon) fails.
    pub async fn new(config: &Config) -> anyhow::Result<Self> {
        let awww_bin = match config.renderer {
            RendererType::Awww => {
                let bin = awww::detect_awww_binary().await;
                awww::ensure_awww_daemon(&bin).await?;
                Some(bin)
            }
            RendererType::Swaybg => None,
            #[cfg(feature = "native-renderer")]
            RendererType::Native => None,
        };
        Ok(Self {
            swaybg_child: None,
            awww_bin,
            #[cfg(feature = "native-renderer")]
            native: NativeRenderer::new(),
        })
    }

    /// Applies the current wallpaper configuration to the specified monitors.
    ///
    /// This method routes the request to the appropriate backend module based on
    /// the `RendererType` provided in the CLI arguments.
    ///
    /// # Arguments
    ///
    /// * `cli` - The global command-line configuration.
    /// * `cache` - The cache containing the wallpaper images to be displayed.
    /// * `monitors` - A list of monitor names (e.g., "eDP-1", "DP-2") to update.
    ///
    /// # Panics
    ///
    /// Panics if the renderer is set to `Awww` but the binary path was never initialized.
    pub async fn apply(
        &mut self,
        config: &Config,
        cache: &WallpaperCache,
        monitors: &[String],
    ) -> anyhow::Result<()> {
        // Pick once for all monitors if sync_outputs is enabled, otherwise None
        // signals each backend to pick independently per monitor.
        let shared = config.sync_outputs.then(|| cache.pick_random());
        match config.renderer {
            RendererType::Swaybg => {
                swaybg::apply(cache, monitors, &mut self.swaybg_child, shared).await
            }
            RendererType::Awww => {
                let bin = self.awww_bin.as_deref().expect("Renderer::new sets this");
                awww::apply(config, cache, shared, monitors, bin).await
            }

            #[cfg(feature = "native-renderer")]
            RendererType::Native => {
                self.native.apply(cache, monitors, shared);
                Ok(())
            }
        }
    }
}
