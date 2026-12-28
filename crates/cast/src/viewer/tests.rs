use super::*;
use std::net::Ipv4Addr;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpStream, UdpSocket},
};

/// Only the clean-AVD test runner uses this loopback transport. It never writes
/// the pairing code, decoded images, or PCM to disk.
async fn avd_view() -> Result<View> {
    let loop_ip = Ipv4Addr::LOCALHOST;
    let port = std::env::var("ORBIT_AVD_TEST_PORT")?.parse::<u16>()?;
    let mut pipe = TcpStream::connect((loop_ip, port)).await?;
    pipe.set_nodelay(true)?;
    let query = b"ORBIT/CAST/1?";
    pipe.write_u8(1).await?;
    pipe.write_u16(query.len() as u16).await?;
    pipe.write_all(query).await?;
    let cert = timeout(Duration::from_secs(5), async {
        ensure!(pipe.read_u8().await? == 1);
        let len = usize::from(pipe.read_u16().await?);
        ensure!((143..=1200).contains(&len));
        let mut buf = vec![0; len];
        pipe.read_exact(&mut buf).await?;
        ensure!(buf.starts_with(b"ORBIT/CAST/1!"));
        let i = 14 + usize::from(buf[13]);
        ensure!(i < len);
        Ok::<_, anyhow::Error>(buf[i..len].to_vec())
    })
    .await??;
    let local = UdpSocket::bind((loop_ip, 0)).await?;
    let here = local.local_addr()?;
    tokio::spawn(async move {
        let mut buf = [0u8; 2051];
        let Ok((n, peer)) = local.recv_from(&mut buf[3..]).await else {
            return;
        };
        let Ok(()) = local.connect(peer).await else {
            return;
        };
        let (mut reader, mut writer) = pipe.into_split();
        let sending = async {
            let mut n = n;
            while n > 0 {
                buf[0] = 2;
                buf[1..3].copy_from_slice(&(n as u16).to_be_bytes());
                writer.write_all(&buf[..3 + n]).await?;
                n = local.recv(&mut buf[3..]).await?;
            }
            Ok::<_, anyhow::Error>(())
        };
        let receiving = async {
            let mut buf = [0u8; 2048];
            while reader.read_u8().await? == 2 {
                let len = usize::from(reader.read_u16().await?);
                ensure!(len <= buf.len());
                reader.read_exact(&mut buf[..len]).await?;
                local.send(&buf[..len]).await?;
            }
            Ok::<_, anyhow::Error>(())
        };
        tokio::select! {_=sending=>(),_=receiving=>()}
    });
    let modern = std::env::var_os("ORBIT_TEST_MODERN").is_some();
    let quick = std::env::var_os("ORBIT_TEST_QUICK").is_some();
    let view = View::open(here, &cert, modern, quick).await?;
    ensure!(view.quick == quick && view.voice_capable == modern);
    Ok(view)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "Requires the isolated Android Cast test fixture and manual consent"]
