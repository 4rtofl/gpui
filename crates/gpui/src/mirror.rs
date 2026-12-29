// Changed by 4rtofl from gpui 0.3.0 (Apache-2.0): see FORK.md.
// Added by 4rtofl to gpui 0.3.0 (Apache-2.0): see FORK.md.
//! Laying a window out from right to left.
//!
//! Elements always work in coordinates that start at the left and grow to the right. In a window whose
//! [`LayoutDirection`] is right to left, those coordinates are flipped at the last moment: when a primitive is
//! added to the scene, `x` becomes the window's width minus `x`, and the positions of input events are flipped
//! the other way before they are dispatched. So everything an element places at its left, including what it
//! places by its own arithmetic, shows at the right, and a drag to the right on the screen is a drag to the left
//! for the element.
//!
//! Only places are flipped. Glyphs, images and icons are drawn as they are, in the flipped place of the box they
//! have in the layout. The glyphs that an element paints one by one, instead of a shaped line, stay in their order
//! from left to right in the flipped place of the element's box.
//!
//! [`Window::with_left_to_right`](crate::Window::with_left_to_right) and [`left_to_right`] turn the flip off for a
//! part of the window, such as code: the box of that part stays in its flipped place, and what is inside is laid
//! out from left to right.

use std::any::Any;

use crate::{
    AnyElement, App, BackGestureEvent, Background, Bounds, Corners, CursorStyle, Edges, Element,
    ElementId, FileDropEvent, GlobalElementId, InspectorElementId, IntoElement, LayoutId,
    LongPressEvent, MouseDownEvent, MouseExitEvent, MouseMoveEvent, MousePressureEvent,
    MouseUpEvent, PinchEvent, Pixels, PlatformInput, Point, ResizeEdge, ScaledPixels, ScrollDelta,
    ScrollEvent, TouchDragEvent, TransformationMatrix, Window, point, px,
};
use unicode_bidi::{BidiClass, bidi_class};

/// The side that the content of a window starts from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LayoutDirection {
    /// Content starts at the left, as in English and Japanese.
    #[default]
    LeftToRight,
    /// Content starts at the right, as in Arabic and Hebrew.
    RightToLeft,
}

impl LayoutDirection {
    /// The direction that `text` reads in, which is that of its first letter, or none if it has no letters. What is
    /// between the marks that isolate a part of the text from its surroundings is passed over (rules P2 and P3 of
    /// UAX #9).
    pub fn of_text(text: &str) -> Option<Self> {
        let mut isolates = 0usize;
        for c in text.chars() {
            match bidi_class(c) {
                BidiClass::LRI | BidiClass::RLI | BidiClass::FSI => isolates += 1,
                BidiClass::PDI => isolates = isolates.saturating_sub(1),
                BidiClass::L if isolates == 0 => return Some(Self::LeftToRight),
                BidiClass::R | BidiClass::AL if isolates == 0 => return Some(Self::RightToLeft),
                _ => {}
            }
        }
        None
    }
}

/// Where the x coordinates that elements use are in the window.
///
/// Everything in a window uses the same coordinates, except for what is inside a left-to-right part of a
/// right-to-left window, which has its own. What keeps a place in such a part to use it outside, or the other way
/// around, keeps [`Window::horizontal_map`] with it and converts it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HorizontalMap {
    /// Whether x grows to the left.
    mirrored: bool,
    /// Where x = 0 is in the window.
    offset: Pixels,
}

impl HorizontalMap {
    /// The map of a window: the identity when its content starts at the left.
    pub(crate) fn of_window(direction: LayoutDirection, width: Pixels) -> Self {
        match direction {
            LayoutDirection::LeftToRight => Self::default(),
            LayoutDirection::RightToLeft => Self {
                mirrored: true,
                offset: width,
            },
        }
    }

    /// A map that keeps left to right, where `x` is at `window_x` in the window.
    pub(crate) fn left_to_right_at(x: Pixels, window_x: Pixels) -> Self {
        Self {
            mirrored: false,
            offset: window_x - x,
        }
    }

