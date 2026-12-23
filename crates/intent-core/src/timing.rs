//! Timing features over the last keystroke cluster.
//!
//! All functions are pure and deterministic. The current defaults are
//! injectable through [`TimingConfig`]; YAML hot reload is wired in a later
//! milestone without changing these signatures.

use serde::{Deserialize, Serialize};

use crate::token_ring::{Token, TokenKind};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TimingConfig {
    /// Minimum number of letter tokens before a split is attempted.
    pub min_letter_samples: usize,
    /// Minimum variance of log inter-key intervals for a trustworthy split.
    pub min_log_variance: f64,
    /// Fallback tail length when clustering is not trustworthy.
    pub fallback_letters: usize,
    /// Minimum letters on each side of a candidate split.
    pub min_segment_letters: usize,
}

impl Default for TimingConfig {
    fn default() -> Self {
        Self {
            min_letter_samples: 5,
            min_log_variance: 0.02,
            fallback_letters: 16,
            min_segment_letters: 2,
        }
    }
}

impl TimingConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.min_letter_samples < 2 {
            return Err("timing.min_letter_samples must be at least 2".to_owned());
        }
        if !self.min_log_variance.is_finite() || self.min_log_variance < 0.0 {
            return Err("timing.min_log_variance must be a finite non-negative number".to_owned());
        }
        if self.fallback_letters == 0 {
            return Err("timing.fallback_letters must be at least 1".to_owned());
        }
        if self.min_segment_letters == 0 {
            return Err("timing.min_segment_letters must be at least 1".to_owned());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Variance {
    pub std_dev: f64,
    pub coefficient: f64,
    pub log_variance: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Breakpoints {
    /// Index of the boundary log-IGI sample. Samples on both sides of it are
    /// modeled as the two clusters; the boundary sample itself is excluded.
    pub split: Option<usize>,
    pub bic_single: f64,
    pub bic_split: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TailCluster {
    /// Index in the supplied tail slice where the last cluster starts.
    pub start_token: usize,
    /// Exclusive end index; currently always the end of the supplied tail.
    pub end_token: usize,
    pub letters: String,
    pub reliable: bool,
    /// Split index in log-IGI space when BIC found one.
    pub split_igi: Option<usize>,
    /// Variance of log inter-key intervals over the sampled tail letters.
    pub log_variance: Option<f64>,
    /// Median inter-key interval over the sampled tail letters, in nanoseconds.
    pub median_igi_ns: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TriggerSnapshot {
    pub trigger_t_ns: u64,
    pub last_key_t_ns: Option<u64>,
    pub gap_ns: Option<u64>,
    pub tail: Option<TailCluster>,
    /// Full token text since the last hard boundary, digits and symbols included.
    pub run_text: Option<String>,
    /// Byte offset in `run_text` where a reliable timing-cluster split starts.
    /// This is boundary evidence only; region selection is lexical.
    pub timing_boundary: Option<usize>,
}

pub fn log_inter_key_intervals(letters: &[Token]) -> Vec<f64> {
    letters
        .windows(2)
        .map(|pair| {
            let delta_ns = pair[1].t_ns.saturating_sub(pair[0].t_ns).max(1);
            (delta_ns as f64).ln()
        })
        .collect()
}

pub fn keystroke_variance(igis_ns: &[u64]) -> Option<Variance> {
    if igis_ns.is_empty() {
        return None;
    }

    let logs: Vec<f64> = igis_ns
        .iter()
        .map(|delta| (*delta).max(1) as f64)
        .map(f64::ln)
        .collect();
    let mean = logs.iter().sum::<f64>() / logs.len() as f64;
    let variance = logs
        .iter()
        .map(|value| {
            let delta = value - mean;
            delta * delta
        })
        .sum::<f64>()
        / logs.len() as f64;
    let std_dev = variance.sqrt();
    Some(Variance {
        std_dev,
        coefficient: if mean.abs() <= f64::EPSILON {
            0.0
        } else {
            std_dev / mean
        },
        log_variance: variance,
    })
}

pub fn breakpoints(log_delta: &[f64], config: &TimingConfig) -> Breakpoints {
    let minimum_side = config.min_segment_letters.saturating_sub(1).max(1);
    let sample_count = log_delta.len();
    if sample_count + 1 < config.min_letter_samples || sample_count < minimum_side.saturating_mul(2) {
        return Breakpoints {
            split: None,
            bic_single: f64::NAN,
            bic_split: None,
        };
    }

    let single_error = sse(log_delta);
    let bic_single = bic(sample_count, 1, single_error);
    let mut best_split = None;
    let mut best_error = f64::INFINITY;

    // `boundary` is a sample index. The gap sample itself is the transition
    // between clusters, so it belongs to neither side.
    for boundary in minimum_side..=(sample_count - minimum_side - 1) {
        let error = sse(&log_delta[..boundary]) + sse(&log_delta[(boundary + 1)..]);
        if error < best_error {
            best_error = error;
            best_split = Some(boundary);
        }
    }

    let bic_split = best_split.map(|_| bic(sample_count, 2, best_error));
    let split = bic_split
        .filter(|split_bic| *split_bic + f64::EPSILON < bic_single)
        .and(best_split);

    Breakpoints {
        split,
        bic_single,
        bic_split,
    }
}

pub fn trigger_gap(trigger_t_ns: u64, last_t_ns: u64) -> u64 {
    trigger_t_ns.saturating_sub(last_t_ns)
}

pub fn normalized_rhythm_vector(igis_ns: &[u64]) -> Option<Vec<f64>> {
    let values: Vec<f64> = igis_ns.iter().map(|delta| *delta as f64).collect();
    let norm = values.iter().map(|value| value * value).sum::<f64>().sqrt();
    if norm <= f64::EPSILON {
        return None;
    }
    Some(values.into_iter().map(|value| value / norm).collect())
}

pub fn tail_cluster(tail: &[Token], config: &TimingConfig) -> Option<TailCluster> {
    let letter_positions: Vec<usize> = tail
        .iter()
        .enumerate()
        .filter(|(_, token)| token.kind == TokenKind::Letter)
        .map(|(index, _)| index)
        .collect();
    if letter_positions.is_empty() {
        return None;
    }

    let letters: Vec<Token> = letter_positions.iter().map(|index| tail[*index]).collect();
    let igis: Vec<u64> = letters
        .windows(2)
        .map(|pair| pair[1].t_ns.saturating_sub(pair[0].t_ns))
        .collect();
    let log_igis = log_inter_key_intervals(&letters);
    let variance = keystroke_variance(&igis);
    let reliable = letters.len() >= config.min_letter_samples
        && variance.is_some_and(|value| value.log_variance >= config.min_log_variance);

    let (start_letter, split_igi) = if reliable {
        let breakpoints = breakpoints(&log_igis, config);
        // Neutral digits and punctuation do not participate in clustering. If
        // the strongest boundary spans neutral tokens, it is an artifact of the
        // payload, not a cluster boundary; keep one cluster instead.
        let split = breakpoints.split.filter(|split| {
            let previous = letter_positions[*split];
            let next = letter_positions[*split + 1];
            previous + 1 == next
        });
        (split.map_or(0, |split| split + 1), split)
    } else {
        (letters.len().saturating_sub(config.fallback_letters), None)
    };

    let start_letter = start_letter.min(letters.len().saturating_sub(1));
    let start_token = letter_positions[start_letter];
    let text = letters[start_letter..].iter().map(|token| token.as_char()).collect();
    let median_igi_ns = median_u64(&igis[start_letter.min(igis.len())..]);

    Some(TailCluster {
        start_token,
        end_token: tail.len(),
        letters: text,
        reliable,
        split_igi,
        log_variance: variance.map(|value| value.log_variance),
        median_igi_ns,
    })
}

fn median_u64(values: &[u64]) -> Option<u64> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    let middle = sorted.len() / 2;
    if sorted.len() % 2 == 0 {
        Some(sorted[middle - 1] / 2 + sorted[middle] / 2)
    } else {
        Some(sorted[middle])
    }
}

fn sse(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mean = values.iter().sum::<f64>() / values.len() as f64;
    values
        .iter()
        .map(|value| {
            let delta = value - mean;
            delta * delta
        })
        .sum()
}

fn bic(sample_count: usize, clusters: usize, error: f64) -> f64 {
    let count = sample_count as f64;
    let penalty = clusters as f64 * count.ln();
    count * (error / count + f64::EPSILON).ln() + penalty
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn letters(text: &str, interval_ms: u64) -> Vec<Token> {
        text.chars()
            .enumerate()
            .map(|(index, ch)| {
                Token::new(
                    ch as u8,
                    index as u64 * interval_ms * 1_000_000,
                    TokenKind::Letter,
                    false,
                )
            })
            .collect()
    }

    #[test]
    fn constant_rhythm_is_not_reliable() {
        let tokens = letters("wozhengzaixiedaima", 80);
        let cluster = tail_cluster(&tokens, &TimingConfig::default()).expect("letters");
        assert!(!cluster.reliable);
        assert_eq!(cluster.letters, "zhengzaixiedaima");
    }

    #[test]
    fn neutral_tokens_do_not_create_a_split() {
        let tokens = [
            ('n', 0_u64),
            ('i', 80),
            ('2', 160),
            ('0', 240),
            ('2', 320),
            ('6', 400),
            ('h', 480),
            ('a', 560),
            ('o', 640),
        ];
        let tail: Vec<Token> = tokens
            .iter()
            .map(|(ch, t_ms)| {
                let kind = if ch.is_ascii_digit() {
                    TokenKind::Digit
                } else {
                    TokenKind::Letter
                };
                Token::new(*ch as u8, *t_ms * 1_000_000, kind, false)
            })
            .collect();
        let cluster = tail_cluster(&tail, &TimingConfig::default()).expect("cluster");
        assert!(cluster.reliable);
        assert_eq!(cluster.start_token, 0);
        assert_eq!(cluster.letters, "nihao");
    }

    #[test]
    fn long_pause_splits_the_last_cluster() {
        let mut tokens = letters("wozheng", 80);
        let mut slow = letters("daima", 300);
        let offset = tokens.last().map_or(0, |token| token.t_ns + 500_000_000);
        for token in &mut slow {
            token.t_ns += offset;
        }
        tokens.extend(slow);

        let cluster = tail_cluster(&tokens, &TimingConfig::default()).expect("letters");
        assert!(cluster.reliable);
        assert_eq!(cluster.letters, "daima");
        assert_eq!(cluster.split_igi, Some(6));
    }

    #[test]
    fn long_pause_after_many_fast_letters() {
        let text = "wozhengzaixiedaima";
        let mut t_ns = 0_u64;
        let mut tokens = Vec::new();
        for (index, ch) in text.chars().enumerate() {
            if index == 13 {
                t_ns += 500_000_000;
            } else if index > 0 {
                t_ns += 80_000_000;
            }
            tokens.push(Token::new(ch as u8, t_ns, TokenKind::Letter, false));
        }

        let cluster = tail_cluster(&tokens, &TimingConfig::default()).expect("letters");
        assert!(cluster.reliable);
        assert_eq!(cluster.letters, "daima");
    }

    #[test]
    fn fallback_keeps_at_most_l_max_letters() {
        let tokens = letters("abcdefghijklmnopqrst", 80);
        let cluster = tail_cluster(&tokens, &TimingConfig::default()).expect("letters");
        assert!(!cluster.reliable);
        assert_eq!(cluster.letters, "efghijklmnopqrst");
        assert_eq!(cluster.start_token, 4);
    }

    #[test]
    fn breakpoints_reject_short_samples() {
        let result = breakpoints(&[1.0, 2.0], &TimingConfig::default());
        assert_eq!(result.split, None);
    }

    #[test]
    fn normalized_vector_has_unit_norm() {
        let vector = normalized_rhythm_vector(&[3, 4]).expect("non-zero");
        let norm = vector.iter().map(|value| value * value).sum::<f64>().sqrt();
        assert!((norm - 1.0).abs() < 1e-12);
        assert_eq!(normalized_rhythm_vector(&[0, 0]), None);
    }

    #[test]
    fn trigger_gap_saturates() {
        assert_eq!(trigger_gap(100, 40), 60);
        assert_eq!(trigger_gap(40, 100), 0);
    }

    proptest! {
        #[test]
        fn breakpoints_stay_inside_the_sample(values in proptest::collection::vec(-20.0_f64..20.0, 0..64)) {
            let result = breakpoints(&values, &TimingConfig::default());
            if let Some(split) = result.split {
                prop_assert!(split > 0);
                prop_assert!(split + 1 < values.len());
                prop_assert!(result.bic_split.is_some());
            }
        }

        #[test]
        fn rhythm_vector_is_unit_length_or_none(values in proptest::collection::vec(0_u64..1_000_000_000, 0..64)) {
            if let Some(vector) = normalized_rhythm_vector(&values) {
                let norm = vector.iter().map(|value| value * value).sum::<f64>().sqrt();
                prop_assert!((norm - 1.0).abs() < 1e-9);
            }
        }
    }
}
