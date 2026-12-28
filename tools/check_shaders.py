"""Offline: compile/link the actual headset GLSL in the Android SDK's EGL pbuffer.
No headset, desktop capture, ADB, network or emulator is started.
"""
import argparse
import ctypes as c
import os
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[1] / "crates/quest/shaders"
ptr, int32, chars, uint = c.c_void_p, c.c_int32, c.c_char_p, c.c_uint


def function(lib, name, result, *args):
    f = getattr(lib, name)
    f.restype, f.argtypes = result, args
    return f


def ints(*values):
    return (int32 * len(values))(*values)


def check_dock(gl, program):
    """Draw the panel shader above a transparent XR clear, using GL's UV origin.

    The upper 116 points of a 620-point menu form the dock. A blue sentinel
    occupies the rest, making a crop error distinguishable from a Y flip.
    """
    f = c.c_float
    function(gl, "glViewport", None, int32, int32, int32, int32)(0, 0, 64, 64)
    function(gl, "glClearColor", None, f, f, f, f)(0, 0, 0, 0)
    function(gl, "glClear", None, uint)(0x4000)
    tex = uint()
    function(gl, "glGenTextures", None, int32, ptr)(1, c.byref(tex))
    bind = function(gl, "glBindTexture", None, uint, uint)
    bind(0x0DE1, tex)
    parameter = function(gl, "glTexParameteri", None, uint, uint, int32)
    for key in (0x2800, 0x2801):
        parameter(0x0DE1, key, 0x2600)
    source = ((0, 0, 255, 255) * 504 + (255, 0, 0, 255) * 58 + (0, 255, 0, 255) * 58)
    data = (c.c_uint8 * len(source))(*source)
    upload = function(gl, "glTexImage2D", None, uint, int32, int32, int32, int32, int32, uint, uint, ptr)
    upload(0x0DE1, 0, 0x1908, 1, 620, 0, 0x1908, 0x1401, data)
    use = function(gl, "glUseProgram", None, uint)
    use(program)
    location = function(gl, "glGetUniformLocation", int32, uint, chars)
    set_int = function(gl, "glUniform1i", None, int32, int32)
    set_float = function(gl, "glUniform1f", None, int32, f)
    set_xy = function(gl, "glUniform2f", None, int32, f, f)
    set_matrix = function(gl, "glUniformMatrix4fv", None, int32, int32, c.c_ubyte, ptr)
    set_int(location(program, b"loaded"), 1)
    set_int(location(program, b"image"), 0)
    set_float(location(program, b"gamma_power"), 1)
    set_float(location(program, b"gain"), 1)
    set_xy(location(program, b"pointer"), -1, -1)
    set_xy(location(program, b"size"), 1.5, 0.18125)
    for name, part in [(b"mvp", 1.0), (b"transform", 116 / 620)]:
        matrix = (f * 16)(1, 0, 0, 0, 0, part, 0, 0, 0, 0, 1, 0, 0, 1-part, 0, 1)
        set_matrix(location(program, name), 1, 0, matrix)
    function(gl, "glDrawArrays", None, uint, int32, int32)(5, 0, 4)
    output = (c.c_uint8 * (64 * 64 * 4))()
    read = function(gl, "glReadPixels", None, int32, int32, int32, int32, uint, uint, ptr)
    read(0, 0, 64, 64, 0x1908, 0x1401, output)
    err = function(gl, "glGetError", uint)()
    if err:
        raise ValueError(f"GLES draw error {err:#x}")
    for y, expected in [(2, (0, 0, 0, 0)), (22, (255, 0, 0, 255)), (41, (0, 255, 0, 255))]:
        begin = (y * 64 + 32) * 4
        got = tuple(output[begin:begin + 4])
        if got != expected:
            raise ValueError(f"Panel orientation/alpha at y={y}: {got} vs {expected}")
    use(0)
    bind(0x0DE1, 0)
    function(gl, "glDeleteTextures", None, int32, ptr)(1, c.byref(tex))
    print("OK dock crop, UV orientation and XR alpha", flush=True)


