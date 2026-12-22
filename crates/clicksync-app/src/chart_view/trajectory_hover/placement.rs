//! Place the report card in window coordinates while keeping the inspected geometry readable.
use super::clip_step;
use gpui::{Bounds, Pixels, Point, Size, point, px};

type Rect = Bounds<Pixels>;
type Position = Point<Pixels>;

const GAP: f32 = 15.0;
const POINT_CLEARANCE: f32 = 10.0;
const STEP_CLEARANCE: f32 = 4.0;
const REPORT_CLEARANCE: f32 = 3.0;
const TRAJECTORY_REACH: f32 = 32.0;

#[derive(Clone, Copy, Default)]
pub(super) struct CardPlacement {
    side: Option<Side>,
    width: Pixels,
    trajectory: Option<TrajectoryAnchor>,
}

#[derive(Clone, Copy)]
struct TrajectoryAnchor {
    origin: Position,
    last_hit: Position,
    resting_hit: Position,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Near { right: bool, below: bool },
    Left,
    Right,
    Above,
    Below,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Region {
    CurrentDock,
    Source,
    Dock,
    Workspace,
}

impl CardPlacement {
    pub(super) fn locate(
        &mut self,
        visible_plot: Rect,
        pane: Rect,
        workspace: Rect,
        projected: Position,
        previous: Option<Position>,
        extent: Size<Pixels>,
    ) -> Option<Rect> {
        let pane = pane.intersect(&workspace);
        self.trajectory = None;
        let extent = self.readable_extent(pane, extent);
        let visible = visible_plot.contains(&projected);
        let hit = point(
            projected.x.clamp(visible_plot.left(), visible_plot.right()),
            projected.y.clamp(visible_plot.top(), visible_plot.bottom()),
        );
        let previous = previous
            .filter(|_| visible)
            .and_then(|p| clip_step(p, hit, visible_plot))
            .map(|(p, _)| p);
        let mut search = Search {
            hit,
            visible,
            previous,
            extent,
            remembered: self.side,
            best: None,
        };
        search.near(visible_plot, Region::Source, false);
        if pane != visible_plot {
            search.near(pane, Region::Source, true);
        }
        if pane != workspace {
            search.docked(pane, workspace);
            search.near(workspace, Region::Workspace, false);
        }
        let (_, side, bounds) = search.best?;
        self.side = Some(side);
        self.width = extent.width;
        Some(bounds)
    }

    fn readable_extent(&self, pane: Rect, mut extent: Size<Pixels>) -> Size<Pixels> {
        // Keep the longer tabular readout while browsing nearby reports.
        if self.width <= pane.size.width
            && (extent.width..=extent.width + px(24.0)).contains(&self.width)
        {
            extent.width = self.width;
        }
        extent
    }

