#![expect(clippy::missing_errors_doc)]
#![expect(clippy::undocumented_unsafe_blocks)]
#![expect(clippy::unwrap_used)] // TODO(emilk): avoid unwraps
#![expect(unsafe_code)]

use crate::{RenderState, SurfaceConfig, SurfaceErrorAction, WgpuConfiguration, renderer};
use crate::{RendererOptions, capture::CaptureState};
use core::num::NonZeroU32;
use egui::{Context, ViewportId, ViewportIdMap, ViewportIdSet};
use std::sync::Arc;

struct SurfaceState {
    surface: wgpu::Surface<'static>,
    alpha_mode: wgpu::CompositeAlphaMode,
    width: u32,
    height: u32,
    /// SolidCraft: the window's size in pixels, which `width`/`height` may be clamped down from.
    requested: (u32, u32),
    /// SolidCraft: `width / requested.0` (1 unless clamped); egui is drawn at this scale so the
    /// whole window still fits in the smaller surface.
    scale: f32,
    resizing: bool,
    needs_reconfigure: bool,
    needs_recreate: bool,
}


/// Everything you need to paint egui with [`wgpu`] on [`winit`].
///
/// Alternatively you can use [`crate::Renderer`] directly.
///
/// NOTE: all egui viewports share the same painter.
pub struct Painter {
    context: Context,
    config: WgpuConfiguration,
    options: RendererOptions,
    support_transparent_backbuffer: bool,
    screen_capture_state: Option<CaptureState>,

    instance: wgpu::Instance,
    render_state: Option<RenderState>,

    // Per viewport/window:
    depth_texture_view: ViewportIdMap<wgpu::TextureView>,
    msaa_texture_view: ViewportIdMap<wgpu::TextureView>,
    surfaces: ViewportIdMap<SurfaceState>,

    /// SolidCraft: last time a frame was presented successfully without a GLES fault.
    last_present_ok: Option<web_time::Instant>,
    /// SolidCraft: when the current unhealthy present streak began (watchdog clock; not reset
    /// on recreate attempts, so a soft black screen still trips at ~2 s).
    unhealthy_since: Option<web_time::Instant>,
    /// SolidCraft: consecutive paints that failed to present while the window was shown.
    consecutive_present_misses: u32,
    /// SolidCraft: surface/device recovery with backoff (stops recreate/log spam).
    recovery: SurfaceRecovery,
}

/// SolidCraft: GLES black-screen recovery — backoff between surface recreates, escalate to a
/// full device/context reset, and stay quiet while failed so logcat is not flooded.
#[derive(Clone, Debug, Default)]
struct SurfaceRecovery {
    /// Failed surface recreate attempts since the last healthy present.
    surface_failures: u32,
    /// Do not attempt another recreate before this instant (0.5 / 1 / 2 / 4 s).
    next_attempt_at: Option<web_time::Instant>,
    /// After enough surface failures, drop adapter+device and rebuild.
    need_device_reset: bool,
    /// Suppress per-frame GL / recreate / panic logs while recovering.
    quiet: bool,
    /// Already logged that we entered quiet recovery.
    quiet_announced: bool,
}

impl Painter {
    /// Manages [`wgpu`] state, including surface state, required to render egui.
    ///
    /// Only the [`wgpu::Instance`] is initialized here. Device selection and the initialization
    /// of render + surface state is deferred until the painter is given its first window target
    /// via [`set_window()`](Self::set_window). (Ensuring that a device that's compatible with the
    /// native window is chosen)
    ///
    /// Before calling [`paint_and_update_textures()`](Self::paint_and_update_textures) a
    /// [`wgpu::Surface`] must be initialized (and corresponding render state) by calling
    /// [`set_window()`](Self::set_window) once you have
    /// a [`winit::window::Window`] with a valid `.raw_window_handle()`
    /// associated.
    pub async fn new(
        context: Context,
        config: WgpuConfiguration,
        support_transparent_backbuffer: bool,
        options: RendererOptions,
    ) -> Self {
        let instance = config.wgpu_setup.new_instance().await;

        Self {
            context,
            config,
            options,
            support_transparent_backbuffer,
            screen_capture_state: None,

            instance,
            render_state: None,

            depth_texture_view: Default::default(),
            surfaces: Default::default(),
            msaa_texture_view: Default::default(),

            last_present_ok: None,
            unhealthy_since: None,
            consecutive_present_misses: 0,
            recovery: SurfaceRecovery::default(),
        }
    }

    /// Get the [`RenderState`].
    ///
    /// Will return [`None`] if the render state has not been initialized yet.
    pub fn render_state(&self) -> Option<RenderState> {
        self.render_state.clone()
    }

    /// The surface configuration (present mode, frame latency) the surfaces are configured with.
    pub fn surface_config(&self) -> SurfaceConfig {
        self.config.surface
    }

    /// Change the surface configuration (present mode, frame latency) at runtime.
    ///
    /// All surfaces are reconfigured before the next paint.
    ///
    /// This is cheap to call every frame.
    pub fn set_surface_config(&mut self, surface_config: SurfaceConfig) {
        if self.config.surface == surface_config {
            return;
        }

        self.config.surface = surface_config;

        #[expect(clippy::iter_over_hash_type)]
        for surface in self.surfaces.values_mut() {
            surface.needs_reconfigure = true;
        }
    }

