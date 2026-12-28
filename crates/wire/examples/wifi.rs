//! Temporary transport-only benchmark for a USB-attached lab headset.
//! No application session is ever approved. A pinned, disposable public
//! certificate is exchanged through the USB console. All payloads are
//! generated padding with stereo headers; no input or capture APIs.
use anyhow::{Context, Result, bail, ensure};
use orbit_pcvr::{HZ, IDENTITY, View};
use orbit_wire::{discovery::Candidate, link::Pending, media};
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};
use tokio::time::{sleep_until, timeout};
const FRAMES: u32 = HZ * 3;
const RATES: [u32; 5] = [70, 140, 160, 220, 140];

async fn receive(local: Ipv4Addr, peer: Ipv4Addr) -> Result<()> {
    use std::io::Write;
    let (endpoint, cert) = orbit_wire::link::listen((local, 0).into())?;
    println!(
        "PROBE {} {}",
        endpoint.local_addr()?.port(),
        cert.iter().map(|b| format!("{b:02x}")).collect::<String>()
    );
    std::io::stdout().flush()?;
    let conn = loop {
        let incoming = endpoint.accept().await.context("listener stopped")?;
        if incoming.remote_address().ip() == peer {
            break incoming.await?;
        }
        incoming.refuse();
    };
    let _handshake = Pending::host(&conn).await?;
    let mut stream = conn.accept_uni().await?;
    ensure!(media::video_header(&mut stream).await? == (0, 1));
    let mut through = 0;
    for rate in RATES {
        let mut start = None;
        let mut last = None;
        let mut gaps = vec![];
        let mut bytes = 0;
        for _ in 0..FRAMES {
            let picture = media::frame(&mut stream).await?;
            let at = Instant::now();
            let (v, payload) = View::split(&picture.data).context("stereo header")?;
            ensure!(v.seq == through && payload.len() == (rate * 125000 / HZ) as usize);
            if let Some(t) = last {
                gaps.push(at.duration_since(t).as_secs_f32() * 1000.);
                bytes += payload.len();
            }
            last = Some(at);
            start.get_or_insert(at);
            through += 1;
            conn.send_datagram(
                media::Receipt {
                    panel: 0,
                    generation: 1,
                    through,
                    need_key: false,
                }
                .packet(),
            )?;
            // Approximate the simultaneous load of two optical hands.
            conn.send_datagram(bytes::Bytes::from_static(&[0x5a; 972]))?;
        }
        let seconds = start.context("no data")?.elapsed().as_secs_f32();
        gaps.sort_by(f32::total_cmp);
        println!(
            "target={rate} RX={:.1} Mbps frames={:.1} fps gap_p95={:.1}ms max_gap={:.1}ms",
            bytes as f32 * 8e-6 / seconds,
            (FRAMES - 1) as f32 / seconds,
            gaps[gaps.len() * 95 / 100],
            gaps[gaps.len() - 1]
        );
        std::io::stdout().flush()?;
    }
    stream.stop(0u8.into())?;
    conn.send_datagram(bytes::Bytes::from_static(b"END"))?;
    let _ = timeout(Duration::from_secs(2), conn.closed()).await;
    Ok(())
}
async fn send(remote: Ipv4Addr, port: u16, hex: &str) -> Result<()> {
    ensure!(hex.is_ascii() && (256..4096).contains(&hex.len()) && hex.len().is_multiple_of(2));
    let cert = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16))
        .collect::<Result<Vec<_>, _>>()?;
    let peer = Candidate {
        ip: remote,
        name: "Synthetic test".into(),
        cert,
    };
    let (_ep, conn, _pending) = Pending::connect(&peer, port).await?;
    let mut stream = conn.open_uni().await?;
    media::start_video(&mut stream, 0, 1).await?;
    let mut seq = 0;
    let mut through = 0;
    let mut prev = conn.stats().path;
    let mut ticks = std::collections::VecDeque::new();
    for rate in RATES {
        let mut payload = vec![0x4e; orbit_pcvr::SBS_HEADER + (rate * 125000 / HZ) as usize];
        let start = Instant::now();
        let mut acks = vec![];
        let period = Duration::from_secs_f64(1. / HZ as f64);
        let mut next = tokio::time::Instant::now();
        for index in 0..FRAMES {
            loop {
                tokio::select! {
                  biased;
                  _=sleep_until(next),if seq-through<6=>break,
                  data=conn.read_datagram()=>{
                    let data=data?;
                    if let Some(ack)=media::Receipt::parse(&data)
                      && ack.through>through&&ack.through<=seq{
                        while through<ack.through{
                            through+=1;
                            let t:Instant=ticks.pop_front().context("unexpected credit")?;
                            acks.push(t.elapsed().as_secs_f32()*1000.);
                        }
                    }
                  }
                }
            }
            payload[..orbit_pcvr::SBS_HEADER].copy_from_slice(
                &View {
                    seq,
                    rotation: IDENTITY,
                }
                .header(),
            );
            ticks.push_back(Instant::now());
            media::write_frame(&mut stream, index == 0, &payload).await?;
            seq += 1;
            next = (next + period).max(tokio::time::Instant::now());
        }
        let net = conn.stats().path;
        acks.sort_by(f32::total_cmp);
        ensure!(!acks.is_empty());
        println!(
            "TX {rate} Mbps: {:.1} fps QUIC RTT {:.1}ms ack p50 {:.1} p95 {:.1}ms loss {:.3}%",
            FRAMES as f32 / start.elapsed().as_secs_f32(),
            conn.rtt().as_secs_f32() * 1000.,
            acks[acks.len() / 2],
            acks[acks.len() * 95 / 100],
            100. * (net.lost_packets - prev.lost_packets) as f64
                / (net.sent_packets - prev.sent_packets).max(1) as f64
        );
        prev = net;
    }
    while through != seq {
        let data = conn.read_datagram().await?;
        if &data[..] == b"END" {
            break;
        }
        if let Some(ack) = media::Receipt::parse(&data) {
            through = ack.through;
        }
    }
    conn.close(0u8.into(), b"done");
    Ok(())
}
#[tokio::main(worker_threads = 2)]
async fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    timeout(Duration::from_secs(60), async {
        match args.as_slice() {
            [mode, local, pc] if mode == "receive" => {
                let a: Ipv4Addr = local.parse()?;
                let b: Ipv4Addr = pc.parse()?;
                ensure!(a.is_private() && b.is_private() && a != b);
                receive(a, b).await
            }
            [mode, remote, port, cert] if mode == "send" => {
                let peer: Ipv4Addr = remote.parse()?;
                ensure!(peer.is_private());
                send(peer, port.parse()?, cert).await
            }
            _ => bail!("explicit lab addresses required"),
        }
    })
    .await?
}