    pub(super) fn locate_trajectory(
        &mut self,
        visible_plot: Rect,
        pane: Rect,
        workspace: Rect,
        hit: Position,
        previous: Option<Position>,
        extent: Size<Pixels>,
        follow_point: bool,
        count_reports: impl FnMut(Rect, usize) -> usize,
    ) -> Option<Rect> {
        let source = pane.intersect(&workspace);
        let extent = self.readable_extent(source, extent);
        if !visible_plot.contains(&hit) {
            return self.locate(visible_plot, pane, workspace, hit, previous, extent);
        }
        let fits = |r: Rect| r.size.width >= extent.width && r.size.height >= extent.height;
        let step = previous.and_then(|p| clip_step(p, hit, visible_plot).map(|(p, _)| p));
        let right = step.is_none_or(|p| p.x <= hit.x);
        let below = step.is_some_and(|p| p.y < hit.y);
        let initial_offset = point(
            if right {
                px(GAP)
            } else {
                -extent.width - px(GAP)
            },
            if below {
                px(GAP)
            } else {
                -extent.height - px(GAP)
            },
        );
        let mut choice = TrajectorySearch::new(visible_plot, hit, step, count_reports);
        choice.reference = hit + initial_offset;
        let mut retained = None;
        let mut fresh = true;
        if let Some(last) = self.trajectory {
            // Hover absorbs small pointer movements. A lock follows the report exactly.
            let spill = |d: Pixels| d - d.clamp(-px(6.0), px(6.0));
            let drift = hit - last.resting_hit;
            let shift = if follow_point {
                hit - last.last_hit
            } else {
                point(spill(drift.x), spill(drift.y))
            };
            let resting_hit = if follow_point {
                hit
            } else {
                last.resting_hit + shift
            };
            let old = Rect::new(last.origin, extent);
            // Preserve a layout in the axis gutter or across the pane when the point is pressed.
            if let Some(frame) = [visible_plot, source, workspace]
                .into_iter()
                .find(|frame| fits(*frame) && old.is_contained_within(frame))
                .or_else(|| fits(workspace).then_some(workspace))
            {
                fresh = false;
                let bounds = fitted(frame, last.origin + shift, extent);
                retained = Some((bounds, resting_hit));
                choice.reference = bounds.origin;
                choice.consider(bounds, !bounds.is_contained_within(&source), true);
                let translated = fitted(frame, last.origin + (hit - last.last_hit), extent);
                if !choice.settled_in_source() {
                    choice.consider(translated, !translated.is_contained_within(&source), false);
                }
            }
        }
        // All proposals share the same 15 DIP ring. A larger frame supplies a nearby
        // position only when the smaller plot cannot display the step and card together.
        for (frame, local) in [(visible_plot, true), (source, true), (workspace, false)] {
            if fresh && fits(frame) {
                fresh = false;
                let first = fitted(frame, hit + initial_offset, extent);
                choice.consider(first, !first.is_contained_within(&source), false);
            }
            if choice.best.as_ref().is_some_and(|(rank, _)| {
                rank.step == px(0.0) && !rank.outside && (rank.report_cost == 0 || !local)
            }) {
                break;
            }
            if fits(frame) {
                choice.around(frame, source, extent);
            }
        }
        let (_, bounds) = choice.best?;
        let resting_hit = retained
            .filter(|(r, _)| *r == bounds)
            .map_or(hit, |(_, p)| p);
        Some(self.remember(bounds, hit, resting_hit))
    }

