use std::error::Error;
use std::path::Path;
use std::thread;
use std::time::Duration;

use intent_core::config::Params;
use intent_core::intent::{plan_shift_conversion, IntentConfig};
use intent_core::scoring::IntentFeatures;
use intent_core::timing::{TimingConfig, TriggerSnapshot};
use intent_core::trace::TraceRecord;
use rime_core::conversion_input::{handle_conversion_key, ConversionAction};
use rime_core::keymap::{map_key, VK_DELETE, VK_DOWN, VK_END, VK_HOME, VK_LEFT, VK_NEXT, VK_PRIOR, VK_RIGHT, VK_UP};
use rime_core::router::{classify_raw, InputObserver, KeyClass, RawKey};
use rime_core::{ConversionQuery, Engine, KeyOutcome, Modifiers, PendingController, PendingView, Session};

pub fn run(
    engine: &Engine,
    path: &Path,
    speed: f64,
    intent_enabled: bool,
    params: &Params,
) -> Result<(), Box<dyn Error>> {
    let records = crate::trace_io::read_records(path)?;
    let mut session = engine.create_session()?;
    session.set_ascii_mode(false);
    let mut state = ReplayState::new(session, intent_enabled, params);
    let mut last_key_t_ns: Option<u64> = None;
    let mut record_count = 0_usize;

    for (line_number, record) in records {
        record_count += 1;
        match record {
            TraceRecord::Start { ascii_mode } => {
                state.set_mode(ascii_mode);
            }
            TraceRecord::Key {
                t_ns,
                vk,
                scan,
                mods,
                ch,
                is_up,
                is_repeat,
                ascii_mode,
                windows_key,
            } => {
                sleep_before(t_ns, last_key_t_ns, speed);
                last_key_t_ns = Some(t_ns);

                if !is_up && ascii_mode != state.ascii_mode {
                    return Err(format!(
                        "line {line_number}: recorded mode {ascii_mode} does not match replay mode {}",
                        state.ascii_mode
                    )
                    .into());
                }

                let raw = RawKey {
                    vk,
                    scan_code: scan,
                    modifiers: Modifiers::from_bits(mods),
                    t_ns,
                    is_repeat,
                    is_key_up: is_up,
                    windows_key,
                };
                let observed = state.observer.observe(&raw);
                let class = observed
                    .map(|observed| observed.class)
                    .unwrap_or_else(|| classify_raw(&raw));

                if is_up {
                    if observed.is_some_and(|observed| observed.shift_tap) {
                        state.on_shift_tap();
                    }
                } else {
                    state.on_key_down(&raw, class, ch)?;
                }
            }
            TraceRecord::Route { .. } => {}
            TraceRecord::State {
                t_ns,
                preedit,
                candidates,
                highlighted,
                commit,
                ascii_mode,
                caret,
            } => {
                state.assert_state(StateExpectation {
                    t_ns,
                    preedit: &preedit,
                    candidates: &candidates,
                    highlighted,
                    commit: commit.as_deref(),
                    ascii_mode,
                    caret,
                })?;
            }
            TraceRecord::Trigger {
                t_ns,
                gap_ns,
                letters,
                reliable,
                ..
            } => {
                state.assert_trigger(t_ns, gap_ns, &letters, reliable)?;
            }
            TraceRecord::Label { .. } => {}
            TraceRecord::Expect {
                document,
                preedit,
                candidates,
                ascii_mode,
            } => {
                state.assert_expect(
                    document.as_deref(),
                    preedit.as_deref(),
                    candidates.as_deref(),
                    ascii_mode,
                )?;
            }
        }
    }

    println!("replay: {record_count} records");
    state.print_summary();
    Ok(())
}

fn sleep_before(t_ns: u64, previous: Option<u64>, speed: f64) {
    if speed <= 0.0 {
        return;
    }
    let Some(previous) = previous else {
        return;
    };
    let sleep_ns = (t_ns.saturating_sub(previous) as f64 / speed) as u64;
    if sleep_ns > 0 {
        thread::sleep(Duration::from_nanos(sleep_ns));
    }
}

enum PendingReplayAction {
    Update(PendingView),
    Commit(String),
    Cancel,
    EndEmpty,
    Ignore,
}

