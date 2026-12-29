use crate::{
    codec::{Headers, parameter_sets},
    net::Shared,
};
use anyhow::{Context, Result, bail, ensure};
use glow::HasContext;
use jni::{
    JavaVM,
    objects::{GlobalRef, JValue},
};
use ndk::{
    audio::*,
    media::{
        media_codec::{
            DequeuedInputBufferResult as In, DequeuedOutputBufferInfoResult as Out, MediaCodec,
            MediaCodecDirection,
        },
        media_format::MediaFormat,
    },
    native_window::NativeWindow,
    surface_texture::SurfaceTexture,
};
use orbit_wire::language::tr;
use orbit_wire::trf;
use orbit_wire::{Client, MAX_VIDEO, Panel};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

#[cfg(feature = "stream-lab")]
#[path = "stream_lab.rs"]
pub mod lab;
pub struct Audio {
    stream: AudioStream,
}
impl Audio {
    pub fn new(shared: Arc<Shared>) -> Result<Self> {
        let stream = AudioStreamBuilder::new()?
            .direction(AudioDirection::Output)
            .performance_mode(AudioPerformanceMode::LowLatency)
            .sample_rate(48_000)
            .channel_count(2)
            .format(AudioFormat::PCM_I16)
            .data_callback(Box::new(move |_, data, frames| {
                if data.is_null() || frames <= 0 {
                    return AudioCallbackResult::Stop;
                }
                // The requested PCM format, sample count and channel count are
                // checked before start. Never block or allocate on the audio thread.
                let out = unsafe {
                    std::slice::from_raw_parts_mut(data.cast::<i16>(), frames as usize * 2)
                };
                if !shared.muted.load(Ordering::Relaxed)
                    && let Some(mut q) = shared.sound.try_lock()
                {
                    q.fill(out);
                    let volume = shared.volume.load(Ordering::Relaxed).min(100) as i32;
                    if volume < 100 {
                        for sample in out {
                            *sample = (*sample as i32 * volume / 100) as i16;
                        }
                    }
                } else {
                    out.fill(0)
                }
                AudioCallbackResult::Continue
            }))
            .open_stream()?;
        ensure!(
            stream.channel_count() == 2
                && stream.sample_rate() == 48_000
                && stream.format() == AudioFormat::PCM_I16,
            tr(
                "Unsupported AAudio format",
                "Неподдерживаемый формат AAudio"
            )
        );
        stream.request_start()?;
        Ok(Self { stream })
    }
}
impl Drop for Audio {
    fn drop(&mut self) {
        let _ = self.stream.request_stop();
    }
}

