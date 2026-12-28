//! Test-only rasterizer for previewing the real egui meshes without a window or headset.
//! All fixtures are synthetic. Setting ORBIT_PREVIEW_DIR opts into writing PNG files.
use egui::{
    Color32, Context, FullOutput, TextureId,
    epaint::{Primitive, Vertex},
};
use std::{collections::HashMap, fs::File, io::BufWriter, path::PathBuf};

#[derive(Default)]
pub struct Preview {
    atlas: HashMap<TextureId, ([usize; 2], Vec<Color32>)>,
}
impl Preview {
    pub fn draw(&mut self, ctx: &Context, out: FullOutput, size: [usize; 2], name: Option<&str>) {
        let Some(dir) = std::env::var_os("ORBIT_PREVIEW_DIR").map(PathBuf::from) else {
            return;
        };
        for (id, delta) in out.textures_delta.set {
            let egui::ImageData::Color(c) = delta.image;
            if let Some([x, y]) = delta.pos {
                let ([w, _], data) = self.atlas.get_mut(&id).unwrap();
                for (i, row) in c.pixels.chunks_exact(c.width()).enumerate() {
                    let at = x + (y + i) * *w;
                    data[at..at + row.len()].copy_from_slice(row);
                }
            } else {
                self.atlas.insert(id, (c.size, c.pixels.clone()));
            }
        }
        if let Some(name) = name {
            let mut rgb = vec![0u8; size[0] * size[1] * 3];
            let scale = out.pixels_per_point;
            for batch in ctx.tessellate(out.shapes, scale) {
                let Primitive::Mesh(m) = batch.primitive else {
                    continue;
                };
                let tex = &self.atlas[&m.texture_id];
                let clip = batch.clip_rect * scale;
                for tri in m.indices.as_chunks::<3>().0 {
                    let [a, b, c] = [tri[0], tri[1], tri[2]].map(|i| m.vertices[i as usize]);
                    triangle(&mut rgb, size, tex, [a, b, c], clip, scale);
                }
            }
            std::fs::create_dir_all(&dir).unwrap();
            let file = BufWriter::new(File::create(dir.join(format!("{name}.png"))).unwrap());
            let mut png = png::Encoder::new(file, size[0] as u32, size[1] as u32);
            png.set_color(png::ColorType::Rgb);
            png.set_depth(png::BitDepth::Eight);
            png.write_header().unwrap().write_image_data(&rgb).unwrap();
        }
        for id in out.textures_delta.free {
            self.atlas.remove(&id);
        }
    }
}
fn triangle(
    rgb: &mut [u8],
    [w, h]: [usize; 2],
    tex: &([usize; 2], Vec<Color32>),
    vertices: [Vertex; 3],
    clip: egui::Rect,
    scale: f32,
) {
    let [a, b, c] = vertices.map(|v| v.pos * scale);
    let bounds = egui::Rect::from_points(&[a, b, c]).intersect(clip);
    let cross = |v: egui::Vec2, u: egui::Vec2| v.x * u.y - v.y * u.x;
    let det = cross(b - a, c - a);
    if det.abs() < 1e-6 {
        return;
    }
    let [tw, th] = tex.0;
    for y in bounds.top().max(0.).floor() as usize..(bounds.bottom().ceil() as usize).min(h) {
        for x in bounds.left().max(0.).floor() as usize..(bounds.right().ceil() as usize).min(w) {
            let p = egui::pos2(x as f32 + 0.5001, y as f32 + 0.5002);
            let u = cross(p - a, c - a) / det;
            let v = cross(b - a, p - a) / det;
            let f = 1. - u - v;
            if u < 0. || v < 0. || f < 0. {
                continue;
            }
            let [va, vb, vc] = vertices;
            let uv = va.uv.to_vec2() * f + vb.uv.to_vec2() * u + vc.uv.to_vec2() * v;
            let tx = ((uv.x * tw as f32) as usize).min(tw - 1);
            let ty = ((uv.y * th as f32) as usize).min(th - 1);
            let sample = tex.1[ty * tw + tx].to_array();
            let col = |i: usize| {
                (va.color[i] as f32 * f + vb.color[i] as f32 * u + vc.color[i] as f32 * v)
                    * sample[i] as f32
                    / 255.
            };
            let inv = 1. - col(3) / 255.;
            for (i, channel) in rgb[(y * w + x) * 3..][..3].iter_mut().enumerate() {
                *channel = (col(i) + f32::from(*channel) * inv).round() as u8;
            }
        }
    }
}
