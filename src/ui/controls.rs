//! Shared pressure, light and keyboard states for notebook and popup controls.
use super::{Command, Workspace};
use gpui_kit::{prelude::*, *};
use std::{cell::Cell, rc::Rc, time::Instant};

mod meniscus;
use meniscus::{DEPTH, Ghost, PANEL, PANEL_STRENGTH, PressVisual, STATE, TRACK, press_position};

// Adapted from rshell's field builder. Search is focused whenever it is visible.
pub(super) fn field(accent: u32, high_contrast: bool) -> Stateful<Div> {
    let mut inset = BoxShadow::new(px(0.), px(1.), rgba(0x00000014).into()).blur_radius(px(2.));
    inset.inset = true;
    let focus = mix(0x254864, accent, 38);
    div()
        .id("search-field")
        .relative()
        .flex_shrink_0()
        .rounded(px(11.))
        .bg(rgb(if high_contrast { 0xffffff } else { 0xfffefc }))
        .text_color(rgb(0x242424))
        .border_1()
        .border_color(rgb(focus))
        .when(!high_contrast, |d| {
            d.shadow(vec![
                inset,
                BoxShadow::new(px(0.), px(0.), rgba((accent << 8) | 56).into())
                    .spread_radius(px(2.)),
            ])
        })
        .on_mouse_down(MouseButton::Left, |_, w, cx| {
            w.prevent_default();
            cx.stop_propagation();
        })
}

macro_rules! icons {
    ($($name:ident => $file:literal),*) => {
        #[derive(Clone, Copy)]
        pub(super) enum Icon { $($name),* }
        impl Icon {
            pub(super) fn draw(self, size: f32, color: u32) -> Svg {
                let data: &[u8] = match self {
                    $(Self::$name => include_bytes!(concat!("../../assets/", $file, ".svg"))),*
                };
                svg().data(data).size(px(size)).flex_none().text_color(rgb(color))
            }
        }
    }
}

icons! {
    Memory => "memory-stick", Terminal => "term", Close => "close", Plus => "plus", Menu => "menu",
    Columns => "split", Rows => "rows-2", Search => "search", Preferences => "prefs",
    Left => "left", Right => "right", Copy => "copy", Paste => "clipboard",
    Minus => "minus", Check => "check", Contrast => "contrast", Motion => "move-horizontal"
}

pub(super) fn mix(base: u32, accent: u32, weight: u32) -> u32 {
    [0, 8, 16].iter().fold(0, |result, &shift| {
        let base = (base >> shift) & 255;
        let accent = (accent >> shift) & 255;
        result | (((base * (100 - weight) + accent * weight + 50) / 100) << shift)
    })
}

/// Chrome wash stops. The HTML mock layers a 14 percent accent wash over the
/// frosted base, `#edfafc55`. These stops are that composite, so the native
/// chrome keeps the same direction and opacity without a second layer.
fn wash_stops(accent: u32, high_contrast: bool, blur: bool) -> Option<(Rgba, Rgba)> {
    if high_contrast {
        return None;
    }
    // Without compositor blur the wash must stay opaque and readable.
    let (top, bottom) = if blur { (172, 129) } else { (255, 255) };
    Some((
        rgba((mix(0xeef8fe, accent, 22) << 8) | top),
        rgba((0xeef6fb << 8) | bottom),
    ))
}

pub(super) fn wash(accent: u32, high_contrast: bool, blur: bool) -> Background {
    let Some((top, bottom)) = wash_stops(accent, high_contrast, blur) else {
        return rgb(0xffffff).into();
    };
    linear_gradient(
        135.,
        linear_color_stop(top, 0.),
        linear_color_stop(bottom, 1.),
    )
}

