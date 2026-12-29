//! There can be only one request per generation. A late permission result,
//! stale notification or old encoder callback can never start a new session.
use anyhow::{Context, Result, bail, ensure};
use orbit_wire::language::tr;
use orbit_wire::{
    cast::{self, Format, Kind, Packet, Request},
    discovery::Lan,
    monitor, voice,
};
use parking_lot::Mutex;
use std::{
    net::{Ipv4Addr, SocketAddr},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    sync::{mpsc, oneshot},
    time::timeout,
};

#[derive(Default)]
pub(crate) struct Session {
    pub id: i64,
    phase: Phase,
    local: String,
    peer: String,
    code: String,
    message: String,
    stop: Option<oneshot::Sender<()>>,
    permit: Option<oneshot::Sender<Format>>,
    video: Option<mpsc::Sender<Queued>>,
    audio: Option<mpsc::Sender<Queued>>,
    needs_idr: bool,
    frames: u64,
    skipped: u64,
    monitor: Option<monitor::Buffer>,
    listen_only: bool,
    quick: bool,
    voice_capable: bool,
    microphone: bool,
    voice_seq: u32,
    uplink: Option<quinn::Connection>,
}
#[derive(Default, Debug, PartialEq, Clone, Copy)]
enum Phase {
    #[default]
    Idle,
    Waiting,
    Pair,
    Consent,
    Live,
    Ended,
}
#[derive(Debug)]
struct Queued {
    packet: Packet,
    queued: Instant,
}
type Shared = Arc<Mutex<Session>>;
impl Session {
    pub fn status(&self) -> String {
        let phase = match self.phase {
            Phase::Idle => "idle",
            Phase::Waiting => "waiting",
            Phase::Pair => "pair",
            Phase::Consent => "consent",
            Phase::Live => "live",
            Phase::Ended => "ended",
        };
        serde_json::json!({"id":self.id,"phase":phase,"local":self.local,"peer":self.peer,"code":self.code,
        "quick":self.quick,"voiceCapable":self.voice_capable,"mic":self.microphone,
        "message":self.message,"frames":self.frames,"skipped":self.skipped,"listenOnly":self.listen_only,"pc":self.monitor.as_ref().map(|m|m.state(Instant::now()) as u8),"pcBlocks":self.monitor.as_ref().map_or(0,|m|m.received),"pcLosses":self.monitor.as_ref().map_or(0,|m|m.losses)}).to_string()
    }
    fn active(&self, id: i64) -> bool {
        self.id == id && self.stop.is_some()
    }
    pub fn end(&mut self, id: i64, message: String) {
        if !self.active(id) {
            return;
        }
        self.stop.take();
        self.permit.take();
        self.video.take();
        self.audio.take();
        self.code.clear();
        self.monitor = None;
        self.uplink = None;
        self.microphone = false;
        self.voice_capable = false;
        self.quick = false;
        self.listen_only = false;
        self.phase = Phase::Ended;
        self.message = message;
    }
    pub fn approved(&mut self, id: i64, code: &str) -> bool {
        if self.active(id) && self.phase == Phase::Pair && code == self.code && !code.is_empty() {
            self.phase = Phase::Consent;
            self.code.clear();
            true
        } else {
            false
        }
    }
    pub fn begin(&mut self, id: i64, format: Format) -> bool {
        if !self.active(id) || self.phase != Phase::Consent || format.validate().is_err() {
            return false;
        }
        if format.mic && (!self.voice_capable || self.uplink.is_none()) {
            return false;
        }
        if self.permit.take().is_some_and(|p| p.send(format).is_ok()) {
            self.phase = Phase::Live;
            self.listen_only = format.listen_only();
            self.microphone = format.mic;
            if !self.microphone {
                self.uplink = None;
            }
            self.monitor = format.pc_sound.then(monitor::Buffer::default);
            if self.listen_only {
                self.video.take();
            }
            self.needs_idr = true;
            if !format.audio {
                self.audio.take();
            }
            true
        } else {
            false
        }
    }
    pub fn live(&self, id: i64) -> bool {
        self.active(id) && self.phase == Phase::Live
    }
    pub fn send_voice(&mut self, id: i64, state: voice::State, data: &[u8]) -> bool {
        if !self.live(id) || !self.microphone {
            return false;
        }
        let Some(link) = &self.uplink else {
            return false;
        };
        let Some(packet) = state.encode(self.voice_seq, data) else {
            return false;
        };
        self.voice_seq = self.voice_seq.wrapping_add(1);
        link.send_datagram(packet).is_ok()
    }
    pub fn note(&mut self, id: i64, tag: u8) {
        if self.live(id)
            && let Some(m) = &mut self.monitor
            && let Some(p) = monitor::Playout::from_code(tag)
        {
            m.note(p, Instant::now());
        }
    }
    pub fn render(&mut self, id: i64, buf: &mut [u8; monitor::PCM]) -> i32 {
        if !self.live(id) {
            return -1;
        }
        if let Some(m) = &mut self.monitor {
            let now = Instant::now();
            return if m.pull(now, buf) {
                monitor::PCM as i32
            } else if m.state(now) == monitor::State::Enabled {
                0
            } else {
                -2
            };
        }
        -1
    }
    // 0 = stale session, 1 = continue, 2 = request IDR. Never block MediaCodec
    // callbacks behind network I/O, or send deltas after a dropped picture.
    pub fn push(&mut self, id: i64, kind: Kind, key: bool, packet: Packet) -> i32 {
        if !self.live(id) || self.listen_only {
            return 0;
        }
        if kind.check(packet.data.len()).is_err() {
            if kind == Kind::Video {
                self.needs_idr = true;
                self.skipped += 1;
                return 2;
            }
            return 1;
        }
        let item = Queued {
            packet,
            queued: Instant::now(),
        };
        if kind == Kind::Audio {
            if let Some(tx) = &self.audio {
                let _ = tx.try_send(item);
            }
            return 1;
        }
        if self.needs_idr && !key {
            self.skipped += 1;
            return 2;
        }
        if self
            .video
            .as_ref()
            .is_some_and(|tx| tx.try_send(item).is_ok())
        {
            self.needs_idr = false;
            self.frames += 1;
            1
        } else {
            self.needs_idr = true;
            self.skipped += 1;
            2
        }
    }
}

