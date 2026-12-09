use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use randpaper_lib::wallpaper::WallpaperCache;

pub struct NativeRenderer {
    handles: Vec<tokio::task::JoinHandle<()>>,
    stop_flags: Vec<Arc<AtomicBool>>,
    /// Every monitor seen so far, including ones that are currently off.
    known_monitors: Vec<String>,
}

impl NativeRenderer {
    pub const fn new() -> Self {
        Self {
            handles: Vec::new(),
            stop_flags: Vec::new(),
            known_monitors: Vec::new(),
        }
    }
    pub fn apply(&mut self, cache: &WallpaperCache, monitors: &[String], shared: Option<&Path>) {
        for flag in self.stop_flags.drain(..) {
            flag.store(true, Ordering::Relaxed);
        }
        for handle in self.handles.drain(..) {
            handle.abort();
        }
        // A cycle can fire while a monitor is asleep and missing from `monitors`.
        // Keep a rendererer for it anyway, so it has a wallpaper when it wakes up.
        for monitor in monitors {
            if !self.known_monitors.contains(monitor) {
                self.known_monitors.push(monitor.clone());
            }
        }
        for monitor in &self.known_monitors {
            let img_path =
                shared.map_or_else(|| cache.pick_random().to_path_buf(), Path::to_path_buf);
            let monitor_name = monitor.clone();
            let stop = Arc::new(AtomicBool::new(false));
            self.stop_flags.push(Arc::clone(&stop));
            let handle = tokio::task::spawn_blocking(move || {
                if let Err(e) =
                    randpaper_lib::layer::render_wallpaper(&img_path, Some(&monitor_name), &stop)
                {
                    log::error!("native renderer error on {monitor_name}: {e:#}");
                }
            });
            self.handles.push(handle);
        }
    }
}
