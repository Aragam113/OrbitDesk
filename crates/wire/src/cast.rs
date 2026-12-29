//! Standalone headset-to-PC stream. The Quest is the server. No desktop control
//! handshake or remote-input/control messages are accepted on this endpoint.
use crate::language::tr;
use crate::{
    discovery::{self, Announcer, Candidate, Lan, Service},
    link,
};
use anyhow::{Context, Result, ensure};
use quinn::{Connection, Endpoint, RecvStream, SendStream};
use serde::{Deserialize, Serialize};
use std::{
    net::{Ipv4Addr, SocketAddr},
    time::Duration,
};
use tokio::time::timeout;

const SERVICE: Service = Service {
    port: 49872,
    query: b"ORBIT/CAST/1?",
    response: b"ORBIT/CAST/1!",
};
pub const PORT: u16 = 49873;
const HELLO: &str = "orbit-cast-v1";
const MODERN: &str = "orbit-cast-v2";
const SINGLE: &str = "orbit-cast-v2/single";
pub const DEVICE: &str = "Quest Cast 3";
const LEGACY_VOICE: &str = "Quest Cast 2";
const SETUP: Duration = Duration::from_secs(8);
pub const DECIDE: Duration = Duration::from_secs(120);
pub const MAX_FRAME: usize = 3 * 1024 * 1024;
pub const MAX_AUDIO: usize = 4 * 1920; // 40ms, signed stereo PCM at 48 kHz

