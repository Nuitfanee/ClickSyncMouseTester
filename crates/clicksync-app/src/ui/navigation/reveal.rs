//! Fixed layout, exact input clipping and physical-pixel coverage at the curtain edge.
use gpui::{
    App, Bounds, ContentMask, Div, Element, ElementId, GlobalElementId, InspectorElementId,
    IntoElement, LayoutId, Pixels, Stateful, Window, fill, px, rgb,
};

pub(super) struct Curtain {
    content: Stateful<Div>,
    coverage: f64,
    color: u32,
}

impl Curtain {
    pub(super) fn new(content: Stateful<Div>, coverage: f64, color: u32) -> Self {
        Self {
            content,
            coverage,
            color,
        }
    }
}

/// Decompose the reveal into complete physical rows and one partially covered row.
/// The partial row contains only the solid curtain material: clipping foreground
/// content to complete rows avoids independently alpha-blending overlapping text,
/// highlights and the background (which would overstate group coverage).
struct Edge {
    visible: Bounds<Pixels>,
    solid: Bounds<Pixels>,
    fringe: Bounds<Pixels>,
    alpha: f32,
}

impl Edge {
    fn new(bounds: Bounds<Pixels>, coverage: f64, scale: f32) -> Self {
        let coverage = coverage.clamp(0.0, 1.0);
        let mut visible = bounds;
        visible.size.height *= coverage as f32;
        if coverage == 0.0 || coverage == 1.0 {
            return Self {
                visible,
                solid: visible,
                fringe: visible,
                alpha: 0.0,
            };
        }
        // Do not send the changing height through Taffy's physical-pixel rounding.
        let bottom = f32::from(visible.bottom()) * scale;
        let row = bottom.floor();
        let mut solid = visible;
        solid.size.height = (px(row / scale) - bounds.top()).max(px(0.0));
        let mut fringe = bounds;
        fringe.origin.y = px(row / scale);
        fringe.size.height = px(1.0 / scale);
        Self {
            visible,
            solid,
            fringe,
            alpha: bottom - row,
        }
    }
}

impl IntoElement for Curtain {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Curtain {
    type RequestLayoutState = <Stateful<Div> as Element>::RequestLayoutState;
    type PrepaintState = <Stateful<Div> as Element>::PrepaintState;

    fn id(&self) -> Option<ElementId> {
        self.content.id()
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.content.request_layout(id, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let edge = Edge::new(bounds, self.coverage, window.scale_factor());
        window.with_content_mask(
            Some(ContentMask {
                bounds: edge.visible,
            }),
            |window| {
                self.content
                    .prepaint(id, inspector_id, bounds, state, window, cx)
            },
        )
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let edge = Edge::new(bounds, self.coverage, window.scale_factor());
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            window.paint_quad(fill(edge.solid, rgb(self.color)));
            if edge.alpha > 0.0 {
                let color: gpui::Hsla = rgb(self.color).into();
                window.paint_quad(fill(edge.fringe, color.opacity(edge.alpha)));
            }
            window.with_content_mask(Some(ContentMask { bounds: edge.solid }), |window| {
                self.content
                    .paint(id, inspector_id, bounds, state, prepaint, window, cx);
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, size};

    #[test]
    fn reveal_preserves_fractional_coverage_at_both_endpoints_and_all_dpis() {
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(1300.0), px(800.0)));
            let height = f64::from(800.0 * scale);
            for physical in [
                0.0,
                0.125,
                0.25,
                0.75,
                1.0,
                height - 0.75,
                height - 0.125,
                height,
            ] {
                let edge = Edge::new(bounds, physical / height, scale);
                let area = f32::from(edge.solid.size.height) * scale + edge.alpha;
                assert!((f64::from(area) - physical).abs() < 0.0002);
                assert!(
                    (f64::from(f32::from(edge.visible.size.height) * scale) - physical).abs()
                        < 0.0002
                );
                assert!(edge.alpha >= 0.0 && edge.alpha < 1.0);
            }
        }
    }
}
