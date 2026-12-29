use orbit_wire::language::tr;
use orbit_wire::trf;
#[cfg(test)]
#[path = "server_tests.rs"]
pub(crate) mod tests;
use crate::{
    audio,
    video::{self, Meter, Plan},
    windows::{RemoteInput, Source, Viewport},
};
use anyhow::{Context, Result, bail, ensure};
use orbit_wire::{
    Client, Input, Sequence, Server, Session,
    discovery::{Announcer, DATA_PORT, Lan},
    link::{self, Pending},
    media,
};
use parking_lot::Mutex;
use quinn::Connection;
use std::{
    net::Ipv4Addr,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::JoinSet,
    time::timeout,
};
use zune_jpeg::{
    JpegDecoder,
    zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions},
};

#[derive(Clone)]
pub struct Share {
    pub pcvr: Option<u32>,
    pub game_rate: Option<u32>,
    pub game_video: crate::pcvr::VideoSettings,
    pub lan: Lan,
    pub name: String,
    pub plans: Vec<Plan>,
    pub reconnect: bool,
    pub audio: bool,
    pub mirror: bool,
    pub input: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    Starting,
    Listening,
    Reconnecting(Ipv4Addr, Instant),
    Verify(Ipv4Addr, String),
    Waiting(Ipv4Addr),
    Connected(Ipv4Addr),
    Stopped,
}
pub struct Status {
    pub phase: Phase,
    pub pcvr: bool,
    pub game_available: bool,
    pub allow_game: bool,
    pub changed_mode: bool,
    pub requested_mode: Option<bool>,
    pub video_override: Option<(u32, bool)>,
    pub emulate_touch: bool,
    pub last_vr: crate::pcvr::SessionReport,
    pub note: String,
    pub meters: Vec<Meter>,
    pub rtt_ms: f32,
    pub loss: f32,
    pub paused: bool,
    pub audio: bool,
    pub casting: bool,
    pub last_cast: Option<(Instant, egui::ColorImage)>,
    pub approval: Option<oneshot::Sender<bool>>,
    pub input_requested: bool,
    pub cast_requested: Option<Instant>,
    pub quick: bool,
    observers: orbit_wire::discovery::RecentPeers,
    last_cast_request: Option<Instant>,
    pub declined: bool,
    pub(crate) explicit_stop: bool,
}
impl Status {
    fn init(n: usize) -> Self {
        Self {
            phase: Phase::Starting,
            pcvr: false,
            game_available: false,
            allow_game: false,
            changed_mode: false,
            requested_mode: None,
            video_override: None,
            emulate_touch: false,
            last_vr: Default::default(),
            note: String::new(),
            meters: (0..n).map(|_| Meter::default()).collect(),
            rtt_ms: 0.,
            loss: 0.,
            paused: false,
            audio: false,
            casting: false,
            last_cast: None,
            approval: None,
            input_requested: false,
            cast_requested: None,
            quick: false,
            observers: Default::default(),
            last_cast_request: None,
            declined: false,
            explicit_stop: false,
        }
    }
    fn clear(&mut self) {
        self.last_vr.clear_live();
        self.approval = None;
        self.requested_mode = None;
        self.input_requested = false;
        self.cast_requested = None;
        self.quick = false;
        self.last_cast_request = None;
        self.declined = false;
        self.casting = false;
        self.last_cast = None;
        self.paused = false;
        self.audio = false;
    }
}
pub(crate) type Live = Arc<Mutex<Status>>;
pub struct Host {
    pub live: Live,
    quit: Option<oneshot::Sender<()>>,
    pub input: watch::Sender<bool>,
}
impl Host {
    #[cfg(test)]
    pub(crate) fn preview(phase: Phase) -> Self {
        let mut live = Status::init(3);
        live.phase = phase;
        live.input_requested = true;
        live.rtt_ms = 8.;
        live.audio = true;
        for (i, m) in live.meters.iter().enumerate() {
            let mut stats = m.lock();
            stats.encoder = "OpenH264".into();
            stats.kbps = if i == 0 { 12000 } else { 4000 };
            stats.target_fps = 30;
            stats.sent_fps = 30;
            stats.decoder_fps = 29;
            stats.backlog_ms = 5;
            if i == 1 {
                stats.issue = Some(orbit_wire::Interruption::Minimized);
            }
        }
        let (input, _) = watch::channel(false);
        Self {
            live: Arc::new(Mutex::new(live)),
            quit: None,
            input,
        }
    }
    pub fn start(runtime: &tokio::runtime::Handle, cfg: Share) -> Self {
        let pcvr = cfg.pcvr.is_some();
        let live = Arc::new(Mutex::new(Status::init(if pcvr {
            1
        } else {
            cfg.plans.len()
        })));
        live.lock().pcvr = pcvr;
        let (quit, stop) = oneshot::channel();
        let (input, _) = watch::channel(cfg.input);
        let grants = input.clone();
        let state = live.clone();
        runtime.spawn(async move {
            let result = tokio::select! {
                _=stop=>Ok(()),
                _=emergency_stop()=>Ok(()),
                r=serve(cfg,state.clone(),grants)=>r,
            };
            let mut s = state.lock();
            s.clear();
            s.phase = Phase::Stopped;
            if let Err(e) = result {
                s.note = format!("{e:#}")
            } else if s.note.is_empty() {
                s.note = tr("Sharing stopped", "Показ остановлен").into();
            }
        });
        Self {
            live,
            quit: Some(quit),
            input,
        }
    }
    pub fn shutdown(&mut self) {
        if let Some(tx) = self.quit.take() {
            let _ = tx.send(());
        }
    }
}
impl Drop for Host {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// Keep the emergency key responsive even if a minimized desktop window
// receives no redraw requests.
async fn emergency_stop() {
    let mut tick = tokio::time::interval(Duration::from_millis(40));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        if crate::windows::panic_key() {
            return;
        }
    }
}