struct StateExpectation<'a> {
    t_ns: u64,
    preedit: &'a str,
    candidates: &'a [String],
    highlighted: usize,
    commit: Option<&'a str>,
    ascii_mode: bool,
    caret: Option<usize>,
}

struct ReplayState {
    session: Session,
    ascii_mode: bool,
    document: String,
    preedit: String,
    candidates: Vec<String>,
    highlighted: usize,
    last_commit: Option<String>,
    pending: Option<PendingController>,
    conversion: Option<ConversionQuery>,
    caret: Option<usize>,
    observer: InputObserver,
    timing: TimingConfig,
    intent_enabled: bool,
    intent_config: IntentConfig,
    last_snapshot: Option<TriggerSnapshot>,
}

impl ReplayState {
    fn new(session: Session, intent_enabled: bool, params: &Params) -> Self {
        Self {
            session,
            ascii_mode: false,
            document: String::new(),
            preedit: String::new(),
            candidates: Vec::new(),
            highlighted: 0,
            last_commit: None,
            pending: None,
            conversion: None,
            caret: None,
            observer: InputObserver::new(),
            timing: params.timing,
            intent_enabled,
            intent_config: params.intent_config(),
            last_snapshot: None,
        }
    }

    fn set_mode(&mut self, ascii_mode: bool) {
        self.ascii_mode = ascii_mode;
        self.session.set_ascii_mode(ascii_mode);
    }

    fn on_shift_tap(&mut self) {
        let snapshot = self.observer.take_trigger(&self.timing);
        self.last_snapshot = Some(snapshot.clone());

        if self.intent_enabled && self.ascii_mode {
            let run_text = snapshot.run_text.clone().unwrap_or_default();
            let decision = plan_shift_conversion(
                &run_text,
                snapshot.timing_boundary,
                &IntentFeatures::from_snapshot(&snapshot),
                &self.intent_config,
            );
            if let Some(target) = decision.target {
                match ConversionQuery::begin(&mut self.session, &target.source, &target.source) {
                    Ok(query) => {
                        let view = query.view();
                        self.conversion = Some(query);
                        self.ascii_mode = false;
                        self.session.set_ascii_mode(false);
                        self.last_commit = None;
                        self.preedit = view.preedit;
                        self.candidates = view.candidates;
                        self.highlighted = view.highlighted;
                        self.caret = Some(view.caret);
                        return;
                    }
                    Err(_) => {
                        // Degrade to mode switch only, matching the TSF path.
                        self.session.clear_composition();
                        self.session.set_ascii_mode(false);
                        self.ascii_mode = false;
                        self.clear_edit_state();
                        return;
                    }
                }
            }

            self.ascii_mode = false;
            self.session.set_ascii_mode(false);
            self.clear_edit_state();
            return;
        }

        let pending_output = self.pending.take().map(|controller| controller.raw_english());
        let rime_output = if pending_output.is_none() {
            self.session
                .context()
                .ok()
                .map(|context| {
                    context
                        .preedit
                        .chars()
                        .filter(|character| !character.is_whitespace())
                        .collect::<String>()
                })
                .filter(|output| !output.is_empty())
        } else {
            None
        };

        let output = pending_output.or(rime_output);
        if let Some(output) = output {
            if !output.is_empty() {
                self.document.push_str(&output);
                self.last_commit = Some(output);
            }
            self.session.clear_composition();
            self.preedit.clear();
            self.candidates.clear();
            self.highlighted = 0;
            self.caret = None;
        }

        let next = !self.ascii_mode;
        self.session.set_ascii_mode(next);
        if next {
            self.session.clear_composition();
            self.clear_edit_state();
        }
        self.ascii_mode = next;
    }

    fn clear_edit_state(&mut self) {
        self.preedit.clear();
        self.candidates.clear();
        self.highlighted = 0;
        self.caret = None;
    }

