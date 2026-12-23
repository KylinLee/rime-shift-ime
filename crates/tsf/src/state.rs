use std::env;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use intent_core::adaptive::AdaptiveModel;
use intent_core::clock::MessageTimeExtender;
use intent_core::config::Params;
use intent_core::intent::IntentConfig;
use intent_core::timing::{TimingConfig, TriggerSnapshot};
use rime_core::router::{InputObserver, ObservedKey, RawKey};
use rime_core::{ConversionQuery, Engine, EngineConfig, PendingController, Session};
use windows::core::{Interface, Result};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::UI::TextServices::{
    ITfComposition, ITfCompositionSink, ITfContext, ITfKeyEventSink, ITfKeyTraceEventSink, ITfKeystrokeMgr, ITfSource,
    ITfTextEditSink, ITfThreadMgr,
};
use windows::Win32::UI::WindowsAndMessaging::GetMessageTime;

use crate::ui_bridge::CandidateUi;

pub struct ComPtr<T: Interface>(T);

impl<T: Interface> ComPtr<T> {
    pub fn new(value: T) -> Self {
        Self(value)
    }

    pub fn get(&self) -> &T {
        &self.0
    }
}

impl<T: Interface> Clone for ComPtr<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T: Interface> Deref for ComPtr<T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

// TSF callbacks are apartment-threaded and all access to these pointers is
// serialized by ServiceState's mutex. The wrapper exists so the COM object
// implementation can satisfy windows-rs' Send + Sync requirement.
unsafe impl<T: Interface> Send for ComPtr<T> {}
unsafe impl<T: Interface> Sync for ComPtr<T> {}

#[derive(Debug, Clone)]
pub struct CompositionUpdate {
    pub preedit: Option<String>,
    pub commit: Option<String>,
    pub candidates: Vec<String>,
    pub highlighted: usize,
    pub caret: Option<usize>,
}

impl CompositionUpdate {
    pub fn commit(text: String) -> Self {
        Self {
            preedit: None,
            commit: Some(text),
            candidates: Vec::new(),
            highlighted: 0,
            caret: None,
        }
    }

    pub fn preedit(preedit: String, candidates: Vec<String>, highlighted: usize) -> Self {
        Self {
            preedit: Some(preedit),
            commit: None,
            candidates,
            highlighted,
            caret: None,
        }
    }

    pub fn preedit_with_caret(preedit: String, candidates: Vec<String>, highlighted: usize, caret: usize) -> Self {
        Self {
            preedit: Some(preedit),
            commit: None,
            candidates,
            highlighted,
            caret: Some(caret),
        }
    }