    fn remember(&mut self, bounds: Rect, hit: Position, resting_hit: Position) -> Rect {
        self.side = Some(Side::Near {
            right: bounds.center().x >= hit.x,
            below: bounds.center().y >= hit.y,
        });
        self.width = bounds.size.width;
        self.trajectory = Some(TrajectoryAnchor {
            origin: bounds.origin,
            last_hit: hit,
            resting_hit,
        });
        bounds
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct TrajectoryRank {
    step: Pixels,
    outside: bool,
    report_cost: usize,
    travel: Pixels,
}

struct TrajectorySearch<F> {
    plot: Rect,
    hit: Position,
    previous: Option<Position>,
    count: F,
    reference: Position,
    best: Option<(TrajectoryRank, Rect)>,
    // At most two remembered positions plus 8 each in the plot, pane and workspace.
    seen: [Position; 26],
    seen_count: usize,
}

impl<F: FnMut(Rect, usize) -> usize> TrajectorySearch<F> {
    fn new(plot: Rect, hit: Position, previous: Option<Position>, count: F) -> Self {
        Self {
            plot,
            hit,
            previous,
            count,
            reference: hit,
            best: None,
            seen: [Position::default(); 26],
            seen_count: 0,
        }
    }

    fn settled_in_source(&self) -> bool {
        self.best
            .as_ref()
            .is_some_and(|(rank, _)| rank.step == px(0.0) && !rank.outside && rank.report_cost == 0)
    }

    fn around(&mut self, frame: Rect, source: Rect, extent: Size<Pixels>) {
        let left = self.hit.x - extent.width - px(GAP);
        let right = self.hit.x + px(GAP);
        let top = self.hit.y - extent.height - px(GAP);
        let bottom = self.hit.y + px(GAP);
        for k in 0..2 {
            let t = k as f32 * 0.5;
            let x = (right - left) * t;
            let y = (bottom - top) * t;
            for origin in [
                point(left + x, top),
                point(right, top + y),
                point(right - x, bottom),
                point(left, bottom - y),
            ] {
                let bounds = fitted(frame, origin, extent);
                self.consider(bounds, !bounds.is_contained_within(&source), false);
            }
        }
    }

    fn consider(&mut self, bounds: Rect, outside: bool, retained: bool) {
        let clearance = distance(self.hit, bounds);
        if clearance > px(TRAJECTORY_REACH)
            || bounds.dilate(px(POINT_CLEARANCE)).contains(&self.hit)
            || self.seen[..self.seen_count].contains(&bounds.origin)
        {
            return;
        }
        self.seen[self.seen_count] = bounds.origin;
        self.seen_count += 1;
        let step = covered_step(self.previous, self.hit, bounds);
        let mut limit = usize::MAX;
        if let Some((best, _)) = &self.best {
            if (step, outside) > (best.step, best.outside) {
                return;
            }
            if (step, outside) == (best.step, best.outside) {
                limit = best.report_cost.saturating_add(1);
            }
        }
        let ink = bounds.dilate(px(REPORT_CLEARANCE)).intersect(&self.plot);
        let reports = if ink.is_empty() {
            0
        } else {
            (self.count)(ink, limit)
        };
        if reports == limit && limit != usize::MAX {
            return;
        }
        // A fresh card compares counts directly. Moving an already readable one
        // costs a few reports in a sparse area and proportionally more in a crowd.
        let tolerance = if retained { 3 + reports / 7 } else { 0 };
        let motion =
            (bounds.left() - self.reference.x).abs() + (bounds.top() - self.reference.y).abs();
        let rank = TrajectoryRank {
            step,
            outside,
            report_cost: reports.saturating_sub(tolerance),
            travel: clearance + motion * 0.2,
        };
        if self.best.as_ref().is_none_or(|(best, _)| rank < *best) {
            self.best = Some((rank, bounds));
        }
    }
}

fn distance(p: Position, bounds: Rect) -> Pixels {
    let dx = p.x - p.x.clamp(bounds.left(), bounds.right());
    let dy = p.y - p.y.clamp(bounds.top(), bounds.bottom());
    px(f32::from(dx).hypot(f32::from(dy)))
}

fn covered_step(previous: Option<Position>, hit: Position, bounds: Rect) -> Pixels {
    previous
        .and_then(|p| clip_step(p, hit, bounds.dilate(px(STEP_CLEARANCE))))
        .map_or(px(0.0), |(a, b)| (b.x - a.x).abs() + (b.y - a.y).abs())
}

// The point clearance is mandatory. Among remaining candidates, compare in field order.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Rank {
    covered_step: Pixels,
    region: Region,
    changed_side: bool,
    in_gutter: bool,
    correction: Pixels,
    preference: usize,
}

struct Search {
    hit: Position,
    visible: bool,
    previous: Option<Position>,
    extent: Size<Pixels>,
    remembered: Option<Side>,
    best: Option<(Rank, Side, Rect)>,
}

impl Search {
    fn near(&mut self, frame: Rect, region: Region, in_gutter: bool) {
        if self.extent.width > frame.size.width || self.extent.height > frame.size.height {
            return;
        }
        let p = self.hit;
        let (right, below) = match self.remembered {
            Some(Side::Near { right, below }) => (right, below),
            _ => (
                self.previous.is_none_or(|prev| prev.x <= p.x),
                self.previous.is_some_and(|prev| prev.y < p.y),
            ),
        };
        let quadrants = [
            (right, below),
            (right, !below),
            (!right, below),
            (!right, !below),
        ];
        for (preference, (right, below)) in quadrants.into_iter().enumerate() {
            let corner = |at: Position| {
                let x = if right {
                    at.x + px(GAP)
                } else {
                    at.x - px(GAP) - self.extent.width
                };
                let y = if below {
                    at.y + px(GAP)
                } else {
                    at.y - px(GAP) - self.extent.height
                };
                point(x, y)
            };
            let nominal = corner(p);
            let side = Side::Near { right, below };
            let mut origins = [nominal; 3];
            if let Some(prev) = self.previous {
                // Slide past the visible end of a long step along just one axis.
                let end = corner(prev);
                origins[1].x = if right {
                    nominal.x.max(end.x)
                } else {
                    nominal.x.min(end.x)
                };
                origins[2].y = if below {
                    nominal.y.max(end.y)
                } else {
                    nominal.y.min(end.y)
                };
            }
            for (i, origin) in origins.into_iter().enumerate() {
                if i > 0 && origin == nominal {
                    continue;
                }
                let bounds = fitted(frame, origin, self.extent);
                self.consider(bounds, side, region, in_gutter, nominal, preference);
            }
        }
    }