pub fn listen(ip: Ipv4Addr) -> Result<(Endpoint, Vec<u8>)> {
    ensure!(
        ip.is_private() || ip.is_link_local(),
        "Wi-Fi address required"
    );
    link::listen_cast((ip, PORT).into())
}
pub async fn announce(lan: Lan, cert: &[u8]) -> Result<Announcer> {
    Announcer::bind_for(lan, DEVICE, cert, SERVICE).await
}
pub async fn scan(target: Option<Ipv4Addr>) -> Result<Vec<Candidate>> {
    discovery::scan_for(target, SERVICE).await
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Format {
    pub width: u16,
    pub height: u16,
    pub fps: u8,
    pub audio: bool,
    /// Whether this headset opted in to receive app audio from this PC.
    #[serde(default)]
    pub pc_sound: bool,
    #[serde(default)]
    pub mic: bool,
}
impl Format {
    pub fn listen_only(self) -> bool {
        self.pc_sound && !self.audio && (self.width, self.height, self.fps) == (0, 0, 0)
    }
    pub fn validate(self) -> Result<Self> {
        ensure!(
            !self.mic || self.pc_sound,
            "microphone requires the audio session"
        );
        if self.listen_only() {
            return Ok(self);
        }
        ensure!(
            matches!(
                (self.width, self.height, self.fps),
                (1280, 720, 30) | (1920, 1080, 30) | (1920, 1080, 60)
            ),
            "Unsupported capture profile"
        );
        Ok(self)
    }
}

/// A viewer explicitly chooses the headset and initiates a request to view it.
/// Only the headset user can authorize this viewer, then the OS asks for consent.
pub struct Request {
    pub code: String,
    pub quick: bool,
    pub voice_capable: bool,
    send: SendStream,
}
impl Request {
    pub async fn read(c: &Connection) -> Result<Self> {
        Self::read_observed(c, false).await
    }
    pub async fn read_observed(c: &Connection, one_pc: bool) -> Result<Self> {
        timeout(SETUP, async {
            let (mut send, mut rx) = c.accept_bi().await?;
            let greeting: String = link::recv(&mut rx).await?;
            ensure!(
                matches!(greeting.as_str(), HELLO | MODERN | SINGLE),
                "wrong service"
            );
            // A viewer can request a shortcut but cannot decide on its own.
            let reply = if greeting == SINGLE && !one_pc {
                MODERN
            } else {
                &greeting
            };
            link::send(&mut send, &reply).await?;
            Ok(Self {
                code: link::comparison_code(c)?,
                quick: reply == SINGLE,
                voice_capable: greeting != HELLO,
                send,
            })
        })
        .await?
    }
    pub async fn start(mut self, format: Format) -> Result<()> {
        ensure!(
            !format.mic || self.voice_capable,
            "incompatible microphone peer"
        );
        link::send(&mut self.send, &format.validate()?).await?;
        self.send.finish()?;
        Ok(())
    }
}
pub struct View {
    pub code: String,
    pub quick: bool,
    pub voice_capable: bool,
    pub connection: Connection,
    recv: RecvStream,
    _endpoint: Endpoint,
}
impl View {
    pub async fn connect(candidate: &Candidate) -> Result<Self> {
        Self::selected(candidate, false).await
    }
    pub async fn selected(candidate: &Candidate, unique: bool) -> Result<Self> {
        let modern = candidate.name == DEVICE || candidate.name == LEGACY_VOICE;
        Self::open(
            (candidate.ip, PORT).into(),
            &candidate.cert,
            modern,
            candidate.name == DEVICE && unique,
        )
        .await
    }
    pub async fn connect_at(addr: SocketAddr, cert: &[u8]) -> Result<Self> {
        Self::open(addr, cert, false, false).await
    }
    pub async fn open(addr: SocketAddr, cert: &[u8], modern: bool, single: bool) -> Result<Self> {
        let greeting = if !modern {
            HELLO
        } else if single {
            SINGLE
        } else {
            MODERN
        };
        timeout(SETUP, async {
            let (endpoint, connection) = link::dial(addr, cert).await?;
            let (mut tx, mut recv) = connection.open_bi().await?;
            link::send(&mut tx, &greeting).await?;
            tx.finish()?;
            let reply = link::recv::<String>(&mut recv).await?;
            ensure!(
                reply == greeting || greeting == SINGLE && reply == MODERN,
                "not a cast server"
            );
            Ok(Self {
                code: link::comparison_code(&connection)?,
                quick: reply == SINGLE,
                voice_capable: modern,
                connection,
                recv,
                _endpoint: endpoint,
            })
        })
        .await
        .context(tr("No response from the headset", "Нет ответа со шлема"))?
    }
    pub async fn wait(&mut self) -> Result<Format> {
        let format = timeout(DECIDE, link::recv::<Format>(&mut self.recv))
            .await
            .context(tr("Approval timed out", "Время подтверждения истекло"))??
            .validate()?;
        ensure!(
            !format.mic || self.voice_capable,
            "unexpected microphone channel"
        );
        Ok(format)
    }
}
impl Drop for View {
    fn drop(&mut self) {
        self.connection.close(0u8.into(), b"viewer stopped")
    }
}

#[derive(Clone, Copy, PartialEq, Debug, Eq)]
#[repr(u8)]
pub enum Kind {
    Video = 1,
    Audio = 2,
}
impl Kind {
    pub async fn open(self, c: &Connection) -> Result<SendStream> {
        let mut tx = c.open_uni().await?;
        tx.set_priority(if self == Self::Audio { 3 } else { 1 })?;
        tx.write_all(&[self as u8]).await?;
        Ok(tx)
    }
    pub async fn accept(c: &Connection) -> Result<(Self, RecvStream)> {
        let mut rx = c.accept_uni().await?;
        let mut tag = [0u8; 1];
        timeout(SETUP, rx.read_exact(&mut tag)).await??;
        let kind = match tag[0] {
            1 => Self::Video,
            2 => Self::Audio,
            _ => anyhow::bail!("unknown channel"),
        };
        Ok((kind, rx))
    }
    pub fn check(self, len: usize) -> Result<()> {
        match self {
            Self::Audio => ensure!(
                (4..=MAX_AUDIO).contains(&len) && len.is_multiple_of(4),
                "invalid audio block"
            ),
            Self::Video => ensure!((5..=MAX_FRAME).contains(&len), "invalid video frame"),
        }
        Ok(())
    }
    pub async fn read(self, rx: &mut RecvStream) -> Result<Packet> {
        let mut header = [0u8; 12];
        rx.read_exact(&mut header).await?;
        let n = u32::from_be_bytes(header[..4].try_into()?) as usize;
        self.check(n)?;
        let pts = u64::from_be_bytes(header[4..].try_into()?);
        let mut data = vec![0; n];
        timeout(SETUP, rx.read_exact(&mut data)).await.context(tr(
            "Cannot receive headset data. Check Wi-Fi.",
            "Не удалось получить данные со шлема. Проверьте Wi-Fi.",
        ))??;
        Ok(Packet { pts, data })
    }
    pub async fn write(self, tx: &mut SendStream, p: &Packet) -> Result<()> {
        self.check(p.data.len())?;
        let mut header = [0u8; 12];
        header[..4].copy_from_slice(&(p.data.len() as u32).to_be_bytes());
        header[4..].copy_from_slice(&p.pts.to_be_bytes());
        timeout(SETUP, async {
            tx.write_all(&header).await?;
            tx.write_all(&p.data).await
        })
        .await??;
        Ok(())
    }
}
#[derive(Debug, PartialEq, Eq)]
pub struct Packet {
    pub pts: u64,
    pub data: Vec<u8>,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn old_headsets_and_strict_listen_only_profiles() {
        let legacy: Format =
            serde_json::from_str(r#"{"width":1280,"height":720,"fps":30,"audio":true}"#).unwrap();
        assert!(!legacy.pc_sound);
        assert!(legacy.validate().is_ok());
        let only = Format {
            width: 0,
            height: 0,
            fps: 0,
            audio: false,
            pc_sound: true,
            mic: false,
        };
        assert!(only.listen_only() && only.validate().is_ok());
        for f in [
            Format {
                width: 1280,
                ..only
            },
            Format {
                audio: true,
                ..only
            },
            Format {
                pc_sound: false,
                mic: false,
                ..only
            },
            Format { fps: 30, ..only },
        ] {
            assert!(f.validate().is_err());
        }
    }
    #[test]
    fn bounds_are_checked_before_allocation() {
        for n in [0, 1, 3, 7, MAX_AUDIO + 4, usize::MAX] {
            assert!(Kind::Audio.check(n).is_err());
        }
        for n in [4, MAX_FRAME + 1, usize::MAX] {
            assert!(Kind::Video.check(n).is_err());
        }
        assert!(
            Format {
                width: 4128,
                height: 2208,
                fps: 90,
                audio: true,
                pc_sound: false,
                mic: false,
            }
            .validate()
            .is_err()
        );
    }
    #[tokio::test]
    async fn single_headset_and_code_modes_both_wait_for_local_approval() -> Result<()> {
        for (modern, single, one_pc) in [
            (true, true, true),
            (true, true, false),
            (true, false, true),
            (false, true, true),
            (false, false, false),
        ] {
            let (server, cert) = link::listen_cast((Ipv4Addr::LOCALHOST, 0).into())?;
            let address = server.local_addr()?;
            let (view, headset) = tokio::join!(View::open(address, &cert, modern, single), async {
                let c = server.accept().await.unwrap().await.unwrap();
                let req = Request::read_observed(&c, one_pc).await.unwrap();
                (c, req)
            });
            let mut view = view?;
            let (c, req) = headset;
            assert_eq!(view.quick, modern && single && one_pc);
            assert_eq!(req.quick, view.quick);
            assert_eq!(req.voice_capable, modern);
            assert_eq!(req.code, view.code);
            assert_eq!(view.code.len(), 9);
            assert!(
                timeout(Duration::from_millis(32), view.connection.read_datagram())
                    .await
                    .is_err()
            );
            let f = Format {
                width: 0,
                height: 0,
                fps: 0,
                audio: false,
                pc_sound: true,
                mic: true,
            };
            if !modern {
                assert!(req.start(f).await.is_err());
                continue;
            }
            req.start(f).await?;
            assert_eq!(view.wait().await?, f);
            let block = crate::voice::State::Speech
                .encode(0, &[85; crate::voice::PCM])
                .unwrap();
            c.send_datagram(block.clone())?;
            assert_eq!(
                timeout(Duration::from_secs(2), view.connection.read_datagram()).await??,
                block
            );
        }
        Ok(())
    }
    #[tokio::test]
    async fn view_only_pairing_and_both_channels() -> Result<()> {
        let (server, cert) = link::listen_cast((Ipv4Addr::LOCALHOST, 0).into())?;
        let address = server.local_addr()?;
        let (view, headset) = tokio::join!(View::connect_at(address, &cert), async {
            let c = server.accept().await.unwrap().await.unwrap();
            let req = Request::read(&c).await.unwrap();
            (c, req)
        });
        let mut view = view?;
        let (c, req) = headset;
        assert_eq!(view.code, req.code);
        assert!(
            timeout(Duration::from_millis(40), view.connection.accept_uni())
                .await
                .is_err()
        );
        let format = Format {
            width: 1920,
            height: 1080,
            fps: 30,
            audio: true,
            pc_sound: false,
            mic: false,
        };
        req.start(format).await?;
        assert_eq!(view.wait().await?, format);
        for kind in [Kind::Video, Kind::Audio] {
            let mut tx = kind.open(&c).await?;
            let (label, mut rx) = Kind::accept(&view.connection).await?;
            assert_eq!(label, kind);
            let block = Packet {
                pts: 987_654_321,
                data: vec![0x62; 1920],
            };
            kind.write(&mut tx, &block).await?;
            assert_eq!(label.read(&mut rx).await?, block);
        }
        drop(view);
        timeout(Duration::from_secs(2), c.closed()).await?;
        Ok(())
    }
}
