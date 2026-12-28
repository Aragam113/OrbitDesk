//! Synthetic lab. Neither this sender nor the headless decoder enters SteamVR.
use super::*;
use orbit_pcvr::{IDENTITY, View};
use orbit_wire::{
    discovery::Candidate,
    link::{self, Pending},
};
use std::{io::Read, net::Ipv4Addr};

fn sequence() -> Result<Vec<(bool, Bytes)>> {
    let path = std::env::var("ORBIT_LAB_CLIP")?;
    let nal = if path.ends_with(".hevc.odv") { 64 } else { 103 };
    let mut file = std::io::BufReader::new(std::fs::File::open(path)?);
    let mut frames = Vec::new();
    for seq in 0..288 {
        let mut size = [0; 4];
        file.read_exact(&mut size)?;
        let n = u32::from_le_bytes(size) as usize;
        ensure!((1..=orbit_wire::MAX_VIDEO - orbit_pcvr::SBS_HEADER).contains(&n));
        let mut packet = View {
            seq,
            rotation: IDENTITY,
        }
        .header();
        packet.resize(packet.len() + n, 0);
        let b = &mut packet[orbit_pcvr::SBS_HEADER..];
        file.read_exact(b)?;
        let key = b[..b.len().min(256)]
            .windows(4)
            .any(|p| p == [0, 0, 1, nal]);
        frames.push((key, Bytes::from(packet)));
    }
    ensure!(frames[0].0);
    Ok(frames)
}

fn replay(
    tx: mpsc::Sender<VideoFrame>,
    force: Arc<AtomicBool>,
    clip: Vec<(bool, Bytes)>,
    loops: usize,
) -> Result<(usize, u32, u32, Duration)> {
    let start = Instant::now();
    let (mut cursor, mut skipped, mut forced) = (0, 0, 0);
    let total = clip.len() * loops;
    for i in 0..total {
        let due = start + Duration::from_secs_f64(i as f64 / HZ as f64);
        std::thread::sleep(due.saturating_duration_since(Instant::now()));
        let Ok(ticket) = tx.try_reserve() else {
            ensure!(!tx.is_closed());
            skipped += 1;
            continue;
        };
        if force.swap(false, Ordering::AcqRel) && !clip[cursor].0 {
            cursor = clip[cursor..]
                .iter()
                .position(|v| v.0)
                .map(|p| cursor + p)
                .unwrap_or(0);
            forced += 1;
        }
        let (key, data) = clip[cursor].clone();
        ticket.send(VideoFrame {
            key,
            data,
            acquired: Instant::now(),
        });
        cursor = (cursor + 1) % clip.len();
    }
    Ok((total, skipped, forced, start.elapsed()))
}
fn encode_live(
    tx: mpsc::Sender<VideoFrame>,
    force: Arc<AtomicBool>,
    settings: Arc<EncoderControl>,
    total: usize,
) -> Result<(usize, u32, u32, Duration)> {
    let mut gpu = gpu::Encoder::open(settings.rate.load(Ordering::Acquire), settings.hevc)?;
    let mut handle = 0;
    let (mut skipped, mut forced) = (0, 0);
    // Warm up the immutable test texture before timing the first real IDR.
    let _ = gpu.synthetic_frame(0, &mut handle, true)?;
    let start = Instant::now();
    let mut encoding = Vec::new();
    for i in 0..total {
        let due = start + Duration::from_secs_f64(i as f64 / HZ as f64);
        std::thread::sleep(due.saturating_duration_since(Instant::now()));
        let Ok(ticket) = tx.try_reserve() else {
            ensure!(!tx.is_closed());
            skipped += 1;
            settings.meter.lock().delivery.skipped += 1;
            continue;
        };
        let acquired = Instant::now();
        let rate = settings.rate.load(Ordering::Acquire);
        if rate != gpu.mbps {
            gpu.change_rate(rate)?;
            settings.meter.lock().kbps = gpu.mbps * 1000;
        }
        let request = force.swap(false, Ordering::AcqRel);
        if i != 0 && request {
            forced += 1;
        }
        let (key, data) = gpu.synthetic_frame(i as u32, &mut handle, request)?;
        encoding.push(acquired.elapsed().as_micros());
        ticket.send(VideoFrame {
            key,
            data,
            acquired,
        });
    }
    let elapsed = start.elapsed();
    ensure!(!encoding.is_empty());
    encoding.sort_unstable();
    println!(
        "LIVE encode_us={}/{}/{} (p50/p95/p99)",
        encoding[encoding.len() / 2],
        encoding[encoding.len() * 95 / 100],
        encoding[encoding.len() * 99 / 100]
    );
    Ok((total, skipped, forced, elapsed))
}