    #[inline]
    pub(crate) fn is_mirrored(self) -> bool {
        self.mirrored
    }

    /// The position in the coordinates of `to` that `position` is in these.
    pub fn point_in(self, to: Self, position: Point<Pixels>) -> Point<Pixels> {
        Remap { from: self, to }.point(position)
    }

    /// The bounds in the coordinates of `to` that `bounds` are in these.
    pub fn bounds_in(self, to: Self, bounds: Bounds<Pixels>) -> Bounds<Pixels> {
        Remap { from: self, to }.bounds(bounds)
    }

    #[inline]
    fn is_identity(self) -> bool {
        self == Self::default()
    }

    #[inline]
    pub(crate) fn x(self, x: Pixels) -> Pixels {
        if self.mirrored {
            self.offset - x
        } else {
            self.offset + x
        }
    }

    #[inline]
    fn x_back(self, x: Pixels) -> Pixels {
        if self.mirrored {
            self.offset - x
        } else {
            x - self.offset
        }
    }

    pub(crate) fn point(self, position: Point<Pixels>) -> Point<Pixels> {
        point(self.x(position.x), position.y)
    }

    /// The position that elements use for a position in the window.
    pub(crate) fn point_back(self, position: Point<Pixels>) -> Point<Pixels> {
        point(self.x_back(position.x), position.y)
    }

    #[inline]
    pub(crate) fn bounds(self, bounds: Bounds<Pixels>) -> Bounds<Pixels> {
        if self.is_identity() {
            return bounds;
        }
        let edge = if self.mirrored {
            bounds.right()
        } else {
            bounds.left()
        };
        Bounds::new(point(self.x(edge), bounds.top()), bounds.size)
    }

    /// The bounds that elements use for bounds of the window.
    pub(crate) fn bounds_back(self, bounds: Bounds<Pixels>) -> Bounds<Pixels> {
        if self.is_identity() {
            return bounds;
        }
        let edge = if self.mirrored {
            bounds.right()
        } else {
            bounds.left()
        };
        Bounds::new(point(self.x_back(edge), bounds.top()), bounds.size)
    }

    #[inline]
    pub(crate) fn corners<T: Clone + Default + std::fmt::Debug + PartialEq>(
        self,
        corners: Corners<T>,
    ) -> Corners<T> {
        if !self.mirrored {
            return corners;
        }
        Corners {
            top_left: corners.top_right,
            top_right: corners.top_left,
            bottom_right: corners.bottom_left,
            bottom_left: corners.bottom_right,
        }
    }

    #[inline]
    pub(crate) fn edges<T: Clone + Default + std::fmt::Debug + PartialEq>(
        self,
        edges: Edges<T>,
    ) -> Edges<T> {
        if !self.mirrored {
            return edges;
        }
        Edges {
            left: edges.right,
            right: edges.left,
            ..edges
        }
    }

    #[inline]
    pub(crate) fn background(self, background: Background) -> Background {
        if self.mirrored {
            background.mirrored()
        } else {
            background
        }
    }

    /// The transformation to draw with, for one computed about `center` in the coordinates of the elements.
    ///
    /// A mirrored map draws the picture on the other side, but not the other way round, so it turns the same way too:
    /// an arrow to the right that turns to point down still points down. What it is moved by goes to the other side.
    pub(crate) fn transformation(
        self,
        matrix: TransformationMatrix,
        center: Point<Pixels>,
        scale_factor: f32,
    ) -> TransformationMatrix {
        if self.is_identity() || matrix == TransformationMatrix::unit() {
            return matrix;
        }
        let transformed = |of: Point<ScaledPixels>| {
            let [[xx, xy], [yx, yy]] = matrix.rotation_scale;
            [xx * of.x.0 + xy * of.y.0, yx * of.x.0 + yy * of.y.0]
        };
        let from = center.scale(scale_factor);
        let to = self.point(center).scale(scale_factor);
        let ([from_x, from_y], [to_x, to_y]) = (transformed(from), transformed(to));
        let moved_x = from_x + matrix.translation[0] - from.x.0;
        let moved_y = from_y + matrix.translation[1] - from.y.0;
        let moved_x = if self.mirrored { -moved_x } else { moved_x };
        TransformationMatrix {
            rotation_scale: matrix.rotation_scale,
            translation: [to.x.0 + moved_x - to_x, to.y.0 + moved_y - to_y],
        }
    }

