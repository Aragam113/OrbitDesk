"""Exercise OrbitDesk's real Windows GPU path with an isolated animation.

Use the release *test* executable from cargo test --no-run. A no-activate,
click-through tool window stays behind other windows. DWM requires at least
one column on the display, so its overlap is one pixel at opacity 1/255.
Only the fixture HWND is passed to the test. No display is captured.
"""
import argparse
import ctypes as c
from ctypes import wintypes as w
import os
from pathlib import Path
import subprocess as sp
import sys
import time

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--ffmpeg", type=Path, required=True)
parser.add_argument("--test-binary", type=Path, required=True)
parser.add_argument("--encoder-only", action="store_true")
args = parser.parse_args()
ff = args.ffmpeg.resolve(strict=True)
exe = args.test_binary.resolve(strict=True)
if ff.name.lower() != 'ffmpeg.exe' or not exe.name.startswith('orbit_host-') or exe.suffix != '.exe':
    parser.error("Pass your local ffmpeg.exe and the compiled orbit_host test binary.")
test = "video::gpu::tests::window_to_nvenc" if args.encoder_only else "server::tests::nvenc_over_loopback"
user=c.WinDLL('user32',use_last_error=True)
gdi=c.WinDLL('gdi32')
def api(lib,name,out,*args):
    f=getattr(lib,name)
    f.restype=out;f.argtypes=args
    return f
api(user,'SetProcessDpiAwarenessContext',w.BOOL,w.HANDLE)(-4)
create=api(user,'CreateWindowExW',w.HWND,w.DWORD,w.LPCWSTR,w.LPCWSTR,w.DWORD,c.c_int,c.c_int,c.c_int,c.c_int,w.HWND,w.HMENU,w.HINSTANCE,c.c_void_p)
show=api(user,'ShowWindow',w.BOOL,w.HWND,c.c_int)
peek=api(user,'PeekMessageW',w.BOOL,c.POINTER(w.MSG),w.HWND,w.UINT,w.UINT,w.UINT)
dispatch=api(user,'DispatchMessageW',c.c_ssize_t,c.POINTER(w.MSG))
dc=api(user,'GetDC',w.HDC,w.HWND)
release=api(user,'ReleaseDC',c.c_int,w.HWND,w.HDC)
brush=api(gdi,'CreateSolidBrush',w.HBRUSH,w.DWORD)
remove=api(gdi,'DeleteObject',w.BOOL,w.HANDLE)
fill=api(user,'FillRect',c.c_int,w.HDC,c.POINTER(w.RECT),w.HBRUSH)
text=api(gdi,'TextOutW',w.BOOL,w.HDC,c.c_int,c.c_int,w.LPCWSTR,c.c_int)
destroy=api(user,'DestroyWindow',w.BOOL,w.HWND)
own=api(user,'GetWindowThreadProcessId',w.DWORD,w.HWND,c.POINTER(w.DWORD))
X,Y=3440,1440
h=create(0x080800A0,'STATIC','OrbitDesk Internal Test Surface',0x80000000,-22000,-22000,X,Y,None,None,None,None)
assert h
pid=w.DWORD()
assert own(h,c.byref(pid)) and pid.value==os.getpid()
attr=api(user,"SetLayeredWindowAttributes",w.BOOL,w.HWND,w.DWORD,w.BYTE,w.DWORD)
assert attr(h,0,1,2)
show(h,4)
place=api(user,"SetWindowPos",w.BOOL,w.HWND,w.HWND,c.c_int,c.c_int,c.c_int,c.c_int,c.c_uint)
assert place(h,1,user.GetSystemMetrics(76)-X+1,0,X,Y,0x10)

ctx=dc(h); bg=brush(0x362516); fg=brush(0xe9e060)
msg=w.MSG()
proc=None
try:
    start=time.monotonic();frames=0
    while time.monotonic()-start<14.0:
        while peek(c.byref(msg),None,0,0,1): dispatch(c.byref(msg))
        if frames==0:
            fill(ctx,c.byref(w.RECT(0,0,X,Y)),bg)
            for x in range(10,X-360,400):
                for y in range(65,Y-40,50):
                    s='OrbitDesk 0123456789 | Aa Bb '+str(y)
                    text(ctx,x,y,s,len(s))
        fill(ctx,c.byref(w.RECT(0,0,X,56)),bg)
        x=(frames*10)%(X-130)
        fill(ctx,c.byref(w.RECT(x,0,x+130,56)),fg)
        gdi.GdiFlush()
        if proc is None and frames>3:
            assert own(h,c.byref(pid)) and pid.value==os.getpid()
            env = dict(os.environ, ORBIT_TEST_WINDOW=str(h), ORBIT_TEST_PID=str(os.getpid()), ORBIT_FFMPEG=str(ff))
            proc=sp.Popen([str(exe),test,'--exact','--ignored','--nocapture'],env=env,
                          stdout=sp.PIPE,stderr=sp.STDOUT,creationflags=sp.CREATE_NO_WINDOW)
        frames+=1
        if proc and proc.poll() is not None:
            break
        time.sleep(0.004)
    if proc is None:
        raise RuntimeError("Could not start test")
    if proc.poll() is None:
        proc.kill()
    output=proc.communicate(timeout=3)[0].decode('utf-8','replace')
    print(output,flush=True)
    if proc.returncode or '1 passed' not in output or 'moving=true' not in output:
        sys.exit(1)
finally:
    if proc and proc.poll() is None:
        proc.kill()
        proc.wait(timeout=3)
    release(h,ctx)
    destroy(h)
    remove(bg)
    remove(fg)
