//! Viewer with opt-in PC audio. Connections originate on the PC, independent of
//! OrbitDesk desktop control, OpenXR and SteamVR.
use orbit_wire::language::tr;
mod app;
mod audio;
mod clock;
mod mic;
mod pc_audio;
pub mod theme;
mod video;
#[cfg(test)]
use anyhow::ensure;
use anyhow::{Context, Result, bail};
pub use app::{Activity, Status, Viewer, Voice};
use audio::Sound;
use clock::Timeline;
use orbit_wire::{
    cast::{Format, Kind, View},
    discovery::Candidate,
};
use parking_lot::Mutex;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::time::timeout;
use video::{Frames, Video};

#[derive(Default, Clone)]
enum Phase {
    #[default]
    Connecting,
    Pair(String, bool),
    Watching(Format),
    Ended(String),
}
#[derive(Default, Clone)]
struct Stats {
    phase: Phase,
    frames: u64,
    #[cfg(test)]
    late: u64,
    #[cfg(test)]
    hidden: u64,
    audio: u64,
    last_frame: Option<Instant>,
    last_sound: Option<Instant>,
    rate: f32,
    mbps: f32,
    rtt: u128,
}
#[derive(Default)]
struct Stream {
    stats: Mutex<Stats>,
    frames: Mutex<Frames>,
    clock: Mutex<Timeline>,
    sound: Arc<Sound>,
    pc: Arc<pc_audio::PcAudio>,
    mic: Arc<mic::Mic>,
    ui: Option<egui::Context>,
    hidden: std::sync::atomic::AtomicBool,
}
impl Stream {
    fn silence(&self) {
        self.mic.mute(true);
        self.pc.set(false);
        self.sound.volume(0);
        self.sound.clear();
    }
    fn wake(&self) {
        if let Some(ctx) = &self.ui {
            ctx.request_repaint();
        }
    }
    fn phase(&self, p: Phase) {
        self.stats.lock().phase = p;
        self.wake();
    }
    async fn connect(self: &Arc<Self>, candidate: Candidate, unique: bool) -> Result<()> {
        let view = View::selected(&candidate, unique).await.context(tr(
            "Could not connect. Open the panel on Quest and search again.",
            "Не удалось подключиться. Откройте панель на Quest и повторите поиск.",
        ))?;
        self.watch(view).await
    }
    async fn watch(self: &Arc<Self>, mut view: View) -> Result<()> {
        self.phase(Phase::Pair(view.code.clone(), view.quick));
        let f = view.wait().await.context(tr(
            "Quest did not approve the session or the request timed out.",
            "Сеанс не подтверждён на Quest или время ожидания истекло.",
        ))?;
        self.phase(Phase::Watching(f));
        let c = &view.connection;
        let _return_audio = f.pc_sound.then(|| self.pc.start(c));
        let _voice = f.mic.then(|| self.mic.start());
        // Headless transport probes are silent. A real viewer starts rendering
        // game audio upon confirmation, even before its next UI frame.
        let _game_output = (f.audio && self.ui.is_some()).then(|| self.sound.play());
        let media = async {
            if f.listen_only() {
                c.closed().await;
                Ok(())
            } else {
                self.watch_game(c, f).await
            }
        };
        tokio::select! {
            r=media=>r,
            _=self.pc.reports(c,f.mic.then_some(&*self.mic)),if f.pc_sound=>Ok(()),
        }
    }
    async fn watch_game(self: &Arc<Self>, c: &quinn::Connection, f: Format) -> Result<()> {
        let (mut video, mut audio) = (None, None);
        for _ in 0..if f.audio { 2 } else { 1 } {
            let (kind, rx) = timeout(Duration::from_secs(10), Kind::accept(c))
                .await
                .context(tr("Quest did not open a stream", "Quest не открыл поток"))??;
            match kind {
                Kind::Audio if f.audio && audio.is_none() => audio = Some(rx),
                Kind::Video if video.is_none() => video = Some(rx),
                _ => bail!(tr(
                    "Invalid casting channel",
                    "Некорректный канал трансляции"
                )),
            }
        }
        let v = video.context(tr("No video stream", "Нет видеопотока"))?;
        // A busy decoder can consume an entire poll when QUIC already has
        // another frame. Never run it in the parent task that drains audio
        // and microphone packets. Dropping JoinSet cancels both child jobs.
        let mut jobs = tokio::task::JoinSet::new();
        if let Some(rx) = audio {
            let player = self.clone();
            jobs.spawn(async move { player.playback(rx).await });
        }
        let viewer = self.clone();
        let connection = c.clone();
        jobs.spawn(async move { viewer.pictures(&connection, v, f).await });
        tokio::select! {
            biased;
            _=c.closed()=>Ok(()),
            r=jobs.join_next()=>r.context(tr("Cast streams ended", "Потоки Cast завершились"))?.context(tr("Cast processing failed", "Ошибка обработки Cast"))?,
        }
    }
    async fn pictures(
        &self,
        c: &quinn::Connection,
        mut rx: quinn::RecvStream,
        f: Format,
    ) -> Result<()> {
        let mut decoder = Video::new(f).context(tr(
            "Cannot open the H.264 decoder",
            "Не удалось открыть декодер H.264",
        ))?;
        let mut mark = Instant::now();
        let mut bytes = 0usize;
        let mut images = 0;
        let mut rejected = 0;
        loop {
            tokio::task::yield_now().await;
            let frame = Kind::Video.read(&mut rx).await?;
            let now = Instant::now();
            let at = self.clock.lock().schedule(frame.pts, now);
            bytes += frame.data.len();
            // The decoder must see deltas even when a congested link made
            // them too late for display. Only skip the RGBA conversion.
            let visible = !self.hidden.load(std::sync::atomic::Ordering::Relaxed);
            let show = visible && now.saturating_duration_since(at) < Duration::from_millis(100);
            if !visible {
                mark = now;
                images = 0;
                bytes = 0;
            }
            let result = tokio::task::block_in_place(|| decoder.decode(&frame.data, show));
            let img = match result {
                Ok(Some(img)) => {
                    rejected = 0;
                    img
                }
                Ok(None) => {
                    #[cfg(test)]
                    if visible && !show {
                        self.stats.lock().late += 1;
                    }
                    if !visible {
                        #[cfg(test)]
                        {
                            self.stats.lock().hidden += 1;
                        }
                        rejected = 0;
                    }
                    continue;
                }
                Err(e) => {
                    rejected += 1;
                    if rejected > u32::from(f.fps) * 2 {
                        return Err(e).context(tr(
                            "Cannot read H.264 from the headset. Try 720p.",
                            "Не удалось прочитать H.264 со шлема. Попробуйте 720p.",
                        ));
                    }
                    continue;
                }
            };
            // Synchronize with clearing the queue on a tab switch. A conversion
            // that started before the switch must not repopulate it afterwards.
            {
                let mut queue = self.frames.lock();
                if self.hidden.load(std::sync::atomic::Ordering::Relaxed) {
                    #[cfg(test)]
                    {
                        self.stats.lock().hidden += 1;
                    }
                    continue;
                }
                queue.insert(at, img);
            }
            images += 1;
            let mut stats = self.stats.lock();
            stats.frames += 1;
            stats.last_frame = Some(now);
            let elapsed = mark.elapsed().as_secs_f32();
            if elapsed >= 1.0 {
                stats.rate = images as f32 / elapsed;
                stats.mbps = bytes as f32 * 8. / elapsed / 1e6;
                stats.rtt = c.rtt().as_millis();
                mark = Instant::now();
                images = 0;
                bytes = 0;
            }
            drop(stats);
            // Background tabs keep decoding and playing sound. A new picture
            // should not redraw a different tab sixty times per second.
            if !self.hidden.load(std::sync::atomic::Ordering::Relaxed) {
                self.wake();
            }
        }
    }
    async fn playback(&self, mut rx: quinn::RecvStream) -> Result<()> {
        loop {
            let frame = Kind::Audio.read(&mut rx).await?;
            let now = Instant::now();
            let at = self.clock.lock().schedule(frame.pts, now);
            let audible = frame
                .data
                .as_chunks::<2>()
                .0
                .iter()
                .any(|s| i16::from_le_bytes([s[0], s[1]]).unsigned_abs() > 8);
            self.sound.push(at, frame.data);
            let mut stats = self.stats.lock();
            stats.audio += 1;
            if audible {
                stats.last_sound = Some(now);
            }
        }
    }
}
#[cfg(test)]
mod tests;
