//! Adapted from rshell d1226fe70902a5f4f4b71776f891cc5fcc1d3fc9.
//! Source files are src/theme/controls.rs, materials.rs and meniscus.rs.
//! Keep the pressure owner in the workspace so drags survive leaving a button.
use gpui_kit::{prelude::*, *};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::{Duration, Instant},
};

pub(super) const BUTTON: f32 = 10.;
pub(super) const PANEL: f32 = 16.;
pub(super) const DEPTH: f32 = 4.;
pub(super) const PANEL_STRENGTH: f32 = 0.3;
pub(super) const TRACK: Duration = Duration::from_millis(90);
pub(super) const STATE: Duration = Duration::from_millis(160);
const SETTLE: Duration = Duration::from_millis(260);
const REST: [f32; 2] = [0.32, 0.07];

#[derive(Clone, Default)]
struct SurfaceLight {
    incident: Rc<Cell<Option<IncidentLight>>>,
    motion: Rc<Cell<Option<LightMove>>>,
}

#[derive(Clone, Copy)]
struct IncidentLight {
    start: Instant,
    aim: [f32; 2],
}

#[derive(Clone, Copy)]
struct LightMove {
    from: [f32; 2],
    to: [f32; 2],
    start: Instant,
    duration: Duration,
}

impl LightMove {
    fn position(self, now: Instant) -> [f32; 2] {
        if self.duration.is_zero() {
            return self.to;
        }
        let t =
            (now.duration_since(self.start).as_secs_f32() / self.duration.as_secs_f32()).min(1.);
        let eased = 1. - (1. - t).powi(3);
        std::array::from_fn(|axis| self.from[axis] + (self.to[axis] - self.from[axis]) * eased)
    }
}

impl SurfaceLight {
    /// Anchor the incoming light once per press, even while the pointer moves.
    pub(super) fn incident(&self, start: Instant, aim: [f32; 2]) -> [f32; 2] {
        if let Some(previous) = self.incident.get()
            && previous.start == start
        {
            return previous.aim;
        }
        self.incident.set(Some(IncidentLight { start, aim }));
        aim
    }

    pub(super) fn aim_from(
        &self,
        rest: [f32; 2],
        target: [f32; 2],
        duration: Duration,
        window: &mut Window,
    ) {
        let now = Instant::now();
        let previous = self.motion.get();
        if previous.map_or(rest, |motion| motion.to) == target {
            return;
        }
        let from = previous.map_or(rest, |motion| motion.position(now));
        self.motion.set(Some(LightMove {
            from,
            to: target,
            start: now,
            duration,
        }));
        window.refresh();
    }

    pub(super) fn position_from(&self, rest: [f32; 2], window: &mut Window) -> [f32; 2] {
        let Some(motion) = self.motion.get() else {
            return rest;
        };
        let now = Instant::now();
        if now.duration_since(motion.start) < motion.duration {
            window.request_animation_frame();
        }
        motion.position(now)
    }
}
#[derive(Clone, Copy)]
struct HoverFade {
    from: f32,
    target: f32,
    started: Instant,
}

impl HoverFade {
    fn new(from: f32, target: f32, now: Instant) -> Self {
        Self {
            from,
            target,
            started: now,
        }
    }
    fn progress(self, now: Instant, duration: Duration) -> f32 {
        if duration.is_zero() {
            return 1.;
        }
        (now.duration_since(self.started).as_secs_f32() / duration.as_secs_f32()).min(1.)
    }
    fn eased(self, now: Instant, duration: Duration) -> f32 {
        let t = self.progress(now, duration);
        self.from + (self.target - self.from) * (1. - (1. - t).powi(3))
    }
}
#[derive(Clone, Copy, Default)]
pub(super) struct PressVisual {
    pub(super) amount: f32,
    pub(super) position: Point<Pixels>,
    pub(super) pressed_at: Option<Instant>,
}