pub fn listen(state: Shared, ip: Ipv4Addr, bits: u32) -> Result<i64> {
    ensure!(
        (8..=30).contains(&bits) && (ip.is_private() || ip.is_link_local()),
        tr(
            "Connect to a home Wi-Fi network with an IPv4 address",
            "Нужна домашняя сеть Wi-Fi с адресом IPv4"
        )
    );
    let lan = Lan {
        name: "Wi-Fi".into(),
        ip,
        mask: Ipv4Addr::from(!0u32 << (32 - bits)),
    };
    let (stop, cancel) = oneshot::channel();
    let mut s = state.lock();
    ensure!(
        s.stop.is_none(),
        tr("Sharing is already active", "Показ уже запущен")
    );
    let id =
        s.id.checked_add(1)
            .context(tr("Too many sessions", "Слишком много запусков"))?;
    *s = Session {
        id,
        phase: Phase::Waiting,
        stop: Some(stop),
        local: ip.to_string(),
        ..Session::default()
    };
    drop(s);
    tokio::spawn(async move {
        let result = tokio::select! {
            biased;
            _=cancel=>return,
            r=serve(state.clone(),id,lan)=>r,
        };
        let reason = match result {
            Ok(()) => tr("The PC ended the session", "ПК завершил сеанс").to_owned(),
            Err(e) => e.to_string(),
        };
        state.lock().end(id, reason);
    });
    Ok(id)
}

