//! Run the actual Android renderer, including egui_glow and both eye matrices,
//! against an off-screen ANGLE context from the Android SDK on Windows.
//! No window, screen capture, network discovery, headset or camera.
use super::*;
use anyhow::{Context, Result, ensure};
use glam::{Mat4, Quat};
use glow::{self as gl, HasContext};
use khronos_egl as egl;
use orbit_space::{Curve, frustum};
use std::sync::Arc;
#[path = "desktop_preview.rs"]
mod desktop_preview;
#[path = "android/render.rs"]
mod render;
mod decode {
    // The local training room creates no SurfaceTexture. Only these fields
    // are referenced by the shared renderer when a decoder is present.
    pub struct Video {
        pub texture: glow::Texture,
        pub transform: glam::Mat4,
        pub visible: bool,
    }
}
const W: i32 = 1920;
const H: i32 = 1080;
fn readback(g: &gl::Context, image: gl::Texture, name: &str) -> Result<Vec<u8>> {
    readback_at_height(g, image, name, H)
}
fn readback_at_height(
    g: &gl::Context,
    image: gl::Texture,
    name: &str,
    height: i32,
) -> Result<Vec<u8>> {
    let mut rgba = vec![0u8; (W * height * 4) as usize];
    unsafe {
        let fb = g.create_framebuffer().map_err(anyhow::Error::msg)?;
        g.bind_framebuffer(gl::FRAMEBUFFER, Some(fb));
        g.framebuffer_texture_2d(
            gl::FRAMEBUFFER,
            gl::COLOR_ATTACHMENT0,
            gl::TEXTURE_2D,
            Some(image),
            0,
        );
        ensure!(
            g.check_framebuffer_status(gl::FRAMEBUFFER) == gl::FRAMEBUFFER_COMPLETE,
            "incomplete readback"
        );
        g.read_pixels(
            0,
            0,
            W,
            height,
            gl::RGBA,
            gl::UNSIGNED_BYTE,
            gl::PixelPackData::Slice(Some(&mut rgba)),
        );
        g.bind_framebuffer(gl::FRAMEBUFFER, None);
        g.delete_framebuffer(fb);
        let err = g.get_error();
        ensure!(err == gl::NO_ERROR, "GLES error {err:#x}");
    }
    if let Some(dir) = std::env::var_os("ORBIT_PREVIEW_DIR").map(PathBuf::from) {
        std::fs::create_dir_all(&dir)?;
        let file = std::io::BufWriter::new(std::fs::File::create(dir.join(format!("{name}.png")))?);
        let mut png = png::Encoder::new(file, W as u32, height as u32);
        png.set_color(png::ColorType::Rgba);
        png.set_depth(png::BitDepth::Eight);
        let top_first = rgba
            .as_chunks::<{ (W * 4) as usize }>()
            .0
            .iter()
            .rev()
            .flatten()
            .copied()
            .collect::<Vec<_>>();
        png.write_header()?.write_image_data(&top_first)?;
    }
    Ok(rgba)
}
fn pixel(bytes: &[u8], vp: Mat4, point: Vec3) -> [u8; 4] {
    let ndc = vp.project_point3(point);
    let x = ((ndc.x + 1.) * W as f32 * 0.5).floor() as usize;
    let height = bytes.len() / (W as usize * 4);
    let y = ((ndc.y + 1.) * height as f32 * 0.5).floor() as usize;
    let i = 4 * (x + y * W as usize);
    bytes[i..i + 4].try_into().unwrap()
}
fn aim(from: Vec3, to: Vec3) -> Hand {
    Hand {
        ray: Some(Pose {
            position: from,
            rotation: Quat::from_rotation_arc(Vec3::NEG_Z, (to - from).normalize()),
        }),
        ..Default::default()
    }
}
fn render_room(g: Arc<gl::Context>) -> Result<()> {
    let image = unsafe {
        let id = g.create_texture().map_err(anyhow::Error::msg)?;
        g.bind_texture(gl::TEXTURE_2D, Some(id));
        g.tex_storage_2d(gl::TEXTURE_2D, 1, gl::RGBA8, W, H);
        g.bind_texture(gl::TEXTURE_2D, None);
        id
    };
    let mut renderer = render::Renderer::new(g.clone(), W, H, gl::RGBA8)?;
    let mut room = Room::new(tokio::runtime::Handle::current(), None);
    let head = Pose {
        position: Vec3::Y * 1.6,
        rotation: Quat::IDENTITY,
    };
    room.xr_available = true;
    room.sync(head);
    room.train();
    room.sync(head);
    room.settings.layout = Layout::Studio;
    room.settings.dim = 0.25;
    room.desks.set_curve(0, Curve::Cinema);
    room.desks.set_curve(1, Curve::Gentle);
    room.desks.set_curve(2, Curve::Gentle);
    room.rearrange();
    let p = room.screens[0].unwrap();
    let goal = p.handle(Handle::Right).pose.position;
    let hands = [
        aim(
            head.position + Vec3::new(-0.2, -0.36, -0.30),
            p.point(Vec2::new(0.23, 0.6)),
        ),
        aim(head.position + Vec3::new(0.22, -0.32, -0.32), goal),
    ];
    let half = 0.835_f32;
    let v = (half.tan() * H as f32 / W as f32).atan();
    let projection = frustum(-half, half, -v, v);
    let mut original = None;
    for frame in 0..4 {
        if frame == 2 {
            renderer.detail(&room, &[], 0, image, [W, H])?;
            let content = readback(&g, image, "hd-content")?;
            let at = ((H / 2 * W + W / 2) * 4) as usize;
            ensure!(
                content[at] > 210 && content[at + 3] == 255 && content[3] == 0,
                "HD image was not resolved at native size"
            );
            let eye = head.position;
            let vp = projection * Mat4::from_translation(-eye);
            renderer.eye(
                &room,
                &[],
                render::View {
                    vp,
                    eye,
                    image,
                    left: true,
                    seconds: 0.,
                },
            )?;
            let mask = readback(&g, image, "hd-aperture")?;
            ensure!(
                pixel(&mask, vp, p.pose.position)[3] == 0 && mask[3] == 255,
                "HD cutout hid the room or lost transparency"
            );
            let other = room.screens[1].unwrap();
            let nearby = other.point(Vec2::new(0.1, 0.5));
            ensure!(
                pixel(&mask, vp, nearby)[3] == 255,
                "secondary screen was cut out"
            );
            renderer.hd_panel = None;
            room.xr_enabled = true;
        }
        if frame == 3 {
            room.xr_enabled = false;
            room.open_tab(head, Page::Move);
        }
        let output = room
            .step(head, hands, 1. / 72., 1. + frame as f64 / 72.)
            .unwrap();
        let mut unchanged = output.clone();
        unchanged.textures_delta = Default::default();
        let painted = renderer.menu(&room, output);
        if frame == 0 || frame == 3 {
            ensure!(painted, "menu changed but did not redraw");
        }
        ensure!(!renderer.menu(&room, unchanged), "static UI missed cache");
        for left in [true, false] {
            let eye = head.position + Vec3::X * if left { -0.032 } else { 0.032 };
            let vp = projection * Mat4::from_rotation_x(0.069) * Mat4::from_translation(-eye);
            renderer.eye(
                &room,
                &[],
                render::View {
                    vp,
                    eye,
                    image,
                    left,
                    seconds: 1.,
                },
            )?;
            if frame == 0 || (!left && frame > 1) {
                continue;
            }
            let name = match (frame, left) {
                (1, true) => "scene",
                (1, false) => "right-eye",
                (2, _) => "xr-layer",
                _ => "room-menu",
            };
            let pixels = readback(&g, image, name)?;
            if frame == 1 {
                assert!(room.highlighted(0, Handle::Right));
                let center = pixel(&pixels, vp, p.pose.position);
                ensure!(
                    center[0] > 210 && center[1] > 125 && center[2] < 160 && center[3] == 255,
                    "wrong centre or UV {center:?}"
                );
                let tab = p.handle(Handle::Right);
                // The selected L-tab has a dark centre stroke and mint rim.
                let ink = pixel(&pixels, vp, tab.point(Vec2::new(0.26, 0.5)));
                ensure!(ink[1] < 60 && ink[3] == 255, "wrong corner stroke {ink:?}");
                let rim = pixel(&pixels, vp, tab.point(Vec2::new(0.26, 0.65)));
                ensure!(
                    rim[1] > 150 && rim[1] > rim[0],
                    "handle not highlighted {rim:?}"
                );
                if let Some(prior) = original.take() {
                    ensure!(pixels != prior, "stereo images identical");
                } else {
                    original = Some(pixels);
                }
            } else if frame == 2 {
                ensure!(
                    pixels[3] == 0 && pixel(&pixels, vp, p.pose.position)[3] == 255,
                    "XR layer alpha or occlusion"
                );
            }
        }
    }
    desktop_preview::render_desktops(g.clone(), head)?;
    // Real GLES readback at both inner edges with linear filtering. A second
    // colour marker checks the SurfaceTexture Y transform independently.
    let texture = unsafe {
        let id = g.create_texture().map_err(anyhow::Error::msg)?;
        let w = orbit_pcvr::WIDTH as usize;
        let h = orbit_pcvr::HEIGHT as usize;
        let mut pixels = vec![0u8; w * h * 4];
        for (i, p) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            p[if i % w < w / 2 { 0 } else { 2 }] = 255;
            p[1] = if i / w < h / 4 { 255 } else { 0 };
            p[3] = 255;
        }
        g.bind_texture(gl::TEXTURE_2D, Some(id));
        g.tex_image_2d(
            gl::TEXTURE_2D,
            0,
            gl::RGBA8 as i32,
            w as i32,
            h as i32,
            0,
            gl::RGBA,
            gl::UNSIGNED_BYTE,
            gl::PixelUnpackData::Slice(Some(&pixels)),
        );
        for f in [gl::TEXTURE_MAG_FILTER, gl::TEXTURE_MIN_FILTER] {
            g.tex_parameter_i32(gl::TEXTURE_2D, f, gl::LINEAR as i32);
        }
        g.bind_texture(gl::TEXTURE_2D, None);
        id
    };
    let pair = [decode::Video {
        texture,
        visible: true,
        transform: Mat4::from_translation(Vec3::Y) * Mat4::from_scale(Vec3::new(1., -1., 1.)),
    }];
    room.screens.clear();
    let status = room.pcvr_step(head, false, 10.).unwrap();
    renderer.menu(&room, status);
    renderer.eye(
        &room,
        &[],
        render::View {
            vp: projection * head.matrix().inverse(),
            eye: head.position,
            image,
            left: true,
            seconds: 1.,
        },
    )?;
    readback(&g, image, "steamvr-quest")?;
    assert!(room.pcvr_step(head, true, 11.).is_none());
    for left in [true, false] {
        renderer.eye(
            &room,
            &pair,
            render::View {
                vp: projection,
                eye: head.position,
                image,
                left,
                seconds: 2.,
            },
        )?;
        let pixels = readback(&g, image, if left { "pcvr-left" } else { "pcvr-right" })?;
        for x in [0, W / 2, W - 1] {
            for y in [H / 8, H / 2, H - 42] {
                let index = ((y * W + x) * 4) as usize;
                let rgb = &pixels[index..index + 4];
                ensure!(
                    rgb[if left { 0 } else { 2 }] > 250
                        && rgb[if left { 2 } else { 0 }] < 5
                        && rgb[3] == 255,
                    "eye seam or swap at x={x}, y={y}, {rgb:?}"
                );
                ensure!((rgb[1] > 200) == (y > H * 3 / 4), "Y transform");
            }
        }
    }
    // Reuse a single video texture while the head pitches up. Even with
    // zero new network frames, the world-space line must move down.
    let f = std::f32::consts::FRAC_PI_4;
    let base = frustum(-f, f, -f, f);
    let pitch = 0.130_f32;
    let turn = Quat::from_rotation_x(pitch);
    for left in [true, false] {
        let current = base * Mat4::from_quat(turn.conjugate());
        let src = crate::reprojection::Lens {
            rotation: Quat::IDENTITY,
            tangents: [-1., 1., -1., 1.],
        };
        let dst = crate::reprojection::Lens {
            rotation: turn,
            ..src
        };
        renderer.stereo_warp = [src.warp_for(dst); 2];
        renderer.eye(
            &room,
            &pair,
            render::View {
                vp: current,
                eye: Vec3::ZERO,
                image,
                left,
                seconds: 2.12,
            },
        )?;
        let pixels = readback(&g, image, if left { "turn-left" } else { "turn-right" })?;
        let boundary = (0..H)
            .find(|y| pixels[((y * W + W / 2) * 4 + 1) as usize] > 127)
            .context("missing stereo marker")?;
        let expected = ((0.5 * (0.5_f32.atan() - pitch).tan() + 0.5) * H as f32).round() as i32;
        ensure!(
            (boundary - expected).abs() <= 2,
            "stale frame followed head at row {boundary}, expected {expected}"
        );
        ensure!(
            pixels[(((H - 1) * W + W / 2) * 4) as usize..][..3]
                .iter()
                .all(|c| *c < 3),
            "out-of-view texture leaks"
        );
    }
    // Finger positions stay at the local controller-free pose while the
    // old video underneath is rotated. Check both eyes and the off switch.
    let wrist = Vec3::new(0., -0.09, -0.5);
    let mut joints = [wrist; 26];
    joints[0].y += 0.038;
    for (finger, start) in [2, 6, 11, 16, 21].into_iter().enumerate() {
        let n = if finger == 0 { 4 } else { 5 };
        for j in 0..n {
            let x = (finger as f32 - 2.) * (0.012 + 0.003 * j as f32);
            let y = 0.025 + j as f32 * 0.032 - 0.054 * if finger == 0 { 1. } else { 0. };
            joints[start + j] = wrist + Vec3::new(x, y, 0.);
        }
    }
    room.fingers = [
        Some(FingerGuide {
            joints,
            pinch: [1., 0., 0., 0.],
        }),
        None,
    ];
    for enabled in [true, false] {
        room.settings.vr_fingers = enabled;
        for left in [true, false] {
            let eye = Vec3::new(if left { -0.032 } else { 0.032 }, 0., 0.);
            let vp = base * Mat4::from_translation(-eye);
            renderer.eye(
                &room,
                &pair,
                render::View {
                    vp,
                    eye,
                    image,
                    left,
                    seconds: 2.15,
                },
            )?;
            let name = format!("finger-{}-{enabled}", if left { "left" } else { "right" });
            let pixels = readback(&g, image, &name)?;
            let index = pixel(&pixels, vp, joints[10]);
            let middle = pixel(&pixels, vp, joints[15]);
            if enabled {
                ensure!(
                    index[1] > 200 && i32::from(index[1]) - i32::from(index[0]) > 100,
                    "index not highlighted {index:?}"
                );
                ensure!(
                    middle[1] > 120 && middle[2] > 155,
                    "missing fingertip {middle:?}"
                );
            } else {
                ensure!(
                    index[1] < 3 && middle[1] < 3,
                    "disabled overlay still visible"
                );
            }
        }
    }
    // The local alignment surface and reticle are stereo geometry, not
    // part of the received video. Keep the two eyes of the underlying
    // game intact and show the unadjusted hand even with guides off.
    room.alignment.edit();
    renderer.stereo_warp = [glam::Mat3::IDENTITY; 2];
    let neutral = Pose::default();
    // egui keeps pointer and velocity history across these pages.
    for (index, phase) in ["align", "turn", "match"].into_iter().enumerate() {
        let start = 13. + index as f64 * 0.4;
        room.alignment.turn_page = phase == "turn";
        if phase == "match" {
            room.alignment.mode = crate::alignment::Mode::Match;
            room.alignment.ready = true;
        }
        let first = room.pcvr_step(neutral, true, start).unwrap();
        renderer.menu(&room, first);
        let plane = room.ui_plane.unwrap().0;
        let target = plane.point(Vec2::new(0.7, 0.51));
        let aim = Pose {
            position: Vec3::ZERO,
            rotation: Quat::from_rotation_arc(Vec3::NEG_Z, target.normalize()),
        };
        let shown = room.pcvr_step(aim, true, start + 0.2).unwrap();
        renderer.menu(&room, shown);
        for left in [true, false] {
            let eye = Vec3::new(if left { -0.032 } else { 0.032 }, 0., 0.);
            let vp = projection * Mat4::from_translation(-eye);
            renderer.eye(
                &room,
                &pair,
                render::View {
                    vp,
                    eye,
                    image,
                    left,
                    seconds: (start + 0.2) as f32,
                },
            )?;
            let img = readback(
                &g,
                image,
                &format!("{phase}-{}", if left { "left" } else { "right" }),
            )?;
            let marker = pixel(&img, vp, target);
            ensure!(
                marker[1] > 210 && marker[2] > 175 && marker[0] < 177,
                "alignment reticle {marker:?}"
            );
            let key = pixel(&img, vp, joints[10]);
            ensure!(
                key[1] > 200 && key[0] < 135,
                "calibration lost the live finger overlay {key:?}"
            );
            let color = pixel(&img, vp, Vec3::new(0.65, -0.25, -1.));
            ensure!(
                color[if left { 0 } else { 2 }] > 248,
                "game hidden outside the panel"
            );
        }
    }
    room.alignment.close(false);
    assert!(room.pcvr_step(neutral, true, 14.5).is_none());
    ensure!(
        room.ui_plane.is_none() && !room.settings.vr_fingers,
        "panel stayed enabled"
    );
    unsafe {
        g.delete_texture(texture);
    }
    drop(renderer);
    unsafe {
        g.delete_texture(image);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Android SDK emulator/lib64/gles_angle"]
async fn stereo() -> Result<()> {
    let dir = PathBuf::from(std::env::var_os("ANDROID_HOME").context("ANDROID_HOME")?)
        .join("emulator/lib64/gles_angle")
        .canonicalize()?;
    // Only the two named SDK libraries and their same-directory/system DLLs.
    let load = |name: &str| unsafe {
        libloading::os::windows::Library::load_with_flags(dir.join(name), 0x100 | 0x800)
            .map(libloading::Library::from)
    };
    let gles = load("libGLESv2.dll")?;
    let api =
        unsafe { egl::DynamicInstance::<egl::EGL1_4>::load_required_from(load("libEGL.dll")?) }?;
    let d = unsafe { api.get_display(egl::DEFAULT_DISPLAY) }.context("no EGL display")?;
    api.initialize(d)?;
    api.bind_api(egl::OPENGL_ES_API)?;
    let config = api
        .choose_first_config(
            d,
            &[
                egl::SURFACE_TYPE,
                egl::PBUFFER_BIT,
                egl::RENDERABLE_TYPE,
                egl::OPENGL_ES3_BIT,
                egl::ALPHA_SIZE,
                8,
                egl::NONE,
            ],
        )?
        .context("no ES3 config")?;
    let ctx = api.create_context(
        d,
        config,
        None,
        &[egl::CONTEXT_CLIENT_VERSION, 3, egl::NONE],
    )?;
    let surf =
        api.create_pbuffer_surface(d, config, &[egl::WIDTH, 8, egl::HEIGHT, 8, egl::NONE])?;
    api.make_current(d, Some(surf), Some(surf), Some(ctx))?;
    let gl = unsafe {
        gl::Context::from_loader_function(|name| {
            if let Some(proc) = api.get_proc_address(name) {
                proc as *const _
            } else {
                gles.get::<*const std::ffi::c_void>(name.as_bytes())
                    .map_or(std::ptr::null(), |p| *p)
            }
        })
    };
    println!("GLES stereo render on {}", unsafe {
        gl.get_parameter_string(gl::RENDERER)
    });
    let result = render_room(Arc::new(gl));
    api.make_current(d, None, None, None)?;
    api.destroy_surface(d, surf)?;
    api.destroy_context(d, ctx)?;
    api.terminate(d)?;
    result
}
