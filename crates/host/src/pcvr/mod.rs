//! Dedicated SteamVR session. The driver never receives a socket or network
//! address. The only control inputs in this mode are headset, hands and Touch.
use orbit_wire::language::tr;
use orbit_wire::trf;
mod gpu;
pub(crate) mod grip;
mod hands;
pub use hands::SessionReport;
mod quality;
pub use quality::VideoSettings;
use quality::{Feedback, Governor};
#[cfg(test)]
mod probe;
pub mod runtime;
#[cfg(test)]
mod stress;
#[cfg(test)]
pub(crate) mod test_decoder;

use crate::{
    audio,
    flow::{Decision, Deliveries, Progress, Window},
    server::Live,
    video::{self, Meter},
};
use anyhow::{Context, Result, bail, ensure};
use bytes::Bytes;
use orbit_pcvr::{HEIGHT, HZ, Tracking, WIDTH, ipc::Host};
use orbit_wire::{Client, Panel, Server, Session, media};
use quinn::Connection;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::JoinSet,
    time::timeout,
};

pub fn manifest(rate: u32, audio: bool) -> Session {
    Session {
        mode_epoch: None,
        pcvr: true,
        panels: vec![Panel {
            id: 0,
            label: "SteamVR".into(),
            monitor: None,
            width: WIDTH as u16,
            height: HEIGHT as u16,
            fps: HZ as u8,
            bitrate_kbps: rate.clamp(orbit_pcvr::MIN_MBPS, orbit_pcvr::AVC_MAX_MBPS) * 1000,
        }],
        audio,
        mirror: false,
        input_prompt: false,
        input: false,
        desktops: false,
    }
}

struct Online(Arc<Host>);
impl Drop for Online {
    fn drop(&mut self) {
        self.0.pause();
    }
}

struct VideoFrame {
    key: bool,
    data: Bytes,
    acquired: Instant,
}
struct EncoderControl {
    rate: AtomicU32,
    meter: Meter,
    hevc: bool,
}
fn produce(
    host: Arc<Host>,
    controls: Arc<EncoderControl>,
    force: Arc<AtomicBool>,
    tx: mpsc::Sender<VideoFrame>,
    ready: oneshot::Sender<()>,
) -> Result<()> {
    let initial = controls.rate.load(Ordering::Acquire);
    let mut gpu = gpu::Encoder::open(initial, controls.hevc).or_else(|e| {
        if !controls.hevc {
            return Err(e);
        }
        controls.meter.lock().warning = tr(
            "GPU does not support HEVC. Using H.264.",
            "HEVC недоступен на видеокарте. Используется H.264.",
        )
        .into();
        gpu::Encoder::open(initial, false)
    })?;
    controls.meter.lock().encoder = if gpu.hevc {
        "NVENC H.265"
    } else {
        "NVENC H.264"
    }
    .into();
    let mut fixed = false;
    if ready.send(()).is_err() {
        return Ok(());
    }
    let mut last = 0;
    #[cfg(test)]
    let mut counts = [0u32; 5];
    #[cfg(test)]
    let mut samples = vec![];
    while !tx.is_closed() {
        if let Some((seq, handle, view)) = host.frame(last) {
            #[cfg(test)]
            {
                counts[0] += 1;
                if last != 0 {
                    counts[1] += (seq.wrapping_sub(last) / 2).saturating_sub(1);
                }
                counts[2] += u32::from(tx.capacity() < tx.max_capacity());
            }
            last = seq;
            // Do not feed stale work to NVENC when the network is slower than
            // the compositor. Skipping before encode preserves reference frames.
            let Ok(ticket) = tx.try_reserve() else {
                #[cfg(test)]
                {
                    counts[3] += 1;
                }
                host.copied(seq);
                controls.meter.lock().delivery.skipped += 1;
                continue;
            };
            let acquired = Instant::now();
            let copy = gpu.copy(handle);
            host.copied(seq);
            copy?;
            let target = controls.rate.load(Ordering::Relaxed);
            if !fixed && target != gpu.mbps {
                if let Err(err) = gpu.change_rate(target) {
                    fixed = true;
                    controls.meter.lock().warning = trf!(
                        "Could not change bitrate. Keeping {} Mbps ({err})",
                        "Не удалось изменить битрейт. Остаётся {} Мбит/с ({err})",
                        gpu.mbps
                    );
                } else {
                    controls.meter.lock().kbps = gpu.mbps * 1000;
                }
            }
            let (key, data) = gpu.encode(view, force.swap(false, Ordering::AcqRel))?;
            #[cfg(test)]
            {
                samples.push(acquired.elapsed().as_micros() as u32);
                counts[4] += 1;
            }
            ticket.send(VideoFrame {
                key,
                data,
                acquired,
            });
        } else {
            std::thread::sleep(Duration::from_micros(if host.active() {
                320
            } else {
                1500
            }));
        }
    }
    #[cfg(test)]
    if !samples.is_empty() {
        samples.sort_unstable();
        println!(
            "PIPE seen={} replaced={} queued_at_acquire={} skipped={} encoded={} work_us p50={} p95={} max={}",
            counts[0],
            counts[1],
            counts[2],
            counts[3],
            counts[4],
            samples[samples.len() / 2],
            samples[samples.len() * 95 / 100],
            samples[samples.len() - 1]
        );
    }
    Ok(())
}