/// Approximate the blurred menu backdrop with two tint samples.
/// Opaque stops keep sharp terminal text out of the panel.
fn frost_stops(
    accent: u32,
    high_contrast: bool,
    reduce_transparency: bool,
    backdrop: (u32, u32),
) -> (u32, u32) {
    if high_contrast {
        return (0xffffff, 0xffffff);
    }
    if reduce_transparency {
        return (0xf6f8fb, 0xf6f8fb);
    }
    let top = mix(backdrop.0, mix(0xeef7ff, accent, 8), 90);
    let bottom = mix(backdrop.1, mix(0xeef4fa, accent, 4), 94);
    (top, bottom)
}

pub(super) fn frost(
    accent: u32,
    high_contrast: bool,
    reduce_transparency: bool,
    backdrop: (u32, u32),
) -> Background {
    let (top, bottom) = frost_stops(accent, high_contrast, reduce_transparency, backdrop);
    linear_gradient(
        180.,
        linear_color_stop(rgb(top), 0.),
        linear_color_stop(rgb(bottom), 1.),
    )
}

/// Frost depth and rim. Meniscus uses two drop shadows, a white inner rim and
/// a faint black hairline.
pub(super) fn frost_shadow(high_contrast: bool) -> Vec<BoxShadow> {
    let mut rim = BoxShadow::new(px(0.), px(0.), rgba(0xffffff99).into()).blur_radius(px(1.));
    rim.inset = true;
    let mut edge = if high_contrast {
        BoxShadow::new(px(0.), px(0.), rgb(0x2e3436).into()).blur_radius(px(1.))
    } else {
        BoxShadow::new(px(0.), px(0.), rgba(0x0000001f).into()).blur_radius(px(1.))
    };
    edge.inset = true;
    vec![
        BoxShadow::new(px(0.), px(12.), rgba(0x00000033).into()).blur_radius(px(16.)),
        BoxShadow::new(px(0.), px(2.), rgba(0x00000029).into()).blur_radius(px(3.)),
        rim,
        edge,
    ]
}

/// Broad top-left light for a frost panel. The HTML mock keeps the wash at
/// the upper left and fades it toward the lower right.
pub(super) fn frost_light(window: &mut Window, bounds: Bounds<Pixels>, radius: f32) {
    meniscus::paint_soft_light(
        window,
        bounds,
        radius,
        [0.15, 0.],
        [
            f32::from(bounds.size.width) * 0.6,
            f32::from(bounds.size.height) * 0.6,
        ],
        Rgba {
            a: 0.16,
            ..rgb(0xffffff)
        },
    );
}

#[derive(Default, Clone, Copy)]
struct Light {
    x: f32,
    y: f32,
    depth: f32,
}

impl Light {
    fn contact(bounds: Bounds<Pixels>, point: Point<Pixels>, strength: f32) -> Self {
        let [x, y] = press_position(bounds, point);
        Self {
            x: (x * 2. - 1.) * strength,
            y: (y * 2. - 1.) * strength,
            depth: strength,
        }
    }

    fn blend(self, to: Self, t: f32) -> Self {
        Self {
            x: self.x + t * (to.x - self.x),
            y: self.y + t * (to.y - self.y),
            depth: self.depth + t * (to.depth - self.depth),
        }
    }
}

#[derive(Default)]
pub(super) struct Motion {
    pub reduced: bool,
    pressed: Option<Command>,
    pressed_at: Option<Instant>,
    bounds: Bounds<Pixels>,
    from: Light,
    target: Light,
    current: Light,
    start: Option<Instant>,
}

impl Motion {
    fn visual(&self, command: Command) -> PressVisual {
        let Light { x, y, depth } = self.current;
        if self.pressed != Some(command) || depth <= 0. {
            return PressVisual::default();
        }
        let position = self.bounds.origin
            + point(
                self.bounds.size.width * (0.5 + 0.5 * x / depth),
                self.bounds.size.height * (0.5 + 0.5 * y / depth),
            );
        PressVisual {
            amount: depth,
            position,
            pressed_at: self.pressed_at,
        }
    }

    fn transition(&mut self, target: Light) {
        self.start = Some(Instant::now());
        self.from = self.current;
        self.target = target;
    }