async fn live(
    c: &Connection,
    tx: mpsc::Sender<VideoFrame>,
    force: Arc<AtomicBool>,
    meter: &Meter,
    hevc: bool,
    loops: usize,
) -> Result<(usize, u32, u32, Duration)> {
    let cap = (meter.lock().kbps / 1000).clamp(orbit_pcvr::MIN_MBPS, orbit_pcvr::rate_limit(hevc));
    let adaptive = std::env::var("ORBIT_LAB_FIXED").is_err();
    let (mut governor, initial) = Governor::begin(cap, adaptive);
    meter.lock().kbps = initial * 1000;
    let settings = Arc::new(EncoderControl {
        meter: meter.clone(),
        rate: AtomicU32::new(initial),
        hevc,
    });
    let ctl = settings.clone();
    let mut worker = tokio::task::spawn_blocking(move || encode_live(tx, force, ctl, 288 * loops));
    let start = Instant::now();
    let mut last = start;
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    tick.tick().await;
    let mut path = c.stats().path;
    let mut resets = 0;
    let mut sent = 0;
    let mut second = Deliveries::default();
    let mut total = Deliveries::default();
    let mut rates = vec![initial];
    let mut count = 0;
    loop {
        tokio::select! {
            result=&mut worker=>{
                let mut m=meter.lock();
                m.delivery.merge(total);
                println!("CONTROL cap={cap} adaptive={adaptive} rates={rates:?}");
                return result?
            },
            _=tick.tick()=>{
                count+=1;
                let dt=last.elapsed().as_millis() as u64;
                last=Instant::now();
                let mut m=meter.lock();
                let sample=std::mem::take(&mut m.delivery);
                second.merge(sample);
                total.merge(sample);
                let rtt_ms=c.rtt().as_secs_f32()*1000.;
                let mut update=governor.fast(sample,m.resets.saturating_sub(resets),rtt_ms,dt,true);
                resets=m.resets;
                if count%4==0{
                    let stats=c.stats().path;
                    let loss_pct=100.*stats.lost_packets.saturating_sub(path.lost_packets) as f32/stats.sent_packets.saturating_sub(path.sent_packets).max(1) as f32;
                    path=stats;
                    let f=Feedback {
                        rtt_ms,loss_pct,resets,sent:(m.frames-sent) as u16,
                        decoded:m.decoder_fps,drops:m.drops,backlog_ms:m.backlog_ms,
                        delivery_ms:second.p95_ms(),skipped:second.skipped+second.stale,
                    };
                    update=Some(governor.next(f,true));
                    println!("STEP t={}s sent={} confirmed_mbps={:.1} ack_p95_ms={} skip={} rtt={:.1} lost_pct={:.2} resets={} decoded={} drops={}",
                        count/4,f.sent,second.bytes as f64*8e-6,f.delivery_ms,f.skipped,rtt_ms,loss_pct,resets,f.decoded,f.drops);
                    sent=m.frames;
                    second=Deliveries::default();
                }
                if let Some(rate)=update && rates.last()!=Some(&rate){
                    rates.push(rate);
                    settings.rate.store(rate,Ordering::Release);
                }
            }
        }
    }
}
async fn receipts(c: Connection, tx: watch::Sender<Progress>, meter: Meter) -> u32 {
    let mut sum = 0;
    while let Ok(raw) = c.read_datagram().await {
        if raw.len() == 13 && raw[0] == b'L' {
            let value = |i| u32::from_be_bytes(raw[i..i + 4].try_into().unwrap());
            let mut m = meter.lock();
            m.decoder_fps = value(1) as u16;
            m.drops = value(5);
            m.backlog_ms = value(9) as u16;
        }
        if let Some(r) = media::Receipt::parse(&raw) {
            if tx.is_closed() {
                break;
            }
            Progress::publish(&tx, r);
            sum += 1;
        }
    }
    sum
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires the temporary Quest stream_lab and a synthetic NVENC sequence"]
async fn quest_link() -> Result<()> {
    let ip: Ipv4Addr = std::env::var("ORBIT_LAB_PEER")?.parse()?;
    ensure!(ip.is_private());
    let der = std::env::var("ORBIT_LAB_DER")?;
    ensure!(der.len() < 4096 && der.len().is_multiple_of(2) && der.is_ascii());
    let candidate = Candidate {
        ip,
        name: "USB synthetic".into(),
        cert: (0..der.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&der[i..i + 2], 16))
            .collect::<Result<Vec<_>, _>>()?,
    };
    let mode = std::env::var("ORBIT_LAB_LIVE").ok();
    let clip = if mode.is_none() { sequence()? } else { vec![] };
    let loops = std::env::var("ORBIT_LAB_LOOPS")
        .unwrap_or("1".into())
        .parse::<usize>()?
        .clamp(1, 8);
    let port = std::env::var("ORBIT_LAB_PORT")?.parse()?;
    let (_ep, conn, pending) = Pending::connect(&candidate, port).await?;
    ensure!(pending.pcvr);
    let (session, mut ctrl) = pending.confirm().await?;
    ensure!(session.pcvr && !session.audio && !session.input && !session.mirror);
    let ready: String = timeout(Duration::from_secs(3), link::recv(&mut ctrl.recv)).await??;
    ensure!(ready == "synthetic-only");
    let meter = Meter::default();
    meter.lock().kbps = std::env::var("ORBIT_LAB_MBPS")
        .unwrap_or("140".into())
        .parse::<u32>()?
        * 1000;
    let (_run, pause) = watch::channel(false);
    let (ack, rx) = watch::channel(Progress::default());
    let force = Arc::new(AtomicBool::new(true));
    let (tx, pictures) = mpsc::channel(2);
    let reports = tokio::spawn(receipts(conn.clone(), ack, meter.clone()));
    let sender = tokio::spawn(send_video(
        conn.clone(),
        pictures,
        pause,
        rx,
        meter.clone(),
        force.clone(),
        None,
    ));
    let (total, skipped, forced, elapsed) = if let Some(mode) = mode {
        ensure!(matches!(mode.as_str(), "hevc" | "avc"));
        live(&conn, tx, force, &meter, mode == "hevc", loops).await?
    } else {
        tokio::task::spawn_blocking(move || replay(tx, force, clip, loops)).await??
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    link::send(&mut ctrl.send, &"done").await?;
    let summary: String = timeout(Duration::from_secs(4), link::recv(&mut ctrl.recv)).await??;
    let stats = conn.stats().path;
    conn.close(0u8.into(), b"completed");
    sender.abort();
    let acks = reports.await?;
    let m = meter.lock();
    println!(
        "WIFI frames={}/{} skipped={} forced={} resets={} acks={} Mbps={:.2} seconds={:.3} rtt_ms={:.1} lost={}/{} cwnd={}",
        m.frames,
        total,
        skipped,
        forced,
        m.resets,
        acks,
        m.bytes as f64 * 8. / 1e6 / elapsed.as_secs_f64(),
        elapsed.as_secs_f64(),
        stats.rtt.as_secs_f64() * 1000.,
        stats.lost_packets,
        stats.sent_packets,
        stats.cwnd
    );
    println!(
        "DELIVERY p95_ms={} samples={} stale={}",
        m.delivery.p95_ms(),
        m.delivery.count,
        m.delivery.stale
    );
    ensure!(summary.starts_with("QUEST ") && summary.len() < 400);
    println!("{summary}");
    ensure!(m.frames > 0 && acks > 0);
    Ok(())
}

/// UDP-level loss and a complete stop in video progress must not stall the
/// reliable control stream. Only encrypted, synthetic data on IPv4 loopback.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn lost_packets_and_lost_receipts_recover_at_a_fresh_key() -> Result<()> {
    timeout(Duration::from_secs(8), async {
        let local = Ipv4Addr::LOCALHOST;
        let (ep, cert) = link::listen((local, 0).into())?;
        let host = ep.local_addr()?;
        let proxy = tokio::net::UdpSocket::bind((local, 0)).await?;
        let port = proxy.local_addr()?.port();
        let dropped = Arc::new(AtomicU32::new(0));
        let lost = dropped.clone();
        let relay = tokio::spawn(async move {
            let mut client = None;
            let mut i = 0u32;
            let mut buf = vec![0; 65536];
            loop {
                let (n, from) = proxy.recv_from(&mut buf).await.unwrap();
                if from == host {
                    i += 1;
                    if i > 40 && i.is_multiple_of(41) {
                        lost.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                    proxy.send_to(&buf[..n], client.unwrap()).await.unwrap();
                } else if from.ip() == local && *client.get_or_insert(from) == from {
                    proxy.send_to(&buf[..n], host).await.unwrap();
                }
            }
        });
        let candidate = Candidate {
            ip: local,
            name: "local".into(),
            cert,
        };
        let (host, client) = tokio::join!(
            async {
                let c = ep.accept().await.context("listener")?.await?;
                let pending = Pending::host_for(&c, true, false).await?;
                Ok::<_, anyhow::Error>((c, pending))
            },
            Pending::connect(&candidate, port)
        );
        let (host, pending) = host?;
        let (_keep, quest, remote) = client?;
        assert_eq!(pending.code, remote.code);
        let config = manifest(80, false);
        let (mut h, (_, mut peer)) = tokio::try_join!(pending.approve(&config), remote.confirm())?;
        let meter = Meter::default();
        meter.lock().kbps = 80_000;
        let (_run, pause) = watch::channel(false);
        let (ack, rx) = watch::channel(Progress::default());
        let force = Arc::new(AtomicBool::new(true));
        let (tx, pictures) = mpsc::channel(2);
        let mut jobs = JoinSet::new();
        let a = host.clone();
        let m = meter.clone();
        jobs.spawn(async move {
            receipts(a, ack, m).await;
            Ok(())
        });
        jobs.spawn(send_video(
            host.clone(),
            pictures,
            pause,
            rx,
            meter.clone(),
            force.clone(),
            None,
        ));
        jobs.spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_millis(12));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            for seq in 0..300u32 {
                tick.tick().await;
                let Ok(slot) = tx.try_reserve() else { continue };
                let key = force.swap(false, Ordering::AcqRel);
                let mut packet = View {
                    seq,
                    rotation: IDENTITY,
                }
                .header();
                packet.resize(18_000, (seq % 251) as u8);
                slot.send(VideoFrame {
                    key,
                    data: packet.into(),
                    acquired: Instant::now(),
                });
            }
            Ok(())
        });
        let mut blackout = None;
        let mut previous = None;
        let mut good = 0;
        let mut streams = 0;
        'recovery: loop {
            let mut stream = quest.accept_uni().await?;
            let (panel, generation) = media::video_header(&mut stream).await?;
            streams += 1;
            let mut through = 0;
            while let Ok(f) = media::frame(&mut stream).await {
                through += 1;
                if through == 1 {
                    ensure!(f.key, "new stream must lead with an IDR")
                }
                let (view, payload) = View::split(&f.data).context("valid view")?;
                if !f.key {
                    ensure!(previous == Some(view.seq - 1), "delta after a gap")
                }
                previous = Some(view.seq);
                ensure!(payload.iter().all(|&b| b == (view.seq % 251) as u8));
                if blackout.is_none() && through == 10 {
                    blackout = Some((generation, Instant::now()));
                    link::send(&mut peer.send, &Client::Pause(true)).await?;
                    assert_eq!(
                        link::recv::<Client>(&mut h.recv).await?,
                        Client::Pause(true)
                    );
                }
                if let Some((blocked, at)) = blackout {
                    if blocked == generation {
                        continue;
                    }
                    good += 1;
                    if good == 12 {
                        ensure!(at.elapsed() < Duration::from_secs(2));
                        println!(
                            "RECOVERY lost={} streams={streams} resets={} ms_to_12_fresh={}",
                            dropped.load(Ordering::Relaxed),
                            meter.lock().resets,
                            at.elapsed().as_millis()
                        );
                        break 'recovery;
                    }
                }
                if through % 5 != 0 {
                    quest.send_datagram(
                        media::Receipt {
                            panel,
                            generation,
                            through,
                            need_key: false,
                        }
                        .packet(),
                    )?;
                }
            }
        }
        assert!(dropped.load(Ordering::Acquire) > 0 && streams >= 2 && meter.lock().resets > 0);
        jobs.shutdown().await;
        relay.abort();
        Ok(())
    })
    .await?
}
