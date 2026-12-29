//! Wire protocol shared by the Windows host, the native headset and the test harness.
//! There is no global broker, account, persistent pairing secret or remote shell.
use crate::language::tr;
pub mod cast;
pub mod discovery;
pub mod language;
pub mod link;
pub mod media;
pub mod monitor;
pub mod voice;

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
pub const VERSION: u16 = 1;
pub const MODE_SHIFT: u32 = 20;
pub fn mode_base(epoch: Option<u32>) -> u32 {
    epoch.unwrap_or_default() << MODE_SHIFT
}
pub const MAX_PANELS: usize = 3;
pub const MAX_VIDEO: usize = 4 * 1024 * 1024;
pub const MAX_MIRROR: usize = 512 * 1024;
pub const MAX_CONTROL: usize = 16 * 1024;
pub const MAX_MIRROR_WIDTH: u32 = 1280;
pub const MAX_MIRROR_HEIGHT: u32 = 960;
pub const RATE: u32 = 48_000;
pub const AUDIO_SAMPLES: usize = 240 * 2;

/// Identifies host-generated labels without guessing from a window's title.
/// Only describes monitor information already visible in the fallback label.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Monitor {
    Primary,
    At(i32, i32),
}
impl Monitor {
    pub fn caption(self) -> std::borrow::Cow<'static, str> {
        match self {
            Self::Primary => tr("Main monitor", "Основной монитор").into(),
            Self::At(x, y) => crate::trf!("Monitor • {x}, {y}", "Монитор • {x}, {y}").into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Panel {
    pub id: u8,
    /// Window title or fallback for headsets that predate bilingual menus.
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monitor: Option<Monitor>,
    pub width: u16,
    pub height: u16,
    pub fps: u8,
    pub bitrate_kbps: u32,
}
impl Panel {
    pub fn display_label(&self) -> std::borrow::Cow<'_, str> {
        match self.monitor {
            Some(monitor) => monitor.caption(),
            None => self.label.as_str().into(),
        }
    }
    pub fn aspect(&self) -> f32 {
        self.width as f32 / self.height as f32
    }
    pub fn validate(&self) -> Result<()> {
        self.validate_budget(120_000)
    }
    fn validate_budget(&self, maximum: u32) -> Result<()> {
        ensure!(
            (self.id as usize) < MAX_PANELS && self.label.len() <= 256,
            "invalid panel"
        );
        ensure!(
            (64..=4096).contains(&self.width)
                && self.width.is_multiple_of(2)
                && (64..=4096).contains(&self.height)
                && self.height.is_multiple_of(2)
                && self.width as u32 * self.height as u32 <= 4096 * 2160,
            "invalid dimensions"
        );
        ensure!(
            (10..=90).contains(&self.fps) && (256..=maximum).contains(&self.bitrate_kbps),
            "invalid encoder budget"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Session {
    /// None means a single mode. Some(0) is negotiated on a desktop session.
    /// Each approved handoff advances the high bits of the video generation.
    #[serde(default)]
    pub mode_epoch: Option<u32>,
    #[serde(default)]
    pub pcvr: bool,
    pub panels: Vec<Panel>,
    pub desktops: bool,
    #[serde(default)]
    pub input_prompt: bool,
    pub input: bool,
    pub audio: bool,
    pub mirror: bool,
}
impl Session {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (1..=MAX_PANELS).contains(&self.panels.len()),
            "invalid panel count"
        );
        if let Some(epoch) = self.mode_epoch {
            ensure!(
                epoch <= 2047 && self.pcvr == (epoch % 2 == 1),
                "invalid handoff"
            );
        }
        if self.pcvr {
            let video = &self.panels[0];
            ensure!(
                self.panels.len() == 1
                    && !self.input
                    && !self.input_prompt
                    && !self.mirror
                    && !self.desktops,
                "PCVR does not grant desktop, mirror or mouse access"
            );
            ensure!(
                video.width as u32 == orbit_pcvr::WIDTH
                    && video.height as u32 == orbit_pcvr::HEIGHT
                    && video.fps as u32 == orbit_pcvr::HZ,
                "invalid PCVR stereo format"
            );
        }
        for (i, p) in self.panels.iter().enumerate() {
            ensure!(i == p.id as usize, "non-contiguous panel IDs");
            if self.pcvr {
                p.validate_budget(orbit_pcvr::AVC_MAX_MBPS * 1000)?;
            } else {
                p.validate()?;
            }
        }
        Ok(())
    }
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Point {
    pub panel: u8,
    pub x: u16,
    pub y: u16,
}
impl Point {
    pub fn new(panel: u8, x: f32, y: f32) -> Self {
        Self {
            panel,
            x: (x.clamp(0., 1.) * 65535.).round() as u16,
            y: (y.clamp(0., 1.) * 65535.).round() as u16,
        }
    }
    pub fn pixel(self, left: i32, top: i32, w: i32, h: i32) -> (i32, i32) {
        let coord = |q: u16, origin: i32, size: i32| {
            origin.saturating_add(
                ((q as i64 * size.saturating_sub(1).max(0) as i64 + 32767) / 65535) as i32,
            )
        };
        (coord(self.x, left, w), coord(self.y, top, h))
    }
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
    Middle,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Key {
    Enter,
    Escape,
    Backspace,
    Tab,
    Left,
    Right,
    Up,
    Down,
    Delete,
    Space,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Desktop {
    Previous,
    Next,
    Create,
    Overview,
}

/// Named editor operations only. The clipboard stays on Windows and is
/// never read or sent by the host.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum EditKey {
    SelectAll,
    Copy,
    Paste,
    Undo,
    Redo,
    Find,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum Input {
    Edit(EditKey),
    Button {
        seq: u32,
        at: Point,
        button: Button,
        down: bool,
    },
    Wheel {
        seq: u32,
        at: Point,
        lines: i8,
    },
    Key(Key),
    Text(String),
    Desktop(Desktop),
    ReleaseAll,
}

/// Negotiated independently of the v1 envelope. Only send new enum
/// variants when both endpoints opted in during the initial exchange.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Quality {
    #[default]
    Native,
    Balanced,
    Saver,
}
impl Quality {
    pub fn limit(self, fps: u8, rate: u32) -> (u8, u32) {
        let (frames, percent) = match self {
            Self::Native => (fps, 100),
            Self::Balanced => (fps.min(30), 75),
            Self::Saver => (fps.min(20), 45),
        };
        (frames, (rate * percent / 100).max(256).min(rate))
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Interruption {
    Minimized,
    Resizing,
    Closed,
    Protected,
    DisplayChanged,
    Capture,
    Standby,
}
impl Interruption {
    pub fn terminal(self) -> bool {
        matches!(
            self,
            Self::Closed | Self::DisplayChanged | Self::Protected | Self::Capture
        )
    }
    pub fn title(self) -> &'static str {
        match self {
            Self::Minimized => tr("Window minimized or hidden", "Окно свёрнуто или скрыто"),
            Self::Resizing => tr("Resizing window", "Размер окна меняется"),
            Self::Closed => tr("Window closed", "Окно закрыто"),
            Self::Protected => tr("Capture unavailable", "Захват недоступен"),
            Self::DisplayChanged => tr("Display settings changed", "Настройки монитора изменились"),
            Self::Capture => tr("Capture error", "Ошибка захвата"),
            Self::Standby => tr("Screen paused", "Экран на паузе"),
        }
    }
    pub fn hint(self) -> &'static str {
        match self {
            Self::Minimized => tr(
                "Restore the window on the PC to resume sharing automatically.",
                "Разверните прежнее окно на ПК. Показ продолжится сам.",
            ),
            Self::Resizing => tr(
                "Sharing resumes when the window size stabilizes.",
                "Показ продолжится, когда размер окна перестанет меняться.",
            ),
            Self::Closed | Self::DisplayChanged => tr(
                "Choose a source on your PC and start a new session.",
                "Выберите источник на ПК и начните новый показ.",
            ),
            Self::Protected => tr(
                "Choose a different window on your PC that allows capture.",
                "На ПК выберите другое окно, которое разрешает показ.",
            ),
            Self::Capture => tr(
                "Check the source and encoder settings on your PC.",
                "Проверьте источник и параметры кодирования на ПК.",
            ),
            Self::Standby => tr(
                "Waiting for the first frame after returning to this screen.",
                "Ждём первый кадр после возвращения на этот экран.",
            ),
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum Client {
    Join {
        version: u16,
        #[serde(default)]
        panels_v2: bool,
        #[serde(default)]
        pcvr: bool,
        #[serde(default)]
        handoff: bool,
        #[serde(default)]
        stereo_v2: bool,
        #[serde(default)]
        single: bool,
        /// New decoder pacing and ceilings. Older clients omit this field.
        #[serde(default)]
        high_rate: bool,
    },
    View {
        visible: u8,
        quality: Quality,
    },
    Confirm,
    ConfirmSteam,
    Switch {
        pcvr: bool,
    },
    ModeReady {
        epoch: u32,
    },
    RequestInput,
    /// Open controls only. Does not authorize any media channel.
    OpenCast,
    Input(Input),
    Mirror(bool),
    Pause(bool),
    Report {
        panel: u8,
        fps: u16,
        backlog_ms: u16,
        drops: u32,
        #[serde(default)]
        received_kbps: u32,
    },
    Goodbye,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum Server {
    Challenge {
        version: u16,
        #[serde(default)]
        panels_v2: bool,
        #[serde(default)]
        pcvr: bool,
        #[serde(default)]
        handoff: bool,
        #[serde(default)]
        stereo_v2: bool,
        #[serde(default)]
        cast_link: bool,
        #[serde(default)]
        quick: bool,
    },
    Interrupted {
        panel: u8,
        through: u32,
        issue: Interruption,
    },
    InputDeclined,
    Start(Session),
    Switched(Session),
    SuggestSteam,
    InputEnabled(bool),
    Notice(String),
    End(String),
}

#[test]
fn old_peers_do_not_receive_new_control_variants() {
    let old: Client = serde_json::from_str(r#"{"Join":{"version":1}}"#).unwrap();
    let host: Server = serde_json::from_str(r#"{"Challenge":{"version":1}}"#).unwrap();
    assert_eq!(
        old,
        Client::Join {
            version: 1,
            panels_v2: false,
            pcvr: false,
            handoff: false,
            stereo_v2: false,
            single: false,
            high_rate: false,
        }
    );
    assert_eq!(
        host,
        Server::Challenge {
            version: 1,
            panels_v2: false,
            pcvr: false,
            handoff: false,
            stereo_v2: false,
            cast_link: false,
            quick: false,
        }
    );
    #[derive(Deserialize)]
    enum Legacy {
        Join { version: u16 },
        Challenge { version: u16 },
    }
    let hello = serde_json::to_string(&Client::Join {
        version: 1,
        panels_v2: true,
        pcvr: true,
        handoff: false,
        stereo_v2: true,
        single: true,
        high_rate: true,
    })
    .unwrap();
    let reply = serde_json::to_string(&Server::Challenge {
        version: 1,
        panels_v2: true,
        pcvr: true,
        handoff: false,
        stereo_v2: true,
        cast_link: true,
        quick: true,
    })
    .unwrap();
    assert!(matches!(
        serde_json::from_str(&hello),
        Ok(Legacy::Join { version: 1 })
    ));
    assert!(matches!(
        serde_json::from_str(&reply),
        Ok(Legacy::Challenge { version: 1 })
    ));
}
#[test]
fn headset_profiles_never_raise_the_pc_limits() {
    for fps in [10, 24, 30, 45, 72, 90] {
        for rate in [256, 800, 10240, 120000] {
            for q in [Quality::Native, Quality::Balanced, Quality::Saver] {
                let (f, r) = q.limit(fps, rate);
                assert!((10..=fps).contains(&f) && (256..=rate).contains(&r));
                if q == Quality::Native {
                    assert_eq!((f, r), (fps, rate));
                }
            }
        }
    }
}

pub fn newer(sequence: u32, last: u32) -> bool {
    let n = sequence.wrapping_sub(last);
    n != 0 && n < 1 << 31
}
#[derive(Default)]
pub struct Sequence(Option<u32>);
impl Sequence {
    pub fn take(&mut self, n: u32) -> bool {
        if self.0.is_some_and(|last| !newer(n, last)) {
            return false;
        }
        self.0 = Some(n);
        true
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pointer_handles_negative_monitors_and_edges() {
        assert_eq!(
            Point::new(0, 0., 0.).pixel(-1920, -12, 1920, 1080),
            (-1920, -12)
        );
        assert_eq!(
            Point::new(0, 1.1, 1.).pixel(-1920, -12, 1920, 1080),
            (-1, 1067)
        );
    }
    #[test]
    fn reordered_packets_and_wrap() {
        let mut s = Sequence::default();
        for i in [u32::MAX - 1, u32::MAX, 0, 1] {
            assert!(s.take(i))
        }
        assert!(!s.take(1));
        assert!(!s.take(u32::MAX));
        assert!(!s.take(0));
    }
}
