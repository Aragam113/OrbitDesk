//! Full client over real loopback UDP and QUIC. The PC fixture only generates
//! colour bars. No discovery, desktop capture, ADB, input injection or speakers.
use super::*;
use openh264::{
    decoder::Decoder,
    encoder::Encoder,
    formats::{BgraSliceU8, YUVBuffer, YUVSource},
};
use orbit_wire::{AUDIO_SAMPLES, Button, Panel};
use zune_jpeg::{JpegDecoder, zune_core::bytestream::ZCursor};

async fn until(condition: impl Fn() -> bool) {
    while !condition() {
        tokio::task::yield_now().await
    }
}
fn bars(id: u8) -> Result<Vec<u8>> {
    let pixels = (0..320 * 180)
        .flat_map(|i| [i as u8, id * 93, 200, 255])
        .collect::<Vec<_>>();
    let yuv = YUVBuffer::from_bgra8_source(BgraSliceU8::new(&pixels, (320, 180)));
    Ok(Encoder::new()?.encode(&yuv)?.to_vec())
}
fn mirror_fixture() -> CastFrame {
    let pixels = (0..64 * 64)
        .flat_map(|i| {
            if i < 64 * 32 {
                [15, 16, 244, 255]
            } else {
                [231, 18, 18, 255]
            }
        })
        .collect();
    CastFrame {
        w: 64,
        h: 64,
        rgba: pixels,
    }
}

#[tokio::test]
async fn retry_checks_a_fresh_list_and_never_switches_to_another_pc() {
    let ip = [192, 168, 0, 8].into();
    let a = Candidate {
        ip,
        name: "PC".into(),
        cert: vec![1, 2, 3],
    };
    let b = Candidate {
        ip: [192, 168, 0, 9].into(),
        ..a.clone()
    };
    assert!(match_retry(ip, vec![a.clone()]).unwrap().1);
    assert!(!match_retry(ip, vec![b.clone(), a.clone()]).unwrap().1);
    assert!(match_retry(ip, vec![b]).is_none());
    let client = Network::new(tokio::runtime::Handle::current());
    assert!(!client.sole_candidate(&a));
    let now = std::time::Instant::now();
    *client.shared.single.lock() = Some((now, a.clone()));
    assert!(client.sole_candidate(&a));
    assert!(!client.sole_candidate(&Candidate {
        cert: vec![4, 5, 6],
        ..a.clone()
    }));
    *client.shared.single.lock() = Some((now - Duration::from_secs(8), a.clone()));
    assert!(!client.sole_candidate(&a));
}

