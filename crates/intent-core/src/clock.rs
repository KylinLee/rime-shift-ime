//! Monotonic nanosecond timestamps derived from Win32 `GetMessageTime`.
//!
//! `GetMessageTime` returns a 32-bit millisecond counter that wraps roughly
//! every 49.7 days. The extender widens it to 64-bit nanoseconds and keeps it
//! monotonic when a message timestamp moves backwards without a wrap.

const NANOS_PER_MILLISECOND: u64 = 1_000_000;
const WRAP_THRESHOLD_MS: u64 = 1_u64 << 31;

#[derive(Debug, Default, Clone, Copy)]
pub struct MessageTimeExtender {
    last_raw_ms: Option<u32>,
    elapsed_ns: u64,
}

impl MessageTimeExtender {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn last_ns(&self) -> u64 {
        self.elapsed_ns
    }

    pub fn extend(&mut self, raw_ms: u32) -> u64 {
        let Some(last_raw_ms) = self.last_raw_ms else {
            self.last_raw_ms = Some(raw_ms);
            return self.elapsed_ns;
        };

        let signed_delta = i64::from(raw_ms) - i64::from(last_raw_ms);
        let delta_ms =
            if signed_delta < 0 && u64::from(last_raw_ms).saturating_sub(u64::from(raw_ms)) > WRAP_THRESHOLD_MS {
                // The 32-bit counter wrapped past 2^32 milliseconds.
                signed_delta + (1_i64 << 32)
            } else {
                signed_delta.max(0)
            };

        self.elapsed_ns = self
            .elapsed_ns
            .saturating_add((delta_ms as u64).saturating_mul(NANOS_PER_MILLISECOND));
        self.last_raw_ms = Some(raw_ms);
        self.elapsed_ns
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_sample_starts_at_zero() {
        let mut extender = MessageTimeExtender::new();
        assert_eq!(extender.extend(1_000), 0);
        assert_eq!(extender.last_ns(), 0);
    }

    #[test]
    fn consecutive_samples_keep_millisecond_deltas() {
        let mut extender = MessageTimeExtender::new();
        assert_eq!(extender.extend(100), 0);
        assert_eq!(extender.extend(180), 80 * NANOS_PER_MILLISECOND);
        assert_eq!(extender.extend(430), 330 * NANOS_PER_MILLISECOND);
    }

    #[test]
    fn wraps_at_u32_boundary() {
        let mut extender = MessageTimeExtender::new();
        let first = u32::MAX - 5;
        extender.extend(first);
        extender.extend(u32::MAX);
        assert_eq!(extender.extend(5), 11 * NANOS_PER_MILLISECOND);
    }

    #[test]
    fn backwards_jump_without_wrap_is_clamped() {
        let mut extender = MessageTimeExtender::new();
        extender.extend(1_000);
        let before = extender.last_ns();
        assert_eq!(extender.extend(900), before);
        assert_eq!(extender.extend(950), before + 50 * NANOS_PER_MILLISECOND);
    }
}
