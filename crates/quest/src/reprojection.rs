//! A decoded stereo pair can be several display ticks old. Cast each
//! *current* eye ray into its own source camera before sampling. The layer
//! is then submitted at the current pose, leaving only late hardware
//! timewarp to the runtime. No guessed scene depth or screen-plane shift.
use glam::{Mat3, Quat, Vec3};
use std::time::Duration;

#[derive(Clone, Copy)]
pub struct Lens {
    pub rotation: Quat,
    // Tangents, with lower-left origin, before the SurfaceTexture transform.
    pub tangents: [f32; 4],
}
impl Lens {
    fn rays(self) -> Mat3 {
        let [l, r, d, u] = self.tangents;
        Mat3::from_cols(Vec3::X * (r - l), Vec3::Y * (u - d), Vec3::new(l, d, -1.))
    }
    pub fn warp_for(self, current: Self) -> Mat3 {
        let rotation = self.rotation.conjugate() * current.rotation;
        let warp = self.rays().inverse() * Mat3::from_quat(rotation.normalize()) * current.rays();
        if warp.is_finite() {
            warp
        } else {
            Mat3::IDENTITY
        }
    }
}

/// Estimate additional prediction beyond the local predicted display time.
/// Use the age at the first latch only. Repeats, large stalls and samples
/// from before a recenter must never advance the prediction horizon.
#[derive(Default)]
pub struct Arrival {
    latest: Option<u32>,
    count: usize,
    ms: [f32; 9],
    ahead: f32,
}
impl Arrival {
    pub fn observe(&mut self, seq: u32, age: Duration) {
        if self.latest == Some(seq) {
            return;
        }
        self.latest = Some(seq);
        let sample = age.as_secs_f32() * 1000.;
        if !(10.0..=125.).contains(&sample) {
            return;
        }
        self.ms[self.count % self.ms.len()] = sample;
        self.count += 1;
        if self.count >= 5 {
            let mut sorted = self.ms;
            let n = self.count.min(sorted.len());
            sorted[..n].sort_unstable_by(f32::total_cmp);
            // Prefer a lower quantile to avoid extrapolating through a
            // queue spike. The headset runtime may clamp long forecasts.
            let goal = (sorted[n / 3] * 0.72).clamp(0., 40.);
            self.ahead += (goal - self.ahead).clamp(-1.5, 0.85);
        }
    }
    pub fn ahead(&self) -> Duration {
        Duration::from_secs_f32(self.ahead * 0.001)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::{EulerRot, Vec2};
    fn project(camera: Lens, world: Vec3) -> Vec2 {
        let p = camera.rotation.conjugate() * world;
        let [l, r, d, u] = camera.tangents;
        Vec2::new((p.x / -p.z - l) / (r - l), (p.y / -p.z - d) / (u - d))
    }
    #[test]
    fn replay_asymmetric_quest_optics_after_stalls() {
        let mut worst = 0.0_f32;
        for tangents in [
            [-1.3763818, 0.8390996, -1.4281479, 0.96568877],
            [-0.8390996, 1.3763818, -1.4281479, 0.96568877],
        ] {
            let src = Lens {
                rotation: Quat::from_euler(EulerRot::YXZ, 1.4, -0.27, 0.12),
                tangents,
            };
            for i in -12..=12 {
                let t = i as f32 * 0.023;
                let dst = Lens {
                    rotation: src.rotation
                        * Quat::from_euler(EulerRot::YXZ, t, -0.54 * t, 0.61 * t),
                    tangents,
                };
                let m = src.warp_for(dst);
                for y in -3..=3 {
                    for x in -3..=3 {
                        let p = src.rotation * Vec3::new(x as f32 * 0.19, y as f32 * 0.21, -1.);
                        let out_uv = project(dst, p);
                        let sample = m * out_uv.extend(1.);
                        let error = (sample.truncate() / sample.z - project(src, p))
                            * Vec2::new(1920., 2016.);
                        worst = worst.max(error.length());
                    }
                }
            }
        }
        assert!(worst < 0.003, "{worst} px");
    }
    #[test]
    fn isolated_stalls_cannot_run_prediction_away() {
        let mut a = Arrival::default();
        for seq in 0..96 {
            a.observe(
                seq,
                Duration::from_millis(if seq % 6 == 0 { 112 } else { 48 }),
            );
        }
        assert!((34..=35).contains(&a.ahead().as_millis()));
        let prior = a.ahead();
        for _ in 0..100 {
            a.observe(95, Duration::from_millis(105));
        }
        for seq in 96..104 {
            a.observe(seq, Duration::from_millis(250));
        }
        assert_eq!(a.ahead(), prior);
        for seq in 104..160 {
            a.observe(seq, Duration::from_millis(90));
        }
        assert!(a.ahead() <= Duration::from_millis(41));
        assert_eq!(Arrival::default().ahead(), Duration::ZERO);
    }
}