    #[inline]
    pub(crate) fn cursor_style(self, style: CursorStyle) -> CursorStyle {
        if !self.mirrored {
            return style;
        }
        match style {
            CursorStyle::ResizeLeft => CursorStyle::ResizeRight,
            CursorStyle::ResizeRight => CursorStyle::ResizeLeft,
            CursorStyle::ResizeUpLeftDownRight => CursorStyle::ResizeUpRightDownLeft,
            CursorStyle::ResizeUpRightDownLeft => CursorStyle::ResizeUpLeftDownRight,
            style => style,
        }
    }

    pub(crate) fn resize_edge(self, edge: ResizeEdge) -> ResizeEdge {
        if !self.mirrored {
            return edge;
        }
        match edge {
            ResizeEdge::Left => ResizeEdge::Right,
            ResizeEdge::Right => ResizeEdge::Left,
            ResizeEdge::TopLeft => ResizeEdge::TopRight,
            ResizeEdge::TopRight => ResizeEdge::TopLeft,
            ResizeEdge::BottomLeft => ResizeEdge::BottomRight,
            ResizeEdge::BottomRight => ResizeEdge::BottomLeft,
            edge => edge,
        }
    }
}

/// Turns coordinates of one map into those of another.
#[derive(Clone, Copy)]
pub(crate) struct Remap {
    pub(crate) from: HorizontalMap,
    pub(crate) to: HorizontalMap,
}

impl Remap {
    pub(crate) fn point(self, position: Point<Pixels>) -> Point<Pixels> {
        if self.from == self.to {
            return position;
        }
        point(self.to.x_back(self.from.x(position.x)), position.y)
    }

    pub(crate) fn bounds(self, bounds: Bounds<Pixels>) -> Bounds<Pixels> {
        if self.from == self.to {
            return bounds;
        }
        self.to.bounds_back(self.from.bounds(bounds))
    }

    fn delta(self, delta: ScrollDelta) -> ScrollDelta {
        if self.from.mirrored == self.to.mirrored {
            return delta;
        }
        match delta {
            ScrollDelta::Pixels(delta) => ScrollDelta::Pixels(point(-delta.x, delta.y)),
            ScrollDelta::Lines(delta) => ScrollDelta::Lines(point(-delta.x, delta.y)),
        }
    }

    pub(crate) fn input(self, mut input: PlatformInput) -> PlatformInput {
        if self.from == self.to {
            return input;
        }
        match &mut input {
            PlatformInput::KeyDown(_)
            | PlatformInput::KeyUp(_)
            | PlatformInput::ModifiersChanged(_) => {}
            PlatformInput::MouseDown(event) => event.position = self.point(event.position),
            PlatformInput::MouseUp(event) => event.position = self.point(event.position),
            PlatformInput::MousePressure(event) => event.position = self.point(event.position),
            PlatformInput::MouseMove(event) => event.position = self.point(event.position),
            PlatformInput::MouseExited(event) => event.position = self.point(event.position),
            PlatformInput::Scroll(event) => {
                event.position = self.point(event.position);
                event.delta = self.delta(event.delta);
            }
            PlatformInput::Pinch(event) => event.position = self.point(event.position),
            PlatformInput::LongPress(event) => {
                event.start_position = self.point(event.start_position);
                event.position = self.point(event.position);
            }
            PlatformInput::TouchDrag(event) => {
                event.start_position = self.point(event.start_position);
                event.position = self.point(event.position);
            }
            PlatformInput::BackGesture(event) => {
                event.start_position = self.point(event.start_position)
            }
            PlatformInput::FileDrop(event) => match event {
                FileDropEvent::Entered { position, .. }
                | FileDropEvent::Pending { position }
                | FileDropEvent::Submit { position } => *position = self.point(*position),
                FileDropEvent::Exited | FileDropEvent::Ended => {}
            },
            PlatformInput::Touch(event) => {
                event.position = self.point(event.position);
                event.predicted_position = event
                    .predicted_position
                    .map(|position| self.point(position));
            }
        }
        input
    }