#[tokio::test]
async fn negotiated_quick_discovery_drives_the_actual_quest_client() -> Result<()> {
    timeout(Duration::from_secs(8), async {
        for (one_pc, one_quest) in [(true, true), (false, true), (true, false)] {
            let ip = Ipv4Addr::LOCALHOST;
            let (ep, cert) = link::listen((ip, 0).into())?;
            let peer = Candidate {
                ip,
                name: "PC".into(),
                cert,
            };
            let mut viewer = Network::new(tokio::runtime::Handle::current());
            if one_pc {
                *viewer.shared.single.lock() = Some((std::time::Instant::now(), peer.clone()));
            }
            viewer.connect_to(peer, ep.local_addr()?.port());
            let conn = ep.accept().await.unwrap().await?;
            let host = Pending::host_discovered(&conn, false, true, one_quest).await?;
            until(|| matches!(&*viewer.shared.phase.lock(),Stage::Confirm(c) if *c==host.code))
                .await;
            assert_eq!(host.quick, one_pc && one_quest);
            assert_eq!(viewer.shared.quick.load(Ordering::Acquire), host.quick);
            assert!(!viewer.shared.input.load(Ordering::Acquire));
            assert!(!viewer.shared.cast_link.load(Ordering::Acquire));
        }
        Ok(())
    })
    .await?
}
#[tokio::test]
async fn three_feeds_audio_input_pause_and_reverse_cast() -> Result<()> {
    timeout(Duration::from_secs(8), exercise()).await?
}
async fn exercise() -> Result<()> {
    let local = Ipv4Addr::LOCALHOST;
    let (ep, cert) = link::listen((local, 0).into())?;
    let mut viewer = Network::new(tokio::runtime::Handle::current());
    viewer.connect_to(
        Candidate {
            ip: local,
            name: "Test".into(),
            cert,
        },
        ep.local_addr()?.port(),
    );
    let first = ep.accept().await.unwrap();
    assert!(!first.remote_address_validated());
    first.retry().expect("QUIC retry");
    let retry = ep.accept().await.unwrap();
    assert!(retry.remote_address_validated());
    let conn = retry.await?;
    let host = Pending::host(&conn).await?;
    until(|| matches!(&*viewer.shared.phase.lock(),Stage::Confirm(code) if *code==host.code)).await;
    assert!(!viewer.shared.input.load(Ordering::Relaxed));
    let manifest = Session {
        mode_epoch: None,
        pcvr: false,
        input_prompt: true,
        desktops: true,
        input: true,
        audio: true,
        mirror: true,
        panels: (0..3)
            .map(|id| Panel {
                id,
                label: format!("Test {id}"),
                monitor: None,
                width: 320,
                height: 180,
                fps: 30,
                bitrate_kbps: 1500,
            })
            .collect(),
    };
    viewer.send(Client::Confirm);
    viewer.send(Client::Confirm); // double-trigger must not leak into session commands
    until(|| matches!(*viewer.shared.phase.lock(), Stage::Waiting)).await;
    let mut control = host.approve(&manifest).await?;
    until(|| matches!(&*viewer.shared.phase.lock(),Stage::Live(s) if *s==manifest)).await;

    let mut feeds = vec![];
    for i in 0..3 {
        let mut stream = conn.open_uni().await?;
        media::start_video(&mut stream, i, 7).await?;
        media::write_frame(&mut stream, true, &bars(i)?).await?;
        feeds.push(stream);
    }
    let mut seen = [false; 3];
    for _ in 0..3 {
        let receipt = media::Receipt::parse(&conn.read_datagram().await?).unwrap();
        assert_eq!(
            (receipt.generation, receipt.through, receipt.need_key),
            (7, 1, false)
        );
        seen[receipt.panel as usize] = true;
    }
    assert_eq!(seen, [true; 3]);
    for q in &viewer.shared.panels {
        let frame = q.lock().pop().unwrap();
        assert!(frame.key && crate::codec::parameter_sets(&frame.data).is_some());
        let mut d = Decoder::new()?;
        assert_eq!(d.decode(&frame.data)?.unwrap().dimensions(), (320, 180));
    }
    for i in [0, 2, 1, 3] {
        conn.send_datagram(media::sound(i, &[(i + 1) as i16; AUDIO_SAMPLES]))?;
    }
    let mut samples = [0; 4 * AUDIO_SAMPLES];
    loop {
        viewer.shared.sound.lock().fill(&mut samples);
        if samples[0] != 0 {
            break;
        }
        tokio::task::yield_now().await;
    }
    for (i, p) in samples.as_chunks::<AUDIO_SAMPLES>().0.iter().enumerate() {
        assert_eq!(p[0], (i + 1) as i16);
    }
    let point = Point::new(1, 0.44, 0.6);
    viewer.motion(4, point);
    assert_eq!(
        media::parse_cursor(&conn.read_datagram().await?),
        Some((4, point))
    );
    let click = Input::Button {
        at: point,
        seq: 5,
        button: Button::Left,
        down: true,
    };
    viewer.input(click.clone());
    assert_eq!(
        link::recv::<Client>(&mut control.recv).await?,
        Client::Input(click)
    );

    viewer.input(Input::Edit(orbit_wire::EditKey::Copy));
    assert_eq!(
        link::recv::<Client>(&mut control.recv).await?,
        Client::Input(Input::Edit(orbit_wire::EditKey::Copy))
    );
    viewer.send(Client::Mirror(true));
    assert_eq!(
        link::recv::<Client>(&mut control.recv).await?,
        Client::Mirror(true)
    );
    viewer.cast(mirror_fixture());
    let (n, jpeg) = media::read_mirror(conn.accept_uni().await?).await?;
    assert_eq!(n, 1);
    let mut decoder = JpegDecoder::new(ZCursor::new(&jpeg));
    let pixels = decoder.decode().unwrap();
    // OpenGL bottom-first -> desktop top-first, no horizontal flip.
    assert!(pixels[0] > 200 && pixels[2] < 30);
    assert!(pixels[pixels.len() - 1] > 200);
    viewer.pause(true);
    assert_eq!(
        link::recv::<Client>(&mut control.recv).await?,
        Client::Input(Input::ReleaseAll)
    );
    assert_eq!(
        link::recv::<Client>(&mut control.recv).await?,
        Client::Pause(true)
    );
    assert!(!viewer.can_cast());
    viewer.pause(false);
    assert_eq!(
        link::recv::<Client>(&mut control.recv).await?,
        Client::Pause(false)
    );
    link::send(&mut control.send, &Server::InputEnabled(false)).await?;
    until(|| !viewer.shared.input.load(Ordering::Relaxed)).await;
    viewer.input(Input::Text("ignored".into()));
    viewer.send(Client::Mirror(false));
    assert_eq!(
        link::recv::<Client>(&mut control.recv).await?,
        Client::Mirror(false)
    );
    conn.close(0u8.into(), b"finished");
    until(|| matches!(*viewer.shared.phase.lock(), Stage::Error(_))).await;
    assert!(viewer.shared.muted.load(Ordering::Relaxed));
    Ok(())
}