async fn serve(cfg: Share, state: Live, input: watch::Sender<bool>) -> Result<()> {
    ensure!(
        if cfg.pcvr.is_some() {
            cfg.plans.is_empty() && !cfg.mirror && !cfg.input
        } else {
            !cfg.plans.is_empty() && cfg.plans.len() <= 3
        },
        tr(
            "Choose one to three screens",
            "Выберите от одного до трёх экранов"
        )
    );
    let (endpoint, cert) = link::listen((cfg.lan.ip, DATA_PORT).into())?;
    let discover = Announcer::bind(cfg.lan.clone(), &cfg.name, &cert).await?;
    state.lock().observers = discover.peers.clone();
    let accept = accept_clients(&cfg, state, input, &endpoint, |ip| cfg.lan.contains(ip));
    tokio::select! {r=discover.serve()=>r,r=accept=>r}
}

const RECOVERY: Duration = Duration::from_secs(45);

async fn accept_clients(
    cfg: &Share,
    state: Live,
    input: watch::Sender<bool>,
    endpoint: &quinn::Endpoint,
    allowed: impl Fn(Ipv4Addr) -> bool,
) -> Result<()> {
    let mut previous: Option<(Ipv4Addr, Instant)> = None;
    loop {
        state.lock().pcvr = cfg.pcvr.is_some();
        state.lock().phase = match previous {
            Some((ip, until)) => Phase::Reconnecting(ip, until),
            None => Phase::Listening,
        };
        let incoming = if let Some((_, until)) = previous {
            if Instant::now() >= until {
                state.lock().note = tr(
                    "Reconnection timed out",
                    "Время повторного подключения истекло",
                )
                .into();
                return Ok(());
            }
            match tokio::time::timeout_at(until.into(), endpoint.accept()).await {
                Ok(value) => value,
                Err(_) => {
                    state.lock().note = tr(
                        "Reconnection timed out",
                        "Время повторного подключения истекло",
                    )
                    .into();
                    return Ok(());
                }
            }
        } else {
            endpoint.accept().await
        }
        .context(tr("QUIC stopped", "QUIC остановлен"))?;
        let std::net::IpAddr::V4(ip) = incoming.remote_address().ip() else {
            incoming.refuse();
            continue;
        };
        if !allowed(ip) || previous.is_some_and(|(peer, _)| ip != peer) {
            incoming.refuse();
            continue;
        }
        if !incoming.remote_address_validated() {
            let _ = incoming.retry();
            continue;
        }
        let budget = previous.map_or(Duration::from_secs(6), |(_, until)| {
            until
                .saturating_duration_since(Instant::now())
                .min(Duration::from_secs(6))
        });
        let connection = match timeout(budget, incoming).await {
            Ok(Ok(c)) => c,
            _ => continue,
        };
        // Every attempt gets a new proof and both decisions, including
        // same-address reconnections. Reject all overlapping requests.
        let session = authorize(ip, cfg, &connection, state.clone(), input.subscribe());
        tokio::pin!(session);
        let result = loop {
            tokio::select! {
                r=&mut session=>break r,
                peer=endpoint.accept()=>if let Some(p)=peer{p.refuse()}else{break Ok(())},
            }
        };
        let lost = matches!(
            connection.close_reason(),
            Some(
                quinn::ConnectionError::TimedOut
                    | quinn::ConnectionError::ApplicationClosed(_)
                    | quinn::ConnectionError::ConnectionClosed(_)
                    | quinn::ConnectionError::Reset
            )
        );
        connection.close(0u8.into(), b"session ended");
        let mut s = state.lock();
        let was_live = matches!(s.phase, Phase::Connected(_));
        let intentional = std::mem::take(&mut s.explicit_stop);
        s.clear();
        s.note = match result {
            Err(e) => format!("{e:#}"),
            Ok(()) => tr("Headset disconnected", "Шлем отключён").into(),
        };
        if was_live {
            input.send_replace(false);
            if !cfg.reconnect || intentional || !lost {
                return Ok(());
            }
            s.note.clear();
            s.meters = (0..cfg.plans.len().max(1))
                .map(|_| Meter::default())
                .collect();
            s.loss = 0.;
            s.rtt_ms = 0.;
            previous = Some((ip, Instant::now() + RECOVERY));
        } else if previous.is_some() && matches!(s.phase, Phase::Verify(..) | Phase::Waiting(_)) {
            // An explicit rejection during recovery closes the listener.
            return Ok(());
        }
    }
}
async fn authorize(
    ip: Ipv4Addr,
    cfg: &Share,
    c: &Connection,
    state: Live,
    rx: watch::Receiver<bool>,
) -> Result<()> {
    let one_headset = state.lock().observers.only(ip);
    let request =
        Pending::host_discovered(c, cfg.pcvr.is_some(), cfg.game_rate.is_some(), one_headset)
            .await?;
    // Negotiate for this connection only. A handoff or a live slider change
    // must keep the same decoder limit, including on an older APK.
    let mut negotiated = cfg.clone();
    negotiated.game_video.legacy_decoder = !request.high_rate;
    let profile = negotiated.game_video;
    negotiated.pcvr = negotiated.pcvr.map(|r| profile.limit(r));
    negotiated.game_rate = negotiated.game_rate.map(|r| profile.limit(r));
    let cfg = &negotiated;
    let (tx, decision) = oneshot::channel();
    {
        let mut s = state.lock();
        s.quick = request.quick;
        s.phase = Phase::Verify(ip, request.code.clone());
        s.game_available = request.handoff;
        s.allow_game = s.game_available;
        s.approval = Some(tx);
        s.note.clear();
    }
    let mut manifest = if let Some(rate) = cfg.pcvr {
        crate::pcvr::manifest(rate, cfg.audio)
    } else {
        Session {
            mode_epoch: None,
            pcvr: false,
            input_prompt: true,
            desktops: cfg.plans.iter().any(|p| p.source.is_monitor()),
            panels: cfg.plans.iter().map(|p| p.panel.clone()).collect(),
            input: *rx.borrow(),
            audio: cfg.audio,
            mirror: cfg.mirror,
        }
    };
    let handshake = async {
        ensure!(
            decision.await.unwrap_or(false),
            tr("Request declined", "Запрос отклонён")
        );
        {
            let mut s = state.lock();
            s.phase = Phase::Waiting(ip);
            if !manifest.pcvr {
                manifest.input = *rx.borrow();
            }
            if s.game_available && s.allow_game {
                manifest.mode_epoch = Some(0);
            }
        }
        request.approve(&manifest).await
    };
    let control = tokio::select! {
        _=c.closed()=>return Ok(()),
        result=timeout(link::DECISION_TIME,handshake)=>result.context(tr("Code check timed out", "Время сверки истекло"))??,
    };
    // Each feed independently parks a minimized window, waits for resize,
    // or permanently retires a closed handle. No client chooses new sources.
    {
        let mut s = state.lock();
        s.phase = Phase::Connected(ip);
        s.audio = cfg.audio;
    }
    let (to_peer, out) = mpsc::channel::<Server>(32);
    let (tx, requests) = mpsc::channel::<Client>(64);
    let mut io = JoinSet::new();
    io.spawn(link::write_loop(control.send, out));
    io.spawn(link::read_loop(control.recv, tx));
    let mut pipe = Pipe {
        to_peer,
        requests,
        panels_v2: control.panels_v2,
        epoch: manifest.mode_epoch,
        switch: control.launch_game,
    };
    let modes = modes(c, cfg, state.clone(), rx, &mut pipe, manifest);
    tokio::select! {
        result=modes=>result,
        Some(result)=io.join_next()=>result?,
        _=c.closed()=>Ok(()),
    }
}

