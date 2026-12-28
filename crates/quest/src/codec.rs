//! Annex B parameter sets for Android MediaCodec. AVC uses separate
//! SPS and PPS buffers. HEVC requires VPS + SPS + PPS in a single csd-0.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Headers {
    pub mime: &'static str,
    pub config: Vec<u8>,
    pub pps: Option<Vec<u8>>,
}
pub fn parameter_sets(data: &[u8]) -> Option<Headers> {
    let mut avc: [Option<&[u8]>; 2] = [None; 2];
    let mut hevc: [Option<&[u8]>; 3] = [None; 3];
    let prefixed = |b: &[u8]| [&[0, 0, 0, 1][..], b].concat();
    let mut start = None;
    let mut zeroes = 0;
    for (i, &byte) in data.iter().chain(std::iter::once(&1)).enumerate() {
        if byte == 0 {
            zeroes += 1;
            continue;
        }
        if i == data.len() || byte == 1 && zeroes >= 2 {
            if let Some(offset) = start {
                let nal: &[u8] = data.get(offset..i - zeroes)?;
                if nal.len() > 65535 {
                    return None;
                }
                if let Some(&first) = nal.first() {
                    match first {
                        0x40 | 0x42 | 0x44 if nal.len() >= 3 && nal[1] & 7 != 0 => {
                            hevc[usize::from((first - 0x40) >> 1)] = Some(nal);
                            if let [Some(v), Some(s), Some(p)] = hevc {
                                return Some(Headers {
                                    mime: "video/hevc",
                                    config: [v, s, p].map(prefixed).concat(),
                                    pps: None,
                                });
                            }
                        }
                        n if matches!(n & 31, 7 | 8) && n & 0x80 == 0 && nal.len() >= 2 => {
                            avc[usize::from(n & 31) - 7] = Some(nal);
                            if let [Some(s), Some(p)] = avc {
                                return Some(Headers {
                                    mime: "video/avc",
                                    config: prefixed(s),
                                    pps: Some(prefixed(p)),
                                });
                            }
                        }
                        0x26 | 0x28 | 0x2a | 0x65 | 0x41 => return None,
                        _ => (),
                    }
                }
            }
            start = Some(i + 1);
        }
        zeroes = 0;
    }
    None
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn headers_are_independent_of_delimiter() {
        let d = [
            0, 0, 1, 9, 16, 0, 0, 0, 1, 0x67, 0x42, 0, 0, 3, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 1, 0x65,
            0x55,
        ];
        assert_eq!(
            parameter_sets(&d).unwrap(),
            Headers {
                mime: "video/avc",
                config: vec![0, 0, 0, 1, 0x67, 0x42, 0, 0, 3, 1, 2],
                pps: Some(vec![0, 0, 0, 1, 0x68, 3])
            }
        );
        assert!(parameter_sets(&d[21..]).is_none());
        for i in 0..d.len() {
            let _ = parameter_sets(&d[..i]);
        }
    }
    #[test]
    fn hevc_orders_vps_sps_pps_and_rejects_missing_sets() {
        let v = [0, 0, 0, 1, 0x40, 1, 34, 11];
        let s = [0, 0, 0, 1, 0x42, 1, 55, 2];
        let p = [0, 0, 0, 1, 0x44, 1, 1, 3];
        let idr = [0, 0, 0, 1, 0x26, 1, 23, 48];
        let aud = [0, 0, 0, 1, 0x46, 1, 50, 6];
        let full = [aud, v, s, p, idr].concat();
        let h = parameter_sets(&full).unwrap();
        assert_eq!(h.mime, "video/hevc");
        assert_eq!(h.config, [v, s, p].concat());
        assert!(h.pps.is_none());
        assert_eq!(parameter_sets(&[s, p, v, idr].concat()), Some(h));
        for part in [[v, s, idr], [v, p, idr], [s, p, idr], [idr, v, s]] {
            assert!(parameter_sets(&part.concat()).is_none());
        }
        for i in 0..full.len() {
            let _ = parameter_sets(&full[..i]);
        }
    }
    #[test]
    #[ignore = "reads generated NVIDIA test streams only"]
    fn nvenc_headers() -> std::io::Result<()> {
        use std::{io::Read, path::PathBuf};
        for name in ["hevc", "avc"] {
            let dir =
                PathBuf::from(std::env::var_os("ORBIT_VIDEO_TEST_DIR").expect("test directory"));
            let mut file = std::fs::File::open(dir.join(format!("motion.{name}.odv")))?;
            let mut first = None;
            let mut count = 0;
            for _ in 0..288 {
                let mut n = [0; 4];
                file.read_exact(&mut n)?;
                let len = u32::from_le_bytes(n) as usize;
                assert!((1..=orbit_wire::MAX_VIDEO).contains(&len));
                let mut data = vec![0; len];
                file.read_exact(&mut data)?;
                if let Some(headers) = parameter_sets(&data) {
                    assert_eq!(headers.mime, format!("video/{name}"));
                    if let Some(old) = &first {
                        assert_eq!(old, &headers);
                    } else {
                        first = Some(headers);
                    }
                    count += 1;
                }
            }
            assert!(count >= 3);
            println!("{name}: {count} IDRs with stable codec configuration");
        }
        Ok(())
    }
}