// A policy update or timeout can cancel a unidirectional stream before the
// six-byte header is delivered. A fully received invalid header is still fatal.
#[tokio::test]
async fn cancelled_header_is_local_to_one_feed() -> Result<()> {
    timeout(Duration::from_secs(5), async {
        let local = Ipv4Addr::LOCALHOST;
        let (ep, cert) = link::listen((local, 0).into())?;
        let peer = Candidate {
            ip: local,
            name: "Test".into(),
            cert,
        };
        let (server, client) = tokio::join!(
            async {
                let c = ep.accept().await.unwrap().await?;
                let p = Pending::host(&c).await?;
                Ok::<_, anyhow::Error>((c, p))
            },
            Pending::connect(&peer, ep.local_addr()?.port())
        );
        let (sender, _host) = server?;
        let (_viewer, receiver, _peer) = client?;
        let state = Arc::new(Shared::new());
        for (prefix, reset) in [(&b"V"[..], true), (&b"V\x00\x00"[..], false)] {
            let mut s = sender.open_uni().await?;
            s.write_all(prefix).await?;
            let r = receiver.accept_uni().await?;
            if reset {
                s.reset(1u8.into())?;
            } else {
                s.finish()?;
            }
            receive_feed(receiver.clone(), r, state.clone(), 1).await?;
            assert!(state.panels[0].lock().peek().is_none());
        }
        let mut bad = sender.open_uni().await?;
        bad.write_all(b"X\0\0\0\0\x01").await?;
        bad.finish()?;
        let rejected = receive_feed(
            receiver.clone(),
            receiver.accept_uni().await?,
            state.clone(),
            1,
        )
        .await;
        assert!(rejected.is_err());
        let mut good = sender.open_uni().await?;
        media::start_video(&mut good, 0, 9).await?;
        media::write_frame(&mut good, true, &bars(0)?).await?;
        good.finish()?;
        receive_feed(
            receiver.clone(),
            receiver.accept_uni().await?,
            state.clone(),
            1,
        )
        .await?;
        assert!(state.panels[0].lock().pop().unwrap().key);
        Ok::<(), anyhow::Error>(())
    })
    .await?
}

fn workspace_pair() -> (Session, Session) {
    let desktop = Session {
        mode_epoch: Some(0),
        pcvr: false,
        input_prompt: true,
        desktops: true,
        input: true,
        audio: false,
        mirror: true,
        panels: vec![Panel {
            id: 0,
            label: "Test".into(),
            monitor: None,
            width: 320,
            height: 180,
            fps: 30,
            bitrate_kbps: 1500,
        }],
    };
    let gaming = Session {
        mode_epoch: Some(1),
        pcvr: true,
        input_prompt: false,
        desktops: false,
        input: false,
        audio: false,
        mirror: false,
        panels: vec![Panel {
            id: 0,
            label: "SteamVR".into(),
            monitor: None,
            width: orbit_pcvr::WIDTH as u16,
            height: orbit_pcvr::HEIGHT as u16,
            fps: orbit_pcvr::HZ as u8,
            bitrate_kbps: 56000,
        }],
    };
    (desktop, gaming)
}
#[test]
fn cannot_silently_substitute_tracking_or_a_new_display() {
    let (desk, vr) = workspace_pair();
    assert!(validate_switch(&desk, &desk, &vr, None).is_err());
    assert!(validate_switch(&desk, &desk, &vr, Some(true)).is_ok());
    let mut back = desk.clone();
    back.mode_epoch = Some(2);
    assert!(validate_switch(&desk, &vr, &back, Some(false)).is_ok());
    back.panels[0].label = "unrequested".into();
    assert!(validate_switch(&desk, &vr, &back, Some(false)).is_err());
    let mut single = desk.clone();
    single.mode_epoch = None;
    assert!(validate_switch(&single, &single, &vr, Some(true)).is_err());
}

