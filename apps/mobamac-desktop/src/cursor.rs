use std::time::{Duration, Instant};

const HOLD: Duration = Duration::from_millis(500);
const PERIOD: f64 = 1.1;

#[derive(Default)]
pub struct CursorMotion {
    since: Option<Instant>,
}

#[derive(Debug, PartialEq)]
pub enum Sample {
    Inactive,
    Hold(Duration),
    Breathe(f32),
}

impl Sample {
    pub fn alpha(&self) -> f32 {
        match self {
            Self::Inactive => 0.34,
            Self::Hold(_) => 1.,
            Self::Breathe(alpha) => *alpha,
        }
    }
}

impl CursorMotion {
    pub fn focus(&mut self, active: bool, now: Instant) {
        if active != self.since.is_some() {
            self.since = active.then_some(now);
        }
    }

    pub fn activity(&mut self, now: Instant) {
        if self.since.is_some() {
            self.since = Some(now);
        }
    }

    pub fn sample(&self, now: Instant) -> Sample {
        let Some(since) = self.since else {
            return Sample::Inactive;
        };
        let elapsed = now.saturating_duration_since(since);
        if elapsed < HOLD {
            return Sample::Hold(HOLD - elapsed);
        }
        let phase = ((elapsed - HOLD).as_secs_f64() % PERIOD) / PERIOD;
        Sample::Breathe(0.6 + 0.4 * (std::f64::consts::TAU * phase).cos() as f32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn holds_then_breathes_and_restarts_on_activity() {
        let now = Instant::now();
        let mut cursor = CursorMotion::default();
        cursor.focus(true, now);
        let at = |ms| now + Duration::from_millis(ms);
        assert_eq!(
            cursor.sample(at(200)),
            Sample::Hold(Duration::from_millis(300))
        );
        assert!((cursor.sample(at(1050)).alpha() - 0.2).abs() < 1e-5);
        assert!((cursor.sample(at(1600)).alpha() - 1.0).abs() < 1e-5);
        cursor.activity(at(1700));
        assert_eq!(
            cursor.sample(at(1800)),
            Sample::Hold(Duration::from_millis(400))
        );
        cursor.focus(false, at(1850));
        cursor.activity(at(1900));
        assert_eq!(cursor.sample(at(2000)), Sample::Inactive);
    }
}
