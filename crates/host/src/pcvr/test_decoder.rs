//! Opt-in lab checks only. The built-in desktop decoder supports H.264
//! through level 5.2. Test the original 4K72 level 6 stream and HEVC with
//! a local FFmpeg process, with no rewritten headers or network inputs.
use anyhow::{Context, Result, ensure};
use openh264::formats::YUVBuffer;
use orbit_pcvr::{HEIGHT, WIDTH};
use std::{
    io::Write,
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
};
pub(crate) struct Decoder {
    path: PathBuf,
}
impl Decoder {
    pub fn new() -> Result<Self> {
        let path = PathBuf::from(
            std::env::var_os("ORBIT_TEST_FFMPEG")
                .context("Set ORBIT_TEST_FFMPEG to the local ffmpeg.exe")?,
        );
        ensure!(
            path.is_absolute() && crate::tools::local_executable(&path, &["ffmpeg.exe"]),
            "expected absolute local FFmpeg path"
        );
        Ok(Self { path })
    }
    pub fn decode(&self, data: &[u8]) -> Result<YUVBuffer> {
        let hevc = data.windows(4).take(256).any(|p| p == [0, 0, 1, 64]);
        let format = if hevc { "hevc" } else { "h264" };
        let mut child = Command::new(&self.path)
            .creation_flags(0x08000000)
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-nostdin",
                "-protocol_whitelist",
                "pipe",
                "-threads",
                "2",
                "-f",
                format,
                "-i",
                "pipe:0",
                "-frames:v",
                "1",
                "-threads",
                "1",
                "-pix_fmt",
                "yuv420p",
                "-f",
                "rawvideo",
                "pipe:1",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let sent = child.stdin.take().context("missing stdin")?.write_all(data);
        let result = child.wait_with_output()?;
        sent?;
        ensure!(
            result.status.success() && result.stdout.len() == (WIDTH * HEIGHT * 3 / 2) as usize,
            "cannot decode an original {format} keyframe: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        Ok(YUVBuffer::from_vec(
            result.stdout,
            WIDTH as usize,
            HEIGHT as usize,
        ))
    }
}
