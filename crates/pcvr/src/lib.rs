//! Fixed-size packets on the authenticated OrbitDesk QUIC connection.
//! Little-endian, xyzw quaternions, metres, radians and seconds. -Z is forward.
#[cfg(not(target_endian = "little"))]
compile_error!("OrbitDesk PCVR requires a little-endian target");

use bytemuck::{Pod, Zeroable, bytes_of, try_pod_read_unaligned};

#[cfg(windows)]
pub mod ipc;
pub mod skeleton;
use skeleton::PackedHand;

pub const WIDTH: u32 = 3840;
pub const HEIGHT: u32 = 2016;
pub const HZ: u32 = 72;
pub const BALANCED_MBPS: u32 = 200;
pub const DEFAULT_MBPS: u32 = HEVC_MAX_MBPS;
pub const MIN_MBPS: u32 = 20;
pub const HEVC_MAX_MBPS: u32 = 240;
pub const AVC_MAX_MBPS: u32 = 300;
pub fn rate_limit(hevc: bool) -> u32 {
    if hevc { HEVC_MAX_MBPS } else { AVC_MAX_MBPS }
}
pub const IDENTITY: [f32; 4] = [0., 0., 0., 1.];
pub const SBS_MAGIC: &[u8; 4] = b"ODS1";
pub const SBS_HEADER: usize = 24;

