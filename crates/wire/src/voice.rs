//! Dedicated Quest microphone datagrams. Each block contains 10 ms of
//! 48 kHz mono signed PCM. Status messages never carry samples.
use bytes::{BufMut, Bytes, BytesMut};

pub const PCM: usize = 480 * 2;
const MAGIC: &[u8; 4] = b"ODM1";
const HEADER: usize = 9;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum State {
    Muted = 0,
    Speech = 1,
    Busy = 2,
    Failed = 3,
}
impl State {
    pub fn from_code(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Muted),
            1 => Some(Self::Speech),
            2 => Some(Self::Busy),
            3 => Some(Self::Failed),
            _ => None,
        }
    }
    fn len(self) -> usize {
        if self == Self::Speech { PCM } else { 0 }
    }
    pub fn encode(self, sequence: u32, pcm: &[u8]) -> Option<Bytes> {
        if pcm.len() != self.len() {
            return None;
        }
        let mut b = BytesMut::with_capacity(HEADER + pcm.len());
        b.extend_from_slice(MAGIC);
        b.put_u32(sequence);
        b.put_u8(self as u8);
        b.extend_from_slice(pcm);
        Some(b.freeze())
    }
    pub fn read(data: &[u8]) -> Option<(u32, Self, &[u8])> {
        if !data.starts_with(MAGIC) {
            return None;
        }
        let seq = u32::from_be_bytes(data.get(4..8)?.try_into().ok()?);
        let tag = Self::from_code(*data.get(8)?)?;
        let pcm = &data[HEADER..];
        (tag.len() == pcm.len()).then_some((seq, tag, pcm))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn voice_is_not_a_game_or_status_channel() {
        let buf = [27; PCM];
        for tag in [State::Muted, State::Busy, State::Failed] {
            assert!(tag.encode(1, &buf).is_none());
            assert_eq!(
                State::read(&tag.encode(3, &[]).unwrap()),
                Some((3, tag, &[][..]))
            );
        }
        let block = State::Speech.encode(42, &buf).unwrap();
        assert_eq!(State::read(&block), Some((42, State::Speech, &buf[..])));
        assert!(State::Speech.encode(2, &[]).is_none());
        for i in 0..block.len() {
            assert!(State::read(&block[..i]).is_none());
        }
        assert!(State::read(&crate::monitor::block(3, 4, &buf)).is_none());
    }
}
