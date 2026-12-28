//! Single Windows render loopback for the desktop, SteamVR and background Cast.
//! No capture until a locally enabled session subscribes. All COM calls stay on
//! the owning thread, and the final unsubscribe closes the device.
use orbit_wire::monitor::PCM;
use parking_lot::Mutex;
use std::{
    ffi::c_void,
    net::IpAddr,
    ptr,
    sync::{
        Arc, LazyLock,
        atomic::{
            AtomicI32, AtomicU64,
            Ordering::{Acquire, Release},
        },
    },
    time::{Duration, Instant},
};
use tokio::sync::mpsc;

unsafe extern "C" {
    fn orbit_pc_open(self_test: u32, out: *mut *mut c_void) -> i32;
    fn orbit_pc_read(stream: *mut c_void, out: *mut u8, capacity: u32, bytes: *mut u32) -> i32;
    fn orbit_pc_close(stream: *mut c_void);
}
struct Device(*mut c_void);
impl Device {
    fn open(test_self: bool) -> Result<Self, i32> {
        let mut p = ptr::null_mut();
        // SAFETY: the C++ owner is opened, read and destroyed on this worker.
        let result = unsafe { orbit_pc_open(u32::from(test_self), &mut p) };
        if result < 0 || p.is_null() {
            Err(result)
        } else {
            Ok(Self(p))
        }
    }
    fn read(&mut self, buf: &mut [u8; 19200]) -> Result<usize, i32> {
        let mut n = 0;
        // SAFETY: the SDK adapter checks capacity and releases every packet.
        let hr = unsafe { orbit_pc_read(self.0, buf.as_mut_ptr(), buf.len() as u32, &mut n) };
        if hr < 0 || n > buf.len() as u32 || !n.is_multiple_of(4) {
            Err(hr)
        } else {
            Ok(n as usize)
        }
    }
}
impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: unique COM owner, never sent to another thread.
        unsafe { orbit_pc_close(self.0) }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Route {
    Desktop,
    Cast,
}

type Block = [u8; PCM];
struct Frame {
    epoch: u64,
    when: Instant,
    pcm: Option<Arc<Block>>,
}
#[derive(Default)]
struct Channel {
    epoch: AtomicU64,
    error: AtomicI32,
}
struct Sink {
    peer: IpAddr,
    path: Route,
    channel: Arc<Channel>,
    sending: bool,
    since: Instant,
    queue: mpsc::Sender<Frame>,
}
#[derive(Default)]
struct Mixer {
    sinks: Vec<Sink>,
    running: bool,
}
impl Mixer {
    fn reroute(&mut self) {
        // A live background subscription has priority for that one headset.
        // Another Quest on the same PC neither inherits nor blocks this route.
        for i in 0..self.sinks.len() {
            let item = &self.sinks[i];
            let highest = self
                .sinks
                .iter()
                .rposition(|s| s.peer == item.peer && s.path == Route::Cast)
                .or_else(|| self.sinks.iter().rposition(|s| s.peer == item.peer));
            let sink = &mut self.sinks[i];
            if sink.sending != (highest == Some(i)) {
                sink.sending = !sink.sending;
                sink.since = Instant::now();
                sink.channel.epoch.fetch_add(1, Release);
            }
        }
    }
    fn publish(&self, pcm: Option<Arc<Block>>, started: Instant) {
        let when = Instant::now();
        for sink in &self.sinks {
            // A 25 ms idle tick also allows the blocking sender to observe
            // cancellation and gain/mute changes when the device is silent.
            if !sink.sending && sink.path == Route::Desktop {
                continue;
            }
            let frame = Frame {
                epoch: sink.channel.epoch.load(Acquire),
                when,
                pcm: if sink.sending && started >= sink.since {
                    pcm.clone()
                } else {
                    None
                },
            };
            let _ = sink.queue.try_send(frame);
        }
    }
    fn fail(&mut self, hr: i32) {
        for sink in self.sinks.drain(..) {
            sink.channel.epoch.fetch_add(1, Release);
            sink.channel.error.store(hr, Release);
        }
        self.running = false;
    }
}
struct Engine {
    state: Mutex<Mixer>,
    open: Box<dyn Fn() -> Result<Box<dyn Source>, i32> + Send + Sync>,
}
trait Source {
    fn next(&mut self, buf: &mut [u8; 19200]) -> Result<usize, i32>;
}
impl Source for Device {
    fn next(&mut self, buf: &mut [u8; 19200]) -> Result<usize, i32> {
        self.read(buf)
    }
}
static ENGINE: LazyLock<Arc<Engine>> = LazyLock::new(|| {
    Arc::new(Engine {
        state: Mutex::default(),
        open: Box::new(|| Ok(Box::new(Device::open(false)?))),
    })
});
impl Engine {
    fn subscribe(self: &Arc<Self>, peer: IpAddr, path: Route) -> Tap {
        // Five milliseconds per item; never block capture on the network.
        let (queue, rx) = mpsc::channel(8);
        let channel = Arc::new(Channel::default());
        let mut state = self.state.lock();
        state.sinks.push(Sink {
            peer,
            path,
            channel: channel.clone(),
            sending: false,
            since: Instant::now(),
            queue,
        });
        state.reroute();
        if !state.running {
            state.running = true;
            let bus = self.clone();
            if std::thread::Builder::new()
                .name("orbit-pc-audio".into())
                .spawn(move || {
                    if let Err(hr) = bus.run() {
                        bus.state.lock().fail(hr);
                    }
                })
                .is_err()
            {
                state.fail(-1);
            }
        }
        Tap {
            owner: self.clone(),
            rx,
            channel,
        }
    }
    fn run(&self) -> Result<(), i32> {
        // Never give a new subscriber a partial block collected before
        // its own grant, even if a different peer kept the source open.
        let mut started = Instant::now();
        let mut block_started = started;
        let mut input = (self.open)()?;
        let mut buf = [0; 19200];
        let mut partial = [0; PCM];
        let mut offset = 0;
        loop {
            let n = input.next(&mut buf)?;
            let previous = started;
            started = Instant::now();
            if n > buf.len() || !n.is_multiple_of(4) {
                return Err(-1);
            }
            let mut state = self.state.lock();
            if state.sinks.is_empty() {
                // Keep the worker marked running through the final COM close.
                // A new subscriber either joins this mixer or starts a new one.
                drop(input);
                state.running = false;
                return Ok(());
            }
            if n == 0 {
                state.publish(None, previous);
            }
            let mut bytes = &buf[..n];
            while !bytes.is_empty() {
                if offset == 0 {
                    block_started = previous;
                }
                let count = (PCM - offset).min(bytes.len());
                partial[offset..offset + count].copy_from_slice(&bytes[..count]);
                offset += count;
                bytes = &bytes[count..];
                if offset == PCM {
                    state.publish(Some(Arc::new(partial)), block_started);
                    offset = 0;
                }
            }
        }
    }
}