impl PressVisual {
    pub(super) fn transform(
        self,
        face: Bounds<Pixels>,
        depth: f32,
        strength: f32,
    ) -> gpui_kit::ProjectiveTransform {
        let [x, y] = press_position(face, self.position);
        let tilt = 14. * self.amount * strength;
        gpui_kit::ProjectiveTransform {
            perspective: px(180.),
            recession: px(depth * self.amount),
            rotate_x: gpui_kit::Radians(((0.5 - y) * tilt).to_radians()),
            rotate_y: gpui_kit::Radians(((x - 0.5) * tilt).to_radians()),
        }
    }
    fn light(
        self,
        direction: &SurfaceLight,
        bounds: Bounds<Pixels>,
        aim: [f32; 2],
        travel: f32,
    ) -> [f32; 2] {
        let Some(start) = self.pressed_at.filter(|_| self.amount > 0.) else {
            return aim;
        };
        let incident = direction.incident(start, aim);
        let contact = press_position(bounds, self.position);
        std::array::from_fn(|axis| {
            // Reduce travel along a long face. Approach the edge smoothly so
            // dragging farther still changes the reflection near the rim.
            let span = [f32::from(bounds.size.width), f32::from(bounds.size.height)];
            let aspect = span[0].min(span[1]) / span[axis].max(1.);
            let shift = (0.5 - contact[axis]) * travel * aspect.sqrt();
            let origin = incident[axis];
            let room = if shift < 0. { origin } else { 1. - origin };
            let reflected = if room > 0. {
                origin + room * (shift / room).tanh()
            } else {
                origin
            };
            aim[axis] + (reflected - aim[axis]) * self.amount
        })
    }
}
pub(super) fn press_position(bounds: Bounds<Pixels>, position: Point<Pixels>) -> [f32; 2] {
    let offset = position - bounds.origin;
    [
        (f32::from(offset.x) / f32::from(bounds.size.width.max(px(1.)))).clamp(0., 1.),
        (f32::from(offset.y) / f32::from(bounds.size.height.max(px(1.)))).clamp(0., 1.),
    ]
}
fn outline_points(
    origin: gpui_kit::Point<Pixels>,
    outline: &[[f32; 2]],
) -> Vec<gpui_kit::Point<Pixels>> {
    outline
        .iter()
        .map(|&[x, y]| origin + point(px(x), px(y)))
        .collect()
}

fn outline_path(
    origin: gpui_kit::Point<Pixels>,
    outline: &[[f32; 2]],
    mut path: PathBuilder,
) -> gpui_kit::Result<gpui_kit::Path<Pixels>> {
    path.add_polygon(&outline_points(origin, outline), true);
    path.build()
}
/// Paint one soft reflection clipped to the rounded face.
fn paint_soft_light(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    radius: f32,
    position: [f32; 2],
    reach: [f32; 2],
    color: Rgba,
) {
    const SIDES: usize = 48;
    const BANDS: u8 = 12;
    static DIRECTIONS: std::sync::LazyLock<[(f32, f32); SIDES]> = std::sync::LazyLock::new(|| {
        std::array::from_fn(|index| (std::f32::consts::TAU * index as f32 / SIDES as f32).sin_cos())
    });
    let width = f32::from(bounds.size.width);
    let height = f32::from(bounds.size.height);
    if color.a <= 0. || width <= 0. || height <= 0. {
        return;
    }
    let [x, y] = position;
    let center = [x * width, y * height];
    let corner = radius.min(width.min(height) / 2.);
    let mut clear = 1.;
    for ring in (1..=BANDS).rev() {
        let share = f32::from(ring) / f32::from(BANDS);
        let target = 1. - color.a * (1. - share * 0.94).powi(2);
        let alpha = 1. - target / clear;
        clear = target;
        let points = DIRECTIONS.map(|(sin, cos)| {
            let x = (center[0] + cos * reach[0] * share).clamp(0., width);
            let y = (center[1] + sin * reach[1] * share).clamp(0., height);
            let cx = x.clamp(corner, width - corner);
            let cy = y.clamp(corner, height - corner);
            let distance = (x - cx).hypot(y - cy);
            if distance > corner {
                [
                    cx + (x - cx) * corner / distance,
                    cy + (y - cy) * corner / distance,
                ]
            } else {
                [x, y]
            }
        });
        if let Ok(path) = outline_path(bounds.origin, &points, PathBuilder::fill()) {
            window.paint_path(path, Rgba { a: alpha, ..color });
        }
    }
}

