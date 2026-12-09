use gpui::{prelude::*, *};
use std::time::{Duration, Instant};

/// One-shot, reversible interpolation. No timer survives the last visible frame.
pub(super) struct Transition {
    from: f32,
    target: f32,
    started: Instant,
}

impl Transition {
    pub fn settled(visible: bool) -> Self {
        let target = u8::from(visible) as f32;
        Self {
            from: target,
            target,
            started: Instant::now(),
        }
    }

    pub fn set(&mut self, visible: bool) {
        let target = u8::from(visible) as f32;
        if target != self.target {
            let now = Instant::now();
            self.from = self.sample(now);
            self.target = target;
            self.started = now;
        }
    }

    fn sample(&self, now: Instant) -> f32 {
        let t = (now.duration_since(self.started).as_secs_f32() / 0.16).min(1.);
        self.from + (self.target - self.from) * ease_out_quint()(t)
    }

    pub fn value(&self, w: &Window) -> f32 {
        if self.from == self.target || !w.is_window_active() {
            return self.target;
        }
        self.from + (self.target - self.from) * entrance(self.started, 160, w)
    }
}

pub(super) fn entrance(start: Instant, millis: u32, w: &Window) -> f32 {
    let t = start.elapsed().as_secs_f32() * 1000. / millis as f32;
    if t >= 1. || !w.is_window_active() {
        return 1.;
    }
    w.request_animation_frame();
    ease_out_quint()(t)
}

pub(super) fn tint(base: u32, accent: u32, amount: f32) -> Rgba {
    rgb(base).blend(Rgba {
        a: amount,
        ..rgb(accent)
    })
}

const STEP: Duration = Duration::from_millis(80);
const PETALS: u8 = 8;

#[derive(Default)]
struct SpinnerClock {
    last: Option<Instant>,
    phase: u8,
}

impl SpinnerClock {
    fn sample(&mut self, now: Instant, running: bool) -> u8 {
        if running {
            let last = self.last.get_or_insert(now);
            let elapsed = now.duration_since(*last);
            let steps = elapsed.as_millis() / STEP.as_millis();
            if steps > 0 {
                self.phase = (self.phase + (steps % u128::from(PETALS)) as u8) % PETALS;
                *last = now - Duration::from_nanos((elapsed.as_nanos() % STEP.as_nanos()) as u64);
            }
        } else {
            self.last = None;
        }
        self.phase
    }
}

struct Spinner {
    _activation: Subscription,
    clock: SpinnerClock,
    ticker: Option<Task<()>>,
}

impl Spinner {
    fn new(w: &mut Window, c: &mut Context<Self>) -> Self {
        let activation = c.observe_window_activation(w, |spinner, w, c| {
            if !w.is_window_active() {
                spinner.stop();
            }
            c.notify();
        });
        Self {
            _activation: activation,
            clock: SpinnerClock::default(),
            ticker: None,
        }
    }

    fn stop(&mut self) {
        self.ticker = None;
        self.clock.sample(Instant::now(), false);
    }

    fn frame(&mut self, visible: bool, w: &mut Window, c: &mut Context<Self>) -> u8 {
        if !visible || !w.is_window_active() {
            self.stop();
        } else if self.ticker.is_none() {
            self.clock.sample(Instant::now(), true);
            self.ticker = Some(c.spawn_in(w, async move |weak, cx| {
                let mut timer = Timer::interval(STEP);
                loop {
                    (&mut timer).await;
                    let running = cx.update(|w, cx| {
                        if !w.is_window_active() {
                            return false;
                        }
                        weak.update(cx, |spinner, c| {
                            spinner.clock.sample(Instant::now(), true);
                            c.notify();
                        })
                        .is_ok()
                    });
                    if !matches!(running, Ok(true)) {
                        break;
                    }
                }
            }));
        }
        self.clock.phase
    }
}

