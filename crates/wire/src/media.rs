//! One ordered stream per encoded picture sequence, independent of input and sound.
//! A stalled stream is reset and only restarted at an IDR. Never display a broken chain.
use crate::{AUDIO_SAMPLES, MAX_MIRROR, MAX_PANELS, MAX_VIDEO, Point};
use anyhow::{Result, ensure};
use bytes::{BufMut, Bytes, BytesMut};
use quinn::{Connection, RecvStream, SendStream};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};
use tokio::{io::AsyncReadExt, time::timeout};

pub async fn start_video(s: &mut SendStream, panel: u8, generation: u32) -> Result<()> {
    s.set_priority(if panel == 0 { 4 } else { 1 })?;
    s.write_all(&[b'V', panel]).await?;
    s.write_all(&generation.to_be_bytes()).await?;
    Ok(())
}
pub async fn video_header(r: &mut RecvStream) -> Result<(u8, u32)> {
    let mut b = [0; 6];
    timeout(Duration::from_secs(3), r.read_exact(&mut b)).await??;
    ensure!(
        b[0] == b'V' && (b[1] as usize) < MAX_PANELS,
        "invalid feed header"
    );
    Ok((b[1], u32::from_be_bytes(b[2..6].try_into()?)))
}
pub async fn write_frame(s: &mut SendStream, key: bool, data: &[u8]) -> Result<()> {
    ensure!(
        !data.is_empty() && data.len() <= MAX_VIDEO,
        "bad video packet size"
    );
    let tag = (data.len() as u32) | ((key as u32) << 31);
    s.write_all(&tag.to_be_bytes()).await?;
    s.write_all(data).await?;
    Ok(())
}
/// Pass ownership of a compressed frame to Quinn. All chunks are part of
/// the same ordered message. A cancelled write must reset the stream.
pub async fn send_frame(s: &mut SendStream, key: bool, data: Bytes) -> Result<()> {
    ensure!(
        (1..=MAX_VIDEO).contains(&data.len()),
        "bad video packet size"
    );
    let tag = (data.len() as u32) | ((key as u32) << 31);
    let mut chunks = [Bytes::copy_from_slice(&tag.to_be_bytes()), data];
    s.write_all_chunks(&mut chunks).await?;
    Ok(())
}
#[derive(Clone, Debug)]
pub struct Frame {
    pub key: bool,
    pub data: Bytes,
    pub arrived: Instant,
}
pub async fn frame(r: &mut RecvStream) -> Result<Frame> {
    let mut header = [0; 4];
    r.read_exact(&mut header).await?;
    let tag = u32::from_be_bytes(header);
    let n = (tag & 0x7fff_ffff) as usize;
    ensure!((1..=MAX_VIDEO).contains(&n), "bad video packet size");
    // Read straight into spare capacity. Limit the reader to this frame:
    // a coalesced QUIC read may already contain the next length prefix.
    let mut b = BytesMut::with_capacity(n);
    let mut part = r.take(n as u64);
    timeout(Duration::from_secs(3), async {
        while b.len() < n {
            ensure!(part.read_buf(&mut b).await? > 0, "truncated video");
        }
        Ok::<(), anyhow::Error>(())
    })
    .await??;
    Ok(Frame {
        key: tag >> 31 != 0,
        data: b.freeze(),
        arrived: Instant::now(),
    })
}

