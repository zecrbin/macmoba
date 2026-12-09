use gpui::{prelude::*, *};
use std::time::{Duration, Instant};

const ENTER: Duration = Duration::from_millis(150);
const HOLD: Duration = Duration::from_millis(1800);
const EXIT: Duration = Duration::from_millis(200);

fn phase(elapsed: Duration) -> Option<(f32, bool)> {
    if elapsed < ENTER {
        let t = elapsed.as_secs_f32() / ENTER.as_secs_f32();
        Some((1. - (1. - t).powi(3), true))
    } else if elapsed < ENTER + HOLD {
        Some((1., false))
    } else if elapsed < ENTER + HOLD + EXIT {
        let t = (elapsed - ENTER - HOLD).as_secs_f32() / EXIT.as_secs_f32();
        Some((1. - t, true))
    } else {
        None
    }
}

pub(super) struct Toast {
    current: Option<(SharedString, Instant)>,
    wake: Option<Task<()>>,
    active: bool,
    _activation: Subscription,
}

impl Toast {
    pub fn new(w: &mut Window, c: &mut Context<Self>) -> Self {
        Self {
            current: None,
            wake: None,
            active: w.is_window_active(),
            _activation: c.observe_window_activation(w, |view, w, c| {
                view.active = w.is_window_active();
                if !view.active {
                    view.current = None;
                    view.wake = None;
                }
                c.notify();
            }),
        }
    }

    pub fn show(&mut self, message: String, c: &mut Context<Self>) {
        if self.active {
            self.current = Some((message.into(), c.background_executor().now()));
            let delay = c.background_executor().timer(ENTER + HOLD);
            self.wake = Some(c.spawn(async move |view, c| {
                delay.await;
                let _ = view.update(c, |_, c| c.notify());
            }));
            c.notify();
        }
    }
}

impl Render for Toast {
    fn render(&mut self, w: &mut Window, c: &mut Context<Self>) -> impl IntoElement {
        let layer = div()
            .absolute()
            .bottom(px(38.))
            .left_0()
            .right_0()
            .flex()
            .justify_center();
        let Some((message, start)) = &self.current else {
            return layer;
        };
        let Some((opacity, moving)) = phase(c.background_executor().now() - *start) else {
            self.current = None;
            self.wake = None;
            return layer;
        };
        if moving && w.is_window_active() {
            w.request_animation_frame();
        }
        layer.child(
            div()
                .relative()
                .top(px(5. * (1. - opacity)))
                .opacity(opacity)
                .rounded_full()
                .border_1()
                .border_color(rgb(0x596779))
                .bg(rgb(0x242c37))
                .text_color(rgb(0xf2f5f8))
                .text_xs()
                .px_3()
                .py_1()
                .child(message.clone()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Duration, phase};

    #[gpui::test]
    fn new_notice_replaces_old_notice_and_blur_releases_timer(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(super::Toast::new);
        cx.update(|w, _| w.activate_window());
        cx.run_until_parked();
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.show("first".into(), cx);
                view.show("second".into(), cx);
                assert_eq!(view.current.as_ref().unwrap().0.as_ref(), "second");
                assert!(view.wake.is_some());
            })
        });
        cx.deactivate_window();
        cx.update(|_, cx| {
            assert!(view.read(cx).current.is_none());
            assert!(view.read(cx).wake.is_none());
        });
    }

    #[test]
    fn toast_only_requests_frames_during_entry_and_exit() {
        for (millis, frames) in [
            (0, true),
            (149, true),
            (150, false),
            (1949, false),
            (1950, true),
            (2149, true),
        ] {
            assert_eq!(phase(Duration::from_millis(millis)).unwrap().1, frames);
        }
        assert_eq!(phase(Duration::from_millis(150)), Some((1., false)));
        assert_eq!(phase(Duration::from_millis(2050)), Some((0.5, true)));
        assert_eq!(phase(Duration::from_millis(2150)), None);
    }
}
