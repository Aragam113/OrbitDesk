//! Opt-in Android diagnostic. Use a synthetic NVENC sequence only. The normal
//! APK never enables this module. The only network peer is supplied over USB.
use super::*;
use ndk::{
    hardware_buffer::HardwareBufferUsage,
    media::image_reader::{AcquireResult, ImageFormat, ImageReader},
};
use orbit_pcvr::{HEIGHT, HZ, IDENTITY, View, WIDTH};
use orbit_wire::{Session, link, media};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    net::Ipv4Addr,
};
use tokio::{task::JoinSet, time::timeout};

#[derive(Default)]
pub(super) struct Timings {
    pub(super) restarts: u32,
    pending: BTreeMap<u64, Instant>,
    queue: Vec<u64>,
    decode: Vec<u64>,
    gaps: Vec<u64>,
    last: Option<Instant>,
}
impl Timings {
    pub(super) fn submit(&mut self, ts: u64, arrived: Instant) {
        self.queue.push(arrived.elapsed().as_micros() as u64);
        self.pending.insert(ts, Instant::now());
    }
    pub(super) fn output(&mut self, ts: u64) {
        let now = Instant::now();
        if let Some(sent) = self.pending.remove(&ts) {
            self.decode
                .push(now.duration_since(sent).as_micros() as u64);
        }
        if let Some(prev) = self.last.replace(now) {
            self.gaps.push(now.duration_since(prev).as_micros() as u64);
        }
    }
}

fn distribution(data: &[u64]) -> String {
    let mut v = data.get(6..).unwrap_or_default().to_vec();
    if v.is_empty() {
        return "-".into();
    }
    v.sort_unstable();
    format!(
        "{}/{}/{}/{}",
        v[v.len() / 2],
        v[v.len() * 95 / 100],
        v[v.len() * 99 / 100],
        v[v.len() - 1]
    )
}

