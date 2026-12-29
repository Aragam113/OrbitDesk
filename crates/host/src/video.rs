//! Capture and encoding. All devices and external children are scoped to one
//! approved session. A generation starts with a self-contained key picture.
use orbit_wire::language::tr;
use orbit_wire::trf;
#[path = "gpu.rs"]
mod gpu;
use crate::flow::{Decision, Window};
use crate::windows::{Area, Grabber, Kind, Source, Viewport};
use anyhow::{Context, Result, bail, ensure};
use bytes::{Bytes, BytesMut};
use openh264::{
    OpenH264API, Timestamp,
    encoder::*,
    formats::{BgraSliceU8, YUVBuffer},
};
use orbit_wire::{Interruption, Quality};
use orbit_wire::{MAX_VIDEO, Panel, media};
use parking_lot::Mutex;
use quinn::{Connection, SendStream};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    path::PathBuf,
    process::Stdio,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    io::AsyncReadExt,
    process::Command,
    sync::{mpsc, watch},
    time::timeout,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Backend {
    #[default]
    Cpu,
    Nvidia,
    Amd,
    Intel,
}
impl Backend {
    pub fn name(self) -> &'static str {
        match self {
            Self::Cpu => "OpenH264",
            Self::Nvidia => "NVENC",
            Self::Amd => "AMF",
            Self::Intel => "Quick Sync",
        }
    }
}
#[derive(Clone, Debug)]
pub struct Plan {
    pub mode_epoch: Option<u32>,
    pub source: Source,
    pub panel: Panel,
    pub backend: Backend,
    pub ffmpeg: Option<PathBuf>,
    pub adaptive: bool,
    pub desktop_duplication: bool,
    pub graphics_capture: bool,
}
impl Plan {
    pub fn panel(source: &Source, id: usize, max_edge: u16, fps: u8, rate: u32) -> Panel {
        let r = source.area;
        let edge = if id == 0 {
            max_edge
        } else {
            max_edge.min(1280)
        };
        let ratio = (edge as f64 / r.width.max(r.height) as f64).min(1.);
        let even = |n: i32| (((n as f64 * ratio).round() as u16) & !1).max(64);
        Panel {
            id: id as u8,
            label: source.label.clone(),
            monitor: source.monitor(),
            width: even(r.width),
            height: even(r.height),
            fps: if id == 0 { fps } else { fps.min(30) },
            bitrate_kbps: if id == 0 { rate } else { (rate / 3).max(800) },
        }
    }
}
#[derive(Default, Debug, Clone)]
pub struct Metrics {
    pub frames: u64,
    pub bytes: u64,
    pub resets: u32,
    pub kbps: u32,
    pub received_kbps: u32,
    pub optical: u8,
    pub decoder_fps: u16,
    pub backlog_ms: u16,
    pub drops: u32,
    pub encoder: String,
    pub warning: String,
    pub issue: Option<Interruption>,
    pub target_fps: u8,
    pub sent_fps: u16,
    pub delivery: crate::flow::Deliveries,
    pub delivery_ms: u16,
    pub skipped: u32,
}
pub type Meter = Arc<Mutex<Metrics>>;
type Picture = (bool, Bytes);
fn software(panel: &Panel) -> Result<Encoder> {
    let config = EncoderConfig::new()
        .usage_type(UsageType::ScreenContentRealTime)
        .complexity(Complexity::Low)
        .background_detection(false)
        .adaptive_quantization(false)
        .rate_control_mode(RateControlMode::Bitrate)
        .bitrate(BitRate::from_bps(panel.bitrate_kbps * 1000))
        .max_frame_rate(FrameRate::from_hz(panel.fps as f32))
        .skip_frames(true)
        .intra_frame_period(IntraFramePeriod::from_num_frames(panel.fps as u32));
    Ok(Encoder::with_api_config(
        OpenH264API::from_source(),
        config,
    )?)
}
fn cpu(plan: Plan, tx: mpsc::Sender<Picture>, force: Arc<AtomicBool>) -> Result<()> {
    let p = &plan.panel;
    #[cfg(test)]
    if let Kind::Synthetic(id) = plan.source.kind {
        let mut test = crate::server::tests::Pattern::new(id, p.width.into(), p.height.into());
        return encode_frames(p, tx, force, |yuv| {
            ensure!(plan.source.current().is_some(), "Synthetic source parked");
            yuv.read_bgra8(BgraSliceU8::new(
                test.advance(),
                (p.width as usize, p.height as usize),
            ));
            Ok(())
        });
    }
    let mut grabber = Grabber::new(&plan.source, p.width.into(), p.height.into())?;
    encode_frames(p, tx, force, |yuv| {
        let bgra = grabber.frame(true)?;
        yuv.read_bgra8(BgraSliceU8::new(
            bgra,
            (p.width as usize, p.height as usize),
        ));
        Ok(())
    })
}
fn encode_frames(
    p: &Panel,
    tx: mpsc::Sender<Picture>,
    force: Arc<AtomicBool>,
    mut capture: impl FnMut(&mut YUVBuffer) -> Result<()>,
) -> Result<()> {
    let size = (p.width as usize, p.height as usize);
    let mut yuv = YUVBuffer::new(size.0, size.1);
    let mut enc = software(p)?;
    let start = Instant::now();
    let period = Duration::from_secs_f64(1.0 / p.fps as f64);
    let mut next = start;
    let mut request_i = false;
    while !tx.is_closed() {
        if next > Instant::now() {
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
        }
        next = (next + period).max(Instant::now());
        if tx.capacity() == 0 {
            continue;
        }
        if tx.is_closed() {
            break;
        }
        capture(&mut yuv)?;
        if request_i || force.swap(false, Ordering::Relaxed) {
            enc.force_intra_frame();
            request_i = false
        }
        let compressed = enc.encode_at(
            &yuv,
            Timestamp::from_millis(start.elapsed().as_millis() as u64),
        )?;
        let key = matches!(compressed.frame_type(), FrameType::IDR);
        let b = compressed.to_vec();
        if b.is_empty() {
            continue;
        }
        if b.len() > MAX_VIDEO {
            bail!(tr(
                "Frame too large. Lower the resolution.",
                "Кадр больше лимита. Уменьшите разрешение."
            ))
        }
        if tx.try_send((key, b.into())).is_err() {
            request_i = true
        }
    }
    Ok(())
}

