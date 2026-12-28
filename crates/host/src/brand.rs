//! The same icon for the eframe window, Windows taskbar and Explorer.
pub fn rgba(size: usize) -> Vec<u8> {
    let mut image = Vec::with_capacity(size * size * 4);
    let scale = 96. / (4 * size) as f32;
    for y in 0..size {
        for x in 0..size {
            let mut sum = [0_u32; 4];
            for dy in 0..4 {
                for dx in 0..4 {
                    let u = ((x * 4 + dx) as f32 + 0.5) * scale - 48.;
                    let v = ((y * 4 + dy) as f32 + 0.5) * scale - 48.;
                    let moon = (u - 22.).hypot(v + 22.);
                    let c = if moon < 10. {
                        [255, 182, 117]
                    } else if (26.0..36.0).contains(&u.hypot(v)) && moon > 14. {
                        [115, 232, 201]
                    } else if (u + v * 0.42).abs() < 15. && v.abs() < 9. {
                        [232, 239, 250]
                    } else if (u.abs() - 26.).max(0.).hypot((v.abs() - 26.).max(0.)) < 21.5 {
                        [16, 23, 37]
                    } else {
                        continue;
                    };
                    for i in 0..3 {
                        sum[i] += c[i];
                    }
                    sum[3] += 1;
                }
            }
            let n = sum[3].max(1);
            image.extend_from_slice(&[
                (sum[0] / n) as u8,
                (sum[1] / n) as u8,
                (sum[2] / n) as u8,
                (sum[3] * 255 / 16) as u8,
            ]);
        }
    }
    image
}