/// If we discard a whole, not-yet-written P frame, skip its dependants
/// and request one IDR. The reliable stream and decoder can stay alive.
/// Only a partly written packet or expired receipt requires stream reset.
#[derive(Default)]
struct FreshFrame {
    waiting: bool,
}
impl FreshFrame {
    fn request(&mut self, force: &AtomicBool) {
        if !self.waiting {
            force.store(true, Ordering::Release);
        }
        self.waiting = true;
    }
    fn allow(&mut self, first: bool, key: bool, age: Duration, force: &AtomicBool) -> bool {
        if key {
            // A stale IDR consumed the request. Rearm before skipping it.
            self.waiting = false;
        }
        let max_age = if key { 76 } else { 54 };
        if age > Duration::from_millis(max_age) || (!key && (first || self.waiting)) {
            self.request(force);
            return false;
        }
        true
    }
}

async fn send_video(
    conn: Connection,
    mut pictures: mpsc::Receiver<VideoFrame>,
    mut pause: watch::Receiver<bool>,
    mut ack: watch::Receiver<Progress>,
    meter: Meter,
    force: Arc<AtomicBool>,
    mode_epoch: Option<u32>,
) -> Result<()> {
    let mut stream = None;
    let mut generation = orbit_wire::mode_base(mode_epoch);
    let mut window = Window::stereo(HZ as u8);
    let mut fresh = FreshFrame::default();
    loop {
        let frame = tokio::select! {
            biased;
            _=conn.closed()=>return Ok(()),
            r=pause.changed()=>{
                r?;
                video::reset(&mut stream);
                force.store(true,Ordering::Release);
                while pictures.try_recv().is_ok(){}
                continue;
            },
            frame=pictures.recv()=>match frame{
                Some(f)=>f,
                // The GPU task carries the detailed failure reason.
                None=>return std::future::pending().await,
            }
        };
        if *pause.borrow() {
            continue;
        }
        let size = frame.data.len();
        if stream.is_some() {
            let kbps = meter.lock().kbps;
            let decision = tokio::select! {
                biased;
                _=conn.closed()=>return Ok(()),
                r=pause.changed()=>{
                    r?;
                    video::reset(&mut stream);
                    force.store(true,Ordering::Release);
                    while pictures.try_recv().is_ok(){}
                    continue;
                },
                d=window.ready_for(&mut ack,size,kbps,frame.key)=>d,
            };
            meter
                .lock()
                .delivery
                .merge(std::mem::take(&mut window.delivered));
            match decision {
                Decision::RequestKey if !frame.key => {
                    fresh.request(&force);
                    continue;
                }
                Decision::Reset => {
                    video::reset(&mut stream);
                    meter.lock().resets += 1;
                    if !frame.key {
                        force.store(true, Ordering::Release);
                    }
                }
                _ => (),
            }
        }
        let first = stream.is_none();
        if !fresh.allow(first, frame.key, frame.acquired.elapsed(), &force) {
            meter.lock().delivery.stale += 1;
            continue;
        }
        if *pause.borrow() {
            continue;
        }
        let started = Instant::now();
        let write = video::packet(
            &conn,
            &mut stream,
            0,
            &mut generation,
            frame.key,
            frame.data,
        );
        match timeout(Duration::from_millis(95), write).await {
            Ok(Ok(())) => {
                if first {
                    window.restart(generation);
                }
                window.sent_bytes(started, frame.key, size);
                let mut m = meter.lock();
                m.frames += 1;
                m.bytes += size as u64;
            }
            Ok(Err(err)) if conn.close_reason().is_some() => return Err(err),
            _ => {
                video::reset(&mut stream);
                force.store(true, Ordering::Release);
                meter.lock().resets += 1;
            }
        }
    }
}