async fn emulator_playback() -> Result<()> {
    let view = avd_view().await?;
    println!("PAIRED. Waiting for system consent.");
    let session = Arc::new(Stream::default());
    use std::sync::atomic::Ordering::Relaxed;
    let sending = std::env::var_os("ORBIT_SEND_TEST_AUDIO").is_some();
    let listening = std::env::var_os("ORBIT_EXPECT_LISTEN_ONLY").is_some();
    session.pc.fake.store(true, Relaxed);
    session.mic.sink_only.store(true, Relaxed);
    session.pc.set(sending);
    let switches = std::env::var_os("ORBIT_TEST_SWITCHES").is_some();
    let mut switched = [false; 4];
    let mut before_resume = None;
    let task = session.clone();
    let mut player = tokio::spawn(async move { task.watch(view).await });
    let mut elapsed_live = None;
    let mut limit = Instant::now() + Duration::from_secs(120);
    let mut live = None;
    let mut changed = 0;
    let mut last = None;
    let seconds = std::env::var("ORBIT_CAST_TEST_SECONDS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(65)
        .min(600);
    let mut last_report = Instant::now();
    loop {
        tokio::select! {
            exit=&mut player=>{exit??;break;}
            _=tokio::time::sleep(Duration::from_millis(12))=>()
        }
        let now = Instant::now();
        if let Some(img) = session.frames.lock().present(now).0 {
            // A sparse, in-memory change detector, never saved to disk.
            let sum = img
                .pixels
                .iter()
                .step_by(2561)
                .map(|p| u64::from(p.r()) + u64::from(p.g()) + u64::from(p.b()))
                .sum::<u64>();
            if last.is_some_and(|v| sum.abs_diff(v) > 500) {
                changed += 1;
            }
            last = Some(sum);
        }
        if now >= limit {
            player.abort();
            let _ = player.await;
            break;
        }
        let s = session.stats.lock().clone();
        if let Phase::Watching(format) = s.phase {
            if live.is_none() {
                live = Some(format);
                elapsed_live = Some(now);
                println!("Approved: {format:?}");
                limit = now + Duration::from_secs(seconds);
            }
            if switches && sending {
                let t = elapsed_live.unwrap().elapsed().as_secs();
                match t {
                    6..10 => {
                        session.pc.set(false);
                        if t >= 7 {
                            ensure!(
                                !session.pc.ready.load(Relaxed) && session.pc.playout().is_none()
                            );
                            let count = session.pc.sent.load(Relaxed);
                            ensure!(count == *before_resume.get_or_insert(count));
                            switched[0] = true;
                        }
                    }
                    10..14 => {
                        session.pc.set(true);
                        if session.pc.playout() == Some(orbit_wire::monitor::Playout::Playing) {
                            switched[1] = true;
                        }
                    }
                    14..18 => {
                        session.pc.volume(0);
                        if t >= 16
                            && session.pc.playout() == Some(orbit_wire::monitor::Playout::Idle)
                        {
                            switched[2] = true;
                        }
                    }
                    18.. => {
                        session.pc.volume(75);
                        if session.pc.playout() == Some(orbit_wire::monitor::Playout::Playing) {
                            switched[3] = true;
                        }
                    }
                    _ => {}
                }
            }
            if last_report.elapsed() > Duration::from_secs(3) {
                last_report = now;
                println!(
                    "mic={} muted={} pc={} sent={} played={} status={:?} frames={} fps={:.1} changes={} PCM={} nonzero={} rtt={}ms",
                    session.mic.received.load(Relaxed),
                    session.mic.muted_packets.load(Relaxed),
                    session.pc.ready.load(Relaxed),
                    session.pc.sent.load(Relaxed),
                    session.pc.confirmed.load(Relaxed),
                    session.pc.playout(),
                    s.frames,
                    s.rate,
                    changed,
                    s.audio,
                    s.last_sound.is_some(),
                    s.rtt
                );
            }
        }
    }
    let s = session.stats.lock().clone();
    let f = live.context("missing stream")?;
    let mic = std::env::var_os("ORBIT_EXPECT_MIC").is_some();
    ensure!(f.mic == mic, "wrong microphone opt-in");
    let received = session.mic.received.load(Relaxed);
    let muted = session.mic.muted_packets.load(Relaxed);
    println!("Quest mic packets {received}, muted {muted}");
    if mic {
        ensure!(received > 100, "no Quest mic stream");
        if std::env::var_os("ORBIT_EXPECT_MIC_MUTE").is_none() {
            ensure!(
                received as u64 > elapsed_live.unwrap().elapsed().as_secs() * 60,
                "microphone stalled under load"
            );
        }
        ensure!(
            session.mic.ready.load(Relaxed),
            "test sink wasn't initialized"
        );
        if std::env::var_os("ORBIT_EXPECT_MIC_MUTE").is_some() {
            ensure!(muted > 3, "no headset mute events");
        }
    } else {
        ensure!(received == 0, "microphone active without consent");
    }
    if switches {
        println!("PC off, restart, mute, unmute: {switched:?}");
        ensure!(switched == [true; 4], "switch sequence failed");
    }
    ensure!(listening == f.listen_only(), "wrong listening mode");
    if sending {
        let sent = session.pc.sent.load(Relaxed);
        println!("Sent {sent} synthetic PC audio blocks.");
        ensure!(f.pc_sound && sent > 100, "PC tone missing");
        let acknowledgements = session.pc.confirmed.load(Relaxed);
        println!("Headset playout confirmed {acknowledgements} times.");
        ensure!(acknowledgements > 3, "no actual playback on Android");
        ensure!(
            acknowledgements > elapsed_live.unwrap().elapsed().as_secs() as u32,
            "Android playout stalled"
        );
    } else {
        ensure!(
            session.pc.sent.load(Relaxed) == 0,
            "sent audio without opt in"
        );
    }
    if listening {
        ensure!(
            s.frames == 0 && s.audio == 0 && s.last_frame.is_none(),
            "unexpected media from Quest"
        );
    } else {
        ensure!(s.frames > 15 && changed >= 2, "expected changing images");
    }
    if std::env::var_os("ORBIT_EXPECT_CLEAN_RETURN").is_some() {
        ensure!(
            s.audio > 40 && s.last_sound.is_none(),
            "feedback in game audio"
        );
    }
    if f.audio {
        ensure!(s.audio > 40, "expected audio blocks");
        ensure!(
            s.audio > elapsed_live.unwrap().elapsed().as_secs() * 34,
            "game audio starved under load"
        );
    } else {
        ensure!(s.audio == 0, "received PCM with audio disabled");
    }
    if std::env::var_os("ORBIT_EXPECT_GAME_AUDIO").is_some() {
        ensure!(s.last_sound.is_some(), "no game samples");
    }
    if std::env::var_os("ORBIT_EXPECT_PANEL_STOP").is_none() {
        ensure!(
            elapsed_live.is_some_and(|t| t.elapsed().as_secs() + 1 >= seconds),
            "projection ended early"
        );
        ensure!(
            listening
                || s.last_frame
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(4)),
            "video stalled at end"
        );
    }
    println!(
        "Received {} pictures, {changed} changes, {} PCM blocks. Nonzero {}",
        s.frames,
        s.audio,
        s.last_sound.is_some()
    );
    Ok(())
}

