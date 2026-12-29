//! Windows GLES fixture. Only the four desktop textures use example content.
//! The live-session scene, layout, curves, pointer hit tests and dock are the
//! Quest renderer's. Never enumerate or capture a developer's real windows.
use super::*;
use egui::{Align2, Color32 as C, FontId, Painter, Rect, Stroke, StrokeKind, pos2 as xy};
#[path = "example_windows.rs"]
mod windows;

const SIZE: [u32; 2] = [1600, 900];

fn source(
    g: &Arc<gl::Context>,
    painter: &mut egui_glow::Painter,
    ctx: &egui::Context,
    id: usize,
) -> Result<gl::Texture> {
    let (w, h) = (SIZE[0] as i32, SIZE[1] as i32);
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(xy(0., 0.), vec2(w as f32, h as f32))),
            ..Default::default()
        },
        |ctx| {
            let p = ctx.layer_painter(egui::LayerId::background());
            match id {
                1 => windows::editor(&p),
                2 => windows::browser(&p),
                _ => windows::desktop(&p, id == 3),
            }
        },
    );
    let shapes = ctx.tessellate(output.shapes, output.pixels_per_point);
    let (fb, texture) = unsafe {
        let fb = g.create_framebuffer().map_err(anyhow::Error::msg)?;
        let texture = g.create_texture().map_err(anyhow::Error::msg)?;
        g.bind_texture(gl::TEXTURE_2D, Some(texture));
        g.tex_storage_2d(gl::TEXTURE_2D, w.ilog2() as i32 + 1, gl::RGBA8, w, h);
        g.bind_texture(gl::TEXTURE_2D, None);
        g.bind_framebuffer(gl::FRAMEBUFFER, Some(fb));
        g.framebuffer_texture_2d(
            gl::FRAMEBUFFER,
            gl::COLOR_ATTACHMENT0,
            gl::TEXTURE_2D,
            Some(texture),
            0,
        );
        g.disable(gl::SCISSOR_TEST);
        g.disable(gl::DEPTH_TEST);
        g.viewport(0, 0, w, h);
        g.clear_color(0.06, 0.10, 0.17, 1.);
        g.clear(gl::COLOR_BUFFER_BIT);
        (fb, texture)
    };
    painter.paint_and_update_textures(
        SIZE,
        output.pixels_per_point,
        &shapes,
        &output.textures_delta,
    );
    unsafe {
        g.bind_framebuffer(gl::FRAMEBUFFER, None);
        g.delete_framebuffer(fb);
        g.bind_texture(gl::TEXTURE_2D, Some(texture));
        g.generate_mipmap(gl::TEXTURE_2D);
        g.tex_parameter_i32(
            gl::TEXTURE_2D,
            gl::TEXTURE_MIN_FILTER,
            gl::LINEAR_MIPMAP_LINEAR as i32,
        );
        g.bind_texture(gl::TEXTURE_2D, None);
    }
    Ok(texture)
}

pub(super) fn render_desktops(g: Arc<gl::Context>, head: Pose) -> Result<()> {
    let mut paint =
        egui_glow::Painter::new(g.clone(), "", None, false).map_err(|e| anyhow::anyhow!("{e}"))?;
    let ctx = egui::Context::default();
    let mut feeds = Vec::new();
    for id in 0..4 {
        feeds.push(decode::Video {
            texture: source(&g, &mut paint, &ctx, id)?,
            transform: Mat4::IDENTITY,
            visible: true,
        });
    }
    paint.destroy();
    for (name, layout, half, handle, height) in [
        ("workspace", Layout::Studio, 0.865_f32, Handle::Right, 816),
        ("desktop-focus", Layout::Focus, 0.677, Handle::Move, H),
    ] {
        let (fb, image) = render::target(&g, W, height, gl::RGBA8)?;
        let mut renderer = render::Renderer::new(g.clone(), W, height, gl::RGBA8)?;
        // Every new painter must receive the first font atlas from its
        // own context, even when the previous view had the same labels.
        let mut room = super::super::tests::live_room(true);
        room.recenter(head);
        room.settings.dim = 0.25;
        room.desks.set_curve(0, Curve::Gentle);
        if layout == Layout::Focus {
            feeds.swap(0, 3);
        }
        room.settings.layout = layout;
        room.rearrange();
        if layout == Layout::Studio {
            // A saved layout after moving the side windows a little farther
            // back so that all three screens fit the single-eye preview.
            for (id, side) in [(1, 1.), (2, -1.)] {
                let side_screen = room.screens[id].as_mut().unwrap();
                side_screen.size *= 0.69;
                side_screen.pose.position = head.position + Vec3::new(side * 1.72, 0., -2.15);
                side_screen.pose.rotation = Quat::from_rotation_y(-side * 0.23);
            }
        }
        let center = room.screens[0].unwrap();
        let goal = center.handle(handle).pose.position;
        let hand = aim(head.position + Vec3::new(0.27, -0.36, -0.30), goal);
        for i in 0..3 {
            let time = 1.0 + i as f64 / 72.;
            let menu = room
                .step(head, [Hand::default(), hand], 1. / 72., time)
                .context("missing dock")?;
            renderer.menu(&room, menu);
        }
        let v = (half.tan() * height as f32 / W as f32).atan();
        let vp = frustum(-half, half, -v, v)
            * Mat4::from_rotation_x(0.063)
            * Mat4::from_translation(-head.position);
        renderer.eye(
            &room,
            &feeds[..3],
            render::View {
                vp,
                eye: head.position,
                image,
                left: true,
                seconds: 1.,
            },
        )?;
        let pixels = readback_at_height(&g, image, name, height)?;
        unsafe {
            g.delete_framebuffer(fb);
            g.delete_texture(image);
        }
        ensure!(
            room.highlighted(0, handle),
            "missing active handle in {name}"
        );
        let (dock, is_dock) = room.ui_plane.context("absent dock")?;
        let panel = pixel(&pixels, vp, dock.pose.position);
        ensure!(is_dock && panel[2] > 20, "empty dock in {name}: {panel:?}");
        let mut visible = 0;
        for plane in room.screens.iter().flatten() {
            for corner in [Vec2::ZERO, Vec2::X, Vec2::Y, Vec2::ONE] {
                let ndc = vp.project_point3(plane.point(corner));
                ensure!(
                    ndc.x.abs() < 0.99 && ndc.y.abs() < 0.99,
                    "screen outside {name}: {ndc:?}"
                );
            }
            let rgb = pixel(&pixels, vp, plane.pose.position);
            ensure!(
                rgb[3] == 255 && rgb[..3].iter().copied().max().unwrap() > 30,
                "empty desktop in {name}: {rgb:?}"
            );
            visible += 1;
        }
        ensure!(
            visible == if layout == Layout::Studio { 3 } else { 1 },
            "wrong screen count in {name}"
        );
    }
    for feed in feeds {
        unsafe { g.delete_texture(feed.texture) }
    }
    Ok(())
}
