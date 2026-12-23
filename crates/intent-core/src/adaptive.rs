//! Guided adaptive calibration shared by the learning window and the TSF DLL.
//!
//! The learning window records only its own key sequences, then calls
//! [`AdaptiveModel::fit`] with the complete in-memory sample set. The TSF
//! reloads the resulting model through its message window.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::Params;
use crate::scoring::{IntentFeatures, ScoringConfig};
use crate::timing::TimingConfig;

pub const ADAPTIVE_DIR: &str = "rime-shift-ime";
pub const ADAPTIVE_FILE: &str = "adaptive.yaml";
pub const ADAPTIVE_PATH_ENV: &str = "RIME_SHIFT_IME_ADAPTIVE";
pub const MODEL_VERSION: u16 = 1;
pub const DEFAULT_LETTER_GAP_WEIGHT: f64 = 0.05;

pub const WM_LEARNING_COMMAND: u32 = 0x8000 + 2;
pub const LEARNING_MODE_ENGLISH: usize = 0;
pub const LEARNING_MODE_CHINESE: usize = 1;
pub const LEARNING_RELOAD_MODEL: usize = 2;
pub const LEARNING_RESET: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LearningIntent {
    Convert,
    KeepEnglish,
    ConvertSuffix,
}

impl LearningIntent {
    pub fn label(self) -> &'static str {
        match self {
            Self::Convert => "转换为中文",
            Self::KeepEnglish => "保持英文",
            Self::ConvertSuffix => "转换尾部英文",
        }
    }
}

/// One completed learning sequence. Raw key text is never persisted; only
/// timing features and the expected intent reach the model.
#[derive(Debug, Clone, PartialEq)]
pub struct LearningSample {
    pub expected: LearningIntent,
    /// The sample contributes to the per-user timing calibration.
    pub timing_eligible: bool,
    /// The sample contributes to scoring-weight fitting. Used for future
    /// samples that have both Convert and KeepEnglish labels.
    pub scoring_eligible: bool,
    pub trigger_gap_ms: Option<f64>,
    pub letter_gaps_ms: Vec<f64>,
    pub log_variance: Option<f64>,
    pub letter_gap_median_ms: Option<f64>,
}

