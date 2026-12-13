//! Project the painted subtree only. Layout and hit testing stay stationary.
use gpui_kit::{prelude::*, *};

pub(super) struct Projected {
    pub child: AnyElement,
    pub transform: ProjectiveTransform,
}

impl IntoElement for Projected {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for Projected {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let padding = point(px(6.), px(6.));
        let source = Bounds::from_corners(bounds.origin - padding, bounds.bottom_right() + padding);
        window.paint_projective_layer(source, bounds.center(), self.transform, |window| {
            self.child.paint(window, cx);
        });
    }
}
