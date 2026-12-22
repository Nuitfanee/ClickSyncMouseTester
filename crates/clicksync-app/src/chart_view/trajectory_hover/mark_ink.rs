use super::clip_step;
use gpui::{Bounds, Pixels, Point};
use std::collections::HashSet;

type ScreenPixel = [i32; 2];

/// Per-paint scratch for projected geometry. Keys are physical pixels, but the
/// painter receives the original subpixel coordinates, never snapped positions.
pub(super) struct Ink {
    plot: Bounds<Pixels>,
    scale: f32,
    strokes: HashSet<[ScreenPixel; 2]>,
    centers: HashSet<ScreenPixel>,
}

impl Ink {
    pub(super) fn new(plot: Bounds<Pixels>, scale: f32) -> Self {
        Self {
            plot,
            scale,
            strokes: HashSet::new(),
            centers: HashSet::new(),
        }
    }

    fn pixel(&self, point: Point<Pixels>) -> ScreenPixel {
        [point.x, point.y].map(|value| (f32::from(value) * self.scale).floor() as i32)
    }

    pub(super) fn step(
        &mut self,
        from: Point<Pixels>,
        to: Point<Pixels>,
    ) -> Option<(Point<Pixels>, Point<Pixels>)> {
        let clipped = clip_step(from, to, self.plot)?;
        let (a, b) = (self.pixel(clipped.0), self.pixel(clipped.1));
        // A reversed movement shares the visible stroke but has its own numbered endpoint.
        self.strokes.insert([a.min(b), a.max(b)]).then_some(clipped)
    }

    pub(super) fn endpoint(&mut self, at: Point<Pixels>) -> bool {
        self.plot.contains(&at) && self.centers.insert(self.pixel(at))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, px, size};

    fn at(x: f32, y: f32) -> Point<Pixels> {
        point(px(x), px(y))
    }

    #[test]
    fn mark_ink_keeps_crossings_and_coincident_endpoints_selectable() {
        let plot = Bounds::new(at(10.0, 20.0), size(px(90.0), px(80.0)));
        let mut ink = Ink::new(plot, 1.25);
        let a = at(30.0, 35.0);
        let b = at(80.0, 75.0);
        assert_eq!(ink.step(a, b), Some((a, b)));
        assert_eq!(ink.step(b, a), None);
        assert_eq!(ink.step(a, b), None);
        assert!(ink.endpoint(b) && ink.endpoint(a));
        let c = at(20.0, 85.0);
        assert_eq!(ink.step(c, b), Some((c, b)), "same endpoint, different line");
        assert!(!ink.endpoint(b));
        let point = at(70.0, 25.0);
        assert_eq!(ink.step(point, point), None);
        assert!(ink.endpoint(point));
        let cross = (at(10.0, 50.0), at(100.0, 50.0));
        assert_eq!(ink.step(at(-100.0, 50.0), at(200.0, 50.0)), Some(cross));
        assert_eq!(ink.step(at(160.0, 50.0), at(-300.0, 50.0)), None);
        assert!(ink.step(at(50.0, -20.0), at(50.0, 175.0)).is_some());
        assert_eq!(ink.step(at(-30.0, 12.0), at(-15.0, 12.0)), None);
    }

    #[test]
    fn mark_ink_uses_both_physical_pixel_endpoints_without_snapping_or_a_count_cap() {
        let plot = Bounds::new(at(0.0, 0.0), size(px(640.0), px(1080.0)));
        let mut ink = Ink::new(plot, 2.0);
        let (a, b) = (at(12.1, 20.1), at(600.1, 200.1));
        assert_eq!(ink.step(a, b), Some((a, b)), "subpixel positions are retained");
        assert_eq!(ink.step(at(12.4, 20.4), at(600.4, 200.4)), None);
        let next_start = at(12.6, 20.1);
        let next_end = at(600.1, 200.6);
        assert_eq!(ink.step(next_start, b), Some((next_start, b)));
        assert_eq!(ink.step(a, next_end), Some((a, next_end)));
        for row in 0..1500 {
            let y = row as f32 * 0.5;
            assert!(ink.step(at(2.0, y), at(500.0, y)).is_some());
            assert!(ink.endpoint(at(500.0, y)));
        }
        assert!(ink.endpoint(b) && ink.endpoint(next_end));
        assert!(!ink.endpoint(at(600.4, 200.4)));
    }
}