impl LearningSample {
    pub fn features(&self, timing: &TimingConfig) -> IntentFeatures {
        IntentFeatures {
            gap_ns: self.trigger_gap_ms.map(|ms| (ms * 1_000_000.0) as u64),
            reliable: self.letter_gaps_ms.len() + 1 >= timing.min_letter_samples
                && self
                    .log_variance
                    .is_some_and(|variance| variance >= timing.min_log_variance),
            log_variance: self.log_variance,
            letter_gap_median_ms: self.letter_gap_median_ms,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AdaptiveModel {
    pub version: u16,
    pub timing: TimingConfig,
    pub scoring: ScoringConfig,
    /// Number of samples that contributed to timing calibration.
    pub trained_samples: usize,
    /// Number of samples eligible for scoring-weight fitting.
    pub scoring_samples: usize,
    /// Whether the scoring weights were actually refitted. Timing calibration
    /// can run with one class of samples; weight fitting needs both.
    pub scoring_fitted: bool,
}

impl Default for AdaptiveModel {
    fn default() -> Self {
        Self {
            version: MODEL_VERSION,
            timing: TimingConfig::default(),
            scoring: ScoringConfig::default(),
            trained_samples: 0,
            scoring_samples: 0,
            scoring_fitted: false,
        }
    }
}

impl AdaptiveModel {
    /// Recomputes the model from the complete in-memory sample set.
    ///
    /// Timing calibration and scoring-weight fitting are deliberately separate:
    /// the former always uses all timing-eligible samples, while the latter
    /// only runs when both Convert and KeepEnglish scoring samples exist.
    pub fn fit(samples: &[LearningSample], base: &Params) -> Self {
        let mut timing = base.timing;
        let mut scoring = base.scoring;
        scoring.letter_gap_weight = DEFAULT_LETTER_GAP_WEIGHT;

        let trigger_gaps: Vec<f64> = samples
            .iter()
            .filter(|sample| sample.timing_eligible)
            .filter_map(|sample| sample.trigger_gap_ms)
            .filter(|gap| gap.is_finite() && *gap > 0.0)
            .collect();
        let letter_gaps: Vec<f64> = samples
            .iter()
            .filter(|sample| sample.timing_eligible)
            .flat_map(|sample| sample.letter_gaps_ms.iter().copied())
            .filter(|gap| gap.is_finite() && *gap > 0.0)
            .collect();
        let variances: Vec<f64> = samples
            .iter()
            .filter(|sample| sample.timing_eligible)
            .filter_map(|sample| sample.log_variance)
            .filter(|value| value.is_finite() && *value >= 0.0)
            .collect();
        let letter_counts: Vec<f64> = samples
            .iter()
            .filter(|sample| sample.timing_eligible)
            .map(|sample| (sample.letter_gaps_ms.len() + 1) as f64)
            .collect();

        if !letter_gaps.is_empty() {
            scoring.typing_reference_ms = median(&letter_gaps).clamp(20.0, 500.0);
            // The letter-gap term is signed and clipped to [-1, 1]. Offset the
            // threshold by its maximum negative magnitude so a user typing
            // faster than their own reference can never veto a complete
            // pinyin by rhythm alone. The fast-Shift hard gate is untouched.
            scoring.convert_threshold = (scoring.convert_threshold - DEFAULT_LETTER_GAP_WEIGHT).max(0.0);
        }
        if !variances.is_empty() {
            timing.min_log_variance = percentile(&variances, 0.75).clamp(0.005, 0.2);
        }
        if !letter_counts.is_empty() {
            timing.fallback_letters = percentile(&letter_counts, 0.95).round().clamp(8.0, 24.0) as usize;
        }
        if !trigger_gaps.is_empty() {
            let base_gap = (percentile(&trigger_gaps, 0.05) - 20.0).clamp(40.0, 120.0);
            let pinyin_gap = (percentile(&trigger_gaps, 0.95) * 1.2 + 50.0).clamp(base_gap + 100.0, 1200.0);
            scoring.base_gap_ms = base_gap.round() as u64;
            scoring.pinyin_gap_ms = pinyin_gap.round() as u64;
        }

        let eligible: Vec<&LearningSample> = samples.iter().filter(|sample| sample.scoring_eligible).collect();
        let has_convert = eligible
            .iter()
            .any(|sample| sample.expected != LearningIntent::KeepEnglish);
        let has_keep = eligible
            .iter()
            .any(|sample| sample.expected == LearningIntent::KeepEnglish);
        let scoring_fitted = has_convert && has_keep;
        if scoring_fitted {
            scoring = fit_scoring(&eligible, &timing, scoring);
        }

        Self {
            version: MODEL_VERSION,
            timing,
            scoring,
            trained_samples: samples.iter().filter(|sample| sample.timing_eligible).count(),
            scoring_samples: eligible.len(),
            scoring_fitted,
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.version != MODEL_VERSION {
            return Err(format!("unsupported adaptive model version {}", self.version));
        }
        if (self.scoring.letter_gap_weight - DEFAULT_LETTER_GAP_WEIGHT).abs() > f64::EPSILON {
            return Err("adaptive model letter_gap_weight must stay at 0.05".to_owned());
        }
        self.timing.validate()?;
        self.scoring.validate()?;
        Ok(())
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let yaml = std::fs::read_to_string(path)
            .map_err(|error| format!("could not read adaptive model {}: {error}", path.display()))?;
        let model: Self = serde_yaml::from_str(&yaml).map_err(|error| format!("invalid adaptive model: {error}"))?;
        model.validate()?;
        Ok(model)
    }

    pub fn load_default() -> Option<Self> {
        let path = default_model_path()?;
        if !path.is_file() {
            return None;
        }
        Self::load(&path).ok()
    }

    /// Writes the model next to the user params. The file is intentionally
    /// small; the caller must not persist raw learning samples.
    pub fn save_default(&self) -> Result<PathBuf, String> {
        self.validate()?;
        let path = default_model_path().ok_or_else(|| "LOCALAPPDATA is not set".to_owned())?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("could not create {}: {error}", parent.display()))?;
        }
        let yaml = serde_yaml::to_string(self).map_err(|error| format!("could not serialize model: {error}"))?;
        let temporary = path.with_extension("yaml.tmp");
        std::fs::write(&temporary, yaml)
            .map_err(|error| format!("could not write {}: {error}", temporary.display()))?;
        let _ = std::fs::remove_file(&path);
        std::fs::rename(&temporary, &path).map_err(|error| format!("could not replace {}: {error}", path.display()))?;
        Ok(path)
    }
}

pub fn default_model_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(ADAPTIVE_PATH_ENV) {
        return Some(PathBuf::from(path));
    }
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(base).join(ADAPTIVE_DIR).join(ADAPTIVE_FILE))
}

