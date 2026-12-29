//! Windows.Graphics.Capture supplies D3D11 textures to NVENC. Use a numeric
//! handle, never a name, title regex or output index which could select a
//! different monitor. FFmpeg never receives user-supplied filter expressions.
use super::{AnnexB, Backend, Kind, MAX_VIDEO, Picture, Plan};
use anyhow::{Context, Result, bail, ensure};
use bytes::Bytes;
use orbit_wire::language::tr;
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader},
    process::Command,
    sync::mpsc,
    time::timeout,
};

pub(super) fn enabled(p: &Plan) -> bool {
    p.backend == Backend::Nvidia && p.graphics_capture && !p.desktop_duplication
}

fn cli(plan: &Plan) -> Result<Vec<String>> {
    let p = &plan.panel;
    let input = match plan.source.kind {
        Kind::Monitor { handle, .. } if handle != 0 => format!("hmonitor={handle}"),
        Kind::Window { hwnd, .. } if hwnd != 0 => format!("hwnd={hwnd}"),
        _ => bail!(tr(
            "Selected source unavailable",
            "Недоступен выбранный источник"
        )),
    };
    let filter = format!(
        "gfxcapture={input}:capture_cursor=1:capture_border=0:max_framerate={}:width={}:height={}:resize_mode=scale_aspect:output_fmt=bgra[v]",
        p.fps, p.width, p.height
    );
    let mut args = vec![
        "-hide_banner".to_owned(),
        "-nostdin".into(),
        "-loglevel".into(),
        "error".into(),
        "-filter_complex".into(),
        filter,
        "-map".into(),
        "[v]".into(),
    ];
    args.extend(
        [
            "-fps_mode",
            "passthrough",
            "-c:v",
            "h264_nvenc",
            "-preset",
            "p4",
            "-tune",
            "ull",
            "-profile:v",
            "high",
            "-rc",
            "cbr",
            "-zerolatency",
            "1",
            "-delay",
            "0",
            "-aud",
            "1",
            "-rc-lookahead",
            "0",
            "-surfaces",
            "4",
            "-bf",
            "0",
            "-forced-idr",
            "1",
        ]
        .map(str::to_string),
    );
    let rate = p.bitrate_kbps;
    let frames = p.fps as u32;
    args.extend([
        "-g".to_owned(),
        frames.div_ceil(2).to_string(),
        "-b:v".into(),
        format!("{rate}k"),
        "-maxrate".into(),
        format!("{rate}k"),
        "-bufsize".into(),
        format!("{}k", (rate * 6 / frames).max(128)),
        "-f".into(),
        "tee".into(),
        // framecrc emits the byte count BEFORE the corresponding bytes reach
        // stdout, so a static desktop never waits on the next access unit.
        "[f=framecrc:flush_packets=1]pipe:2|[f=h264:flush_packets=1]pipe:1".into(),
    ]);
    Ok(args)
}

fn frame_length(line: &str) -> Result<Option<usize>> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return Ok(None);
    }
    let mut fields = line.split(',').map(str::trim);
    ensure!(
        fields.next() == Some("0"),
        "FFmpeg: {}",
        line.chars().take(180).collect::<String>()
    );
    let n: usize = fields
        .nth(3)
        .context(tr("Missing frame length", "Нет длины кадра"))?
        .parse()?;
    ensure!(
        (5..=MAX_VIDEO).contains(&n),
        tr("Invalid H.264 length", "Некорректная длина H.264")
    );
    Ok(Some(n))
}

async fn read_picture(
    meta: &mut BufReader<impl AsyncRead + Unpin>,
    video: &mut (impl AsyncRead + Unpin),
    parser: &mut AnnexB,
) -> Result<Picture> {
    let mut line = String::new();
    let n = loop {
        line.clear();
        let size = (&mut *meta).take(2048).read_line(&mut line).await?;
        ensure!(
            size != 0 && size < 2048,
            tr(
                "FFmpeg ended the stream or returned invalid data",
                "FFmpeg завершил поток или вернул неверные данные"
            )
        );
        if let Some(n) = frame_length(&line)? {
            break n;
        }
    };
    let mut buf = vec![0u8; n];
    timeout(Duration::from_secs(2), video.read_exact(&mut buf)).await??;
    ensure!(
        buf.starts_with(&[0, 0, 1]) || buf.starts_with(&[0, 0, 0, 1]),
        tr("Missing Annex B start code", "Нет начала кадра Annex B")
    );
    let key = openh264::nal_units(&buf).any(|unit| {
        let first = unit.iter().position(|v| *v != 0);
        first
            .and_then(|i| unit.get(i + 1))
            .is_some_and(|b| b & 31 == 5)
    });
    let packet = parser.with_headers(Bytes::from(buf), key);
    ensure!(
        packet.len() <= MAX_VIDEO,
        tr("Keyframe too large", "Слишком большой ключевой кадр")
    );
    Ok((key, packet))
}

