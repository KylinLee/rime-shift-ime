//! Interactive ground-truth annotation for recorded Shift triggers.
//!
//! The recorder never invents a label. This tool replays the recorded trigger
//! context in the terminal and appends `label` records for the tuner.

use std::collections::BTreeMap;
use std::error::Error;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;

use intent_core::trace::{TraceRecord, TriggerLabel};

use crate::trace_io::read_records;

#[derive(Debug, Clone, PartialEq)]
struct TriggerInfo {
    t_ns: u64,
    ascii_mode: bool,
    gap_ns: Option<u64>,
    letters: String,
    run_text: String,
    timing_boundary: Option<usize>,
    reliable: bool,
    log_variance: Option<f64>,
}

pub fn run(path: &Path, out: &Path) -> Result<(), Box<dyn Error>> {
    let records = read_records(path)?;
    let mut triggers = Vec::new();
    let mut labels = BTreeMap::new();
    for (line_number, record) in &records {
        match record {
            TraceRecord::Trigger {
                t_ns,
                gap_ns,
                letters,
                reliable,
                ascii_mode,
                run_text,
                timing_boundary,
                log_variance,
            } => triggers.push(TriggerInfo {
                t_ns: *t_ns,
                ascii_mode: *ascii_mode,
                gap_ns: *gap_ns,
                letters: letters.clone(),
                run_text: run_text.clone().unwrap_or_else(|| letters.clone()),
                timing_boundary: *timing_boundary,
                reliable: *reliable,
                log_variance: *log_variance,
            }),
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
    if triggers.is_empty() {
        return Err(format!("{}: trace has no triggers", path.display()).into());
    }
    if let Some(index) = labels.keys().find(|index| **index >= triggers.len()) {
        return Err(format!(
            "{}: label references missing trigger {index} (trace has {})",
            path.display(),
            triggers.len()
        )
        .into());
    }

    println!(
        "annotating {} trigger(s) from {}; enter keeps an existing label, s skips, q quits",
        triggers.len(),
        path.display()
    );
    let stdin = io::stdin();
    for (index, trigger) in triggers.iter().enumerate() {
        println!();
        println!(
            "trigger {index}: t_ns={} mode={} run={:?} boundary={:?} letters={:?}",
            trigger.t_ns,
            if trigger.ascii_mode { "english" } else { "chinese" },
            trigger.run_text,
            trigger.timing_boundary,
            trigger.letters
        );
        println!(
            "  gap={} reliable={} variance={}",
            format_gap(trigger.gap_ns),
            trigger.reliable,
            trigger
                .log_variance
                .map_or_else(|| "n/a".to_owned(), |value| format!("{value:.4}"))
        );
        if let Some(label) = labels.get(&index) {
            println!("  current label: {label:?}");
        }
        loop {
            print!("label [c=convert, k=keep english, s=skip, q=quit]: ");
            io::stdout().flush()?;
            let mut line = String::new();
            if stdin.read_line(&mut line)? == 0 {
                write_labeled_trace(&records, &labels, out)?;
                println!("input closed; wrote {}", out.display());
                return Ok(());
            }
            match line.trim().to_ascii_lowercase().as_str() {
                "c" => {
                    labels.insert(index, TriggerLabel::Convert);
                    break;
                }
                "k" => {
                    labels.insert(index, TriggerLabel::KeepEnglish);
                    break;
                }
                "s" => {
                    labels.remove(&index);
                    break;
                }
                "q" => {
                    write_labeled_trace(&records, &labels, out)?;
                    println!("wrote {}", out.display());
                    return Ok(());
                }
                "" => {
                    if labels.contains_key(&index) {
                        break;
                    }
                    println!("no existing label; choose c, k, s or q");
                }
                _ => println!("unknown answer; choose c, k, s or q"),
            }
        }
    }

    write_labeled_trace(&records, &labels, out)?;
    println!("wrote {} label(s) to {}", labels.len(), out.display());
    Ok(())
}

fn write_labeled_trace(
    records: &[(usize, TraceRecord)],
    labels: &BTreeMap<usize, TriggerLabel>,
    out: &Path,
) -> Result<(), Box<dyn Error>> {
    if let Some(parent) = out.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let mut writer = BufWriter::new(File::create(out)?);
    for (_, record) in records {
        if matches!(record, TraceRecord::Label { .. }) {
            continue;
        }
        serde_json::to_writer(&mut writer, record)?;
        writer.write_all(b"\n")?;
    }
    for (trigger_index, label) in labels {
        serde_json::to_writer(
            &mut writer,
            &TraceRecord::Label {
                trigger_index: *trigger_index,
                label: *label,
            },
        )?;
        writer.write_all(b"\n")?;
    }
    writer.flush()?;
    Ok(())
}

fn format_gap(gap_ns: Option<u64>) -> String {
    gap_ns.map_or_else(
        || "n/a".to_owned(),
        |value| format!("{:.1}ms", value as f64 / 1_000_000.0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eval;

    #[test]
    fn labeled_output_round_trips_through_the_evaluator() {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../traces/intent_eval/convert_normal.jsonl");
        let records = read_records(&path).expect("trace records");
        let out = std::env::temp_dir().join(format!("rime-shift-ime-labeled-{}.jsonl", std::process::id()));
        let mut labels = BTreeMap::new();

        write_labeled_trace(&records, &labels, &out).expect("write unlabeled");
        let samples = eval::load_trace_samples(&out).expect("unlabeled samples");
        assert_eq!(samples.len(), 1);
        assert_eq!(samples[0].label, None);

        labels.insert(0, TriggerLabel::Convert);
        write_labeled_trace(&records, &labels, &out).expect("write labeled");
        let samples = eval::load_trace_samples(&out).expect("labeled samples");
        assert_eq!(samples[0].label, Some(TriggerLabel::Convert));

        let _ = std::fs::remove_file(out);
    }
}