/// Coordinate update over the scoring weights. Kept separate from timing
/// calibration so adding KeepEnglish samples later cannot disturb the
/// per-user timing reference or gap bands.
fn fit_scoring(samples: &[&LearningSample], timing: &TimingConfig, mut scoring: ScoringConfig) -> ScoringConfig {
    const STEP: f64 = 0.05;
    const LAMBDA: f64 = 20.0;

    let mut best = objective(samples, timing, &scoring, LAMBDA);
    for _ in 0..8 {
        let mut improved = false;
        for axis in 0..5 {
            for direction in [-1.0, 1.0] {
                let mut candidate = scoring;
                match axis {
                    0 => {
                        candidate.typing_gap_weight = (candidate.typing_gap_weight + direction * STEP).clamp(-1.0, 1.0)
                    }
                    1 => candidate.long_gap_weight = (candidate.long_gap_weight + direction * STEP).clamp(-1.0, 1.0),
                    2 => candidate.reliable_weight = (candidate.reliable_weight + direction * STEP).clamp(-1.0, 1.0),
                    3 => {
                        candidate.log_variance_weight =
                            (candidate.log_variance_weight + direction * STEP).clamp(-1.0, 1.0)
                    }
                    _ => candidate.convert_threshold = (candidate.convert_threshold + direction * STEP).clamp(0.2, 2.0),
                }
                if candidate.validate().is_err() {
                    continue;
                }
                let score = objective(samples, timing, &candidate, LAMBDA);
                if score > best + 1e-9 {
                    best = score;
                    scoring = candidate;
                    improved = true;
                }
            }
        }
        if !improved {
            break;
        }
    }
    scoring
}

fn objective(samples: &[&LearningSample], timing: &TimingConfig, scoring: &ScoringConfig, lambda: f64) -> f64 {
    let mut true_conversions = 0.0;
    let mut false_conversions = 0.0;
    let mut convert_labels = 0.0;
    let mut keep_labels = 0.0;
    for sample in samples {
        let features = sample.features(timing);
        let predicts_convert = scoring.allows_conversion(&features);
        match sample.expected {
            LearningIntent::KeepEnglish => {
                keep_labels += 1.0;
                if predicts_convert {
                    false_conversions += 1.0;
                }
            }
            LearningIntent::Convert | LearningIntent::ConvertSuffix => {
                convert_labels += 1.0;
                if predicts_convert {
                    true_conversions += 1.0;
                }
            }
        }
    }
    let recall = if convert_labels > 0.0 {
        true_conversions / convert_labels
    } else {
        0.0
    };
    let false_rate = if keep_labels > 0.0 {
        false_conversions / keep_labels
    } else {
        0.0
    };
    recall - lambda * false_rate
}

fn percentile(values: &[f64], fraction: f64) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    if sorted.is_empty() {
        return 0.0;
    }
    let index = ((sorted.len() - 1) as f64 * fraction.clamp(0.0, 1.0)).round() as usize;
    sorted[index]
}

