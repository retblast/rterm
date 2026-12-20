//! Shared pressure, light and keyboard states for notebook and popup controls.
use super::{Command, Workspace};
use gpui::{prelude::*, *};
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
            pub(super) fn bytes(self) -> &'static [u8] {
                match self {
                    $(Self::$name => include_bytes!(concat!("../../assets/", $file, ".svg"))),*
                }
            }
            pub(super) fn draw(self, size: f32, color: u32) -> Svg {
                svg().data(self.bytes()).size(px(size)).flex_none().text_color(rgb(color))
            }
        }
    }
}

icons! {
    Memory => "memory-stick", Terminal => "term", Close => "close", Plus => "plus", Menu => "menu",
    Columns => "split", Rows => "rows-2", Search => "search", Preferences => "prefs",
    Branch => "branch",
    Home => "home", Server => "server",
    Left => "left", Right => "right", Copy => "copy", Paste => "clipboard",
    Check => "check",
    Bell => "bell"
}

pub(super) fn mix(base: u32, accent: u32, weight: u32) -> u32 {
    [0, 8, 16].iter().fold(0, |result, &shift| {
        let base = (base >> shift) & 255;
        let accent = (accent >> shift) & 255;
        result | (((base * (100 - weight) + accent * weight + 50) / 100) << shift)
    })
}

const CHROME_BASE_BLUR: u32 = 0xedfafc55;
const CHROME_BASE_OPAQUE: u32 = 0xeaf1f6;
const CHROME_WASH_ALPHA: u32 = 0x24;
/// The alpha of the vermilion wash of a failed command.
///
/// The wash is the failure cue of the chrome, so it has to read at a
/// glance. The value is 39 percent above the 14 percent of the accent
/// wash. The chrome text keeps a contrast of 7.8:1 over the washed
/// surface, so the stronger tint stays inside the contrast rule.
const ERROR_WASH_ALPHA: u32 = 0x32;
const FROST_BASE: u32 = 0xedf4f9ed;
const FROST_WASH_ALPHA: u32 = 0x14;
const FROST_GRADIENT_START: u32 = 0xeef7ff69;
const FROST_GRADIENT_END: u32 = 0xeef4fa43;

/// Chrome base layer. The HTML mock paints `#edfafc55` over the blurred
/// desktop. Without compositor blur the chrome falls back to the solid
/// colour that the mock uses for reduced transparency.
pub(super) fn chrome_base(high_contrast: bool, blur: bool) -> Background {
    if high_contrast {
        return rgb(0xffffff).into();
    }
    if blur {
        return rgba(CHROME_BASE_BLUR).into();
    }
    rgb(CHROME_BASE_OPAQUE).into()
}

/// Vermilion wash for a failed command in the focused pane. The strength
/// scales the start alpha; the wash fades out at 75 percent.
/// Chrome colours stay immutable: this tints only the window frame layers.
pub(super) fn error_wash(strength: f32) -> Background {
    let alpha = (ERROR_WASH_ALPHA as f32 * strength.clamp(0., 1.)).round() as u32;
    linear_gradient(
        135.,
        linear_color_stop(rgba((0xc23b22 << 8) | alpha), 0.),
        linear_color_stop(rgba(0xc23b22 << 8), 0.75),
    )
}

/// Chrome accent wash. The mock mixes the accent at 14 percent and fades it
/// out at 75 percent of the surface.
pub(super) fn chrome_wash(accent: u32) -> Background {
    linear_gradient(
        135.,
        linear_color_stop(rgba((accent << 8) | CHROME_WASH_ALPHA), 0.),
        linear_color_stop(rgba(accent << 8), 0.75),
    )
}

/// Context wash for a verified SSH, container or local-root session.
/// It stays below the command-failure wash.
pub(super) fn context_wash(colour: u32) -> Background {
    linear_gradient(
        135.,
        linear_color_stop(rgba((colour << 8) | 0x1c), 0.),
        linear_color_stop(rgba(colour << 8), 0.75),
    )
}

/// Solid fallback for the frost material. Accessibility modes use it.
pub(super) fn frost_fallback(high_contrast: bool) -> Background {
    if high_contrast {
        return rgb(0xffffff).into();
    }
    rgb(0xf6f8fb).into()
}