fn cli(plan: &Plan) -> Vec<String> {
    let p = &plan.panel;
    let s = &plan.source;
    let r = s.area;
    let mut a: Vec<String> = ["-nostdin", "-hide_banner", "-loglevel", "error"]
        .map(str::to_owned)
        .into();
    let dx = plan.desktop_duplication
        && matches!(s.kind, Kind::Monitor { primary: true, .. })
        && r.width == p.width as i32
        && r.height == p.height as i32
        && plan.backend == Backend::Nvidia;
    if dx {
        a.extend([
            "-f".into(),
            "lavfi".into(),
            "-i".into(),
            format!(
                "ddagrab=output_idx=0:framerate={}:draw_mouse=1:dup_frames=1",
                p.fps
            ),
        ]);
    } else {
        a.extend([
            "-f".into(),
            "gdigrab".into(),
            "-framerate".into(),
            p.fps.to_string(),
            "-draw_mouse".into(),
            "1".into(),
        ]);
        match s.kind {
            #[cfg(test)]
            Kind::Synthetic(_) => unreachable!("no subprocess for a test source"),
            Kind::Monitor { .. } => a.extend([
                "-offset_x".into(),
                r.left.to_string(),
                "-offset_y".into(),
                r.top.to_string(),
                "-video_size".into(),
                format!("{}x{}", r.width, r.height),
                "-i".into(),
                "desktop".into(),
            ]),
            Kind::Window { hwnd, .. } => a.extend(["-i".into(), format!("hwnd={hwnd}")]),
        }
        let fit = Viewport::new(r, p.width.into(), p.height.into());
        let mut filter = format!("scale={}:{}:flags=fast_bilinear", fit.w, fit.h);
        if fit.padded() {
            filter.push_str(&format!(
                ",pad={}:{}:{}:{}:black",
                p.width, p.height, fit.x, fit.y
            ));
        }
        filter.push_str(",setsar=1,format=nv12");
        a.extend(["-vf".into(), filter]);
    }
    let opts: &[&str] = match plan.backend {
        Backend::Nvidia => &[
            "-c:v",
            "h264_nvenc",
            "-preset",
            "p4",
            "-delay",
            "0",
            "-surfaces",
            "4",
            "-tune",
            "ull",
            "-rc",
            "cbr",
            "-zerolatency",
            "1",
            "-rc-lookahead",
            "0",
            "-forced-idr",
            "1",
        ],
        Backend::Amd => &[
            "-c:v",
            "h264_amf",
            "-usage",
            "ultralowlatency",
            "-quality",
            "speed",
            "-rc",
            "cbr",
        ],
        Backend::Intel => &[
            "-c:v",
            "h264_qsv",
            "-preset",
            "veryfast",
            "-async_depth",
            "1",
            "-look_ahead",
            "0",
            "-low_delay_brc",
            "1",
        ],
        Backend::Cpu => unreachable!(),
    };
    a.extend(opts.iter().map(|x| x.to_string()));
    a.extend([
        "-an".into(),
        "-bf".into(),
        "0".into(),
        "-g".into(),
        p.fps.to_string(),
        "-b:v".into(),
        format!("{}k", p.bitrate_kbps),
        "-maxrate".into(),
        format!("{}k", p.bitrate_kbps),
        "-bufsize".into(),
        format!("{}k", p.bitrate_kbps / 4),
        "-bsf:v".into(),
        "h264_metadata=aud=insert".into(),
        "-flush_packets".into(),
        "1".into(),
        "-f".into(),
        "h264".into(),
        "pipe:1".into(),
    ]);
    a
}