#[tokio::test]
async fn lost_fast_hand_datagram_is_recoverable_once_without_replaying_touch_or_pause() -> Result<()>
{
    use orbit_pcvr::{
        Tracking, buttons,
        skeleton::{Joint, PackedHand},
    };
    timeout(Duration::from_secs(5), async {
        let (ep, cert) = link::listen((Ipv4Addr::LOCALHOST, 0).into())?;
        let mut viewer = Network::new(tokio::runtime::Handle::current());
        viewer.loopback(cert, ep.local_addr()?.port());
        let c = ep.accept().await.unwrap().await?;
        let request = Pending::host_for(&c, true, false).await?;
        until(|| matches!(&*viewer.shared.phase.lock(), Stage::Confirm(_))).await;
        viewer.send(Client::Confirm);
        let (_, mut vr) = workspace_pair();
        vr.mode_epoch = None;
        let _pipe = request.approve(&vr).await?;
        until(|| matches!(&*viewer.shared.phase.lock(), Stage::Live(s) if *s==vr)).await;
        let mut stroke = Tracking {
            seq: 350,
            ..Default::default()
        };
        stroke.hands[0].buttons = buttons::TRACKED | buttons::OPTICAL;
        stroke.hands[0].pose.velocity = [2.6, 0., 0.];
        stroke.fingers[0] = PackedHand::pack(&[Joint::default(); 25]).unwrap();
        viewer.tracking(&stroke);
        let lost = c.read_datagram().await?;
        assert_eq!(Tracking::decode(&lost), Some(stroke));
        let retry = timeout(Duration::from_millis(100), c.read_datagram())
            .await
            .expect("fast stroke disappeared with the first datagram")?;
        assert_eq!(lost, retry);
        assert!(!orbit_pcvr::newer(
            Tracking::decode(&retry).unwrap().seq,
            stroke.seq
        ));
        assert!(
            timeout(Duration::from_millis(32), c.read_datagram())
                .await
                .is_err()
        );
        let mut physical = Tracking {
            seq: 351,
            ..Default::default()
        };
        physical.hands[1].buttons = buttons::TRACKED | buttons::PRIMARY;
        viewer.tracking(&physical);
        assert_eq!(Tracking::decode(&c.read_datagram().await?), Some(physical));
        assert!(
            timeout(Duration::from_millis(32), c.read_datagram())
                .await
                .is_err()
        );
        stroke.seq += 2;
        viewer.tracking(&stroke);
        viewer.pause(true);
        assert!(
            timeout(Duration::from_millis(32), c.read_datagram())
                .await
                .is_err()
        );
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn switch_pcvr_and_return_without_late_desktop_frames() -> Result<()> {
    timeout(Duration::from_secs(8), async {
        let (ep, cert) = link::listen((Ipv4Addr::LOCALHOST, 0).into())?;
        let mut viewer = Network::new(tokio::runtime::Handle::current());
        viewer.loopback(cert, ep.local_addr()?.port());
        let c = ep.accept().await.unwrap().await?;
        let request = Pending::host_for(&c, false, true).await?;
        until(
            || matches!(&*viewer.shared.phase.lock(),Stage::Confirm(code) if *code==request.code),
        )
        .await;
        viewer.send(Client::Confirm);
        let (desk, vr) = workspace_pair();
        let mut pipe = request.approve(&desk).await?;
        until(|| matches!(&*viewer.shared.phase.lock(),Stage::Live(s) if *s==desk)).await;
        assert!(!viewer.switch(false));
        assert!(viewer.switch(true));
        assert!(!viewer.switch(true));
        assert_eq!(
            link::recv::<Client>(&mut pipe.recv).await?,
            Client::Switch { pcvr: true }
        );
        link::send(&mut pipe.send, &Server::Switched(vr.clone())).await?;
        until(|| matches!(&*viewer.shared.phase.lock(),Stage::Live(s) if *s==vr)).await;
        viewer.mode_ready(&vr);
        assert_eq!(
            link::recv::<Client>(&mut pipe.recv).await?,
            Client::ModeReady { epoch: 1 }
        );
        assert!(!viewer.shared.input.load(Ordering::Acquire));
        let t = orbit_pcvr::Tracking {
            seq: 370,
            ..Default::default()
        };
        viewer.tracking(&t);
        assert_eq!(
            orbit_pcvr::Tracking::decode(
                orbit_pcvr::in_epoch(&c.read_datagram().await?, Some(1)).unwrap()
            ),
            Some(t)
        );
        let h = orbit_pcvr::Haptic {
            hand: 1,
            duration: 0.03,
            amplitude: 0.25,
            frequency: 0.,
        };
        c.send_datagram(orbit_pcvr::scoped(h.encode(), Some(1)).into())?;
        until(|| *viewer.shared.haptic[1].lock() == Some(h)).await;
        // Delayed header from the old workspace must not reach the stereo decoder.
        let mut late = c.open_uni().await?;
        media::start_video(&mut late, 2, 1).await?;
        let _ = media::write_frame(&mut late, true, b"old desktop").await;
        let mut game = c.open_uni().await?;
        media::start_video(&mut game, 0, orbit_wire::mode_base(vr.mode_epoch) + 1).await?;
        let view = orbit_pcvr::View {
            seq: t.seq,
            rotation: t.head.rotation,
        };
        let packet = [view.header(), vec![1, 2, 3, 4]].concat();
        media::write_frame(&mut game, true, &packet).await?;
        until(|| viewer.shared.panels[0].lock().peek().is_some()).await;
        let f = viewer.shared.panels[0].lock().pop().unwrap();
        assert_eq!(orbit_pcvr::View::split(&f.data).unwrap().0, view);
        // Lose the first cumulative ACK, then deliver only part of the next
        // tag. A retry must not cancel the framed read or duplicate a picture.
        let generation = orbit_wire::mode_base(vr.mode_epoch) + 1;
        let progress = |through| {
            let conn = c.clone();
            async move {
                loop {
                    let raw = conn.read_datagram().await?;
                    if let Some(r) = media::Receipt::parse(&raw)
                        && r.generation == generation
                        && r.through == through
                    {
                        return Ok::<_, anyhow::Error>(r);
                    }
                }
            }
        };
        let _lost = progress(1).await?;
        let tag = (packet.len() as u32).to_be_bytes();
        game.write_all(&tag[..2]).await?;
        let repeated = timeout(Duration::from_millis(220), progress(1))
            .await
            .expect("lost last progress must be retried while the stream is blocked")?;
        assert!(!repeated.need_key);
        game.write_all(&tag[2..]).await?;
        game.write_all(&packet).await?;
        assert!(!progress(2).await?.need_key);
        assert_eq!(
            viewer.shared.panels[0].lock().pop().unwrap().data,
            &packet[..]
        );
        assert!(viewer.shared.panels[0].lock().pop().is_none());
        assert!(viewer.switch(false));
        assert_eq!(
            link::recv::<Client>(&mut pipe.recv).await?,
            Client::Switch { pcvr: false }
        );
        let mut back = desk.clone();
        back.mode_epoch = Some(2);
        link::send(&mut pipe.send, &Server::Switched(back.clone())).await?;
        until(|| matches!(&*viewer.shared.phase.lock(),Stage::Live(s) if *s==back)).await;
        viewer.mode_ready(&back);
        assert_eq!(
            link::recv::<Client>(&mut pipe.recv).await?,
            Client::ModeReady { epoch: 2 }
        );
        assert!(viewer.shared.input.load(Ordering::Acquire));
        assert_eq!(*viewer.shared.haptic[1].lock(), None);
        let mut workspace = c.open_uni().await?;
        media::start_video(
            &mut workspace,
            0,
            orbit_wire::mode_base(back.mode_epoch) + 1,
        )
        .await?;
        let idr = bars(0)?;
        media::write_frame(&mut workspace, true, &idr).await?;
        until(|| viewer.shared.panels[0].lock().peek().is_some()).await;
        assert_eq!(viewer.shared.panels[0].lock().pop().unwrap().data, idr);
        Ok(())
    })
    .await?
}