    /// [`Self::input`] for an event that mouse listeners are called with.
    pub(crate) fn mouse_event(self, event: &dyn Any) -> Option<PlatformInput> {
        macro_rules! input_of {
            ($($event:ty => $variant:ident),+ $(,)?) => {
                $(if let Some(event) = event.downcast_ref::<$event>() {
                    return Some(self.input(PlatformInput::$variant(event.clone())));
                })+
            };
        }
        input_of!(
            MouseMoveEvent => MouseMove,
            MouseDownEvent => MouseDown,
            MouseUpEvent => MouseUp,
            ScrollEvent => Scroll,
            MouseExitEvent => MouseExited,
            MousePressureEvent => MousePressure,
            PinchEvent => Pinch,
            LongPressEvent => LongPress,
            TouchDragEvent => TouchDrag,
            BackGestureEvent => BackGesture,
            FileDropEvent => FileDrop,
        );
        None
    }
}

/// Lays `child` out from left to right, whatever the direction of the window.
///
/// The box of `child` keeps its place in the layout around it. Use it for what reads from left to right in every
/// language, such as code, paths and terminals. It has no effect in a window whose content starts at the left.
///
/// Inside, the positions of events and of [`Window::mouse_position`] are those of the inside. Don't use them to
/// place something that is drawn outside.
pub fn left_to_right(child: impl IntoElement) -> LeftToRight {
    LeftToRight {
        child: child.into_any_element(),
    }
}

/// An element whose child is laid out from left to right. See [`left_to_right`].
pub struct LeftToRight {
    child: AnyElement,
}

impl Element for LeftToRight {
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
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let layout_id =
            window.measured_left_to_right(|window| self.child.request_layout(window, cx));
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.with_left_to_right(bounds, |window| {
            self.child.prepaint(window, cx);
        });
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.with_left_to_right(bounds, |window| self.child.paint(window, cx));
    }
}