/// A utility face on frost is clear at rest. Preserve the notebook ink on charcoal.
pub(super) struct Ghost {
    pub accent: u32,
    pub dark: bool,
    pub high_contrast: bool,
    pub reduced: bool,
    pub press: PressVisual,
}

impl Ghost {
    pub fn ghost_face_projective(self, control: Stateful<Div>) -> Stateful<Div> {
        let Self {
            accent,
            dark,
            high_contrast,
            reduced,
            press,
        } = self;
        let duration = if reduced { Duration::ZERO } else { STATE };
        let pointer_light = !high_contrast && !reduced;
        let rest = REST;
        let settle = SETTLE;
        let link = Rc::new(RefCell::new(
            None::<(Bounds<Pixels>, Rc<Cell<HoverFade>>, SurfaceLight)>,
        ));
        let on_hover = link.clone();
        let on_move = link.clone();
        let tint = super::mix(super::mix(0xeceef2, 0xffffff, 10), accent, 4);
        let edge = if high_contrast {
            rgb(if dark { 0xffffff } else { 0x1a1a1a })
        } else {
            rgba(0)
        };
        let control = control.rounded(px(BUTTON)).border_1().border_color(edge);
        let fill = canvas(
            move |bounds, window, _| {
                window.with_global_id("hover-fade".into(), |id, window| {
                    window.with_element_state(
                        id,
                        |state: Option<(Rc<Cell<HoverFade>>, SurfaceLight)>, window| {
                            let now = Instant::now();
                            let state = state.unwrap_or_else(|| {
                                (
                                    Rc::new(Cell::new(HoverFade::new(0., 0., now))),
                                    SurfaceLight::default(),
                                )
                            });
                            let fade = state.0.get();
                            let amount = fade.eased(now, duration);
                            if amount != fade.target {
                                window.request_animation_frame();
                            }
                            link.replace(Some((bounds, state.0.clone(), state.1.clone())));
                            ((amount, state.1.clone()), state)
                        },
                    )
                })
            },
            move |bounds, (amount, direction), window, _| {
                let amount = amount.max(press.amount);
                if amount == 0. {
                    return;
                }
                let corner = px(BUTTON).min(bounds.size.width.min(bounds.size.height) / 2.);
                let base = if dark {
                    rgb(0xffffff)
                } else if high_contrast {
                    rgb(0x22405a)
                } else {
                    rgb(tint)
                };
                let opacity = if dark {
                    0.08
                } else if high_contrast {
                    0.15
                } else {
                    0.27 * 0.6
                };
                window.paint_quad(quad(
                    bounds,
                    Corners::all(corner),
                    Rgba {
                        a: opacity * amount,
                        ..base
                    },
                    px(0.),
                    transparent_black(),
                    BorderStyle::Solid,
                ));
                if !high_contrast {
                    let aim = if pointer_light {
                        direction.position_from(rest, window)
                    } else {
                        rest
                    };
                    let position = if pointer_light {
                        press.light(&direction, bounds, aim, 0.7)
                    } else {
                        aim
                    };
                    let gain = if dark { 0.12 } else { 0.8 * 0.65 };
                    paint_soft_light(
                        window,
                        bounds,
                        f32::from(corner),
                        position,
                        [
                            f32::from(bounds.size.width) * 0.6,
                            f32::from(bounds.size.height) * 0.6,
                        ],
                        Rgba {
                            a: gain * amount * 0.65,
                            ..rgb(0xffffff)
                        },
                    );
                }
                if press.amount > 0. {
                    window.paint_quad(quad(
                        bounds,
                        Corners::all(corner),
                        Rgba {
                            a: 0.07 * press.amount,
                            ..rgb(0)
                        },
                        px(0.),
                        transparent_black(),
                        BorderStyle::Solid,
                    ));
                }
            },
        )
        .absolute()
        .inset_0();
        control.child(
            div()
                .absolute()
                .inset_0()
                .id("hover-fade-fill")
                .when(pointer_light, |layer| {
                    layer.on_mouse_move(move |event, window, _| {
                        if let Some((bounds, _, light)) = on_move.borrow().as_ref() {
                            light.aim_from(
                                rest,
                                press_position(*bounds, event.position),
                                TRACK,
                                window,
                            );
                        }
                    })
                })
                .on_hover(move |hovered, window, _| {
                    if let Some((bounds, state, light)) = on_hover.borrow().as_ref() {
                        if pointer_light {
                            let target = if *hovered {
                                press_position(*bounds, window.mouse_position())
                            } else {
                                rest
                            };
                            light.aim_from(
                                rest,
                                target,
                                if *hovered { TRACK } else { settle },
                                window,
                            );
                        }
                        let target = if *hovered { 1. } else { 0. };
                        let fade = state.get();
                        if fade.target != target {
                            let now = Instant::now();
                            state.set(HoverFade {
                                from: fade.eased(now, duration),
                                target,
                                started: now,
                            });
                            window.refresh();
                        }
                    }
                })
                .child(fill),
        )
    }
}