fn session() -> Session {
    Session {
        pcvr: true,
        mode_epoch: None,
        audio: false,
        mirror: false,
        input: false,
        input_prompt: false,
        desktops: false,
        panels: vec![Panel {
            id: 0,
            label: "Synthetic".into(),
            monitor: None,
            width: WIDTH as u16,
            height: HEIGHT as u16,
            fps: HZ as u8,
            bitrate_kbps: 140_000,
        }],
    }
}
async fn play_file(shared: Arc<Shared>, name: &str) -> Result<()> {
    ensure!(
        matches!(name, "motion.avc.odv" | "motion.hevc.odv"),
        "synthetic input only"
    );
    let mut file = std::io::BufReader::new(std::fs::File::open(name)?);
    let mut frames = Vec::new();
    for seq in 0..288 {
        let mut size = [0; 4];
        file.read_exact(&mut size)?;
        let n = u32::from_le_bytes(size) as usize;
        ensure!((1..=MAX_VIDEO - orbit_pcvr::SBS_HEADER).contains(&n));
        let mut bytes = View {
            seq,
            rotation: IDENTITY,
        }
        .header();
        bytes.resize(bytes.len() + n, 0);
        let data = &mut bytes[orbit_pcvr::SBS_HEADER..];
        file.read_exact(data)?;
        let key = parameter_sets(data).is_some();
        frames.push((key, bytes::Bytes::from(bytes)));
    }
    let start = tokio::time::Instant::now();
    for (i, (key, data)) in frames.into_iter().enumerate() {
        tokio::time::sleep_until(start + Duration::from_secs_f64(i as f64 / HZ as f64)).await;
        shared.submit(
            0,
            1,
            media::Frame {
                key,
                data,
                arrived: Instant::now(),
            },
        );
    }
    Ok(())
}
async fn serve(
    shared: Arc<Shared>,
    stats: &Stats,
    ip: Ipv4Addr,
    peer: Ipv4Addr,
) -> Result<(quinn::Endpoint, quinn::Connection, link::Control)> {
    ensure!(ip.is_private() && peer.is_private() && ip != peer);
    let (ep, cert) = link::listen((ip, 0).into())?;
    let hex: String = cert.iter().map(|b| format!("{b:02x}")).collect();
    println!("READY {} {hex}", ep.local_addr()?.port());
    std::io::stdout().flush()?;
    let incoming = ep.accept().await.context("closed")?;
    ensure!(incoming.remote_address().ip() == peer);
    let c = incoming.await?;
    let mut control = link::Pending::host_for(&c, true, false)
        .await?
        .approve(&session())
        .await?;
    let mut feeds = JoinSet::new();
    link::send(&mut control.send, &"synthetic-only").await?;
    {
        let finish = link::recv::<String>(&mut control.recv);
        tokio::pin!(finish);
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.tick().await;
        let mut presented = 0;
        loop {
            tokio::select! {
                _ = tick.tick() => {
                    let latest=stats.frames.load(Ordering::Acquire);
                    let mut packet=Vec::with_capacity(13);
                    packet.push(b'L');
                    packet.extend_from_slice(&latest.saturating_sub(presented).to_be_bytes());
                    packet.extend_from_slice(&shared.panels[0].lock().drops.to_be_bytes());
                    packet.extend_from_slice(&stats.backlog.swap(0,Ordering::Relaxed).to_be_bytes());
                    let _=c.send_datagram(packet.into());
                    presented=latest;
                },
                result = &mut finish => { ensure!(result?=="done"); break; },
                stream = c.accept_uni() => {
                    ensure!(feeds.len() < 12);
                    feeds.spawn(crate::net::receive_feed(c.clone(), stream?, shared.clone(),1));
                },
                Some(result) = feeds.join_next() => result??,
            }
        }
    }
    tokio::time::sleep(Duration::from_millis(180)).await;
    Ok((ep, c, control))
}
pub async fn run_lab() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let mut reader = ImageReader::new_with_usage(
        WIDTH as i32,
        HEIGHT as i32,
        ImageFormat::PRIVATE,
        HardwareBufferUsage::GPU_SAMPLED_IMAGE,
        4,
    )?;
    let presented = Arc::new(AtomicU32::new(0));
    let count = presented.clone();
    reader.set_image_listener(Box::new(move |source| {
        if let Ok(AcquireResult::Image(_)) = source.acquire_latest_image() {
            count.fetch_add(1, Ordering::Relaxed);
        }
    }))?;
    let window = reader.window()?;
    let s = Arc::new(Shared::new());
    s.pcvr.store(true, Ordering::Release);
    let stats = Arc::new(Stats::default());
    stats.inject.store(
        std::env::var_os("ORBIT_LAB_RESET").is_some(),
        Ordering::Release,
    );
    let (ds, dt) = (s.clone(), stats.clone());
    let worker = thread::spawn(move || decode(&ds, &session().panels[0], &dt, window));
    let mut link = match args.as_slice() {
        [file] => {
            play_file(s.clone(), file).await?;
            None
        }
        [local, remote] => Some(
            timeout(
                Duration::from_secs(60),
                serve(s.clone(), &stats, local.parse()?, remote.parse()?),
            )
            .await??,
        ),
        _ => bail!("expected motion file or two local addresses"),
    };
    tokio::time::sleep(Duration::from_millis(220)).await;
    stats.quit.store(true, Ordering::Release);
    worker
        .join()
        .map_err(|_| anyhow::anyhow!("decoder stopped"))??;
    let summary = {
        let t = stats.lab.lock();
        format!(
            "QUEST submitted={} decoded={} released={} surface={} drops={} restarts={} queue_us={} decode_us={} interval_us={}",
            t.queue.len(),
            t.decode.len(),
            stats.frames.load(Ordering::Acquire),
            presented.load(Ordering::Acquire),
            s.panels[0].lock().drops,
            t.restarts,
            distribution(&t.queue),
            distribution(&t.decode),
            distribution(&t.gaps)
        )
    };
    println!("{summary}");
    if let Some((_ep, conn, ctrl)) = link.as_mut() {
        link::send(&mut ctrl.send, &summary).await?;
        let _ = timeout(Duration::from_secs(2), conn.closed()).await;
    }
    ensure!(
        stats.frames.load(Ordering::Acquire) > 0 && presented.load(Ordering::Acquire) > 0,
        "no output"
    );
    Ok(())
}