/// The paired control stream lives for the connection. Each mode owns its
/// short-lived capture, input, audio and encoding tasks. Dropping a mode
/// cancels them before the other mode can see the same connection.
pub(crate) struct Pipe {
    pub to_peer: mpsc::Sender<Server>,
    pub requests: mpsc::Receiver<Client>,
    panels_v2: bool,
    pub epoch: Option<u32>,
    pub switch: bool,
}
impl Pipe {
    async fn switch_to(&mut self, mut next: Session) -> Result<()> {
        let n = self.epoch.context(tr(
            "Mode switching is disabled",
            "Переход между режимами не разрешён",
        ))? + 1;
        next.mode_epoch = Some(n);
        next.validate()?;
        let target = next.pcvr;
        self.to_peer.send(Server::Switched(next)).await?;
        timeout(Duration::from_secs(8), async {
            while let Some(m) = self.requests.recv().await {
                match m {
                    Client::ModeReady { epoch } if epoch == n => return Ok(()),
                    Client::Goodbye => bail!(tr("Headset disconnected", "Шлем отключён")),
                    Client::Switch { pcvr } if pcvr == target => (),
                    Client::Switch { .. } | Client::ModeReady { .. } => {
                        bail!(tr("Invalid mode switch", "Неверная смена режима"))
                    }
                    _ => (), // in-flight reports and input from the retired mode
                }
            }
            bail!(tr("Control channel closed", "Управляющий канал закрыт"))
        })
        .await
        .context(tr(
            "Headset did not confirm the mode switch",
            "Шлем не подтвердил смену режима",
        ))??;
        self.epoch = Some(n);
        self.switch = false;
        Ok(())
    }
}
async fn modes(
    c: &Connection,
    cfg: &Share,
    state: Live,
    grants: watch::Receiver<bool>,
    pipe: &mut Pipe,
    initial: Session,
) -> Result<()> {
    let mut gaming = initial.pcvr;
    loop {
        // A user choosing SteamVR during pairing gets no desktop video,
        // audio, or input until explicitly returning to that workspace.
        let result = if pipe.switch {
            Ok(())
        } else if gaming {
            let rate = cfg
                .pcvr
                .or(cfg.game_rate)
                .context(tr("PC VR unavailable", "PCVR недоступен"))?;
            crate::pcvr::session(c, rate, cfg.game_video, cfg.audio, state.clone(), pipe).await
        } else {
            stream(c, cfg, state.clone(), pipe, grants.clone()).await
        };
        let reason = match result {
            Ok(()) if pipe.switch => None,
            Ok(()) => return Ok(()),
            Err(e) if gaming && pipe.epoch.is_some() && c.close_reason().is_none() => Some(trf!(
                "Returning to screens • {e:#}",
                "Возврат к экранам • {e:#}"
            )),
            Err(e) => {
                let _ = pipe.to_peer.try_send(Server::End(format!("{e:#}")));
                let _ = timeout(Duration::from_millis(190), c.closed()).await;
                return Err(e);
            }
        };
        gaming = !gaming;
        let next = if gaming {
            crate::pcvr::manifest(
                cfg.game_rate
                    .context(tr("PC VR access denied", "Нет разрешения на PCVR"))?,
                cfg.audio,
            )
        } else {
            let mut s = initial.clone();
            s.input = *grants.borrow();
            s
        };
        let count = next.panels.len();
        pipe.switch_to(next).await?;
        {
            let mut s = state.lock();
            s.clear();
            s.pcvr = gaming;
            s.audio = cfg.audio;
            s.note.clear();
            s.meters = (0..count).map(|_| Meter::default()).collect();
            s.changed_mode = true;
        }
        if let Some(reason) = reason {
            state.lock().note = reason.clone();
            let _ = pipe.to_peer.try_send(Server::Notice(reason));
        }
    }
}
fn decode_mirror(bytes: &[u8]) -> Result<egui::ColorImage> {
    let options = DecoderOptions::default()
        .set_max_width(orbit_wire::MAX_MIRROR_WIDTH as usize)
        .set_max_height(orbit_wire::MAX_MIRROR_HEIGHT as usize)
        .jpeg_set_max_scans(4)
        .jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    decoder
        .decode_headers()
        .map_err(|_| anyhow::anyhow!(tr("Invalid JPEG", "Некорректный JPEG")))?;
    let info = decoder
        .info()
        .context(tr("Missing JPEG dimensions", "Нет размера JPEG"))?;
    let (w, h) = (info.width as usize, info.height as usize);
    ensure!(
        (1..=1280).contains(&w) && (1..=960).contains(&h),
        tr("Invalid stream size", "Недопустимый размер трансляции")
    );
    let rgb = decoder
        .decode()
        .map_err(|_| anyhow::anyhow!(tr("Could not read frame", "Невозможно прочитать кадр")))?;
    ensure!(
        rgb.len() == w * h * 3,
        tr("Invalid mirror format", "Некорректный формат зеркала")
    );
    Ok(egui::ColorImage::from_rgb([w, h], &rgb))
}
async fn receive_mirror(c: Connection, live: Live) -> Result<()> {
    let mut seq = Sequence::default();
    let mut last = None::<Instant>;
    loop {
        let mut stream = c.accept_uni().await?;
        if !live.lock().casting || last.is_some_and(|t| t.elapsed() < Duration::from_millis(32)) {
            let _ = stream.stop(2u8.into());
            continue;
        }
        let Ok(Ok((n, jpg))) =
            timeout(Duration::from_millis(250), media::read_mirror(stream)).await
        else {
            continue;
        };
        if !seq.take(n) {
            continue;
        }
        last = Some(Instant::now());
        let img = tokio::task::spawn_blocking(move || decode_mirror(&jpg)).await??;
        let mut s = live.lock();
        if s.casting && !s.paused {
            s.last_cast = Some((Instant::now(), img));
        }
    }
}

