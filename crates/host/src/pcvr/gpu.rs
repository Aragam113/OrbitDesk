//! One D3D11 immediate context and one NVENC session per video worker.
use anyhow::{Result, bail, ensure};
use bytes::Bytes;
use orbit_pcvr::{HEIGHT, HZ, SBS_HEADER, View, WIDTH};
use std::ffi::{CStr, c_char, c_void};
use std::ptr::NonNull;

unsafe extern "C" {
    fn od_gpu_start(
        w: u32,
        h: u32,
        hz: u32,
        rate: u32,
        hevc: bool,
        profile: u32,
        aq: bool,
        vbv: u32,
        multipass: u32,
        error: *mut c_char,
        size: u32,
    ) -> *mut c_void;
    fn od_gpu_rate(gpu: *mut c_void, rate: u32) -> bool;
    fn od_gpu_drop(gpu: *mut c_void);
    fn od_gpu_error(gpu: *mut c_void) -> *const c_char;
    fn od_gpu_copy(gpu: *mut c_void, handle: u64) -> bool;
    fn od_gpu_encode(
        gpu: *mut c_void,
        force: bool,
        ctx: *mut c_void,
        copy: unsafe extern "C" fn(*mut c_void, *const u8, u32) -> bool,
        cap: u32,
        key: *mut bool,
    ) -> u32;
    #[cfg(test)]
    fn od_gpu_motion(gpu: *mut c_void, frame: u32) -> bool;
    #[cfg(test)]
    fn od_gpu_pattern(gpu: *mut c_void) -> u64;
}
pub(super) struct Encoder {
    inner: NonNull<c_void>,
    pub hevc: bool,
    pub mbps: u32,
}
struct Packet {
    view: View,
    data: Vec<u8>,
}
/// Runs inline before NVENC unlocks the bitstream. Only the owned copy
/// survives the callback. The socket never retains a pointer into NVENC.
unsafe extern "C" fn copy_packet(ctx: *mut c_void, src: *const u8, len: u32) -> bool {
    let n = len as usize;
    if ctx.is_null() || src.is_null() || !(1..=orbit_wire::MAX_VIDEO - SBS_HEADER).contains(&n) {
        return false;
    }
    // SAFETY: encode passes its stack-local Packet exclusively for this call.
    let packet = unsafe { &mut *ctx.cast::<Packet>() };
    if !packet.data.is_empty() || packet.data.try_reserve_exact(SBS_HEADER + n).is_err() {
        return false;
    }
    packet.data.extend_from_slice(&packet.view.prefix());
    // SAFETY: the C++ caller still owns a locked bitstream of exactly n bytes.
    packet
        .data
        .extend_from_slice(unsafe { std::slice::from_raw_parts(src, n) });
    true
}
impl Encoder {
    pub fn open(mbps: u32, hevc: bool) -> Result<Self> {
        let profile = 2;
        #[cfg(test)]
        let profile = std::env::var("ORBIT_LAB_PRESET")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(profile);
        let aq = true;
        #[cfg(test)]
        let aq = aq && std::env::var("ORBIT_LAB_AQ").as_deref() != Ok("0");
        Self::preset(mbps, hevc, profile, aq)
    }
    pub(super) fn preset(mbps: u32, hevc: bool, profile: u32, aq: bool) -> Result<Self> {
        let mbps = mbps.clamp(orbit_pcvr::MIN_MBPS, orbit_pcvr::rate_limit(hevc));
        let vbv = if hevc { 200 } else { 225 };
        #[cfg(test)]
        let vbv = std::env::var("ORBIT_LAB_VBV_PERCENT")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(vbv);
        let multipass = 0;
        #[cfg(test)]
        let multipass = std::env::var("ORBIT_LAB_MULTIPASS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(multipass);
        let mut err = [0; 512];
        let raw = unsafe {
            od_gpu_start(
                WIDTH,
                HEIGHT,
                HZ,
                mbps * 1_000_000,
                hevc,
                profile,
                aq,
                vbv,
                multipass,
                err.as_mut_ptr(),
                512,
            )
        };
        let Some(inner) = NonNull::new(raw) else {
            bail!(
                "PCVR · {}",
                unsafe { CStr::from_ptr(err.as_ptr()) }.to_string_lossy()
            )
        };
        Ok(Self { inner, hevc, mbps })
    }
    pub fn change_rate(&mut self, mbps: u32) -> Result<()> {
        let mbps = mbps.clamp(orbit_pcvr::MIN_MBPS, orbit_pcvr::rate_limit(self.hevc));
        if mbps != self.mbps {
            ensure!(
                unsafe { od_gpu_rate(self.inner.as_ptr(), mbps * 1_000_000) },
                "{}",
                self.error()
            );
            self.mbps = mbps;
        }
        Ok(())
    }
    #[cfg(test)]
    pub(super) fn synthetic_frame(
        &mut self,
        step: u32,
        handle: &mut u64,
        force: bool,
    ) -> Result<(bool, Bytes)> {
        if *handle == 0 {
            *handle = unsafe { od_gpu_pattern(self.inner.as_ptr()) };
        }
        ensure!(
            *handle != 0 && unsafe { od_gpu_motion(self.inner.as_ptr(), step) },
            "{}",
            self.error()
        );
        self.copy(*handle)?;
        self.encode(
            View {
                seq: step,
                rotation: orbit_pcvr::IDENTITY,
            },
            force,
        )
    }
    fn error(&self) -> String {
        unsafe { CStr::from_ptr(od_gpu_error(self.inner.as_ptr())) }
            .to_string_lossy()
            .into_owned()
    }
    pub fn copy(&mut self, handle: u64) -> Result<()> {
        ensure!(
            handle != 0 && unsafe { od_gpu_copy(self.inner.as_ptr(), handle) },
            "SteamVR · {}",
            self.error()
        );
        Ok(())
    }
    pub fn encode(&mut self, view: View, force: bool) -> Result<(bool, Bytes)> {
        let mut key = false;
        let mut packet = Packet {
            view,
            data: Vec::new(),
        };
        // The FFI does not store ctx or the callback and always releases the
        // encoder output before returning, including on allocation failure.
        let size = unsafe {
            od_gpu_encode(
                self.inner.as_ptr(),
                force,
                std::ptr::from_mut(&mut packet).cast(),
                copy_packet,
                (orbit_wire::MAX_VIDEO - SBS_HEADER) as u32,
                &mut key,
            )
        } as usize;
        ensure!(
            size != 0 && packet.data.len() == SBS_HEADER + size,
            "PCVR · {}",
            self.error()
        );
        Ok((key, packet.data.into()))
    }
}
impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe {
            od_gpu_drop(self.inner.as_ptr());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pcvr::test_decoder::Decoder;
    use openh264::formats::YUVSource;
    use orbit_pcvr::IDENTITY;
    use std::time::Instant;

    #[test]
    #[ignore = "uses a generated texture and an NVIDIA adapter"]
    fn nvenc_motion() -> Result<()> {
        use std::{fs::File, io::Write, path::PathBuf};
        for hevc in [false, true] {
            let name = if hevc { "hevc" } else { "avc" };
            let fixed = std::env::var("ORBIT_LAB_STEADY")
                .ok()
                .map(|s| s.parse::<u32>())
                .transpose()?;
            let mut gpu = Encoder::open(fixed.unwrap_or(140), hevc)?;
            let handle = unsafe { od_gpu_pattern(gpu.inner.as_ptr()) };
            ensure!(handle != 0, "{}", gpu.error());
            let mut sink = std::env::var_os("ORBIT_VIDEO_TEST_DIR")
                .map(|dir| File::create(PathBuf::from(dir).join(format!("motion.{name}.odv"))))
                .transpose()?;
            let mut times = vec![];
            let mut totals = [0_u64; 4];
            for i in 0..288u32 {
                let phase = i as usize / 72;
                let rate = fixed
                    .map(|r| r.min(orbit_pcvr::rate_limit(hevc)))
                    .unwrap_or([140, 56, orbit_pcvr::rate_limit(hevc), 140][phase]);
                gpu.change_rate(rate)?;
                assert_eq!(gpu.mbps, rate);
                ensure!(
                    unsafe { od_gpu_motion(gpu.inner.as_ptr(), i) },
                    "{}",
                    gpu.error()
                );
                let start = Instant::now();
                gpu.copy(handle)?;
                let (key, packet) = gpu.encode(
                    View {
                        seq: i,
                        rotation: IDENTITY,
                    },
                    i == 0 || i == 216,
                )?;
                if i >= 6 {
                    times.push(start.elapsed().as_micros() as u32);
                }
                let (_, data) = View::split(&packet).unwrap();
                if i == 0 || i == 216 {
                    assert!(key);
                }
                if key {
                    let nal = if hevc { [0, 0, 1, 64] } else { [0, 0, 1, 103] };
                    ensure!(data.windows(4).any(|p| p == nal), "missing codec headers");
                }
                totals[phase] += data.len() as u64;
                if let Some(s) = &mut sink {
                    s.write_all(&(data.len() as u32).to_le_bytes())?;
                    s.write_all(data)?;
                }
            }
            let rates = totals.map(|bytes| bytes as f32 * 0.000008);
            times.sort_unstable();
            let p95 = times[times.len() * 95 / 100];
            let fps = times.len() as f32 * 1e6 / times.iter().sum::<u32>() as f32;
            println!(
                "Motion {name} 3840x2016: {fps:.1} encoder FPS, p95 {p95} us, Mbps {rates:.1?}"
            );
            ensure!(
                fixed.is_some()
                    || rates[0] > rates[1] * 1.35
                        && rates[2] > rates[1] * 1.4
                        && rates[3] > rates[1] * 1.35,
                "rate control stuck"
            );
            ensure!(fps > HZ as f32, "encode throughput below {HZ}");
        }
        Ok(())
    }

    #[test]
    fn nvenc_packet_has_one_exact_prefix_and_a_bounded_owned_payload() {
        let view = View {
            seq: 413,
            rotation: IDENTITY,
        };
        let mut p = Packet {
            view,
            data: Vec::new(),
        };
        let ctx = std::ptr::from_mut(&mut p).cast();
        let data = [0, 0, 1, 65, 123];
        unsafe {
            assert!(!copy_packet(ctx, std::ptr::null(), 5));
            assert!(!copy_packet(ctx, data.as_ptr(), 0));
            assert!(!copy_packet(
                ctx,
                data.as_ptr(),
                orbit_wire::MAX_VIDEO as u32
            ));
            assert!(copy_packet(ctx, data.as_ptr(), 5));
            assert!(!copy_packet(ctx, data.as_ptr(), 5));
        }
        let (got, b) = View::split(&p.data).unwrap();
        assert_eq!(got, view);
        assert_eq!(b, data);
    }

    // Identical motion and keyframe sequence at every setting. This compares
    // codec/rate choices at the current resolution, not two headset displays.
    #[test]
    #[ignore = "requires NVIDIA D3D11/NVENC"]
    fn nvenc_detail() -> Result<()> {
        use std::{fs::File, io::Write, path::PathBuf};
        let destination = std::env::var_os("ORBIT_DETAIL_TEST_DIR").map(PathBuf::from);
        for hevc in [false, true] {
            let name = if hevc { "hevc" } else { "h264" };
            let mut last = 0;
            for rate in [
                56,
                140,
                orbit_pcvr::BALANCED_MBPS,
                orbit_pcvr::rate_limit(hevc),
            ] {
                let mut gpu = Encoder::open(rate, hevc)?;
                let handle = unsafe { od_gpu_pattern(gpu.inner.as_ptr()) };
                ensure!(handle != 0, "{}", gpu.error());
                let mut sink = destination
                    .as_ref()
                    .map(|dir| File::create_new(dir.join(format!("detail-{rate}.{name}"))))
                    .transpose()?;
                let mut bytes = 0;
                for i in 0..HZ {
                    ensure!(
                        unsafe { od_gpu_motion(gpu.inner.as_ptr(), i) },
                        "{}",
                        gpu.error()
                    );
                    gpu.copy(handle)?;
                    let (key, packet) = gpu.encode(
                        View {
                            seq: i,
                            rotation: IDENTITY,
                        },
                        i == 0,
                    )?;
                    ensure!(key == (i == 0), "unexpected IDR sequence");
                    let (_, data) = View::split(&packet).unwrap();
                    bytes += data.len();
                    if let Some(s) = &mut sink {
                        s.write_all(data)?;
                    }
                }
                println!(
                    "{name} target {rate} actual {:.2} Mbps",
                    bytes as f32 * 0.000008
                );
                ensure!(bytes > last, "insufficient detail to exercise the encoder");
                last = bytes;
            }
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires NVIDIA D3D11/NVENC"]
    fn nvenc_stereo() -> Result<()> {
        for hevc in [false, true] {
            let mut gpu = Encoder::open(140, hevc)?;
            let handle = unsafe { od_gpu_pattern(gpu.inner.as_ptr()) };
            ensure!(handle != 0, "{}", gpu.error());
            let decoder = Decoder::new()?;
            let mut start = Instant::now();
            for i in 0..150 {
                if i == 6 {
                    start = Instant::now();
                }
                gpu.copy(handle)?;
                let view = View {
                    seq: i,
                    rotation: IDENTITY,
                };
                let (key, packet) = gpu.encode(view, i == 0 || i == 4)?;
                let (got, data) = View::split(&packet).unwrap();
                assert_eq!(view, got);
                if i == 0 || i == 4 {
                    assert!(key);
                    let frame = decoder.decode(data)?;
                    assert_eq!(frame.dimensions(), (WIDTH as usize, HEIGHT as usize));
                    let offset = frame.strides().1 * 100;
                    let (l, r) = (offset + 100, offset + WIDTH as usize / 4 + 100);
                    assert!(
                        frame.v()[l] > 190
                            && frame.u()[r] > 190
                            && frame.v()[r] < 155
                            && frame.u()[l] < 155
                    );
                }
            }
            let fps = 144. / start.elapsed().as_secs_f32();
            println!(
                "NVENC stereo HEVC={hevc} {WIDTH}x{HEIGHT}, 144 frames at {fps:.1} fps; left red, right blue; 2 decodable IDRs"
            );
            ensure!(fps > HZ as f32, "encode throughput below {HZ}");
        }
        Ok(())
    }
}