#[derive(Default)]
pub struct DecoderQueue {
    queue: VecDeque<Frame>,
    generation: Option<u32>,
    interrupted: Option<(u32, crate::Interruption)>,
    epoch: u32,
    sync: bool,
    preparing: bool,
    key_taken: Option<Instant>,
    pub drops: u32,
}
impl DecoderQueue {
    pub fn issue(&self) -> Option<crate::Interruption> {
        self.interrupted.map(|(_, i)| i)
    }
    /// MediaCodec may take more than four display intervals to configure.
    /// Only expand the queue while the first IDR is waiting on this step.
    pub fn preparing(&mut self, value: bool) {
        self.preparing = value;
    }
    /// None means that a different stream already owns this decoder.
    pub fn needs_key(&self, generation: u32) -> Option<bool> {
        (self.generation == Some(generation) && self.interrupted.is_none()).then_some(!self.sync)
    }
    pub fn epoch(&self) -> u32 {
        self.epoch
    }
    /// Reliable control and video use independently ordered QUIC streams.
    /// A delayed notification must not blank an already recovered screen.
    pub fn interrupt(&mut self, through: u32, issue: crate::Interruption) {
        if self
            .generation
            .is_some_and(|g| crate::newer(g, through) && self.sync)
            || self
                .interrupted
                .is_some_and(|(g, _)| crate::newer(g, through))
        {
            return;
        }
        self.reset();
        self.epoch = self.epoch.wrapping_add(1);
        self.interrupted = Some((through, issue));
    }
    pub fn push(&mut self, g: u32, frame: Frame) -> bool {
        if let Some((through, _)) = self.interrupted {
            if !crate::newer(g, through) || !frame.key {
                return false;
            }
            self.interrupted = None;
        }
        if self.generation != Some(g) {
            if self.generation.is_some_and(|last| !crate::newer(g, last)) {
                return false;
            }
            self.reset();
            self.generation = Some(g);
        }
        // A slow IDR can briefly stall a decoder. Losing the fifth frame
        // otherwise invalidates every delta until the next (~500ms) IDR.
        // Never delay dequeue or increase the steady-state depth. Bound
        // temporary slack by age, compressed bytes and number of frames.
        if frame.key || (self.queue.len() >= 4 && !self.transient_slack(&frame)) {
            self.reset()
        }
        self.sync |= frame.key;
        if !self.sync {
            self.drops = self.drops.saturating_add(1);
            return false;
        }
        self.queue.push_back(frame);
        true
    }
    fn transient_slack(&self, frame: &Frame) -> bool {
        // The last pending delta can be much younger than the IDR
        // itself while the decoder is already catching up.
        const OLDEST_DELTA: Duration = Duration::from_millis(85);
        const RECOVERY: Duration = Duration::from_millis(120);
        let Some(first) = self.queue.front() else {
            return false;
        };
        let startup = self.preparing
            && first.key
            && self.queue.len() < 12
            && first.arrived.elapsed() < Duration::from_millis(150);
        let key_decode = self.key_taken.is_some_and(|at| at.elapsed() < RECOVERY)
            && self.queue.len() < 7
            && first.arrived.elapsed() < OLDEST_DELTA;
        (startup || key_decode)
            && self.queue.iter().map(|f| f.data.len()).sum::<usize>() + frame.data.len()
                <= 6 * 1024 * 1024
    }
    pub fn peek(&self) -> Option<&Frame> {
        self.queue.front()
    }
    pub fn pop(&mut self) -> Option<Frame> {
        let frame = self.queue.pop_front()?;
        if frame.key {
            self.key_taken = Some(Instant::now());
        } else if self.queue.len() < 3 {
            self.key_taken = None;
        }
        Some(frame)
    }
    pub fn decoder_lost(&mut self) {
        self.reset();
        self.epoch = self.epoch.wrapping_add(1);
        self.preparing = false;
    }
    pub fn reset(&mut self) {
        self.key_taken = None;
        self.drops = self.drops.saturating_add(self.queue.len() as u32);
        self.queue.clear();
        self.sync = false;
    }
}

pub async fn send_mirror(c: &Connection, seq: u32, jpeg: &[u8]) -> Result<()> {
    ensure!(
        !jpeg.is_empty() && jpeg.len() <= MAX_MIRROR,
        "invalid cast size"
    );
    let mut s = c.open_uni().await?;
    s.set_priority(-2)?;
    s.write_all(&seq.to_be_bytes()).await?;
    s.write_all(jpeg).await?;
    s.finish()?;
    Ok(())
}
pub async fn read_mirror(mut s: RecvStream) -> Result<(u32, Vec<u8>)> {
    let mut seq = [0; 4];
    s.read_exact(&mut seq).await?;
    let bytes = s.read_to_end(MAX_MIRROR).await?;
    ensure!(!bytes.is_empty(), "empty cast");
    Ok((u32::from_be_bytes(seq), bytes))
}
/// Motion is replaceable. Button edges and wheels also carry exact coordinates
/// on the reliable stream, so a dropped motion cannot move the click target.
pub fn cursor(seq: u32, at: Point) -> Bytes {
    let mut b = BytesMut::with_capacity(10);
    b.put_u8(b'C');
    b.put_u32(seq);
    b.put_u8(at.panel);
    b.put_u16(at.x);
    b.put_u16(at.y);
    b.freeze()
}
pub fn parse_cursor(b: &[u8]) -> Option<(u32, Point)> {
    if b.len() != 10 || b[0] != b'C' || (b[5] as usize) >= MAX_PANELS {
        return None;
    }
    Some((
        u32::from_be_bytes(b[1..5].try_into().ok()?),
        Point {
            panel: b[5],
            x: u16::from_be_bytes([b[6], b[7]]),
            y: u16::from_be_bytes([b[8], b[9]]),
        },
    ))
}