struct Limit {
    start: Instant,
    count: u32,
}
impl Limit {
    fn admit(&mut self) -> bool {
        if self.start.elapsed() >= Duration::from_secs(1) {
            self.count = 0;
            self.start = Instant::now()
        }
        self.count += 1;
        self.count <= 180
    }
}

async fn stream(
    c: &Connection,
    cfg: &Share,
    state: Live,
    control: &mut Pipe,
    mut enabled: watch::Receiver<bool>,
) -> Result<()> {
    let to_peer = control.to_peer.clone();
    let requests = &mut control.requests;
    let (pause, paused) = watch::channel(false);
    let mut tasks = JoinSet::new();
    let mut sources: Vec<Source> = cfg.plans.iter().map(|p| p.source.clone()).collect();
    let meters = state.lock().meters.clone();
    let mut receipts = Vec::new();
    let mut policies = Vec::new();
    let (feed_tx, mut feeds) = mpsc::channel::<video::Change>(24);
    let mut terminal = [false; 3];
    let mut desired = (7u8, orbit_wire::Quality::Native);
    let mut view_tick = tokio::time::interval(Duration::from_millis(220));
    view_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    for (plan, meter) in cfg.plans.iter().zip(&meters) {
        let (ack, rx) = watch::channel(crate::flow::Progress::default());
        receipts.push(ack);
        let (policy, view) = watch::channel(video::Policy::default());
        policies.push(policy);
        let mut plan = plan.clone();
        plan.mode_epoch = control.epoch;
        tasks.spawn(video::run(
            c.clone(),
            plan,
            meter.clone(),
            paused.clone(),
            rx,
            view,
            feed_tx.clone(),
        ));
    }
    if cfg.audio {
        let (connection, live, paused, msg) =
            (c.clone(), state.clone(), paused.clone(), to_peer.clone());
        tasks.spawn(async move {
            if let Err(e) = audio::stream(connection, paused).await {
                let reason = trf!("Audio unavailable • {e}", "Звук недоступен: {e}");
                {
                    let mut s = live.lock();
                    s.audio = false;
                    s.note = reason.clone();
                }
                let _ = msg.try_send(Server::Notice(reason));
            }
            std::future::pending::<Result<()>>().await
        });
    }
    if cfg.mirror {
        tasks.spawn(receive_mirror(c.clone(), state.clone()));
    }
    let mut input = RemoteInput::default();
    for id in 0..sources.len() {
        input.route(id, None);
    }
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut limit = Limit {
        start: Instant::now(),
        count: 0,
    };
    let mut moving = Limit {
        start: Instant::now(),
        count: 0,
    };
    let mut totals = (0, 0);
    loop {
        tokio::select! {
            _=c.closed()=>return Ok(()),
            Some(r)=tasks.join_next()=>return r?,
            Some(change)=feeds.recv()=>{
                let id=change.panel as usize;
                match change.state {
                    Ok(area)=>{
                        sources[id].area=area;
                        let p=&cfg.plans[id].panel;
                        input.route(id,Some(Viewport::new(area,p.width.into(),p.height.into())));
                    }
                    Err(issue)=>{
                        input.route(id,None);
                        if control.panels_v2 {
                            to_peer.try_send(Server::Interrupted{panel:change.panel,through:change.through,issue})?;
                        }else if issue!=orbit_wire::Interruption::Standby{
                            to_peer.try_send(Server::Notice(trf!("Screen {} • {}", "Экран {} • {}",id+1,issue.title())))?;
                        }
                        terminal[id]=issue.terminal();
                        if terminal[..sources.len()].iter().all(|v|*v){
                            input.release();
                            state.lock().explicit_stop=true;
                            let reason=tr("No sources available. Choose new windows on the PC.", "Нет доступных источников. Выберите новые окна на ПК.");
                            let _=to_peer.try_send(Server::End(reason.into()));
                            let _=timeout(Duration::from_millis(200),c.closed()).await;
                            bail!("{reason}");
                        }
                    }
                }
            }
            _=view_tick.tick()=>{
                for (id,policy) in policies.iter().enumerate(){
                    let new=video::Policy{shown:desired.0 & (1<<id)!=0,quality:desired.1};
                    policy.send_if_modified(|old|{let diff=*old!=new;*old=new;diff});
                }
            }
            change=enabled.changed()=>{
                change?;input.release();
                state.lock().input_requested=false;
                to_peer.try_send(Server::InputEnabled(*enabled.borrow_and_update()))?;
            }
            _=tick.tick()=>{
                let net=c.stats().path; let mut s=state.lock();
                s.rtt_ms=c.rtt().as_secs_f32()*1000.;
                s.loss=net.lost_packets.saturating_sub(totals.0) as f32 *100./net.sent_packets.saturating_sub(totals.1).max(1) as f32;
                totals=(net.lost_packets,net.sent_packets);
                if control.epoch.is_some() && s.requested_mode.take()==Some(true){
                    to_peer.try_send(Server::SuggestSteam)?;
                }
                if std::mem::take(&mut s.declined) && control.panels_v2 {to_peer.try_send(Server::InputDeclined)?;}
                if s.last_cast.as_ref().is_some_and(|(t,_)|t.elapsed()>Duration::from_secs(2)){s.last_cast=None}
            }
            data=c.read_datagram()=>{
                let data=data?;
                if let Some(ack)=media::Receipt::parse(&data) && let Some(tx)=receipts.get(ack.panel as usize){
                    tx.send_replace(ack.into());
                }else if let Some((seq,point))=media::parse_cursor(&data) && *enabled.borrow() && !*paused.borrow() && moving.admit() {
                    input.motion(&sources,seq,point);
                }
            }
            message=requests.recv()=>{
                let Some(message)=message else{return Ok(())};
                ensure!(limit.admit(),tr("Too many headset commands", "Слишком много команд от шлема"));
                match message{
                    Client::Goodbye=>{state.lock().explicit_stop=true;return Ok(());},
                    Client::Switch{pcvr:true} if control.epoch.is_some() && cfg.game_rate.is_some()=>{
                        input.release();
                        control.switch=true;
                        return Ok(());
                    }
                    Client::View{visible,quality} if control.panels_v2=>{
                        let mask=(1u8<<sources.len())-1;
                        ensure!(visible!=0 && visible & !mask==0,tr("Invalid screen mask", "Неверная маска экранов"));
                        desired=(visible,quality);
                    }
                    Client::OpenCast=>{
                        // Only the authorized desktop session can open a panel.
                        // No network-provided address, path or capture settings.
                        let mut s=state.lock();
                        if !*paused.borrow() && !s.pcvr && matches!(s.phase, Phase::Connected(_))
                            && s.last_cast_request.is_none_or(|t|t.elapsed()>=Duration::from_secs(2)) {
                            let now=Instant::now();
                            s.cast_requested=Some(now);
                            s.last_cast_request=Some(now);
                        }
                    }
                    Client::RequestInput=>{
                        if !*enabled.borrow() && !*paused.borrow(){state.lock().input_requested=true;}
                    }
                    Client::Pause(on)=>{
                        input.release();
                        pause.send_if_modified(|p|{let old=*p;*p=on;old!=on});
                        let mut s=state.lock();s.paused=on;s.last_cast=None;
                    }
                    Client::Input(Input::ReleaseAll)=>input.release(),
                    Client::Input(Input::Edit(_)) if !control.panels_v2=>(),
                    Client::Input(cmd) if *enabled.borrow() && !*paused.borrow()=>input.apply(&sources,cmd),
                    Client::Input(_)=>(),
                    Client::Mirror(on)=>{
                        let mut s=state.lock();s.casting=on && cfg.mirror;s.last_cast=None;
                    }
                    Client::Report{panel,fps,backlog_ms,drops,received_kbps}=>{
                        if let Some(m)=meters.get(panel as usize){let mut m=m.lock();m.decoder_fps=fps;m.backlog_ms=backlog_ms;m.drops=drops;m.received_kbps=received_kbps;}
                    }
                    _=>bail!(tr("Invalid command sequence", "Неверная последовательность команд")),
                }
            }
        }
    }
}
