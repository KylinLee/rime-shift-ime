//! M4 labeled-trigger evaluation.
//!
//! Evaluation is engine-free: every `Trigger` record already carries the
//! timing features captured at tap time, and every `Label` record carries the
//! human ground truth. The evaluator therefore measures the decision layer
//! only, which is exactly what the tuner searches.

use std::collections::BTreeMap;
use std::error::Error;
use std::path::{Path, PathBuf};

use intent_core::intent::{plan_shift_conversion, IntentConfig};
use intent_core::scoring::IntentFeatures;
use intent_core::trace::{TraceRecord, TriggerLabel};

use crate::trace_io::read_records;

#[derive(Debug, Clone, PartialEq)]
pub struct TriggerSample {
    pub trace: PathBuf,
    pub trigger_index: usize,
    pub ascii_mode: bool,
    pub gap_ns: Option<u64>,
    pub reliable: bool,
    pub log_variance: Option<f64>,
    pub run_text: String,
    pub timing_boundary: Option<usize>,
    pub letters: String,
    pub label: Option<TriggerLabel>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Prediction {
    Convert { deleted_chars: usize },
    KeepEnglish,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Metrics {
    pub traces: usize,
    pub triggers: usize,
    pub labeled_triggers: usize,
    /// Labeled English-to-Chinese triggers: the denominator of FalseDeleteRate.
    pub evaluated_triggers: usize,
    pub convert_labels: usize,
    pub convert_predictions: usize,
    pub true_conversions: usize,
    pub false_deletes: usize,
    pub missed_conversions: usize,
    pub deleted_chars: usize,
    pub false_deleted_chars: usize,
}

impl Metrics {
    pub fn precision(&self) -> Option<f64> {
        (self.convert_predictions > 0).then(|| self.true_conversions as f64 / self.convert_predictions as f64)
    }

    pub fn recall(&self) -> Option<f64> {
        (self.convert_labels > 0).then(|| self.true_conversions as f64 / self.convert_labels as f64)
    }

    /// Primary M4 objective: false-deleting triggers over labeled
    /// English-to-Chinese triggers.
    pub fn false_delete_rate(&self) -> Option<f64> {
        (self.evaluated_triggers > 0).then(|| self.false_deletes as f64 / self.evaluated_triggers as f64)
    }

    /// Severity companion: falsely deleted characters over all deleted
    /// characters.
    pub fn false_delete_char_rate(&self) -> Option<f64> {
        (self.deleted_chars > 0).then(|| self.false_deleted_chars as f64 / self.deleted_chars as f64)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Mismatch {
    pub trace: PathBuf,
    pub trigger_index: usize,
    pub expected: TriggerLabel,
    pub predicted: Prediction,
    pub run_text: String,
    pub gap_ns: Option<u64>,
    pub reliable: bool,
    pub log_variance: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Evaluation {
    pub metrics: Metrics,
    pub mismatches: Vec<Mismatch>,
}

pub fn collect_trace_paths(root: &Path) -> Result<Vec<PathBuf>, Box<dyn Error>> {
    if root.is_file() {
        return Ok(vec![root.to_path_buf()]);
    }
    if !root.is_dir() {
        return Err(format!("trace path does not exist: {}", root.display()).into());
    }
    let mut directories = vec![root.to_path_buf()];
    let mut traces = Vec::new();
    while let Some(directory) = directories.pop() {
        let mut entries: Vec<_> = std::fs::read_dir(&directory)?.collect::<Result<Vec<_>, _>>()?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            if path.is_dir() {
                directories.push(path);
            } else if path.extension().is_some_and(|extension| extension == "jsonl") {
                traces.push(path);
            }
        }
    }
    traces.sort();
    Ok(traces)
}

pub fn load_samples(root: &Path) -> Result<Vec<TriggerSample>, Box<dyn Error>> {
    let paths = collect_trace_paths(root)?;
    let mut samples = Vec::new();
    for path in paths {
        samples.extend(load_trace_samples(&path)?);
    }
    Ok(samples)
}

pub fn load_trace_samples(path: &Path) -> Result<Vec<TriggerSample>, Box<dyn Error>> {
    let records = read_records(path)?;
    let mut trigger_count = 0_usize;
    let mut labels: BTreeMap<usize, TriggerLabel> = BTreeMap::new();
    for (line_number, record) in &records {
        match record {
            TraceRecord::Trigger { .. } => trigger_count += 1,
            TraceRecord::Label { trigger_index, label } => {
                if labels.contains_key(trigger_index) {
                    return Err(format!(
                        "{}:{line_number}: duplicate label for trigger {trigger_index}",
                        path.display()
                    )
                    .into());
                }
                labels.insert(*trigger_index, *label);
            }
            _ => {}
        }
    }
    if let Some(index) = labels.keys().find(|index| **index >= trigger_count) {
        return Err(format!(
            "{}: label references missing trigger {index} (trace has {trigger_count})",
            path.display()
        )
        .into());
    }

    let mut samples = Vec::with_capacity(trigger_count);
    let mut trigger_index = 0_usize;
    for (_, record) in records {
        let TraceRecord::Trigger {
            gap_ns,
            letters,
            reliable,
            ascii_mode,
            run_text,
            timing_boundary,
            log_variance,
            ..
        } = record
        else {
            continue;
        };
        let sample = TriggerSample {
            trace: path.to_path_buf(),
            trigger_index,
            ascii_mode,
            gap_ns,
            reliable,
            log_variance,
            run_text: run_text.unwrap_or_else(|| letters.clone()),
            timing_boundary,
            letters,
            label: labels.get(&trigger_index).copied(),
        };
        samples.push(sample);
        trigger_index += 1;
    }
    Ok(samples)
}

pub fn predict(sample: &TriggerSample, config: &IntentConfig) -> Prediction {
    let features = IntentFeatures {
        gap_ns: sample.gap_ns,
        reliable: sample.reliable,
        log_variance: sample.log_variance,
        letter_gap_median_ms: None,
    };
    let decision = plan_shift_conversion(&sample.run_text, sample.timing_boundary, &features, config);
    match decision.target {
        Some(target) => Prediction::Convert {
            deleted_chars: target.source.len(),
        },
        None => Prediction::KeepEnglish,
    }
}

pub fn evaluate(samples: &[TriggerSample], config: &IntentConfig) -> Evaluation {
    let mut metrics = Metrics {
        traces: samples
            .iter()
            .map(|sample| &sample.trace)
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        triggers: samples.len(),
        ..Metrics::default()
    };
    let mut mismatches = Vec::new();
    for sample in samples {
        if sample.label.is_some() {
            metrics.labeled_triggers += 1;
        }
        if !sample.ascii_mode {
            continue;
        }
        let Some(expected) = sample.label else {
            continue;
        };
        metrics.evaluated_triggers += 1;
        if expected == TriggerLabel::Convert {
            metrics.convert_labels += 1;
        }
        let predicted = predict(sample, config);
        match (expected, predicted) {
            (TriggerLabel::Convert, Prediction::Convert { deleted_chars }) => {
                metrics.convert_predictions += 1;
                metrics.true_conversions += 1;
                metrics.deleted_chars += deleted_chars;
            }
            (TriggerLabel::KeepEnglish, Prediction::Convert { deleted_chars }) => {
                metrics.convert_predictions += 1;
                metrics.false_deletes += 1;
                metrics.deleted_chars += deleted_chars;
                metrics.false_deleted_chars += deleted_chars;
                mismatches.push(Mismatch {
                    trace: sample.trace.clone(),
                    trigger_index: sample.trigger_index,
                    expected,
                    predicted,
                    run_text: sample.run_text.clone(),
                    gap_ns: sample.gap_ns,
                    reliable: sample.reliable,
                    log_variance: sample.log_variance,
                });
            }
            (TriggerLabel::Convert, Prediction::KeepEnglish) => {
                metrics.missed_conversions += 1;
                mismatches.push(Mismatch {
                    trace: sample.trace.clone(),
                    trigger_index: sample.trigger_index,
                    expected,
                    predicted,
                    run_text: sample.run_text.clone(),
                    gap_ns: sample.gap_ns,
                    reliable: sample.reliable,
                    log_variance: sample.log_variance,
                });
            }
            (TriggerLabel::KeepEnglish, Prediction::KeepEnglish) => {}
        }
    }
    Evaluation { metrics, mismatches }
}

pub fn print_report(evaluation: &Evaluation) {
    let metrics = &evaluation.metrics;
    println!(
        "m4 eval: traces={} triggers={} labeled={} evaluated={}",
        metrics.traces, metrics.triggers, metrics.labeled_triggers, metrics.evaluated_triggers
    );
    println!(
        "conversions: labels={} predicted={} tp={} fp={} fn={} precision={} recall={}",
        metrics.convert_labels,
        metrics.convert_predictions,
        metrics.true_conversions,
        metrics.false_deletes,
        metrics.missed_conversions,
        format_rate(metrics.precision()),
        format_rate(metrics.recall())
    );
    println!(
        "false delete: triggers={} rate={} ({} / {})",
        metrics.false_deletes,
        format_rate(metrics.false_delete_rate()),
        metrics.false_deletes,
        metrics.evaluated_triggers
    );
    println!(
        "deleted chars: total={} false={} rate={}",
        metrics.deleted_chars,
        metrics.false_deleted_chars,
        format_rate(metrics.false_delete_char_rate())
    );
    for mismatch in &evaluation.mismatches {
        println!(
            "mismatch: {}#{} expected={:?} predicted={:?} run={:?} gap={:?} reliable={} variance={:?}",
            mismatch.trace.display(),
            mismatch.trigger_index,
            mismatch.expected,
            mismatch.predicted,
            mismatch.run_text,
            mismatch.gap_ns,
            mismatch.reliable,
            mismatch.log_variance
        );
    }
}

fn format_rate(value: Option<f64>) -> String {
    value.map_or_else(|| "n/a".to_owned(), |value| format!("{:.3}%", value * 100.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(trigger_index: usize, run_text: &str, gap_ms: u64, reliable: bool, label: TriggerLabel) -> TriggerSample {
        TriggerSample {
            trace: PathBuf::from("synthetic.jsonl"),
            trigger_index,
            ascii_mode: true,
            gap_ns: Some(gap_ms * 1_000_000),
            reliable,
            log_variance: Some(0.1),
            run_text: run_text.to_owned(),
            timing_boundary: None,
            letters: run_text.to_owned(),
            label: Some(label),
        }
    }

    #[test]
    fn fast_gap_is_a_true_negative_not_a_false_delete() {
        let samples = [sample(0, "nihao", 40, false, TriggerLabel::KeepEnglish)];
        let evaluation = evaluate(&samples, &IntentConfig::default());
        assert_eq!(evaluation.metrics.false_deletes, 0);
        assert_eq!(evaluation.metrics.missed_conversions, 0);
        assert!(evaluation.mismatches.is_empty());
        assert_eq!(evaluation.metrics.false_delete_rate(), Some(0.0));
    }

    #[test]
    fn converting_a_keep_english_label_counts_as_false_delete() {
        let samples = [sample(0, "nihao", 140, false, TriggerLabel::KeepEnglish)];
        let evaluation = evaluate(&samples, &IntentConfig::default());
        assert_eq!(evaluation.metrics.false_deletes, 1);
        assert_eq!(evaluation.metrics.false_deleted_chars, 5);
        assert_eq!(evaluation.metrics.deleted_chars, 5);
        assert_eq!(evaluation.metrics.false_delete_rate(), Some(1.0));
        assert_eq!(evaluation.metrics.false_delete_char_rate(), Some(1.0));
        assert_eq!(evaluation.mismatches.len(), 1);
    }

    #[test]
    fn english_prefix_counts_only_the_deleted_suffix() {
        let samples = [sample(0, "printnihao", 140, false, TriggerLabel::Convert)];
        let evaluation = evaluate(&samples, &IntentConfig::default());
        assert_eq!(evaluation.metrics.true_conversions, 1);
        assert_eq!(evaluation.metrics.deleted_chars, 5);
    }

    #[test]
    fn blacklisted_pinyin_is_a_missed_conversion() {
        let samples = [sample(0, "map", 140, false, TriggerLabel::Convert)];
        let evaluation = evaluate(&samples, &IntentConfig::default());
        assert_eq!(evaluation.metrics.missed_conversions, 1);
        assert_eq!(evaluation.metrics.recall(), Some(0.0));
    }

    #[test]
    fn non_english_triggers_are_not_evaluated() {
        let mut chinese = sample(0, "nihao", 140, false, TriggerLabel::Convert);
        chinese.ascii_mode = false;
        let evaluation = evaluate(&[chinese], &IntentConfig::default());
        assert_eq!(evaluation.metrics.labeled_triggers, 1);
        assert_eq!(evaluation.metrics.evaluated_triggers, 0);
        assert_eq!(evaluation.metrics.recall(), None);
    }

    #[test]
    fn unlabeled_triggers_are_ignored() {
        let mut unlabeled = sample(0, "nihao", 140, false, TriggerLabel::Convert);
        unlabeled.label = None;
        let evaluation = evaluate(&[unlabeled], &IntentConfig::default());
        assert_eq!(evaluation.metrics.triggers, 1);
        assert_eq!(evaluation.metrics.evaluated_triggers, 0);
    }

    #[test]
    fn m4_fixture_traces_are_clean_under_default_config() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../traces/intent_eval");
        let samples = load_samples(&root).expect("M4 fixture traces");
        let evaluation = evaluate(&samples, &IntentConfig::default());
        assert_eq!(evaluation.metrics.traces, 12);
        assert_eq!(evaluation.metrics.evaluated_triggers, 12);
        assert_eq!(evaluation.metrics.convert_labels, 5);
        assert_eq!(evaluation.metrics.false_deletes, 0);
        assert_eq!(evaluation.metrics.missed_conversions, 0);
        assert_eq!(evaluation.metrics.recall(), Some(1.0));
        assert!(evaluation.mismatches.is_empty());
    }
}