pub(super) async fn run(plan: &Plan, tx: mpsc::Sender<Picture>) -> Result<()> {
    let path = plan
        .ffmpeg
        .as_ref()
        .context(tr("Choose FFmpeg", "Укажите FFmpeg"))?;
    ensure!(
        path.is_absolute() && path.is_file(),
        tr("ffmpeg.exe not found", "Не найден ffmpeg.exe")
    );
    let mut child = Command::new(path)
        .args(cli(plan)?)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .creation_flags(0x08000000)
        .spawn()?;
    let mut out = child
        .stdout
        .take()
        .context(tr("No H.264 channel", "Нет канала H.264"))?;
    let mut meta = BufReader::new(
        child
            .stderr
            .take()
            .context(tr("Missing frame dimensions", "Нет размеров кадров"))?,
    );
    let mut parser = AnnexB::default();
    let mut first = true;
    let mut waiting = true;
    loop {
        let read = read_picture(&mut meta, &mut out, &mut parser);
        // Graphics Capture only produces *changes*. A still desktop is a
        // valid state. Window identity and consent are checked by video::run.
        let (key, data) = if first {
            timeout(Duration::from_secs(4), read)
                .await
                .context(tr("No initial D3D11 frame", "Не пришёл первый кадр D3D11"))??
        } else {
            read.await?
        };
        if waiting && !key {
            continue;
        }
        first = false;
        // A short network scheduling hiccup must not drop a whole GOP.
        match timeout(Duration::from_millis(55), tx.send((key, data))).await {
            Ok(Ok(())) => waiting = false,
            Ok(Err(_)) => return Ok(()),
            Err(_) => waiting = true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::windows::{Area, Source};
    use openh264::{decoder::Decoder, formats::YUVSource};
    fn plan(kind: Kind) -> Plan {
        let source = Source {
            area: Area {
                left: 0,
                top: 0,
                width: 3440,
                height: 1440,
            },
            label: "Do not capture by title".into(),
            kind,
        };
        Plan {
            mode_epoch: None,
            panel: Plan::panel(&source, 0, 3440, 72, 56000),
            source,
            backend: Backend::Nvidia,
            ffmpeg: None,
            graphics_capture: true,
            desktop_duplication: false,
            adaptive: true,
        }
    }
    #[test]
    fn exact_target_and_latency_flags() {
        for (src, selector) in [
            (
                Kind::Monitor {
                    primary: false,
                    handle: 416,
                },
                "hmonitor=416:",
            ),
            (
                Kind::Window {
                    hwnd: 843,
                    pid: 301,
                },
                "hwnd=843:",
            ),
        ] {
            let args = cli(&plan(src)).unwrap().join(" ");
            assert!(
                args.contains(selector) && args.contains("max_framerate=72:width=3440:height=1440")
            );
            assert!(args.contains("-delay 0") && args.contains("-bf 0") && args.contains("-g 36"));
            for bad in [
                "Do not capture",
                "title=",
                "monitor_idx",
                "hwdownload",
                "gdigrab",
            ] {
                assert!(!args.contains(bad));
            }
        }
        assert!(
            cli(&plan(Kind::Monitor {
                primary: true,
                handle: 0
            }))
            .is_err()
        );
    }
    #[tokio::test]
    async fn last_packet_never_waits_for_a_future_frame() {
        let mut meta =
            BufReader::new(&b"#tb 0: 1/72\n0, 0, 0, 1, 7, 0x07, F=0x0\n0, 1, 1, 1, 6, 0x04\n"[..]);
        let mut video = &b"\0\0\0\x01\x65\x98\x02\0\0\x01\x41\x99\x05"[..];
        let mut parser = AnnexB::default();
        for (key, n) in [(true, 7), (false, 6)] {
            let p = read_picture(&mut meta, &mut video, &mut parser)
                .await
                .unwrap();
            assert_eq!((p.0, p.1.len()), (key, n));
        }
        assert!(video.is_empty());
        for line in ["0,1", "0,0,0,0,0", "0,0,0,0,4194305", "0,0,0,0,-1", "panic"] {
            assert!(frame_length(line).is_err());
        }
    }
    #[tokio::test]
    #[ignore = "requires the dedicated synthetic Windows fixture and NVIDIA"]
    async fn window_to_nvenc() -> Result<()> {
        use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
        let hwnd = std::env::var("ORBIT_TEST_WINDOW")?.parse::<usize>()?;
        let pid = std::env::var("ORBIT_TEST_PID")?.parse::<u32>()?;
        let mut owner = 0;
        ensure!(
            hwnd != 0
                && pid != 0
                && unsafe { GetWindowThreadProcessId(hwnd as _, &mut owner) } != 0
                && owner == pid
        );
        let mut config = plan(Kind::Window { hwnd, pid });
        config.ffmpeg = Some(std::env::var("ORBIT_FFMPEG")?.into());
        let (tx, mut rx) = mpsc::channel::<Picture>(2);
        let mut decoder = Decoder::new()?;
        let test = async {
            let mut first = None;
            let mut keys = 0;
            let mut count = 0;
            let mut total = 0usize;
            let mut variation = false;
            let mut last_position = None;
            while let Some((key, bytes)) = rx.recv().await {
                if key {
                    keys += 1;
                }
                total += bytes.len();
                let Some(image) = decoder.decode(&bytes)? else {
                    continue;
                };
                assert_eq!(image.dimensions(), (3440, 1440));
                let y = 20 * image.strides().0;
                let marker = image.y()[y..y + 3440].iter().position(|s| *s > 160);
                if let Some(x) = marker {
                    variation |= last_position.is_some_and(|p| p != x);
                    last_position = Some(x);
                }
                let start = first.get_or_insert_with(std::time::Instant::now);
                count += 1;
                if start.elapsed() > Duration::from_secs(4) {
                    let fps = (count - 1) as f32 / start.elapsed().as_secs_f32();
                    println!(
                        "Windows Graphics Capture + NVENC 3440x1440 -> OpenH264: {count} decoded {keys} IDRs {fps:.1} fps {total} bytes moving={variation}"
                    );
                    ensure!(
                        keys >= 2 && count > 60 && variation,
                        "video did not progress"
                    );
                    return Ok(());
                }
            }
            bail!("no data")
        };
        tokio::select! {
            result=run(&config,tx)=>result,
            result=timeout(Duration::from_secs(7),test)=>result?
        }
    }
}
