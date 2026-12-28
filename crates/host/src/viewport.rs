//! One letterbox calculation for StretchBlt, FFmpeg and inverse input.
//! Odd dimensions round down to the even coordinates needed by NV12.
use super::Area;
use orbit_wire::Point;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Viewport {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    full_w: i32,
    full_h: i32,
}
impl Viewport {
    pub fn new(area: Area, w: i32, h: i32) -> Self {
        let ratio = (w as f64 / area.width as f64).min(h as f64 / area.height as f64);
        let dim = |n: i32, max: i32| {
            let fit = ((n as f64 * ratio).round() as i32 & !1).clamp(2, max);
            if max - fit <= 2 { max } else { fit }
        };
        let width = dim(area.width, w);
        let height = dim(area.height, h);
        let x = ((w - width) / 2) & !1;
        let y = ((h - height) / 2) & !1;
        Self {
            x,
            y,
            w: width,
            h: height,
            full_w: w,
            full_h: h,
        }
    }
    pub fn padded(self) -> bool {
        self.w != self.full_w || self.h != self.full_h
    }
    pub fn point(self, pt: Point) -> Option<Point> {
        if !self.padded() {
            return Some(pt);
        }
        let (x, y) = pt.pixel(0, 0, self.full_w, self.full_h);
        if !(self.x..self.x + self.w).contains(&x) || !(self.y..self.y + self.h).contains(&y) {
            return None;
        }
        Some(Point::new(
            pt.panel,
            (x - self.x) as f32 / (self.w - 1) as f32,
            (y - self.y) as f32 / (self.h - 1) as f32,
        ))
    }
    pub fn cursor(self, src: Area, left: i32, top: i32) -> Option<(i32, i32)> {
        let x = left - src.left;
        let y = top - src.top;
        if !(0..src.width).contains(&x) || !(0..src.height).contains(&y) {
            return None;
        }
        let map =
            |a: i32, b: i32, n: i32| ((a as f64 * (b - 1) as f64) / (n - 1) as f64).round() as i32;
        Some((
            self.x + map(x, self.w, src.width),
            self.y + map(y, self.h, src.height),
        ))
    }
}
#[derive(Clone, Copy, Default)]
pub(super) enum Route {
    #[default]
    Direct,
    Mapped(Viewport),
    Blocked,
}
impl Route {
    pub fn point(self, p: Point) -> Option<Point> {
        match self {
            Self::Direct => Some(p),
            Self::Mapped(v) => v.point(p),
            Self::Blocked => None,
        }
    }
    pub fn active(self) -> bool {
        !matches!(self, Self::Blocked)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn padded_pixels_never_become_clicks_and_edges_round_trip() {
        for (width, height) in [
            (1600, 900),
            (800, 1100),
            (789, 833),
            (2560, 720),
            (375, 827),
            (1921, 1081),
        ] {
            let a = Area {
                left: -2125,
                top: -87,
                width,
                height,
            };
            let v = Viewport::new(a, 1280, 720);
            assert!(v.x >= 0 && v.y >= 0 && v.w + v.x <= 1280 && v.h + v.y <= 720);
            assert_eq!((v.x | v.y | v.w | v.h) & 1, 0);
            for x in [a.left, a.left + width / 2, a.left + width - 1] {
                for y in [a.top, a.top + height / 2, a.top + height - 1] {
                    let (u, w) = v.cursor(a, x, y).unwrap();
                    let p = v
                        .point(Point::new(1, u as f32 / 1279., w as f32 / 719.))
                        .unwrap();
                    let (xx, yy) = p.pixel(a.left, a.top, width, height);
                    assert!(
                        xx.abs_diff(x) <= 2 && yy.abs_diff(y) <= 2,
                        "{v:?} {x} {y} {xx} {yy}"
                    );
                }
            }
            if v.x > 0 {
                assert!(v.point(Point::new(0, 0., 0.5)).is_none());
            }
            if v.y > 0 {
                assert!(v.point(Point::new(0, 0.5, 0.)).is_none());
            }
            assert!(v.cursor(a, a.left - 1, a.top).is_none());
        }
    }
    #[test]
    fn blocked_route_cannot_click() {
        let p = Point::new(0, 0.5, 0.5);
        assert!(Route::Blocked.point(p).is_none());
        assert_eq!(Route::Direct.point(p), Some(p));
    }
}
