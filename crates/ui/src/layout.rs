//! Geometry and layout metrics shared by `conchy-lock` and `conchy-greet`.
//!
//! Layout is expressed in logical px relative to the region centre, scaled by
//! `scale` into physical pixels at draw time. Both renderers and interactive
//! hit-testing (such as greeter session/layout chips) can read coordinates
//! directly from [`Layout`].

/// Logical width of the repainted centre region.
pub const REGION_W: f32 = 640.0;
/// Logical height of the repainted centre region.
pub const REGION_H: f32 = 560.0;

/// 2D point in pixel coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

/// Axis-aligned rectangle in pixel coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    /// Returns `true` if `(px, py)` falls inside this rectangle (inclusive).
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

/// Centred sub-region in physical pixels on an output surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegionRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Computes the centred physical pixel rectangle to repaint on a surface of size `surface_w x surface_h`.
pub fn region_rect(surface_w: u32, surface_h: u32, scale: u32) -> RegionRect {
    let s = scale.max(1) as f32;
    let width = ((REGION_W * s) as u32).min(surface_w);
    let height = ((REGION_H * s) as u32).min(surface_h);
    RegionRect {
        x: (surface_w - width) / 2,
        y: (surface_h - height) / 2,
        width,
        height,
    }
}

/// Physical-pixel element positions within a layer of dimensions `width x height` at `scale`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub scale: f32,
    pub center: Point,
    pub clock_center: Point,
    pub date_center: Point,
    pub avatar_center: Point,
    pub avatar_radius: f32,
    pub greeting_y: f32,
    pub pill: Rect,
    pub spinner_center: Point,
    pub spinner_radius: f32,
    pub status_center: Point,
    pub meta_center: Point,
}

impl Layout {
    /// Computes layout positions for a layer of physical size `width x height` and scale factor `scale`.
    pub fn compute(width: f32, height: f32, scale: f32) -> Self {
        let s = scale;
        let cx = width / 2.0;
        let cy = height / 2.0;
        let pw = 344.0 * s;
        let ph = 56.0 * s;
        let pill = Rect {
            x: cx - pw / 2.0,
            y: cy + 80.0 * s,
            w: pw,
            h: ph,
        };
        Self {
            scale: s,
            center: Point { x: cx, y: cy },
            clock_center: Point {
                x: cx,
                y: cy - 172.0 * s,
            },
            date_center: Point {
                x: cx,
                y: cy - 92.0 * s,
            },
            avatar_center: Point {
                x: cx,
                y: cy - 12.0 * s,
            },
            avatar_radius: 31.0 * s,
            greeting_y: cy + 46.0 * s,
            pill,
            spinner_center: Point {
                x: pill.x + pill.w - 30.0 * s,
                y: pill.y + pill.h / 2.0,
            },
            spinner_radius: 9.0 * s,
            status_center: Point {
                x: cx,
                y: pill.y + pill.h + 28.0 * s,
            },
            meta_center: Point {
                x: cx,
                y: pill.y + pill.h + 72.0 * s,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn region_rect_centers_and_clamps() {
        let r = region_rect(2880, 1800, 2);
        assert_eq!(r.width, 1280);
        assert_eq!(r.height, 1120);
        assert_eq!(r.x, (2880 - 1280) / 2);
        assert_eq!(r.y, (1800 - 1120) / 2);

        let small = region_rect(400, 300, 2);
        assert_eq!(
            small,
            RegionRect {
                x: 0,
                y: 0,
                width: 400,
                height: 300,
            }
        );
    }

    #[test]
    fn layout_elements_remain_inside_region_bounds() {
        let layout = Layout::compute(REGION_W * 2.0, REGION_H * 2.0, 2.0);
        assert!(layout.pill.x > 0.0);
        assert!(layout.pill.x + layout.pill.w < REGION_W * 2.0);
        assert!(layout.meta_center.y < REGION_H * 2.0);
        assert!(layout
            .pill
            .contains(layout.spinner_center.x, layout.spinner_center.y));
    }
}