#[derive(Default)]
struct Stats {
    #[cfg(feature = "stream-lab")]
    lab: parking_lot::Mutex<lab::Timings>,
    #[cfg(feature = "stream-lab")]
    inject: AtomicBool,
    timestamps: parking_lot::Mutex<crate::stereo::Timestamps>,
    frames: AtomicU32,
    backlog: AtomicU32,
    quit: AtomicBool,
    // Last PTS released to the surface. If SurfaceTexture hasn't latched it
    // yet, poll again on the next XR frame without losing the notification.
    released: AtomicU64,
    epoch: AtomicU32,
}
pub struct Video {
    gl: Arc<glow::Context>,
    pub texture: glow::Texture,
    pub transform: glam::Mat4,
    pub visible: bool,
    pub view: Option<orbit_pcvr::View>,
    pub stamp: Duration,
    surface: SurfaceTexture,
    _java: GlobalRef,
    stats: Arc<Stats>,
    joined: Option<thread::JoinHandle<()>>,
    id: u8,
    last: Instant,
}
impl Video {
    pub fn new(
        vm: &JavaVM,
        gl: Arc<glow::Context>,
        shared: Arc<Shared>,
        panel: Panel,
    ) -> Result<Self> {
        let mut env = vm.attach_current_thread()?;
        let tex = unsafe { gl.create_texture().map_err(anyhow::Error::msg)? };
        // SurfaceTexture owns the GL attachment on this render thread, while
        // ANativeWindow is the only object shared with the codec thread.
        let java = env.with_local_frame(4, |env| -> jni::errors::Result<_> {
            let st = env.new_object(
                "android/graphics/SurfaceTexture",
                "(I)V",
                &[JValue::Int(tex.0.get() as i32)],
            )?;
            env.new_global_ref(st)
        })?;
        let surface = unsafe {
            SurfaceTexture::from_surface_texture(env.get_native_interface(), java.as_obj().as_raw())
        }
        .context(tr(
            "Could not create SurfaceTexture",
            "Не удалось создать SurfaceTexture",
        ))?;
        let window = surface
            .acquire_native_window()
            .context(tr("No Android surface", "Нет поверхности Android"))?;
        let stats = Arc::<Stats>::default();
        let id = panel.id;
        let worker = stats.clone();
        let joined = thread::Builder::new()
            .name(format!("decode-{id}"))
            .spawn(move || {
                if let Err(e) = decode(&shared, &panel, &worker, window) {
                    log::error!("MediaCodec {id}: {e:#}");
                    *shared.notice.lock() = trf!(
                        "Screen {} • {e}. Reduce resolution or screen count.",
                        "Экран {} • {e}. Уменьшите разрешение или число экранов.",
                        id + 1
                    );
                }
            })?;
        Ok(Self {
            gl,
            texture: tex,
            transform: glam::Mat4::IDENTITY,
            surface,
            _java: java,
            stats,
            id,
            visible: false,
            view: None,
            stamp: Duration::ZERO,
            joined: Some(joined),
            last: Instant::now(),
        })
    }
    pub fn poll(&mut self, shared: &Shared) -> Option<Client> {
        let epoch = shared.panels[self.id as usize].lock().epoch();
        if self.stats.epoch.load(Ordering::Acquire) != epoch {
            self.visible = false;
            self.view = None;
        } else if crate::stereo::needs_latch(
            self.stats.released.load(Ordering::Acquire),
            self.stamp,
        ) && self.surface.update_tex_image().is_ok()
        {
            let stamp = self.surface.timestamp();
            // The producer may signal release before SurfaceTexture latches
            // the new buffer. Never flash the pre-interruption texture.
            if stamp != self.stamp || stamp.is_zero() {
                self.transform = glam::Mat4::from_cols_array(&self.surface.transform_matrix());
                self.stamp = stamp;
                let pcvr = shared.pcvr.load(Ordering::Acquire);
                if pcvr {
                    self.view = self.stats.timestamps.lock().latch(stamp);
                }
                self.visible = !pcvr || self.view.is_some();
            }
        }
        let dt = self.last.elapsed().as_secs_f32();
        if dt < 1. {
            return None;
        }
        self.last = Instant::now();
        let fps = (self.stats.frames.swap(0, Ordering::Relaxed) as f32 / dt).round() as u16;
        Some(Client::Report {
            panel: self.id,
            fps,
            backlog_ms: self.stats.backlog.swap(0, Ordering::Relaxed).min(65535) as u16,
            received_kbps: shared.kbps[self.id as usize].load(Ordering::Relaxed),
            drops: shared.panels[self.id as usize].lock().drops,
        })
    }
}
impl Drop for Video {
    fn drop(&mut self) {
        self.stats.quit.store(true, Ordering::Release);
        if let Some(t) = self.joined.take() {
            let _ = t.join();
        }
        // Android deletes the external texture name on a successful detach.
        if self.surface.detach_from_gl_context().is_err() {
            unsafe {
                self.gl.delete_texture(self.texture);
            }
        }
    }
}
struct Running(MediaCodec);
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.stop();
    }
}
fn start(
    panel: &Panel,
    w: &NativeWindow,
    sets: &Headers,
    fast: bool,
    pcvr: bool,
    boost: bool,
) -> Result<Running> {
    let mut fmt = MediaFormat::new();
    fmt.set_str("mime", sets.mime);
    fmt.set_i32("width", panel.width.into());
    fmt.set_i32("height", panel.height.into());
    fmt.set_i32("max-input-size", MAX_VIDEO as i32);
    fmt.set_i32("priority", 0);
    if fast {
        if panel.bitrate_kbps <= 70_000 && !pcvr {
            fmt.set_i32("low-latency", 1);
        }
        fmt.set_i32("frame-rate", panel.fps.into());
        // Reserve decode headroom for variable-size frames, without changing
        // display timing or the actual encoded frame rate. Some implementations
        // do not support the higher hint. Retry at the original rate below.
        fmt.set_i32(
            "operating-rate",
            if pcvr && boost {
                i32::from(panel.fps) * 2
            } else {
                panel.fps.into()
            },
        );
    }
    #[cfg(feature = "stream-lab")]
    if pcvr && fast {
        if std::env::var("ORBIT_LL").as_deref() == Ok("1") {
            fmt.set_i32("low-latency", 1);
        }
        if let Ok(rate) = std::env::var("ORBIT_OPERATING") {
            fmt.set_i32("operating-rate", rate.parse()?);
        }
    }
    fmt.set_buffer("csd-0", &sets.config);
    if let Some(pps) = &sets.pps {
        fmt.set_buffer("csd-1", pps);
    }
    // Quest 3 advertises a 70 Mbit/s ceiling on both dedicated
    // low_latency components. Select the full-rate hardware decoder
    // above that point. The stream never contains reordered B frames.
    let hardware = if fast && (pcvr || panel.bitrate_kbps > 70_000) {
        let name = if sets.mime == "video/hevc" {
            "c2.qti.hevc.decoder"
        } else {
            "c2.qti.avc.decoder"
        };
        MediaCodec::from_codec_name(name)
    } else {
        None
    };
    let codec = hardware
        .or_else(|| MediaCodec::from_decoder_type(sets.mime))
        .context(tr("No hardware decoder", "Нет аппаратного декодера"))?;
    codec.configure(&fmt, Some(w), MediaCodecDirection::Decoder)?;
    codec.start()?;
    log::info!(
        "Decoder {} {}x{} at {} fps, fast={fast}",
        sets.mime,
        panel.width,
        panel.height,
        panel.fps
    );
    Ok(Running(codec))
}
enum End {
    Closed,
    Stalled,
}
fn decode(s: &Shared, panel: &Panel, stats: &Stats, window: NativeWindow) -> Result<()> {
    let origin = Instant::now();
    let pcvr = s.pcvr.load(Ordering::Acquire);
    let mut watch = crate::stereo::DecoderWatch::default();
    loop {
        let pass = decode_pass(s, panel, stats, &window, pcvr, origin, &mut watch);
        let cause = match pass {
            Ok(End::Closed) => return Ok(()),
            Ok(End::Stalled) => anyhow::anyhow!(tr(
                "Decoder stopped producing frames",
                "Декодер перестал выдавать кадры"
            )),
            Err(e) if pcvr && e.is::<ndk::media_error::MediaError>() => e,
            Err(e) => return Err(e),
        };
        if stats.quit.load(Ordering::Acquire) || !s.pcvr.load(Ordering::Acquire) {
            return Ok(());
        }
        if !watch.retry(origin.elapsed()) {
            return Err(cause);
        }
        log::warn!("PCVR decoder restart: {cause:#}");
        // The network and XR session stay up. Mark the old surface invalid
        // and reject dependent pictures until the sender provides a new IDR.
        s.panels[panel.id as usize].lock().decoder_lost();
        stats.released.store(0, Ordering::Release);
        stats.timestamps.lock().clear();
        #[cfg(feature = "stream-lab")]
        {
            stats.lab.lock().restarts += 1;
        }
    }
}
fn decode_pass(
    s: &Shared,
    panel: &Panel,
    stats: &Stats,
    window: &NativeWindow,
    pcvr: bool,
    origin: Instant,
    watch: &mut crate::stereo::DecoderWatch,
) -> Result<End> {
    let queue = &s.panels[panel.id as usize];
    let mut codec = None::<Running>;
    let mut headers = None;
    let mut timestamp = 0;
    let mut missing = 0;
    let mut epoch = queue.lock().epoch();
    let mut pending = 0u32;
    while !stats.quit.load(Ordering::Acquire) && s.pcvr.load(Ordering::Acquire) == pcvr {
        if s.muted.load(Ordering::Relaxed) {
            watch.stalled(origin.elapsed(), false, false);
            thread::sleep(Duration::from_millis(12));
            continue;
        }
        let (current, picture) = {
            let mut q = queue.lock();
            // The producer signals after enqueue. Use the same mutex for
            // predicate and wait, so a frame arriving at idle cannot be lost.
            if pcvr && pending == 0 && q.peek().is_none() && q.epoch() == epoch {
                s.frame_ready[panel.id as usize].wait_for(&mut q, Duration::from_millis(8));
            }
            (q.epoch(), q.peek().cloned())
        };
        if current != epoch {
            drop(codec.take());
            headers = None;
            missing = 0;
            pending = 0;
            stats.released.store(0, Ordering::Release);
            epoch = current;
            stats.timestamps.lock().clear();
        }
        if let Some(frame) = picture.as_ref()
            && frame.key
            && let Some(sets) = parameter_sets(if pcvr {
                orbit_pcvr::View::split(&frame.data)
                    .context("PCVR frame")?
                    .1
            } else {
                &frame.data
            })
            && headers.as_ref() != Some(&sets)
        {
            queue.lock().preparing(true);
            drop(codec.take());
            let started = start(panel, window, &sets, true, pcvr, pcvr)
                .or_else(|error| {
                    if pcvr {
                        start(panel, window, &sets, true, pcvr, false)
                    } else {
                        Err(error)
                    }
                })
                .or_else(|_| start(panel, window, &sets, false, pcvr, false));
            queue.lock().preparing(false);
            codec = Some(started?);
            pending = 0;
            headers = Some(sets);
        }
        let Some(Running(dec)) = codec.as_ref() else {
            if let Some(f) = picture {
                queue.lock().reset();
                if f.key {
                    missing += 1
                }
                if missing > 3 {
                    bail!(tr("Missing SPS/PPS in frames", "В кадрах нет SPS/PPS"))
                }
            }
            if !pcvr {
                thread::sleep(Duration::from_millis(3));
            }
            continue;
        };
        let mut busy = false;
        if picture.is_some()
            && let In::Buffer(mut input) = dec.dequeue_input_buffer(Duration::ZERO)?
        {
            let next = {
                let mut q = queue.lock();
                if q.epoch() == epoch
                    && q.peek().map(|f| f.arrived) == picture.as_ref().map(|f| f.arrived)
                {
                    q.pop()
                } else {
                    None
                }
            };
            if let Some(frame) = next {
                stats.backlog.fetch_max(
                    frame.arrived.elapsed().as_millis() as u32,
                    Ordering::Relaxed,
                );
                let buf = input.buffer_mut();
                let (view, data) = if pcvr {
                    let (v, d) = orbit_pcvr::View::split(&frame.data).context("PCVR header")?;
                    (Some(v), d)
                } else {
                    (None, &frame.data[..])
                };
                let n = data.len();
                ensure!(
                    buf.len() >= n,
                    tr("Frame too large", "Слишком большой кадр")
                );
                // Only the n initialized bytes are submitted to AMediaCodec.
                unsafe {
                    std::ptr::copy_nonoverlapping(data.as_ptr(), buf.as_mut_ptr().cast(), n);
                }
                timestamp = (origin.elapsed().as_micros() as u64).max(timestamp + 1);
                if let Some(view) = view {
                    stats.timestamps.lock().record(timestamp, view);
                }
                dec.queue_input_buffer(input, 0, n, timestamp, 0)?;
                pending = pending.saturating_add(1);
                #[cfg(feature = "stream-lab")]
                stats.lab.lock().submit(timestamp, frame.arrived);
                busy = true;
            } else {
                dec.queue_input_buffer(input, 0, 0, timestamp, 0)?;
            }
        }
        let mut latest = None;
        let mut waited = false;
        for i in 0..5 {
            // Wait on the codec only when there is work in flight. Avoid the
            // old fixed sleep after a just-missed output; drain a burst without
            // any additional sleeps and release only the newest picture.
            let wait = if pcvr && i == 0 && pending != 0 && !busy {
                waited = true;
                Duration::from_micros(450)
            } else {
                Duration::ZERO
            };
            match dec.dequeue_output_buffer(wait)? {
                Out::Buffer(buffer) => {
                    pending = pending.saturating_sub(1);
                    #[cfg(feature = "stream-lab")]
                    stats
                        .lab
                        .lock()
                        .output(buffer.info().presentation_time_us() as u64);
                    if let Some(stale) = latest.replace(buffer) {
                        dec.release_output_buffer(stale, false)?
                    }
                }
                Out::TryAgainLater => break,
                _ => (),
            }
        }
        if pcvr
            && watch.stalled(
                origin.elapsed(),
                pending >= 3 || picture.is_some(),
                latest.is_some(),
            )
        {
            return Ok(End::Stalled);
        }
        #[cfg(feature = "stream-lab")]
        if stats.frames.load(Ordering::Acquire) >= 100 && stats.inject.swap(false, Ordering::AcqRel)
        {
            if let Some(b) = latest {
                dec.release_output_buffer(b, false)?;
            }
            return Ok(End::Stalled);
        }
        if let Some(b) = latest {
            let pts = b.info().presentation_time_us().max(1) as u64;
            dec.release_output_buffer(b, true)?;
            stats.epoch.store(epoch, Ordering::Release);
            stats.released.store(pts, Ordering::Release);
            stats.frames.fetch_add(1, Ordering::Relaxed);
            busy = true;
        }
        if !busy && !waited && (!pcvr || picture.is_some()) {
            thread::sleep(if pcvr {
                Duration::from_micros(300)
            } else {
                Duration::from_millis(2)
            })
        }
    }
    Ok(End::Closed)
}
