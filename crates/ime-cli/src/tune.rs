//! M4 coordinate-descent tuner for scoring parameters.
//!
//! The search is deliberately small and deterministic. It only tunes scoring
//! parameters; timing clustering parameters change the feature extraction and
//! are calibrated in a later pass. Two hard guards implement the plan's rule
//! that no parameter change may increase false deletions:
//!
//! 1. The number of falsely deleted triggers must not rise.
//! 2. The number of falsely deleted characters must not rise.
//!
//! The objective `recall - lambda * false_delete_rate` is only compared among
//! candidates that pass both guards.

use intent_core::config::Params;
use intent_core::scoring::ScoringConfig;

use crate::eval::{evaluate, Metrics, TriggerSample};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TuningOptions {
    pub lambda: f64,
    pub max_passes: usize,
}

impl Default for TuningOptions {
    fn default() -> Self {
        Self {
            lambda: 20.0,
            max_passes: 6,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Iteration {
    pub pass: usize,
    pub axis: &'static str,
    pub previous: ScoringConfig,
    pub accepted: ScoringConfig,
    pub metrics: Metrics,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TuningResult {
    pub baseline: Params,
    pub best: Params,
    pub m3_parity_metrics: Metrics,
    pub baseline_metrics: Metrics,
    pub best_metrics: Metrics,
    pub iterations: Vec<Iteration>,
    pub passes: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Axis {
    BaseGap,
    PinyinGap,
    ReliableWeight,
    LogVarianceWeight,
    TypingGapWeight,
    LongGapWeight,
    Threshold,
}

impl Axis {
    const ALL: [Self; 7] = [
        Self::BaseGap,
        Self::PinyinGap,
        Self::ReliableWeight,
        Self::LogVarianceWeight,
        Self::TypingGapWeight,
        Self::LongGapWeight,
        Self::Threshold,
    ];

    const fn name(self) -> &'static str {
        match self {
            Self::BaseGap => "base_gap_ms",
            Self::PinyinGap => "pinyin_gap_ms",
            Self::ReliableWeight => "reliable_weight",
            Self::LogVarianceWeight => "log_variance_weight",
            Self::TypingGapWeight => "typing_gap_weight",
            Self::LongGapWeight => "long_gap_weight",
            Self::Threshold => "convert_threshold",
        }
    }
}

const BASE_GAP_CANDIDATES_MS: &[u64] = &[40, 60, 80, 100, 120, 150, 200, 300];
const PINYIN_GAP_CANDIDATES_MS: &[u64] = &[300, 400, 500, 600, 800, 1000, 1500, 2000];
const WEIGHT_CANDIDATES: &[f64] = &[-2.0, -1.0, -0.5, -0.25, 0.0, 0.25, 0.5, 1.0, 2.0];
const VARIANCE_CANDIDATES: &[f64] = &[-4.0, -2.0, -1.0, -0.5, 0.0, 0.5, 1.0, 2.0, 4.0, 8.0];
const THRESHOLD_CANDIDATES: &[f64] = &[0.0, 0.5, 1.0, 1.5, 2.0, 3.0, 4.0];

pub fn tune(samples: &[TriggerSample], initial: &Params, options: TuningOptions) -> TuningResult {
    let baseline = initial.clone();
    let baseline_config = baseline.intent_config();
    let baseline_evaluation = evaluate(samples, &baseline_config);
    let m3_parity_params = {
        let mut parity = baseline.clone();
        parity.scoring = ScoringConfig {
            base_gap_ms: 0,
            ..ScoringConfig::default()
        };
        parity
    };
    let m3_parity_metrics = evaluate(samples, &m3_parity_params.intent_config()).metrics;
    let mut best_params = baseline.clone();
    let mut best_metrics = baseline_evaluation.metrics;
    let mut best_objective = objective(&best_metrics, options.lambda);
    let mut iterations = Vec::new();
    let mut passes = 0_usize;

    for pass in 1..=options.max_passes {
        passes = pass;
        let mut improved = false;
        for axis in Axis::ALL {
            let configs = candidate_configs(axis, &best_params.scoring);
            for candidate in configs {
                if candidate == best_params.scoring || candidate.validate().is_err() {
                    continue;
                }
                let mut params = best_params.clone();
                params.scoring = candidate;
                let evaluation = evaluate(samples, &params.intent_config());
                let metrics = evaluation.metrics;
                if !guards_hold(&metrics, &best_metrics) {
                    continue;
                }
                let candidate_objective = objective(&metrics, options.lambda);
                if candidate_objective <= best_objective + 1e-12 {
                    continue;
                }
                iterations.push(Iteration {
                    pass,
                    axis: axis.name(),
                    previous: best_params.scoring,
                    accepted: candidate,
                    metrics,
                });
                best_params = params;
                best_metrics = metrics;
                best_objective = candidate_objective;
                improved = true;
                break;
            }
        }
        if !improved {
            break;
        }
    }

    TuningResult {
        baseline,
        best: best_params,
        m3_parity_metrics,
        baseline_metrics: baseline_evaluation.metrics,
        best_metrics,
        iterations,
        passes,
    }
}

fn candidate_configs(axis: Axis, current: &ScoringConfig) -> Vec<ScoringConfig> {
    let mut configs = vec![*current];
    match axis {
        Axis::BaseGap => {
            configs.extend(
                BASE_GAP_CANDIDATES_MS
                    .iter()
                    .filter(|value| **value <= current.pinyin_gap_ms)
                    .map(|value| ScoringConfig {
                        base_gap_ms: *value,
                        ..*current
                    }),
            );
        }
        Axis::PinyinGap => {
            configs.extend(
                PINYIN_GAP_CANDIDATES_MS
                    .iter()
                    .filter(|value| **value >= current.base_gap_ms)
                    .map(|value| ScoringConfig {
                        pinyin_gap_ms: *value,
                        ..*current
                    }),
            );
        }
        Axis::ReliableWeight => {
            configs.extend(WEIGHT_CANDIDATES.iter().map(|value| ScoringConfig {
                reliable_weight: *value,
                ..*current
            }));
        }
        Axis::LogVarianceWeight => {
            configs.extend(VARIANCE_CANDIDATES.iter().map(|value| ScoringConfig {
                log_variance_weight: *value,
                ..*current
            }));
        }
        Axis::TypingGapWeight => {
            configs.extend(WEIGHT_CANDIDATES.iter().map(|value| ScoringConfig {
                typing_gap_weight: *value,
                ..*current
            }));
        }
        Axis::LongGapWeight => {
            configs.extend(WEIGHT_CANDIDATES.iter().map(|value| ScoringConfig {
                long_gap_weight: *value,
                ..*current
            }));
        }
        Axis::Threshold => {
            configs.extend(THRESHOLD_CANDIDATES.iter().map(|value| ScoringConfig {
                convert_threshold: *value,
                ..*current
            }));
        }
    }
    configs.sort_by(|left, right| parameter_order(*left, *right));
    configs.dedup();
    configs
}

/// Stable parameter ordering keeps the search and its report deterministic.
fn parameter_order(left: ScoringConfig, right: ScoringConfig) -> std::cmp::Ordering {
    left.base_gap_ms
        .cmp(&right.base_gap_ms)
        .then(left.pinyin_gap_ms.cmp(&right.pinyin_gap_ms))
        .then(left.reliable_weight.total_cmp(&right.reliable_weight))
        .then(left.log_variance_weight.total_cmp(&right.log_variance_weight))
        .then(left.typing_gap_weight.total_cmp(&right.typing_gap_weight))
        .then(left.long_gap_weight.total_cmp(&right.long_gap_weight))
        .then(left.convert_threshold.total_cmp(&right.convert_threshold))
}

fn guards_hold(candidate: &Metrics, best: &Metrics) -> bool {
    candidate.false_deletes <= best.false_deletes && candidate.false_deleted_chars <= best.false_deleted_chars
}

fn objective(metrics: &Metrics, lambda: f64) -> f64 {
    metrics.recall().unwrap_or(0.0) - lambda * metrics.false_delete_rate().unwrap_or(0.0)
}

pub fn render_report(result: &TuningResult) -> String {
    let mut report = String::new();
    report.push_str("# M4 tuning report\n\n");
    report.push_str(&format!(
        "Dataset: labeled English-to-Chinese triggers={}, convert labels={}.\n\n",
        result.baseline_metrics.evaluated_triggers, result.baseline_metrics.convert_labels
    ));
    report.push_str("| metric | M3 parity | M4 baseline | tuned |\n");
    report.push_str("| --- | ---: | ---: | ---: |\n");
    report.push_str(&metric_row(
        "precision",
        result.m3_parity_metrics.precision(),
        result.baseline_metrics.precision(),
        result.best_metrics.precision(),
    ));
    report.push_str(&metric_row(
        "recall",
        result.m3_parity_metrics.recall(),
        result.baseline_metrics.recall(),
        result.best_metrics.recall(),
    ));
    report.push_str(&metric_row(
        "false delete rate",
        result.m3_parity_metrics.false_delete_rate(),
        result.baseline_metrics.false_delete_rate(),
        result.best_metrics.false_delete_rate(),
    ));
    report.push_str(&metric_row(
        "false delete char rate",
        result.m3_parity_metrics.false_delete_char_rate(),
        result.baseline_metrics.false_delete_char_rate(),
        result.best_metrics.false_delete_char_rate(),
    ));
    report.push('\n');
    report.push_str(&format!(
        "Search: coordinate descent, {} pass(es), {} accepted step(s).\n\n",
        result.passes,
        result.iterations.len()
    ));
    if result.iterations.is_empty() {
        report.push_str("No accepted step: the baseline already satisfies the false-delete guard.\n");
    } else {
        report.push_str("| pass | axis | change | recall | false delete rate |\n");
        report.push_str("| ---: | --- | --- | ---: | ---: |\n");
        for iteration in &result.iterations {
            report.push_str(&format!(
                "| {} | {} | {} -> {} | {} | {} |\n",
                iteration.pass,
                iteration.axis,
                axis_value(iteration.axis, &iteration.previous),
                axis_value(iteration.axis, &iteration.accepted),
                format_rate(iteration.metrics.recall()),
                format_rate(iteration.metrics.false_delete_rate())
            ));
        }
    }
    report.push_str(
        "\nGuard: a candidate is accepted only when neither false-deleted triggers nor \
         false-deleted characters increase. Timing clustering parameters are held fixed in this pass.\n",
    );
    report
}

fn metric_row(name: &str, m3: Option<f64>, baseline: Option<f64>, tuned: Option<f64>) -> String {
    format!(
        "| {name} | {} | {} | {} |\n",
        format_rate(m3),
        format_rate(baseline),
        format_rate(tuned)
    )
}

fn format_rate(value: Option<f64>) -> String {
    value.map_or_else(|| "n/a".to_owned(), |value| format!("{:.3}%", value * 100.0))
}

fn axis_value(axis: &str, config: &ScoringConfig) -> String {
    match axis {
        "base_gap_ms" => config.base_gap_ms.to_string(),
        "pinyin_gap_ms" => config.pinyin_gap_ms.to_string(),
        "reliable_weight" => format!("{:.3}", config.reliable_weight),
        "log_variance_weight" => format!("{:.3}", config.log_variance_weight),
        "typing_gap_weight" => format!("{:.3}", config.typing_gap_weight),
        "long_gap_weight" => format!("{:.3}", config.long_gap_weight),
        "convert_threshold" => format!("{:.3}", config.convert_threshold),
        other => format!("<{other}>"),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use intent_core::trace::TriggerLabel;

    use super::*;

    fn sample(trigger_index: usize, run_text: &str, gap_ms: u64, label: TriggerLabel) -> TriggerSample {
        TriggerSample {
            trace: PathBuf::from("synthetic.jsonl"),
            trigger_index,
            ascii_mode: true,
            gap_ns: Some(gap_ms * 1_000_000),
            reliable: false,
            log_variance: Some(0.1),
            run_text: run_text.to_owned(),
            timing_boundary: None,
            letters: run_text.to_owned(),
            label: Some(label),
        }
    }

    #[test]
    fn perfect_baseline_stays_unchanged() {
        let samples = [
            sample(0, "nihao", 140, TriggerLabel::Convert),
            sample(1, "map", 140, TriggerLabel::KeepEnglish),
            sample(2, "nihao", 40, TriggerLabel::KeepEnglish),
        ];
        let result = tune(&samples, &Params::default(), TuningOptions::default());
        assert_eq!(result.best.scoring, Params::default().scoring);
        assert!(result.iterations.is_empty());
        assert_eq!(result.best_metrics.false_deletes, 0);
        assert_eq!(result.best_metrics.recall(), Some(1.0));
    }

    #[test]
    fn guard_rejects_recall_gain_that_adds_false_deletes() {
        let mut baseline = Params::default();
        baseline.scoring.convert_threshold = 3.0;
        let samples = [
            sample(0, "nihao", 140, TriggerLabel::Convert),
            sample(1, "daima", 140, TriggerLabel::KeepEnglish),
        ];
        let result = tune(&samples, &baseline, TuningOptions::default());
        assert_eq!(result.best_metrics.false_deletes, 0);
        assert_eq!(result.best_metrics.deleted_chars, 0);
        assert_eq!(result.best_metrics.recall(), Some(0.0));
    }

    #[test]
    fn tuner_can_trade_recall_for_zero_false_deletes() {
        let samples = [
            sample(0, "nihao", 140, TriggerLabel::Convert),
            sample(1, "daima", 140, TriggerLabel::KeepEnglish),
        ];
        let result = tune(&samples, &Params::default(), TuningOptions::default());
        assert_eq!(result.baseline_metrics.false_deletes, 1);
        assert_eq!(result.best_metrics.false_deletes, 0);
        assert_ne!(result.best.scoring, Params::default().scoring);
        assert_eq!(result.best_metrics.recall(), Some(0.0));
    }

    #[test]
    fn search_is_deterministic() {
        let samples = [
            sample(0, "nihao", 140, TriggerLabel::Convert),
            sample(1, "daima", 900, TriggerLabel::KeepEnglish),
        ];
        let first = tune(&samples, &Params::default(), TuningOptions::default());
        let second = tune(&samples, &Params::default(), TuningOptions::default());
        assert_eq!(first, second);
    }

    #[test]
    fn report_contains_both_metric_columns() {
        let samples = [sample(0, "nihao", 140, TriggerLabel::Convert)];
        let result = tune(&samples, &Params::default(), TuningOptions::default());
        let report = render_report(&result);
        assert!(
            report.contains("| metric | M3 parity | M4 baseline | tuned |"),
            "{report}"
        );
        assert!(report.contains("false delete rate"), "{report}");
    }

    #[test]
    fn m4_fixtures_show_the_fast_gap_guard_beats_m3_parity() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../traces/intent_eval");
        let samples = crate::eval::load_samples(&root).expect("M4 fixture traces");
        let result = tune(&samples, &Params::default(), TuningOptions::default());
        assert!(result.m3_parity_metrics.false_deletes > 0);
        assert_eq!(result.baseline_metrics.false_deletes, 0);
        assert_eq!(result.best_metrics.false_deletes, 0);
        assert_eq!(result.best_metrics.recall(), Some(1.0));
    }
}