/// The distance from the left of the window to a device pixel at or near `x`.
pub(crate) fn device_pixel_near(x: Pixels, scale_factor: f32) -> Pixels {
    px((x.0 * scale_factor).round() / scale_factor)
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use super::*;
    use crate::{
        Context, GlyphId, InteractiveElement as _, Modifiers, MouseButton, ParentElement as _,
        Render, Styled as _, TestAppContext, canvas, deferred, div, fill, linear_color_stop,
        linear_gradient, rgb, size,
    };

    const WIDTH: f32 = 400.;

    fn rtl() -> HorizontalMap {
        HorizontalMap::of_window(LayoutDirection::RightToLeft, px(WIDTH))
    }

    #[test]
    fn a_mirrored_map_flips_places_and_sides() {
        let bounds = Bounds::new(point(px(10.), px(20.)), size(px(30.), px(40.)));
        assert_eq!(
            rtl().bounds(bounds),
            Bounds::new(point(px(360.), px(20.)), size(px(30.), px(40.)))
        );
        assert_eq!(rtl().bounds_back(rtl().bounds(bounds)), bounds);

        // A place in a left-to-right part 200 px wide that starts 50 px from the right.
        let part = HorizontalMap::left_to_right_at(px(50.), px(150.));
        let inside = Bounds::new(point(px(60.), px(20.)), size(px(30.), px(40.)));
        let outside = Bounds::new(point(px(210.), px(20.)), size(px(30.), px(40.)));
        assert_eq!(part.bounds_in(rtl(), inside), outside);
        assert_eq!(rtl().bounds_in(part, outside), inside);
        assert_eq!(
            part.point_in(rtl(), point(px(60.), px(20.))),
            point(px(240.), px(20.))
        );

        let corners = Corners {
            top_left: 1,
            top_right: 2,
            bottom_right: 3,
            bottom_left: 4,
        };
        assert_eq!(
            rtl().corners(corners),
            Corners {
                top_left: 2,
                top_right: 1,
                bottom_right: 4,
                bottom_left: 3,
            }
        );
        assert_eq!(
            rtl().cursor_style(CursorStyle::ResizeLeft),
            CursorStyle::ResizeRight
        );
        assert_eq!(
            rtl().resize_edge(ResizeEdge::BottomLeft),
            ResizeEdge::BottomRight
        );
    }

    #[test]
    fn a_window_from_left_to_right_leaves_everything_as_it_is() {
        let map = HorizontalMap::of_window(LayoutDirection::LeftToRight, px(WIDTH));
        let bounds = Bounds::new(point(px(10.3), px(20.)), size(px(30.7), px(40.)));
        assert_eq!(map, HorizontalMap::default());
        assert_eq!(map.bounds(bounds), bounds);
        assert_eq!(map.bounds_back(bounds), bounds);
        assert_eq!(
            map.cursor_style(CursorStyle::ResizeLeft),
            CursorStyle::ResizeLeft
        );
    }

    #[test]
    fn a_text_reads_as_its_first_letter_does() {
        use LayoutDirection::{LeftToRight, RightToLeft};
        for (text, direction) in [
            ("", None),
            ("12 (3)", None),
            ("abc אבג", Some(LeftToRight)),
            ("日本語", Some(LeftToRight)),
            ("12: שלום abc", Some(RightToLeft)),
            ("\u{2068}abc\u{2069} مرحبا", Some(RightToLeft)),
            ("\u{200f}abc", Some(RightToLeft)),
        ] {
            assert_eq!(LayoutDirection::of_text(text), direction, "{text:?}");
        }
    }

    /// A transformation turns about the middle of an icon, wherever the map puts the icon.
    #[test]
    fn transformations_keep_their_center_in_every_map() {
        let scale_factor = 2.;
        let center = point(px(30.), px(50.));
        let turned = |center: Point<Pixels>, moved: f32| {
            TransformationMatrix::unit()
                .translate((center + point(px(moved), px(3.))).scale(scale_factor))
                .rotate(crate::radians(0.6))
                .translate(center.scale(-scale_factor))
        };
        let close = |a: TransformationMatrix, b: TransformationMatrix| {
            let flat = |m: TransformationMatrix| {
                let [[a, b], [c, d]] = m.rotation_scale;
                [a, b, c, d, m.translation[0], m.translation[1]]
            };
            for (a, b) in flat(a).into_iter().zip(flat(b)) {
                assert!((a - b).abs() < 0.01, "{a} is not {b}");
            }
        };
        // In the mirrored window the icon is at the other side and moves the other way, but turns the same way.
        close(
            rtl().transformation(turned(center, 7.), center, scale_factor),
            turned(point(px(WIDTH - 30.), px(50.)), -7.),
        );
        // In a left-to-right part it moves with the part and turns the same way.
        let part = HorizontalMap::left_to_right_at(px(10.), px(200.));
        close(
            part.transformation(turned(center, 7.), center, scale_factor),
            turned(point(px(220.), px(50.)), 7.),
        );
    }

    #[derive(Clone, Default)]
    struct Seen {
        moves: Rc<RefCell<Vec<(&'static str, Point<Pixels>)>>>,
        scrolls: Rc<RefCell<Vec<(&'static str, ScrollDelta)>>>,
    }

    /// A row with two boxes: `plain` at the start and `code`, which reads from left to right, after it.
    struct Row {
        seen: Seen,
    }

    impl Render for Row {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let recorded = |name: &'static str| {
                let seen = self.seen.clone();
                canvas(
                    move |bounds, window, _| {
                        window.insert_hitbox(bounds, crate::HitboxBehavior::Normal)
                    },
                    move |bounds, hitbox, window, _| {
                        // Marks the first 10 pixels of the box, as an element that places its own content does.
                        window.paint_quad(fill(
                            Bounds::new(bounds.origin, size(px(10.), px(10.))),
                            if name == "plain" {
                                rgb(0xff0000)
                            } else {
                                rgb(0x0000ff)
                            },
                        ));
                        let (moves, scrolls) = (seen.moves.clone(), seen.scrolls.clone());
                        let hovered = hitbox.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, _| {
                            if phase.bubble() && hovered.is_hovered(window) {
                                assert_eq!(event.position, window.mouse_position());
                                moves
                                    .borrow_mut()
                                    .push((name, event.position - hovered.bounds.origin));
                            }
                        });
                        window.on_mouse_event(move |event: &ScrollEvent, phase, window, _| {
                            if phase.bubble() && hitbox.should_handle_scroll(window) {
                                scrolls.borrow_mut().push((name, event.delta));
                            }
                        });
                    },
                )
                .w(px(100.))
                .h(px(50.))
            };
            div()
                .size_full()
                .flex()
                .items_start()
                .child(recorded("plain"))
                .child(left_to_right(recorded("code")))
        }
    }

    fn quads(cx: &mut crate::VisualTestContext) -> Vec<(u32, Bounds<ScaledPixels>)> {
        cx.update(|window, _| {
            window
                .rendered_frame
                .scene
                .quads
                .iter()
                .map(|quad| {
                    let color = crate::Rgba::from(quad.background.solid);
                    (u32::from(color) >> 8, quad.bounds)
                })
                .collect()
        })
    }

    #[crate::test]
    fn a_right_to_left_window_starts_at_the_right(cx: &mut TestAppContext) {
        let seen = Seen::default();
        let (_, cx) = cx.add_window_view({
            let seen = seen.clone();
            move |window, _| {
                window.set_layout_direction(LayoutDirection::RightToLeft);
                Row { seen }
            }
        });
        cx.simulate_resize(size(px(WIDTH), px(300.)));
        cx.run_until_parked();
        let scale = cx.update(|window, _| window.scale_factor());

        let quads = quads(cx);
        let left = |color| {
            quads
                .iter()
                .find(|(of, _)| *of == color)
                .map(|(_, bounds)| bounds.left().0 / scale)
                .unwrap()
        };
        // `plain` takes 300..400 and marks its right end; `code` takes 200..300 and marks its left end.
        assert_eq!(left(0xff0000), 390.);
        assert_eq!(left(0x0000ff), 200.);

        cx.simulate_mouse_move(point(px(395.), px(5.)), None, Modifiers::default());
        cx.simulate_mouse_move(point(px(205.), px(5.)), None, Modifiers::default());
        cx.simulate_mouse_move(point(px(5.), px(5.)), None, Modifiers::default());
        assert_eq!(
            *seen.moves.borrow(),
            [
                ("plain", point(px(5.), px(5.))),
                ("code", point(px(5.), px(5.)))
            ]
        );

        for x in [395., 205.] {
            cx.simulate_event(ScrollEvent {
                position: point(px(x), px(5.)),
                delta: ScrollDelta::Pixels(point(px(7.), px(3.))),
                ..Default::default()
            });
        }
        let scrolls: Vec<_> = seen
            .scrolls
            .borrow()
            .iter()
            .map(|(name, delta)| (*name, delta.pixel_delta(px(1.))))
            .collect();
        assert_eq!(
            scrolls,
            [
                ("plain", point(px(-7.), px(3.))),
                ("code", point(px(7.), px(3.)))
            ]
        );
    }

    struct CloseButton;

    impl Render for CloseButton {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().flex().items_start().child(
                div()
                    .id("close")
                    .window_control_area(crate::WindowControlArea::Close)
                    .w(px(50.))
                    .h(px(20.)),
            )
        }
    }

    // The platform asks with a position in the window, before any mouse move to it.
    #[crate::test]
    fn the_window_controls_of_a_right_to_left_window_are_where_they_are_drawn(
        cx: &mut TestAppContext,
    ) {
        let (_, cx) = cx.add_window_view(|window, _| {
            window.set_layout_direction(LayoutDirection::RightToLeft);
            CloseButton
        });
        cx.simulate_resize(size(px(WIDTH), px(300.)));
        cx.run_until_parked();
        let handle = cx.update(|window, _| window.window_handle());
        let window = cx.test_window(handle);
        let at = |x| window.hit_test_window_control(point(px(x), px(5.)));
        assert_eq!(at(WIDTH - 5.), Some(crate::WindowControlArea::Close));
        assert_eq!(at(5.), None);
    }

    // As an element with letter spacing does, which places each glyph of a text itself.
    #[crate::test]
    fn glyphs_painted_one_by_one_stay_in_order_in_the_box_of_their_element(
        cx: &mut TestAppContext,
    ) {
        struct Spaced(Rc<RefCell<Vec<Pixels>>>);

        impl Render for Spaced {
            fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let seen = self.0.clone();
                let font = window.text_system().resolve_font(&crate::font("Lilex"));
                div()
                    .size_full()
                    .flex()
                    .items_start()
                    .child(div().w(px(40.)).h(px(20.)))
                    .child(
                        canvas(
                            |_, _, _| {},
                            move |bounds, _, window, _| {
                                *seen.borrow_mut() = [0., 12.]
                                    .map(|x| {
                                        let at = bounds.origin + point(px(x), px(10.));
                                        window.placed_glyph(at, font, GlyphId(1), px(16.)).x
                                    })
                                    .to_vec();
                            },
                        )
                        .w(px(24.))
                        .h(px(20.)),
                    )
            }
        }

        let seen = Rc::new(RefCell::new(Vec::new()));
        let (_, cx) = cx.add_window_view({
            let seen = seen.clone();
            move |window, _| {
                window.set_layout_direction(LayoutDirection::RightToLeft);
                Spaced(seen)
            }
        });
        cx.simulate_resize(size(px(WIDTH), px(300.)));
        cx.run_until_parked();
        // The box takes 336..360.
        assert_eq!(*seen.borrow(), [px(336.), px(348.)]);
    }

    #[crate::test]
    fn the_direction_can_change_while_the_window_is_open(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| Row {
            seen: Seen::default(),
        });
        cx.simulate_resize(size(px(WIDTH), px(300.)));
        cx.run_until_parked();
        let at_the_left = quads(cx);

        cx.simulate_mouse_move(point(px(5.), px(5.)), None, Modifiers::default());
        cx.update(|window, _| window.set_layout_direction(LayoutDirection::RightToLeft));
        cx.run_until_parked();
        // The mouse has not moved on the screen, so it is at the end of the row now.
        cx.update(|window, _| {
            assert_eq!(window.layout_direction(), LayoutDirection::RightToLeft);
            assert_eq!(window.mouse_position(), point(px(395.), px(5.)));
        });
        assert_ne!(quads(cx), at_the_left);

        cx.update(|window, _| window.set_layout_direction(LayoutDirection::LeftToRight));
        cx.run_until_parked();
        assert_eq!(quads(cx), at_the_left);
    }

    /// A menu that opens from inside a left-to-right part is drawn after the rest of the window, where the part put
    /// it.
    #[crate::test]
    fn deferred_elements_keep_the_direction_they_were_deferred_in(cx: &mut TestAppContext) {
        struct Menu;
        impl Render for Menu {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let menu = |color| {
                    div().size(px(100.)).child(deferred(
                        div().absolute().left_0().size(px(10.)).bg(rgb(color)),
                    ))
                };
                div()
                    .size_full()
                    .flex()
                    .items_start()
                    .child(menu(0xff0000))
                    .child(left_to_right(menu(0x0000ff)))
            }
        }
        let (_, cx) = cx.add_window_view(|window, _| {
            window.set_layout_direction(LayoutDirection::RightToLeft);
            Menu
        });
        cx.simulate_resize(size(px(WIDTH), px(300.)));
        cx.run_until_parked();
        let scale = cx.update(|window, _| window.scale_factor());
        let lefts: Vec<_> = quads(cx)
            .into_iter()
            .map(|(color, bounds)| (color, bounds.left().0 / scale))
            .collect();
        assert!(lefts.contains(&(0xff0000, 390.)), "{lefts:?}");
        assert!(lefts.contains(&(0x0000ff, 200.)), "{lefts:?}");
    }

    #[crate::test]
    fn quads_flip_their_corners_borders_and_gradients(cx: &mut TestAppContext) {
        struct Card;
        impl Render for Card {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .size(px(100.))
                    .rounded_tl(px(8.))
                    .border_l_4()
                    .border_color(rgb(0x00ff00))
                    .bg(linear_gradient(
                        90.,
                        linear_color_stop(rgb(0xff0000), 0.),
                        linear_color_stop(rgb(0x0000ff), 1.),
                    ))
            }
        }
        let (_, cx) = cx.add_window_view(|window, _| {
            window.set_layout_direction(LayoutDirection::RightToLeft);
            Card
        });
        cx.simulate_resize(size(px(WIDTH), px(300.)));
        cx.run_until_parked();
        cx.update(|window, _| {
            let quads = &window.rendered_frame.scene.quads;
            assert!(!quads.is_empty());
            for quad in quads {
                assert_eq!(quad.bounds.left().0, 300. * window.scale_factor());
            }
            let angles: Vec<_> = quads
                .iter()
                .map(|quad| quad.background.gradient_angle_or_pattern_height)
                .collect();
            assert!(angles.contains(&270.), "{angles:?}");
            assert!(!angles.contains(&90.), "{angles:?}");
            let bordered = quads
                .iter()
                .find(|quad| quad.border_widths != Edges::default())
                .expect("the border is painted");
            assert_eq!(bordered.corner_radii.top_left.0, 0.);
            assert!(bordered.corner_radii.top_right.0 > 0.);
            assert_eq!(bordered.border_widths.left.0, 0.);
            assert!(bordered.border_widths.right.0 > 0.);
        });
    }

    #[crate::test]
    fn dragging_to_the_left_goes_to_the_end(cx: &mut TestAppContext) {
        struct Handle {
            width: Pixels,
            from: Option<Pixels>,
        }
        impl Render for Handle {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div()
                    .size_full()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, _, _| {
                            this.from = Some(event.position.x)
                        }),
                    )
                    .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                        if let Some(from) = this.from.replace(event.position.x) {
                            this.width += event.position.x - from;
                            cx.notify();
                        }
                    }))
                    .child(div().h_full().w(self.width))
            }
        }
        let (view, cx) = cx.add_window_view(|window, _| {
            window.set_layout_direction(LayoutDirection::RightToLeft);
            Handle {
                width: px(100.),
                from: None,
            }
        });
        cx.simulate_resize(size(px(WIDTH), px(300.)));
        cx.run_until_parked();
        cx.simulate_mouse_down(
            point(px(300.), px(5.)),
            MouseButton::Left,
            Modifiers::default(),
        );
        cx.simulate_mouse_move(
            point(px(260.), px(5.)),
            MouseButton::Left,
            Modifiers::default(),
        );
        assert_eq!(view.read_with(cx, |view, _| view.width), px(140.));
    }
}
