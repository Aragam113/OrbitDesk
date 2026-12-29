use orbit_wire::language::tr;
use orbit_wire::trf;
mod actions;
mod decode;
#[cfg(feature = "stream-lab")]
pub use decode::lab::run_lab;
mod detail;
mod egl;
mod hand_modes;
mod natural;
mod pcvr;
mod render;

use crate::room::{Hand, Room};
use actions::{Hands, pose};
use android_activity::{AndroidApp, InputStatus, MainEvent, PollEvent};
use anyhow::{Context, Result, ensure};
use decode::{Audio, Video};
use jni::JavaVM;
use openxr as xr;
use orbit_space::{Pose, frustum};
use orbit_wire::Client;
use render::{Renderer, View};
use std::time::{Duration, Instant};

const STEREO: xr::ViewConfigurationType = xr::ViewConfigurationType::PRIMARY_STEREO;
const OPAQUE: xr::EnvironmentBlendMode = xr::EnvironmentBlendMode::OPAQUE;
type Session = xr::Session<xr::OpenGlEs>;
// The compositor owns the real-world image. The app supplies only a layer
// handle and never requests camera pixels. Drop the layer before its owner.
struct MixedReality {
    layer: xr::PassthroughLayerFB,
    _feature: xr::Passthrough,
}
impl MixedReality {
    fn new(session: &Session) -> xr::Result<Self> {
        let flags = xr::PassthroughFlagsFB::IS_RUNNING_AT_CREATION;
        let feature = session.create_passthrough(flags)?;
        let layer = session.create_passthrough_layer(
            &feature,
            flags,
            xr::PassthroughLayerPurposeFB::RECONSTRUCTION,
        )?;
        Ok(Self {
            layer,
            _feature: feature,
        })
    }
}
struct Eye {
    handle: xr::Swapchain<xr::OpenGlEs>,
    images: Vec<u32>,
    rect: xr::Rect2Di,
}
impl Eye {
    fn new(s: &Session, w: u32, h: u32, format: u32) -> Result<Self> {
        let handle = s.create_swapchain(&xr::SwapchainCreateInfo {
            create_flags: xr::SwapchainCreateFlags::EMPTY,
            usage_flags: xr::SwapchainUsageFlags::COLOR_ATTACHMENT
                | xr::SwapchainUsageFlags::SAMPLED
                | xr::SwapchainUsageFlags::TRANSFER_SRC,
            format,
            sample_count: 1,
            width: w,
            height: h,
            face_count: 1,
            array_size: 1,
            mip_count: 1,
        })?;
        let images = handle.enumerate_images()?;
        let rect = xr::Rect2Di {
            offset: xr::Offset2Di { x: 0, y: 0 },
            extent: xr::Extent2Di {
                width: w as i32,
                height: h as i32,
            },
        };
        Ok(Self {
            handle,
            images,
            rect,
        })
    }
    fn render(
        &mut self,
        view: &xr::View,
        left: bool,
        renderer: &mut Renderer,
        room: &Room,
        videos: &[Video],
        seconds: f32,
    ) -> Result<()> {
        let index = self.handle.acquire_image()? as usize;
        self.handle.wait_image(xr::Duration::INFINITE)?;
        let result = (|| -> Result<()> {
            let image = glow::NativeTexture(
                std::num::NonZeroU32::new(self.images[index]).context("Invalid OpenXR texture")?,
            );
            let f = view.fov;
            let camera = pose(view.pose);
            let projection = frustum(f.angle_left, f.angle_right, f.angle_down, f.angle_up);
            renderer.eye(
                room,
                videos,
                View {
                    vp: projection * camera.matrix().inverse(),
                    eye: camera.position,
                    image,
                    left,
                    seconds,
                },
            )
        })();
        self.handle.release_image()?;
        result
    }
    fn layer(&self, view: &xr::View) -> xr::CompositionLayerProjectionView<'_, xr::OpenGlEs> {
        xr::CompositionLayerProjectionView::new()
            .pose(view.pose)
            .fov(view.fov)
            .sub_image(
                xr::SwapchainSubImage::new()
                    .swapchain(&self.handle)
                    .image_array_index(0)
                    .image_rect(self.rect),
            )
    }
}
/// Android lifecycle is independent from xrSessionState. Always consume native
/// events, including input and pause notifications when the headset is asleep.
#[derive(Default)]
struct Activity {
    resumed: bool,
    window: bool,
    destroyed: bool,
}
impl Activity {
    fn poll(&mut self, app: &AndroidApp, wait: Duration) {
        let mut pending = false;
        app.poll_events(Some(wait), |event| {
            if let PollEvent::Main(main) = event {
                match main {
                    MainEvent::Resume { .. } => self.resumed = true,
                    MainEvent::Pause | MainEvent::Stop => self.resumed = false,
                    MainEvent::InitWindow { .. } => self.window = true,
                    MainEvent::TerminateWindow { .. } => self.window = false,
                    MainEvent::InputAvailable => pending = true,
                    MainEvent::Destroy => self.destroyed = true,
                    _ => (),
                }
            }
        });
        if pending
            && !self.destroyed
            && let Ok(mut i) = app.input_events_iter()
        {
            while i.next(|_| InputStatus::Unhandled) {}
        }
    }
}
fn run(app: AndroidApp, rt: tokio::runtime::Handle) -> Result<()> {
    let mut activity = Activity::default();
    while !activity.resumed || !activity.window {
        activity.poll(&app, Duration::from_millis(100));
        if activity.destroyed {
            return Ok(());
        }
    }
    // android-activity owns the VM and Activity global reference until Destroy.
    let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) }?;
    let mut attached = vm.attach_current_thread()?;
    let platform = unsafe { xr::AndroidPlatformInfo::new(app.vm_as_ptr(), app.activity_as_ptr()) };
    let entry = unsafe { xr::Entry::load(&platform) }.context("Khronos OpenXR loader")?;
    let available = entry.enumerate_extensions()?;
    ensure!(
        available.khr_android_create_instance && available.khr_opengl_es_enable,
        tr(
            "Android GLES OpenXR is unsupported",
            "Нет поддержки Android GLES OpenXR"
        )
    );
    let mut ext = xr::ExtensionSet::default();
    ext.khr_android_create_instance = true;
    ext.khr_opengl_es_enable = true;
    ext.ext_hand_tracking = available.ext_hand_tracking;
    ext.meta_simultaneous_hands_and_controllers =
        ext.ext_hand_tracking && available.meta_simultaneous_hands_and_controllers;
    // Regular /user/hand bindings should only own held controllers.
    // The detached paths are intentionally left unbound.
    ext.meta_detached_controllers =
        ext.meta_simultaneous_hands_and_controllers && available.meta_detached_controllers;
    ext.fb_passthrough = available.fb_passthrough;
    ext.fb_display_refresh_rate = available.fb_display_refresh_rate;
    // Ask the Quest compositor for its native sharpening only where
    // automatic filtering can decline it under GPU load.
    let mut automatic =
        available.fb_composition_layer_settings && available.meta_automatic_layer_filter;
    ext.fb_composition_layer_settings = automatic;
    ext.meta_automatic_layer_filter = automatic;
    ext.khr_composition_layer_cylinder = available.khr_composition_layer_cylinder;
    ext.fb_hand_tracking_aim = ext.ext_hand_tracking && available.fb_hand_tracking_aim;
    ext.ext_hand_tracking_data_source =
        ext.ext_hand_tracking && available.ext_hand_tracking_data_source;
    hand_modes::enable(&mut ext, &available);
    let app_info = xr::ApplicationInfo {
        application_name: "OrbitDesk",
        application_version: 20,
        engine_name: "Orbit",
        engine_version: 1,
        api_version: xr::Version::new(1, 0, 0),
    };
    let mut created = entry.create_instance(&app_info, &ext, &[], &platform);
    if created.is_err() && ext.fb_body_tracking {
        log::warn!("Retrying without the optional wrist fallback");
        ext.fb_body_tracking = false;
        created = entry.create_instance(&app_info, &ext, &[], &platform);
    }
    let instance = match created {
        Err(e) if !ext.other.is_empty() => {
            log::warn!(
                "Optional hand extensions rejected: {e:?}, retrying standard optical tracking"
            );
            ext.other.clear();
            entry.create_instance(&app_info, &ext, &[], &platform)?
        }
        result => result?,
    };
    let system = instance.system(xr::FormFactor::HEAD_MOUNTED_DISPLAY)?;
    let _requirements = instance.graphics_requirements::<xr::OpenGlEs>(system)?;
    let display = egl::Display::new()?;
    let (session, mut waiter, mut frames) =
        unsafe { instance.create_session::<xr::OpenGlEs>(system, &display.binding()) }?;
    let hands = Hands::new(&instance, &session)?;
    let mut natural = natural::Natural::new(&session, system, &ext);
    let local =
        session.create_reference_space(xr::ReferenceSpaceType::LOCAL, xr::Posef::IDENTITY)?;
    let floor = session
        .create_reference_space(xr::ReferenceSpaceType::STAGE, xr::Posef::IDENTITY)
        .ok();
    let viewer =
        session.create_reference_space(xr::ReferenceSpaceType::VIEW, xr::Posef::IDENTITY)?;
    let mut pc = pcvr::Stream::default();
    let config = instance.enumerate_view_configuration_views(system, STEREO)?;
    ensure!(
        config.len() == 2,
        tr("Stereo mode required", "Требуется стереорежим")
    );
    let w = config
        .iter()
        .map(|c| {
            c.recommended_image_rect_width
                .max(orbit_pcvr::WIDTH / 2)
                .min(c.max_image_rect_width)
        })
        .min()
        .unwrap();
    let h = config
        .iter()
        .map(|c| {
            c.recommended_image_rect_height
                .max(orbit_pcvr::HEIGHT)
                .min(c.max_image_rect_height)
        })
        .min()
        .unwrap();
    let formats = session.enumerate_swapchain_formats()?;
    let format = [glow::SRGB8_ALPHA8, glow::RGBA8]
        .into_iter()
        .find(|f| formats.contains(f))
        .context(tr("RGBA8 unavailable", "Нет RGBA8"))?;
    let mut eyes = [
        Eye::new(&session, w, h, format)?,
        Eye::new(&session, w, h, format)?,
    ];
    let mut renderer = Renderer::new(display.gl.clone(), w as i32, h as i32, format)?;
    let mut detail = detail::Detail::new(
        ext.khr_composition_layer_cylinder,
        instance.system_properties(system)?.graphics_properties,
        format,
    );
    let supported_hz = if ext.fb_display_refresh_rate {
        session
            .enumerate_display_refresh_rates()
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let mut rate_sample = Instant::now();
    let mut rendered = 0u32;
    log::info!("Automatic Quest projection filtering available={automatic}");
    log::info!(
        "Projection {w}x{h} per eye, cylinder={} frequencies={supported_hz:?}",
        ext.khr_composition_layer_cylinder
    );
    let mut room = Room::new(rt, app.internal_data_path().map(|p| p.join("view.json")));
    room.xr_available = ext.fb_passthrough;
    room.wide_supported = natural.modes.wide_supported();
    log::info!("Passthrough available: {}", room.xr_available);
    let mut mixed = None::<MixedReality>;
    room.net.discover(None);
    let mut videos = Vec::new();
    let mut audio = None;
    let mut events = xr::EventDataBuffer::new();
    let mut running = false;
    let mut focus = false;
    let mut recenter = false;
    let start = Instant::now();
    let mut last = start;
    let mut next_cast_check = start;
    let mut was_focused = false;
    let mut exiting = false;
    'session: loop {
        activity.poll(
            &app,
            if running {
                Duration::ZERO
            } else {
                Duration::from_millis(20)
            },
        );
        if activity.destroyed {
            break;
        }
        while let Some(event) = instance.poll_event(&mut events)? {
            match event {
                xr::Event::SessionStateChanged(e) => {
                    let state = e.state();
                    log::info!("OpenXR {state:?}");
                    focus = state == xr::SessionState::FOCUSED;
                    match state {
                        xr::SessionState::READY if !running => {
                            session.begin(STEREO)?;
                            natural.mixed(&session, true);
                            running = true;
                        }
                        xr::SessionState::STOPPING if running => {
                            mixed.take();
                            natural.modes.configure(&session, false, false);
                            natural.mixed(&session, false);
                            session.end()?;
                            running = false;
                        }
                        xr::SessionState::FOCUSED if running => natural.mixed(&session, true),
                        xr::SessionState::EXITING | xr::SessionState::LOSS_PENDING => {
                            break 'session;
                        }
                        _ => (),
                    }
                }
                xr::Event::InstanceLossPending(_) => break 'session,
                xr::Event::ReferenceSpaceChangePending(_) => recenter = true,
                _ => (),
            }
        }
        let focused = focus && activity.resumed && activity.window;
        // The separate Android panel may have changed language while in front.
        // Never poll storage in the per-frame rendering path.
        if focused && !was_focused {
            room.refresh_language();
        }
        was_focused = focused;
        if !focused {
            room.paused(true);
            natural.reset();
            if running {
                natural.modes.configure(&session, false, false);
            }
            pc.invalidate();
        }
        if focused && !exiting && Instant::now() >= next_cast_check {
            next_cast_check = Instant::now() + Duration::from_secs(1);
            // Only a cached flag. The Android UI thread observes the private service.
            let vr = unsafe { jni::objects::JObject::from_raw(app.activity_as_ptr().cast()) };
            match attached
                .call_method(&vr, "castActive", "()Z", &[])
                .and_then(|v| v.z())
            {
                Ok(active) => room.cast_running = active,
                Err(_) => {
                    let _ = attached.exception_clear();
                    room.cast_running = false;
                }
            }
        }
        if std::mem::take(&mut room.show_cast) && focused && !exiting {
            // Borrow the NativeActivity's global reference only until Destroy.
            let vr = unsafe { jni::objects::JObject::from_raw(app.activity_as_ptr().cast()) };
            let russian = jni::objects::JValue::Bool(orbit_wire::language::russian().into());
            if let Err(e) = attached.call_method(&vr, "openCast", "(Z)V", &[russian]) {
                let _ = attached.exception_clear();
                log::warn!("Cannot open the Cast panel: {e}");
            }
        }
        if room.quit && !exiting {
            if !running {
                break;
            }
            session.request_exit()?;
            exiting = true;
        }
        if !running {
            continue;
        }
        let state = waiter.wait()?;
        frames.begin()?;
        let time = state.predicted_display_time;
        if !state.should_render {
            pc.invalidate();
            room.paused(true);
            frames.end(time, OPAQUE, &[])?;
            continue;
        }
        let (flags, views) = session.locate_views(STEREO, time, &local)?;
        if views.len() != 2
            || !flags.contains(
                xr::ViewStateFlags::ORIENTATION_VALID | xr::ViewStateFlags::POSITION_VALID,
            )
        {
            pc.invalidate();
            room.paused(true);
            frames.end(time, OPAQUE, &[])?;
            continue;
        }
        room.paused(!focused);
        if !focused {
            pc.invalidate();
        }
        let l = pose(views[0].pose);
        let r = pose(views[1].pose);
        let head = Pose {
            position: (l.position + r.position) * 0.5,
            rotation: l.rotation.slerp(r.rotation, 0.5),
        };
        let mut controllers = if focused {
            hands.read(&session, &local, time).unwrap_or_default()
        } else {
            [Hand::default(); 2]
        };
        if focused
            && !room
                .net
                .shared
                .pcvr
                .load(std::sync::atomic::Ordering::Acquire)
            && controllers.iter().any(|h| h.ray.is_none())
        {
            let optical = natural.sample(&local, time, head, controllers.map(|c| c.ray.is_none()));
            for (slot, hand) in controllers.iter_mut().zip(optical) {
                if slot.ray.is_none() {
                    *slot = hand;
                }
            }
        } else {
            natural.reset();
        }
        if room.sync(head) {
            pc = pcvr::Stream::default();
            renderer.hd_panel = None;
            detail.reset();
            videos.clear();
            audio.take();
            if !room.practicing()
                && let Some(manifest) = &room.manifest
            {
                let target = manifest.panels[0].fps as f32;
                if target >= 72.
                    && let Some(&hz) = supported_hz.iter().find(|hz| (**hz - target).abs() < 0.5)
                    && let Err(e) = session.request_display_refresh_rate(hz)
                {
                    log::warn!("Display rate unchanged: {e}");
                }
                for panel in &manifest.panels {
                    match Video::new(
                        &vm,
                        display.gl.clone(),
                        room.net.shared.clone(),
                        panel.clone(),
                    ) {
                        Ok(video) => videos.push(video),
                        Err(e) => {
                            let msg = trf!("Creating screen • {e}", "Создание экрана: {e}");
                            room.net.fail(msg);
                            break;
                        }
                    }
                }
                if videos.len() == manifest.panels.len() {
                    room.net.mode_ready(manifest);
                }
                if manifest.audio && videos.len() == manifest.panels.len() {
                    match Audio::new(room.net.shared.clone()) {
                        Ok(a) => audio = Some(a),
                        Err(e) => *room.net.shared.notice.lock() = format!("AAudio: {e}"),
                    }
                }
            }
        }
        if recenter {
            pc.invalidate();
            room.recenter(head);
            recenter = false;
        }
        for video in &mut videos {
            if let Some(report) = video.poll(&room.net.shared) {
                if let Client::Report {
                    panel,
                    fps,
                    backlog_ms,
                    drops,
                    ..
                } = report
                {
                    room.stream.backlog[panel as usize] = backlog_ms;
                    room.stream.drops[panel as usize] = drops;
                    room.fps[panel as usize] = fps
                }
                room.net.send(report);
            }
        }
        let seconds = start.elapsed().as_secs_f64();
        let dt = last.elapsed().as_secs_f32().min(0.1);
        last = Instant::now();
        let gaming = room.manifest.as_ref().is_some_and(|s| s.pcvr);
        natural
            .modes
            .configure(&session, focused && gaming, room.settings.vr_wide);
        // The shader has already mapped a remote frame into these eyes.
        // Submitting old poses as well would compensate every turn twice.
        let projection_views = [views[0], views[1]];
        let output = if gaming {
            let elapsed = start.elapsed();
            let tracking = focused
                && pc.update(
                    &mut room,
                    &session,
                    &hands,
                    pcvr::Sample {
                        natural: &natural,
                        local: &local,
                        floor: floor.as_ref(),
                        viewer: &viewer,
                        views: projection_views,
                        time,
                        elapsed,
                        dt,
                    },
                );
            let sample = videos
                .first()
                .filter(|v| tracking && v.visible)
                .and_then(|v| v.view)
                .and_then(|view| pc.projection(view, elapsed, projection_views));
            renderer.stereo_warp = sample.unwrap_or([glam::Mat3::IDENTITY; 2]);
            room.pcvr_step(head, sample.is_some(), seconds)
        } else {
            room.step(head, controllers, dt, seconds)
        };
        if let Some(output) = output {
            renderer.menu(&room, output);
        }
        if room.xr_enabled && room.xr_available && mixed.is_none() {
            match MixedReality::new(&session) {
                Ok(m) => {
                    mixed = Some(m);
                    log::info!("Passthrough enabled");
                }
                Err(e) => room.disable_xr(trf!("XR unavailable • {e}", "XR недоступен • {e}")),
            }
        } else if !room.xr_enabled {
            mixed.take();
        }
        if room.buzz && focused && !room.natural {
            hands.tick(&session, room.hand);
        }
        let desktop = if gaming {
            None
        } else {
            match detail.prepare(&session, &room, &mut renderer, &videos) {
                Ok(plane) => plane,
                Err(e) => {
                    log::warn!("HD disabled, using projection: {e:#}");
                    room.stream.layer_error = true;
                    renderer.hd_panel = None;
                    detail.reset();
                    None
                }
            }
        };
        for (i, eye) in eyes.iter_mut().enumerate() {
            eye.render(
                &views[i],
                i == 0,
                &mut renderer,
                &room,
                &videos,
                seconds as f32,
            )?;
        }
        let layers = [
            eyes[0].layer(&projection_views[0]),
            eyes[1].layer(&projection_views[1]),
        ];
        let projection = xr::CompositionLayerProjection::new()
            .space(&local)
            .views(&layers);
        let sharpen = gaming && automatic && videos.first().is_some_and(|v| v.visible);
        let settings = xr::sys::CompositionLayerSettingsFB {
            ty: xr::sys::CompositionLayerSettingsFB::TYPE,
            next: std::ptr::null(),
            layer_flags: xr::sys::CompositionLayerSettingsFlagsFB::QUALITY_SHARPENING
                | xr::sys::CompositionLayerSettingsFlagsFB::AUTO_LAYER_FILTER,
        };
        let projection = if sharpen {
            let mut raw = projection.into_raw();
            raw.next = std::ptr::from_ref(&settings).cast();
            // The extension node, projection views, swapchains and
            // reference space outlive this frame's synchronous xrEndFrame.
            unsafe { xr::CompositionLayerProjection::<xr::OpenGlEs>::from_raw(raw) }
        } else {
            projection
        };
        let overlay = desktop.and_then(|p| detail.layer(&local, p));
        let result = if let Some(m) = &mixed {
            use xr::sys::Handle as _;
            let layer = xr::sys::CompositionLayerPassthroughFB {
                ty: xr::sys::CompositionLayerPassthroughFB::TYPE,
                next: std::ptr::null(),
                flags: xr::CompositionLayerFlags::EMPTY,
                space: xr::sys::Space::NULL,
                layer_handle: m.layer.as_raw(),
            };
            // openxr 0.23 does not re-export its FB composition builder.
            // The OpenXR C ABI requires this shared prefix, and the crate's
            // CompositionLayerBase is transparent over the base header. Both
            // the complete structure and the layer live until xrEndFrame.
            const _: () = assert!(
                std::mem::offset_of!(xr::sys::CompositionLayerPassthroughFB, layer_handle)
                    == std::mem::size_of::<xr::sys::CompositionLayerBaseHeader>()
            );
            let underlay: &xr::CompositionLayerBase<'_, xr::OpenGlEs> =
                unsafe { &*std::ptr::from_ref(&layer).cast() };
            let projection =
                projection.layer_flags(xr::CompositionLayerFlags::BLEND_TEXTURE_SOURCE_ALPHA);
            match &overlay {
                Some(hd) => frames.end(time, OPAQUE, &[underlay, hd.base(), &projection]),
                None => frames.end(time, OPAQUE, &[underlay, &projection]),
            }
        } else if let Some(hd) = &overlay {
            let projection =
                projection.layer_flags(xr::CompositionLayerFlags::BLEND_TEXTURE_SOURCE_ALPHA);
            frames.end(time, OPAQUE, &[hd.base(), &projection])
        } else {
            frames.end(time, OPAQUE, &[&projection])
        };
        if let Err(e) = result {
            if sharpen {
                automatic = false;
                log::warn!("Quest declined stereo filtering: {e}");
            } else if overlay.is_some() {
                room.stream.layer_error = true;
                log::warn!("Runtime rejected HD, falling back to projection: {e}");
            } else if mixed.is_some() {
                room.disable_xr(trf!("XR stopped • {e}", "XR остановлен • {e}"));
                mixed.take();
            } else {
                return Err(e.into());
            }
        }
        rendered += 1;
        if rate_sample.elapsed().as_secs_f32() >= 1. {
            room.stream.render_fps =
                (rendered as f32 / rate_sample.elapsed().as_secs_f32()).round() as u16;
            if ext.fb_display_refresh_rate
                && let Ok(hz) = session.get_display_refresh_rate()
            {
                room.stream.display_hz = hz.round() as u16;
            } else {
                room.stream.display_hz =
                    (1e9 / state.predicted_display_period.as_nanos().max(1) as f64).round() as u16;
            }
            rendered = 0;
            rate_sample = Instant::now();
        }
    }
    room.net.send(Client::Goodbye);
    Ok(())
}

#[unsafe(no_mangle)]
pub fn android_main(app: AndroidApp) {
    android_logger::init_once(
        android_logger::Config::default()
            .with_tag("OrbitDesk")
            .with_max_level(log::LevelFilter::Info),
    );
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .thread_name("orbit-net")
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            log::error!("Runtime: {e}");
            return;
        }
    };
    if let Err(e) = run(app, rt.handle().clone()) {
        log::error!("OrbitDesk: {e:#}");
    }
    rt.shutdown_timeout(Duration::from_secs(2));
}
