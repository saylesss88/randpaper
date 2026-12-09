use std::{
    num::NonZeroU32, path::Path, sync::Arc, sync::atomic::AtomicBool, sync::atomic::Ordering,
};

use image::{DynamicImage, imageops::FilterType};
use rustix::event::Timespec;
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, FrameCallbackData},
    delegate_registry,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    shell::{
        WaylandSurface,
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
    },
    shm::{Shm, ShmHandler, slot::SlotPool},
};
use wayland_client::{
    Connection, QueueHandle,
    globals::registry_queue_init,
    protocol::{wl_output, wl_shm, wl_surface},
};

use crate::errors::RenderError;

/// Render a wallpaper image on a Wayland output and block until the
/// connection is closed.
///
/// * `image_path`   – path to the image (JPEG, PNG, BMP, WebP)
/// * `output_name`  – connector name e.g. `"eDP-1"`. `None` lets the
///   compositor choose (good for single-monitor setups). A named output that
///   isn't connected is waited for, not replaced by another one.
///
/// Monitors can disappear and come back (sleep, DPMS, hotplug). The wallpaper is
/// drawn again each time the output returns.
///
/// # Errors
/// Returns an error if the Wayland connection fails, the image cannot be
/// decoded, or a required protocol is unavailable.
pub fn render_wallpaper(
    image_path: &Path,
    output_name: Option<&str>,
    stop: &Arc<AtomicBool>,
) -> Result<(), RenderError> {
    let conn = Connection::connect_to_env()?;
    // registry_queue_init is generic over the dispatch state Rust infers
    // WallpaperState here because every .bind() / OutputState::new call below
    // constrains the queue handle type to WallpaperState.
    let (globals, mut event_queue) = registry_queue_init(&conn)?;
    let qh = event_queue.handle();

    // Bind the three globals we need. All delegate macros for these are on
    // WallpaperState, so the qh type is correctly inferred.
    let compositor =
        CompositorState::bind(&globals, &qh).map_err(|e| RenderError::Wayland(format!("{e:?}")))?;
    let layer_shell =
        LayerShell::bind(&globals, &qh).map_err(|e| RenderError::Wayland(format!("{e:?}")))?;
    let shm = Shm::bind(&globals, &qh).map_err(|e| RenderError::Wayland(format!("{e:?}")))?;

    // Decode the image before entering the event loop.
    let image = image::open(image_path)?;

    let mut state = WallpaperState {
        registry_state: RegistryState::new(&globals),
        output_state: OutputState::new(&globals, &qh),
        compositor,
        layer_shell,
        shm,
        pool: None,
        layer: None,
        image,
        width: 0,
        height: 0,
        needs_draw: true,
        target_output: output_name.map(str::to_owned),
        draw_error: None,
    };

    // One roundtrip so that OutputState is populated and new_output() fires
    // for every currently-connected monitor. If output_name matched, state.layer
    // is now Some. If no name was requested, we create a surface with output=None.
    event_queue.roundtrip(&mut state)?;

    if state.layer.is_none()
        && let Some(name) = output_name
    {
        // Don't fall back to another output: that would cover its wallpaper.
        // new_output() creates the surface once the monitor shows up.
        log::info!("output {name} is not connected, waiting for it");
    }

    loop {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        // Flush pending requests
        event_queue
            .flush()
            .map_err(|e| RenderError::Wayland(e.to_string()))?;
        // Poll with a short timeout so stop flag is checked regularly
        if let Some(guard) = event_queue.prepare_read() {
            let fd = guard.connection_fd();
            let mut pollfd = [rustix::event::PollFd::new(
                &fd,
                rustix::event::PollFlags::IN,
            )];
            let timeout = Timespec {
                tv_sec: 0,
                tv_nsec: 100_000_000,
            };
            let _ = rustix::event::poll(&mut pollfd, Some(&timeout));
            let _ = guard.read();
        } // Use a short timeout so we don't block forever

        event_queue.dispatch_pending(&mut state)?;

        if let Some(e) = state.draw_error.take() {
            log::error!("failed to draw wallpaper on {output_name:?}: {e}");
        }
    }
}

// ─── Main renderer state ──────────────────────────────────────────────────────

struct WallpaperState {
    registry_state: RegistryState,
    output_state: OutputState,
    // Globals stored so we can create surfaces after the initial roundtrip.
    compositor: CompositorState,
    layer_shell: LayerShell,
    shm: Shm,
    pool: Option<SlotPool>,
    // pool: SlotPool,
    layer: Option<LayerSurface>,
    image: DynamicImage,
    width: u32,
    height: u32,
    /// Set whenever the current surface has no buffer of the right size yet.
    needs_draw: bool,
    /// Connector name we want to render on, e.g. "eDP-1".
    target_output: Option<String>,
    draw_error: Option<RenderError>,
}

impl WallpaperState {
    /// Create and configure the layer surface, optionally pinned to a specific output.
    fn create_layer_surface(
        &mut self,
        qh: &QueueHandle<Self>,
        output: Option<&wl_output::WlOutput>,
    ) {
        let surface = self.compositor.create_surface(qh);
        let layer = self.layer_shell.create_layer_surface(
            qh,
            surface,
            Layer::Background,
            Some("randpaper"),
            output,
        );
        layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.set_size(0, 0); // fill the output
        layer.commit();
        self.layer = Some(layer);
        // A new surface starts out empty, so the next configure must draw.
        self.pool = None;
        self.needs_draw = true;
    }