pub struct Tap {
    owner: Arc<Engine>,
    rx: mpsc::Receiver<Frame>,
    channel: Arc<Channel>,
}
impl Drop for Tap {
    fn drop(&mut self) {
        let mut state = self.owner.state.lock();
        state
            .sinks
            .retain(|s| !Arc::ptr_eq(&s.channel, &self.channel));
        state.reroute();
    }
}
impl Tap {
    pub fn subscribe(peer: IpAddr, route: Route) -> Self {
        ENGINE.subscribe(peer, route)
    }
    // The AVD transport feeds the production mixer and packetizer. Replace
    // only the Windows source so no sound from the desktop reaches a fixture.
    #[cfg(test)]
    pub(crate) fn fixture(peer: IpAddr) -> Self {
        struct TestSignal(Instant);
        impl Source for TestSignal {
            fn next(&mut self, buf: &mut [u8; 19200]) -> Result<usize, i32> {
                for (i, p) in buf[..1920].as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let v = if i % 96 < 48 { 3000i16 } else { -3000i16 };
                    p[..2].copy_from_slice(&v.to_le_bytes());
                    p[2..].copy_from_slice(&v.to_le_bytes());
                }
                let period = Duration::from_millis(10);
                self.0 += period;
                if self.0.elapsed() > period * 4 {
                    self.0 = Instant::now();
                }
                std::thread::sleep(self.0.saturating_duration_since(Instant::now()));
                Ok(1920)
            }
        }
        let bus = Arc::new(Engine {
            state: Mutex::default(),
            open: Box::new(|| Ok(Box::new(TestSignal(Instant::now())))),
        });
        bus.subscribe(peer, Route::Cast)
    }
    fn unpack(&self, frame: Option<Frame>) -> Result<Option<Arc<Block>>, i32> {
        let frame = frame.ok_or_else(|| self.channel.error.load(Acquire))?;
        if frame.epoch != self.channel.epoch.load(Acquire)
            || frame.when.elapsed() > Duration::from_millis(55)
        {
            return Ok(None);
        }
        Ok(frame.pcm)
    }
    pub async fn next_block(&mut self) -> Result<Arc<Block>, i32> {
        loop {
            let frame = self.rx.recv().await;
            if let Some(data) = self.unpack(frame)? {
                return Ok(data);
            }
        }
    }
    pub(crate) fn read(&mut self, out: &mut [u8; 19200]) -> Result<usize, i32> {
        let frame = self.rx.blocking_recv();
        if let Some(pcm) = self.unpack(frame)? {
            out[..PCM].copy_from_slice(&*pcm);
            Ok(PCM)
        } else {
            Ok(0)
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        net::Ipv4Addr,
        sync::atomic::{AtomicUsize, Ordering::Relaxed},
        thread,
    };
    struct Tone(Arc<AtomicUsize>, u8);
    impl Drop for Tone {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Relaxed);
        }
    }
    impl Source for Tone {
        fn next(&mut self, buf: &mut [u8; 19200]) -> Result<usize, i32> {
            thread::sleep(Duration::from_millis(3));
            self.1 = self.1.wrapping_add(1);
            // Deliberately split blocks at arbitrary stereo sample boundaries.
            let n = if self.1 % 2 == 1 { 384 } else { 1536 };
            buf[..n].fill(self.1);
            Ok(n)
        }
    }
    #[tokio::test]
    async fn one_device_for_both_modes_and_only_one_copy_per_headset() {
        let active = Arc::new(AtomicUsize::new(0));
        let opened = Arc::new(AtomicUsize::new(0));
        let used = active.clone();
        let count = opened.clone();
        let bus = Arc::new(Engine {
            state: Mutex::default(),
            open: Box::new(move || {
                count.fetch_add(1, Relaxed);
                used.fetch_add(1, Relaxed);
                Ok(Box::new(Tone(used.clone(), 0)))
            }),
        });
        let peer = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let other = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2));
        assert_eq!(opened.load(Relaxed), 0);
        tokio::time::timeout(Duration::from_secs(3), async {
            let mut desk = bus.subscribe(peer, Route::Desktop);
            let block = desk.next_block().await.unwrap();
            assert!(block[..384].iter().all(|n| *n == 1));
            assert!(block[384..].iter().all(|n| *n == 2));
            let mut background = bus.subscribe(peer, Route::Cast);
            let mut independent = bus.subscribe(other, Route::Desktop);
            assert!(
                tokio::time::timeout(Duration::from_millis(40), desk.next_block())
                    .await
                    .is_err()
            );
            background.next_block().await.unwrap();
            independent.next_block().await.unwrap();
            drop(background);
            desk.next_block().await.unwrap();
            assert_eq!(opened.load(Relaxed), 1);
            assert_eq!(active.load(Relaxed), 1);
            drop(desk);
            independent.next_block().await.unwrap();
            drop(independent);
            while active.load(Relaxed) != 0 {
                tokio::time::sleep(Duration::from_millis(4)).await;
            }
        })
        .await
        .unwrap();
    }
    #[tokio::test]
    async fn opening_failure_is_reported_and_a_new_approval_can_retry() {
        let bus = Arc::new(Engine {
            state: Mutex::default(),
            open: Box::new(|| Err(-99)),
        });
        for path in [Route::Desktop, Route::Cast] {
            let mut tap = bus.subscribe(Ipv4Addr::LOCALHOST.into(), path);
            assert_eq!(tap.next_block().await, Err(-99));
            assert!(!bus.state.lock().running);
        }
    }
    #[test]
    fn no_replay_across_consent_or_route_boundaries() {
        let mut mixer = Mixer::default();
        let (queue, mut rx) = mpsc::channel(8);
        let channel = Arc::new(Channel::default());
        let peer = Ipv4Addr::LOCALHOST.into();
        let before = Instant::now() - Duration::from_millis(25);
        mixer.sinks.push(Sink {
            peer,
            path: Route::Desktop,
            channel: channel.clone(),
            sending: false,
            since: before,
            queue,
        });
        mixer.reroute();
        let data = Arc::new([1u8; PCM]);
        mixer.publish(Some(data.clone()), before);
        assert!(rx.try_recv().unwrap().pcm.is_none());
        mixer.publish(Some(data.clone()), Instant::now());
        let old = rx.try_recv().unwrap();
        assert!(old.pcm.is_some());
        let (queue, _) = mpsc::channel(8);
        mixer.sinks.push(Sink {
            peer,
            path: Route::Cast,
            channel: Arc::default(),
            sending: false,
            since: before,
            queue,
        });
        mixer.reroute();
        mixer.sinks.pop();
        mixer.reroute();
        assert_ne!(old.epoch, channel.epoch.load(Acquire));
        mixer.publish(Some(data), before);
        assert!(rx.try_recv().unwrap().pcm.is_none());
    }
    #[test]
    #[ignore = "Opens the process-only Windows endpoint for this silent test process"]
    fn native_loopback_self_only() {
        let mut device = Device::open(true).unwrap_or_else(|hr| panic!("Open failed: {hr:#x}"));
        let mut buf = [0; 19200];
        for _ in 0..15 {
            let n = device.read(&mut buf).unwrap();
            assert!(n <= buf.len() && n.is_multiple_of(4));
        }
    }
    #[test]
    #[ignore = "Uses the Windows process-loopback API on a machine with an audio endpoint"]
    fn native_loopback_opens_and_closes() {
        for self_test in [true, false] {
            let mut device =
                Device::open(self_test).unwrap_or_else(|hr| panic!("Open failed: {hr:#x}"));
            let mut buf = [0; 19200];
            for _ in 0..15 {
                let n = device
                    .read(&mut buf)
                    .unwrap_or_else(|hr| panic!("Read failed: {hr:#x}"));
                assert!(n <= buf.len() && n.is_multiple_of(4));
            }
        }
    }
}
