//! PC -> headset. One 5 ms, 48 kHz stereo s16le block per authenticated
//! QUIC DATAGRAM. Neither direction waits for retransmission of late audio.
use bytes::{BufMut, Bytes, BytesMut};
use std::time::{Duration, Instant};

const MAGIC: &[u8; 4] = b"ODR1";
const HEADER: usize = 13;
pub const FRAMES: usize = 240;
pub const PCM: usize = FRAMES * 4;
pub const SIZE: usize = HEADER + PCM;
const START: u32 = 4;
const MAX: u32 = 16;
const STALE: Duration = Duration::from_millis(130);
const TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
#[repr(u8)]
pub enum State {
    #[default]
    Waiting = 0,
    Off = 1,
    Enabled = 2,
    Unavailable = 3,
}
const DATA: u8 = 4;

/// A small feedback message for the current enable epoch. Only the local
/// user's switch can start Windows capture. No remote control messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Playout {
    Idle = 0,
    Playing = 1,
    Muted = 2,
    Failed = 3,
}
impl Playout {
    pub fn from_code(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(Self::Idle),
            1 => Some(Self::Playing),
            2 => Some(Self::Muted),
            3 => Some(Self::Failed),
            _ => None,
        }
    }
    pub fn report(self, epoch: u32) -> Bytes {
        let mut b = BytesMut::with_capacity(9);
        b.extend_from_slice(b"ODP1");
        b.put_u32(epoch);
        b.put_u8(self as u8);
        b.freeze()
    }
    pub fn read(data: &[u8]) -> Option<(u32, Self)> {
        if data.len() != 9 || !data.starts_with(b"ODP1") {
            return None;
        }
        Some((
            u32::from_be_bytes(data[4..8].try_into().ok()?),
            Self::from_code(data[8])?,
        ))
    }
}

fn header(tag: u8, epoch: u32, sequence: u32, capacity: usize) -> BytesMut {
    let mut b = BytesMut::with_capacity(capacity);
    b.extend_from_slice(MAGIC);
    b.put_u8(tag);
    b.put_u32(epoch);
    b.put_u32(sequence);
    b
}
pub fn status(state: State, epoch: u32) -> Bytes {
    header(state as u8, epoch, 0, HEADER).freeze()
}
pub fn block(epoch: u32, seq: u32, pcm: &[u8; PCM]) -> Bytes {
    let mut b = header(DATA, epoch, seq, SIZE);
    b.extend_from_slice(pcm);
    b.freeze()
}
fn newer(n: u32, base: u32) -> bool {
    n != base && n.wrapping_sub(base) < 1 << 31
}