    fn draw(&mut self, qh: &QueueHandle<Self>) -> Result<(), RenderError> {
        let Some(ref layer) = self.layer else {
            return Ok(());
        };

        let width = self.width;
        let height = self.height;
        let stride = width.cast_signed() * 4;

        let needed = (stride.cast_unsigned() as usize)
            .checked_mul(height as usize)
            .ok_or(RenderError::Overflow)?;

        let pool = self
            .pool
            .as_mut()
            .ok_or_else(|| RenderError::Wayland("pool not initialized".into()))?;

        if pool.len() < needed {
            pool.resize(needed)?;
        }

        let (buffer, canvas) = pool
            .create_buffer(
                width.cast_signed(),
                height.cast_signed(),
                stride,
                wl_shm::Format::Xrgb8888,
            )
            .map_err(|e| RenderError::Wayland(format!("{e:?}")))?;

        // Scale to fill (cover mode), then blit RGBA → BGRX.
        let scaled = self
            .image
            .resize_to_fill(width, height, FilterType::Lanczos3)
            .into_rgba8();

        // wl_shm Xrgb8888 is little-endian: bytes are [B, G, R, X].
        for (dst, src) in canvas
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(scaled.pixels())
        {
            let [r, g, b, _a] = src.0;
            dst[0] = b;
            dst[1] = g;
            dst[2] = r;
            dst[3] = 0xFF;
        }
        layer
            .wl_surface()
            .damage_buffer(0, 0, width.cast_signed(), height.cast_signed());
        buffer.attach_to(layer.wl_surface()).expect("buffer attach");
        layer.wl_surface().commit();

        // Request a callback for the next frame so Wayland doesn't starve.
        layer
            .wl_surface()
            .frame(qh, FrameCallbackData(layer.wl_surface().clone()));

        // Finish the function successfully
        Ok(())
    }
}

// ─── Handler impls ────────────────────────────────────────────────────────────

impl CompositorHandler for WallpaperState {
    fn scale_factor_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _new_factor: i32,
    ) {
    }
    fn transform_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _new_transform: wl_output::Transform,
    ) {
    }
    fn frame(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _time: u32,
    ) {
        // Static wallpaper: only redraw if something changed (e.g. resize).
        // Keeping this as a no-op avoids burning CPU on every vsync.
        let _ = qh;
    }
    fn surface_enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }
    fn surface_leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for WallpaperState {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        let name = self.output_state.info(&output).and_then(|i| i.name);
        log::debug!(
            "new_output fired: {:?}, target: {:?}",
            name,
            self.target_output
        );

        // Only set dimensions if this is our target output
        if let Some(ref target) = self.target_output {
            if self
                .output_state
                .info(&output)
                .and_then(|i| i.name)
                .as_deref()
                == Some(target.as_str())
            {
                if let Some(info) = self.output_state.info(&output)
                    && let Some(mode) = info.modes.iter().find(|m| m.current)
                {
                    self.width = mode.dimensions.0.cast_unsigned();
                    self.height = mode.dimensions.1.cast_unsigned();
                }
                self.create_layer_surface(qh, Some(&output));
            }
        } else {
            // No target, take dimensions from whatever output fires
            if let Some(info) = self.output_state.info(&output)
                && let Some(mode) = info.modes.iter().find(|m| m.current)
            {
                self.width = mode.dimensions.0.cast_unsigned();
                self.height = mode.dimensions.1.cast_unsigned();
            }
            if self.layer.is_none() {
                self.create_layer_surface(qh, None);
            }
        }
    }

    fn update_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
    }
    fn output_destroyed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
    }
}

impl LayerShellHandler for WallpaperState {
    fn closed(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, layer: &LayerSurface) {
        log::debug!("closed fired for target: {:?}", self.target_output);
        // The output went away. Drop the dead surface; new_output() makes a
        // fresh one when the monitor returns. Ignore a late event for a surface
        // that has already been replaced.
        if self.layer.as_ref() == Some(layer) {
            self.layer = None;
            self.pool = None;
        }
    }

    fn configure(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _serial: u32,
    ) {
        if self.layer.as_ref() != Some(layer) {
            return;
        }
        let width = NonZeroU32::new(configure.new_size.0).map_or(1920, NonZeroU32::get);
        let height = NonZeroU32::new(configure.new_size.1).map_or(1080, NonZeroU32::get);
        if (width, height) != (self.width, self.height) {
            self.width = width;
            self.height = height;
            self.needs_draw = true;
        }

        let needed = self.width as usize * self.height as usize * 4;
        match &mut self.pool {
            Some(pool) if pool.len() < needed => {
                let _ = pool.resize(needed);
            }
            None => match SlotPool::new(needed, &self.shm) {
                Ok(pool) => self.pool = Some(pool),
                Err(e) => {
                    self.draw_error = Some(RenderError::from(e));
                    return;
                }
            },
            _ => {}
        }
        if self.needs_draw {
            match self.draw(qh) {
                Ok(()) => self.needs_draw = false,
                Err(e) => self.draw_error = Some(e),
            }
        }
    }
}

impl ShmHandler for WallpaperState {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

// ─── Delegation macros ────────────────────────────────────────────────────────

delegate_registry!(WallpaperState);
impl ProvidesRegistryState for WallpaperState {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState];
}
smithay_client_toolkit::delegate_dispatch2!(WallpaperState);
