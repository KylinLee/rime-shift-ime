//! Debug-only JSONL trace schema shared by the TSF recorder and the CLI
//! replayer. Release builds do not compile this module.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriggerLabel {
    /// The user meant at least one segment to become Chinese; deleting the
    /// planned suffix is acceptable.
    Convert,
    /// The user meant to switch modes only; the document must not change.
    KeepEnglish,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TraceRecord {
    Start {
        ascii_mode: bool,
    },
    Route {
        t_ns: u64,
        stage: String,
        vk: u32,
        ascii_mode: bool,
        #[serde(default)]
        eaten: Option<bool>,
        #[serde(default)]
        outcome: Option<String>,
        #[serde(default)]
        composing: bool,
        #[serde(default)]
        commit: bool,
        #[serde(default)]
        session_present: bool,
        #[serde(default)]
        ctrl: bool,
        #[serde(default)]
        alt: bool,
        #[serde(default)]
        shift: bool,
        #[serde(default)]
        windows_key: bool,
    },
    Key {
        t_ns: u64,
        vk: u32,
        scan: u32,
        mods: u8,
        ch: Option<char>,
        is_up: bool,
        is_repeat: bool,
        ascii_mode: bool,
        #[serde(default)]
        windows_key: bool,
    },
    State {
        t_ns: u64,
        preedit: String,
        candidates: Vec<String>,
        highlighted: usize,
        commit: Option<String>,
        ascii_mode: bool,
        #[serde(default)]
        caret: Option<usize>,
    },
    Trigger {
        t_ns: u64,
        gap_ns: Option<u64>,
        letters: String,
        reliable: bool,
        /// Mode before the Shift tap; only `true` triggers are English to Chinese.
        #[serde(default)]
        ascii_mode: bool,
        /// Full text since the last hard boundary (digits/symbols included).
        #[serde(default, alias = "cluster_text")]
        run_text: Option<String>,
        /// Byte offset of a reliable timing-cluster split in `run_text`.
        #[serde(default)]
        timing_boundary: Option<usize>,
        /// Variance of log inter-key intervals over the sampled tail letters.
        #[serde(default)]
        log_variance: Option<f64>,
    },
    /// Human ground truth for the trigger with the given zero-based index.
    /// Labels are appended after recording; the recorder never invents one.
    Label {
        trigger_index: usize,
        label: TriggerLabel,
    },
    Expect {
        document: Option<String>,
        preedit: Option<String>,
        candidates: Option<Vec<String>>,
        ascii_mode: Option<bool>,
    },
}