async fn serve(state: Shared, id: i64, lan: Lan) -> Result<()> {
    let (server, cert) = cast::listen(lan.ip).context(tr(
        "Cannot access Wi-Fi. Check your network and try again.",
        "Не удалось открыть Wi-Fi. Проверьте сеть и повторите.",
    ))?;
    let announcer = cast::announce(lan.clone(), &cert).await.context(tr(
        "Could not start discovery. Try again in a second.",
        "Не удалось запустить поиск. Повторите через секунду.",
    ))?;
    let (client, request, peer) = tokio::select! {
        r=announcer.serve()=>{r?;bail!(tr("Discovery ended", "Поиск завершён"))},
        r=async {
            loop {
                let hello=server.accept().await.context(tr("Server stopped", "Сервер остановлен"))?;
                let SocketAddr::V4(peer)=hello.remote_address() else {hello.refuse();continue};
                if !lan.contains(*peer.ip()){hello.refuse();continue;}
                let Ok(Ok(client))=timeout(Duration::from_secs(5),hello).await else {continue};
                if let Ok(request)=Request::read_observed(&client,announcer.peers.only(*peer.ip())).await {break Ok::<_,anyhow::Error>((client,request,*peer.ip()))}
                client.close(1u8.into(),b"invalid request");
            }
        }=>r?,
    };
    drop(announcer);
    server.set_server_config(None);
    let (permit, ok) = oneshot::channel();
    let (v, video) = mpsc::channel(3);
    let (a, audio) = mpsc::channel(8);
    {
        let mut s = state.lock();
        ensure!(s.active(id), tr("Session canceled", "Сеанс отменён"));
        s.code = request.code.clone();
        s.quick = request.quick;
        s.voice_capable = request.voice_capable;
        if s.voice_capable {
            s.uplink = Some(client.clone());
        }
        s.peer = peer.to_string();
        s.phase = Phase::Pair;
        s.permit = Some(permit);
        s.video = Some(v);
        s.audio = Some(a);
    }
    let format = tokio::select! {
        _=client.closed()=>return Ok(()),
        r=timeout(cast::DECIDE,ok)=>r.context(tr("Approval timed out", "Время подтверждения истекло"))?.context(tr("Cancel", "Отмена"))?,
    };
    request
        .start(format)
        .await
        .context(tr("PC disconnected", "ПК отключился"))?;
    tokio::select! {
        _=client.closed()=>Ok(()),
        r=receive_audio(&client,&state,id),if format.pc_sound=>r,
        r=send(&client,Kind::Video,video),if !format.listen_only()=>r.context(tr("Video channel closed", "Видеоканал закрыт")),
        r=send(&client,Kind::Audio,audio),if format.audio=>r.context(tr("Audio channel closed", "Аудиоканал закрыт")),
    }
}
async fn receive_audio(client: &quinn::Connection, state: &Shared, id: i64) -> Result<()> {
    let mut last = None;
    while let Ok(packet) = client.read_datagram().await {
        let mut s = state.lock();
        if !s.live(id) {
            break;
        }
        if let Some(m) = &mut s.monitor {
            let now = Instant::now();
            if m.insert(packet, now)
                && last
                    .is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_millis(350))
                && let Some(reply) = m.reply(now)
            {
                last = Some(now);
                let _ = client.send_datagram(reply);
            }
        }
    }
    Ok(())
}
async fn send(
    client: &quinn::Connection,
    kind: Kind,
    mut rx: mpsc::Receiver<Queued>,
) -> Result<()> {
    let mut tx = kind.open(client).await?;
    while let Some(item) = rx.recv().await {
        if kind == Kind::Audio && item.queued.elapsed() > Duration::from_millis(150) {
            continue;
        }
        kind.write(&mut tx, &item.packet).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn packet() -> Packet {
        Packet {
            pts: 3600,
            data: vec![0; 80],
        }
    }
    #[test]
    fn only_the_current_consent_can_unlock_the_encoder() {
        let (stop, _) = oneshot::channel();
        let (permit, mut gate) = oneshot::channel();
        let (v, mut rx) = mpsc::channel(1);
        let mut s = Session {
            id: 7,
            phase: Phase::Pair,
            code: "1234 5678".into(),
            stop: Some(stop),
            permit: Some(permit),
            video: Some(v),
            ..Session::default()
        };
        let f = Format {
            width: 1280,
            height: 720,
            fps: 30,
            audio: false,
            pc_sound: false,
            mic: false,
        };
        assert_eq!(s.push(7, Kind::Video, true, packet()), 0);
        assert!(!s.begin(7, f));
        assert!(!s.approved(6, "1234 5678"));
        assert!(!s.approved(7, "0000 0000"));
        assert!(s.approved(7, "1234 5678"));
        assert!(!s.status().contains("1234"));
        assert!(!s.begin(6, f));
        assert!(s.begin(7, f));
        assert_eq!(gate.try_recv(), Ok(f));
        assert!(!s.begin(7, f));
        assert_eq!(s.push(7, Kind::Video, false, packet()), 2);
        assert_eq!(s.push(7, Kind::Video, true, packet()), 1);
        assert_eq!(s.push(7, Kind::Video, false, packet()), 2);
        rx.try_recv().unwrap();
        assert_eq!(s.push(7, Kind::Video, false, packet()), 2);
        assert_eq!(s.push(7, Kind::Video, true, packet()), 1);
        s.end(6, "late".into());
        assert!(s.live(7));
        s.end(7, "done".into());
        assert!(!s.live(7));
        assert_eq!(s.push(7, Kind::Audio, false, packet()), 0);
    }
    #[test]
    fn listening_consumes_only_opted_in_data_and_never_queues_capture() {
        let (stop, _) = oneshot::channel();
        let (permit, mut gate) = oneshot::channel();
        let mut s = Session {
            id: 8,
            code: "123".into(),
            phase: Phase::Pair,
            stop: Some(stop),
            permit: Some(permit),
            ..Session::default()
        };
        let f = Format {
            width: 0,
            height: 0,
            fps: 0,
            audio: false,
            pc_sound: true,
            mic: false,
        };
        let mut buf = [0; monitor::PCM];
        assert_eq!(s.render(8, &mut buf), -1);
        assert!(!s.begin(8, f));
        assert!(s.approved(8, "123"));
        assert!(!s.begin(8, Format { audio: true, ..f }));
        assert!(!s.begin(8, Format { mic: true, ..f }));
        assert!(s.begin(8, f));
        assert!(!s.send_voice(8, voice::State::Speech, &[0; voice::PCM]));
        assert_eq!(gate.try_recv(), Ok(f));
        assert_eq!(s.push(8, Kind::Audio, false, packet()), 0);
        assert_eq!(s.push(8, Kind::Video, true, packet()), 0);
        assert_eq!(s.render(8, &mut buf), -2);
        for n in 0..6 {
            assert!(
                s.monitor
                    .as_mut()
                    .unwrap()
                    .insert(monitor::block(1, n, &[98; monitor::PCM]), Instant::now())
            );
        }
        assert_eq!(s.render(7, &mut buf), -1);
        assert_eq!(s.render(8, &mut buf), monitor::PCM as i32);
        assert_eq!(buf, [98; monitor::PCM]);
        s.note(8, 1);
        assert!(s.monitor.as_ref().unwrap().reply(Instant::now()).is_some());
        s.end(8, "end".into());
        assert_eq!(s.render(8, &mut buf), -1);
    }
    #[tokio::test]
    async fn cancel_and_reject_non_lan() {
        let state = Shared::default();
        for (ip, prefix) in [("8.8.8.8", 24), ("192.168.1.1", 0), ("192.168.1.1", 32)] {
            assert!(listen(state.clone(), ip.parse().unwrap(), prefix).is_err());
        }
        let id = listen(state.clone(), "192.168.1.1".parse().unwrap(), 24).unwrap();
        assert!(listen(state.clone(), "192.168.1.1".parse().unwrap(), 24).is_err());
        state.lock().end(id, "done".into());
        tokio::task::yield_now().await;
        assert!(state.lock().status().contains("done"));
    }
}