    fn on_conversion_key(&mut self, raw: &RawKey, class: KeyClass, ch: Option<char>) -> Result<(), Box<dyn Error>> {
        let action = {
            let ReplayState {
                conversion, session, ..
            } = self;
            let Some(conversion) = conversion.as_mut() else {
                return Ok(());
            };
            handle_conversion_key(conversion, session, raw, class)
        };

        match action {
            ConversionAction::Update(view) => {
                self.last_commit = None;
                self.preedit = view.preedit;
                self.candidates = view.candidates;
                self.highlighted = view.highlighted;
                self.caret = Some(view.caret);
            }
            ConversionAction::Commit { text, switch_english } => {
                self.finish_conversion(&text);
                self.ascii_mode = switch_english;
                self.session.set_ascii_mode(switch_english);
            }
            ConversionAction::Cancel => {
                self.conversion = None;
                self.session.clear_composition();
                self.session.set_ascii_mode(true);
                self.ascii_mode = true;
                self.last_commit = None;
                self.clear_edit_state();
            }
            ConversionAction::CommitAndPass(text) => {
                self.finish_conversion(&text);
                self.apply_host_key(class, ch);
            }
            ConversionAction::CancelAndPass => {
                self.conversion = None;
                self.session.clear_composition();
                self.session.set_ascii_mode(true);
                self.ascii_mode = true;
                self.last_commit = None;
                self.clear_edit_state();
                self.apply_host_key(class, ch);
            }
            ConversionAction::Ignore => {}
        }
        Ok(())
    }

    fn finish_conversion(&mut self, text: &str) {
        let Some(conversion) = self.conversion.take() else {
            return;
        };
        let original = conversion.original;
        if self.document.ends_with(&original) {
            let new_len = self.document.len() - original.len();
            self.document.truncate(new_len);
            self.document.push_str(text);
        }
        self.session.clear_composition();
        self.last_commit = Some(text.to_owned());
        self.clear_edit_state();
    }

    fn on_key_down(&mut self, raw: &RawKey, class: KeyClass, ch: Option<char>) -> Result<(), Box<dyn Error>> {
        if self.conversion.is_some() {
            return self.on_conversion_key(raw, class, ch);
        }
        self.last_commit = None;

        if self.pending.is_some() {
            return self.on_pending_key(raw, class);
        }

        if self.ascii_mode {
            self.apply_host_key(class, ch);
            self.preedit.clear();
            self.candidates.clear();
            self.highlighted = 0;
            self.caret = None;
            return Ok(());
        }
        if raw.vk == 0x10 {
            return Ok(());
        }
        if raw.windows_key || raw.modifiers.ctrl || raw.modifiers.alt {
            return Ok(());
        }

        if let KeyClass::Punct(half_symbol) = class {
            // Mirror TSF's live-composition check: a non-empty preedit means
            // Chinese candidates are active and the symbol must stay pending.
            if self.preedit.is_empty() {
                let symbol =
                    rime_core::symbols::chinese_symbol(half_symbol, None).unwrap_or_else(|| half_symbol.to_string());
                self.session.clear_composition();
                self.observer.clear();
                self.document.push_str(&symbol);
                self.last_commit = Some(symbol);
                self.clear_edit_state();
            } else {
                self.begin_pending(half_symbol);
            }
            return Ok(());
        }

        let Some(event) = map_key(raw.vk, raw.modifiers) else {
            return Ok(());
        };
        let outcome = self.session.process_key(event)?;
        let commit = self.session.take_commit()?;
        let context = self.session.context().ok();

        if let Some(commit) = commit {
            self.document.push_str(&commit);
            self.last_commit = Some(commit);
            self.observer.clear();
            self.preedit.clear();
            self.candidates.clear();
            self.highlighted = 0;
            self.caret = None;
            return Ok(());
        }

        if let Some(context) = context {
            self.caret = Some(context.caret_utf16());
            self.preedit = context.preedit;
            self.candidates = context.candidates;
            self.highlighted = context.highlighted;
            return Ok(());
        }

        if outcome == KeyOutcome::NotHandled {
            self.apply_host_key(class, ch);
        }
        self.preedit.clear();
        self.candidates.clear();
        self.highlighted = 0;
        self.caret = None;
        Ok(())
    }

    fn begin_pending(&mut self, half_symbol: char) {
        let (controller, view) = {
            let mut controller = PendingController::begin(&self.session);
            controller.insert_symbol(&mut self.session, half_symbol);
            let view = controller.view();
            (controller, view)
        };
        self.pending = Some(controller);
        self.apply_pending_view(view);
    }