struct Slot {
    seq: u32,
    at: Instant,
    data: Bytes,
}
#[derive(Default)]
pub struct Buffer {
    slots: [Option<Slot>; MAX as usize],
    next: u32,
    end: u32,
    armed: bool,
    epoch: Option<u32>,
    state: State,
    last: Option<Instant>,
    last_data: Option<Instant>,
    output: Option<(Instant, Playout)>,
    pub received: u64,
    pub losses: u64,
}
impl Buffer {
    fn clear(&mut self) {
        self.slots.fill_with(|| None);
        self.armed = false;
        self.end = 0;
        self.next = 0;
        self.last_data = None;
    }
    pub fn state(&self, now: Instant) -> State {
        if self
            .last
            .is_none_or(|t| now.saturating_duration_since(t) > TIMEOUT)
        {
            State::Waiting
        } else {
            self.state
        }
    }
    pub fn note(&mut self, output: Playout, now: Instant) {
        self.output = Some((now, output));
    }
    pub fn reply(&self, now: Instant) -> Option<Bytes> {
        if self.state(now) != State::Enabled {
            return None;
        }
        let (at, p) = self.output?;
        if p != Playout::Failed && now.saturating_duration_since(at) > Duration::from_secs(2) {
            return None;
        }
        Some(p.report(self.epoch?))
    }
    pub fn insert(&mut self, buf: Bytes, now: Instant) -> bool {
        if !matches!(buf.len(), HEADER | SIZE) || !buf.starts_with(MAGIC) {
            return false;
        }
        let tag = buf[4];
        if (tag == DATA) != (buf.len() == SIZE) {
            return false;
        }
        let state = match tag {
            1 => State::Off,
            2 | DATA => State::Enabled,
            3 => State::Unavailable,
            _ => return false,
        };
        let epoch = u32::from_be_bytes(buf[5..9].try_into().unwrap());
        if self.epoch != Some(epoch) {
            if self.epoch.is_some_and(|e| !newer(epoch, e)) {
                return false;
            }
            self.epoch = Some(epoch);
            self.clear();
            if !matches!(self.output, Some((_, Playout::Failed))) {
                self.output = None;
            }
        } else if self.state != state {
            return false;
        }
        self.state = state;
        self.last = Some(now);
        if tag != DATA {
            return true;
        }
        let n = u32::from_be_bytes(buf[9..13].try_into().unwrap());
        if self
            .last_data
            .is_none_or(|t| now.saturating_duration_since(t) > STALE)
        {
            self.clear();
            self.next = n;
            self.end = n;
        }
        let mut delta = n.wrapping_sub(self.next);
        if delta >= 1 << 31 {
            if !self.armed && self.next.wrapping_sub(n) <= START && self.end.wrapping_sub(n) < MAX {
                self.next = n;
                delta = 0;
            } else {
                return false;
            }
        }
        // Cut the backlog after a delayed burst, instead of accumulating
        // another full sound buffer every time the game stalls.
        if delta >= MAX {
            self.losses += u64::from(delta);
            self.clear();
            self.next = n;
            self.end = n;
        }
        let i = (n % MAX) as usize;
        if self.slots[i].as_ref().is_some_and(|old| old.seq == n) {
            return false;
        }
        self.slots[i] = Some(Slot {
            seq: n,
            at: now,
            data: buf.slice(HEADER..),
        });
        if newer(n.wrapping_add(1), self.end) {
            self.end = n.wrapping_add(1);
        }
        self.last_data = Some(now);
        self.received += 1;
        true
    }
    /// Return one bounded block. Missing packets are concealed by silence.
    /// No sample survives an off transition, long pause, or a new connection.
    pub fn pull(&mut self, now: Instant, out: &mut [u8; PCM]) -> bool {
        if self
            .last_data
            .is_none_or(|t| now.saturating_duration_since(t) > STALE)
        {
            if self.last_data.is_some() {
                self.clear();
            }
            return false;
        }
        let depth = self.end.wrapping_sub(self.next);
        if !self.armed && depth < START {
            return false;
        }
        if depth == 0 {
            return false;
        }
        self.armed = true;
        let n = self.next;
        self.next = n.wrapping_add(1);
        let item = self.slots[(n % MAX) as usize].take();
        if let Some(slot) = item
            && slot.seq == n
            && now.saturating_duration_since(slot.at) <= STALE
        {
            out.copy_from_slice(&slot.data);
        } else {
            self.losses += 1;
            out.fill(0);
        }
        true
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn feedback_belongs_to_one_enabled_epoch() {
        let mut b = Buffer::default();
        let t = Instant::now();
        assert!(b.insert(status(State::Enabled, 21), t));
        assert!(b.reply(t).is_none());
        b.note(Playout::Playing, t);
        let msg = b.reply(t).unwrap();
        assert_eq!(Playout::read(&msg), Some((21, Playout::Playing)));
        assert_eq!(Playout::read(&msg[..8]), None);
        assert!(b.reply(t + Duration::from_millis(2100)).is_none());
        assert!(!b.insert(msg, t));
        assert!(b.insert(status(State::Off, 22), t));
        assert!(b.reply(t).is_none());
        assert!(b.insert(status(State::Enabled, 23), t));
        assert!(b.reply(t).is_none());
    }
    #[test]
    fn loss_reordering_and_counter_wrap() {
        let mut b = Buffer::default();
        let t = Instant::now();
        for n in [u32::MAX, 0, u32::MAX - 1, 2] {
            assert!(b.insert(block(1, n, &[n as u8; PCM]), t));
        }
        let mut dest = [5u8; PCM];
        for value in [254, 255, 0, 0, 2] {
            assert!(b.pull(t, &mut dest));
            assert_eq!(dest, [value; PCM]);
        }
        assert_eq!(b.losses, 1);
        assert!(!b.pull(t, &mut dest));
    }
    #[test]
    fn off_discards_all_previous_audio_and_duplicate_status_cannot_resurrect_it() {
        let mut b = Buffer::default();
        let t = Instant::now();
        for n in 0..6 {
            assert!(b.insert(block(1, n, &[48; PCM]), t));
        }
        assert!(b.insert(status(State::Off, 2), t));
        assert!(!b.insert(block(1, 7, &[48; PCM]), t));
        assert!(!b.insert(block(2, 7, &[48; PCM]), t));
        assert!(!b.pull(t, &mut [0; PCM]));
        assert_eq!(b.state(t), State::Off);
        assert!(b.insert(status(State::Enabled, 3), t));
        assert_eq!(
            b.state(t + TIMEOUT + Duration::from_millis(20)),
            State::Waiting
        );
    }
    #[test]
    fn queue_is_bounded_and_stale_blocks_expire() {
        let mut b = Buffer::default();
        let t = Instant::now();
        for i in 0..255 {
            assert!(b.insert(block(1, i, &[i as u8; PCM]), t));
        }
        let mut out = [0; PCM];
        assert!(b.pull(t, &mut out));
        assert!(out[0] > 230);
        assert!(!b.pull(t + Duration::from_secs(1), &mut out));
        for n in 0..SIZE + 3 {
            assert!(!b.insert(Bytes::from(vec![0; n]), t));
        }
        assert!(!b.insert(block(1, 0, &out).slice(..HEADER), t));
    }
}