    pub fn clear() -> Self {
        Self {
            preedit: None,
            commit: None,
            candidates: Vec::new(),
            highlighted: 0,
            caret: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConversionStartOutcome {
    /// A composition owns the suffix and the candidate window can follow.
    Started,
    /// The document did not match the trigger buffer; nothing was changed.
    Mismatch,
    /// The host edit session failed; nothing was changed.
    Failed,
    /// The context cannot expose text behind the caret (`ITfRange::ShiftStart`
    /// returns 0). Nothing was changed; callers may use the Backspace fallback.
    UnsupportedRange,
}

/// Fallback conversion for contexts that cannot expose preceding text via TSF:
/// the English source is deleted with synthetic Backspaces before a normal
/// composition is started at the caret.
pub struct BackspaceFallbackPending {
    pub query: ConversionQuery,
    pub remaining_backspaces: usize,
}

/// Text to restore the caret after the host undoes a conversion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoWatch {
    pub original: String,
}

pub struct ServiceState {
    pub thread_mgr: Option<ComPtr<ITfThreadMgr>>,
    pub client_id: u32,
    pub engine: Option<Engine>,
    pub session: Option<Session>,
    pub composition: Option<ComPtr<ITfComposition>>,
    pub composition_sink: Option<ComPtr<ITfCompositionSink>>,
    pub key_sink: Option<ComPtr<ITfKeyEventSink>>,
    pub active_context: Option<ComPtr<ITfContext>>,
    pub candidate_ui: CandidateUi,
    pub candidate_anchor_generation: u64,
    pub last_candidate_anchor: Option<(i32, i32)>,
    pub ui_generation: u64,
    pub observer: InputObserver,
    pub pending: Option<PendingController>,
    pub conversion: Option<ConversionQuery>,
    pub backspace_fallback: Option<BackspaceFallbackPending>,
    pub timing_config: TimingConfig,
    pub intent_config: IntentConfig,
    pub blacklist: Vec<String>,
    pub conversion_start_outcome: Option<ConversionStartOutcome>,
    pub keyboard_focus: bool,
    pub shift_tap_pending: bool,
    pub last_trigger: Option<TriggerSnapshot>,
    pub key_trace_sink: Option<ComPtr<ITfKeyTraceEventSink>>,
    pub key_trace_source: Option<ComPtr<ITfSource>>,
    pub key_trace_cookie: Option<u32>,
    pub text_edit_sink: Option<ComPtr<ITfTextEditSink>>,
    pub text_edit_source: Option<ComPtr<ITfSource>>,
    pub text_edit_cookie: Option<u32>,
    pub text_edit_context: Option<ComPtr<ITfContext>>,
    pub undo_watch: Option<UndoWatch>,
    message_time: MessageTimeExtender,
    message_time_seen: bool,
    time_offset_ns: u64,
    started: Instant,
    #[cfg(debug_assertions)]
    pub trace_recorder: Option<crate::trace_recorder::TraceRecorder>,
}

impl ServiceState {
    pub fn new() -> Self {
        let params = load_params();
        let adaptive = AdaptiveModel::load_default();
        if adaptive.is_none() {
            if let Some(path) = intent_core::adaptive::default_model_path() {
                if path.is_file() {
                    crate::debug_log::log(&format!(
                        "adaptive model exists but failed validation; using params ({})",
                        path.display()
                    ));
                }
            }
        }
        let timing_config = adaptive.as_ref().map_or(params.timing, |model| model.timing);
        let scoring = adaptive.as_ref().map_or(params.scoring, |model| model.scoring);
        let blacklist = params.blacklist;
        if let Some(model) = adaptive.as_ref() {
            crate::debug_log::log(&format!(
                "adaptive model loaded samples={} scoring_samples={} base_gap={} pinyin_gap={}",
                model.trained_samples, model.scoring_samples, scoring.base_gap_ms, scoring.pinyin_gap_ms
            ));
        }
        Self {
            thread_mgr: None,
            client_id: 0,
            engine: None,
            session: None,
            composition: None,
            composition_sink: None,
            key_sink: None,
            active_context: None,
            candidate_ui: CandidateUi::new(),
            candidate_anchor_generation: 0,
            last_candidate_anchor: None,
            ui_generation: 0,
            observer: InputObserver::new(),
            pending: None,
            conversion: None,
            backspace_fallback: None,
            timing_config,
            intent_config: IntentConfig::new(blacklist.clone(), scoring),
            blacklist,
            conversion_start_outcome: None,
            keyboard_focus: true,
            shift_tap_pending: false,
            last_trigger: None,
            key_trace_sink: None,
            key_trace_source: None,
            key_trace_cookie: None,
            text_edit_sink: None,
            text_edit_source: None,
            text_edit_cookie: None,
            text_edit_context: None,
            undo_watch: None,
            message_time: MessageTimeExtender::new(),
            message_time_seen: false,
            time_offset_ns: 0,
            started: Instant::now(),
            #[cfg(debug_assertions)]
            trace_recorder: None,
        }
    }

    pub fn apply_adaptive_model(&mut self, model: &AdaptiveModel) {
        self.timing_config = model.timing;
        self.intent_config = IntentConfig::new(self.blacklist.clone(), model.scoring);
        crate::debug_log::log(&format!(
            "adaptive model applied samples={} scoring_samples={} base_gap={} pinyin_gap={} typing_ref={:.1}ms",
            model.trained_samples,
            model.scoring_samples,
            model.scoring.base_gap_ms,
            model.scoring.pinyin_gap_ms,
            model.scoring.typing_reference_ms
        ));
    }

    pub fn now_ns(&mut self) -> u64 {
        let raw = unsafe { GetMessageTime() } as u32;
        if raw != 0 {
            if !self.message_time_seen {
                self.message_time_seen = true;
                self.time_offset_ns = self.started.elapsed().as_nanos() as u64;
            }
            return self.time_offset_ns.saturating_add(self.message_time.extend(raw));
        }
        if self.message_time_seen {
            return self.time_offset_ns.saturating_add(self.message_time.last_ns());
        }
        self.started.elapsed().as_nanos() as u64
    }

    pub fn observe_key(&mut self, raw: &RawKey) -> Option<ObservedKey> {
        #[cfg(debug_assertions)]
        let ascii_mode = self.is_ascii_mode();
        let observed = self.observer.observe(raw)?;
        if observed.shift_tap {
            self.shift_tap_pending = true;
        }
        if !raw.is_key_up && observed.class == rime_core::router::KeyClass::ShiftLeft {
            self.shift_tap_pending = false;
            self.last_trigger = None;
        }
        #[cfg(debug_assertions)]
        if let Some(recorder) = self.trace_recorder.as_mut() {
            recorder.record_key(raw, ascii_mode, observed.class);
        }
        Some(observed)
    }

    pub fn take_shift_tap(&mut self) -> bool {
        std::mem::take(&mut self.shift_tap_pending)
    }

    pub fn take_trigger(&mut self) -> TriggerSnapshot {
        #[cfg(debug_assertions)]
        let ascii_mode = self.is_ascii_mode();
        let snapshot = self.observer.take_trigger(&self.timing_config);
        #[cfg(debug_assertions)]
        if let Some(recorder) = self.trace_recorder.as_mut() {
            recorder.record_trigger(&snapshot, ascii_mode);
        }
        self.last_trigger = Some(snapshot.clone());
        snapshot
    }

    #[cfg(debug_assertions)]
    pub fn record_trace_route(&mut self, raw: &RawKey, details: crate::trace_recorder::RouteDetails<'_>) {
        let ascii_mode = self.is_ascii_mode();
        let session_present = self.session.is_some();
        if let Some(recorder) = self.trace_recorder.as_mut() {
            recorder.record_route(raw, ascii_mode, session_present, details);
        }
    }

    #[cfg(debug_assertions)]
    pub fn record_trace_state(&mut self, update: &CompositionUpdate) {
        let ascii_mode = self.is_ascii_mode();
        let t_ns = self.now_ns();
        if let Some(recorder) = self.trace_recorder.as_mut() {
            recorder.record_state(t_ns, update, ascii_mode);
        }
    }

    pub fn initialize_engine(&mut self) -> Result<()> {
        let engine = Engine::initialize(EngineConfig {
            shared_data_dir: shared_data_dir(),
            user_data_dir: user_data_dir(),
            distribution_name: "rime-shift-ime".to_owned(),
            distribution_code_name: "rime-shift-ime".to_owned(),
            distribution_version: env!("CARGO_PKG_VERSION").to_owned(),
            app_name: "rime.shift-ime.tsf".to_owned(),
            min_log_level: 2,
            // The installer deploys the workspace once. Hosts must not run
            // maintenance from the TSF thread: it rewrites shared build files
            // and races with other Rime processes.
            start_maintenance: false,
        })
        .map_err(|error| windows::core::Error::new(E_FAIL, error.to_string()))?;

        let mut session = engine
            .create_session()
            .map_err(|error| windows::core::Error::new(E_FAIL, error.to_string()))?;
        session.set_ascii_mode(false);

        self.engine = Some(engine);
        self.session = Some(session);
        self.keyboard_focus = true;
        self.shift_tap_pending = false;
        self.pending = None;
        self.conversion = None;
        self.backspace_fallback = None;
        self.conversion_start_outcome = None;
        self.undo_watch = None;
        self.observer.clear();
        self.message_time = MessageTimeExtender::new();
        self.message_time_seen = false;
        self.time_offset_ns = 0;
        self.started = Instant::now();
        #[cfg(debug_assertions)]
        {
            self.trace_recorder = crate::trace_recorder::TraceRecorder::from_env();
            let ascii_mode = self.is_ascii_mode();
            if let Some(recorder) = self.trace_recorder.as_mut() {
                recorder.record_start(ascii_mode);
            }
        }
        Ok(())
    }

    pub fn deactivate(&mut self) {
        if let (Some(thread_mgr), Some(_)) = (self.thread_mgr.as_ref(), self.key_sink.as_ref()) {
            if let Ok(keystroke_mgr) = thread_mgr.get().cast::<ITfKeystrokeMgr>() {
                unsafe {
                    let _ = keystroke_mgr.UnadviseKeyEventSink(self.client_id);
                }
            }
        }
        if let (Some(source), Some(cookie)) = (self.key_trace_source.take(), self.key_trace_cookie.take()) {
            unsafe {
                let _ = source.get().UnadviseSink(cookie);
            }
        }
        if let (Some(source), Some(cookie)) = (self.text_edit_source.take(), self.text_edit_cookie.take()) {
            unsafe {
                let _ = source.get().UnadviseSink(cookie);
            }
        }
        self.text_edit_sink = None;
        self.text_edit_context = None;
        self.undo_watch = None;

        self.candidate_ui.hide();
        self.composition = None;
        self.composition_sink = None;
        self.key_sink = None;
        self.key_trace_sink = None;
        self.key_trace_source = None;
        self.key_trace_cookie = None;
        self.active_context = None;
        self.candidate_anchor_generation = 0;
        self.last_candidate_anchor = None;
        self.ui_generation = 0;
        self.observer.clear();
        self.pending = None;
        self.conversion = None;
        self.backspace_fallback = None;
        self.conversion_start_outcome = None;
        self.keyboard_focus = false;
        self.shift_tap_pending = false;
        self.last_trigger = None;
        #[cfg(debug_assertions)]
        if let Some(mut recorder) = self.trace_recorder.take() {
            recorder.finish();
        }
        self.session = None;
        self.engine = None;
        self.thread_mgr = None;
        self.client_id = 0;
    }

    pub fn set_ascii_mode(&mut self, enabled: bool) {
        if let Some(session) = self.session.as_mut() {
            session.set_ascii_mode(enabled);
        }
    }

    pub fn is_ascii_mode(&self) -> bool {
        self.session.as_ref().map(Session::is_ascii_mode).unwrap_or(true)
    }

    pub fn toggle_ascii_mode(&mut self) -> bool {
        let next = !self.is_ascii_mode();
        self.set_ascii_mode(next);
        next
    }
}

pub type SharedState = Arc<Mutex<ServiceState>>;

fn load_params() -> Params {
    match Params::load_from_env() {
        Ok(Some(params)) => params,
        Ok(None) => Params::default(),
        Err(error) => {
            eprintln!("[rime-shift-ime] config ignored, using defaults: {error}");
            Params::default()
        }
    }
}

pub fn shared_data_dir() -> PathBuf {
    if let Some(path) = env::var_os("RIME_SHIFT_IME_SHARED_DATA") {
        return PathBuf::from(path);
    }

    let Some(module_path) = crate::module_path() else {
        return PathBuf::from("rime-data");
    };
    let base = module_path.parent().unwrap_or_else(|| Path::new("."));
    let candidates = [
        base.join("rime-data"),
        base.join("assets").join("rime-data"),
        base.parent()
            .unwrap_or_else(|| Path::new("."))
            .join("assets")
            .join("rime-data"),
    ];
    for candidate in candidates {
        if candidate.is_dir() {
            return candidate;
        }
    }
    base.join("rime-data")
}

pub fn user_data_dir() -> PathBuf {
    env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir)
        .join("rime-shift-ime")
}
