use gpui::{Bounds, Pixels, Task, Window, fill, point, px, rgba, size};
use std::time::{Duration, Instant};

const FADE: Duration = Duration::from_millis(150);
pub const HOLD: Duration = Duration::from_millis(900);

/// Anchor on the older line so the partially visible bottom line has a
/// nonnegative viewport index, just like every other mouse selection endpoint.
pub fn scroll_pixels(
    offset: usize,
    history: usize,
    shift: f32,
    delta: f32,
    line_height: f32,
) -> (usize, f32) {
    let pixels =
        (offset as f32 * line_height + shift + delta).clamp(0., history as f32 * line_height);
    let anchor = (pixels / line_height).ceil() as usize;
    (anchor, pixels - anchor as f32 * line_height)
}

#[derive(Default)]
pub struct Scrollbar {
    shown: Option<Instant>,
    from: f32,
    fade_at: Option<Instant>,
    pub hovered: bool,
    pub wake: Option<Task<()>>,
}

impl Scrollbar {
    pub fn hide(&mut self) {
        *self = Self::default();
    }

    pub fn reveal(&mut self, now: Instant, hovered: bool) {
        let (alpha, _) = self.sample(now);
        if self.shown.is_none() || self.fade_at.is_some_and(|t| t <= now) {
            self.shown = Some(now);
            self.from = alpha;
        }
        self.hovered = hovered;
        self.fade_at = (!hovered).then(|| now + HOLD);
    }

    fn sample(&self, now: Instant) -> (f32, bool) {
        let Some(shown) = self.shown else {
            return (0., false);
        };
        let progress = |start| {
            (now.saturating_duration_since(start).as_secs_f32() / FADE.as_secs_f32()).min(1.)
        };
        if let Some(start) = self.fade_at.filter(|t| *t <= now) {
            let t = progress(start);
            return ((1. - t).powi(2), t < 1.);
        }
        let t = progress(shown);
        (1. - (1. - self.from) * (1. - t).powi(2), t < 1.)
    }

    pub fn paint(
        &self,
        bounds: Bounds<Pixels>,
        rows: usize,
        offset: f32,
        history: usize,
        window: &mut Window,
    ) {
        let (alpha, animating) = self.sample(Instant::now());
        if history == 0 {
            return;
        }
        if animating {
            window.request_animation_frame();
        }
        if alpha <= 0. {
            return;
        }
        let track = (f32::from(bounds.size.height) - 8.).max(0.);
        let height = (track * rows as f32 / (rows + history) as f32)
            .max(18.)
            .min(track);
        let top = (track - height) * (1. - offset / history as f32).clamp(0., 1.);
        let rect = Bounds::new(
            point(bounds.right() - px(7.), bounds.top() + px(4. + top)),
            size(px(4.), px(height)),
        );
        window
            .paint_quad(fill(rect, rgba(0xc4ccd300 | (alpha * 115.) as u32)).corner_radii(px(2.)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subline_motion_reverses_without_drift_and_clamps_at_edges() {
        assert_eq!(scroll_pixels(0, 4, 0., 3., 18.), (1, -15.));
        assert_eq!(scroll_pixels(1, 4, -15., -2., 18.), (1, -17.));
        assert_eq!(scroll_pixels(1, 4, -17., -9., 18.), (0, 0.));
        assert_eq!(scroll_pixels(2, 4, -5., 200., 18.), (4, 0.));
        assert_eq!(scroll_pixels(0, 0, -3., 5., 18.), (0, 0.));
    }

    #[test]
    fn scrollbar_sleeps_during_hold_and_stops_after_fade() {
        let now = Instant::now();
        let mut bar = Scrollbar::default();
        bar.reveal(now, false);
        assert_eq!(bar.sample(now), (0., true));
        assert_eq!(bar.sample(now + FADE), (1., false));
        assert_eq!(bar.sample(now + HOLD), (1., true));
        assert_eq!(bar.sample(now + HOLD + FADE), (0., false));
        bar.reveal(now + HOLD + FADE, true);
        assert_eq!(bar.sample(now + HOLD * 4), (1., false));
        bar.hide();
        assert_eq!(bar.sample(now + HOLD * 5), (0., false));
    }
}
