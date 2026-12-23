//! Linear timing score for English-to-Chinese conversion (M4).
//!
//! The score is deliberately simple and inspectable: every term is a
//! configurable weight multiplied by a deterministic feature. Safety rules
//! (blacklist, complete-pinyin gate, fast Shift tap) are hard constraints and
//! are not part of the tunable score.

use serde::{Deserialize, Serialize};

use crate::timing::TriggerSnapshot;

/// Timing evidence available when a Shift tap is classified.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct IntentFeatures {
    /// `Shift` down minus the previous key down, in nanoseconds.
    pub gap_ns: Option<u64>,
    /// Whether the tail cluster split passed the timing reliability gate.
    pub reliable: bool,
    /// Variance of log inter-key intervals over the sampled tail letters.
    pub log_variance: Option<f64>,
    /// Median inter-key interval over the sampled tail letters, in milliseconds.
    pub letter_gap_median_ms: Option<f64>,
}

impl IntentFeatures {
    pub fn from_snapshot(snapshot: &TriggerSnapshot) -> Self {
        Self {
            gap_ns: snapshot.gap_ns,
            reliable: snapshot.tail.as_ref().is_some_and(|tail| tail.reliable),
            log_variance: snapshot.tail.as_ref().and_then(|tail| tail.log_variance),
            letter_gap_median_ms: snapshot
                .tail
                .as_ref()
                .and_then(|tail| tail.median_igi_ns)
                .map(|median| median as f64 / 1_000_000.0),
        }
    }
}

/// Tunable parameters for the M4 score.
///
/// `valid_pinyin_weight` is the anchor term: it is only added for a segment
/// that already passed the complete-pinyin gate. The fast-gap guard is a hard
/// constraint (`is_fast_gap`), so no weight can re-enable deletion for an
/// accidental tap.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ScoringConfig {
    /// Gaps below this are treated as an accidental Shift tap: the tap may
    /// switch modes but must never delete document text.
    pub base_gap_ms: u64,
    /// Gaps above this are treated as a pause before switching rather than
    /// typing rhythm.
    pub pinyin_gap_ms: u64,
    pub valid_pinyin_weight: f64,
    pub reliable_weight: f64,
    pub log_variance_weight: f64,
    /// Added when `base_gap_ms <= gap <= pinyin_gap_ms`.
    pub typing_gap_weight: f64,
    /// Added when `gap > pinyin_gap_ms`.
    pub long_gap_weight: f64,
    pub convert_threshold: f64,
    /// Per-user reference inter-key interval, in milliseconds. Used only to
    /// normalize the fixed letter-gap term; the learning algorithm sets it.
    pub typing_reference_ms: f64,
    /// Fixed, non-tunable weight for the normalized letter-gap term.
    pub letter_gap_weight: f64,
}

impl Default for ScoringConfig {
    fn default() -> Self {
        Self {
            base_gap_ms: 80,
            pinyin_gap_ms: 600,
            valid_pinyin_weight: 1.0,
            reliable_weight: 0.0,
            log_variance_weight: 0.0,
            typing_gap_weight: 0.0,
            long_gap_weight: 0.0,
            convert_threshold: 1.0,
            typing_reference_ms: 0.0,
            letter_gap_weight: 0.05,
        }
    }
}