/// A single linear pass across arbitrary pipe read boundaries. NAL payloads
/// cannot contain 00 00 01 without emulation prevention.
#[derive(Default)]
struct AnnexB {
    buf: BytesMut,
    pos: usize,
    seen_aud: bool,
    idr: bool,
    headers: [Option<Bytes>; 2],
}
impl AnnexB {
    fn push(&mut self, chunk: &[u8]) -> Result<Vec<Picture>> {
        self.buf.extend_from_slice(chunk);
        let mut frames = Vec::new();
        while self.pos + 4 <= self.buf.len() {
            let i = self.pos;
            if self.buf[i..i + 3] != [0, 0, 1] {
                self.pos += 1;
                continue;
            }
            let start = if i > 0 && self.buf[i - 1] == 0 {
                i - 1
            } else {
                i
            };
            let kind = self.buf[i + 3] & 31;
            if kind == 9 && self.seen_aud {
                let au = self.buf.split_to(start).freeze();
                let picture = self.with_headers(au, self.idr);
                frames.push((self.idr, picture));
                self.idr = false;
                self.pos -= start;
            }
            if kind == 9 {
                self.seen_aud = true
            }
            if kind == 5 {
                self.idr = true
            }
            self.pos += 4;
        }
        ensure!(
            self.buf.len() <= MAX_VIDEO,
            tr(
                "FFmpeg returned a missing H.264 frame delimiter or an oversized frame",
                "FFmpeg: нет разделителя кадров H.264 или кадр слишком большой"
            )
        );
        Ok(frames)
    }
    fn with_headers(&mut self, au: Bytes, key: bool) -> Bytes {
        if !key {
            return au;
        }
        let mut found = [false; 2];
        for nal in openh264::nal_units(&au) {
            let code = nal
                .iter()
                .position(|v| *v != 0)
                .and_then(|i| nal.get(i + 1))
                .map(|&b| b & 31);
            if let Some(kind @ (7 | 8)) = code {
                let i = (kind - 7) as usize;
                found[i] = true;
                self.headers[i] = Some(Bytes::copy_from_slice(nal));
            }
        }
        if found == [true, true] {
            return au;
        }
        if let [Some(sps), Some(pps)] = &self.headers {
            let mut out = BytesMut::with_capacity(au.len() + sps.len() + pps.len());
            out.extend_from_slice(sps);
            out.extend_from_slice(pps);
            out.extend_from_slice(&au);
            out.freeze()
        } else {
            au
        }
    }
}