pub mod buttons {
    pub const TRACKED: u32 = 1;
    pub const PRIMARY: u32 = 2;
    pub const SECONDARY: u32 = 4;
    pub const MENU: u32 = 8;
    pub const STICK: u32 = 16;
    pub const TRIGGER_TOUCH: u32 = 32;
    pub const PRIMARY_TOUCH: u32 = 64;
    pub const SECONDARY_TOUCH: u32 = 128;
    pub const STICK_TOUCH: u32 = 256;
    pub const REST_TOUCH: u32 = 512;
    pub const OPTICAL: u32 = 1024;
    /// Optical hand only. Keep the anatomical raw action for games which
    /// already compensate the device-to-palm rotation themselves.
    pub const PALM_AXES: u32 = 1 << 11;
    pub const ALL: u32 = 4095;
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct Pose {
    pub position: [f32; 3],
    pub rotation: [f32; 4],
    pub velocity: [f32; 3],
    pub angular: [f32; 3],
}
impl Default for Pose {
    fn default() -> Self {
        Self {
            rotation: IDENTITY,
            ..Self::zeroed()
        }
    }
}
fn bounded<const N: usize>(v: &[f32; N], lim: f32) -> bool {
    v.iter().all(|n| n.abs() <= lim)
}
pub fn valid_rotation(q: [f32; 4]) -> bool {
    (0.999..=1.001).contains(&q.iter().map(|n| n * n).sum::<f32>())
}
impl Pose {
    pub fn valid(&self) -> bool {
        bounded(&self.position, 100.)
            && valid_rotation(self.rotation)
            && bounded(&self.velocity, 40.)
            && bounded(&self.angular, 100.)
    }
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct Controller {
    pub pose: Pose,
    pub buttons: u32,
    pub trigger: f32,
    pub squeeze: f32,
    pub stick: [f32; 2],
}
impl Controller {
    fn valid(&self) -> bool {
        self.buttons & !buttons::ALL == 0
            && (self.buttons & buttons::PALM_AXES == 0 || self.buttons & buttons::OPTICAL != 0)
            && self.pose.valid()
            && [self.trigger, self.squeeze]
                .iter()
                .all(|n| (0.0..=1.0).contains(n))
            && bounded(&self.stick, 1.)
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct Tracking {
    pub seq: u32,
    pub ipd: f32,
    /// Tangents in OpenXR order: left, right, down, up. One array per eye.
    pub fov: [[f32; 4]; 2],
    pub head: Pose,
    pub hands: [Controller; 2],
    pub fingers: [PackedHand; 2],
}
impl Default for Tracking {
    fn default() -> Self {
        Self {
            seq: 0,
            ipd: 0.064,
            fov: [[-1., 1., -1., 1.]; 2],
            head: Pose::default(),
            hands: Default::default(),
            fingers: Default::default(),
        }
    }
}
impl Tracking {
    pub fn valid(&self) -> bool {
        (0.04..=0.09).contains(&self.ipd)
            && self
                .fov
                .iter()
                .all(|&[l, r, d, u]| [-l, r, -d, u].iter().all(|n| (0.18..=4.0).contains(n)))
            && self.head.valid()
            && self.hands.iter().all(Controller::valid)
            && self.hands.iter().zip(&self.fingers).all(|(c, f)| {
                if c.buttons & buttons::OPTICAL != 0 {
                    c.buttons & buttons::TRACKED != 0 && f.valid()
                } else {
                    f == &PackedHand::default()
                }
            })
    }
    pub fn encode(&self) -> Vec<u8> {
        // Keep controller-only packets small. Never fragment a pose or send
        // finger state independently of the corresponding controller transform.
        if self.hands.iter().any(|c| c.buttons & buttons::OPTICAL != 0) {
            packet(b"ODT3", self)
        } else {
            [
                b"ODT1".as_slice(),
                &bytes_of(self)[..std::mem::offset_of!(Self, fingers)],
            ]
            .concat()
        }
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let t: Self = if let Some(prefix) = bytes.strip_prefix(b"ODT1") {
            if prefix.len() != std::mem::offset_of!(Self, fingers) {
                return None;
            }
            let mut t = Self::zeroed();
            bytemuck::bytes_of_mut(&mut t)[..prefix.len()].copy_from_slice(prefix);
            t
        } else {
            if let Some(old) = bytes.strip_prefix(b"ODT2") {
                let prefix = std::mem::offset_of!(Self, fingers);
                if old.len() != prefix + 704 {
                    return None;
                }
                let mut t = Self::zeroed();
                bytemuck::bytes_of_mut(&mut t)[..prefix].copy_from_slice(&old[..prefix]);
                for (hand, bytes) in t.fingers.iter_mut().zip(old[prefix..].as_chunks::<352>().0) {
                    *hand = PackedHand::legacy(bytes)?;
                }
                t
            } else {
                unpack(b"ODT3", bytes)?
            }
        };
        t.valid().then_some(t)
    }
}
pub fn newer(seq: u32, previous: u32) -> bool {
    (seq.wrapping_sub(previous) as i32) > 0
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct Haptic {
    pub hand: u32,
    pub duration: f32,
    pub frequency: f32,
    pub amplitude: f32,
}
impl Haptic {
    pub fn valid(&self) -> bool {
        self.hand < 2
            && (0.0..=0.5).contains(&self.duration)
            && (0.0..=1000.).contains(&self.frequency)
            && (0.0..=1.).contains(&self.amplitude)
    }
    pub fn encode(&self) -> Vec<u8> {
        packet(b"ODH1", self)
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let v: Self = unpack(b"ODH1", bytes)?;
        v.valid().then_some(v)
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct View {
    pub seq: u32,
    pub rotation: [f32; 4],
}
impl View {
    pub fn prefix(&self) -> [u8; SBS_HEADER] {
        let mut out = [0; SBS_HEADER];
        out[..4].copy_from_slice(SBS_MAGIC);
        out[4..].copy_from_slice(bytes_of(self));
        out
    }
    pub fn header(&self) -> Vec<u8> {
        self.prefix().to_vec()
    }
    pub fn split(bytes: &[u8]) -> Option<(Self, &[u8])> {
        let (prefix, body) = bytes.split_at_checked(SBS_HEADER)?;
        let view: Self = unpack(SBS_MAGIC, prefix)?;
        (valid_rotation(view.rotation) && !body.is_empty()).then_some((view, body))
    }
}
/// QUIC datagrams can arrive after switching back to the same mode.
/// Keep the original wire format for standalone VR sessions. Negotiated
/// sessions also carry their mode generation so a delayed pose cannot
/// move the new session's sequence counter into the future.
pub fn scoped(mut packet: Vec<u8>, epoch: Option<u32>) -> Vec<u8> {
    if let Some(epoch) = epoch {
        packet.extend_from_slice(&epoch.to_le_bytes());
    }
    packet
}
pub fn in_epoch(packet: &[u8], epoch: Option<u32>) -> Option<&[u8]> {
    match epoch {
        None => Some(packet),
        Some(n) => packet.strip_suffix(&n.to_le_bytes()),
    }
}

fn packet<T: Pod>(magic: &[u8; 4], value: &T) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(4 + size_of::<T>());
    bytes.extend_from_slice(magic);
    bytes.extend_from_slice(bytes_of(value));
    bytes
}
fn unpack<T: Pod>(magic: &[u8; 4], bytes: &[u8]) -> Option<T> {
    try_pod_read_unaligned(bytes.strip_prefix(magic)?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn abi_and_mtu() {
        assert_eq!(size_of::<Pose>(), 52);
        assert_eq!(size_of::<Controller>(), 72);
        assert_eq!(size_of::<Tracking>(), 964);
        let t = Tracking::default();
        let data = t.encode();
        assert_eq!(data.len(), 240);
        assert_eq!(Tracking::decode(&data), Some(t));
        for n in 0..data.len() {
            assert_eq!(Tracking::decode(&data[..n]), None);
        }
        assert!(Haptic::decode(&data).is_none());
        assert!(Tracking::decode(&[&data[..], b"x"].concat()).is_none());
    }
    #[test]
    fn delayed_datagrams_cannot_cross_mode_generations() {
        let sample = Tracking {
            seq: 9001,
            ..Default::default()
        };
        let packet = scoped(sample.encode(), Some(5));
        assert_eq!(
            Tracking::decode(in_epoch(&packet, Some(5)).unwrap()),
            Some(sample)
        );
        assert!(in_epoch(&packet, Some(7)).is_none());
        assert!(Tracking::decode(&packet).is_none());
        assert_eq!(
            Tracking::decode(in_epoch(&sample.encode(), None).unwrap()),
            Some(sample)
        );
        let pulse = Haptic {
            hand: 1,
            duration: 0.1,
            amplitude: 0.5,
            frequency: 0.,
        };
        let packet = scoped(pulse.encode(), Some(3));
        assert_eq!(
            Haptic::decode(in_epoch(&packet, Some(3)).unwrap()),
            Some(pulse)
        );
        assert!(in_epoch(&packet, Some(5)).is_none());
    }
    #[test]
    fn no_invalid_poses_reach_steamvr() {
        for n in [f32::NAN, f32::INFINITY, 500.0] {
            let mut t = Tracking::default();
            t.hands[0].pose.angular[0] = n;
            assert!(Tracking::decode(&t.encode()).is_none());
            t.hands[0].pose = Pose::default();
            t.head.position[1] = n;
            assert!(!t.valid());
        }
        let mut t = Tracking::default();
        t.hands[0].buttons = buttons::PALM_AXES | buttons::TRACKED;
        assert!(Tracking::decode(&t.encode()).is_none());
        t.hands[0].buttons = 0;
        t.head.rotation = [0.; 4];
        assert!(!t.valid());
        t.head = Pose::default();
        t.fov[0][0] = 1.;
        assert!(!t.valid());
        assert!(newer(0, u32::MAX) && !newer(u32::MAX, 0) && !newer(2, 2));
    }
    #[test]
    fn haptic_and_stereo_are_separate() {
        let mut h = Haptic {
            hand: 1,
            duration: 0.1,
            frequency: 90.,
            amplitude: 0.7,
        };
        assert_eq!(Haptic::decode(&h.encode()), Some(h));
        h.duration = 1.;
        assert!(Haptic::decode(&h.encode()).is_none());
        let v = View {
            seq: 80,
            rotation: IDENTITY,
        };
        assert!(View::split(&v.header()).is_none());
        let b = [v.header(), vec![1, 2, 3]].concat();
        assert_eq!(View::split(&b), Some((v, &[1, 2, 3][..])));
    }
}