impl ScoringConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.base_gap_ms == 0 {
            return Err("scoring.base_gap_ms must be at least 1; 0 disables the fast-Shift guard".to_owned());
        }
        if self.base_gap_ms > self.pinyin_gap_ms {
            return Err(format!(
                "scoring.base_gap_ms ({}) must not exceed scoring.pinyin_gap_ms ({})",
                self.base_gap_ms, self.pinyin_gap_ms
            ));
        }
        let weights = [
            ("valid_pinyin_weight", self.valid_pinyin_weight),
            ("reliable_weight", self.reliable_weight),
            ("log_variance_weight", self.log_variance_weight),
            ("typing_gap_weight", self.typing_gap_weight),
            ("long_gap_weight", self.long_gap_weight),
            ("convert_threshold", self.convert_threshold),
        ];
        for (name, value) in weights {
            if !value.is_finite() {
                return Err(format!("scoring.{name} must be finite"));
            }
        }
        if !self.typing_reference_ms.is_finite() || self.typing_reference_ms < 0.0 {
            return Err("scoring.typing_reference_ms must be a finite non-negative number".to_owned());
        }
        if !self.letter_gap_weight.is_finite() || self.letter_gap_weight < 0.0 {
            return Err("scoring.letter_gap_weight must be a finite non-negative number".to_owned());
        }
        Ok(())
    }

    /// A Shift tap faster than `base_gap_ms` is an accident: switch modes,
    /// never delete text.
    pub fn is_fast_gap(&self, gap_ns: Option<u64>) -> bool {
        gap_ns.is_some_and(|gap| gap < self.base_gap_ms.saturating_mul(1_000_000))
    }

    /// Scores a segment that already passed the blacklist and complete-pinyin
    /// gates. Timing features are shared by every segment of one trigger.
    pub fn score(&self, features: &IntentFeatures) -> f64 {
        let mut score = self.valid_pinyin_weight;
        if features.reliable {
            score += self.reliable_weight;
        }
        if let Some(log_variance) = features.log_variance {
            score += self.log_variance_weight * log_variance;
        }
        if let Some(gap_ns) = features.gap_ns {
            let gap_ms = gap_ns as f64 / 1_000_000.0;
            // The fast band is rejected by `allows_conversion`; it adds no
            // score term so the config cannot express an unenforceable weight.
            if gap_ms >= self.base_gap_ms as f64 {
                if gap_ms > self.pinyin_gap_ms as f64 {
                    score += self.long_gap_weight;
                } else {
                    score += self.typing_gap_weight;
                }
            }
        }
        if self.typing_reference_ms > 0.0 {
            if let Some(letter_gap_median_ms) = features.letter_gap_median_ms {
                let deviation = (letter_gap_median_ms / self.typing_reference_ms).ln();
                score += self.letter_gap_weight * deviation.clamp(-1.0, 1.0);
            }
        }
        score
    }

    pub fn allows_conversion(&self, features: &IntentFeatures) -> bool {
        !self.is_fast_gap(features.gap_ns) && self.score(features) >= self.convert_threshold
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn features(gap_ms: u64) -> IntentFeatures {
        IntentFeatures {
            gap_ns: Some(gap_ms * 1_000_000),
            reliable: false,
            log_variance: Some(0.0),
            letter_gap_median_ms: None,
        }
    }

    #[test]
    fn default_converts_after_a_normal_gap() {
        let config = ScoringConfig::default();
        assert!(config.allows_conversion(&features(120)));
        assert!(config.allows_conversion(&IntentFeatures::default()));
    }

    #[test]
    fn default_blocks_a_fast_gap() {
        let config = ScoringConfig::default();
        assert!(config.is_fast_gap(Some(79_999_999)));
        assert!(!config.allows_conversion(&features(40)));
        assert!(config.allows_conversion(&features(80)));
    }

    #[test]
    fn gap_bands_add_their_weights() {
        let config = ScoringConfig {
            pinyin_gap_ms: 500,
            typing_gap_weight: 2.0,
            long_gap_weight: -3.0,
            ..ScoringConfig::default()
        };
        assert!((config.score(&features(100)) - 3.0).abs() < 1e-12);
        assert!((config.score(&features(900)) - (-2.0)).abs() < 1e-12);
    }

    #[test]
    fn reliability_and_variance_contribute() {
        let config = ScoringConfig {
            reliable_weight: 0.5,
            log_variance_weight: 2.0,
            ..ScoringConfig::default()
        };
        let features = IntentFeatures {
            gap_ns: Some(120_000_000),
            reliable: true,
            log_variance: Some(0.25),
            letter_gap_median_ms: None,
        };
        assert!((config.score(&features) - 2.0).abs() < 1e-12);
    }

    #[test]
    fn missing_gap_is_not_fast() {
        let config = ScoringConfig::default();
        let features = IntentFeatures {
            gap_ns: None,
            reliable: false,
            log_variance: None,
            letter_gap_median_ms: None,
        };
        assert!(!config.is_fast_gap(features.gap_ns));
        assert!(config.allows_conversion(&features));
    }

    #[test]
    fn validation_rejects_bad_parameters() {
        let config = ScoringConfig {
            base_gap_ms: 0,
            ..ScoringConfig::default()
        };
        assert!(config.validate().is_err());

        let config = ScoringConfig {
            base_gap_ms: 700,
            ..ScoringConfig::default()
        };
        assert!(config.validate().is_err());

        let config = ScoringConfig {
            convert_threshold: f64::NAN,
            ..ScoringConfig::default()
        };
        assert!(config.validate().is_err());
    }

    #[test]
    fn serde_defaults_missing_fields() {
        let parsed: ScoringConfig = serde_json::from_value(json!({ "base_gap_ms": 120 })).expect("config");
        assert_eq!(parsed.base_gap_ms, 120);
        assert_eq!(parsed.convert_threshold, ScoringConfig::default().convert_threshold);
    }
}
