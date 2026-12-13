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

pub(super) fn wash(accent: u32, high_contrast: bool, blur: bool) -> Background {
    if high_contrast {
        return rgb(0xffffff).into();
    }
    let tint = |rgb: u32| rgba((rgb << 8) | if blur { 230 } else { 255 });
    linear_gradient(
        135.,
        linear_color_stop(tint(mix(0xedf7ff, accent, 14)), 0.),
        linear_color_stop(tint(mix(0xeaf1f6, accent, 4)), 1.),
    )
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
    use super::{Bounds, Light, mix, point, px, size};

    #[test]
    fn chrome_ink_stays_legible_for_extreme_accents() {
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
        // Black minimises the light wash and white maximises editor ink.
        for (ink, paper) in [
            (0x344351, mix(mix(0xedf7ff, 0, 14), 0, 10)),
            (0x344351, mix(0xffffff, 0, 15)),
            (mix(0x172f42, 0xffffff, 25), 0xfffefc),
            (0x344351, 0xdbe3e9),
            (0x242424, 0xfaf9f6),
        ] {
            assert!((luminance(paper) + 0.05) / (luminance(ink) + 0.05) >= 4.5);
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
}