    pub fn tick(&mut self, window: &Window) {
        let Some(start) = self.start else { return };
        let duration = if self.target.depth > 0. { TRACK } else { STATE }.as_secs_f32();
        let elapsed = if self.reduced {
            1.
        } else {
            (start.elapsed().as_secs_f32() / duration).min(1.)
        };
        self.current = self.from.blend(self.target, 1. - (1. - elapsed).powi(3));
        if elapsed < 1. {
            window.request_animation_frame();
        } else {
            self.start = None;
            if self.target.depth == 0. {
                self.pressed = None;
            }
        }
    }

    pub fn drag(&mut self, event: &MouseMoveEvent, cx: &mut Context<Workspace>) {
        if self.target.depth > 0. {
            let target = if event.pressed_button == Some(MouseButton::Left) {
                Light::contact(self.bounds, event.position, self.target.depth)
            } else {
                Light::default()
            };
            self.transition(target);
            cx.notify();
        }
    }
}

impl Workspace {
    pub(super) fn release(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.dragging = false;
        if self.motion.target.depth > 0. {
            self.motion.transition(Light::default());
            cx.notify();
        }
    }

    fn dark_face(&self, command: Command) -> bool {
        match command {
            Command::Select(i) | Command::Close(i) => i == self.active || self.peer() == Some(i),
            Command::ClosePair(a, b) => self.active == a || self.active == b,
            _ => false,
        }
    }

    pub(super) fn pressure(
        &self,
        base: Stateful<Div>,
        command: Command,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let bounds = Rc::new(Cell::new(Bounds::default()));
        let capture = bounds.clone();
        let panel = command == Command::Panel;
        let strength = if panel { PANEL_STRENGTH } else { 1. };
        let mut base = base
            .child(
                canvas(move |b, _, _| capture.set(b), |_, _, _, _| {})
                    .absolute()
                    .inset_0(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                    let motion = &mut view.motion;
                    motion.bounds = bounds.get();
                    if motion.pressed != Some(command) {
                        motion.current = Light::default();
                    }
                    motion.pressed = Some(command);
                    motion.pressed_at = Some(Instant::now());
                    motion.transition(Light::contact(motion.bounds, event.position, strength));
                    window.prevent_default();
                    cx.stop_propagation();
                    cx.notify();
                }),
            );
        let press = self.motion.visual(command);
        if panel {
            if press.amount > 0. {
                base = base.child(div().absolute().inset_0().rounded(px(PANEL)).bg(Rgba {
                    a: 0.02 * press.amount / PANEL_STRENGTH,
                    ..rgb(0)
                }));
            }
            return base;
        }
        Ghost {
            accent: cx.global::<super::Theme>().accent,
            dark: self.dark_face(command),
            reduced: self.motion.reduced,
            high_contrast: self.high_contrast,
            press,
        }
        .ghost_face_projective(base)
    }

    pub(super) fn project(&self, command: Command, face: Stateful<Div>) -> AnyElement {
        let press = self.motion.visual(command);
        if self.motion.reduced || self.high_contrast || press.amount == 0. {
            return face.into_any_element();
        }
        super::projection::Projected {
            child: face.into_any_element(),
            transform: press.transform(self.motion.bounds, DEPTH, 1.),
        }
        .into_any_element()
    }

    pub(super) fn button(
        &self,
        command: Command,
        label: impl Into<SharedString>,
        content: impl IntoElement,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let active_tab = self.dark_face(command);
        let ring = mix(
            if active_tab { 0xffffff } else { 0x21435d },
            cx.global::<super::Theme>().accent,
            30,
        );
        let base = div()
            .id(format!("{command:?}"))
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .role(Role::Button)
            .aria_label(label)
            .focusable()
            .tab_stop(true)
            .on_click(cx.listener(move |view, _, window, cx| view.execute(command, window, cx)));
        let base = meniscus::keyboard_focus(base, rgb(ring));
        self.pressure(base, command, cx).child(content)
    }

    pub(super) fn tool(
        &self,
        command: Command,
        label: &'static str,
        icon: Icon,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        self.button(command, label, icon.draw(16., 0x344351), cx)
            .size(px(30.))
            .flex_none()
    }
}