#[derive(Default)]
struct PoseStream {
    latest: Option<(u32, Instant)>,
    count: u64,
}
impl PoseStream {
    fn accept(&mut self, raw: &[u8], epoch: Option<u32>) -> Option<Tracking> {
        let t = Tracking::decode(orbit_pcvr::in_epoch(raw, epoch)?)?;
        if let Some((last, _)) = self.latest
            && !orbit_pcvr::newer(t.seq, last)
        {
            return None;
        }
        self.latest = Some((t.seq, Instant::now()));
        self.count += 1;
        Some(t)
    }
    fn stale(&self) -> bool {
        self.latest
            .is_none_or(|(_, at)| at.elapsed() > Duration::from_millis(240))
    }
}

fn notice(state: &Live, tx: &mpsc::Sender<Server>, message: &str) {
    let mut s = state.lock();
    if s.note != message {
        s.note = message.to_owned();
        let _ = tx.try_send(Server::Notice(s.note.clone()));
    }
}

pub async fn session(
    c: &Connection,
    rate: u32,
    profile: VideoSettings,
    audio_enabled: bool,
    state: Live,
    pipe: &mut crate::server::Pipe,
) -> Result<()> {
    let mut jobs = JoinSet::new();
    let to_peer = &pipe.to_peer;
    let requests = &mut pipe.requests;
    let calibration = grip::Calibration::load();
    let host = Online(Arc::new(Host::create().context(tr(
        "An OrbitDesk PC VR session is already running",
        "Уже запущен сеанс OrbitDesk PCVR",
    ))?));
    {
        let mut s = state.lock();
        host.0.emulate_touch(s.emulate_touch);
        s.last_vr = SessionReport::default();
    }
    let (mut governor, rate) = Governor::begin(profile.limit(rate), profile.adaptive);
    let meter = state.lock().meters[0].clone();
    let controls = Arc::new(EncoderControl {
        rate: AtomicU32::new(rate),
        meter: meter.clone(),
        hevc: profile.hevc,
    });
    {
        let mut m = meter.lock();
        m.delivery = Deliveries::default();
        m.delivery_ms = 0;
        m.skipped = 0;
        m.encoder = "SteamVR • NVENC".into();
        m.kbps = rate * 1000;
        m.target_fps = HZ as u8;
    }
    let (pause, paused) = watch::channel(false);
    let (ack, receipts) = watch::channel(Progress::default());
    let force = Arc::new(AtomicBool::new(true));
    // Reserve BEFORE encoding. One slot covers the packet waking the
    // QUIC sender, the second is for the encoder's current reservation.
    // With only one, every encode finishing just across the next scanout
    // drops that entire scanout even on an empty, lossless connection.
    let slots = 2;
    #[cfg(test)]
    let slots = if std::env::var_os("ORBIT_SINGLE_SLOT_TEST").is_some() {
        1
    } else {
        slots
    };
    let (tx, rx) = mpsc::channel(slots);
    let (ready, init) = oneshot::channel();
    let worker = host.0.clone();
    let keys = force.clone();
    let encoder_control = controls.clone();
    let mut encoder =
        tokio::task::spawn_blocking(move || produce(worker, encoder_control, keys, tx, ready));
    if init.await.is_err() {
        return encoder.await?;
    }
    jobs.spawn(send_video(
        c.clone(),
        rx,
        paused.clone(),
        receipts,
        meter.clone(),
        force.clone(),
        pipe.epoch,
    ));
    if audio_enabled {
        let (c, stats, msg) = (c.clone(), state.clone(), to_peer.clone());
        jobs.spawn(async move {
            if let Err(err) = audio::stream(c, paused).await {
                stats.lock().audio = false;
                let _ = msg.try_send(Server::Notice(trf!(
                    "Audio unavailable • {err}",
                    "Звук недоступен • {err}"
                )));
            }
            std::future::pending::<Result<()>>().await
        });
    }
    let mut tick = tokio::time::interval(Duration::from_millis(12));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut poses = PoseStream::default();
    let mut pulses = [0; 2];
    let mut launched = None;
    // A desktop-to-SteamVR handoff keeps the same connection. Start with
    // the current counters to avoid blaming old traffic on the new mode.
    let path = c.stats().path;
    let mut totals = (path.lost_packets, path.sent_packets);
    let mut last_frames = meter.lock().frames;
    let mut last_resets = meter.lock().resets;
    let mut reports = Deliveries::default();
    let mut period = Instant::now();
    let mut quarter = period;
    let mut report_fresh = false;
    let mut last_active = Instant::now();
    let mut last_frame = Instant::now();
    let mut current_frame = 0;
    let mut optical = 0;
    let mut previous_report = None;
    notice(
        &state,
        to_peer,
        tr(
            "Put on your headset and return to OrbitDesk",
            "Наденьте шлем и вернитесь в OrbitDesk",
        ),
    );
    loop {
        tokio::select! {
            _=c.closed()=>return Ok(()),
            Some(r)=jobs.join_next()=>return r?,
            r=&mut encoder=>return r?,
            data=c.read_datagram()=>{
                let b=data?;
                if let Some(a)=media::Receipt::parse(&b) && a.panel==0{
                    if a.generation>>orbit_wire::MODE_SHIFT==pipe.epoch.unwrap_or(0) { Progress::publish(&ack,a); }
                }
                else if !*pause.borrow() && let Some(sample)=poses.accept(&b,pipe.epoch){
                    let t=grip::for_driver(sample,calibration);
                    optical=t.hands.iter().filter(|h|h.buttons&orbit_pcvr::buttons::OPTICAL != 0).count() as u8;
                    host.0.publish(t);
                }
            },
            msg=requests.recv()=>match msg{
                None=>return Ok(()),
                Some(Client::Goodbye)=>{state.lock().explicit_stop=true;return Ok(());}
                Some(Client::Switch{pcvr:false}) if pipe.epoch.is_some()=>{
                    pipe.switch=true;
                    return Ok(());
                }
                Some(Client::Pause(p))=>{
                    if p{host.0.pause();}
                    pause.send_replace(p);
                    force.store(true,Ordering::Release);
                    state.lock().paused=p;
                    previous_report=None;
                    report_fresh=false;
                    reports=Deliveries::default();
                    meter.lock().delivery=Deliveries::default();
                    last_resets=meter.lock().resets;
                    quarter=Instant::now();
                    last_active=Instant::now();
                    last_frame=Instant::now();
                }
                Some(Client::Report{panel:0,fps,backlog_ms,drops,received_kbps})=>{
                    previous_report=Some(Instant::now());
                    report_fresh=true;
                    let mut m=meter.lock();m.decoder_fps=fps;m.backlog_ms=backlog_ms;m.drops=drops;m.received_kbps=received_kbps;
                }
                Some(Client::View{..})=>{},
                _=>bail!(tr("PC VR accepts only headset, hand and controller input", "В режиме PCVR доступен только ввод шлема, рук и контроллеров")),
            },
            _=tick.tick()=>{
                {
                    let ack=host.0.input();
                    let mut s=state.lock();
                    s.last_vr.input(ack);
                    host.0.emulate_touch(s.emulate_touch);
                }
                if pipe.epoch.is_some() && state.lock().requested_mode.take()==Some(false){
                    pipe.switch=true;
                    return Ok(());
                }
                if quarter.elapsed()>=Duration::from_millis(250){
                    let active=!*pause.borrow()&&!poses.stale()&&host.0.active();
                    let elapsed=quarter.elapsed().as_millis() as u64;
                    quarter=Instant::now();
                    let (sample,resets)={
                        let mut m=meter.lock();
                        (std::mem::take(&mut m.delivery),m.resets)
                    };
                    let rtt=c.rtt().as_secs_f32()*1000.;
                    if let Some(target)=governor.fast(sample,resets.saturating_sub(last_resets),rtt,elapsed,active){
                        controls.rate.store(target,Ordering::Release);
                    }
                    last_resets=resets;
                    if active { reports.merge(sample); }
                }
                if period.elapsed()>=Duration::from_secs(1){
                    let net=c.stats().path;
                    let mut s=state.lock();
                    s.rtt_ms=c.rtt().as_secs_f32()*1000.;
                    s.loss=net.lost_packets.saturating_sub(totals.0) as f32 *100./net.sent_packets.saturating_sub(totals.1).max(1) as f32;
                    totals=(net.lost_packets,net.sent_packets);
                    let mut m=meter.lock();
                    m.sent_fps=(m.frames.saturating_sub(last_frames) as f32/period.elapsed().as_secs_f32()).round() as u16;
                    m.delivery_ms=reports.p95_ms();
                    m.skipped=reports.skipped.saturating_add(reports.stale);
                    reports=Deliveries::default();
                    let active=!*pause.borrow()&&!poses.stale()&&host.0.active();
                    m.optical=if active{optical}else{0};
                    if !active||previous_report.is_none_or(|t|t.elapsed()>Duration::from_secs(3)){
                        m.received_kbps=0;
                        m.decoder_fps=0;
                        m.backlog_ms=0;
                    }
                    if active && report_fresh && m.frames>0{
                        s.last_vr.video(m.decoder_fps,m.resets);
                    }
                    if let Some((cap,auto))=s.video_override{
                        governor.configure(profile.limit(cap),auto);
                    }
                    let f=Feedback{rtt_ms:s.rtt_ms,loss_pct:s.loss,drops:m.drops,resets:m.resets,
                        sent:m.sent_fps,decoded:if report_fresh {m.decoder_fps} else {0},
                        backlog_ms:if report_fresh {m.backlog_ms} else {0},delivery_ms:m.delivery_ms,skipped:m.skipped};
                    report_fresh=false;
                    controls.rate.store(governor.next(f,active),Ordering::Release);
                    last_frames=m.frames;
                    period=Instant::now();
                }
                if *pause.borrow() || poses.stale(){
                    host.0.pause();
                    notice(&state,to_peer,tr("Waiting for Quest tracking • return to OrbitDesk", "Жду отслеживания Quest • вернитесь в OrbitDesk"));
                    ensure!(last_active.elapsed()<Duration::from_secs(120),tr("No Quest tracking for 2 minutes", "Нет отслеживания Quest в течение 2 минут"));
                    continue;
                }
                last_active=Instant::now();
                if launched.is_none() && poses.count>=2 {
                    if !host.0.active(){
                        crate::tools::steamvr()?;
                    }
                    launched=Some(Instant::now());
                    last_frame=Instant::now();
                }
                if !host.0.active(){
                    if let Some(at)=launched{
                        let delay=at.elapsed().as_secs();
                        notice(&state,to_peer,if delay>14{tr("Waiting for Quest. Check the OrbitDesk driver in SteamVR settings", "Жду шлем. Проверьте драйвер OrbitDesk в настройках SteamVR")}else{tr("Starting SteamVR • waiting for the OrbitDesk driver", "Запускаю SteamVR • жду драйвер OrbitDesk")});
                        ensure!(delay<75,tr("SteamVR did not activate the driver. Close SteamVR and reconnect in OrbitDesk.", "SteamVR не активировал драйвер. Закройте SteamVR и повторите подключение в OrbitDesk."));
                    }
                    continue;
                }
                for (i,p) in pulses.iter_mut().enumerate(){
                    if let Some((seq,h))=host.0.pulse(i,*p){
                        *p=seq;
                        let _=c.send_datagram(orbit_pcvr::scoped(h.encode(),pipe.epoch).into());
                    }
                }
                let frames=meter.lock().frames;
                if frames!=current_frame{current_frame=frames;last_frame=Instant::now();}
                if frames==0||last_frame.elapsed()>Duration::from_secs(1){
                    notice(&state,to_peer,tr("Driver connected • waiting for SteamVR stereo frames", "Драйвер подключён • жду стереокадры SteamVR"));
                    ensure!(last_frame.elapsed()<Duration::from_secs(55),tr("No stereo frames from SteamVR. Check the compositor and room setup.", "Нет стереокадров SteamVR. Проверьте композитор и настройки комнаты."));
                }else{notice(&state,to_peer,"");}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn late_video_skips_dependent_deltas_until_one_fresh_idr() {
        let mut g = FreshFrame::default();
        let force = AtomicBool::new(false);
        let ms = Duration::from_millis;
        assert!(g.allow(true, true, ms(18), &force));
        assert!(!g.allow(false, false, ms(61), &force));
        assert!(force.swap(false, Ordering::Relaxed));
        assert!(!g.allow(false, false, ms(23), &force));
        assert!(!force.load(Ordering::Relaxed));
        assert!(g.allow(false, true, ms(17), &force));
        assert!(g.allow(false, false, ms(18), &force));
        assert!(!g.allow(false, true, ms(90), &force));
        assert!(force.swap(false, Ordering::Relaxed));
        assert!(!g.allow(false, true, ms(120), &force));
        assert!(force.swap(false, Ordering::Relaxed));
        assert!(g.allow(false, true, ms(24), &force));
    }
    #[test]
    fn no_desktop_access_in_pcvr() {
        let mut s = manifest(56, true);
        assert!(s.validate().is_ok());
        s.input = true;
        assert!(s.validate().is_err());
        s.input = false;
        s.mirror = true;
        assert!(s.validate().is_err());
        s.mirror = false;
        s.panels[0].width = 640;
        assert!(s.validate().is_err());
    }
    #[test]
    fn no_backwards_or_duplicate_poses() {
        let mut s = PoseStream::default();
        for (seq, ok) in [
            (u32::MAX, true),
            (0, true),
            (0, false),
            (u32::MAX, false),
            (12, true),
            (11, false),
        ] {
            let t = Tracking {
                seq,
                ..Tracking::default()
            };
            assert_eq!(s.accept(&t.encode(), None).is_some(), ok);
        }
        assert_eq!(s.count, 3);
        assert!(s.accept(b"ODT1", None).is_none());
        let stale = Tracking {
            seq: 9001,
            ..Tracking::default()
        };
        let mut next = PoseStream::default();
        assert!(
            next.accept(&orbit_pcvr::scoped(stale.encode(), Some(1)), Some(3))
                .is_none()
        );
        assert!(
            next.accept(
                &orbit_pcvr::scoped(Tracking::default().encode(), Some(3)),
                Some(3)
            )
            .is_some()
        );
        assert_eq!(next.count, 1);
    }
}