/// Real QUIC in both directions. No OS audio devices or recordings.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn listen_only_switch_and_playout_are_bound_to_this_connection() -> Result<()> {
    use orbit_wire::{
        cast::Request,
        link,
        monitor::{Buffer, PCM, Playout, State},
    };
    use std::sync::atomic::Ordering::Relaxed;
    let (server, cert) = link::listen((Ipv4Addr::LOCALHOST, 0).into())?;
    let (viewer, headset) = tokio::join!(View::connect_at(server.local_addr()?, &cert), async {
        let c = server.accept().await.context("listener")?.await?;
        let req = Request::read(&c).await?;
        Ok::<_, anyhow::Error>((c, req))
    });
    let viewer = viewer?;
    let (link, request) = headset?;
    ensure!(viewer.code == request.code);
    let stream = Arc::new(Stream::default());
    let pc = &stream.pc;
    pc.fake.store(true, Relaxed);
    let task = stream.clone();
    let viewer = tokio::spawn(async move { task.watch(viewer).await });
    let format = Format {
        width: 0,
        height: 0,
        fps: 0,
        audio: false,
        pc_sound: true,
        mic: false,
    };
    ensure!(
        timeout(Duration::from_millis(50), link.read_datagram())
            .await
            .is_err()
    );
    request.start(format).await?;
    let mut buffer = Buffer::default();
    let mut data = [0u8; PCM];
    let stamp = Instant::now();
    ensure!(buffer.insert(
        timeout(Duration::from_secs(3), link.read_datagram()).await??,
        stamp
    ));
    ensure!(
        buffer.state(Instant::now()) == State::Off && !pc.enabled() && pc.sent.load(Relaxed) == 0
    );
    // An unsolicited report neither starts capture nor lights the indicator.
    link.send_datagram(Playout::Playing.report(1))?;
    tokio::time::sleep(Duration::from_millis(30)).await;
    ensure!(!pc.enabled() && pc.playout().is_none());
    pc.set(true);
    timeout(Duration::from_secs(3), async {
        while !buffer.pull(Instant::now(), &mut data) {
            buffer.insert(link.read_datagram().await?, Instant::now());
        }
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    ensure!(i16::from_le_bytes([data[0], data[1]]) == 2250);
    for status in [Playout::Playing, Playout::Muted, Playout::Playing] {
        buffer.note(status, Instant::now());
        link.send_datagram(buffer.reply(Instant::now()).unwrap())?;
        timeout(Duration::from_secs(1), async {
            while pc.playout() != Some(status) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await?;
    }
    let old_report = buffer.reply(Instant::now()).unwrap();
    pc.set(false);
    timeout(Duration::from_secs(3), async {
        while buffer.state(Instant::now()) != State::Off {
            buffer.insert(link.read_datagram().await?, Instant::now());
        }
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    ensure!(!buffer.pull(Instant::now(), &mut data) && pc.playout().is_none());
    pc.set(true);
    timeout(Duration::from_secs(2), async {
        while buffer.state(Instant::now()) != State::Enabled {
            buffer.insert(link.read_datagram().await?, Instant::now());
        }
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    link.send_datagram(old_report)?;
    tokio::time::sleep(Duration::from_millis(45)).await;
    ensure!(pc.playout().is_none());
    link.close(0u8.into(), b"test complete");
    timeout(Duration::from_secs(3), viewer).await???;
    let stats = stream.stats.lock();
    ensure!(!pc.enabled() && stats.frames == 0 && stats.audio == 0);
    Ok(())
}

/// Exercise actual QUIC transport and the receiver with deterministic H.264
/// pictures. Deliberately never render the frames until the final one so a
/// minimized window must keep the queue bounded.
async fn synthetic_cast(format: Format, count: u64, hide_first: u64) -> Result<()> {
    use openh264::{
        encoder::Encoder,
        formats::{BgraSliceU8, YUVBuffer},
    };
    use orbit_wire::{
        cast::{Packet, Request},
        link,
    };
    let (w, h) = (usize::from(format.width), usize::from(format.height));
    let bgra = (0..w * h)
        .flat_map(|i| [((i / w) / 4) as u8, (i / 15) as u8, 196u8, 255u8])
        .collect::<Vec<_>>();
    let yuv = YUVBuffer::from_bgra8_source(BgraSliceU8::new(&bgra, (w, h)));
    let picture = Encoder::new()?.encode(&yuv)?.to_vec();
    ensure!(!picture.is_empty());
    let bytes = picture.len();
    let mut probe = Video::new(format)?;
    ensure!(
        probe.decode(&picture, true)?.is_some(),
        "Synthetic AVC invalid"
    );
    drop(probe);
    let (server, cert) = link::listen((Ipv4Addr::LOCALHOST, 0).into())?;
    let addr = server.local_addr()?;
    let (viewer, headset) = tokio::join!(View::connect_at(addr, &cert), async {
        let c = server.accept().await.context("listener")?.await?;
        let req = Request::read(&c).await?;
        Ok::<_, anyhow::Error>((c, req))
    });
    let viewer = viewer?;
    let (sender, request) = headset?;
    ensure!(viewer.code == request.code);
    let stream = Arc::new(Stream::default());
    let task = stream.clone();
    stream
        .hidden
        .store(hide_first > 0, std::sync::atomic::Ordering::Relaxed);
    let receiver = tokio::spawn(async move { task.watch(viewer).await });
    request.start(format).await?;
    let mut image = Kind::Video.open(&sender).await?;
    let mut audio = Kind::Audio.open(&sender).await?;
    let start = tokio::time::Instant::now();
    let fps = u64::from(format.fps);
    let blocks = count * 50 / fps;
    let images = async {
        let mut frame = Packet {
            pts: 0,
            data: picture,
        };
        for i in 0..count {
            if hide_first > 0 && i == hide_first {
                timeout(Duration::from_secs(3), async {
                    loop {
                        let s = stream.stats.lock().clone();
                        if s.hidden == hide_first && s.audio > 0 {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                })
                .await?;
                ensure!(stream.stats.lock().frames == 0);
                ensure!(
                    stream
                        .frames
                        .lock()
                        .present(Instant::now() + Duration::from_secs(5))
                        .0
                        .is_none()
                );
                stream
                    .hidden
                    .store(false, std::sync::atomic::Ordering::Relaxed);
            }
            frame.pts = i * 1_000_000 / fps;
            tokio::time::sleep_until(start + Duration::from_micros(frame.pts)).await;
            Kind::Video.write(&mut image, &frame).await?;
        }
        Ok::<_, anyhow::Error>(())
    };
    let samples = async {
        let mut frame = Packet {
            pts: 0,
            data: [64, 3, 192, 252].repeat(960),
        };
        for i in 0..blocks {
            frame.pts = i * 20_000;
            tokio::time::sleep_until(start + Duration::from_micros(frame.pts)).await;
            Kind::Audio.write(&mut audio, &frame).await?;
        }
        Ok::<_, anyhow::Error>(())
    };
    tokio::try_join!(images, samples)?;
    timeout(Duration::from_secs(5), async {
        loop {
            if receiver.is_finished() {
                bail!("viewer exited before last frame");
            }
            let stats = stream.stats.lock().clone();
            if stats.frames + stats.late + stats.hidden == count
                && stats.audio == blocks
                && stats.last_sound.is_some()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(12)).await;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .with_context(|| {
        let stats = stream.stats.lock();
        format!(
            "Frames {} of {count}, audio {} of {blocks}, sound {}",
            stats.frames,
            stats.audio,
            stats.last_sound.is_some()
        )
    })??;
    let stats = stream.stats.lock().clone();
    ensure!(stats.frames > 0 && stats.hidden == hide_first);
    // Debug H.264 conversion may take longer than one frame period. Every
    // input must still be accounted for. The release benchmark is stricter.
    if !cfg!(debug_assertions) {
        ensure!(stats.late == 0, "late frames: {}", stats.late);
    }
    println!(
        "Rendered {} pictures and skipped {} late conversions",
        stats.frames, stats.late
    );
    println!(
        "{count} frames, {blocks} PCM packets, {:.2} Mbps in {:.2}s",
        bytes as f64 * fps as f64 * 8. / 1e6,
        start.elapsed().as_secs_f64()
    );
    ensure!(
        stream
            .frames
            .lock()
            .present(Instant::now() + Duration::from_secs(1))
            .0
            .context("last image")?
            .size
            == [w, h]
    );
    receiver.abort();
    let _ = receiver.await;
    timeout(Duration::from_secs(3), sender.closed()).await?;
    Ok(())
}
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn avc_and_pcm_to_minimized_window() -> Result<()> {
    synthetic_cast(
        Format {
            width: 1280,
            height: 720,
            fps: 30,
            audio: true,
            pc_sound: false,
            mic: false,
        },
        12,
        0,
    )
    .await
}
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn avc_resumes_after_background_audio_without_repairing() -> Result<()> {
    synthetic_cast(
        Format {
            width: 1280,
            height: 720,
            fps: 30,
            audio: true,
            pc_sound: false,
            mic: false,
        },
        18,
        8,
    )
    .await
}
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "Sustained 1080p60 decoder and transport benchmark, release only"]
async fn full_hd_60() -> Result<()> {
    synthetic_cast(
        Format {
            width: 1920,
            height: 1080,
            fps: 60,
            audio: true,
            pc_sound: false,
            mic: false,
        },
        1800,
        0,
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "Decline system sharing in the isolated emulator"]
async fn emulator_denial() -> Result<()> {
    let mut view = avd_view().await?;
    println!("Waiting for simulated refusal");
    let result = timeout(Duration::from_secs(60), view.wait()).await?;
    ensure!(result.is_err(), "session must not start after denial");
    ensure!(
        timeout(Duration::from_secs(12), view.connection.accept_uni())
            .await?
            .is_err(),
        "unexpected media after denial"
    );
    Ok(())
}