// Keep animation notifications inside a view of their own. In particular, ticking
// a tab indicator must not emit a Workspace change and invalidate the FILES list.
#[derive(IntoElement)]
pub(super) struct SpinnerIcon(&'static str);

impl SpinnerIcon {
    pub fn new(id: &'static str) -> Self {
        Self(id)
    }
}

struct SpinnerCanvas;

impl RenderOnce for SpinnerIcon {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        let handle = w.use_keyed_state(self.0, cx, |_, cx| cx.new(|_| SpinnerCanvas));
        handle.read(cx).clone()
    }
}

impl Render for SpinnerCanvas {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        canvas(
            |bounds, w, cx| {
                let visible = bounds.intersects(&w.content_mask().bounds);
                let state = w.use_keyed_state("spinner", cx, Spinner::new);
                state.update(cx, |spinner, c| spinner.frame(visible, w, c))
            },
            |bounds, phase, w, _| {
                let center = bounds.center();
                for petal in 0..PETALS {
                    let angle = f32::from(petal) * std::f32::consts::TAU / f32::from(PETALS);
                    let (x, y) = angle.sin_cos();
                    let age = (phase + PETALS - petal) % PETALS;
                    let color = tint(0x56606e, 0xf0f4fa, 1. - f32::from(age) / 7.);
                    // Overlapping round tips form short radial capsules, including diagonals.
                    for radius in [3.5, 4.3, 5.1] {
                        let origin = center + point(px(x * radius - 1.), px(-y * radius - 1.));
                        let tip = Bounds::new(origin, size(px(2.), px(2.)));
                        w.paint_quad(fill(tip, color).corner_radii(px(1.)));
                    }
                }
            },
        )
        .size(px(14.))
        .flex_shrink_0()
    }
}

#[cfg(test)]
mod spinner_tests {
    use super::SpinnerClock;
    use std::time::Duration;
    use std::time::Instant;

    #[gpui::test]
    fn visible_busy_indicator_stops_on_blur_and_releases_on_completion(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{Context, IntoElement, Render, Window, div, prelude::*};
        use std::{cell::RefCell, rc::Rc};

        struct Busy(bool);
        impl Render for Busy {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().when(self.0, |d| d.child(super::SpinnerIcon::new("busy")))
            }
        }

        let observed = Rc::new(RefCell::new(None));
        let capture = observed.clone();
        let _subscription = cx.update(|app| {
            app.observe_new::<super::Spinner>(move |_, _, c| {
                capture.replace(Some(c.weak_entity()));
            })
        });
        let (view, cx) = cx.add_window_view(|_, _| Busy(true));
        cx.update(|w, _| w.activate_window());
        cx.run_until_parked();
        let state = observed.borrow().clone().expect("spinner mounted");
        let ticking = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, app| state.upgrade().unwrap().read(app).ticker.is_some())
        };
        assert!(ticking(cx));
        cx.deactivate_window();
        assert!(!ticking(cx));
        cx.update(|w, _| w.activate_window());
        cx.run_until_parked();
        assert!(ticking(cx));
        view.update(cx, |v, c| {
            v.0 = false;
            c.notify();
        });
        cx.run_until_parked();
        assert!(state.upgrade().is_none());
    }

    #[test]
    fn spinner_steps_and_wraps() {
        let start = Instant::now();
        let mut clock = SpinnerClock::default();
        assert_eq!(clock.sample(start, true), 0);
        assert_eq!(clock.sample(start + Duration::from_millis(79), true), 0);
        assert_eq!(clock.sample(start + Duration::from_millis(80), true), 1);
        assert_eq!(clock.sample(start + Duration::from_millis(640), true), 0);
    }

    #[test]
    fn spinner_freezes_and_resumes_without_catching_up() {
        let start = Instant::now();
        let mut clock = SpinnerClock::default();
        clock.sample(start, true);
        assert_eq!(clock.sample(start + Duration::from_millis(80), true), 1);
        assert_eq!(clock.sample(start + Duration::from_secs(1), false), 1);
        assert_eq!(clock.sample(start + Duration::from_secs(9), true), 1);
    }
}
