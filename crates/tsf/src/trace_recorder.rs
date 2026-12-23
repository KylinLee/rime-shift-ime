use std::env;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::PathBuf;

use intent_core::timing::TriggerSnapshot;
use intent_core::trace::TraceRecord;
use rime_core::router::{KeyClass, RawKey};

use crate::state::CompositionUpdate;

pub struct TraceRecorder {
    writer: BufWriter<File>,
    failed: bool,
}

pub struct RouteDetails<'a> {
    pub stage: &'a str,
    pub eaten: Option<bool>,
    pub outcome: Option<&'a str>,
    pub composing: bool,
    pub commit: bool,
}

impl TraceRecorder {
    pub fn from_env() -> Option<Self> {
        let path = env::var_os("RIME_SHIFT_IME_TRACE_PATH")?;
        let path = PathBuf::from(path);
        let file = match File::create(&path) {
            Ok(file) => file,
            Err(error) => {
                eprintln!(
                    "[rime-shift-ime] could not create trace file {}: {error}",
                    path.display()
                );
                return None;
            }
        };
        Some(Self {
            writer: BufWriter::new(file),
            failed: false,
        })
    }

    pub fn record_start(&mut self, ascii_mode: bool) {
        self.write(&TraceRecord::Start { ascii_mode });
    }

    pub fn record_route(&mut self, raw: &RawKey, ascii_mode: bool, session_present: bool, details: RouteDetails<'_>) {
        self.write(&TraceRecord::Route {
            t_ns: raw.t_ns,
            stage: details.stage.to_owned(),
            vk: raw.vk,
            ascii_mode,
            eaten: details.eaten,
            outcome: details.outcome.map(str::to_owned),
            composing: details.composing,
            commit: details.commit,
            session_present,
            ctrl: raw.modifiers.ctrl,
            alt: raw.modifiers.alt,
            shift: raw.modifiers.shift,
            windows_key: raw.windows_key,
        });
    }

    pub fn record_key(&mut self, raw: &RawKey, ascii_mode: bool, class: KeyClass) {
        self.write(&TraceRecord::Key {
            t_ns: raw.t_ns,
            vk: raw.vk,
            scan: raw.scan_code,
            mods: raw.modifiers.bits(),
            ch: class.character(),
            is_up: raw.is_key_up,
            is_repeat: raw.is_repeat,
            ascii_mode,
            windows_key: raw.windows_key,
        });
    }

    pub fn record_state(&mut self, t_ns: u64, update: &CompositionUpdate, ascii_mode: bool) {
        self.write(&TraceRecord::State {
            t_ns,
            preedit: update.preedit.clone().unwrap_or_default(),
            candidates: update.candidates.clone(),
            highlighted: update.highlighted,
            commit: update.commit.clone(),
            ascii_mode,
            caret: update.caret,
        });
    }

    pub fn record_trigger(&mut self, snapshot: &TriggerSnapshot, ascii_mode: bool) {
        self.write(&TraceRecord::Trigger {
            t_ns: snapshot.trigger_t_ns,
            gap_ns: snapshot.gap_ns,
            letters: snapshot
                .tail
                .as_ref()
                .map(|tail| tail.letters.clone())
                .unwrap_or_default(),
            reliable: snapshot.tail.as_ref().is_some_and(|tail| tail.reliable),
            ascii_mode,
            run_text: snapshot.run_text.clone(),
            timing_boundary: snapshot.timing_boundary,
            log_variance: snapshot.tail.as_ref().and_then(|tail| tail.log_variance),
        });
    }

    pub fn finish(&mut self) {
        self.flush();
    }

    fn write(&mut self, record: &TraceRecord) {
        if self.failed {
            return;
        }
        let result = serde_json::to_writer(&mut self.writer, record)
            .map_err(std::io::Error::other)
            .and_then(|()| self.writer.write_all(b"\n"))
            .and_then(|()| self.writer.flush());
        if let Err(error) = result {
            eprintln!("[rime-shift-ime] trace recording failed: {error}");
            self.failed = true;
        }
    }

    fn flush(&mut self) {
        if self.failed {
            return;
        }
        if let Err(error) = self.writer.flush() {
            eprintln!("[rime-shift-ime] trace flush failed: {error}");
            self.failed = true;
        }
    }
}

impl Drop for TraceRecorder {
    fn drop(&mut self) {
        self.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rime_core::router::KeyClass;

    #[test]
    fn records_jsonl_when_path_is_set() {
        let path = std::env::temp_dir().join(format!("rime-shift-ime-trace-{}.jsonl", std::process::id()));
        std::env::set_var("RIME_SHIFT_IME_TRACE_PATH", &path);

        let mut recorder = TraceRecorder::from_env().expect("trace recorder");
        recorder.record_start(false);
        let raw = RawKey {
            vk: 0x41,
            scan_code: 0,
            modifiers: rime_core::Modifiers::default(),
            t_ns: 1_000_000,
            is_repeat: false,
            is_key_up: false,
            windows_key: false,
        };
        recorder.record_key(&raw, false, KeyClass::Letter('a'));
        recorder.finish();
        drop(recorder);

        let contents = std::fs::read_to_string(&path).expect("trace contents");
        assert!(contents.contains("\"type\":\"start\""));
        assert!(contents.contains("\"type\":\"key\""));

        std::env::remove_var("RIME_SHIFT_IME_TRACE_PATH");
        let _ = std::fs::remove_file(path);
    }
}
