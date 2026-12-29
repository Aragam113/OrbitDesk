use anyhow::{Result, bail, ensure};
use bytes::Bytes;
use orbit_wire::language::tr;
use orbit_wire::trf;
use orbit_wire::{
    Client, Input, MAX_PANELS, Point, Server, Session,
    discovery::{Candidate, scan},
    link::{self, Control, Pending},
    media::{self, DecoderQueue, Jitter},
};
use parking_lot::Mutex;
use quinn::Connection;
use std::{
    net::Ipv4Addr,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{mpsc, watch},
    task::JoinSet,
    time::timeout,
};

#[cfg(all(test, not(target_os = "android")))]
#[path = "net_tests.rs"]
mod tests;

#[derive(Clone)]
pub enum Stage {
    Scanning,
    Choose(Vec<Candidate>),
    Dialing(Ipv4Addr),
    Confirm(String),
    Waiting,
    Live(Session),
    Error(String),
}
pub struct Shared {
    pub phase: Mutex<Stage>,
    pub notice: Mutex<String>,
    pub panels: [Mutex<DecoderQueue>; MAX_PANELS],
    pub(crate) frame_ready: [parking_lot::Condvar; MAX_PANELS],
    pub sound: Mutex<Jitter>,
    pub volume: AtomicU32,
    pub input: AtomicBool,
    pub panels_v2: AtomicBool,
    pub cast_link: AtomicBool,
    pub quick: AtomicBool,
    single: Mutex<Option<(std::time::Instant, Candidate)>>,
    pub pcvr: AtomicBool,
    pub handoff: AtomicBool,
    pub offer: AtomicBool,
    pub switching: Mutex<Option<bool>>,
    mode_epoch: AtomicU32,
    pub haptic: [Mutex<Option<orbit_pcvr::Haptic>>; 2],
    pub declined: AtomicBool,
    pub rtt: AtomicU32,
    bytes: [AtomicU32; MAX_PANELS],
    pub(crate) kbps: [AtomicU32; MAX_PANELS],
    pub muted: AtomicBool,
}
impl Shared {
    pub(crate) fn submit(&self, panel: usize, generation: u32, frame: media::Frame) -> bool {
        let queued = self.panels[panel].lock().push(generation, frame);
        if queued && self.pcvr.load(Ordering::Acquire) {
            self.frame_ready[panel].notify_one();
        }
        queued
    }
    pub(crate) fn new() -> Self {
        Self {
            phase: Mutex::new(Stage::Scanning),
            notice: Mutex::new(String::new()),
            panels: Default::default(),
            frame_ready: Default::default(),
            sound: Default::default(),
            volume: AtomicU32::new(75),
            input: AtomicBool::new(false),
            panels_v2: AtomicBool::new(false),
            cast_link: AtomicBool::new(false),
            quick: AtomicBool::new(false),
            single: Mutex::new(None),
            pcvr: AtomicBool::new(false),
            handoff: AtomicBool::new(false),
            offer: AtomicBool::new(false),
            switching: Mutex::new(None),
            mode_epoch: AtomicU32::new(0),
            haptic: Default::default(),
            declined: AtomicBool::new(false),
            rtt: AtomicU32::new(0),
            bytes: Default::default(),
            kbps: Default::default(),
            muted: AtomicBool::new(false),
        }
    }
}
pub struct CastFrame {
    pub w: u16,
    pub h: u16,
    pub rgba: Vec<u8>,
}
impl CastFrame {
    fn jpeg(self) -> Result<Vec<u8>> {
        ensure!(
            self.rgba.len() == self.w as usize * self.h as usize * 4,
            "bad cast length"
        );
        // glReadPixels starts at the bottom. Keep the mirror upright.
        let mut pixels = self.rgba;
        let stride = self.w as usize * 4;
        let half = self.h as usize / 2;
        for row in 0..half {
            let (top, bottom) = pixels.split_at_mut((self.h as usize - 1 - row) * stride);
            top[row * stride..(row + 1) * stride].swap_with_slice(&mut bottom[..stride]);
        }
        let mut encoded = Vec::with_capacity(96 * 1024);
        jpeg_encoder::Encoder::new(&mut encoded, 76).encode(
            &pixels,
            self.w,
            self.h,
            jpeg_encoder::ColorType::Rgba,
        )?;
        Ok(encoded)
    }
}
#[derive(Clone, Default)]
enum Motion {
    #[default]
    Idle,
    Pointer(Bytes),
    Pose {
        bytes: Bytes,
        epoch: Option<u32>,
        optical: bool,
    },
}
pub struct Network {
    runtime: tokio::runtime::Handle,
    job: Option<tokio::task::JoinHandle<()>>,
    pub last_peer: Option<Ipv4Addr>,
    retry_discovery: bool,
    pub shared: Arc<Shared>,
    tx: Option<mpsc::Sender<Client>>,
    motion: Option<watch::Sender<Motion>>,
    cast: Option<mpsc::Sender<CastFrame>>,
}
impl Network {
    pub fn new(rt: tokio::runtime::Handle) -> Self {
        Self {
            runtime: rt,
            job: None,
            last_peer: None,
            retry_discovery: false,
            shared: Arc::new(Shared::new()),
            tx: None,
            motion: None,
            cast: None,
        }
    }
    fn shutdown(&mut self) {
        self.shared.muted.store(true, Ordering::Release);
        self.shared.input.store(false, Ordering::Release);
        let channels = (self.tx.take(), self.motion.take(), self.cast.take());
        let Some(mut job) = self.job.take() else {
            return;
        };
        if matches!(*self.shared.phase.lock(), Stage::Live(_))
            && let Some(tx) = &channels.0
            && tx.try_send(Client::Goodbye).is_ok()
        {
            // The stream also watches the motion/cast senders. Keep them
            // alive until the peer has received the intentional disconnect.
            self.runtime.spawn(async move {
                if timeout(Duration::from_millis(900), &mut job).await.is_err() {
                    job.abort();
                }
                drop(channels);
            });
        } else {
            job.abort();
        }
    }
    fn clear(&mut self) {
        self.shutdown();
        self.shared = Arc::new(Shared::new());
    }
    pub fn practice(&mut self, session: Session) {
        self.clear();
        self.shared.input.store(true, Ordering::Relaxed);
        *self.shared.phase.lock() = Stage::Live(session);
    }
    pub fn fail(&mut self, reason: String) {
        self.clear();
        *self.shared.phase.lock() = Stage::Error(reason);
    }
    pub fn discover(&mut self, ip: Option<Ipv4Addr>) {
        self.clear();
        let shared = self.shared.clone();
        self.job=Some(self.runtime.spawn(async move{
            // Opening the PC side after the headset used to leave an empty
            // list until a second manual lookup. Refresh it without replacing
            // the keypad or any partially entered address.
            loop {
                if !shared.muted.load(Ordering::Relaxed) {
                    let list=match scan(ip).await{
                        Ok(list)=>list,
                        Err(e)=>{*shared.phase.lock()=Stage::Error(trf!("Discovery failed • {e}", "Поиск не удался • {e}"));return}
                    };
                    *shared.notice.lock()=if ip.is_some() && list.is_empty(){
                        tr("No PC response. Open OrbitDesk on the PC and check firewall access.", "ПК не ответил. Откройте OrbitDesk на ПК и проверьте доступ через брандмауэр.").into()
                    }else{String::new()};
                    *shared.single.lock()=match list.as_slice() {
                        [candidate] if ip.is_none()=>Some((std::time::Instant::now(),candidate.clone())),
                        _=>None,
                    };
                    *shared.phase.lock()=Stage::Choose(list);
                    if ip.is_some(){return}
                }
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
        }));
    }
    pub fn sole_candidate(&self, candidate: &Candidate) -> bool {
        self.shared
            .single
            .lock()
            .as_ref()
            .is_some_and(|(seen, peer)| {
                seen.elapsed() < Duration::from_secs(5)
                    && peer.ip == candidate.ip
                    && peer.cert == candidate.cert
            })
    }
    pub fn connect(&mut self, candidate: Candidate) {
        self.connect_to(candidate, orbit_wire::discovery::DATA_PORT);
    }
    #[cfg(not(target_os = "android"))]
    pub fn loopback(&mut self, cert: Vec<u8>, port: u16) {
        self.connect_to(
            Candidate {
                ip: Ipv4Addr::LOCALHOST,
                name: "OrbitDesk / loopback".into(),
                cert,
            },
            port,
        );
    }
    pub fn retry(&mut self) {
        if let Some(ip) = self
            .last_peer
            .filter(|a| a.is_private() || a.is_link_local())
        {
            self.start_connection(ip, None, orbit_wire::discovery::DATA_PORT);
        } else {
            self.discover(None);
        }
    }
    fn connect_to(&mut self, candidate: Candidate, port: u16) {
        self.start_connection(candidate.ip, Some(candidate), port);
    }
    fn start_connection(&mut self, ip: Ipv4Addr, candidate: Option<Candidate>, port: u16) {
        // A manual connection stays manual. On retry of an automatically
        // discovered PC, do a new full scan before offering the short path.
        if let Some(peer) = &candidate {
            self.retry_discovery = self.sole_candidate(peer);
        }
        let can_scan = self.retry_discovery;
        self.clear();
        self.last_peer = Some(ip);
        *self.shared.phase.lock() = Stage::Dialing(ip);
        let s = self.shared.clone();
        let (tx, rx) = mpsc::channel(64);
        self.tx = Some(tx);
        let (motion, move_rx) = watch::channel(Motion::Idle);
        self.motion = Some(motion);
        let (cast, cast_rx) = mpsc::channel(1);
        self.cast = Some(cast);
        self.job = Some(self.runtime.spawn(async move {
            let result = async {
                let (target, single) = match candidate {
                    Some(peer) => (peer, can_scan),
                    // Use a fresh discovery response. Neither an address nor
                    // a prior session authorizes input or capture.
                    None => rediscover(ip, can_scan).await?,
                };
                run(target, port, single, s.clone(), rx, move_rx, cast_rx).await
            }
            .await;
            s.input.store(false, Ordering::Release);
            s.muted.store(true, Ordering::Relaxed);
            *s.phase.lock() = Stage::Error(match result {
                Ok(()) => tr("Sharing ended", "Показ завершён").into(),
                Err(e) => trf!("Disconnected • {e:#}", "Соединение прервано • {e:#}"),
            });
        }));
    }
    pub fn send(&mut self, msg: Client) {
        if matches!(msg, Client::Confirm | Client::ConfirmSteam) {
            let mut phase = self.shared.phase.lock();
            if !matches!(*phase, Stage::Confirm(_)) {
                return;
            }
            *phase = Stage::Waiting;
        }
        if let Some(tx) = &self.tx
            && tx.try_send(msg).is_err()
        {
            // Never drop a button-up while retaining the active session.
            self.fail(
                tr(
                    "Connection to PC lost. Reconnect to continue.",
                    "Пропала связь с ПК. Подключитесь снова.",
                )
                .into(),
            );
        }
    }
    pub fn input(&mut self, cmd: Input) {
        if self.shared.input.load(Ordering::Relaxed) {
            self.send(Client::Input(cmd))
        }
    }
    pub fn motion(&self, n: u32, p: Point) {
        if self.shared.input.load(Ordering::Relaxed)
            && let Some(tx) = &self.motion
        {
            tx.send_replace(Motion::Pointer(media::cursor(n, p)));
        }
    }
    pub fn switch(&mut self, pcvr: bool) -> bool {
        if !matches!(&*self.shared.phase.lock(),Stage::Live(s) if s.mode_epoch.is_some() && s.pcvr!=pcvr)
        {
            return false;
        }
        {
            let mut requested = self.shared.switching.lock();
            if requested.is_some() {
                return false;
            }
            *requested = Some(pcvr);
        }
        self.send(Client::Switch { pcvr });
        true
    }
    /// The render thread acknowledges only after retiring the old decoders.
    pub fn mode_ready(&mut self, manifest: &Session) {
        if let Some(epoch) = manifest.mode_epoch
            && epoch > 0
        {
            self.send(Client::ModeReady { epoch });
            if self.shared.muted.load(Ordering::Acquire) {
                self.send(Client::Pause(true));
            }
        }
    }
    pub fn tracking(&self, t: &orbit_pcvr::Tracking) {
        if self.shared.pcvr.load(Ordering::Acquire)
            && !self.shared.muted.load(Ordering::Acquire)
            && matches!(&*self.shared.phase.lock(),Stage::Live(s) if s.pcvr)
            && t.valid()
            && let Some(tx) = &self.motion
        {
            let n = self.shared.mode_epoch.load(Ordering::Acquire);
            let epoch = (n != 0).then_some(n);
            tx.send_replace(Motion::Pose {
                bytes: orbit_pcvr::scoped(t.encode(), epoch).into(),
                epoch,
                optical: t
                    .hands
                    .iter()
                    .any(|h| h.buttons & orbit_pcvr::buttons::OPTICAL != 0),
            });
        }
    }
    pub fn pause(&mut self, value: bool) {
        self.shared.muted.store(value, Ordering::Release);
        if value {
            if let Some(tx) = &self.motion {
                tx.send_replace(Motion::Idle);
            }
            self.input(Input::ReleaseAll);
            for h in &self.shared.haptic {
                h.lock().take();
            }
            for p in &self.shared.panels {
                p.lock().reset()
            }
        }
        *self.shared.sound.lock() = Jitter::default();
        self.send(Client::Pause(value))
    }
    pub fn cast(&self, frame: CastFrame) {
        if let Some(tx) = &self.cast {
            let _ = tx.try_send(frame);
        }
    }
    pub fn bitrate(&self, id: usize) -> f32 {
        self.shared.kbps[id].load(Ordering::Relaxed) as f32 / 1000.
    }
    pub fn can_cast(&self) -> bool {
        !self.shared.muted.load(Ordering::Relaxed)
            && self.cast.as_ref().is_some_and(|tx| tx.capacity() > 0)
    }
}
impl Drop for Network {
    fn drop(&mut self) {
        self.shutdown();
    }
}
fn match_retry(ip: Ipv4Addr, list: Vec<Candidate>) -> Option<(Candidate, bool)> {
    let single = list.len() == 1;
    list.into_iter()
        .find(|peer| peer.ip == ip)
        .map(|p| (p, single))
}
async fn rediscover(ip: Ipv4Addr, can_scan: bool) -> Result<(Candidate, bool)> {
    if can_scan && let Some(result) = match_retry(ip, scan(None).await?) {
        return Ok(result);
    }
    for delay in [0, 350, 700, 1100] {
        if delay != 0 {
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
        if let Some(peer) = scan(Some(ip)).await?.into_iter().find(|peer| peer.ip == ip) {
            return Ok((peer, false));
        }
    }
    bail!(tr(
        "No response. Open OrbitDesk on your PC.",
        "ПК не ответил. Откройте OrbitDesk на компьютере."
    ))
}

async fn run(
    candidate: Candidate,
    port: u16,
    single: bool,
    shared: Arc<Shared>,
    mut commands: mpsc::Receiver<Client>,
    motion: watch::Receiver<Motion>,
    cast: mpsc::Receiver<CastFrame>,
) -> Result<()> {
    let (_endpoint, conn, pending) = Pending::connect_discovered(&candidate, port, single).await?;
    shared.quick.store(pending.quick, Ordering::Release);
    shared.pcvr.store(pending.pcvr, Ordering::Release);
    shared.handoff.store(pending.handoff, Ordering::Release);
    *shared.phase.lock() = Stage::Confirm(pending.code.clone());
    let session = async {
        let steam = match commands.recv().await {
            Some(Client::Confirm) => false,
            Some(Client::ConfirmSteam) => true,
            _ => bail!(tr("Pairing canceled", "Сопряжение отменено")),
        };
        let (manifest, control) = pending.confirm_mode(steam).await?;
        if steam && !control.launch_game {
            *shared.notice.lock() = tr(
                "PC allows desktop only",
                "На ПК разрешён только рабочий стол",
            )
            .into();
        }
        Ok::<_, anyhow::Error>((manifest, control))
    };
    let (manifest, control) = tokio::select! {
        result=timeout(link::DECISION_TIME,session)=>result.map_err(|_|anyhow::anyhow!(tr("Approval timed out", "Истекло время подтверждения")))??,
        _=conn.closed()=>bail!(tr("PC ended pairing", "ПК завершил сопряжение")),
    };
    shared.panels_v2.store(control.panels_v2, Ordering::Relaxed);
    shared.cast_link.store(control.cast_link, Ordering::Release);
    if control.launch_game {
        // Keep the approved workspace as the return destination. No desktop
        // decoder or input is started while the VR swap is in flight.
        *shared.switching.lock() = Some(true);
    } else {
        shared.input.store(manifest.input, Ordering::Relaxed);
        *shared.phase.lock() = Stage::Live(manifest.clone());
    }
    stream(conn, shared, manifest, control, commands, motion, cast).await
}
/// Repeat progress at most twice, only when no newer frame has completed.
/// Pin the *same* read across retries because a header or body may already be
/// partly consumed. Recreating it could interpret payload as a length field.
async fn read_with_progress(
    c: &Connection,
    r: &mut quinn::RecvStream,
    s: &Shared,
    previous: Option<media::Receipt>,
) -> Result<media::Frame> {
    let read = media::frame(r);
    tokio::pin!(read);
    if let Some(mut receipt) = previous {
        for delay in [20, 12] {
            if let Ok(result) = timeout(Duration::from_millis(delay), &mut read).await {
                return result;
            }
            if s.muted.load(Ordering::Acquire) || !s.pcvr.load(Ordering::Acquire) {
                break;
            }
            let Some(need) = s.panels[receipt.panel as usize]
                .lock()
                .needs_key(receipt.generation)
            else {
                break;
            };
            receipt.need_key |= need;
            let _ = c.send_datagram(receipt.packet());
        }
    }
    read.await
}

pub(crate) async fn receive_feed(
    c: Connection,
    mut r: quinn::RecvStream,
    s: Arc<Shared>,
    count: usize,
) -> Result<()> {
    let (panel, generation) = match media::video_header(&mut r).await {
        Ok(header) => header,
        // Resets race with the very first write when a screen is hidden or
        // changes rate. Retire only that stream, never the control channel.
        Err(err)
            if matches!(
                err.downcast_ref::<quinn::ReadExactError>(),
                Some(
                    quinn::ReadExactError::ReadError(quinn::ReadError::Reset(_))
                        | quinn::ReadExactError::FinishedEarly(_)
                )
            ) =>
        {
            return Ok(());
        }
        Err(err) => return Err(err),
    };
    if generation >> orbit_wire::MODE_SHIFT != s.mode_epoch.load(Ordering::Acquire) {
        return Ok(());
    }
    ensure!(
        (panel as usize) < count,
        tr("Invalid screen number", "Неверный номер экрана")
    );
    let mut through = 0u32;
    let mut previous = None;
    while let Ok(f) = read_with_progress(&c, &mut r, &s, previous.take()).await {
        through = through.wrapping_add(1);
        if !s.muted.load(Ordering::Relaxed) {
            if s.pcvr.load(Ordering::Acquire) {
                ensure!(
                    orbit_pcvr::View::split(&f.data).is_some(),
                    tr("Invalid stereo frame", "Некорректный стереокадр")
                );
            }
            s.bytes[panel as usize].fetch_add(f.data.len() as u32, Ordering::Relaxed);
            let need_key = !s.submit(panel as usize, generation, f);
            let receipt = media::Receipt {
                panel,
                generation,
                through,
                need_key,
            };
            if need_key
                && s.panels[panel as usize]
                    .lock()
                    .needs_key(generation)
                    .is_none()
            {
                continue;
            }
            let _ = c.send_datagram(receipt.packet());
            if s.pcvr.load(Ordering::Acquire) {
                previous = Some(receipt);
            }
        }
    }
    // A reset is expected after a bitrate adaptation.
    Ok(())
}
async fn mirror(tx: Connection, mut rx: mpsc::Receiver<CastFrame>) -> Result<()> {
    let mut seq = 0u32;
    while let Some(frame) = rx.recv().await {
        let encoded = tokio::task::spawn_blocking(move || frame.jpeg()).await??;
        seq = seq.wrapping_add(1);
        let _ = timeout(
            Duration::from_millis(95),
            media::send_mirror(&tx, seq, &encoded),
        )
        .await;
    }
    Ok(())
}
async fn stream(
    c: Connection,
    shared: Arc<Shared>,
    mut manifest: Session,
    control: Control,
    rx: mpsc::Receiver<Client>,
    mut motion: watch::Receiver<Motion>,
    cast: mpsc::Receiver<CastFrame>,
) -> Result<()> {
    let mut tasks = JoinSet::new();
    let (tx, mut incoming) = mpsc::channel::<Server>(32);
    tasks.spawn(link::write_loop(control.send, rx));
    tasks.spawn(link::read_loop(control.recv, tx));
    if manifest.mirror {
        tasks.spawn(mirror(c.clone(), cast));
    }
    let original = manifest.clone();
    let mut feeds = JoinSet::new();
    let mut tick = tokio::time::interval(Duration::from_millis(500));
    let mut sample = std::time::Instant::now();
    // Keep an optical key pose recoverable if its datagram is lost. No
    // queued history: newer data wins and the host rejects duplicate seqs.
    let mut backup: Option<(tokio::time::Instant, Bytes)> = None;
    let retry = tokio::time::sleep(Duration::ZERO);
    tokio::pin!(retry);
    loop {
        tokio::select! {
            _=c.closed()=>return Ok(()),
            Some(result)=tasks.join_next()=>return result?,
            result=c.accept_uni()=>{
                let r=result?;
                ensure!(feeds.len()<16,tr("Too many streams", "Слишком много потоков"));
                feeds.spawn(receive_feed(c.clone(),r,shared.clone(),manifest.panels.len()));
            }
            Some(result)=feeds.join_next()=>{result??;}
            data=c.read_datagram()=>{
                let data=data?;
                if !shared.muted.load(Ordering::Acquire) {
                    if manifest.pcvr && let Some(h)=orbit_pcvr::in_epoch(&data,manifest.mode_epoch).and_then(orbit_pcvr::Haptic::decode){
                        *shared.haptic[h.hand as usize].lock()=Some(h);
                    }else if manifest.audio {shared.sound.lock().push(&data)}
                }
            }
            v=motion.changed()=>{
                v?;
                backup=None;
                let item=motion.borrow_and_update().clone();
                if shared.muted.load(Ordering::Acquire) || shared.switching.lock().is_some() {continue;}
                match item {
                    Motion::Pointer(bytes) if !manifest.pcvr && shared.input.load(Ordering::Acquire)=>{
                        let _=c.send_datagram(bytes);
                    }
                    Motion::Pose{bytes,epoch,optical} if manifest.pcvr && manifest.mode_epoch==epoch=>{
                        let sent_ok = c.send_datagram(bytes.clone()).is_ok();
                        if sent_ok && optical {
                            let sent=tokio::time::Instant::now();
                            retry.as_mut().reset(sent+Duration::from_millis(4));
                            backup=Some((sent,bytes));
                        }
                    }
                    _=>{}
                }
            }
            _=&mut retry, if backup.is_some()=>{
                // Allow timer jitter only while this is still the newest
                // sample, for less than two display periods at 72 Hz.
                if let Some((sent,data))=backup.take()
                    && sent.elapsed()<Duration::from_millis(27)
                    && !shared.muted.load(Ordering::Acquire)
                    && !motion.has_changed().unwrap_or(true)
                    && shared.switching.lock().is_none()
                    && c.datagram_send_buffer_space() >= 2*data.len()
                {
                    let _=c.send_datagram(data);
                }
            }
            _=tick.tick()=>{
                shared.rtt.store(c.rtt().as_millis() as u32,Ordering::Relaxed);
                let elapsed=sample.elapsed().as_secs_f32();
                if elapsed>=0.9{
                    for i in 0..manifest.panels.len(){
                        let bytes=shared.bytes[i].swap(0,Ordering::Relaxed);
                        shared.kbps[i].store((bytes as f32 *0.008/elapsed).round() as u32,Ordering::Relaxed);
                    }
                    sample=std::time::Instant::now();
                }
            }
            msg=incoming.recv()=>match msg{
                None=>return Ok(()),
                Some(Server::SuggestSteam) if manifest.mode_epoch.is_some() && !manifest.pcvr=>{
                    shared.offer.store(true,Ordering::Release);
                }
                Some(Server::Switched(next))=>{
                    backup=None;
                    shared.offer.store(false,Ordering::Release);
                    next.validate()?;
                    validate_switch(&original,&manifest,&next,shared.switching.lock().take())?;
                    feeds.shutdown().await;
                    for p in &shared.panels{*p.lock()=DecoderQueue::default();}
                    for b in &shared.bytes{b.store(0,Ordering::Relaxed);}
                    for kbps in &shared.kbps{kbps.store(0,Ordering::Relaxed);}
                    for h in &shared.haptic{h.lock().take();}
                    shared.mode_epoch.store(next.mode_epoch.unwrap_or(0),Ordering::Release);
                    shared.pcvr.store(next.pcvr,Ordering::Release);
                    shared.input.store(next.input,Ordering::Release);
                    *shared.sound.lock()=Jitter::default();
                    shared.notice.lock().clear();
                    manifest=next;
                    *shared.phase.lock()=Stage::Live(manifest.clone());
                }
                Some(Server::InputEnabled(allow)) if !manifest.pcvr=>shared.input.store(allow,Ordering::Relaxed),
                Some(Server::InputDeclined) if control.panels_v2 =>shared.declined.store(true,Ordering::Release),
                Some(Server::Interrupted{panel,through,issue}) if control.panels_v2 => {
                    ensure!((panel as usize)<manifest.panels.len(),tr("Unknown screen", "Неизвестный экран"));
                    shared.panels[panel as usize].lock().interrupt(through,issue);
                }
                Some(Server::Notice(text))=>*shared.notice.lock()=text.chars().take(160).collect(),
                Some(Server::End(reason))=>bail!("{reason}"),
                _=>bail!(tr("Unexpected PC command", "Неожиданная команда ПК")),
            }
        }
    }
}

fn validate_switch(
    original: &Session,
    previous: &Session,
    next: &Session,
    request: Option<bool>,
) -> Result<()> {
    let Some(n) = previous.mode_epoch else {
        bail!(tr(
            "Mode switching is disabled",
            "Смена режима не разрешена"
        ))
    };
    ensure!(
        next.mode_epoch == Some(n + 1)
            && previous.pcvr != next.pcvr
            && next.audio == original.audio,
        tr(
            "Invalid switch confirmation",
            "Неверное подтверждение перехода"
        )
    );
    if next.pcvr {
        ensure!(
            request == Some(true),
            tr(
                "PC VR was not approved in the headset",
                "Запуск PCVR не подтверждён в шлеме"
            )
        );
    } else {
        ensure!(
            !original.pcvr
                && original.panels == next.panels
                && original.desktops == next.desktops
                && original.mirror == next.mirror
                && original.input_prompt == next.input_prompt,
            tr("Screen selection changed", "Изменился набор экранов")
        );
    }
    Ok(())
}
