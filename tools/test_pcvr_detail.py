"""Compare six NVENC settings on identical moving greyscale frames.

Only reads streams written by pcvr::gpu::tests::nvenc_detail and computes
aggregate scores. No displays, user files, headset or network are needed.
"""
import argparse
from pathlib import Path
import re
import subprocess
from tempfile import TemporaryFile

import numpy as np


WIDTH, HEIGHT, FRAMES = 3840, 2016, 72


def source_frames():
    """Reproduce GPU::movePattern in d3d11.cpp, in 8-bit video-range luma."""
    x = np.arange(WIDTH + 512, dtype=np.uint32)[None, :]
    y = np.arange(HEIGHT + 256, dtype=np.uint32)[:, None]
    grain = (x * 17 + y * 41 + x * y // 64) & 63
    cell = ((x // 11) ^ (y // 15)) * 19
    level = 38 + grain + (cell & 95)
    level[(x % 64 < 2) | (y % 48 < 2)] = 228
    level[(x % 13 < 2) & (y % 11 < 9)] = 15
    card = (16 + (level * 219 + 127) // 255).astype(np.uint8)
    band = HEIGHT // 12
    frame = np.empty((HEIGHT, WIDTH), dtype=np.uint8)
    for t in range(FRAMES):
        for k in range(12):
            dx = (13 + k * 2) * t % 512
            dy = (2 + k) * t % 256 + k * band
            frame[k * band : (k + 1) * band] = card[dy : dy + band, dx : dx + WIDTH]
        yield frame


def measure(ffmpeg, folder, codec, rate):
    source = (folder / f"detail-{rate}.{codec}").resolve(strict=True)
    filters = (
        "[0:v]extractplanes=y,settb=1/72,setpts=N,split[a][b];"
        "[1:v]settb=1/72,setpts=N,split[c][d];"
        "[a][c]ssim=shortest=1[s];[b][d]psnr=shortest=1[p]"
    )
    command = [
        str(ffmpeg), "-nostdin", "-hide_banner", "-nostats", "-threads", "4",
        "-r", "72", "-f", codec, "-i", str(source),
        "-f", "rawvideo", "-pixel_format", "gray", "-video_size", f"{WIDTH}x{HEIGHT}",
        "-framerate", "72", "-i", "pipe:0",
        "-filter_complex_threads", "3", "-filter_complex", filters,
        "-map", "[s]", "-map", "[p]", "-f", "null", "-",
    ]
    with TemporaryFile() as logs:
        with subprocess.Popen(command, stdin=subprocess.PIPE, stderr=logs) as process:
            try:
                for frame in source_frames():
                    process.stdin.write(frame)
                process.stdin.close()
            except BrokenPipeError:
                pass
            code = process.wait(timeout=45)
        logs.seek(0)
        output = logs.read().decode("utf-8", errors="replace")
    count = re.search(r"frame=\s*(\d+)", output)
    psnr = re.search(r"PSNR .*?average:([0-9.]+)", output)
    ssim = re.search(r"SSIM .*?All:([0-9.]+)", output)
    if code or not count or int(count[1]) != FRAMES or not psnr or not ssim:
        raise RuntimeError(output)
    print(f"{codec:4}  target {rate:3}   actual {source.stat().st_size*8e-6:6.2f} Mbps"
          f"   PSNR-Y {float(psnr[1]):5.2f} dB   SSIM-Y {float(ssim[1]):.6f}", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ffmpeg", type=Path, required=True)
    parser.add_argument("--input-dir", type=Path, required=True)
    args = parser.parse_args()
    ff = args.ffmpeg.resolve(strict=True)
    if ff.name.lower() != "ffmpeg.exe":
        parser.error("Pass your local ffmpeg.exe")
    for codec in ("h264", "hevc"):
        rates = sorted(int(p.stem.split("-")[1]) for p in args.input_dir.glob(f"detail-*.{codec}"))
        if not {56, 140}.issubset(rates) or len(rates) < 3:
            parser.error(f"Missing comparison clips for {codec}")
        for rate in rates:
            measure(ff, args.input_dir, codec, rate)


if __name__ == "__main__":
    main()