    fn on_pending_key(&mut self, raw: &RawKey, class: KeyClass) -> Result<(), Box<dyn Error>> {
        let action = {
            let Some(controller) = self.pending.as_mut() else {
                return Ok(());
            };
            match class {
                KeyClass::Letter(ch) => {
                    controller.insert_letter(&mut self.session, ch);
                    PendingReplayAction::Update(controller.view())
                }
                KeyClass::Digit(ch) => {
                    controller.insert_digit(&mut self.session, ch);
                    PendingReplayAction::Update(controller.view())
                }
                KeyClass::Punct(ch) => {
                    controller.insert_symbol(&mut self.session, ch);
                    PendingReplayAction::Update(controller.view())
                }
                KeyClass::Space => PendingReplayAction::Commit(controller.materialize_chinese(&mut self.session)),
                KeyClass::Enter => PendingReplayAction::Commit(controller.raw_chinese()),
                KeyClass::Backspace => {
                    if controller.backspace(&mut self.session) {
                        PendingReplayAction::Update(controller.view())
                    } else {
                        PendingReplayAction::EndEmpty
                    }
                }
                KeyClass::CursorJump => {
                    match raw.vk {
                        VK_LEFT => controller.move_left(&mut self.session),
                        VK_RIGHT => controller.move_right(&mut self.session),
                        VK_HOME => controller.move_home(&mut self.session),
                        VK_END => controller.move_end(&mut self.session),
                        VK_UP | VK_DOWN | VK_PRIOR | VK_NEXT => {
                            if let Some(event) = map_key(raw.vk, raw.modifiers) {
                                controller.navigate(&mut self.session, event);
                            }
                        }
                        VK_DELETE => {}
                        _ => {}
                    }
                    PendingReplayAction::Update(controller.view())
                }
                KeyClass::Tab => {
                    if let Some(event) = map_key(raw.vk, raw.modifiers) {
                        controller.navigate(&mut self.session, event);
                    }
                    PendingReplayAction::Update(controller.view())
                }
                KeyClass::Clear => PendingReplayAction::Cancel,
                KeyClass::ControlChord => PendingReplayAction::Ignore,
                KeyClass::ShiftLeft | KeyClass::ShiftRight | KeyClass::Modifier => PendingReplayAction::Ignore,
                KeyClass::Other => PendingReplayAction::Ignore,
            }
        };

        match action {
            PendingReplayAction::Update(view) => self.apply_pending_view(view),
            PendingReplayAction::Commit(output) => {
                self.pending = None;
                self.observer.clear();
                if !output.is_empty() {
                    self.document.push_str(&output);
                    self.last_commit = Some(output);
                }
                self.session.clear_composition();
                self.preedit.clear();
                self.candidates.clear();
                self.highlighted = 0;
                self.caret = None;
            }
            PendingReplayAction::Cancel | PendingReplayAction::EndEmpty => {
                self.pending = None;
                self.observer.clear();
                self.session.clear_composition();
                self.preedit.clear();
                self.candidates.clear();
                self.highlighted = 0;
                self.caret = None;
            }
            PendingReplayAction::Ignore => {}
        }
        Ok(())
    }

    fn apply_pending_view(&mut self, view: PendingView) {
        self.preedit = view.preedit;
        self.candidates = view.candidates;
        self.highlighted = view.highlighted;
        self.caret = Some(view.caret);
    }

    fn apply_host_key(&mut self, class: KeyClass, ch: Option<char>) {
        match class {
            KeyClass::Letter(_) | KeyClass::Digit(_) | KeyClass::Punct(_) => {
                if let Some(character) = ch.or_else(|| class.character()) {
                    self.document.push(character);
                }
            }
            KeyClass::Space => self.document.push(' '),
            KeyClass::Enter => self.document.push('\n'),
            KeyClass::Tab => self.document.push('\t'),
            KeyClass::Backspace => {
                self.document.pop();
            }
            KeyClass::CursorJump
            | KeyClass::Clear
            | KeyClass::ControlChord
            | KeyClass::ShiftLeft
            | KeyClass::ShiftRight
            | KeyClass::Modifier
            | KeyClass::Other => {}
        }
    }

