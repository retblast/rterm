//! Shared pressure, light and keyboard states for notebook and popup controls.
use super::{Command, Workspace};
use gpui_kit::{prelude::*, *};
use std::{cell::Cell, rc::Rc, time::Instant};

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
    Terminal => "term", Close => "close", Plus => "plus", Menu => "menu",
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
        let axis = |pos: Pixels, start: Pixels, length: Pixels| {
            (2. * ((pos - start) / length.max(px(1.))) - 1.).clamp(-1., 1.)
        };
        Self {
            x: axis(point.x, bounds.left(), bounds.size.width) * strength,
            y: axis(point.y, bounds.top(), bounds.size.height) * strength,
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
    hover: Option<(Command, Light)>,
    bounds: Bounds<Pixels>,
    from: Light,
    target: Light,
    current: Light,
    start: Option<Instant>,
}

impl Motion {
    fn transition(&mut self, target: Light) {
        self.start = Some(Instant::now());
        self.from = self.current;
        self.target = target;
    }

    pub fn tick(&mut self, window: &Window) {
        let Some(start) = self.start else { return };
        let duration = if self.target.depth > 0. { 0.090 } else { 0.160 };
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

    pub(super) fn pressure(
        &self,
        base: Stateful<Div>,
        command: Command,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let bounds = Rc::new(Cell::new(Bounds::default()));
        let capture = bounds.clone();
        let hover = bounds.clone();
        let panel = command == Command::Panel;
        let strength = if panel { 0.3 } else { 1. };
        let mut base = base
            .child(
                canvas(move |b, _, _| capture.set(b), |_, _, _, _| {})
                    .absolute()
                    .inset_0(),
            )
            .on_mouse_move(cx.listener(move |view, event: &MouseMoveEvent, _, cx| {
                if event.pressed_button.is_none() && !panel && view.motion.target.depth == 0. {
                    view.motion.hover =
                        Some((command, Light::contact(hover.get(), event.position, 1.)));
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                    let motion = &mut view.motion;
                    motion.bounds = bounds.get();
                    motion.pressed = Some(command);
                    motion.transition(Light::contact(motion.bounds, event.position, strength));
                    window.prevent_default();
                    cx.stop_propagation();
                    cx.notify();
                }),
            );
        if let Some((hovered, light)) = self.motion.hover
            && hovered == command
        {
            let angle = 270. + light.y.atan2(light.x).to_degrees();
            base = base.hover(move |d| {
                d.bg(linear_gradient(
                    angle,
                    linear_color_stop(rgba(0xffffff50), 0.),
                    linear_color_stop(rgba(0x91aac333), 1.),
                ))
            });
        }
        if self.motion.pressed == Some(command) {
            let light = self.motion.current;
            let angle = 90. + light.y.atan2(light.x).to_degrees();
            let white = rgba(0xffffff00 | (120. * light.depth) as u32);
            let shade = rgba(0x253b4b00 | (24. * light.depth) as u32);
            base = base.child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(if panel { 16. } else { 10. }))
                    .bg(linear_gradient(
                        angle,
                        linear_color_stop(white, 0.),
                        linear_color_stop(shade, 1.),
                    )),
            );
        }
        base
    }

    pub(super) fn project(&self, command: Command, face: Stateful<Div>) -> AnyElement {
        let light = self.motion.current;
        if self.motion.pressed != Some(command)
            || self.motion.reduced
            || self.high_contrast
            || light.depth == 0.
        {
            return face.into_any_element();
        }
        // The sampled axes are normalized to [-1, 1] and include the panel strength.
        super::projection::Projected {
            child: face.into_any_element(),
            transform: ProjectiveTransform {
                perspective: px(180.),
                recession: px(4. * light.depth),
                rotate_x: Radians((-7. * light.y).to_radians()),
                rotate_y: Radians((7. * light.x).to_radians()),
            },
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
        let active_tab =
            matches!(command, Command::Select(i) | Command::Close(i) if i == self.active);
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
            .rounded(px(10.))
            .role(Role::Button)
            .aria_label(label)
            .focusable()
            .tab_stop(true)
            .focus_visible(move |style| {
                style.shadow(vec![
                    BoxShadow::new(px(0.), px(0.), rgb(ring).into()).spread_radius(px(2.)),
                ])
            })
            .on_click(cx.listener(move |view, _, window, cx| view.execute(command, window, cx)));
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
            .bg(rgba(0xffffff66))
            .shadow(vec![
                BoxShadow::new(px(0.), px(2.), rgba(0x253b4b1c).into()).blur_radius(px(5.)),
            ])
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
