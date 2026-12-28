//! Windows server + actual headset networking library over localhost.
//! Synthetic is only defined in test builds. It never opens a display DC,
//! accepts OS input or invokes FFmpeg. The production H.264 path is used.
use super::*;
use crate::{
    video::Backend,
    windows::{Area, Kind},
};
use orbit_quest::{Network, Stage};
use orbit_wire::{Interruption, Quality};

const AREA: Area = Area {
    left: 10,
    top: 15,
    width: 320,
    height: 180,
};
static SOURCES: Mutex<[Result<Area, Interruption>; 3]> = Mutex::new([Ok(AREA); 3]);
pub(crate) fn source(id: usize) -> Result<Area, Interruption> {
    match id {
        0..=2 => SOURCES.lock()[id],
        3 => Ok(AREA),
        4 => Ok(Area {
            width: 1600,
            height: 900,
            ..AREA
        }),
        5 | 6 => Ok(Area {
            width: 1280,
            height: 720,
            ..AREA
        }),
        _ => Err(Interruption::Closed),
    }
}

/// Animated grid with a moving vertical selection. Every colour and movement
/// comes from the test, with no Windows device context or display enumeration.
pub(crate) struct Pattern {
    pixels: Vec<u8>,
    width: usize,
    step: usize,
    id: usize,
}
impl Pattern {
    pub fn new(id: usize, w: usize, h: usize) -> Self {
        let mut pixels = vec![0u8; w * h * 4];
        for (i, p) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let base = if (i % w) % 64 < 2 || (i / w) % 40 < 2 {
                95
            } else {
                22
            };
            *p = [base + 10, base + (id * 9) as u8, base, 255];
        }
        Self {
            pixels,
            width: w,
            step: 0,
            id,
        }
    }
    pub fn advance(&mut self) -> &[u8] {
        let w = self.width;
        let old = self.step * 9 % (w - 32);
        self.step += 1;
        let x = self.step * 9 % (w - 32);
        for (i, row) in self
            .pixels
            .as_chunks_mut::<4>()
            .0
            .chunks_exact_mut(w)
            .enumerate()
        {
            for (j, p) in row[old..old + 32].iter_mut().enumerate() {
                let base = if (old + j) % 64 < 2 || i % 40 < 2 {
                    95
                } else {
                    22
                };
                *p = [base + 10, base + (self.id * 9) as u8, base, 255];
            }
            row[x..x + 32].fill([156, 235, 174, 255]);
        }
        &self.pixels
    }
}
fn share() -> Share {
    let plans = (0..3)
        .map(|id| {
            let source = Source {
                label: format!("Synthetic {id}"),
                area: AREA,
                kind: Kind::Synthetic(id),
            };
            Plan {
                mode_epoch: None,
                panel: Plan::panel(&source, id, 320, 30, 2500),
                source,
                backend: Backend::Cpu,
                ffmpeg: None,
                adaptive: false,
                desktop_duplication: false,
                graphics_capture: false,
            }
        })
        .collect();
    Share {
        pcvr: None,
        game_rate: None,
        game_video: Default::default(),
        plans,
        name: "Local".into(),
        lan: Lan {
            name: "Test".into(),
            ip: Ipv4Addr::LOCALHOST,
            mask: Ipv4Addr::new(255, 0, 0, 0),
        },
        input: false,
        mirror: false,
        audio: false,
        reconnect: false,
    }
}
async fn wait_for(name: &str, mut condition: impl FnMut() -> bool) {
    let result = timeout(Duration::from_secs(4), async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(6)).await;
        }
    })
    .await;
    assert!(result.is_ok(), "server/client transition failed • {name}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_pc_and_headset_isolate_recover_resize_throttle_and_close() -> Result<()> {
    timeout(Duration::from_secs(16), exercise()).await?
}
async fn exercise() -> Result<()> {
    *SOURCES.lock() = [Ok(AREA); 3];
    let cfg = share();
    let (ep, cert) = link::listen((Ipv4Addr::LOCALHOST, 0).into())?;
    let mut client = Network::new(tokio::runtime::Handle::current());
    client.loopback(cert, ep.local_addr()?.port());
    let conn = ep.accept().await.unwrap().await?;
    let state = Arc::new(Mutex::new(Status::init(3)));
    let meters = state.lock().meters.clone();
    let host_state = state.clone();
    let (_gate, rx) = watch::channel(false);
    let server =
        tokio::spawn(
            async move { authorize(Ipv4Addr::LOCALHOST, &cfg, &conn, host_state, rx).await },
        );
    wait_for("the two independently produced codes match",||{
        matches!((&state.lock().phase,&*client.shared.phase.lock()),(Phase::Verify(_,s),Stage::Confirm(c)) if s==c)
    }).await;
    client.send(Client::Confirm);
    assert!(meters.iter().all(|m| m.lock().frames == 0));
    state.lock().approval.take().unwrap().send(true).unwrap();
    wait_for("all 3 panels are live", || {
        meters.iter().all(|m| m.lock().frames >= 2)
    })
    .await;
    assert!(
        client
            .shared
            .panels_v2
            .load(std::sync::atomic::Ordering::Relaxed)
    );
    assert!(
        !client
            .shared
            .input
            .load(std::sync::atomic::Ordering::Relaxed)
    );
    assert!(
        client
            .shared
            .cast_link
            .load(std::sync::atomic::Ordering::Acquire)
    );
    client.send(Client::OpenCast);
    wait_for("desktop to Cast request", || {
        state.lock().cast_requested.is_some()
    })
    .await;
    {
        let mut s = state.lock();
        assert!(!s.input_requested && !s.casting && !s.pcvr);
        assert!(s.cast_requested.take().is_some());
    }
    client.send(Client::OpenCast);
    client.send(Client::RequestInput);
    wait_for("permission request", || state.lock().input_requested).await;
    {
        let mut s = state.lock();
        assert!(
            s.cast_requested.is_none(),
            "Repeated requests are coalesced"
        );
        s.input_requested = false;
        s.declined = true;
    }
    wait_for("declined", || {
        client
            .shared
            .declined
            .load(std::sync::atomic::Ordering::Acquire)
    })
    .await;
    assert!(
        !client
            .shared
            .input
            .load(std::sync::atomic::Ordering::Relaxed)
    );
    SOURCES.lock()[1] = Err(Interruption::Minimized);
    wait_for("minimized", || {
        client.shared.panels[1].lock().issue() == Some(Interruption::Minimized)
    })
    .await;
    let base = meters[0].lock().frames;
    wait_for("unaffected monitor still produces frames", || {
        meters[0].lock().frames >= base + 3
    })
    .await;
    assert!(client.shared.panels[1].lock().peek().is_none());
    SOURCES.lock()[1] = Ok(Area {
        width: 128,
        height: 320,
        ..AREA
    });
    wait_for("resize", || {
        client.shared.panels[1].lock().issue() == Some(Interruption::Resizing)
    })
    .await;
    wait_for("first IDR after resize", || {
        let q = client.shared.panels[1].lock();
        q.issue().is_none() && q.peek().is_some_and(|f| f.key)
    })
    .await;
    client.send(Client::View {
        visible: 2,
        quality: Quality::Saver,
    });
    wait_for("only one 20 fps stream", || {
        meters[1].lock().target_fps == 20
            && [0, 2].iter().all(|&id: &usize| {
                client.shared.panels[id].lock().issue() == Some(Interruption::Standby)
            })
    })
    .await;
    let old = meters[2].lock().frames;
    let base = meters[1].lock().frames;
    wait_for("side monitor no longer sends", || {
        meters[1].lock().frames >= base + 3
    })
    .await;
    assert_eq!(meters[2].lock().frames, old);
    client.send(Client::View {
        visible: 7,
        quality: Quality::Native,
    });
    wait_for("native caps and all returned", || {
        meters[1].lock().target_fps == 30
            && client
                .shared
                .panels
                .iter()
                .all(|q| q.lock().issue().is_none())
    })
    .await;
    client.pause(true);
    wait_for("all paused", || {
        client
            .shared
            .panels
            .iter()
            .all(|q| q.lock().issue() == Some(Interruption::Standby))
    })
    .await;
    client.pause(false);
    wait_for("all resumed", || {
        client
            .shared
            .panels
            .iter()
            .all(|q| q.lock().issue().is_none())
    })
    .await;
    SOURCES.lock()[2] = Err(Interruption::Closed);
    wait_for("closed", || {
        client.shared.panels[2].lock().issue() == Some(Interruption::Closed)
    })
    .await;
    SOURCES.lock()[2] = Ok(AREA);
    let old = meters[2].lock().frames;
    let base = meters[0].lock().frames;
    wait_for(
        "a different window cannot silently replace the closed one",
        || meters[0].lock().frames >= base + 6,
    )
    .await;
    assert_eq!(meters[2].lock().frames, old);
    assert!(matches!(&*client.shared.phase.lock(), Stage::Live(_)));
    client.send(Client::Goodbye);
    server.await??;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn network_loss_requires_two_fresh_decisions_and_goodbye_closes_listener() -> Result<()> {
    timeout(Duration::from_secs(10),async {
        let local=Ipv4Addr::LOCALHOST;
        let mut cfg=share();
        cfg.reconnect=true;
        cfg.input=true;
        cfg.plans.truncate(1);
        cfg.plans[0].source.kind=Kind::Synthetic(3);
        let state=Arc::new(Mutex::new(Status::init(1)));
        let live=state.clone();
        let (ep,cert)=link::listen((local,0).into())?;
        let port=ep.local_addr()?.port();
        let (input,_)=watch::channel(true);
        let gate=input.clone();
        let server=tokio::spawn(async move{accept_clients(&cfg,live,gate,&ep,|ip|ip.is_loopback()).await});
        let peer=orbit_wire::discovery::Candidate{ip:local,name:"Test".into(),cert:cert.clone()};
        let (_old_ep,old,proof)=Pending::connect(&peer,port).await?;
        wait_for("first approval",||matches!(&state.lock().phase,Phase::Verify(_,code) if *code==proof.code)).await;
        state.lock().approval.take().unwrap().send(true).unwrap();
        let (first,_old_ctrl)=proof.confirm().await?;
        assert!(first.input);
        wait_for("old stream established",||matches!(state.lock().phase,Phase::Connected(_))).await;
        old.close(5u8.into(),b"simulated lost link");
        wait_for("recovery window",||matches!(state.lock().phase,Phase::Reconnecting(..))).await;
        assert!(!*input.borrow());
        let mut second=Network::new(tokio::runtime::Handle::current());
        second.loopback(cert,port);
        wait_for("new handshake",||matches!((&state.lock().phase,&*second.shared.phase.lock()),(Phase::Verify(_,a),Stage::Confirm(b)) if a==b)).await;
        assert_eq!(state.lock().meters[0].lock().frames,0);
        second.send(Client::Confirm);
        wait_for("waiting for host approval",||matches!(*second.shared.phase.lock(),Stage::Waiting)).await;
        assert_eq!(state.lock().meters[0].lock().frames,0);
        state.lock().approval.take().unwrap().send(true).unwrap();
        wait_for("new session is view-only",||matches!(&*second.shared.phase.lock(),Stage::Live(s) if !s.input)).await;
        assert!(!second.shared.input.load(std::sync::atomic::Ordering::Relaxed));
        drop(second);
        server.await??;
        assert!(!*input.borrow());
        Ok::<(),anyhow::Error>(())
    }).await?
}

/// Deliberately separate from fast unit tests. Run using Check.ps1 -Media.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "release-mode, 3 high-resolution synthetic video streams"]
async fn full_size_video() -> Result<()> {
    timeout(Duration::from_secs(90), exercise_video()).await?
}

async fn exercise_video() -> Result<()> {
    use openh264::{decoder::Decoder, formats::YUVSource};
    let mut cfg = share();
    for (id, plan) in cfg.plans.iter_mut().enumerate() {
        plan.source.kind = Kind::Synthetic(4 + id);
        plan.source.area = source(4 + id).unwrap();
        plan.panel = Plan::panel(&plan.source, id, 1600, 30, 12000);
    }
    let dimensions = [(1600, 900), (1280, 720), (1280, 720)];
    let (ep, cert) = link::listen((Ipv4Addr::LOCALHOST, 0).into())?;
    let mut client = Network::new(tokio::runtime::Handle::current());
    client.loopback(cert, ep.local_addr()?.port());
    let conn = ep.accept().await.unwrap().await?;
    let state = Arc::new(Mutex::new(Status::init(3)));
    let meters = state.lock().meters.clone();
    let live = state.clone();
    let (_gate, rx) = watch::channel(false);
    let server =
        tokio::spawn(async move { authorize(Ipv4Addr::LOCALHOST, &cfg, &conn, live, rx).await });
    wait_for("approval", || {
        matches!((&state.lock().phase,&*client.shared.phase.lock()),
            (Phase::Verify(_,s),Stage::Confirm(c)) if s==c)
    })
    .await;
    client.send(Client::Confirm);
    state.lock().approval.take().unwrap().send(true).unwrap();
    wait_for("video session", || {
        matches!(*client.shared.phase.lock(), Stage::Live(_))
    })
    .await;
    let mut decoders = [Decoder::new()?, Decoder::new()?, Decoder::new()?];
    let mut decoded_total = [0u32; 3];
    for (visible, quality, seconds) in [
        (7, Quality::Native, 6u64),
        (1, Quality::Saver, 4),
        (7, Quality::Balanced, 5),
        (4, Quality::Native, 4),
        (7, Quality::Native, 6),
    ] {
        client.send(Client::View { visible, quality });
        wait_for("encoding policy", || {
            meters.iter().enumerate().all(|(id, m)| {
                let stats = m.lock();
                if visible & (1 << id) == 0 {
                    stats.issue == Some(Interruption::Standby)
                        && client.shared.panels[id].lock().issue() == Some(Interruption::Standby)
                } else {
                    let bitrate = if id == 0 { 12000 } else { 4000 };
                    (stats.target_fps, stats.kbps) == quality.limit(30, bitrate)
                        && stats.issue.is_none()
                }
            })
        })
        .await;
        let mut count = [0u32; 3];
        let mut keys = [0u32; 3];
        let mut movement = [false; 3];
        let mut last_position = [None; 3];
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(seconds) {
            for id in 0..3 {
                let frame = client.shared.panels[id].lock().pop();
                let Some(frame) = frame else { continue };
                assert_ne!(visible & (1 << id), 0, "hidden panel delivered a frame");
                keys[id] += u32::from(frame.key);
                let Some(image) = decoders[id].decode(&frame.data)? else {
                    continue;
                };
                let (w, h) = image.dimensions();
                assert_eq!((w, h), dimensions[id]);
                let row = (h / 2) * image.strides().0;
                let x = image.y()[row..row + w]
                    .iter()
                    .position(|v| *v > 175)
                    .expect("lost the moving marker");
                if last_position[id].is_some_and(|p| p != x) {
                    movement[id] = true
                }
                last_position[id] = Some(x);
                count[id] += 1;
                decoded_total[id] += 1;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        println!(
            "synthetic {seconds}s {quality:?} visible={visible:03b} decoded={count:?} keys={keys:?}"
        );
        for id in 0..3 {
            if visible & (1 << id) != 0 {
                assert!(
                    count[id] >= 10 && keys[id] >= 1 && movement[id],
                    "no continuous video on {id}"
                );
            } else {
                assert_eq!(count[id], 0);
            }
        }
        if visible == 4 {
            client.pause(true);
            wait_for("pause under load", || {
                client
                    .shared
                    .panels
                    .iter()
                    .all(|p| p.lock().issue() == Some(Interruption::Standby))
            })
            .await;
            client.pause(false);
        }
    }
    println!("full_size_video total={decoded_total:?}");
    client.send(Client::Goodbye);
    server.await??;
    Ok(())
}

/// Same isolated fixture as the encoder test, this time including production
/// pacing, QUIC, decoder receipts, the wire queue and real software decode.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "requires tools/test_nvenc.py, NVIDIA and ffmpeg with gfxcapture"]
async fn nvenc_over_loopback() -> Result<()> {
    timeout(Duration::from_secs(12), exercise_nvenc()).await?
}
async fn exercise_nvenc() -> Result<()> {
    use openh264::{decoder::Decoder, formats::YUVSource};
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowTextW;
    let hwnd = std::env::var("ORBIT_TEST_WINDOW")?.parse::<usize>()?;
    let pid = std::env::var("ORBIT_TEST_PID")?.parse::<u32>()?;
    let mut name = [0u16; 80];
    let length = unsafe { GetWindowTextW(hwnd as _, name.as_mut_ptr(), name.len() as i32) };
    ensure!(
        length > 0
            && String::from_utf16_lossy(&name[..length as usize])
                == "OrbitDesk Internal Test Surface",
        "unexpected test window"
    );
    let mut cfg = share();
    cfg.plans.truncate(1);
    let plan = &mut cfg.plans[0];
    plan.source.kind = Kind::Window { hwnd, pid };
    plan.source.area = plan
        .source
        .inspect()
        .map_err(|e| anyhow::anyhow!("Synthetic window: {e:?}"))?;
    ensure!((plan.source.area.width, plan.source.area.height) == (3440, 1440));
    plan.panel = Plan::panel(&plan.source, 0, 3440, 72, 56000);
    plan.backend = Backend::Nvidia;
    plan.graphics_capture = true;
    plan.adaptive = true;
    plan.ffmpeg = Some(std::env::var("ORBIT_FFMPEG")?.into());
    let (ep, cert) = link::listen((Ipv4Addr::LOCALHOST, 0).into())?;
    let mut client = Network::new(tokio::runtime::Handle::current());
    client.loopback(cert, ep.local_addr()?.port());
    let conn = ep.accept().await.unwrap().await?;
    let state = Arc::new(Mutex::new(Status::init(1)));
    let meter = state.lock().meters[0].clone();
    let live = state.clone();
    let (_gate, rx) = watch::channel(false);
    let server =
        tokio::spawn(async move { authorize(Ipv4Addr::LOCALHOST, &cfg, &conn, live, rx).await });
    wait_for("approval", || {
        matches!((&state.lock().phase,&*client.shared.phase.lock()),
            (Phase::Verify(_,s),Stage::Confirm(c)) if s==c)
    })
    .await;
    client.send(Client::Confirm);
    state.lock().approval.take().unwrap().send(true).unwrap();
    let mut dec = Decoder::new()?;
    let mut count = 0u32;
    let mut keys = 0u32;
    let mut start = None;
    let mut moved = false;
    let mut wait_us = vec![];
    let mut decode_us = vec![];
    let mut gaps = vec![];
    let mut prev_arrival = None::<Instant>;
    let mut peak_drop = 0;
    let mut last_drop = 0;
    let mut last_poll = Instant::now();
    let mut max_idle = 0u128;
    let duration = Duration::from_secs(if std::env::var_os("ORBIT_LONG_TEST").is_some() {
        9
    } else {
        4
    });
    let mut prev = None;
    loop {
        let (frame, drops) = {
            let mut q = client.shared.panels[0].lock();
            (q.pop(), q.drops)
        };
        let interval = last_poll.elapsed().as_micros();
        last_poll = Instant::now();
        max_idle = max_idle.max(interval);
        if drops > last_drop {
            peak_drop = peak_drop.max(drops - last_drop);
            println!(
                "QUEUE drop={} since last poll={}us at frame={count} last_decode={:?}us",
                drops - last_drop,
                interval,
                decode_us.last()
            );
            last_drop = drops;
        }
        if let Some(frame) = frame {
            wait_us.push(frame.arrived.elapsed().as_micros());
            if let Some(prev) = prev_arrival.replace(frame.arrived) {
                gaps.push(frame.arrived.saturating_duration_since(prev).as_micros());
            }
            let at = Instant::now();
            let Some(image) = dec.decode(&frame.data)? else {
                continue;
            };
            decode_us.push(at.elapsed().as_micros());
            ensure!(image.dimensions() == (3440, 1440), "unexpected resolution");
            let row = image.strides().0 * 20;
            if let Some(x) = image.y()[row..row + 3440].iter().position(|v| *v > 160) {
                moved |= prev.is_some_and(|p| p != x);
                prev = Some(x);
            }
            count += 1;
            keys += u32::from(frame.key);
            let elapsed = start.get_or_insert_with(Instant::now).elapsed();
            if elapsed > duration {
                let fps = (count - 1) as f32 / elapsed.as_secs_f32();
                let stats = meter.lock().clone();
                let drops = client.shared.panels[0].lock().drops;
                for (metric, series) in [
                    ("queue", &mut wait_us),
                    ("decode", &mut decode_us),
                    ("arrival", &mut gaps),
                ] {
                    if !series.is_empty() {
                        series.sort_unstable();
                        let n = series.len();
                        println!(
                            "{metric} us median={} p95={} p99={} max={}",
                            series[n / 2],
                            series[n * 95 / 100],
                            series[n * 99 / 100],
                            series[n - 1]
                        );
                    }
                }
                println!(
                    "desktop max poll={max_idle}us peak loss={peak_drop} sent={}",
                    stats.frames
                );
                println!(
                    "NVENC -> QUIC -> headset queue -> OpenH264: 3440x1440 {fps:.1} fps, {count} decoded {keys} IDRs, moving={moved}, resets={} drops={drops}",
                    stats.resets
                );
                ensure!(
                    stats.encoder == "NVENC • D3D11" && stats.warning.is_empty(),
                    "unexpected fallback {}",
                    stats.warning
                );
                ensure!(keys >= 2 && count > 60 && moved, "stream not progressing");
                break;
            }
        } else {
            ensure!(!server.is_finished(), "early shutdown");
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }
    client.send(Client::Goodbye);
    server.await??;
    Ok(())
}

/// Actual Windows host, matching eight-digit challenge, OrbitDesk's Quest
/// networking crate, local HEVC decoder, and the installed SteamVR driver.
/// Only head and controller input are synthetic. No headset or LAN listener.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "explicit local SteamVR test with NVIDIA GPU; launches SteamVR"]
async fn pcvr_loopback() -> Result<()> {
    pcvr_exercise(None).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "opt-in: dedicated SteamVR, synthetic monitors, NVENC and both clients"]
async fn pcvr_roundtrip() -> Result<()> {
    pcvr_exercise(Some(false)).await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    pcvr_exercise(Some(true)).await
}

async fn ready_mode(client: &mut Network, epoch: u32) -> Result<()> {
    let deadline = Instant::now();
    loop {
        let phase = client.shared.phase.lock().clone();
        match phase {
            Stage::Live(s) if s.mode_epoch == Some(epoch) => {
                ensure!(s.pcvr == (epoch % 2 == 1));
                ensure!(!s.input);
                client.mode_ready(&s);
                println!(
                    "LOOP epoch={epoch} pcvr={} panels={} elapsed={:.2}ms",
                    s.pcvr,
                    s.panels.len(),
                    deadline.elapsed().as_secs_f32() * 1000.
                );
                return Ok(());
            }
            Stage::Error(e) => bail!("mode {epoch} failed: {e}"),
            _ => ensure!(
                deadline.elapsed() < Duration::from_secs(8),
                "timeout awaiting handoff {epoch}"
            ),
        }
        tokio::time::sleep(Duration::from_millis(3)).await;
    }
}

async fn pcvr_exercise(first_game: Option<bool>) -> Result<()> {
    use crate::pcvr::test_decoder::Decoder;
    use openh264::formats::YUVSource;
    use orbit_pcvr::{Tracking, View, buttons};
    use std::sync::atomic::Ordering;
    ensure!(
        std::env::var("ORBIT_STEAMVR_PROBE").as_deref() == Ok("1"),
        "manual opt in required"
    );
    let mut cfg = share();
    cfg.game_video.hevc = true;
    cfg.game_video.adaptive = true;
    if first_game.is_some() {
        *SOURCES.lock() = [Ok(AREA); 3];
        cfg.game_rate = Some(orbit_pcvr::DEFAULT_MBPS);
    } else {
        cfg.pcvr = Some(orbit_pcvr::DEFAULT_MBPS);
        cfg.plans.clear();
    }
    let (ep, cert) = link::listen((Ipv4Addr::LOCALHOST, 0).into())?;
    let mut client = Network::new(tokio::runtime::Handle::current());
    client.loopback(cert, ep.local_addr()?.port());
    let conn = ep.accept().await.unwrap().await?;
    let state = Arc::new(Mutex::new(Status::init(cfg.plans.len().max(1))));
    let live = state.clone();
    let (_gate, rx) = watch::channel(false);
    let server =
        tokio::spawn(async move { authorize(Ipv4Addr::LOCALHOST, &cfg, &conn, live, rx).await });
    wait_for("PCVR codes", || {
        matches!((&state.lock().phase,&*client.shared.phase.lock()),
        (Phase::Verify(_,s),Stage::Confirm(c)) if s==c)
    })
    .await;
    assert_eq!(
        client.shared.pcvr.load(Ordering::Acquire),
        first_game.is_none()
    );
    assert_eq!(
        client.shared.handoff.load(Ordering::Acquire),
        first_game.is_some()
    );
    let desktop_meters = state.lock().meters.clone();
    client.send(if first_game == Some(true) {
        Client::ConfirmSteam
    } else {
        Client::Confirm
    });
    state.lock().approval.take().unwrap().send(true).unwrap();
    if let Some(start_game) = first_game {
        if !start_game {
            wait_for("desktop streams before VR", || {
                desktop_meters.iter().all(|m| m.lock().frames > 1)
            })
            .await;
            ensure!(client.switch(true));
        }
        ready_mode(&mut client, 1).await?;
        if start_game {
            ensure!(
                desktop_meters.iter().all(|m| m.lock().frames == 0),
                "Desktop sent before direct VR"
            );
        }
    }
    wait_for(
        "PCVR session",
        || matches!(&*client.shared.phase.lock(),Stage::Live(s) if s.pcvr&&!s.input&&!s.mirror),
    )
    .await;
    let mut t = Tracking {
        ipd: 0.06773,
        fov: [
            [-1.3763818, 0.8390996, -1.4281479, 0.96568877],
            [-0.8390996, 1.3763818, -1.4281479, 0.96568877],
        ],
        ..Tracking::default()
    };
    t.head.position = [0., 1.62, 0.];
    for (i, c) in t.hands.iter_mut().enumerate() {
        c.pose.position = [if i == 0 { -0.24 } else { 0.24 }, 1.20, -0.43];
        c.buttons = buttons::TRACKED;
    }
    let start = Instant::now();
    let mut first = None;
    let (keys_tx, mut keys_rx) = mpsc::channel::<bytes::Bytes>(12);
    // MediaCodec on Quest runs on a separate thread. Keep desktop HEVC
    // validation off the tracking and receive loop as well.
    let validator = tokio::task::spawn_blocking(move || -> Result<(u32, bool)> {
        let decoder = Decoder::new()?;
        let mut keys = 0u32;
        let mut varied = false;
        while let Some(data) = keys_rx.blocking_recv() {
            let decoded = decoder.decode(&data)?;
            assert_eq!(
                decoded.dimensions(),
                (orbit_pcvr::WIDTH as usize, orbit_pcvr::HEIGHT as usize)
            );
            let y = decoded.y().iter().step_by(101).copied();
            varied |= y.clone().max().unwrap().saturating_sub(y.min().unwrap()) > 20;
            keys += 1;
        }
        Ok((keys, varied))
    });
    let mut samples = Vec::new();
    let mut paused = false;
    let mut resumed = false;
    let mut next = Instant::now();
    let mut last_msg = String::new();
    let mut sent = std::collections::VecDeque::new();
    let mut counts = [0u32; 2];
    let mut measurements = [Vec::new(), Vec::new()];
    while start.elapsed() < Duration::from_secs(50) {
        if server.is_finished() {
            server.await??;
            bail!("SteamVR ended early");
        }
        let msg = state.lock().note.clone();
        if last_msg != msg {
            println!("LOOP status {msg}");
            last_msg = msg;
        }
        if let Some(at) = first {
            let elapsed = Instant::now().saturating_duration_since(at);
            if elapsed > Duration::from_secs(6) && !paused {
                client.pause(true);
                paused = true;
            }
            if elapsed > Duration::from_millis(6500) && !resumed {
                ensure!(state.lock().paused, "host did not pause");
                client.pause(false);
                resumed = true;
            }
            if elapsed > Duration::from_secs(13) {
                break;
            }
        }
        let now = Instant::now();
        if now >= next && (!paused || resumed) {
            t.seq = t.seq.wrapping_add(1);
            let theta = start.elapsed().as_secs_f32() * 1.25;
            t.head.position[0] = 0.014 * theta.sin();
            t.head.velocity[0] = 0.0175 * theta.cos();
            // Exercise the real network + IPC + Valve skeleton path, with
            // deterministic test poses, then revert to physical controllers.
            if first.is_some() {
                for i in 0..2 {
                    let optical = !resumed || i == 0;
                    let mut joints = [orbit_pcvr::skeleton::Joint::default(); 25];
                    for (n, j) in joints.iter_mut().enumerate() {
                        j.position = glam::Vec3::new(
                            (n / 5) as f32 * 0.016 - 0.032,
                            0.,
                            0.14 - (n % 5) as f32 * 0.03,
                        );
                        j.orientation =
                            glam::Quat::from_rotation_x(theta.sin() * 0.32 * n as f32 / 25.);
                    }
                    t.hands[i].buttons =
                        buttons::TRACKED | if optical { buttons::OPTICAL } else { 0 };
                    t.fingers[i] = if optical {
                        orbit_pcvr::skeleton::PackedHand::pack(&joints).unwrap()
                    } else {
                        Default::default()
                    };
                }
            }
            client.tracking(&t);
            sent.push_back((t.seq, now));
            if sent.len() > 96 {
                sent.pop_front();
            }
            next += Duration::from_nanos(1_000_000_000 / 72);
            if now.saturating_duration_since(next) > Duration::from_millis(14) {
                next = now + Duration::from_millis(14);
            }
        }
        let picture = client.shared.panels[0].lock().pop();
        if let Some(frame) = picture {
            let (view, data) = View::split(&frame.data).context("PCVR metadata")?;
            if let Some((_, at)) = sent.iter().find(|(seq, _)| *seq == view.seq) {
                samples.push(at.elapsed().as_secs_f32() * 1000.);
            }
            if frame.key {
                keys_tx.try_send(bytes::Bytes::copy_from_slice(data))?;
            }
            first.get_or_insert_with(Instant::now);
            counts[usize::from(resumed)] += 1;
            if resumed || !paused {
                measurements[usize::from(resumed)].push(Instant::now());
            }
        } else {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }
    let m = state.lock().meters[0].clone();
    let vr_drops = client.shared.panels[0].lock().drops;
    if first_game.is_some() {
        ensure!(client.switch(false));
        ready_mode(&mut client, 2).await?;
        wait_for("three restored desktop streams", || {
            let s = state.lock();
            !s.pcvr && s.meters.len() == 3 && s.meters.iter().all(|m| m.lock().frames >= 2)
        })
        .await;
        for i in 0..3 {
            let frame = client.shared.panels[i]
                .lock()
                .pop()
                .context("missing resumed panel")?;
            ensure!(View::split(&frame.data).is_none());
        }
        state.lock().requested_mode = Some(true);
        wait_for("desktop invitation from PC", || {
            client.shared.offer.load(Ordering::Acquire)
        })
        .await;
        ensure!(!client.shared.pcvr.load(Ordering::Acquire));
        ensure!(client.switch(true));
        ready_mode(&mut client, 3).await?;
        let reentry = Instant::now();
        t.seq = 0;
        loop {
            t.seq += 1;
            client.tracking(&t);
            if let Some(frame) = client.shared.panels[0].lock().pop() {
                let (tag, _) = View::split(&frame.data).context("missing resumed SBS")?;
                ensure!(tag.seq > 0 && tag.seq <= t.seq && frame.key);
                println!(
                    "LOOP first re-entry keyframe {:.1}ms",
                    reentry.elapsed().as_secs_f32() * 1000.
                );
                break;
            }
            ensure!(
                reentry.elapsed() < Duration::from_secs(8),
                "no VR on reentry"
            );
            tokio::time::sleep(Duration::from_millis(13)).await;
        }
        state.lock().requested_mode = Some(false);
        ready_mode(&mut client, 4).await?;
        wait_for("desktop again", || state.lock().meters.len() == 3).await;
    }
    client.send(Client::Goodbye);
    timeout(Duration::from_secs(3), server).await???;
    drop(keys_tx);
    let (keys, varied) = validator.await??;
    samples.sort_by(f32::total_cmp);
    ensure!(!samples.is_empty(), "no PCVR data");
    let m = m.lock();
    // Only the explicit pause separates intervals. Include every other
    // stall, even one >300ms, and count intervals rather than endpoints.
    ensure!(
        measurements.iter().all(|v| v.len() >= 2),
        "empty playback interval"
    );
    let mut gaps = measurements
        .iter()
        .flat_map(|v| v.windows(2).map(|p| p[1] - p[0]))
        .collect::<Vec<_>>();
    gaps.sort_unstable();
    let period = gaps.iter().sum::<Duration>();
    let fps = gaps.len() as f32 / period.as_secs_f32();
    println!(
        "LOOP arrival gap median={:.1}ms p95={:.1}ms max={:.1}ms",
        gaps[gaps.len() / 2].as_secs_f32() * 1000.,
        gaps[gaps.len() * 95 / 100].as_secs_f32() * 1000.,
        gaps[gaps.len() - 1].as_secs_f32() * 1000.
    );
    println!(
        "LOOP before_pause={} resumed={} IDRs={keys} varied={varied} fps={fps:.1} dropped={} resets={} pose_to_packet_median={:.1}ms p95={:.1}ms",
        counts[0],
        counts[1],
        vr_drops,
        m.resets,
        samples[samples.len() / 2],
        samples[samples.len() * 95 / 100]
    );
    ensure!(
        varied
            && keys > 1
            && counts[0] > 100
            && counts[1] > 100
            && samples.len() > 300
            && fps > 50.
            && vr_drops < 80,
        "incomplete loop"
    );
    Ok(())
}