// rshell's keyboard_focus uses an invisible marker to pass focus through
// GPUI's text style. A separate outline leaves the gap clear.
const FOCUS_MARK: Hsla = Hsla {
    h: 0.6,
    s: 1.,
    l: 0.5,
    a: 0.,
};

pub(super) fn keyboard_focus(control: Stateful<Div>, color: Rgba) -> Stateful<Div> {
    // A two-pixel ring and three-pixel gap around the one-pixel control edge.
    let outset = px(-6.);
    control
        .focus_visible(|style| style.text_bg(FOCUS_MARK))
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    if window.text_style().background_color != Some(FOCUS_MARK) {
                        return;
                    }
                    let fits = bounds.size.width.min(bounds.size.height) / 2.;
                    window.paint_quad(quad(
                        bounds,
                        Corners::all(px(BUTTON + 5.).min(fits)),
                        transparent_black(),
                        px(2.),
                        color,
                        BorderStyle::Solid,
                    ));
                },
            )
            .absolute()
            .top(outset)
            .bottom(outset)
            .left(outset)
            .right(outset),
        )
}

#[cfg(test)]
mod tests {
    use super::{
        Bounds, DEPTH, Duration, HoverFade, Instant, PANEL_STRENGTH, PressVisual, REST, STATE,
        SurfaceLight, point, px, size,
    };

    #[test]
    fn drag_reflects_the_incident_light_across_both_axes() {
        let direction = SurfaceLight::default();
        let area = Bounds::new(point(px(0.), px(0.)), size(px(30.), px(30.)));
        let mut press = PressVisual {
            amount: 1.,
            position: area.origin,
            pressed_at: Some(Instant::now()),
        };
        let first = press.light(&direction, area, [0.5; 2], 0.7);
        assert!(first.iter().all(|v| *v > 0.5 && *v < 1.));
        press.position = area.bottom_right();
        let moved = press.light(&direction, area, [1.; 2], 0.7);
        for axis in 0..2 {
            assert!((first[axis] + moved[axis] - 1.).abs() < 1e-5);
        }
        press.amount = 0.;
        assert_eq!(press.light(&direction, area, REST, 0.7), REST);
    }

    #[test]
    fn reduced_motion_and_completed_fades_stop_at_the_target() {
        let now = Instant::now();
        let fade = HoverFade::new(0.33, 1., now);
        assert_eq!(fade.eased(now, Duration::ZERO), 1.);
        assert_eq!(fade.eased(now + STATE, STATE), 1.);
        assert!((0.33..1.).contains(&fade.eased(now + STATE / 2, STATE)));
    }

    #[test]
    fn shallow_press_scales_depth_and_tilt_together() {
        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(30.), px(30.)));
        let mut press = PressVisual {
            amount: 1.,
            position: bounds.bottom_right(),
            pressed_at: Some(Instant::now()),
        };
        let full = press.transform(bounds, DEPTH, 1.);
        press.amount = PANEL_STRENGTH;
        let panel = press.transform(bounds, DEPTH, 1.);
        assert_eq!(panel.recession, px(1.2));
        assert!((panel.rotate_x.0 - full.rotate_x.0 * PANEL_STRENGTH).abs() < 1e-6);
        assert!((panel.rotate_y.0 - full.rotate_y.0 * PANEL_STRENGTH).abs() < 1e-6);
    }
}