async fn hardware(plan: &Plan, tx: mpsc::Sender<Picture>) -> Result<()> {
    if gpu::enabled(plan) {
        return gpu::run(plan, tx).await;
    }
    let path = plan
        .ffmpeg
        .as_ref()
        .context(tr("Choose ffmpeg.exe", "Выберите ffmpeg.exe"))?;
    ensure!(
        path.is_absolute() && path.is_file(),
        tr("ffmpeg.exe not found", "Не найден ffmpeg.exe")
    );
    let mut child = Command::new(path)
        .args(cli(plan))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .creation_flags(0x08000000)
        .spawn()?;
    let mut out = child.stdout.take().context("pipe")?;
    let mut err = child.stderr.take().context("stderr")?;
    let diagnostics = tokio::spawn(async move {
        let mut buf = [0; 512];
        let mut text = String::new();
        while let Ok(n) = err.read(&mut buf).await {
            if n == 0 {
                break;
            }
            if text.len() < 512 {
                text.push_str(&String::from_utf8_lossy(&buf[..n]));
            }
        }
        text
    });
    let mut parser = AnnexB::default();
    let mut chunk = vec![0; 65536];
    let mut waiting = true;
    loop {
        let n = timeout(Duration::from_secs(5), out.read(&mut chunk))
            .await
            .context(tr("No FFmpeg frames", "Нет кадров FFmpeg"))??;
        if n == 0 {
            let _ = child.kill().await;
            let info = diagnostics.await.unwrap_or_default();
            bail!(
                "FFmpeg: {}",
                info.lines()
                    .next()
                    .unwrap_or(tr("stream ended", "поток завершён"))
            )
        }
        for (idr, bytes) in parser.push(&chunk[..n])? {
            if waiting && !idr {
                continue;
            }
            waiting = match tx.try_send((idr, bytes)) {
                Ok(()) => false,
                Err(mpsc::error::TrySendError::Full(_)) => true,
                Err(mpsc::error::TrySendError::Closed(_)) => return Ok(()),
            };
        }
    }
}

