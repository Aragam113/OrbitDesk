use crate::language::tr;
use crate::{Client, MAX_CONTROL, Server, Session, VERSION, discovery::Candidate};
use anyhow::{Context, Result, bail, ensure};
use quinn::{Connection, Endpoint, RecvStream, SendStream, TransportConfig};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    net::{Ipv4Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use tokio::{sync::mpsc, time::timeout};

const NAME: &str = "orbit.lan";
const TIMEOUT: Duration = Duration::from_secs(8);
pub const DECISION_TIME: Duration = Duration::from_secs(90);

fn transport() -> Arc<TransportConfig> {
    let mut t = TransportConfig::default();
    t.keep_alive_interval(Some(Duration::from_secs(2)))
        .max_idle_timeout(Some(quinn::VarInt::from_u32(10_000).into()))
        .max_concurrent_bidi_streams(1u8.into())
        .max_concurrent_uni_streams(12u8.into())
        .stream_receive_window((5u32 * 1024 * 1024).into())
        .receive_window((12u32 * 1024 * 1024).into())
        .send_window(5 * 1024 * 1024)
        .datagram_receive_buffer_size(Some(64 * 1024))
        .datagram_send_buffer_size(32 * 1024);
    Arc::new(t)
}
pub fn listen(addr: SocketAddr) -> Result<(Endpoint, Vec<u8>)> {
    listen_with(addr, transport())
}
pub(crate) fn listen_cast(addr: SocketAddr) -> Result<(Endpoint, Vec<u8>)> {
    let mut config = transport();
    // Bound reliable queued bytes for live casting. Do not retain seconds of
    // old pictures behind a temporary Wi-Fi stall.
    Arc::get_mut(&mut config)
        .unwrap()
        .send_window(448 * 1024)
        .max_concurrent_uni_streams(0u8.into());
    listen_with(addr, config)
}
fn listen_with(addr: SocketAddr, config: Arc<TransportConfig>) -> Result<(Endpoint, Vec<u8>)> {
    let identity = rcgen::generate_simple_self_signed(vec![NAME.to_string()])?;
    let leaf = CertificateDer::from(identity.cert);
    let pk = PrivatePkcs8KeyDer::from(identity.signing_key.serialize_der());
    let mut cfg = quinn::ServerConfig::with_single_cert(vec![leaf.clone()], pk.into())?;
    cfg.transport_config(config).migration(false);
    Ok((
        Endpoint::server(cfg, addr).context("QUIC listener")?,
        leaf.to_vec(),
    ))
}
pub(crate) async fn dial(peer: SocketAddr, der: &[u8]) -> Result<(Endpoint, Connection)> {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(CertificateDer::from(der))?;
    let mut cfg = quinn::ClientConfig::with_root_certificates(Arc::new(roots))?;
    cfg.transport_config(transport());
    let mut endpoint = Endpoint::client((Ipv4Addr::UNSPECIFIED, 0).into())?;
    endpoint.set_default_client_config(cfg);
    let c = timeout(TIMEOUT, endpoint.connect(peer, NAME)?)
        .await
        .context(tr("No QUIC response", "Нет ответа QUIC"))??;
    Ok((endpoint, c))
}

/// Both displays derive the value independently. Never transmit it or log it.
/// A discovery response alone grants no permission, even on a trusted LAN.
pub(crate) fn comparison_code(c: &Connection) -> Result<String> {
    let mut bytes = [0u8; 8];
    c.export_keying_material(&mut bytes, b"EXPORTER-OrbitDesk-pair-v1", b"")
        .map_err(|_| anyhow::anyhow!("TLS exporter"))?;
    let n = u64::from_be_bytes(bytes) % 100_000_000;
    Ok(format!("{:04} {:04}", n / 10000, n % 10000))
}

pub async fn send<T: Serialize>(s: &mut SendStream, msg: &T) -> Result<()> {
    let buf = serde_json::to_vec(msg)?;
    ensure!(buf.len() <= MAX_CONTROL, "control packet too large");
    timeout(Duration::from_secs(3), async {
        s.write_all(&(buf.len() as u32).to_be_bytes()).await?;
        s.write_all(&buf).await
    })
    .await
    .context("control write timeout")??;
    Ok(())
}
pub async fn recv<T: DeserializeOwned>(s: &mut RecvStream) -> Result<T> {
    let mut len = [0; 4];
    s.read_exact(&mut len).await?;
    let n = u32::from_be_bytes(len) as usize;
    ensure!(
        (1..=MAX_CONTROL).contains(&n),
        "invalid control packet length"
    );
    let mut buf = vec![0; n];
    timeout(TIMEOUT, s.read_exact(&mut buf)).await??;
    Ok(serde_json::from_slice(&buf)?)
}

/// A single owner prevents cancellation of partially read frames by select!.
pub async fn read_loop<T: DeserializeOwned>(mut s: RecvStream, tx: mpsc::Sender<T>) -> Result<()> {
    loop {
        let msg = recv(&mut s).await?;
        ensure!(tx.send(msg).await.is_ok(), "reader stopped");
    }
}
pub async fn write_loop<T: Serialize>(mut s: SendStream, mut rx: mpsc::Receiver<T>) -> Result<()> {
    while let Some(msg) = rx.recv().await {
        send(&mut s, &msg).await?
    }
    let _ = s.finish();
    Ok(())
}

pub struct Pending {
    pub high_rate: bool,
    pub handoff: bool,
    pub pcvr: bool,
    pub panels_v2: bool,
    pub cast_link: bool,
    pub code: String,
    pub quick: bool,
    send: SendStream,
    recv: RecvStream,
}
pub struct Control {
    pub launch_game: bool,
    pub panels_v2: bool,
    pub cast_link: bool,
    pub send: SendStream,
    pub recv: RecvStream,
}
impl Pending {
    pub async fn host(c: &Connection) -> Result<Self> {
        Self::host_for(c, false, false).await
    }
    pub async fn host_for(c: &Connection, pcvr: bool, offer: bool) -> Result<Self> {
        Self::host_discovered(c, pcvr, offer, false).await
    }
    pub async fn host_discovered(
        c: &Connection,
        pcvr: bool,
        offer: bool,
        one_headset: bool,
    ) -> Result<Self> {
        timeout(TIMEOUT, async {
            let (mut tx, mut rx) = c.accept_bi().await?;
            tx.set_priority(20)?;
            let Client::Join {
                version: VERSION,
                panels_v2,
                pcvr: capable,
                handoff: switching,
                single,
                high_rate,
                stereo_v2,
            } = recv(&mut rx).await?
            else {
                bail!("incompatible client")
            };
            ensure!(
                !pcvr || (capable && stereo_v2),
                tr(
                    "Update OrbitDesk on Quest to 0.5.0 or later for SteamVR",
                    "Для SteamVR обновите OrbitDesk на шлеме до 0.5.0"
                )
            );
            let quick = single && one_headset;
            let handoff = !pcvr && capable && switching && stereo_v2 && offer;
            send(
                &mut tx,
                &Server::Challenge {
                    version: VERSION,
                    panels_v2,
                    pcvr,
                    handoff,
                    stereo_v2: true,
                    cast_link: true,
                    quick,
                },
            )
            .await?;
            Ok(Self {
                high_rate,
                cast_link: true,
                quick,
                panels_v2,
                pcvr,
                handoff,
                code: comparison_code(c)?,
                send: tx,
                recv: rx,
            })
        })
        .await?
    }
    pub async fn approve(mut self, session: &Session) -> Result<Control> {
        session.validate()?;
        ensure!(session.mode_epoch.unwrap_or(0) == 0, "invalid initial mode");
        ensure!(session.pcvr == self.pcvr, "session mode mismatch");
        ensure!(
            session.mode_epoch.is_none() || self.handoff,
            "handoff not negotiated"
        );
        let launch_game = match timeout(DECISION_TIME, recv(&mut self.recv)).await?? {
            Client::Confirm => false,
            Client::ConfirmSteam if self.handoff => session.mode_epoch == Some(0),
            _ => bail!("pairing declined"),
        };
        send(&mut self.send, &Server::Start(session.clone())).await?;
        Ok(Control {
            launch_game,
            panels_v2: self.panels_v2,
            cast_link: self.cast_link,
            send: self.send,
            recv: self.recv,
        })
    }
    async fn handshake(c: &Connection, single: bool) -> Result<Self> {
        let (mut tx, mut rx) = c.open_bi().await?;
        tx.set_priority(20)?;
        send(
            &mut tx,
            &Client::Join {
                single,
                high_rate: true,
                version: VERSION,
                panels_v2: true,
                pcvr: true,
                handoff: true,
                stereo_v2: true,
            },
        )
        .await?;
        let Server::Challenge {
            version: VERSION,
            panels_v2,
            pcvr,
            handoff,
            stereo_v2,
            cast_link,
            quick,
        } = recv(&mut rx).await?
        else {
            bail!("incompatible host")
        };
        ensure!(
            !(pcvr || handoff) || stereo_v2,
            tr(
                "Update OrbitDesk on PC to 0.5.0 or later for SteamVR",
                "Для SteamVR обновите OrbitDesk на ПК до 0.5.0"
            )
        );
        ensure!(!quick || single, "unexpected quick pairing");
        ensure!(!(pcvr && handoff), "invalid mode offer");
        Ok(Self {
            high_rate: true,
            quick,
            cast_link,
            panels_v2,
            pcvr,
            handoff,
            code: comparison_code(c)?,
            send: tx,
            recv: rx,
        })
    }
    pub async fn connect(peer: &Candidate, port: u16) -> Result<(Endpoint, Connection, Self)> {
        Self::connect_discovered(peer, port, false).await
    }
    pub async fn connect_discovered(
        peer: &Candidate,
        port: u16,
        single: bool,
    ) -> Result<(Endpoint, Connection, Self)> {
        let (e, c) = dial((peer.ip, port).into(), &peer.cert).await?;
        let p = timeout(TIMEOUT, Self::handshake(&c, single)).await??;
        Ok((e, c, p))
    }
    pub async fn confirm(self) -> Result<(Session, Control)> {
        self.confirm_mode(false).await
    }
    pub async fn confirm_mode(mut self, steam: bool) -> Result<(Session, Control)> {
        ensure!(
            !steam || self.handoff,
            tr(
                "PC did not offer SteamVR mode",
                "ПК не предложил режим SteamVR"
            )
        );
        let message = if steam {
            Client::ConfirmSteam
        } else {
            Client::Confirm
        };
        send(&mut self.send, &message).await?;
        let reply: Server = timeout(DECISION_TIME, recv(&mut self.recv)).await??;
        let Server::Start(s) = reply else {
            bail!(tr("Connection declined", "Подключение отклонено"))
        };
        s.validate()?;
        ensure!(s.mode_epoch.unwrap_or(0) == 0, "invalid initial mode");
        ensure!(s.pcvr == self.pcvr, "session mode changed after consent");
        ensure!(
            s.mode_epoch.is_none() || self.handoff,
            "handoff not negotiated"
        );
        let launch_game = steam && s.mode_epoch == Some(0);
        Ok((
            s,
            Control {
                launch_game,
                panels_v2: self.panels_v2,
                cast_link: self.cast_link,
                send: self.send,
                recv: self.recv,
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Panel, media};

    #[tokio::test]
    async fn discovery_certificate_must_match_the_peer() -> Result<()> {
        let (ep, _) = listen((Ipv4Addr::LOCALHOST, 0).into())?;
        let (_, different_cert) = listen((Ipv4Addr::LOCALHOST, 0).into())?;
        let address = ep.local_addr()?;
        let attempt = async {
            let incoming = ep.accept().await.unwrap();
            let _ = incoming.await;
        };
        let ((), result) = timeout(Duration::from_secs(3), async {
            tokio::join!(attempt, dial(address, &different_cert))
        })
        .await?;
        assert!(result.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn wrong_version_and_control_before_confirmation_are_rejected() -> Result<()> {
        for wrong_version in [true, false] {
            let (ep, cert) = listen((Ipv4Addr::LOCALHOST, 0).into())?;
            let (pending, peer) = tokio::join!(
                async { ep.accept().await.unwrap().await },
                dial(ep.local_addr()?, &cert)
            );
            let server = pending?;
            let (_ep, client) = peer?;
            let (mut tx, mut rx) = client.open_bi().await?;
            send(
                &mut tx,
                &Client::Join {
                    panels_v2: false,
                    pcvr: false,
                    handoff: false,
                    stereo_v2: false,
                    single: false,
                    high_rate: false,
                    version: if wrong_version { VERSION + 1 } else { VERSION },
                },
            )
            .await?;
            let request = Pending::host(&server).await;
            if wrong_version {
                assert!(request.is_err());
                continue;
            }
            let request = request?;
            assert!(matches!(
                recv::<Server>(&mut rx).await?,
                Server::Challenge { .. }
            ));
            let config = Session {
                mode_epoch: None,
                pcvr: false,
                input_prompt: true,
                desktops: false,
                panels: vec![Panel {
                    id: 0,
                    label: "screen".into(),
                    monitor: None,
                    width: 1280,
                    height: 720,
                    fps: 60,
                    bitrate_kbps: 8000,
                }],
                input: true,
                audio: true,
                mirror: true,
            };
            send(
                &mut tx,
                &Client::Input(crate::Input::Text("unexpected".into())),
            )
            .await?;
            assert!(request.approve(&config).await.is_err());
        }
        Ok(())
    }
    #[tokio::test]
    async fn quick_desktop_is_mutual_and_still_requires_both_decisions() -> Result<()> {
        for (one_pc, one_headset) in [(true, true), (true, false), (false, true), (false, false)] {
            let (ep, cert) = listen((Ipv4Addr::LOCALHOST, 0).into())?;
            let address = ep.local_addr()?;
            let (remote, client) = tokio::join!(
                async { ep.accept().await.unwrap().await },
                dial(address, &cert)
            );
            let (host_c, (_keep, quest_c)) = (remote?, client?);
            let (host, quest) = tokio::try_join!(
                Pending::host_discovered(&host_c, false, true, one_headset),
                Pending::handshake(&quest_c, one_pc)
            )?;
            assert_eq!(host.quick, one_pc && one_headset);
            assert_eq!(quest.quick, host.quick);
            assert!(quest.handoff && host.handoff);
            assert_eq!(host.code, quest.code);
            assert!(
                timeout(Duration::from_millis(25), quest_c.accept_uni())
                    .await
                    .is_err()
            );
            assert!(
                timeout(Duration::from_millis(25), host_c.read_datagram())
                    .await
                    .is_err()
            );
        }
        Ok(())
    }
    #[tokio::test]
    async fn encrypted_pairing_control_and_bidirectional_media() -> Result<()> {
        timeout(Duration::from_secs(8), async {
            let (ep, cert) = listen((Ipv4Addr::LOCALHOST, 0).into())?;
            let address = ep.local_addr()?;
            let (remote, client) = tokio::join!(
                async { ep.accept().await.unwrap().await },
                dial(address, &cert)
            );
            let (server_c, (_client_ep, client_c)) = (remote?, client?);
            let (host, client) = tokio::try_join!(
                Pending::host(&server_c),
                Pending::handshake(&client_c, false)
            )?;
            assert_eq!(host.code, client.code);
            assert!(host.panels_v2 && client.panels_v2);
            assert!(host.cast_link && client.cast_link);
            assert!(host.high_rate);
            let config = Session {
                mode_epoch: None,
                pcvr: false,
                input_prompt: true,
                desktops: true,
                panels: vec![Panel {
                    id: 0,
                    label: "screen".into(),
                    monitor: None,
                    width: 1280,
                    height: 720,
                    fps: 60,
                    bitrate_kbps: 8000,
                }],
                input: false,
                audio: true,
                mirror: true,
            };
            let (mut hs, (manifest, mut cs)) =
                tokio::try_join!(host.approve(&config), client.confirm())?;
            assert_eq!(manifest, config);
            send(&mut cs.send, &Client::Pause(true)).await?;
            assert_eq!(recv::<Client>(&mut hs.recv).await?, Client::Pause(true));
            let mut s = server_c.open_uni().await?;
            media::start_video(&mut s, 0, 1).await?;
            media::write_frame(&mut s, true, &[0, 0, 1, 0x65, 42]).await?;
            let mut r = client_c.accept_uni().await?;
            assert_eq!(media::video_header(&mut r).await?, (0, 1));
            let f = media::frame(&mut r).await?;
            assert!(f.key);
            assert_eq!(f.data[4], 42);
            // Coalesced headers, a multi-packet frame and EOF in the payload.
            // Test both writers against the very same bounded receiver.
            for n in [1, 299_987, 5] {
                media::send_frame(&mut s, n == 1, bytes::Bytes::from(vec![n as u8; n])).await?;
            }
            s.write_all(&20_u32.to_be_bytes()).await?;
            s.write_all(&[1, 2, 3]).await?;
            s.finish()?;
            for n in [1, 299_987, 5] {
                let frame = media::frame(&mut r).await?;
                assert_eq!(frame.key, n == 1);
                assert_eq!(frame.data.len(), n);
                assert!(frame.data.iter().all(|&b| b == n as u8));
            }
            assert!(media::frame(&mut r).await.is_err());
            media::send_mirror(&client_c, 9, &[1, 2, 3]).await?;
            assert_eq!(
                media::read_mirror(server_c.accept_uni().await?).await?,
                (9, vec![1, 2, 3])
            );
            Ok::<_, anyhow::Error>(())
        })
        .await?
    }
}