fn median(values: &[f64]) -> f64 {
    percentile(values, 0.5)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(gap_ms: f64, letters: &[f64], expected: LearningIntent) -> LearningSample {
        LearningSample {
            expected,
            timing_eligible: expected == LearningIntent::Convert,
            scoring_eligible: expected == LearningIntent::Convert,
            trigger_gap_ms: Some(gap_ms),
            letter_gaps_ms: letters.to_vec(),
            log_variance: Some(0.05),
            letter_gap_median_ms: Some(median(letters)),
        }
    }

    #[test]
    fn fits_gap_bands_and_typing_reference_from_all_samples() {
        let params = Params::default();
        let samples = vec![
            sample(140.0, &[80.0, 90.0, 100.0], LearningIntent::Convert),
            sample(220.0, &[100.0, 120.0, 110.0], LearningIntent::Convert),
            sample(300.0, &[120.0, 130.0, 125.0], LearningIntent::Convert),
        ];
        let model = AdaptiveModel::fit(&samples, &params);
        assert_eq!(model.trained_samples, 3);
        assert!(model.scoring.base_gap_ms >= 40);
        assert!(model.scoring.base_gap_ms <= 120);
        assert!(model.scoring.pinyin_gap_ms >= model.scoring.base_gap_ms);
        assert!(model.scoring.typing_reference_ms > 0.0);
        assert_eq!(model.scoring.letter_gap_weight, DEFAULT_LETTER_GAP_WEIGHT);
        model.validate().unwrap();
    }

    #[test]
    fn fixed_letter_gap_term_does_not_change_algorithm_weight() {
        let mut params = Params::default();
        params.scoring.typing_reference_ms = 100.0;
        let sample = sample(140.0, &[80.0, 120.0], LearningIntent::Convert);
        let model = AdaptiveModel::fit(&[sample], &params);
        assert_eq!(model.scoring.letter_gap_weight, 0.05);
    }

    #[test]
    fn missing_samples_keep_defaults() {
        let model = AdaptiveModel::fit(&[], &Params::default());
        assert_eq!(model.trained_samples, 0);
        assert_eq!(model.scoring.letter_gap_weight, 0.05);
        assert!(!model.scoring_fitted);
    }

    #[test]
    fn base_gap_uses_p05_minus_twenty_and_clamps() {
        let params = Params::default();
        let samples = vec![
            sample(100.0, &[80.0], LearningIntent::Convert),
            sample(200.0, &[80.0], LearningIntent::Convert),
            sample(300.0, &[80.0], LearningIntent::Convert),
        ];
        let model = AdaptiveModel::fit(&samples, &params);
        assert_eq!(model.scoring.base_gap_ms, 80);
        assert!(model.scoring.pinyin_gap_ms >= model.scoring.base_gap_ms + 100);
    }

    #[test]
    fn slow_trigger_clamps_base_gap_to_the_safety_ceiling() {
        let samples = vec![sample(900.0, &[80.0], LearningIntent::Convert)];
        let model = AdaptiveModel::fit(&samples, &Params::default());
        assert_eq!(model.scoring.base_gap_ms, 120);
    }

    #[test]
    fn fallback_letters_comes_from_observed_letter_counts() {
        let mut timing_sample = sample(150.0, &[80.0, 90.0], LearningIntent::Convert);
        timing_sample.letter_gaps_ms = vec![80.0; 9];
        let model = AdaptiveModel::fit(&[timing_sample], &Params::default());
        assert_eq!(model.timing.fallback_letters, 10);
    }

    #[test]
    fn scoring_weights_wait_for_both_label_classes() {
        let mut keep = sample(140.0, &[80.0, 90.0], LearningIntent::KeepEnglish);
        keep.scoring_eligible = true;
        let convert = sample(150.0, &[80.0, 90.0], LearningIntent::Convert);
        let model = AdaptiveModel::fit(std::slice::from_ref(&convert), &Params::default());
        assert!(!model.scoring_fitted);
        let model = AdaptiveModel::fit(&[convert, keep], &Params::default());
        assert!(model.scoring_fitted);
    }

    #[test]
    fn model_round_trips_through_yaml() {
        let model = AdaptiveModel::fit(
            &[sample(150.0, &[80.0, 90.0], LearningIntent::Convert)],
            &Params::default(),
        );
        let yaml = serde_yaml::to_string(&model).expect("serialize");
        let parsed: AdaptiveModel = serde_yaml::from_str(&yaml).expect("deserialize");
        assert_eq!(parsed, model);
    }

    #[test]
    fn fast_letter_rhythm_cannot_veto_a_complete_pinyin_conversion() {
        let params = Params::default();
        let sample = LearningSample {
            expected: LearningIntent::Convert,
            timing_eligible: true,
            scoring_eligible: true,
            trigger_gap_ms: Some(150.0),
            letter_gaps_ms: vec![80.0, 90.0],
            log_variance: Some(0.01),
            letter_gap_median_ms: Some(85.0),
        };
        let model = AdaptiveModel::fit(&[sample], &params);
        let features = IntentFeatures {
            gap_ns: Some(150_000_000),
            reliable: false,
            log_variance: Some(0.01),
            letter_gap_median_ms: Some(1.0),
        };
        assert!(model.scoring.allows_conversion(&features));
    }

    #[test]
    fn model_rejects_a_hand_edited_letter_gap_weight() {
        let mut model = AdaptiveModel::fit(&[], &Params::default());
        model.scoring.letter_gap_weight = 0.0;
        assert!(model.validate().is_err());
    }

    #[test]
    fn reliability_gate_counts_the_last_letter_too() {
        let timing = TimingConfig {
            min_letter_samples: 3,
            ..TimingConfig::default()
        };
        let sample = LearningSample {
            expected: LearningIntent::Convert,
            timing_eligible: true,
            scoring_eligible: true,
            trigger_gap_ms: Some(150.0),
            letter_gaps_ms: vec![80.0, 90.0],
            log_variance: Some(0.05),
            letter_gap_median_ms: Some(85.0),
        };
        assert!(sample.features(&timing).reliable);
    }
}