    fn assert_state(&self, expected: StateExpectation<'_>) -> Result<(), Box<dyn Error>> {
        let StateExpectation {
            t_ns,
            preedit,
            candidates,
            highlighted,
            commit,
            ascii_mode,
            caret,
        } = expected;
        if ascii_mode != self.ascii_mode {
            return Err(format!("state at {t_ns}: mode mismatch").into());
        }
        if preedit != self.preedit {
            return Err(format!(
                "state at {t_ns}: preedit mismatch: recorded={preedit:?} replay={:?}",
                self.preedit
            )
            .into());
        }
        if candidates != self.candidates {
            return Err(format!(
                "state at {t_ns}: candidates mismatch: recorded={candidates:?} replay={:?}",
                self.candidates
            )
            .into());
        }
        if highlighted != self.highlighted {
            return Err(format!(
                "state at {t_ns}: highlighted mismatch: recorded={highlighted} replay={}",
                self.highlighted
            )
            .into());
        }
        if commit != self.last_commit.as_deref() {
            return Err(format!(
                "state at {t_ns}: commit mismatch: recorded={commit:?} replay={:?}",
                self.last_commit
            )
            .into());
        }
        if let Some(recorded_caret) = caret {
            if self.caret != Some(recorded_caret) {
                return Err(format!(
                    "state at {t_ns}: caret mismatch: recorded={recorded_caret} replay={:?}",
                    self.caret
                )
                .into());
            }
        }
        Ok(())
    }

    fn assert_trigger(
        &self,
        t_ns: u64,
        gap_ns: Option<u64>,
        letters: &str,
        reliable: bool,
    ) -> Result<(), Box<dyn Error>> {
        let Some(snapshot) = self.last_snapshot.as_ref() else {
            return Err(format!("trigger at {t_ns}: replay produced no snapshot").into());
        };
        if t_ns != snapshot.trigger_t_ns {
            return Err(format!(
                "trigger time mismatch: recorded={t_ns} replay={}",
                snapshot.trigger_t_ns
            )
            .into());
        }
        if gap_ns != snapshot.gap_ns {
            return Err(format!("trigger gap mismatch: recorded={gap_ns:?} replay={:?}", snapshot.gap_ns).into());
        }
        let replay_letters = snapshot
            .tail
            .as_ref()
            .map(|tail| tail.letters.as_str())
            .unwrap_or_default();
        if letters != replay_letters {
            return Err(format!("trigger letters mismatch: recorded={letters:?} replay={replay_letters:?}").into());
        }
        let replay_reliable = snapshot.tail.as_ref().is_some_and(|tail| tail.reliable);
        if reliable != replay_reliable {
            return Err(format!("trigger reliability mismatch: recorded={reliable} replay={replay_reliable}").into());
        }
        Ok(())
    }

    fn assert_expect(
        &self,
        document: Option<&str>,
        preedit: Option<&str>,
        candidates: Option<&[String]>,
        ascii_mode: Option<bool>,
    ) -> Result<(), Box<dyn Error>> {
        if let Some(document) = document {
            if document != self.document {
                return Err(format!("document mismatch: expected={document:?} replay={:?}", self.document).into());
            }
        }
        if let Some(preedit) = preedit {
            if preedit != self.preedit {
                return Err(format!("preedit mismatch: expected={preedit:?} replay={:?}", self.preedit).into());
            }
        }
        if let Some(candidates) = candidates {
            if candidates != self.candidates {
                return Err(format!(
                    "candidates mismatch: expected={candidates:?} replay={:?}",
                    self.candidates
                )
                .into());
            }
        }
        if let Some(ascii_mode) = ascii_mode {
            if ascii_mode != self.ascii_mode {
                return Err(format!("mode mismatch: expected={ascii_mode} replay={}", self.ascii_mode).into());
            }
        }
        Ok(())
    }

    fn print_summary(&self) {
        println!(
            "replay final: document={:?} preedit={:?} candidates={} ascii_mode={}",
            self.document,
            self.preedit,
            self.candidates.len(),
            self.ascii_mode
        );
    }
}