    fn docked(&mut self, pane: Rect, workspace: Rect) {
        let extent = self.extent;
        if extent.width > workspace.size.width || extent.height > workspace.size.height {
            return;
        }
        // A compact monitor cannot fit the card clear of a central report. Once it needs
        // a dock, follow the adjacent pane edge throughout that inspection.
        let compact = pane.size.width * 0.5 <= extent.width + px(POINT_CLEARANCE + 4.0)
            && pane.size.height * 0.5 <= extent.height + px(POINT_CLEARANCE + 4.0);
        let x = self.hit.x - extent.width * 0.5;
        let y = self.hit.y - extent.height * 0.5;
        for (preference, (side, origin)) in [
            (Side::Left, point(pane.left() - extent.width - px(GAP), y)),
            (Side::Right, point(pane.right() + px(GAP), y)),
            (Side::Above, point(x, pane.top() - extent.height - px(GAP))),
            (Side::Below, point(x, pane.bottom() + px(GAP))),
        ]
        .into_iter()
        .enumerate()
        {
            let bounds = fitted(workspace, origin, extent);
            if bounds.intersects(&pane) {
                continue;
            }
            let region = if compact && self.remembered == Some(side) {
                Region::CurrentDock
            } else {
                Region::Dock
            };
            // Sliding vertically along a sidebar dock is expected at the window edge.
            self.consider(bounds, side, region, false, bounds.origin, preference);
        }
    }

