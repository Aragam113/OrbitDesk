//! One texture at the actual video resolution. The system resamples it
//! directly for each eye. Projection depth and alpha still own occlusion.
use super::{Eye, Renderer, Room, Session, Video, xr};
use anyhow::{Context, Result};
use orbit_space::{Curve, Plane};
use orbit_wire::language::tr;
use std::num::NonZeroU32;

pub enum Layer<'a> {
    Flat(xr::CompositionLayerQuad<'a, xr::OpenGlEs>),
    Curved(xr::CompositionLayerCylinderKHR<'a, xr::OpenGlEs>),
}
impl<'a> Layer<'a> {
    pub fn base(&self) -> &xr::CompositionLayerBase<'a, xr::OpenGlEs> {
        match self {
            Self::Flat(l) => l,
            Self::Curved(l) => l,
        }
    }
}
#[derive(PartialEq)]
struct Stamp {
    id: usize,
    texture: std::time::Duration,
    size: glam::Vec2,
    pointer: Option<glam::Vec2>,
    secondary: Option<glam::Vec2>,
}
pub struct Detail {
    last: Option<Stamp>,
    canvas: Option<Eye>,
    cylinders: bool,
    caps: xr::SystemGraphicsProperties,
    format: u32,
}
impl Detail {
    pub fn new(cylinders: bool, caps: xr::SystemGraphicsProperties, format: u32) -> Self {
        Self {
            last: None,
            canvas: None,
            cylinders,
            caps,
            format,
        }
    }
    pub fn reset(&mut self) {
        self.last = None;
        self.canvas = None;
    }
    pub fn prepare(
        &mut self,
        session: &Session,
        room: &Room,
        renderer: &mut Renderer,
        videos: &[Video],
    ) -> Result<Option<Plane>> {
        renderer.hd_panel = None;
        // A cast is a projection readback and must contain all screens.
        if !room.settings.hd_layer
            || room.stream.layer_error
            || room.casting
            || room.practicing()
            || room.menu.is_some()
        {
            if !room.settings.hd_layer || room.manifest.is_none() || room.stream.layer_error {
                self.reset();
            }
            return Ok(None);
        }
        let id = room.focus;
        let Some(plane) = room.screens.get(id).copied().flatten() else {
            return Ok(None);
        };
        if !videos.get(id).is_some_and(|v| v.visible) || room.stream.issues[id].is_some() {
            return Ok(None);
        }
        if plane.curve != Curve::Flat && !self.cylinders {
            return Ok(None);
        }
        let panel = &room
            .manifest
            .as_ref()
            .context(tr("Missing screen", "Нет экрана"))?
            .panels[id];
        let (w, h) = (panel.width as u32, panel.height as u32);
        if w > self.caps.max_swapchain_image_width
            || h > self.caps.max_swapchain_image_height
            || self.caps.max_layer_count < (if room.xr_enabled { 3 } else { 2 })
        {
            return Ok(None);
        }
        if self.canvas.as_ref().is_none_or(|eye| {
            eye.rect.extent.width != w as i32 || eye.rect.extent.height != h as i32
        }) {
            self.reset();
            self.canvas = Some(Eye::new(session, w, h, self.format)?);
            log::info!("HD OpenXR {w}x{h}");
        }
        // The last released OpenXR image remains valid until a new
        // release. Head movement changes the layer pose, not its pixels.
        let stamp = Stamp {
            id,
            texture: videos[id].stamp,
            size: plane.size,
            pointer: room
                .laser
                .filter(|l| l.target == Some(id) && !room.over_handle())
                .map(|l| l.uv),
            secondary: room
                .other_laser
                .filter(|l| l.target == Some(id))
                .map(|l| l.uv),
        };
        if !stamp.texture.is_zero() && self.last.as_ref() == Some(&stamp) {
            renderer.hd_panel = Some(id);
            return Ok(Some(plane));
        }
        let canvas = self.canvas.as_mut().unwrap();
        let index = canvas.handle.acquire_image()? as usize;
        canvas.handle.wait_image(xr::Duration::INFINITE)?;
        let result = NonZeroU32::new(canvas.images[index])
            .context(tr("Missing OpenXR image", "Нет изображения OpenXR"))
            .and_then(|image| {
                renderer.detail(
                    room,
                    videos,
                    id,
                    glow::NativeTexture(image),
                    [w as i32, h as i32],
                )
            });
        canvas.handle.release_image()?;
        result?;
        self.last = Some(stamp);
        Ok(Some(plane))
    }
    pub fn layer<'a>(&'a self, local: &'a xr::Space, p: Plane) -> Option<Layer<'a>> {
        let canvas = self.canvas.as_ref()?;
        let image = xr::SwapchainSubImage::new()
            .swapchain(&canvas.handle)
            .image_array_index(0)
            .image_rect(canvas.rect);
        let (origin, radius) = p.compositor_pose();
        let q = origin.rotation;
        let v = origin.position;
        let pose = xr::Posef {
            orientation: xr::Quaternionf {
                x: q.x,
                y: q.y,
                z: q.z,
                w: q.w,
            },
            position: xr::Vector3f {
                x: v.x,
                y: v.y,
                z: v.z,
            },
        };
        let flags = xr::CompositionLayerFlags::BLEND_TEXTURE_SOURCE_ALPHA;
        if radius > 0. {
            Some(Layer::Curved(
                xr::CompositionLayerCylinderKHR::new()
                    .space(local)
                    .pose(pose)
                    .eye_visibility(xr::EyeVisibility::BOTH)
                    .layer_flags(flags)
                    .radius(radius)
                    .central_angle(p.curve.angle())
                    .aspect_ratio(p.size.x / p.size.y)
                    .sub_image(image),
            ))
        } else {
            Some(Layer::Flat(
                xr::CompositionLayerQuad::new()
                    .space(local)
                    .pose(pose)
                    .eye_visibility(xr::EyeVisibility::BOTH)
                    .layer_flags(flags)
                    .size(xr::Extent2Df {
                        width: p.size.x,
                        height: p.size.y,
                    })
                    .sub_image(image),
            ))
        }
    }
}