/// A slow transition upwards and a two-sample threshold downwards prevent
/// encoder restarts on a single busy Wi-Fi beacon interval.
struct Governor {
    ceiling: u32,
    current: u32,
    bad: u8,
    good: u8,
}
impl Governor {
    fn new(rate: u32) -> Self {
        Self {
            ceiling: rate,
            current: rate,
            bad: 0,
            good: 0,
        }
    }
    fn step(&mut self, pressure: bool) -> Option<u32> {
        if pressure {
            self.bad += 1;
            self.good = 0
        } else {
            self.good += 1;
            self.bad = 0
        }
        let old = self.current;
        if self.bad >= 2 {
            self.current = (old * 3 / 4)
                .max(800.min(self.ceiling))
                .max(self.ceiling / 4);
            self.bad = 0;
        }
        if self.good >= 8 {
            self.current = (old + old / 6).min(self.ceiling);
            self.good = 0;
        }
        (self.current != old).then_some(self.current)
    }
}
pub(crate) async fn packet(
    conn: &Connection,
    stream: &mut Option<SendStream>,
    panel: u8,
    generation: &mut u32,
    key: bool,
    b: Bytes,
) -> Result<()> {
    if stream.is_none() {
        ensure!(key, "first frame must be IDR");
        *generation = generation.wrapping_add(1);
        let mut s = conn.open_uni().await?;
        media::start_video(&mut s, panel, *generation).await?;
        *stream = Some(s);
    }
    media::send_frame(stream.as_mut().unwrap(), key, b).await
}
pub(crate) fn reset(stream: &mut Option<SendStream>) {
    if let Some(mut old) = stream.take() {
        let _ = old.reset(1u8.into());
    }
}
#[path = "feed.rs"]
mod feed;
pub use feed::{Change, Policy};
pub async fn run(
    conn: Connection,
    mut plan: Plan,
    stats: Meter,
    mut pause: watch::Receiver<bool>,
    mut ack: watch::Receiver<crate::flow::Progress>,
    mut policy: watch::Receiver<Policy>,
    changes: mpsc::Sender<Change>,
) -> Result<()> {
    let mut gate = feed::Gate::new(plan.panel.id, changes);
    let ceiling = plan.panel.clone();
    let mut quality = Quality::Native;
    let mut failures = 0u32;
    let mut flight = Window::new(plan.panel.id, plan.panel.fps);
    let mut rate = Governor::new(plan.panel.bitrate_kbps);
    let mut generation = orbit_wire::mode_base(plan.mode_epoch);
    let mut last_drops = 0;
    let mut last_resets = 0;
    let mut last_lost = conn.stats().path.lost_packets;
    let mut last_sent = conn.stats().path.sent_packets;
    loop {
        let view = *policy.borrow_and_update();
        let asleep = *pause.borrow_and_update();
        let status = if asleep || !view.shown {
            Err(Interruption::Standby)
        } else {
            gate.inspect(plan.source.area, plan.source.inspect(), Instant::now())
        };
        match status {
            Err(issue) => {
                stats.lock().issue = Some(issue);
                gate.change(generation, Err(issue)).await?;
                if issue.terminal() {
                    return std::future::pending().await;
                }
                tokio::select! {
                    _=conn.closed()=>return Ok(()),
                    changed=pause.changed()=>changed?,
                    changed=policy.changed()=>changed?,
                    _=tokio::time::sleep(Duration::from_millis(125)),if !asleep && view.shown=>{}
                }
                continue;
            }
            Ok(area) => plan.source.area = area,
        }
        if quality != view.quality {
            quality = view.quality;
            let (fps, bitrate) = quality.limit(ceiling.fps, ceiling.bitrate_kbps);
            plan.panel.fps = fps;
            plan.panel.bitrate_kbps = bitrate;
            flight = Window::new(plan.panel.id, fps);
            rate = Governor::new(bitrate);
        }
        let (tx, mut rx) = mpsc::channel::<Picture>(2);
        let local = plan.clone();
        let force = Arc::new(AtomicBool::new(false));
        let refresh_key = force.clone();
        let process = async move {
            if local.backend == Backend::Cpu {
                tokio::task::spawn_blocking(move || cpu(local, tx, refresh_key)).await?
            } else {
                hardware(&local, tx).await
            }
        };
        tokio::pin!(process);
        let mut stream = None;
        let mut refresh = tokio::time::interval(Duration::from_secs(2));
        refresh.tick().await;
        let mut health = tokio::time::interval(Duration::from_millis(160));
        health.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut last = Instant::now();
        let mut measuring = last;
        let mut sent_frames = 0u32;
        {
            let mut s = stats.lock();
            s.sent_fps = 0;
            s.encoder = if gpu::enabled(&plan) {
                "NVENC • D3D11".into()
            } else {
                plan.backend.name().into()
            };
            s.target_fps = plan.panel.fps;
            s.kbps = plan.panel.bitrate_kbps;
        }
        loop {
            tokio::select! {
                biased;
                _=conn.closed()=>return Ok(()),
                changed=pause.changed()=>{changed?;break}
                changed=policy.changed()=>{changed?;break}
                result=&mut process=>{
                    let err=result.err().map(|e|e.to_string()).unwrap_or(tr("Capture stopped", "Захват остановлен").into());
                    if plan.source.current().is_none(){break;}
                    if plan.backend==Backend::Cpu{
                        failures+=1;
                        if failures>=3 {
                            {let mut s=stats.lock();s.issue=Some(Interruption::Capture);s.warning=err;}
                            gate.change(generation,Err(Interruption::Capture)).await?;
                            reset(&mut stream);
                            rx.close();
                            return std::future::pending().await;
                        }
                        stats.lock().issue=Some(Interruption::Standby);
                        gate.change(generation,Err(Interruption::Standby)).await?;
                        tokio::time::sleep(Duration::from_millis(160)).await;
                        break;
                    }
                    if gpu::enabled(&plan) {
                        stats.lock().warning=trf!("{} • retrying via GDI + NVENC", "{} • повтор через GDI + NVENC",err);
                        plan.graphics_capture=false;
                        break
                    }
                    stats.lock().warning=trf!("{} • switching to OpenH264", "{} • переход на OpenH264",err);
                    plan.backend=Backend::Cpu;break
                }
                _=health.tick()=>{
                    if plan.source.current().is_none(){break;}
                    if measuring.elapsed()>=Duration::from_secs(1) {
                        stats.lock().sent_fps=(sent_frames as f32/measuring.elapsed().as_secs_f32()).round() as u16;
                        measuring=Instant::now();
                        sent_frames=0;
                    }
                    if last.elapsed()>Duration::from_secs(6) && !gpu::enabled(&plan){
                        if plan.backend==Backend::Cpu{
                            {let mut s=stats.lock();s.issue=Some(Interruption::Capture);s.warning=tr("No encoder frames", "Нет кадров от кодировщика").into();}
                            gate.change(generation,Err(Interruption::Capture)).await?;
                            reset(&mut stream);
                            rx.close();
                            return std::future::pending().await;
                        }
                        stats.lock().warning=tr("No frames from FFmpeg • switching to OpenH264", "Нет кадров от FFmpeg • переход на OpenH264").into();
                        plan.backend=Backend::Cpu;break
                    }
                }
                _=refresh.tick(),if plan.adaptive=>{
                    let net=conn.stats().path;
                    let lost=net.lost_packets.saturating_sub(last_lost);
                    let sent=net.sent_packets.saturating_sub(last_sent);
                    (last_sent,last_lost)=(net.sent_packets,net.lost_packets);
                    let m=stats.lock();
                    let pressure=m.backlog_ms>110 || m.drops.saturating_sub(last_drops)>4 ||
                            m.resets!=last_resets || conn.rtt()>Duration::from_millis(60) || lost>4 && lost*100>sent*3;
                    (last_drops,last_resets)=(m.drops,m.resets);
                    if let Some(next)=rate.step(pressure){plan.panel.bitrate_kbps=next;break}
                }
                Some((key,b))=rx.recv()=>{
                    last=Instant::now();
                    if stream.is_some(){
                        match flight.ready(&mut ack).await{
                            Decision::RequestKey if !key=>{force.store(true,Ordering::Relaxed);continue}
                            Decision::Reset=>{
                                reset(&mut stream);stats.lock().resets+=1;
                                if !key{force.store(true,Ordering::Relaxed);}
                            }
                            _=>()
                        }
                    }
                    if stream.is_none()&&!key{continue}
                    if *pause.borrow() || *policy.borrow()!=view || plan.source.current().is_none(){break;}
                    let started=Instant::now();
                    let first=stream.is_none();
                    let size=b.len();
                    let write=packet(&conn,&mut stream,plan.panel.id,&mut generation,key,b);
                    match timeout(Duration::from_millis(135),write).await{
                        Ok(Ok(()))=>{
                            if first{
                                flight.restart(generation);
                                failures=0;
                                stats.lock().issue=None;
                                gate.change(generation,Ok(plan.source.area)).await?;
                            }
                            sent_frames+=1;
                            flight.sent(started,key);
                            let mut m=stats.lock();m.frames+=1;m.bytes+=size as u64;
                        }
                        Ok(Err(err)) if conn.close_reason().is_some()=>return Err(err),
                        _=>{ reset(&mut stream);force.store(true,Ordering::Relaxed);stats.lock().resets+=1; }
                    }
                }
            }
        }
        reset(&mut stream);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn splits_across_arbitrary_pipe_reads() {
        let one = &[
            0, 0, 0, 1, 9, 16, 0, 0, 1, 7, 87, 0, 0, 1, 8, 2, 0, 0, 1, 5, 11,
        ];
        let two = &[0, 0, 1, 9, 32, 0, 0, 1, 1, 11, 0, 0, 3, 1, 5];
        let data = [one.as_slice(), two.as_slice(), one.as_slice()].concat();
        for n in 1..=data.len() {
            let mut parser = AnnexB::default();
            let frames: Vec<_> = data
                .chunks(n)
                .flat_map(|x| parser.push(x).unwrap())
                .collect();
            assert_eq!(frames.len(), 2);
            assert!(frames[0].0);
            assert!(!frames[1].0);
            assert_eq!(&frames[0].1[..], one);
            assert_eq!(&frames[1].1[..], two);
        }
    }
    #[test]
    fn bandwidth_recovery_never_exceeds_limit() {
        let mut r = Governor::new(9000);
        assert!(r.step(true).is_none());
        for _ in 0..30 {
            r.step(true);
        }
        assert_eq!(r.current, 2250);
        for _ in 0..160 {
            r.step(false);
        }
        assert_eq!(r.current, 9000);
    }
    #[test]
    fn synthetic_bgra_roundtrip() {
        use openh264::decoder::Decoder;
        let panel = Panel {
            id: 0,
            label: "test".into(),
            monitor: None,
            width: 320,
            height: 180,
            fps: 30,
            bitrate_kbps: 1500,
        };
        let pixels: Vec<u8> = (0..320 * 180)
            .flat_map(|i| [i as u8, 102, 200, 255])
            .collect();
        let yuv = YUVBuffer::from_bgra8_source(BgraSliceU8::new(&pixels, (320, 180)));
        let mut enc = software(&panel).unwrap();
        let data = enc.encode(&yuv).unwrap().to_vec();
        let mut dec = Decoder::new().unwrap();
        let frame = dec.decode(&data).unwrap().unwrap();
        use openh264::formats::YUVSource;
        assert_eq!(frame.dimensions(), (320, 180));
    }
}