def validate(sdk: Path, driver: str):
    directory = sdk / "emulator/lib64" / driver
    if not directory.is_dir():
        raise FileNotFoundError(directory)
    with os.add_dll_directory(str(directory)):
        egl = c.WinDLL(str(directory / "libEGL.dll"))
        gl = c.WinDLL(str(directory / "libGLESv2.dll"))

    display = function(egl, "eglGetDisplay", ptr, ptr)(None)
    if not display or not function(egl, "eglInitialize", uint, ptr, ptr, ptr)(display, None, None):
        raise RuntimeError("Unable to initialize EGL")
    cfg, count = ptr(), int32()
    choose = function(egl, "eglChooseConfig", uint, ptr, ptr, ptr, int32, ptr)
    # PBUFFER_BIT, OPENGL_ES3_BIT_KHR
    if not choose(display, ints(0x3033, 1, 0x3040, 0x40, 0x3021, 8, 0x3038), c.byref(cfg), 1, c.byref(count)) or not count.value:
        raise RuntimeError("No OpenGL ES 3 pbuffer support")
    surf = function(egl, "eglCreatePbufferSurface", ptr, ptr, ptr, ptr)(display, cfg, ints(0x3057, 64, 0x3056, 64, 0x3038))
    ctx = function(egl, "eglCreateContext", ptr, ptr, ptr, ptr, ptr)(display, cfg, None, ints(0x3098, 3, 0x3038))
    current = function(egl, "eglMakeCurrent", uint, ptr, ptr, ptr, ptr)
    if not ctx or not surf or not current(display, surf, surf, ctx):
        raise RuntimeError("No current EGL context")
    get_string = function(gl, "glGetString", chars, uint)
    print(get_string(0x1F01), get_string(0x1F02), flush=True)
    external = b"GL_OES_EGL_image_external_essl3" in get_string(0x1F03).split()
    if not external:
        print("SKIP video-only sampler: no GL_OES_EGL_image_external_essl3")
    variants = [("room", False), ("beam", False), ("hand", False), ("plane", False), ("handle", False), ("stereo", False)]
    if external:
        variants.append(("plane", True))
        variants.append(("stereo", True))
    for label, video in variants:
        program = function(gl, "glCreateProgram", uint)()
        for suffix, kind in [("vert", 0x8B31), ("frag", 0x8B30)]:
            name = "plane" if label == "handle" and suffix == "vert" else label
            data = (ROOT / (name + "." + suffix)).read_bytes()
            if video and suffix == "frag":
                data = data.replace(b"#version 300 es", b"#version 300 es\n#define VIDEO", 1)
            shader = function(gl, "glCreateShader", uint, uint)(kind)
            src = chars(data)
            function(gl, "glShaderSource", None, uint, int32, ptr, ptr)(shader, 1, c.byref(src), None)
            function(gl, "glCompileShader", None, uint)(shader)
            result = int32()
            function(gl, "glGetShaderiv", None, uint, uint, ptr)(shader, 0x8B81, c.byref(result))
            if not result.value:
                log = c.create_string_buffer(4096)
                function(gl, "glGetShaderInfoLog", None, uint, int32, ptr, ptr)(shader, 4096, None, log)
                raise ValueError(f"{label}.{suffix}: {log.value!r}")
            function(gl, "glAttachShader", None, uint, uint)(program, shader)
            function(gl, "glDeleteShader", None, uint)(shader)
        function(gl, "glLinkProgram", None, uint)(program)
        function(gl, "glGetProgramiv", None, uint, uint, ptr)(program, 0x8B82, c.byref(result))
        if not result.value:
            log = c.create_string_buffer(4096)
            function(gl, "glGetProgramInfoLog", None, uint, int32, ptr, ptr)(program, 4096, None, log)
            raise ValueError(f"{label} link: {log.value!r}")
        if label == "plane" and not video:
            check_dock(gl, program)
        function(gl, "glDeleteProgram", None, uint)(program)
        print("OK", label, "external" if video else "", flush=True)
    current(display, None, None, None)
    function(egl, "eglDestroyContext", uint, ptr, ptr)(display, ctx)
    function(egl, "eglDestroySurface", uint, ptr, ptr)(display, surf)
    function(egl, "eglTerminate", uint, ptr)(display)


if __name__ == "__main__":
    if sys.platform != "win32":
        raise SystemExit("Use the Windows Android SDK.")
    parser = argparse.ArgumentParser()
    parser.add_argument("--sdk", default=os.environ.get("ANDROID_HOME", ""), type=Path)
    parser.add_argument("--driver", choices=["gles_swiftshader", "gles_angle"], default="gles_swiftshader")
    args = parser.parse_args()
    validate(args.sdk.resolve(), args.driver)
