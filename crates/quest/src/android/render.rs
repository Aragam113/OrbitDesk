//! All GL calls, including resource destruction, stay on the NativeActivity
//! render thread with the EGL context current. No decoder thread calls GLES.
use super::decode::Video;
use crate::{
    net::{CastFrame, Network},
    room::{DOCK_HEIGHT, Room, UI_HEIGHT, UI_WIDTH},
};
use anyhow::{Result, bail, ensure};
use glam::{Mat4, Vec3};
use glow::{self as gl, HasContext};
use orbit_space::{Handle, Plane};
use orbit_wire::language::tr;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

const EXTERNAL: u32 = 0x8D65;
const MENU_W: i32 = (UI_WIDTH * 1.5) as i32;
const MENU_H: i32 = (UI_HEIGHT * 1.5) as i32;

fn program(g: &gl::Context, vertex: &str, fragment: &str) -> Result<gl::Program> {
    unsafe {
        let p = g.create_program().map_err(anyhow::Error::msg)?;
        for (kind, src) in [(gl::VERTEX_SHADER, vertex), (gl::FRAGMENT_SHADER, fragment)] {
            let shader = g.create_shader(kind).map_err(anyhow::Error::msg)?;
            g.shader_source(shader, src);
            g.compile_shader(shader);
            if !g.get_shader_compile_status(shader) {
                bail!("GLSL: {}", g.get_shader_info_log(shader))
            }
            g.attach_shader(p, shader);
            g.delete_shader(shader);
        }
        g.link_program(p);
        if !g.get_program_link_status(p) {
            bail!("Link: {}", g.get_program_info_log(p))
        }
        Ok(p)
    }
}
pub(super) fn target(
    g: &gl::Context,
    w: i32,
    h: i32,
    format: u32,
) -> Result<(gl::Framebuffer, gl::Texture)> {
    unsafe {
        let fb = g.create_framebuffer().map_err(anyhow::Error::msg)?;
        let tex = g.create_texture().map_err(anyhow::Error::msg)?;
        g.bind_texture(gl::TEXTURE_2D, Some(tex));
        g.tex_storage_2d(gl::TEXTURE_2D, 1, format, w, h);
        for (k, v) in [
            (gl::TEXTURE_MAG_FILTER, gl::LINEAR),
            (gl::TEXTURE_MIN_FILTER, gl::LINEAR),
            (gl::TEXTURE_WRAP_S, gl::CLAMP_TO_EDGE),
            (gl::TEXTURE_WRAP_T, gl::CLAMP_TO_EDGE),
        ] {
            g.tex_parameter_i32(gl::TEXTURE_2D, k, v as i32);
        }
        g.bind_framebuffer(gl::FRAMEBUFFER, Some(fb));
        g.framebuffer_texture_2d(
            gl::FRAMEBUFFER,
            gl::COLOR_ATTACHMENT0,
            gl::TEXTURE_2D,
            Some(tex),
            0,
        );
        ensure!(
            g.check_framebuffer_status(gl::FRAMEBUFFER) == gl::FRAMEBUFFER_COMPLETE,
            tr("Incomplete framebuffer", "Неполный framebuffer")
        );
        g.bind_framebuffer(gl::FRAMEBUFFER, None);
        g.bind_texture(gl::TEXTURE_2D, None);
        Ok((fb, tex))
    }
}
struct Mirror {
    target: gl::Framebuffer,
    tex: gl::Texture,
    pbo: gl::Buffer,
    fence: Option<gl::Fence>,
    last: Instant,
    w: i32,
    h: i32,
}
impl Mirror {
    fn new(g: &gl::Context, w: i32, h: i32, format: u32) -> Result<Self> {
        let scale = (800. / w as f32).min(800. / h as f32);
        let (w, h) = ((w as f32 * scale) as i32, (h as f32 * scale) as i32);
        let (target, tex) = target(g, w, h, format)?;
        let pbo = unsafe {
            let pbo = g.create_buffer().map_err(anyhow::Error::msg)?;
            g.bind_buffer(gl::PIXEL_PACK_BUFFER, Some(pbo));
            g.buffer_data_size(gl::PIXEL_PACK_BUFFER, w * h * 4, gl::STREAM_READ);
            g.bind_buffer(gl::PIXEL_PACK_BUFFER, None);
            pbo
        };
        Ok(Self {
            target,
            tex,
            pbo,
            fence: None,
            last: Instant::now(),
            w,
            h,
        })
    }
    fn poll(&mut self, g: &gl::Context, net: &Network, w: i32, h: i32, enabled: bool) {
        unsafe {
            if let Some(f) = self.fence {
                // Never wait on the VR thread for a PC preview or the encoder.
                let status = g.client_wait_sync(f, 0, 0);
                if status == gl::TIMEOUT_EXPIRED {
                    return;
                }
                g.delete_sync(f);
                self.fence = None;
                if enabled && status != gl::WAIT_FAILED && net.can_cast() {
                    g.bind_buffer(gl::PIXEL_PACK_BUFFER, Some(self.pbo));
                    let len = self.w * self.h * 4;
                    let p = g.map_buffer_range(gl::PIXEL_PACK_BUFFER, 0, len, gl::MAP_READ_BIT);
                    if !p.is_null() {
                        let rgba = std::slice::from_raw_parts(p, len as usize).to_vec();
                        g.unmap_buffer(gl::PIXEL_PACK_BUFFER);
                        net.cast(CastFrame {
                            w: self.w as u16,
                            h: self.h as u16,
                            rgba,
                        });
                    }
                    g.bind_buffer(gl::PIXEL_PACK_BUFFER, None);
                }
            }
            if !enabled || !net.can_cast() || self.last.elapsed() < Duration::from_millis(66) {
                return;
            }
            self.last = Instant::now();
            g.bind_framebuffer(gl::DRAW_FRAMEBUFFER, Some(self.target));
            g.blit_framebuffer(
                0,
                0,
                w,
                h,
                0,
                0,
                self.w,
                self.h,
                gl::COLOR_BUFFER_BIT,
                gl::LINEAR,
            );
            g.bind_framebuffer(gl::READ_FRAMEBUFFER, Some(self.target));
            g.bind_buffer(gl::PIXEL_PACK_BUFFER, Some(self.pbo));
            g.pixel_store_i32(gl::PACK_ALIGNMENT, 1);
            g.read_pixels(
                0,
                0,
                self.w,
                self.h,
                gl::RGBA,
                gl::UNSIGNED_BYTE,
                gl::PixelPackData::BufferOffset(0),
            );
            g.bind_buffer(gl::PIXEL_PACK_BUFFER, None);
            self.fence = g.fence_sync(gl::SYNC_GPU_COMMANDS_COMPLETE, 0).ok();
        }
    }
}
/// GPU cards are allocated only for local practice or a paused feed. Keep
/// their font atlas separate from the always-interactive menu; redraw only
/// cards whose state changed, once before the stereo pair.
struct CardImage {
    fb: gl::Framebuffer,
    texture: gl::Texture,
    state: crate::board::Card,
}
struct Cards {
    language: orbit_wire::language::Language,
    gl: Arc<gl::Context>,
    ctx: egui::Context,
    painter: egui_glow::Painter,
    images: [Option<CardImage>; 3],
}
impl Cards {
    fn new(g: Arc<gl::Context>) -> Result<Self> {
        let painter = egui_glow::Painter::new(g.clone(), "", None, false)
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        Ok(Self {
            language: orbit_wire::language::Language::current(),
            gl: g,
            painter,
            ctx: Default::default(),
            images: Default::default(),
        })
    }
    fn update(&mut self, states: [Option<crate::board::Card>; 3]) -> Result<()> {
        use crate::board::{HEIGHT, WIDTH};
        let current = orbit_wire::language::Language::current();
        let changed = current != self.language;
        self.language = current;
        let g = &self.gl;
        for (slot, state) in self.images.iter_mut().zip(states) {
            if !changed && slot.as_ref().map(|img| &img.state) == state.as_ref() {
                continue;
            }
            let Some(state) = state else {
                if let Some(img) = slot.take() {
                    unsafe {
                        g.delete_texture(img.texture);
                        g.delete_framebuffer(img.fb);
                    }
                }
                continue;
            };
            let output = state.paint(&self.ctx);
            let shapes = self.ctx.tessellate(output.shapes, output.pixels_per_point);
            let (fb, texture) = if let Some(img) = slot {
                (img.fb, img.texture)
            } else {
                target(g, WIDTH as i32, HEIGHT as i32, gl::RGBA8)?
            };
            unsafe {
                g.bind_framebuffer(gl::FRAMEBUFFER, Some(fb));
                g.disable(gl::SCISSOR_TEST);
                g.disable(gl::DEPTH_TEST);
                g.viewport(0, 0, WIDTH as i32, HEIGHT as i32);
                g.clear_color(0.06, 0.10, 0.17, 1.);
                g.clear(gl::COLOR_BUFFER_BIT);
            }
            self.painter.paint_and_update_textures(
                [WIDTH, HEIGHT],
                output.pixels_per_point,
                &shapes,
                &output.textures_delta,
            );
            unsafe {
                g.bind_framebuffer(gl::FRAMEBUFFER, None);
            }
            *slot = Some(CardImage { fb, texture, state });
        }
        Ok(())
    }
}
impl Drop for Cards {
    fn drop(&mut self) {
        self.painter.destroy();
        for img in self.images.iter().flatten() {
            unsafe {
                self.gl.delete_texture(img.texture);
                self.gl.delete_framebuffer(img.fb);
            }
        }
    }
}
enum Content<'a> {
    Video(usize, &'a Video),
    Card(usize, gl::Texture),
    Ui,
}
pub struct Renderer {
    cards: Option<Cards>,
    gl: Arc<gl::Context>,
    vao: gl::VertexArray,
    sky: gl::Program,
    panel: gl::Program,
    video: gl::Program,
    stereo: gl::Program,
    pub stereo_warp: [glam::Mat3; 2],
    beam: gl::Program,
    hand: gl::Program,
    handle: gl::Program,
    painter: egui_glow::Painter,
    ui_target: gl::Framebuffer,
    ui_image: gl::Texture,
    previous_ui: Vec<egui::epaint::ClippedShape>,
    previous_scale: f32,
    eye_fb: gl::Framebuffer,
    detail_fb: gl::Framebuffer,
    pub hd_panel: Option<usize>,
    depth: gl::Renderbuffer,
    w: i32,
    h: i32,
    gamma: f32,
    mirror: Mirror,
}
pub struct View {
    pub vp: Mat4,
    pub eye: Vec3,
    pub image: gl::Texture,
    pub left: bool,
    pub seconds: f32,
}
impl Renderer {
    pub fn new(g: Arc<gl::Context>, w: i32, h: i32, format: u32) -> Result<Self> {
        let painter = egui_glow::Painter::new(g.clone(), "", None, false)
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        let sky = program(
            &g,
            include_str!("../../shaders/room.vert"),
            include_str!("../../shaders/room.frag"),
        )?;
        let hand = program(
            &g,
            include_str!("../../shaders/hand.vert"),
            include_str!("../../shaders/hand.frag"),
        )?;
        let beam = program(
            &g,
            include_str!("../../shaders/beam.vert"),
            include_str!("../../shaders/beam.frag"),
        )?;
        let plane = include_str!("../../shaders/plane.vert");
        let frag = include_str!("../../shaders/plane.frag");
        let panel = program(&g, plane, frag)?;
        let handle = program(&g, plane, include_str!("../../shaders/handle.frag"))?;
        let video = program(
            &g,
            plane,
            &frag.replacen("#version 300 es", "#version 300 es\n#define VIDEO", 1),
        )?;
        let stereo_frag = include_str!("../../shaders/stereo.frag");
        let stereo_src = if cfg!(target_os = "android") {
            stereo_frag.replacen("#version 300 es", "#version 300 es\n#define VIDEO", 1)
        } else {
            stereo_frag.to_string()
        };
        let stereo = program(&g, include_str!("../../shaders/stereo.vert"), &stereo_src)?;
        let (ui_target, ui_image) = target(&g, MENU_W, MENU_H, gl::RGBA8)?;
        let mirror = Mirror::new(&g, w, h, format)?;
        let gamma = if format == gl::SRGB8_ALPHA8 { 2.2 } else { 1. };
        unsafe {
            let vao = g.create_vertex_array().map_err(anyhow::Error::msg)?;
            let detail_fb = g.create_framebuffer().map_err(anyhow::Error::msg)?;
            let eye_fb = g.create_framebuffer().map_err(anyhow::Error::msg)?;
            let depth = g.create_renderbuffer().map_err(anyhow::Error::msg)?;
            g.bind_renderbuffer(gl::RENDERBUFFER, Some(depth));
            g.renderbuffer_storage(gl::RENDERBUFFER, gl::DEPTH_COMPONENT24, w, h);
            g.bind_framebuffer(gl::FRAMEBUFFER, Some(eye_fb));
            g.framebuffer_renderbuffer(
                gl::FRAMEBUFFER,
                gl::DEPTH_ATTACHMENT,
                gl::RENDERBUFFER,
                Some(depth),
            );
            g.bind_framebuffer(gl::FRAMEBUFFER, None);
            Ok(Self {
                cards: None,
                gl: g,
                vao,
                sky,
                panel,
                video,
                stereo,
                stereo_warp: [glam::Mat3::IDENTITY; 2],
                beam,
                hand,
                handle,
                painter,
                ui_target,
                ui_image,
                previous_ui: Vec::new(),
                previous_scale: 0.,
                eye_fb,
                detail_fb,
                hd_panel: None,
                depth,
                w,
                h,
                gamma,
                mirror,
            })
        }
    }
    pub fn menu(&mut self, room: &Room, output: egui::FullOutput) -> bool {
        // The laser and projection are still updated every eye. A static
        // toolbar can reuse its FBO, avoiding 1.34M redundant pixels per frame.
        if output.textures_delta.is_empty()
            && self.previous_scale == output.pixels_per_point
            && self.previous_ui == output.shapes
        {
            return false;
        }
        self.previous_scale = output.pixels_per_point;
        self.previous_ui.clone_from(&output.shapes);
        let g = &self.gl;
        let shapes = room.egui.tessellate(output.shapes, output.pixels_per_point);
        unsafe {
            g.bind_framebuffer(gl::FRAMEBUFFER, Some(self.ui_target));
            g.viewport(0, 0, MENU_W, MENU_H);
            g.disable(gl::SCISSOR_TEST);
            g.disable(gl::DEPTH_TEST);
            g.clear_color(0.06, 0.1, 0.17, 1.);
            g.clear(gl::COLOR_BUFFER_BIT);
        }
        self.painter.paint_and_update_textures(
            [MENU_W as u32, MENU_H as u32],
            output.pixels_per_point,
            &shapes,
            &output.textures_delta,
        );
        unsafe { g.bind_framebuffer(gl::FRAMEBUFFER, None) }
        true
    }

