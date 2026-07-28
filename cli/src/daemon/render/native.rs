use crate::wallpaper::WallpaperCache;
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

pub struct NativeRenderer {
    handles: Vec<tokio::task::JoinHandle<()>>,
    stop_flags: Vec<Arc<AtomicBool>>,
}

impl NativeRenderer {
    pub const fn new() -> Self {
        Self {
            handles: Vec::new(),
            stop_flags: Vec::new(),
        }
    }
    pub fn apply(&mut self, cache: &WallpaperCache, monitors: &[String], shared: Option<&Path>) {
        for flag in self.stop_flags.drain(..) {
            flag.store(true, Ordering::Relaxed);
        }
        for handle in self.handles.drain(..) {
            handle.abort();
        }
        for monitor in monitors {
            let img_path = shared
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| cache.pick_random().to_path_buf());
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
