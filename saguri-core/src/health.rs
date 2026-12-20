//! Engine suspension, exponential backoff and circuit breaking (§3.5).

use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Success,
    Empty,
    AccessDenied, // includes CAPTCHA
    RateLimited,  // HTTP 429
    Error,        // timeout / parse / HTTP error — circuit-breaker input
}

/// Backoff ladder for hard blocks: 1 h → 6 h → 24 h → 7 d cap.
pub const HARD_BACKOFF_SECS: &[u64] = &[3600, 21_600, 86_400, 604_800];
pub const RATE_LIMIT_SECS: u64 = 300;
pub const EMPTY_LIMIT: usize = 8;
pub const EMPTY_COOLDOWN_SECS: u64 = 300;
pub const CIRCUIT_MIN_CALLS: usize = 10;
pub const CIRCUIT_ERROR_RATE: f64 = 0.5;
pub const CIRCUIT_OPEN_SECS: u64 = 300;

#[derive(Debug, Clone)]
pub struct EngineHealth {
    pub calls: usize,
    pub errors: usize,
    pub empty_streak: usize,
    pub hard_blocks: usize,
    suspended_until: Option<Instant>,
    suspended_reason: String,
}

impl Default for EngineHealth {
    fn default() -> Self {
        Self {
            calls: 0,
            errors: 0,
            empty_streak: 0,
            hard_blocks: 0,
            suspended_until: None,
            suspended_reason: String::new(),
        }
    }
}

impl EngineHealth {
    pub fn is_suspended(&self) -> bool {
        self.suspended_until.map(|t| t > Instant::now()).unwrap_or(false)
    }
    pub fn suspension(&self) -> Option<(String, u64)> {
        if self.is_suspended() {
            let remain = self
                .suspended_until
                .map(|t| t.saturating_duration_since(Instant::now()).as_secs())
                .unwrap_or(0);
            Some((self.suspended_reason.clone(), remain))
        } else {
            None
        }
    }
    fn suspend(&mut self, dur: Duration, reason: &str) {
        self.suspended_until = Some(Instant::now() + dur);
        self.suspended_reason = reason.to_string();
    }
    pub fn record(&mut self, outcome: Outcome) {
        self.calls += 1;
        match outcome {
            Outcome::Success => {
                self.empty_streak = 0;
            }
            Outcome::Empty => {
                self.empty_streak += 1;
                if self.empty_streak >= EMPTY_LIMIT {
                    self.empty_streak = 0;
                    self.suspend(
                        Duration::from_secs(EMPTY_COOLDOWN_SECS),
                        "empty-result streak rest",
                    );
                }
            }
            Outcome::AccessDenied => {
                self.hard_blocks += 1;
                let idx = (self.hard_blocks - 1).min(HARD_BACKOFF_SECS.len() - 1);
                self.suspend(
                    Duration::from_secs(HARD_BACKOFF_SECS[idx]),
                    "access denied / CAPTCHA backoff",
                );
            }
            Outcome::RateLimited => {
                self.suspend(Duration::from_secs(RATE_LIMIT_SECS), "rate limited (429)");
            }
            Outcome::Error => {
                self.errors += 1;
            }
        }
        // The circuit condition is a property of the call history, not
        // of the latest outcome: evaluate it on every record, so a rate
        // crossed as the minimum-call floor is reached opens the breaker
        // even when the crossing record is a success.
        if self.calls >= CIRCUIT_MIN_CALLS
            && (self.errors as f64) / (self.calls as f64) > CIRCUIT_ERROR_RATE
            && !self.is_suspended()
        {
            self.suspend(
                Duration::from_secs(CIRCUIT_OPEN_SECS),
                "circuit breaker open (statistical)",
            );
        }
    }
    /// Test hook: force a suspension state without waiting.
    pub fn force_suspend(&mut self, dur: Duration, reason: &str) {
        self.suspend(dur, reason);
    }
}