    fn draw_plane(&self, room: &Room, view: &View, plane: Plane, content: Content<'_>) {
        let g = &self.gl;
        let fit_card = matches!(content, Content::Card(..)) && !room.practicing();
        let (p, target, image, xf, loaded, id) = match content {
            Content::Card(id, texture) => (
                self.panel,
                gl::TEXTURE_2D,
                texture,
                Mat4::IDENTITY,
                true,
                Some(id),
            ),
            // The off-screen Windows test uses ordinary textures for its
            // synthetic frames. Android decodes into external textures.
            #[cfg(all(test, windows))]
            Content::Video(id, v) => (
                self.panel,
                gl::TEXTURE_2D,
                v.texture,
                v.transform,
                v.visible,
                Some(id),
            ),
            #[cfg(not(all(test, windows)))]
            Content::Video(id, v) => (
                self.video,
                EXTERNAL,
                v.texture,
                v.transform,
                v.visible,
                Some(id),
            ),
            Content::Ui => {
                let xf = if room.ui_plane.is_some_and(|(_, dock)| dock) {
                    let part = DOCK_HEIGHT / UI_HEIGHT;
                    Mat4::from_translation(Vec3::Y * (1. - part))
                        * Mat4::from_scale(Vec3::new(1., part, 1.))
                } else {
                    Mat4::IDENTITY
                };
                (self.panel, gl::TEXTURE_2D, self.ui_image, xf, true, None)
            }
        };
        let cursor = room
            .laser
            .filter(|l| l.target == id && !room.over_handle())
            .map_or([-1., -1.], |l| [l.uv.x, 1. - l.uv.y]);
        unsafe {
            let u = |name| g.get_uniform_location(p, name);
            g.use_program(Some(p));
            g.uniform_matrix_4_f32_slice(
                u("mvp").as_ref(),
                false,
                &(view.vp * plane.model()).to_cols_array(),
            );
            g.uniform_matrix_4_f32_slice(u("transform").as_ref(), false, &xf.to_cols_array());
            g.uniform_2_f32(u("size").as_ref(), plane.size.x, plane.size.y);
            g.uniform_1_f32(u("arc").as_ref(), plane.curve.angle());
            g.uniform_2_f32(u("pointer").as_ref(), cursor[0], cursor[1]);
            let secondary = room
                .other_laser
                .filter(|l| l.target == id)
                .map_or([-1., -1.], |l| [l.uv.x, 1. - l.uv.y]);
            g.uniform_2_f32(u("secondary").as_ref(), secondary[0], secondary[1]);
            g.uniform_1_i32(u("loaded").as_ref(), i32::from(loaded));
            g.uniform_1_i32(
                u("aperture").as_ref(),
                i32::from(id.is_some() && self.hd_panel == id),
            );
            g.uniform_1_i32(u("fit_card").as_ref(), i32::from(fit_card));
            g.uniform_1_f32(u("time").as_ref(), view.seconds);
            g.uniform_1_f32(u("gamma_power").as_ref(), self.gamma);
            g.uniform_1_f32(
                u("gain").as_ref(),
                if id.is_some() && room.menu.is_some() {
                    0.42
                } else {
                    1.
                },
            );
            g.active_texture(gl::TEXTURE0);
            g.bind_texture(target, Some(image));
            g.uniform_1_i32(u("image").as_ref(), 0);
            g.draw_arrays(
                gl::TRIANGLE_STRIP,
                0,
                if plane.curve.angle() > 0. { 194 } else { 4 },
            );
            g.bind_texture(target, None);
        }
    }
    fn draw_handles(&self, room: &Room, id: usize, plane: Plane, v: &View) {
        let g = &self.gl;
        let p = self.handle;
        unsafe {
            let u = |name| g.get_uniform_location(p, name);
            g.use_program(Some(p));
            g.uniform_1_f32(u("gamma_power").as_ref(), self.gamma);
            let mvp = u("mvp");
            let size = u("size");
            let side = u("side");
            let highlight = u("highlight");
            let top = u("top");
            for kind in Handle::ALL {
                let grip = plane.handle(kind);
                g.uniform_matrix_4_f32_slice(
                    mvp.as_ref(),
                    false,
                    &(v.vp * grip.model()).to_cols_array(),
                );
                g.uniform_2_f32(size.as_ref(), grip.size.x, grip.size.y);
                g.uniform_1_f32(side.as_ref(), kind.side());
                g.uniform_1_i32(top.as_ref(), i32::from(kind.top()));
                g.uniform_1_i32(highlight.as_ref(), i32::from(room.highlighted(id, kind)));
                g.draw_arrays(gl::TRIANGLE_STRIP, 0, 4);
            }
        }
    }
    /// Resolve the selected desktop once, at the incoming stream size. The
    /// runtime maps this unfurled image to a quad or cylinder for both eyes.
    /// The matching aperture still writes depth, preserving occlusion, UI,
    /// pointers, and planes that pass in front of this one.
    pub fn detail(
        &mut self,
        room: &Room,
        videos: &[Video],
        id: usize,
        image: gl::Texture,
        size: [i32; 2],
    ) -> Result<()> {
        self.hd_panel = None;
        let mut plane = room.screens[id]
            .ok_or_else(|| anyhow::anyhow!(tr("Hidden screen", "Скрытый экран")))?;
        let original_size = plane.size;
        plane.curve = orbit_space::Curve::Flat;
        plane.pose = orbit_space::Pose::default();
        let view = View {
            vp: Mat4::from_scale(Vec3::new(2. / original_size.x, 2. / original_size.y, 1.)),
            eye: Vec3::ZERO,
            image,
            left: false,
            seconds: 0.,
        };
        let content = if let Some(video) = videos.get(id) {
            Content::Video(id, video)
        } else if let Some(c) = self.cards.as_ref().and_then(|c| c.images[id].as_ref()) {
            Content::Card(id, c.texture)
        } else {
            bail!(tr("Missing desktop texture", "Нет текстуры рабочего стола"))
        };
        let g = &self.gl;
        unsafe {
            g.bind_framebuffer(gl::FRAMEBUFFER, Some(self.detail_fb));
            g.framebuffer_texture_2d(
                gl::FRAMEBUFFER,
                gl::COLOR_ATTACHMENT0,
                gl::TEXTURE_2D,
                Some(image),
                0,
            );
            let complete = g.check_framebuffer_status(gl::FRAMEBUFFER) == gl::FRAMEBUFFER_COMPLETE;
            if complete {
                g.viewport(0, 0, size[0], size[1]);
                g.disable(gl::SCISSOR_TEST);
                g.disable(gl::BLEND);
                g.disable(gl::CULL_FACE);
                g.disable(gl::DEPTH_TEST);
                g.color_mask(true, true, true, true);
                g.clear_color(0., 0., 0., 0.);
                g.clear(gl::COLOR_BUFFER_BIT);
                g.bind_vertex_array(Some(self.vao));
                self.draw_plane(room, &view, plane, content);
                g.bind_vertex_array(None);
                g.use_program(None);
            }
            g.framebuffer_texture_2d(
                gl::FRAMEBUFFER,
                gl::COLOR_ATTACHMENT0,
                gl::TEXTURE_2D,
                None,
                0,
            );
            g.bind_framebuffer(gl::FRAMEBUFFER, None);
            ensure!(
                complete && g.get_error() == gl::NO_ERROR,
                tr("HD layer unavailable", "Слой HD недоступен")
            );
            g.flush();
        }
        self.hd_panel = Some(id);
        Ok(())
    }
    fn draw_stereo(&self, video: &Video, left: bool) {
        let g = &self.gl;
        let p = self.stereo;
        let target = if cfg!(target_os = "android") {
            EXTERNAL
        } else {
            gl::TEXTURE_2D
        };
        unsafe {
            let u = |name| g.get_uniform_location(p, name);
            g.use_program(Some(p));
            g.uniform_matrix_3_f32_slice(
                u("eye_warp").as_ref(),
                false,
                &self.stereo_warp[usize::from(!left)].to_cols_array(),
            );
            g.uniform_1_f32(u("right_eye").as_ref(), if left { 0. } else { 1. });
            g.uniform_2_f32(
                u("half_texel").as_ref(),
                1. / orbit_pcvr::WIDTH as f32,
                0.5 / orbit_pcvr::HEIGHT as f32,
            );
            g.uniform_1_f32(u("gamma_power").as_ref(), self.gamma);
            g.uniform_matrix_4_f32_slice(
                u("transform").as_ref(),
                false,
                &video.transform.to_cols_array(),
            );
            g.active_texture(gl::TEXTURE0);
            g.bind_texture(target, Some(video.texture));
            g.uniform_1_i32(u("image").as_ref(), 0);
            g.draw_arrays(gl::TRIANGLES, 0, 3);
            g.bind_texture(target, None);
        }
    }
    pub fn eye(&mut self, room: &Room, videos: &[Video], v: View) -> Result<()> {
        if v.left {
            let states = std::array::from_fn(|id| room.card(id));
            if states.iter().any(Option::is_some) {
                if self.cards.is_none() {
                    self.cards = Some(Cards::new(self.gl.clone())?);
                }
                if let Some(cards) = &mut self.cards {
                    cards.update(states)?;
                }
            } else {
                self.cards = None;
            }
        }
        let g = &self.gl;
        unsafe {
            g.bind_framebuffer(gl::FRAMEBUFFER, Some(self.eye_fb));
            g.framebuffer_texture_2d(
                gl::FRAMEBUFFER,
                gl::COLOR_ATTACHMENT0,
                gl::TEXTURE_2D,
                Some(v.image),
                0,
            );
            ensure!(
                g.check_framebuffer_status(gl::FRAMEBUFFER) == gl::FRAMEBUFFER_COMPLETE,
                tr(
                    "Incomplete OpenXR framebuffer",
                    "Неполный framebuffer OpenXR"
                )
            );
            g.viewport(0, 0, self.w, self.h);
            g.disable(gl::SCISSOR_TEST);
            g.disable(gl::BLEND);
            g.disable(gl::CULL_FACE);
            g.depth_mask(true);
            g.color_mask(true, true, true, true);
            g.disable(gl::DEPTH_TEST);
            g.clear_depth_f32(1.0);
            g.clear(gl::DEPTH_BUFFER_BIT);
            g.bind_vertex_array(Some(self.vao));
            if room.pcvr_live
                && let Some(video) = videos.first().filter(|v| v.visible)
            {
                self.draw_stereo(video, v.left);
                if room.alignment.active
                    && let Some((panel, _)) = room.ui_plane
                {
                    self.draw_plane(room, &v, panel, Content::Ui);
                }
                if (room.settings.vr_fingers || room.alignment.active)
                    && room.fingers.iter().any(Option::is_some)
                {
                    let p = self.hand;
                    g.use_program(Some(p));
                    let u = |name| g.get_uniform_location(p, name);
                    g.uniform_matrix_4_f32_slice(u("vp").as_ref(), false, &v.vp.to_cols_array());
                    g.uniform_2_f32(u("viewport").as_ref(), self.w as f32, self.h as f32);
                    g.enable(gl::BLEND);
                    g.blend_func_separate(
                        gl::SRC_ALPHA,
                        gl::ONE_MINUS_SRC_ALPHA,
                        gl::ONE,
                        gl::ONE_MINUS_SRC_ALPHA,
                    );
                    for hand in room.fingers.iter().flatten() {
                        let joints = hand.joints.map(|point| point.to_array());
                        g.uniform_3_f32_slice(u("joints[0]").as_ref(), joints.as_flattened());
                        g.uniform_4_f32_slice(u("pinch").as_ref(), &hand.pinch);
                        g.draw_arrays(gl::TRIANGLES, 0, 28 * 6);
                    }
                    g.disable(gl::BLEND);
                }
            } else {
                if room.xr_enabled {
                    // Alpha-clear exposes the system reconstruction underlay. The
                    // PC mirror reads this texture, never the compositor output.
                    g.clear_color(0., 0., 0., 0.);
                    g.clear(gl::COLOR_BUFFER_BIT);
                } else {
                    g.use_program(Some(self.sky));
                    let sky = |name| g.get_uniform_location(self.sky, name);
                    g.uniform_matrix_4_f32_slice(
                        sky("inverseView").as_ref(),
                        false,
                        &v.vp.inverse().to_cols_array(),
                    );
                    g.uniform_3_f32_slice(sky("eye").as_ref(), &v.eye.to_array());
                    g.uniform_1_f32(sky("light").as_ref(), 1.0 - room.settings.dim * 0.88);
                    g.uniform_1_f32(sky("gamma_power").as_ref(), self.gamma);
                    g.draw_arrays(gl::TRIANGLES, 0, 3);
                }
                g.enable(gl::DEPTH_TEST);
                g.depth_func(gl::LESS);
                for (id, plane) in room.screens.iter().enumerate() {
                    let Some(plane) = plane else { continue };
                    let content = if let Some(image) =
                        self.cards.as_ref().and_then(|c| c.images[id].as_ref())
                    {
                        Content::Card(id, image.texture)
                    } else if let Some(video) = videos.get(id) {
                        Content::Video(id, video)
                    } else {
                        continue;
                    };
                    self.draw_plane(room, &v, *plane, content);
                    if room.handles(id) {
                        self.draw_handles(room, id, *plane, &v);
                    }
                }
                // Menus must be retrievable even when the user has dragged a panel
                // very close to their face. Render them in both eyes at the same pose.
                if let Some((menu, _)) = room.ui_plane {
                    g.disable(gl::DEPTH_TEST);
                    self.draw_plane(room, &v, menu, Content::Ui);
                }
                for (passive, laser) in [(true, room.other_laser), (false, room.laser)] {
                    let Some(laser) = laser else { continue };
                    let p = self.beam;
                    let u = |name| g.get_uniform_location(p, name);
                    g.use_program(Some(p));
                    g.uniform_1_i32(u("passive").as_ref(), i32::from(passive));
                    g.enable(gl::BLEND);
                    g.blend_func_separate(
                        gl::SRC_ALPHA,
                        gl::ONE_MINUS_SRC_ALPHA,
                        gl::ONE,
                        gl::ONE_MINUS_SRC_ALPHA,
                    );
                    g.uniform_matrix_4_f32_slice(u("vp").as_ref(), false, &v.vp.to_cols_array());
                    g.uniform_3_f32_slice(u("eye").as_ref(), &v.eye.to_array());
                    g.uniform_3_f32_slice(u("startPoint").as_ref(), &laser.from.to_array());
                    g.uniform_3_f32_slice(u("endPoint").as_ref(), &laser.to.to_array());
                    g.draw_arrays(gl::TRIANGLE_STRIP, 0, 4);
                    g.disable(gl::BLEND);
                }
            }
            g.bind_vertex_array(None);
            g.use_program(None);
            g.invalidate_framebuffer(gl::FRAMEBUFFER, &[gl::DEPTH_ATTACHMENT]);
            if v.left {
                self.mirror.poll(g, &room.net, self.w, self.h, room.casting);
            }
            g.bind_framebuffer(gl::FRAMEBUFFER, Some(self.eye_fb));
            g.framebuffer_texture_2d(
                gl::FRAMEBUFFER,
                gl::COLOR_ATTACHMENT0,
                gl::TEXTURE_2D,
                None,
                0,
            );
            g.bind_framebuffer(gl::FRAMEBUFFER, None);
            g.flush();
        }
        Ok(())
    }
}
impl Drop for Renderer {
    fn drop(&mut self) {
        self.painter.destroy();
        let g = &self.gl;
        unsafe {
            if let Some(f) = self.mirror.fence.take() {
                g.delete_sync(f);
            }
            g.delete_buffer(self.mirror.pbo);
            for fb in [
                self.mirror.target,
                self.eye_fb,
                self.detail_fb,
                self.ui_target,
            ] {
                g.delete_framebuffer(fb);
            }
            g.delete_renderbuffer(self.depth);
            for img in [self.mirror.tex, self.ui_image] {
                g.delete_texture(img);
            }
            for p in [
                self.sky,
                self.beam,
                self.hand,
                self.video,
                self.panel,
                self.handle,
                self.stereo,
            ] {
                g.delete_program(p);
            }
            g.delete_vertex_array(self.vao);
        }
    }
}