    fn configure_surface(
        surface_state: &SurfaceState,
        render_state: &RenderState,
        config: &SurfaceConfig,
    ) {
        profiling::function_scope!();

        let SurfaceConfig {
            present_mode,
            desired_maximum_frame_latency,
        } = *config;

        // Transaction presentation can hold a drawable during AppKit live resize. Keep the
        // configured low-latency path normally, but use three Metal drawables while resizing.
        #[cfg(all(target_os = "macos", feature = "macos-window-resize-jitter-fix"))]
        let desired_maximum_frame_latency = if surface_state.resizing {
            Some(desired_maximum_frame_latency.unwrap_or(2).max(2))
        } else {
            desired_maximum_frame_latency
        };

        let width = surface_state.width;
        let height = surface_state.height;

        let mut surf_config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: render_state.target_format,
            present_mode,
            alpha_mode: surface_state.alpha_mode,
            view_formats: vec![render_state.target_format],
            ..surface_state
                .surface
                .get_default_config(&render_state.adapter, width, height)
                .expect("The surface isn't supported by this adapter")
        };

        if let Some(desired_maximum_frame_latency) = desired_maximum_frame_latency {
            surf_config.desired_maximum_frame_latency = desired_maximum_frame_latency;
        }

        surface_state
            .surface
            .configure(&render_state.device, &surf_config);
    }

    /// SolidCraft: mark the viewport surface for recreation on the next paint (e.g. after a
    /// GLES adapter-context lock panic was caught). Honours recovery backoff so we do not
    /// recreate every frame.
    pub fn request_surface_recreate(&mut self, viewport_id: ViewportId) {
        self.mark_unhealthy();
        self.schedule_surface_recreate(viewport_id);
    }

    /// SolidCraft: no successful present for this long while painting → recreate the surface.
    const PRESENT_WATCHDOG: web_time::Duration = web_time::Duration::from_secs(2);
    /// SolidCraft: backoff before the Nth recovery attempt (first attempt is immediate).
    const RECREATE_BACKOFF_SECS: [f32; 5] = [0.0, 0.5, 1.0, 2.0, 4.0];
    /// SolidCraft: surface recreate failures before dropping the GL context + adapter.
    const SURFACE_FAILS_BEFORE_DEVICE_RESET: u32 = 3;

    fn mark_unhealthy(&mut self) {
        if self.unhealthy_since.is_none() {
            self.unhealthy_since = Some(web_time::Instant::now());
        }
    }

    fn mark_healthy(&mut self) {
        self.last_present_ok = Some(web_time::Instant::now());
        self.unhealthy_since = None;
        self.consecutive_present_misses = 0;
        self.recovery = SurfaceRecovery::default();
    }

    fn enter_quiet_recovery(&mut self, why: &str) {
        self.recovery.quiet = true;
        if !self.recovery.quiet_announced {
            log::error!(
                "egui-wgpu: entering quiet GLES recovery ({why}); suppressing per-frame paint/GL logs"
            );
            self.recovery.quiet_announced = true;
        }
    }

    fn recovery_log(&self, message: impl AsRef<str>) {
        if !self.recovery.quiet {
            log::error!("{}", message.as_ref());
        }
    }

    fn backoff_delay(failures_so_far: u32) -> web_time::Duration {
        let idx = failures_so_far.min(Self::RECREATE_BACKOFF_SECS.len() as u32 - 1) as usize;
        web_time::Duration::from_secs_f32(Self::RECREATE_BACKOFF_SECS[idx])
    }

    /// Schedule a surface recreate with backoff; escalate to a full device reset after enough fails.
    fn schedule_surface_recreate(&mut self, viewport_id: ViewportId) {
        if let Some(until) = self.recovery.next_attempt_at
            && web_time::Instant::now() < until
        {
            let wait = until.saturating_duration_since(web_time::Instant::now());
            self.context.request_repaint_after_for(wait, viewport_id);
            return;
        }
        if self.recovery.need_device_reset {
            self.context.request_repaint_of(viewport_id);
            return;
        }
        if let Some(surface_state) = self.surfaces.get_mut(&viewport_id) {
            surface_state.needs_recreate = true;
        }
        self.context.request_repaint_of(viewport_id);
    }

    fn note_recreate_failure(&mut self, viewport_id: ViewportId, err: &crate::WgpuError) {
        self.mark_unhealthy();
        let delay = Self::backoff_delay(self.recovery.surface_failures);
        self.recovery.surface_failures = self.recovery.surface_failures.saturating_add(1);
        self.enter_quiet_recovery(&format!("surface recreate failed: {err}"));
        if self.recovery.surface_failures >= Self::SURFACE_FAILS_BEFORE_DEVICE_RESET {
            self.recovery.need_device_reset = true;
            self.recovery_log(format!(
                "egui-wgpu: {0} surface recreate failures — will rebuild GL context/adapter after {delay:?}",
                self.recovery.surface_failures
            ));
        } else {
            self.recovery_log(format!(
                "egui-wgpu: surface recreate failed for {viewport_id:?}: {err}; backoff {delay:?}"
            ));
        }
        if delay.is_zero() {
            self.recovery.next_attempt_at = None;
            self.context.request_repaint_of(viewport_id);
        } else {
            self.recovery.next_attempt_at = Some(web_time::Instant::now() + delay);
            self.context.request_repaint_after_for(delay, viewport_id);
        }
    }

    /// SolidCraft: after present, drain GLES errors and check the default framebuffer.
    /// Returns true when the surface/context should be recreated (0x506 / incomplete FBO /
    /// lock failure). Non-GLES backends return false. `quiet` suppresses per-error logs.
    #[cfg(not(target_arch = "wasm32"))]
    fn gles_fault_after_present(device: &wgpu::Device, quiet: bool) -> bool {
        use glow::HasContext as _;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: we only read GL error state / framebuffer status and do not destroy the
            // device; the guard is dropped before any further wgpu use of this device.
            let Some(hal) = (unsafe { device.as_hal::<wgpu::hal::api::Gles>() }) else {
                return false;
            };
            let gl = hal.context().lock();
            let mut bad = false;
            // Drain the error queue (SwiftShader logs 0x506 = INVALID_FRAMEBUFFER_OPERATION).
            loop {
                // SAFETY: get_error is a read-only GL query on the current context.
                let err = unsafe { gl.get_error() };
                if err == glow::NO_ERROR {
                    break;
                }
                if !quiet {
                    log::error!("egui-wgpu: GL error 0x{err:X} after present");
                }
                if err == glow::INVALID_FRAMEBUFFER_OPERATION {
                    bad = true;
                }
            }
            // SAFETY: check_framebuffer_status on the default framebuffer.
            let status = unsafe { gl.check_framebuffer_status(glow::FRAMEBUFFER) };
            if status != glow::FRAMEBUFFER_COMPLETE && status != 0 {
                if !quiet {
                    log::error!(
                        "egui-wgpu: framebuffer incomplete after present (status=0x{status:X})"
                    );
                }
                bad = true;
            }
            bad
        }));
        match result {
            Ok(bad) => bad,
            Err(_) => {
                if !quiet {
                    log::error!(
                        "egui-wgpu: GLES context lock panicked while checking GL errors after present"
                    );
                }
                true
            }
        }
    }

    #[cfg(target_arch = "wasm32")]
    fn gles_fault_after_present(_device: &wgpu::Device, _quiet: bool) -> bool {
        false
    }

    /// Drop the existing [`wgpu::Surface`] for `viewport_id` and create a fresh one for the
    /// given window via [`wgpu::Instance::create_surface`], then configure it.
    ///
    /// Used to recover from [`wgpu::CurrentSurfaceTexture::Lost`], where reconfiguring the
    /// existing surface object cannot recover.
    ///
    /// SolidCraft: explicitly drop the old wgpu surface (and its EGL window surface) and poll
    /// the device before creating a new one, so Android/SwiftShader does not BadAlloc in a loop.
    fn recreate_surface(
        &mut self,
        viewport_id: ViewportId,
        window: &Arc<winit::window::Window>,
    ) -> Result<(), crate::WgpuError> {
        profiling::function_scope!();

        self.depth_texture_view.remove(&viewport_id);
        self.msaa_texture_view.remove(&viewport_id);

        let Some(old_state) = self.surfaces.remove(&viewport_id) else {
            return Ok(());
        };
        let width = old_state.requested.0;
        let height = old_state.requested.1;
        let resizing = old_state.resizing;
        // Drop the wgpu surface (and its native EGL window surface) before
        // create_window_surface runs again (BadAlloc / Invalid surface otherwise).
        drop(old_state);

        if let Some(rs) = &self.render_state {
            // Best-effort: let the device finish referring to the old swapchain.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _ = rs.device.poll(wgpu::PollType::Poll);
            }));
        }

        let surface = self.instance.create_surface(Arc::clone(window))?;
        self.install_surface(surface, viewport_id, width, height, resizing);
        Ok(())
    }

    /// SolidCraft: drop every surface and the render state (adapter/device/queue), then build a
    /// new GLES context compatible with `window`. Used after repeated surface recreate failures.
    #[cfg(not(target_arch = "wasm32"))]
    fn recreate_device_and_surface(
        &mut self,
        viewport_id: ViewportId,
        window: &Arc<winit::window::Window>,
    ) -> Result<(), crate::WgpuError> {
        profiling::function_scope!();
        log::error!(
            "egui-wgpu: rebuilding GL context/adapter for {viewport_id:?} after repeated surface failures"
        );

        let surfaces = std::mem::take(&mut self.surfaces);
        let views = (
            std::mem::take(&mut self.depth_texture_view),
            std::mem::take(&mut self.msaa_texture_view),
        );
        let capture = self.screen_capture_state.take();
        let render_state = self.render_state.take();
        // Drop off-thread when possible so a stuck EGL destroy cannot block the UI forever.
        let _ = std::thread::Builder::new()
            .name("egui-wgpu GLES reset".into())
            .spawn(move || {
                drop(surfaces);
                if let Some(rs) = &render_state {
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        let _ = rs.device.poll(wgpu::PollType::Poll);
                    }));
                }
                drop(views);
                drop(capture);
                drop(render_state);
            });

        let size = window.inner_size();
        let surface = self.instance.create_surface(Arc::clone(window))?;
        let render_state =
            pollster::block_on(RenderState::create(&self.config, &self.instance, Some(&surface), self.options))?;
        self.render_state = Some(render_state);
        self.install_surface(surface, viewport_id, size.width, size.height, false);
        self.mark_healthy();
        Ok(())
    }

    #[cfg(target_arch = "wasm32")]
    fn recreate_device_and_surface(
        &mut self,
        viewport_id: ViewportId,
        window: &Arc<winit::window::Window>,
    ) -> Result<(), crate::WgpuError> {
        self.recreate_surface(viewport_id, window)
    }

    /// Updates (or clears) the [`winit::window::Window`] associated with the [`Painter`]
    ///
    /// This creates a [`wgpu::Surface`] for the given Window (as well as initializing render
    /// state if needed) that is used for egui rendering.
    ///
    /// This must be called before trying to render via
    /// [`paint_and_update_textures`](Self::paint_and_update_textures)
    ///
    /// # Portability
    ///
    /// _In particular it's important to note that on Android a it's only possible to create
    /// a window surface between `Resumed` and `Paused` lifecycle events, and Winit will panic on
    /// attempts to query the raw window handle while paused._
    ///
    /// On Android [`set_window`](Self::set_window) should be called with `Some(window)` for each
    /// `Resumed` event and `None` for each `Paused` event. Currently, on all other platforms
    /// [`set_window`](Self::set_window) may be called with `Some(window)` as soon as you have a
    /// valid [`winit::window::Window`].
    ///
    /// # Errors
    /// If the provided wgpu configuration does not match an available device.
    pub async fn set_window(
        &mut self,
        viewport_id: ViewportId,
        window: Option<Arc<winit::window::Window>>,
    ) -> Result<(), crate::WgpuError> {
        profiling::scope!("Painter::set_window"); // profile_function gives bad names for async functions

        if let Some(window) = window {
            let size = window.inner_size();
            if !self.surfaces.contains_key(&viewport_id) {
                let surface = self.instance.create_surface(window)?;
                self.add_surface(surface, viewport_id, size).await?;
            }
        } else {
            log::warn!("No window - clearing all surfaces");
            self.surfaces.clear();
        }
        Ok(())
    }

    /// Updates (or clears) the [`winit::window::Window`] associated with the [`Painter`] without taking ownership of the window.
    ///
    /// Like [`set_window`](Self::set_window) except:
    ///
    /// # Safety
    /// The user is responsible for ensuring that the window is alive for as long as it is set.
    pub async unsafe fn set_window_unsafe(
        &mut self,
        viewport_id: ViewportId,
        window: Option<&winit::window::Window>,
    ) -> Result<(), crate::WgpuError> {
        profiling::scope!("Painter::set_window_unsafe"); // profile_function gives bad names for async functions

        if let Some(window) = window {
            let size = window.inner_size();
            if !self.surfaces.contains_key(&viewport_id) {
                let surface = unsafe {
                    self.instance
                        .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::from_window(&window)?)?
                };
                self.add_surface(surface, viewport_id, size).await?;
            }
        } else {
            log::warn!("No window - clearing all surfaces");
            self.surfaces.clear();
        }
        Ok(())
    }

    async fn add_surface(
        &mut self,
        surface: wgpu::Surface<'static>,
        viewport_id: ViewportId,
        size: winit::dpi::PhysicalSize<u32>,
    ) -> Result<(), crate::WgpuError> {
        if self.render_state.is_none() {
            let render_state =
                RenderState::create(&self.config, &self.instance, Some(&surface), self.options)
                    .await?;
            self.render_state = Some(render_state);
        }
        self.install_surface(surface, viewport_id, size.width, size.height, false);
        Ok(())
    }

    /// Inserts a freshly created surface into [`Self::surfaces`] and configures it.
    ///
    /// Render state must already be initialised before calling this.
    // NOTE: The same assumption is already required by `resize_and_generate_depth_texture_view_and_msaa_view`.
    fn install_surface(
        &mut self,
        surface: wgpu::Surface<'static>,
        viewport_id: ViewportId,
        width: u32,
        height: u32,
        resizing: bool,
    ) {
        let alpha_mode = {
            // Panic: We use the same failure mode as `resize_and_generate_depth_texture_view_and_msaa_view`
            let render_state = self
                .render_state
                .as_ref()
                .expect("install_surface called before render_state initialization");
            if self.support_transparent_backbuffer {
                let supported_alpha_modes =
                    surface.get_capabilities(&render_state.adapter).alpha_modes;
                // Prefer pre multiplied over post multiplied!
                if supported_alpha_modes.contains(&wgpu::CompositeAlphaMode::PreMultiplied) {
                    wgpu::CompositeAlphaMode::PreMultiplied
                } else if supported_alpha_modes.contains(&wgpu::CompositeAlphaMode::PostMultiplied)
                {
                    wgpu::CompositeAlphaMode::PostMultiplied
                } else {
                    log::warn!(
                        "Transparent window was requested, but the active wgpu surface does not support a `CompositeAlphaMode` with transparency."
                    );
                    wgpu::CompositeAlphaMode::Auto
                }
            } else {
                wgpu::CompositeAlphaMode::Auto
            }
        };
        self.surfaces.insert(
            viewport_id,
            SurfaceState {
                surface,
                width,
                height,
                requested: (width, height),
                scale: 1.0,
                alpha_mode,
                resizing,
                needs_reconfigure: false,
                needs_recreate: false,
            },
        );
        let Some(width) = NonZeroU32::new(width) else {
            log::debug!("The window width was zero; skipping generate textures");
            return;
        };
        let Some(height) = NonZeroU32::new(height) else {
            log::debug!("The window height was zero; skipping generate textures");
            return;
        };
        self.resize_and_generate_depth_texture_view_and_msaa_view(viewport_id, width, height);
    }

    /// Returns the maximum texture dimension supported if known
    ///
    /// This API will only return a known dimension after `set_window()` has been called
    /// at least once, since the underlying device and render state are initialized lazily
    /// once we have a window (that may determine the choice of adapter/device).
    pub fn max_texture_side(&self) -> Option<usize> {
        self.render_state
            .as_ref()
            .map(|rs| rs.device.limits().max_texture_dimension_2d as usize)
    }

    fn resize_and_generate_depth_texture_view_and_msaa_view(
        &mut self,
        viewport_id: ViewportId,
        width_in_pixels: NonZeroU32,
        height_in_pixels: NonZeroU32,
    ) {
        profiling::function_scope!();

        // SolidCraft: no unwraps, and a window larger than the device's largest texture (a
        // transient size while a window moves between monitors of different scale, or a window
        // spanning several monitors) gets a surface clamped to it instead of a validation panic.
        let (Some(render_state), Some(surface_state)) = (
            self.render_state.as_ref(),
            self.surfaces.get_mut(&viewport_id),
        ) else {
            log::warn!("Resize before the surface and render state exist; ignored");
            return;
        };

        let max_side = render_state.device.limits().max_texture_dimension_2d;
        let requested = (width_in_pixels.get(), height_in_pixels.get());
        let (width, height, scale) = crate::clamp_surface_extent(requested.0, requested.1, max_side);
        if scale < 1.0 {
            log::warn!(
                "Window of {}x{} pixels is larger than the largest texture ({max_side}); drawing at {width}x{height}",
                requested.0,
                requested.1
            );
        }

        surface_state.width = width;
        surface_state.height = height;
        surface_state.requested = requested;
        surface_state.scale = scale;

        Self::configure_surface(surface_state, render_state, &self.config.surface);

        if let Some(depth_format) = self.options.depth_stencil_format {
            self.depth_texture_view.insert(
                viewport_id,
                render_state
                    .device
                    .create_texture(&wgpu::TextureDescriptor {
                        label: Some("egui_depth_texture"),
                        size: wgpu::Extent3d {
                            width,
                            height,
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count: self.options.msaa_samples.max(1),
                        dimension: wgpu::TextureDimension::D2,
                        format: depth_format,
                        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                            | wgpu::TextureUsages::TEXTURE_BINDING,
                        view_formats: &[depth_format],
                    })
                    .create_view(&wgpu::TextureViewDescriptor::default()),
            );
        }

        if let Some(render_state) = (self.options.msaa_samples > 1)
            .then_some(self.render_state.as_ref())
            .flatten()
        {
            let texture_format = render_state.target_format;
            self.msaa_texture_view.insert(
                viewport_id,
                render_state
                    .device
                    .create_texture(&wgpu::TextureDescriptor {
                        label: Some("egui_msaa_texture"),
                        size: wgpu::Extent3d {
                            width,
                            height,
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count: self.options.msaa_samples.max(1),
                        dimension: wgpu::TextureDimension::D2,
                        format: texture_format,
                        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                        view_formats: &[texture_format],
                    })
                    .create_view(&wgpu::TextureViewDescriptor::default()),
            );
        }
    }

    /// Handles changes of the resizing state.
    ///
    /// Should be called prior to the first [`Painter::on_window_resized`] call and after the last in
    /// the chain. Used to apply platform-specific logic, e.g. OSX Metal window resize jitter fix.
    pub fn on_window_resize_state_change(&mut self, viewport_id: ViewportId, resizing: bool) {
        profiling::function_scope!();

        let Some(state) = self.surfaces.get_mut(&viewport_id) else {
            return;
        };
        if state.resizing == resizing {
            if resizing {
                log::debug!(
                    "Painter::on_window_resize_state_change() redundant call while resizing"
                );
            } else {
                log::debug!(
                    "Painter::on_window_resize_state_change() redundant call after resizing"
                );
            }
            return;
        }

        // Set before reconfiguring so macOS live resize uses the temporary latency bump above.
        state.resizing = resizing;

        // Resizing is a bit tricky on macOS.
        // It requires enabling ["present_with_transaction"](https://developer.apple.com/documentation/quartzcore/cametallayer/presentswithtransaction)
        // flag to avoid jittering during the resize. Even though resize jittering on macOS
        // is common across rendering backends, the solution for wgpu/metal is known.
        //
        // See https://github.com/emilk/egui/issues/903
        #[cfg(all(target_os = "macos", feature = "macos-window-resize-jitter-fix"))]
        {
            // SAFETY: `as_hal::<Metal>()` returns `None` unless this surface is backed by wgpu's
            // Metal backend.
            unsafe {
                if let (Some(render_state), Some(hal_surface)) = (
                    self.render_state.as_ref(),
                    state.surface.as_hal::<wgpu::hal::api::Metal>(),
                ) {
                    hal_surface
                        .render_layer()
                        .lock()
                        .setPresentsWithTransaction(resizing);

                    Self::configure_surface(state, render_state, &self.config.surface);
                }
            }
        }
    }

    pub fn on_window_resized(
        &mut self,
        viewport_id: ViewportId,
        width_in_pixels: NonZeroU32,
        height_in_pixels: NonZeroU32,
    ) {
        profiling::function_scope!();

        if self.surfaces.contains_key(&viewport_id) {
            self.resize_and_generate_depth_texture_view_and_msaa_view(
                viewport_id,
                width_in_pixels,
                height_in_pixels,
            );
        } else {
            log::warn!(
                "Ignoring window resize notification with no surface created via Painter::set_window()"
            );
        }
    }

    /// Returns two things:
    ///
    /// The approximate number of seconds spent on vsync-waiting (if any),
    /// and the captures captured screenshot if it was requested.
    ///
    /// If `capture_data` isn't empty, a screenshot will be captured.
    #[expect(clippy::too_many_arguments)]
    pub fn paint_and_update_textures(
        &mut self,
        viewport_id: ViewportId,
        pixels_per_point: f32,
        clear_color: [f32; 4],
        clipped_primitives: &[epaint::ClippedPrimitive],
        textures_delta: &mut epaint::textures::TexturesDelta,
        capture_data: Vec<egui::ScreenshotCallback>,
        window: &Arc<winit::window::Window>,
    ) -> f32 {
        profiling::function_scope!();
        // SolidCraft: wgpu-hal GLES can panic with "Could not lock adapter context" (deadlock /
        // timeout). Catch it, skip this frame, and recreate the surface so the app recovers
        // without a force-stop.
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.paint_and_update_textures_inner(
                viewport_id,
                pixels_per_point,
                clear_color,
                clipped_primitives,
                textures_delta,
                capture_data,
                window,
            )
        })) {
            Ok(vsync) => vsync,
            Err(_) => {
                self.mark_unhealthy();
                self.consecutive_present_misses =
                    self.consecutive_present_misses.saturating_add(1);
                self.enter_quiet_recovery("paint panicked (often GLES adapter-context lock)");
                self.recovery_log(format!(
                    "egui-wgpu: paint panicked; scheduling surface recreate for {viewport_id:?}"
                ));
                self.schedule_surface_recreate(viewport_id);
                0.0
            }
        }
    }

    #[expect(clippy::too_many_arguments)]
    fn paint_and_update_textures_inner(
        &mut self,
        viewport_id: ViewportId,
        pixels_per_point: f32,
        clear_color: [f32; 4],
        clipped_primitives: &[epaint::ClippedPrimitive],
        textures_delta: &mut epaint::textures::TexturesDelta,
        capture_data: Vec<egui::ScreenshotCallback>,
        window: &Arc<winit::window::Window>,
    ) -> f32 {
        /// Guard to ensure that commands are always submitted to the renderer queue
        /// so that calls to [`write_buffer()`](https://docs.rs/wgpu/latest/wgpu/struct.Queue.html#method.write_buffer)
        /// are completed even if we take a codepath which doesn't submit commands and avoids
        /// internal buffers growing indefinitely.
        ///
        /// This may happen, for example, if no output frame is resolved.
        /// See <https://github.com/emilk/egui/pull/7928> for full context.
        struct RendererQueueGuard<'q> {
            queue: &'q wgpu::Queue,
            commands_submitted: bool,
        }

        impl Drop for RendererQueueGuard<'_> {
            fn drop(&mut self) {
                // Only submit an empty command buffer array if no commands were
                // explicitly submitted.
                if !self.commands_submitted {
                    self.queue.submit([]);
                }
            }
        }

        let capture = !capture_data.is_empty();
        let mut vsync_sec = 0.0;

        // SolidCraft: while backing off after a failed recreate, do not paint or log every frame.
        if let Some(until) = self.recovery.next_attempt_at
            && web_time::Instant::now() < until
        {
            let wait = until.saturating_duration_since(web_time::Instant::now());
            self.context.request_repaint_after_for(wait, viewport_id);
            return vsync_sec;
        }
        // Backoff elapsed: clear so a recreate can run this frame.
        self.recovery.next_attempt_at = None;

        // SolidCraft: present watchdog — unhealthy since ~2 s (not reset on recreate attempts).
        if let Some(since) = self.unhealthy_since {
            if since.elapsed() >= Self::PRESENT_WATCHDOG {
                self.recovery_log(format!(
                    "egui-wgpu: present watchdog — unhealthy for {:?}; recovering surface for {viewport_id:?}",
                    since.elapsed()
                ));
                self.enter_quiet_recovery("present watchdog");
            }
            // After any unhealthy streak whose backoff has elapsed, attempt recovery (including
            // the first fault before the 2 s watchdog has fully elapsed).
            if !self.recovery.need_device_reset {
                if let Some(surface_state) = self.surfaces.get_mut(&viewport_id) {
                    surface_state.needs_recreate = true;
                }
            }
        } else if let Some(last) = self.last_present_ok
            && last.elapsed() >= Self::PRESENT_WATCHDOG
            && self.consecutive_present_misses > 0
        {
            self.mark_unhealthy();
            self.recovery_log(format!(
                "egui-wgpu: present watchdog — no successful present for {:?}; recovering surface for {viewport_id:?}",
                last.elapsed()
            ));
            self.schedule_surface_recreate(viewport_id);
        }

        // Full GL context/adapter rebuild after repeated surface failures.
        if self.recovery.need_device_reset {
            match self.recreate_device_and_surface(viewport_id, window) {
                Ok(()) => {}
                Err(err) => {
                    self.note_recreate_failure(viewport_id, &err);
                    return vsync_sec;
                }
            }
        } else if self
            .surfaces
            .get(&viewport_id)
            .is_some_and(|s| s.needs_recreate)
        {
            // Drop old EGL/wgpu surface before create (see recreate_surface).
            match self.recreate_surface(viewport_id, window) {
                Ok(()) => {
                    // Allow a present attempt this frame; keep unhealthy_since until a good present.
                    self.recovery.next_attempt_at = None;
                }
                Err(err) => {
                    self.note_recreate_failure(viewport_id, &err);
                    return vsync_sec;
                }
            }
        }

        let Some(render_state) = self.render_state.as_mut() else {
            return vsync_sec;
        };
        if let Some(effect) = &render_state.renderer.read().frame_compositor {
            effect.begin_viewport(viewport_id.0.value());
        }

        let mut render_queue_guard = RendererQueueGuard {
            queue: &render_state.queue,
            commands_submitted: false,
        };
        // SolidCraft: a minimized native window may retain a clamped 1x1 surface.
        if let Some(effect) = &render_state.renderer.read().frame_compositor {
            let extent = window.inner_size();
            if extent.width == 0 || extent.height == 0 {
                effect.suspend();
                return vsync_sec;
            }
        }

        let Some(surface_state) = self.surfaces.get_mut(&viewport_id) else {
            return vsync_sec;
        };

        if surface_state.needs_reconfigure {
            Self::configure_surface(surface_state, render_state, &self.config.surface);
            surface_state.needs_reconfigure = false;
        }

        let output_frame = {
            profiling::scope!("get_current_texture");
            // This is what vsync-waiting happens on my Mac.
            let start = web_time::Instant::now();
            let output_frame = surface_state.surface.get_current_texture();
            vsync_sec += start.elapsed().as_secs_f32();
            output_frame
        };

        // `None` when there is no frame to present to. A capture is rendered to its own
        // texture and copied back to the cpu, so it is served even then — that is how a hidden
        // window, which the compositor gives no surface texture, is screenshotted at all.
        let output_frame = match output_frame {
            wgpu::CurrentSurfaceTexture::Success(frame) => Some(frame),
            wgpu::CurrentSurfaceTexture::Suboptimal(frame) => {
                surface_state.needs_reconfigure = true;
                Some(frame)
            }
            other => {
                match (*self.config.on_surface_status)(&other) {
                    SurfaceErrorAction::Reconfigure => {
                        Self::configure_surface(surface_state, render_state, &self.config.surface);
                        self.context.request_repaint_of(viewport_id);
                    }
                    SurfaceErrorAction::RecreateSurface => {
                        // Because of ownership, I could not find an easy way to do a full recovery here,
                        // as that would involve dropping the old surface and creating a new one.
                        // For now, we defer the recreation to the beginning of the next frame (which
                        // we ensure to arrive via `request_repaint_of`). A cleaner solution would be
                        // to untangle the ownership of `RenderState`.
                        surface_state.needs_recreate = true;
                        self.context.request_repaint_of(viewport_id);
                    }
                    SurfaceErrorAction::SkipFrame => {}
                }
                // SolidCraft: count missed presents for the watchdog (do not recreate every frame).
                // Field-level: `mark_unhealthy` would reborrow `self` while `render_state` is live.
                if self.unhealthy_since.is_none() {
                    self.unhealthy_since = Some(web_time::Instant::now());
                }
                self.consecutive_present_misses =
                    self.consecutive_present_misses.saturating_add(1);
                if !capture {
                    return vsync_sec;
                }
                None
            }
        };
        // SolidCraft: acquire the drawable before preparing callbacks. Preparation can
        // cache GPU resources whose initialization is recorded into `encoder` (such as
        // the viewport's tessellated vertices). If acquisition skips this frame, dropping
        // that encoder leaves the cached resources uninitialized on every later frame.
        let mut encoder =
            render_state
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("encoder"),
                });

        // Upload all resources for the GPU.
        // SolidCraft: a clamped surface draws the whole window at a smaller scale.
        let screen_descriptor = renderer::ScreenDescriptor {
            size_in_pixels: [surface_state.width, surface_state.height],
            pixels_per_point: pixels_per_point * surface_state.scale,
        };

        let user_cmd_bufs = {
            let mut renderer = render_state.renderer.write();
            #[expect(clippy::iter_over_hash_type)] // Order doesn't matter here
            for (id, image_deltas) in textures_delta.set.drain() {
                for image_delta in image_deltas {
                    renderer.update_texture(
                        &render_state.device,
                        &render_state.queue,
                        id,
                        &image_delta,
                    );
                }
            }

            renderer.update_buffers(
                &render_state.device,
                &render_state.queue,
                &mut encoder,
                clipped_primitives,
                &screen_descriptor,
            )
        };

        let mut capture_buffer = None;
        {
            let renderer = render_state.renderer.read();

            let target_texture = if capture {
                // The frame we would have presented decides the capture, when there is one.
                // Without it we have only the surface we configured, which is the same thing
                // as long as no resize is in flight.
                let (size, format) = match &output_frame {
                    Some(output_frame) => {
                        (output_frame.texture.size(), output_frame.texture.format())
                    }
                    None => (
                        wgpu::Extent3d {
                            width: surface_state.width,
                            height: surface_state.height,
                            depth_or_array_layers: 1,
                        },
                        render_state.target_format,
                    ),
                };
                if size.width == 0 || size.height == 0 {
                    log::warn!("Cannot capture a screenshot of a zero-sized surface");
                    return vsync_sec;
                }

                let capture_state = self
                    .screen_capture_state
                    .get_or_insert_with(|| CaptureState::new(&render_state.device, size, format));
                capture_state.update(&render_state.device, size);

                &capture_state.texture
            } else if let Some(output_frame) = &output_frame {
                &output_frame.texture
            } else {
                // Unreachable: without a frame to present to, and with nothing to capture,
                // we returned above.
                return vsync_sec;
            };
            let target_view = target_texture.create_view(&wgpu::TextureViewDescriptor::default());

            let (view, resolve_target) = (self.options.msaa_samples > 1)
                .then_some(self.msaa_texture_view.get(&viewport_id))
                .flatten()
                .map_or((&target_view, None), |texture_view| {
                    (texture_view, Some(&target_view))
                });

            // SolidCraft: the pass owner selects offscreen composition once, never in render's loop.
            let composed = self.options.msaa_samples == 1
                && self.options.depth_stencil_format.is_none()
                && renderer.frame_compositor.as_ref().is_some_and(|effect| {
                    effect.render(
                        &renderer,
                        &mut encoder,
                        &target_view,
                        clipped_primitives,
                        &screen_descriptor,
                        clear_color,
                    )
                });
            if !composed {
                let render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("egui_render"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view,
                        resolve_target,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color {
                                r: clear_color[0] as f64,
                                g: clear_color[1] as f64,
                                b: clear_color[2] as f64,
                                a: clear_color[3] as f64,
                            }),
                            store: wgpu::StoreOp::Store,
                        },
                        depth_slice: None,
                    })],
                    depth_stencil_attachment: self.depth_texture_view.get(&viewport_id).map(
                        |view| {
                            wgpu::RenderPassDepthStencilAttachment {
                                view,
                                depth_ops: self
                                    .options
                                    .depth_stencil_format
                                    .is_some_and(|depth_stencil_format| {
                                        depth_stencil_format.has_depth_aspect()
                                    })
                                    .then_some(wgpu::Operations {
                                        load: wgpu::LoadOp::Clear(1.0),
                                        // It is very unlikely that the depth buffer is needed after egui finished rendering
                                        // so no need to store it. (this can improve performance on tiling GPUs like mobile chips or Apple Silicon)
                                        store: wgpu::StoreOp::Discard,
                                    }),
                                stencil_ops: self
                                    .options
                                    .depth_stencil_format
                                    .is_some_and(|depth_stencil_format| {
                                        depth_stencil_format.has_stencil_aspect()
                                    })
                                    .then_some(wgpu::Operations {
                                        load: wgpu::LoadOp::Clear(0),
                                        store: wgpu::StoreOp::Discard,
                                    }),
                            }
                        },
                    ),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });

                // Forgetting the pass' lifetime means that we are no longer compile-time protected from
                // runtime errors caused by accessing the parent encoder before the render pass is dropped.
                // Since we don't pass it on to the renderer, we should be perfectly safe against this mistake here!
                renderer.render(
                    &mut render_pass.forget_lifetime(),
                    clipped_primitives,
                    &screen_descriptor,
                );
            }

            if capture && let Some(capture_state) = &mut self.screen_capture_state {
                capture_buffer = Some(capture_state.copy_textures(
                    &render_state.device,
                    output_frame.as_ref(),
                    &mut encoder,
                ));
            }
        }

        let encoded = {
            profiling::scope!("CommandEncoder::finish");
            encoder.finish()
        };

        // Submit the commands: both the main buffer and user-defined ones.
        {
            profiling::scope!("Queue::submit");
            // wgpu doesn't document where vsync can happen. Maybe here?
            let start = web_time::Instant::now();
            render_state
                .queue
                .submit(core::iter::chain(user_cmd_bufs, [encoded]));
            vsync_sec += start.elapsed().as_secs_f32();
        };

        // Ensure that the queue guard does not do unnecessary work when dropped
        render_queue_guard.commands_submitted = true;
        // SolidCraft: caches become valid only after the producer encoder was submitted.
        if let Some(effect) = &render_state.renderer.read().frame_compositor {
            effect.submitted();
        }

        // Free textures marked for destruction **after** queue submit since they might still be used in the current frame.
        // Calling `wgpu::Texture::destroy` on a texture that is still in use would invalidate the command buffer(s) it is used in.
        // However, once we called `wgpu::Queue::submit`, it is up for wgpu to determine how long the underlying gpu resource has to live.
        {
            let mut renderer = render_state.renderer.write();
            #[expect(clippy::iter_over_hash_type)] // Order doesn't matter here
            for id in textures_delta.free.drain() {
                renderer.free_texture(&id);
            }
        }

        if let Some(capture_buffer) = capture_buffer
            && let Some(screen_capture_state) = &mut self.screen_capture_state
        {
            screen_capture_state.read_screen_rgba(capture_buffer, capture_data);
        }

        if let Some(output_frame) = output_frame {
            window.pre_present_notify();

            profiling::scope!("present");
            // wgpu doesn't document where vsync can happen. Maybe here?
            let start = web_time::Instant::now();
            render_state.queue.present(output_frame);
            vsync_sec += start.elapsed().as_secs_f32();

            // SolidCraft: detect GLES 0x506 / incomplete framebuffer after present — the
            // prior catch_unwind only covers panics; SwiftShader can soft-fail into a black
            // screen while still accepting presents.
            let device = render_state.device.clone();
            let quiet = self.recovery.quiet;
            let gl_fault = Self::gles_fault_after_present(&device, quiet);
            if gl_fault {
                // Field-level recovery bookkeeping (render_state / surface_state still borrowed).
                if self.unhealthy_since.is_none() {
                    self.unhealthy_since = Some(web_time::Instant::now());
                }
                self.consecutive_present_misses =
                    self.consecutive_present_misses.saturating_add(1);
                self.recovery.quiet = true;
                if !self.recovery.quiet_announced {
                    log::error!(
                        "egui-wgpu: entering quiet GLES recovery (GLES fault after present); suppressing per-frame paint/GL logs"
                    );
                    self.recovery.quiet_announced = true;
                } else if !quiet {
                    log::error!(
                        "egui-wgpu: GLES fault after present; backing off before recreate for {viewport_id:?}"
                    );
                }
                // Count this present as a failed recovery attempt. First attempt is immediate
                // (0 s); later ones back off 0.5 / 1 / 2 / 4 s — never recreate every frame.
                let delay = Self::backoff_delay(self.recovery.surface_failures);
                self.recovery.surface_failures =
                    self.recovery.surface_failures.saturating_add(1);
                if self.recovery.surface_failures >= Self::SURFACE_FAILS_BEFORE_DEVICE_RESET {
                    self.recovery.need_device_reset = true;
                }
                if delay.is_zero() {
                    surface_state.needs_recreate = true;
                    self.recovery.next_attempt_at = None;
                    self.context.request_repaint_of(viewport_id);
                } else {
                    surface_state.needs_recreate = false;
                    self.recovery.next_attempt_at = Some(web_time::Instant::now() + delay);
                    self.context.request_repaint_after_for(delay, viewport_id);
                }
            } else {
                self.last_present_ok = Some(web_time::Instant::now());
                self.unhealthy_since = None;
                self.consecutive_present_misses = 0;
                self.recovery = SurfaceRecovery::default();
            }
        } else {
            if self.unhealthy_since.is_none() {
                self.unhealthy_since = Some(web_time::Instant::now());
            }
            self.consecutive_present_misses =
                self.consecutive_present_misses.saturating_add(1);
        }

        vsync_sec
    }

    pub fn gc_viewports(&mut self, active_viewports: &ViewportIdSet) {
        self.surfaces.retain(|id, _| active_viewports.contains(id));
        self.depth_texture_view
            .retain(|id, _| active_viewports.contains(id));
        self.msaa_texture_view
            .retain(|id, _| active_viewports.contains(id));
    }

    #[expect(clippy::needless_pass_by_ref_mut, clippy::unused_self)]
    pub fn destroy(&mut self) {
        // TODO(emilk): something here?
    }
}