    fn consider(
        &mut self,
        bounds: Rect,
        side: Side,
        region: Region,
        in_gutter: bool,
        nominal: Position,
        preference: usize,
    ) {
        if self.visible && bounds.dilate(px(POINT_CLEARANCE)).contains(&self.hit) {
            return;
        }
        let rank = Rank {
            covered_step: covered_step(self.previous, self.hit, bounds),
            region,
            changed_side: self.remembered.is_some_and(|old| old != side),
            in_gutter,
            correction: (bounds.left() - nominal.x).abs() + (bounds.top() - nominal.y).abs(),
            preference,
        };
        if self.best.as_ref().is_none_or(|(best, _, _)| rank < *best) {
            self.best = Some((rank, side, bounds));
        }
    }
}

fn fitted(frame: Rect, origin: Position, extent: Size<Pixels>) -> Rect {
    let fit = |at: Pixels, start: Pixels, room: Pixels| {
        if room <= px(8.0) {
            // With less than two 4-DIP margins there is only one usable position.
            start + room * 0.5
        } else {
            // Form the ordered offsets before adding the fractional window origin.
            at.clamp(start + px(4.0), start + (room - px(4.0)))
        }
    };
    Rect::new(
        point(
            fit(origin.x, frame.left(), frame.size.width - extent.width),
            fit(origin.y, frame.top(), frame.size.height - extent.height),
        ),
        extent,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::size;

    fn screen(x: f32, y: f32) -> Position {
        point(px(x), px(y))
    }

    #[test]
    fn fitted_centers_the_card_when_fractional_dpi_leaves_only_its_margins() {
        // Locked #124 in the second auxiliary plot at native 125% DPI.
        let frame = Rect::new(screen(30.4, 443.19998), size(px(320.0), px(159.19998)));
        let extent = size(px(216.0), px(151.2));
        let low = fitted(frame, screen(-100.0, -100.0), extent);
        let high = fitted(frame, screen(1000.0, 1000.0), extent);
        assert_eq!(low.top(), frame.top() + (frame.size.height - extent.height) * 0.5);
        assert_eq!(low.top(), high.top());
        assert_eq!(low.left(), frame.left() + px(4.0));
        assert_eq!(high.left(), frame.left() + px(100.0));
        assert!(low.is_contained_within(&frame) && high.is_contained_within(&frame));
    }

    #[test]
    fn fitted_centers_when_margins_meet_or_the_card_is_taller_than_its_frame() {
        for top in [0.1, 73.2, 443.19998] {
            for room in [-1.0, 0.0, 3.99999, 7.999985, 8.0] {
                let frame = Rect::new(screen(10.2, top), size(px(100.0), px(100.0)));
                let extent = size(px(40.0), px(100.0 - room));
                let fitted = fitted(frame, screen(-100.0, -100.0), extent);
                let actual_room = frame.size.height - extent.height;
                assert_eq!(fitted.top(), frame.top() + actual_room * 0.5);
            }
        }
    }

    #[test]
    fn a_crossing_beneath_the_old_card_uses_the_clear_space_between_its_branches() {
        let plot = Rect::new(screen(0.0, 0.0), size(px(900.0), px(600.0)));
        let hit = screen(450.0, 300.0);
        let previous = Some(hit - screen(3.0, 0.3));
        let extent = size(px(180.0), px(118.0));
        let mut placement = CardPlacement::default();
        let initial = placement
            .locate_trajectory(plot, plot, plot, hit, previous, extent, false, |_, _| 0)
            .unwrap();
        let reports: Vec<_> = (-210..=210)
            .step_by(3)
            .flat_map(|n| {
                let x = n as f32;
                [hit + screen(x, 0.1 * x), hit + screen(x, -0.1 * x)]
            })
            .collect();
        let count = |r: Rect, limit| reports.iter().filter(|p| r.contains(p)).take(limit).count();
        assert!(count(initial.dilate(px(REPORT_CLEARANCE)), usize::MAX) > 15);
        let clear = placement
            .locate_trajectory(plot, plot, plot, hit, previous, extent, false, count)
            .unwrap();
        assert_eq!(count(clear.dilate(px(REPORT_CLEARANCE)), usize::MAX), 0);
        assert_eq!(covered_step(previous, hit, clear), px(0.0));
        assert!(clear.is_contained_within(&plot));
        assert!(clear.left() < hit.x && clear.right() > hit.x);
        assert!(distance(hit, clear) <= px(22.0));
    }

    #[test]
    fn hover_stays_in_the_clear_patch_and_a_locked_report_translates_it() {
        let plot = Rect::new(screen(10.0, 20.0), size(px(800.0), px(480.0)));
        let extent = size(px(210.0), px(156.0));
        let mut placement = CardPlacement::default();
        let mut locate = |hit, follow| {
            let mut queries = 0;
            let bounds = placement
                .locate_trajectory(
                    plot,
                    plot,
                    plot,
                    hit,
                    Some(hit - screen(5.0, 2.0)),
                    extent,
                    follow,
                    |_, _| {
                        queries += 1;
                        0
                    },
                )
                .unwrap();
            assert_eq!(queries, 1);
            bounds
        };
        let hit = screen(300.0, 240.0);
        let hovered = locate(hit, false);
        let next = hit - screen(5.0, 3.0);
        assert_eq!(locate(next, false), hovered);
        assert_eq!(locate(next, true), hovered);
        let pan = screen(28.0, 16.0);
        assert_eq!(locate(next + pan, true).origin, hovered.origin + pan);

        let pane = plot.dilate(px(36.0));
        let in_gutter = Rect::new(screen(-4.0, 128.0), extent);
        let hit = screen(225.0, 240.0);
        placement.remember(in_gutter, hit, hit);
        assert_eq!(
            placement.locate_trajectory(plot, pane, pane, hit, None, extent, true, |_, _| 0),
            Some(in_gutter)
        );
    }

    #[test]
    fn dense_trajectory_uses_a_nearby_occupied_space_instead_of_an_empty_window_edge() {
        let plot = Rect::new(screen(0.0, 0.0), size(px(1100.0), px(900.0)));
        let extent = size(px(210.0), px(156.0));
        let hit = screen(520.0, 420.0);
        let points: Vec<_> = (250..=800)
            .step_by(5)
            .flat_map(|x| {
                (190..=620)
                    .step_by(5)
                    .map(move |y| screen(x as f32, y as f32))
            })
            .collect();
        let count = |r: Rect, limit| points.iter().filter(|p| r.contains(p)).take(limit).count();
        let window_edge = Rect::new(screen(600.0, 705.0), extent);
        assert_eq!(count(window_edge, usize::MAX), 0);
        let mut placement = CardPlacement::default();
        let mut maximum = px(0.0);
        let mut last = None;
        let mut here = hit;
        for (next, follow) in [
            (hit, false),
            (hit + screen(5.0, 2.0), false),
            (hit + screen(13.0, 8.0), false),
            (hit + screen(13.0, 8.0), true),
            (hit + screen(45.0, 22.0), true),
        ] {
            let card = placement
                .locate_trajectory(
                    plot,
                    plot,
                    plot,
                    next,
                    Some(next - screen(2.0, 1.0)),
                    extent,
                    follow,
                    count,
                )
                .unwrap();
            let gap = distance(next, card);
            assert!(gap <= px(TRAJECTORY_REACH) && gap > px(POINT_CLEARANCE));
            assert!(count(card, usize::MAX) > 0);
            assert_eq!(
                covered_step(Some(next - screen(2.0, 1.0)), next, card),
                px(0.0)
            );
            if follow
                && let Some(old) = last
                && next == here
            {
                assert_eq!(old, card);
            }
            maximum = maximum.max(gap);
            last = Some(card);
            here = next;
        }
        eprintln!(
            "dense adjacent reports: max {:.2} DIP; remote blank {:.2} DIP",
            f32::from(maximum),
            f32::from(distance(hit, window_edge))
        );
    }

    #[test]
    fn a_compact_trajectory_can_cross_the_source_boundary_but_not_its_distance_limit() {
        let workspace = Rect::new(screen(0.0, 50.0), size(px(1280.0), px(710.0)));
        let source = Rect::new(screen(920.0, 90.0), size(px(340.0), px(164.0)));
        let plot = Rect::new(screen(960.0, 120.0), size(px(290.0), px(122.0)));
        let extent = size(px(226.0), px(170.0));
        let hit = screen(1100.0, 181.0);
        let mut placement = CardPlacement::default();
        let card = placement
            .locate_trajectory(plot, source, workspace, hit, None, extent, false, |_, _| 0)
            .unwrap();
        assert!(card.is_contained_within(&workspace) && !card.is_contained_within(&source));
        assert!(
            distance(hit, card) <= px(22.0) && !card.dilate(px(POINT_CLEARANCE)).contains(&hit)
        );
        assert_eq!(
            placement.locate_trajectory(plot, source, workspace, hit, None, extent, true, |_, _| 0),
            Some(card)
        );
        eprintln!(
            "compact trajectory: {:.2} DIP",
            f32::from(distance(hit, card))
        );
    }

    #[test]
    fn dense_candidates_remain_distinguishable_and_small_count_changes_keep_the_card_stable() {
        let plot = Rect::new(screen(0.0, 0.0), size(px(800.0), px(600.0)));
        let hit = screen(400.0, 300.0);
        let extent = size(px(200.0), px(130.0));
        let left = Rect::new(screen(185.0, 235.0), extent);
        let right = Rect::new(screen(415.0, 235.0), extent);
        for (left_count, right_count, expected, cap) in [
            (6_150_usize, 6_140, left, 5_270),
            (6_150, 4_900, right, 5_270),
            (1, 0, left, 1),
        ] {
            let mut limits = Vec::new();
            let mut search = TrajectorySearch::new(plot, hit, None, |r: Rect, limit| {
                limits.push(limit);
                let reports = if r.center().x < hit.x {
                    left_count
                } else {
                    right_count
                };
                reports.min(limit)
            });
            search.reference = left.origin;
            search.consider(left, false, true);
            search.consider(right, false, false);
            assert_eq!(search.best.unwrap().1, expected);
            assert_eq!(limits, [usize::MAX, cap]);
        }
    }
}