#[cfg(test)]
mod tests {
    use super::{Bounds, Light, frost_stops, mix, point, px, rgba, size, wash_stops};

    #[test]
    fn chrome_wash_matches_the_html_composite() {
        let accent = 0x3584e4;
        let (top, bottom) = wash_stops(accent, false, true).unwrap();
        assert_eq!(top, rgba((mix(0xeef8fe, accent, 22) << 8) | 172));
        assert_eq!(bottom, rgba((0xeef6fb << 8) | 129));
    }

    #[test]
    fn chrome_wash_stays_opaque_without_compositor_blur() {
        let (top, bottom) = wash_stops(0x3584e4, false, false).unwrap();
        assert_eq!(top.a, 1.);
        assert_eq!(bottom.a, 1.);
        assert!(wash_stops(0x3584e4, true, true).is_none());
    }

    #[test]
    fn frost_layers_the_menu_tint_over_the_backdrop_average() {
        let accent = 0x3584e4;
        let (top, bottom) = frost_stops(accent, false, false, (0x242424, 0x242424));
        // The frost dominates the backdrop, so terminal text cannot bleed.
        assert_eq!(top, mix(0x242424, mix(0xeef7ff, accent, 8), 90));
        assert_eq!(bottom, mix(0x242424, mix(0xeef4fa, accent, 4), 94));
        let darker = frost_stops(accent, false, false, (0x000000, 0x000000));
        assert!((darker.0 >> 16) < (top >> 16));
    }

    fn luminance(rgb: u32) -> f64 {
        let channel = |shift: u32| {
            let c = f64::from((rgb >> shift) & 255) / 255.;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
    }

    fn contrast(a: u32, b: u32) -> f64 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn chrome_ink_stays_legible_for_extreme_accents() {
        // Black minimises the light wash and white maximises editor ink.
        for (ink, paper) in [
            (0x344351, mix(0xeef8fe, 0, 22)),
            (0x344351, mix(0xffffff, 0, 15)),
            (mix(0x172f42, 0xffffff, 25), 0xfffefc),
            (0x344351, 0xdbe3e9),
            (0x242424, 0xfaf9f6),
        ] {
            assert!(contrast(ink, paper) >= 4.5);
        }
    }

    #[test]
    fn contact_tracks_corners_and_clamps_held_drags() {
        let bounds = Bounds::new(point(px(5.), px(5.)), size(px(20.), px(20.)));
        for x in [-1., 0., 1.] {
            for y in [-1., 0., 1.] {
                let point = point(px(15. + x * 14.), px(15. + y * 14.));
                let light = Light::contact(bounds, point, 0.3);
                assert_eq!((light.x, light.y), (x * 0.3, y * 0.3));
            }
        }
    }
    #[test]
    fn frost_keeps_menu_ink_legible_over_any_backdrop() {
        const INK: u32 = 0x344351;
        for backdrop in [0x000000, 0x242424, 0x808080, 0xffffff] {
            let (top, bottom) = frost_stops(0x3584e4, false, false, (backdrop, backdrop));
            assert!(contrast(INK, top) >= 4.5, "top {top:06x}");
            assert!(contrast(INK, bottom) >= 4.5, "bottom {bottom:06x}");
        }
    }

    #[test]
    fn frost_falls_back_to_solid_panels() {
        assert_eq!(
            frost_stops(0x3584e4, true, false, (0x000000, 0xffffff)),
            (0xffffff, 0xffffff)
        );
        assert_eq!(
            frost_stops(0x3584e4, false, true, (0x000000, 0xffffff)),
            (0xf6f8fb, 0xf6f8fb)
        );
    }
}
