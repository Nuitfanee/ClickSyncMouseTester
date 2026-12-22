use super::{LINKED_POINT_RADIUS, shift_view};
use clicksync_chart::{Coordinate, Point, gpu::Viewport};

#[derive(Clone, Copy, PartialEq)]
struct ValueAxis {
    origin: Coordinate,
    height: f64,
}

impl From<Viewport> for ValueAxis {
    fn from(view: Viewport) -> Self {
        Self {
            origin: view.origin.y,
            height: view.height,
        }
    }
}

impl ValueAxis {
    /// Fit both marker centers and keep the opposite edge when only one side needs more room.
    fn include(self, low: f64, high: f64, radius: f64) -> Self {
        if low >= self.height * radius && high <= self.height * (1.0 - radius) {
            return self;
        }
        let margin = (2.0 * radius).min(0.25).max(radius);
        let span = self
            .height
            .max((self.height - low) / (1.0 - margin))
            .max(high / (1.0 - margin))
            .max((high - low) / (1.0 - 2.0 * margin));
        let offset = (low - span * margin).min(0.0);
        let offset = match self.origin {
            Coordinate::Integer(value) if value.unsigned_abs() >= (1_u64 << 52) => offset.floor(),
            _ => offset,
        };
        let origin = shift_view(self.origin, offset);
        let height = self.height.max(high + span * margin) - origin.relative_to(self.origin);
        if height.is_finite() {
            Self { origin, height }
        } else {
            self
        }
    }
}

#[derive(Default)]
pub(super) struct LinkedValues {
    displayed: Option<ValueAxis>,
    // Includes the base axis when the most recent report fits the original range.
    pending: Option<ValueAxis>,
}

impl LinkedValues {
    pub(super) fn active(&self) -> bool {
        self.displayed.is_some()
    }

    pub(super) fn viewport(&self, mut base: Viewport) -> Viewport {
        if let Some(axis) = self.displayed {
            base.origin.y = axis.origin;
            base.height = axis.height;
        }
        base
    }

    pub(super) fn reveal(&mut self, base: Viewport, pixels: f64, points: &[Point]) -> bool {
        let base = ValueAxis::from(base);
        let mut values = points
            .iter()
            .map(|p| p.y.relative_to(base.origin))
            .filter(|y| y.is_finite());
        let Some(first) = values.next() else {
            return self.clear();
        };
        if pixels <= f64::from(2.0 * LINKED_POINT_RADIUS) {
            self.pending = None;
            return false;
        }
        let (low, high) = values.fold((first, first), |(lo, hi), y| (lo.min(y), hi.max(y)));
        let radius = f64::from(LINKED_POINT_RADIUS) / pixels;
        let target = base.include(low, high, radius);
        let current = self.displayed.unwrap_or(base);
        let shown = if current == base || target == base {
            // A large preceding outlier can squeeze an ordinary point against the opposite edge.
            // Restore its already safe base immediately instead of expanding past the old outlier.
            let offset = current.origin.relative_to(base.origin);
            let fits_current = low - offset >= current.height * radius
                && high - offset <= current.height * (1.0 - radius);
            if fits_current { current } else { target }
        } else {
            let offset = current.origin.relative_to(base.origin);
            current.include(low - offset, high - offset, radius)
        };
        self.displayed = (shown != base).then_some(shown);

        // A few pixels of surplus are preferable to rescaling for neighboring reports.
        // Always restore the exact base once the whole current marker fits there.
        let trim_low = target.origin.relative_to(shown.origin);
        let trim_high = (shown.height - target.height) - trim_low;
        let anchored_high = target.height == base.height - target.origin.relative_to(base.origin);
        let roundoff = 4.0 * f64::EPSILON * shown.height;
        let drops_side = (target.origin == base.origin && trim_low > roundoff)
            || (anchored_high && trim_high > roundoff);
        self.pending = (target != shown
            && (target == base || drops_side || trim_low.max(trim_high) > radius * shown.height))
            .then_some(target);
        shown != current
    }

    pub(super) fn pending(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn cancel_settle(&mut self) {
        self.pending = None;
    }

    pub(super) fn settle(&mut self, base: Viewport) -> bool {
        let Some(target) = self.pending.take() else {
            return false;
        };
        let next = (target != ValueAxis::from(base)).then_some(target);
        let changed = self.displayed != next;
        self.displayed = next;
        changed
    }

    pub(super) fn clear(&mut self) -> bool {
        self.pending = None;
        self.displayed.take().is_some()
    }

    pub(super) fn inherit(&mut self, primary: &Self) {
        self.displayed = primary.displayed;
        self.pending = None;
    }
}