/// One cumulative receipt for a frame that has arrived in full. This is
/// deliberately separate from measured decode time and presentation FPS.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Receipt {
    pub panel: u8,
    pub generation: u32,
    pub through: u32,
    pub need_key: bool,
}
impl Receipt {
    pub fn packet(self) -> Bytes {
        let mut b = BytesMut::with_capacity(10);
        b.put_u8(if self.need_key { b'K' } else { b'R' });
        b.put_u8(self.panel);
        b.put_u32(self.generation);
        b.put_u32(self.through);
        b.freeze()
    }
    pub fn parse(b: &[u8]) -> Option<Self> {
        if b.len() != 10 || !matches!(b[0], b'K' | b'R') || b[1] as usize >= MAX_PANELS {
            return None;
        }
        Some(Self {
            panel: b[1],
            generation: u32::from_be_bytes(b[2..6].try_into().ok()?),
            through: u32::from_be_bytes(b[6..10].try_into().ok()?),
            need_key: b[0] == b'K',
        })
    }
}

pub fn sound(seq: u32, samples: &[i16; AUDIO_SAMPLES]) -> Bytes {
    let mut b = BytesMut::with_capacity(5 + samples.len() * 2);
    b.put_u8(b'A');
    b.put_u32(seq);
    for &s in samples {
        b.put_i16_le(s)
    }
    b.freeze()
}
/// Bounded, sequence-indexed stereo playout. Packets may arrive out of order
/// until their first sample is requested. No allocation in the audio callback.
#[derive(Default)]
pub struct Jitter {
    slots: [Option<(u32, [i16; AUDIO_SAMPLES])>; 16],
    head: Option<u32>,
    span: usize,
    offset: usize,
    running: bool,
    played: bool,
}
impl Jitter {
    const START: usize = 4; // 20 ms at 48 kHz
    const LIMIT: usize = 10;
    fn index(n: u32) -> usize {
        (n & 15) as usize
    }
    pub fn push(&mut self, b: &[u8]) {
        if b.len() != 5 + 2 * AUDIO_SAMPLES || b[0] != b'A' {
            return;
        }
        let seq = u32::from_be_bytes(b[1..5].try_into().unwrap());
        let mut head = *self.head.get_or_insert(seq);
        if head != seq && !crate::newer(seq, head) {
            let before = head.wrapping_sub(seq) as usize;
            if self.played || before >= Self::START || self.span + before > Self::LIMIT {
                return;
            }
            self.span += before;
            head = seq;
            self.head = Some(seq);
        }
        let mut at = seq.wrapping_sub(head) as usize;
        if at == 0 && self.offset != 0 {
            return;
        }
        if at >= self.span + Self::START {
            // A discontinuity must not resurrect stale audio after a long pause.
            self.slots.fill(None);
            self.span = 0;
            self.offset = 0;
            self.running = false;
            self.head = Some(seq);
            at = 0;
        } else if at >= Self::LIMIT {
            // Bound latency when the consumer stalls. Keep only the newest 20 ms.
            let keep = seq.wrapping_sub(Self::START as u32 - 1);
            self.head = Some(keep);
            self.offset = 0;
            self.span = 0;
            at = Self::START - 1;
        }
        self.span = self.span.max(at + 1);
        let slot = &mut self.slots[Self::index(seq)];
        if slot.as_ref().is_some_and(|(n, _)| *n == seq) {
            return;
        }
        let mut block = [0; AUDIO_SAMPLES];
        for (sample, bytes) in block.iter_mut().zip(b[5..].as_chunks::<2>().0) {
            *sample = i16::from_le_bytes(*bytes)
        }
        *slot = Some((seq, block));
    }
    pub fn fill(&mut self, out: &mut [i16]) {
        out.fill(0);
        if !self.running && self.span < Self::START {
            return;
        }
        self.running = true;
        let mut at = 0;
        while at < out.len() && self.span > 0 {
            self.played = true;
            let head = self.head.unwrap();
            let slot = &mut self.slots[Self::index(head)];
            let n = (AUDIO_SAMPLES - self.offset).min(out.len() - at);
            if let Some((seq, data)) = slot
                && *seq == head
            {
                out[at..at + n].copy_from_slice(&data[self.offset..self.offset + n]);
            }
            at += n;
            self.offset += n;
            if self.offset == AUDIO_SAMPLES {
                *slot = None;
                self.head = Some(head.wrapping_add(1));
                self.span -= 1;
                self.offset = 0;
            }
        }
        if at < out.len() {
            self.running = false;
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reordered_stereo_wrap_and_fractional_callback() {
        let mut j = Jitter::default();
        for (seq, v) in [
            (0, 3),
            (u32::MAX - 1, 1),
            (1, 4),
            (u32::MAX, 2),
            (u32::MAX, 44),
        ] {
            j.push(&sound(seq, &[v; AUDIO_SAMPLES]));
        }
        let mut out = [0; 4 * AUDIO_SAMPLES];
        for chunk in out.chunks_mut(366) {
            j.fill(chunk)
        }
        for (i, p) in out.as_chunks::<AUDIO_SAMPLES>().0.iter().enumerate() {
            assert!(p.iter().all(|&s| s == i as i16 + 1));
        }
        j.push(&sound(1, &[9; AUDIO_SAMPLES]));
        assert_eq!(j.span, 0);
    }
    #[test]
    fn bounded_latency_and_discontinuity() {
        let mut j = Jitter::default();
        for i in 0..=10 {
            j.push(&sound(i, &[i as i16; AUDIO_SAMPLES]));
            assert!(j.span <= 10)
        }
        let mut out = [0; 2 * AUDIO_SAMPLES];
        j.fill(&mut out);
        assert_eq!((out[0], out[AUDIO_SAMPLES]), (7, 8));
        j.push(&sound(30, &[1; AUDIO_SAMPLES]));
        j.fill(&mut out);
        assert!(out.iter().all(|v| *v == 0));
    }
    #[test]
    fn audio_gap_and_underrun() {
        let mut j = Jitter::default();
        for n in [0, 1, 3, 3] {
            j.push(&sound(n, &[9; AUDIO_SAMPLES]))
        }
        let mut output = [0; 5 * AUDIO_SAMPLES];
        j.fill(&mut output);
        for (i, p) in output.as_chunks::<AUDIO_SAMPLES>().0.iter().enumerate() {
            assert_eq!(p[0], if matches!(i, 2 | 4) { 0 } else { 9 })
        }
    }
    #[test]
    fn slow_decoder_start_does_not_discard_its_first_keyframe() {
        let mut q = DecoderQueue::default();
        let delta = |key| Frame {
            key,
            data: Bytes::from_static(&[4]),
            arrived: Instant::now(),
        };
        q.preparing(true);
        assert!(q.push(5, delta(true)));
        for _ in 0..8 {
            assert!(q.push(5, delta(false)))
        }
        q.preparing(false);
        assert!(q.pop().unwrap().key);
        while q.pop().is_some() {}
        for _ in 0..4 {
            assert!(q.push(5, delta(false)))
        }
        assert!(!q.push(5, delta(false)));
        q.preparing(true);
        assert!(q.push(6, delta(true)));
        for _ in 1..12 {
            assert!(q.push(6, delta(false)))
        }
        assert!(!q.push(6, delta(false)));
        assert!(q.peek().is_none());
    }
    #[test]
    fn short_keyframe_decode_spike_keeps_delta_chain_and_does_not_raise_steady_limit() {
        let f = |key| Frame {
            key,
            data: Bytes::from_static(&[4]),
            arrived: Instant::now(),
        };
        let mut q = DecoderQueue::default();
        assert!(q.push(5, f(true)));
        assert!(q.pop().unwrap().key);
        // IDR has entered the decoder. A 65ms keyframe decoding stall at
        // 72Hz can accumulate five or six consecutive frames.
        for _ in 0..6 {
            assert!(q.push(5, f(false)));
        }
        for _ in 0..6 {
            assert!(!q.pop().unwrap().key);
        }
        assert_eq!(q.drops, 0);
        for _ in 0..4 {
            assert!(q.push(5, f(false)));
        }
        assert!(!q.push(5, f(false)));
        assert_eq!(q.drops, 5);
        assert!(q.pop().is_none());
    }
    #[test]
    fn keyframe_slack_has_time_byte_and_count_limits() {
        for case in 0..4 {
            let f = |key| Frame {
                key,
                data: Bytes::from_static(&[1]),
                arrived: Instant::now(),
            };
            let mut q = DecoderQueue::default();
            assert!(q.push(7, f(true)));
            assert!(q.pop().unwrap().key);
            for _ in 0..4 {
                assert!(q.push(7, f(false)));
            }
            match case {
                0 => q.key_taken = Some(Instant::now() - Duration::from_millis(125)),
                1 => {
                    let bytes = Bytes::from(vec![1; 2 * 1024 * 1024]);
                    for f in &mut q.queue {
                        f.data = bytes.clone();
                    }
                }
                2 => {
                    for _ in 4..7 {
                        assert!(q.push(7, f(false)));
                    }
                }
                _ => {
                    q.queue.front_mut().unwrap().arrived =
                        Instant::now() - Duration::from_millis(95)
                }
            }
            assert!(!q.push(7, f(false)));
            assert!(q.pop().is_none());
            assert!(q.key_taken.is_none());
            assert!(!q.push(7, f(false)));
            assert!(q.push(7, f(true)));
        }
    }
    #[test]
    fn decoder_already_catching_up_after_keyframe_keeps_only_recent_deltas() {
        let f = |key| Frame {
            key,
            data: Bytes::from_static(&[4]),
            arrived: Instant::now(),
        };
        let mut q = DecoderQueue::default();
        q.push(1, f(true));
        q.pop().unwrap();
        q.key_taken = Some(Instant::now() - Duration::from_millis(90));
        for _ in 0..5 {
            assert!(q.push(1, f(false)));
        }
        q.pop().unwrap();
        q.queue.front_mut().unwrap().arrived = Instant::now() - Duration::from_millis(64);
        assert!(q.push(1, f(false)));
        assert_eq!(q.drops, 0);
        q.queue.front_mut().unwrap().arrived = Instant::now() - Duration::from_millis(100);
        assert!(!q.push(1, f(false)));
        assert!(q.pop().is_none());
    }
    #[test]
    fn switching_stream_cancels_keyframe_slack() {
        let mut q = DecoderQueue::default();
        let f = |key| Frame {
            key,
            arrived: Instant::now(),
            data: Bytes::from_static(&[1]),
        };
        assert!(q.push(2, f(true)));
        q.pop().unwrap();
        assert!(q.key_taken.is_some());
        q.interrupt(2, crate::Interruption::Standby);
        assert!(!q.push(2, f(true)));
        assert!(q.key_taken.is_none());
        assert!(q.push(3, f(true)));
        assert!(q.key_taken.is_none());
        assert!(q.pop().unwrap().key);
        assert!(q.push(4, f(true)));
        assert!(q.key_taken.is_none());
    }
    #[test]
    fn queue_never_resumes_on_delta() {
        let mut q = DecoderQueue::default();
        let f = |key| Frame {
            key,
            data: Bytes::from_static(&[1]),
            arrived: Instant::now(),
        };
        assert!(!q.push(5, f(false)));
        assert!(q.push(5, f(true)));
        for _ in 0..3 {
            assert!(q.push(5, f(false)))
        }
        assert!(!q.push(5, f(false)));
        assert!(q.pop().is_none());
        assert!(q.push(6, f(true)));
        assert!(!q.push(5, f(true)));
        assert!(q.pop().unwrap().key)
    }
    #[test]
    fn interruptions_hide_old_frames_and_require_a_new_key() {
        use crate::Interruption::*;
        for generation in [1, 42, u32::MAX] {
            let frame = |key| Frame {
                key,
                data: Bytes::from_static(&[1]),
                arrived: Instant::now(),
            };
            let mut q = DecoderQueue::default();
            assert!(q.push(generation, frame(true)));
            q.interrupt(generation, Minimized);
            assert_eq!(q.issue(), Some(Minimized));
            assert!(q.pop().is_none());
            assert!(!q.push(generation, frame(true)));
            let next = generation.wrapping_add(1);
            assert!(!q.push(next, frame(false)));
            assert_eq!(q.issue(), Some(Minimized));
            assert!(q.push(next, frame(true)));
            q.interrupt(generation, Resizing);
            assert_eq!(q.issue(), None);
            assert_eq!(q.epoch(), 1);
            assert!(q.pop().is_some());
        }
    }
    #[test]
    fn bad_short_packets() {
        for n in 0..=32 {
            assert!(parse_cursor(&vec![0; n]).is_none());
            assert!(Receipt::parse(&vec![0; n]).is_none());
        }
        for need_key in [true, false] {
            let ack = Receipt {
                panel: 2,
                generation: 4,
                through: u32::MAX,
                need_key,
            };
            assert_eq!(Receipt::parse(&ack.packet()), Some(ack));
            assert!(parse_cursor(&ack.packet()).is_none());
        }
        let p = Point::new(2, 0.1, 0.9);
        assert_eq!(parse_cursor(&cursor(42, p)), Some((42, p)));
    }
}