/// Frost base layer of the modern menu. The panel paints it above the
/// blurred backdrop, below the accent wash and gradient layers.
pub(super) fn frost_base() -> Background {
    rgba(FROST_BASE).into()
}

/// Accent wash of the frosted gradient. The mock paints the whole group at
/// 56 percent, so the 14 percent accent wash keeps 8 percent.
pub(super) fn frost_wash(accent: u32) -> Background {
    linear_gradient(
        135.,
        linear_color_stop(rgba((accent << 8) | FROST_WASH_ALPHA), 0.),
        linear_color_stop(rgba(accent << 8), 0.76),
    )
}

/// Frost gradient layer. The mock paints `#eef7ffbc` to `#eef4fa77` at the
/// same 56 percent group opacity.
pub(super) fn frost_gradient() -> Background {
    linear_gradient(
        145.,
        linear_color_stop(rgba(FROST_GRADIENT_START), 0.),
        linear_color_stop(rgba(FROST_GRADIENT_END), 1.),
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

/// Radial white edge glow painted inside the client area by the shared
/// soft-light helper. One thin 2px strip per edge; the strip is skipped
/// when the pointer is more than 125px from that edge. The helper clamps
/// the highlight to the strip, so no extra clip is needed.
pub(super) fn edge_glow(window: &mut Window, bounds: Bounds<Pixels>) {
    let cursor = window.mouse_position();
    let width = f32::from(bounds.size.width);
    let height = f32::from(bounds.size.height);
    if width <= 0. || height <= 0. {
        return;
    }
    let x = f32::from(cursor.x) - f32::from(bounds.origin.x);
    let y = f32::from(cursor.y) - f32::from(bounds.origin.y);
    let thickness = 2.;
    let strips = [
        (0., 0., width, thickness, y),
        (0., height - thickness, width, thickness, height - y),
        (0., 0., thickness, height, x),
        (width - thickness, 0., thickness, height, width - x),
    ];
    for (origin_x, origin_y, strip_w, strip_h, distance) in strips {
        if distance > 125. {
            continue;
        }
        let px = (x - origin_x) / strip_w;
        let py = (y - origin_y) / strip_h;
        meniscus::paint_soft_light(
            window,
            Bounds {
                origin: Point::new(origin_x.into(), origin_y.into()),
                size: Size::new(strip_w.into(), strip_h.into()),
            },
            0.,
            [px, py],
            [125., 125.],
            Rgba {
                a: 0.54,
                ..rgb(0xffffff)
            },
        );
    }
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
    /// Builds the motion state with the stored motion preference.
    pub fn with_reduced(reduced: bool) -> Self {
        Self {
            reduced,
            ..Default::default()
        }
    }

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
        self.dragging = None;
        if self.motion.target.depth > 0. {
            self.motion.transition(Light::default());
            cx.notify();
        }
    }

    fn dark_face(&self, command: Command) -> bool {
        match command {
            Command::Select(pane) | Command::Close(pane) => {
                pane == self.active || self.peer() == Some(pane)
            }
            Command::CloseGroup(group) => self
                .current_group()
                .is_some_and(|current| current.id == group),
            _ => false,
        }
    }

    pub(super) fn pressure(
        &self,
        base: Stateful<Div>,
        command: Command,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let base = self.pressure_face(base, command, cx);
        if command == Command::Panel {
            return match self.panel_shade(command) {
                Some(shade) => base.child(shade),
                None => base,
            };
        }
        let press = self.motion.visual(command);
        Ghost {
            accent: cx.global::<super::Theme>().accent,
            dark: self.dark_face(command),
            reduced: self.motion.reduced,
            high_contrast: self.high_contrast,
            press,
        }
        .ghost_face_projective(base)
    }

    /// Capture the face bounds and route presses. A panel adds its own shade
    /// layer, so the shade can sit above the frosted material.
    pub(super) fn pressure_face(
        &self,
        base: Stateful<Div>,
        command: Command,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let bounds = Rc::new(Cell::new(Bounds::default()));
        let capture = bounds.clone();
        let panel = command == Command::Panel;
        let strength = if panel { PANEL_STRENGTH } else { 1. };
        base.child(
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
        )
    }

    /// The shade that marks a pressed panel.
    pub(super) fn panel_shade(&self, command: Command) -> Option<Div> {
        let press = self.motion.visual(command);
        if press.amount == 0. {
            return None;
        }
        Some(div().absolute().inset_0().rounded(px(PANEL)).bg(Rgba {
            a: 0.02 * press.amount / PANEL_STRENGTH,
            ..rgb(0)
        }))
    }

    pub(super) fn meniscus_tokens(&self, cx: &App) -> meniscus_core::theme::Tokens {
        let accent = cx.global::<super::Theme>().accent;
        let color = meniscus_core::theme::Color::from_rgb(
            ((accent >> 16) & 0xff) as u8,
            ((accent >> 8) & 0xff) as u8,
            (accent & 0xff) as u8,
        );
        let prefs = meniscus_core::theme::Preferences {
            accent: Some(color),
            reduced_motion: self.motion.reduced,
            high_contrast: self.high_contrast,
            reduced_transparency: self.reduce_transparency,
            ..Default::default()
        };
        meniscus_core::theme::Tokens::new(meniscus_core::theme::Meniscus::default(), prefs)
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
        let press = self.motion.visual(command);
        let idle = self.motion.reduced || self.high_contrast || press.amount == 0.;
        let face = if idle {
            content.into_any_element()
        } else {
            let [x, y] = press_position(self.motion.bounds, press.position);
            let offset_x = (x - 0.5) * DEPTH * press.amount;
            let offset_y = (y - 0.5) * DEPTH * press.amount;
            if offset_x == 0. && offset_y == 0. {
                content.into_any_element()
            } else {
                div()
                    .relative()
                    .flex()
                    .size_full()
                    .left(px(offset_x))
                    .top(px(offset_y))
                    .items_center()
                    .justify_center()
                    .child(content)
                    .into_any_element()
            }
        };
        self.pressure(base, command, cx).child(face)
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
    use super::{
        Bounds, CHROME_BASE_BLUR, CHROME_BASE_OPAQUE, CHROME_WASH_ALPHA, ERROR_WASH_ALPHA,
        FROST_BASE, FROST_GRADIENT_END, FROST_GRADIENT_START, FROST_WASH_ALPHA, Light, chrome_base,
        chrome_wash, error_wash, frost_base, frost_fallback, frost_gradient, frost_wash,
        linear_color_stop, linear_gradient, mix, point, px, rgba, size,
    };

    fn alpha(colour: u32) -> f32 {
        (colour & 255) as f32 / 255.
    }

    fn assert_close(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 0.002,
            "expected {expected}, got {actual}"
        );
    }

    fn solid_hex(background: super::Background) -> u32 {
        let colour = background.as_solid().expect("solid background");
        u32::from(super::Rgba::from(colour))
    }

    fn layer_over(top: u32, top_alpha: f32, bottom: u32) -> u32 {
        let channel = |shift: u32| {
            let top = ((top >> shift) & 255) as f32;
            let bottom = ((bottom >> shift) & 255) as f32;
            (top * top_alpha + bottom * (1. - top_alpha)).round() as u32
        };
        (channel(16) << 16) | (channel(8) << 8) | channel(0)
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
    fn chrome_keeps_the_mock_layers_separate() {
        let accent = 0x3584e4;
        assert_eq!(solid_hex(chrome_base(false, true)), CHROME_BASE_BLUR);
        assert_eq!(
            solid_hex(chrome_base(false, false)),
            (CHROME_BASE_OPAQUE << 8) | 0xff
        );
        assert_eq!(solid_hex(chrome_base(true, true)), 0xffffffff);
        assert_close(alpha(CHROME_WASH_ALPHA), 0.14);
        assert_eq!(
            chrome_wash(accent),
            linear_gradient(
                135.,
                linear_color_stop(rgba((accent << 8) | CHROME_WASH_ALPHA), 0.),
                linear_color_stop(rgba(accent << 8), 0.75),
            )
        );
    }

    #[test]
    fn blurred_chrome_stack_reaches_the_mock_opacity() {
        let stack = |alphas: &[f32]| 1. - alphas.iter().fold(1., |a, &x| a * (1. - x));
        // Top-left corner: every layer is at its start stop.
        let top = stack(&[
            alpha(CHROME_BASE_BLUR),
            alpha(CHROME_WASH_ALPHA),
            alpha(FROST_GRADIENT_START),
            alpha(FROST_WASH_ALPHA),
        ]);
        assert!((0.67..=0.70).contains(&top), "top stack alpha {top}");
        // Far corner: both washes have faded out, gradient is at its end stop.
        let bottom = stack(&[alpha(CHROME_BASE_BLUR), alpha(FROST_GRADIENT_END)]);
        assert!(
            (0.50..=0.52).contains(&bottom),
            "bottom stack alpha {bottom}"
        );
    }

    #[test]
    fn command_error_wash_scales_and_fades() {
        assert_eq!(
            error_wash(1.),
            linear_gradient(
                135.,
                linear_color_stop(rgba((0xc23b22 << 8) | ERROR_WASH_ALPHA), 0.),
                linear_color_stop(rgba(0xc23b22 << 8), 0.75),
            )
        );
        assert_eq!(
            error_wash(0.),
            linear_gradient(
                135.,
                linear_color_stop(rgba(0xc23b22 << 8), 0.),
                linear_color_stop(rgba(0xc23b22 << 8), 0.75),
            )
        );
    }

    #[test]
    fn the_error_wash_keeps_the_chrome_text_readable() {
        // The washed surface is the opaque chrome base with the accent wash
        // and the vermilion wash on top. The chrome ink is #22303b.
        let surface = layer_over(
            0xc23b22,
            alpha(ERROR_WASH_ALPHA),
            layer_over(0x3584e4, alpha(CHROME_WASH_ALPHA), CHROME_BASE_OPAQUE),
        );
        let ratio = contrast(0x22303b, surface);
        assert!(ratio >= 4.5, "chrome contrast {ratio}");
    }

    #[test]
    fn frost_keeps_the_mock_layers_separate() {
        let accent = 0x3584e4;
        assert_eq!(solid_hex(frost_base()), FROST_BASE);
        assert_close(alpha(FROST_WASH_ALPHA), 0.14 * 0.56);
        assert_close(alpha(FROST_GRADIENT_START), 188. / 255. * 0.56);
        assert_close(alpha(FROST_GRADIENT_END), 119. / 255. * 0.56);
        assert_eq!(
            frost_wash(accent),
            linear_gradient(
                135.,
                linear_color_stop(rgba((accent << 8) | FROST_WASH_ALPHA), 0.),
                linear_color_stop(rgba(accent << 8), 0.76),
            )
        );
        assert_eq!(
            frost_gradient(),
            linear_gradient(
                145.,
                linear_color_stop(rgba(FROST_GRADIENT_START), 0.),
                linear_color_stop(rgba(FROST_GRADIENT_END), 1.),
            )
        );
    }

    #[test]
    fn frost_keeps_menu_ink_legible_over_any_backdrop() {
        // Panel text and row icon colours, as painted in the popup.
        for ink in [0x0b1720, 0x374b5c] {
            for backdrop in [0x000000, 0x242424, 0x808080, 0xffffff] {
                for accent in [0x000000, 0x3584e4, 0xffffff] {
                    // Layer order: base, accent wash, gradient, accent wash.
                    // The final wash has faded out at the bottom corner.
                    let base = layer_over(0xedf4f9, alpha(FROST_BASE), backdrop);
                    let washed = layer_over(accent, alpha(CHROME_WASH_ALPHA), base);
                    let top = layer_over(
                        accent,
                        alpha(FROST_WASH_ALPHA),
                        layer_over(0xeef7ff, alpha(FROST_GRADIENT_START), washed),
                    );
                    let bottom = layer_over(0xeef4fa, alpha(FROST_GRADIENT_END), base);
                    assert!(contrast(ink, top) >= 4.5, "top {top:06x}");
                    assert!(contrast(ink, bottom) >= 4.5, "bottom {bottom:06x}");
                }
            }
        }
    }

    #[test]
    fn frost_falls_back_to_solid_panels() {
        assert_eq!(solid_hex(frost_fallback(true)), 0xffffffff);
        assert_eq!(solid_hex(frost_fallback(false)), 0xf6f8fbff);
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
    fn chrome_ink_stays_legible_for_extreme_accents() {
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
}
