use std::ffi::{CStr, CString};
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use rime_ffi::{Bool, RimeCandidate, RimeCommit, RimeContext, RimeSessionId, RimeStatus, RimeTraits};

use crate::model::{ContextView, EngineConfig, EngineError, KeyEvent, KeyOutcome};

/// librime keeps process-global state (`Service`, `Registry`, `ModuleManager`).
/// A second `RimeInitialize`/`RimeFinalize` pair from another TSF activation
/// would tear down sessions owned by the first one, so the engine is a
/// process-wide singleton and is never finalized while the process lives.
static PROCESS_ENGINE: OnceLock<Arc<EngineInner>> = OnceLock::new();
static ENGINE_INIT_LOCK: Mutex<()> = Mutex::new(());

pub struct Engine {
    inner: Arc<EngineInner>,
}

struct EngineInner {
    _strings: Vec<CString>,
}

impl EngineInner {
    fn new(strings: Vec<CString>) -> Self {
        Self { _strings: strings }
    }

    fn initialize(config: &EngineConfig) -> Result<Self, EngineError> {
        if !config.shared_data_dir.is_dir() {
            return Err(EngineError::DataDirectoryMissing(config.shared_data_dir.clone()));
        }
        fs::create_dir_all(&config.user_data_dir)?;

        let shared_data_dir = path_to_c_string(&config.shared_data_dir)?;
        let user_data_dir = path_to_c_string(&config.user_data_dir)?;
        let distribution_name =
            CString::new(config.distribution_name.as_str()).map_err(|_| EngineError::InitializationFailed)?;
        let distribution_code_name =
            CString::new(config.distribution_code_name.as_str()).map_err(|_| EngineError::InitializationFailed)?;
        let distribution_version =
            CString::new(config.distribution_version.as_str()).map_err(|_| EngineError::InitializationFailed)?;
        let app_name = CString::new(config.app_name.as_str()).map_err(|_| EngineError::InitializationFailed)?;

        let mut traits = RimeTraits {
            shared_data_dir: shared_data_dir.as_ptr(),
            user_data_dir: user_data_dir.as_ptr(),
            distribution_name: distribution_name.as_ptr(),
            distribution_code_name: distribution_code_name.as_ptr(),
            distribution_version: distribution_version.as_ptr(),
            app_name: app_name.as_ptr(),
            min_log_level: config.min_log_level,
            ..RimeTraits::default()
        };

        unsafe {
            rime_ffi::RimeInitialize(&mut traits);
            if config.start_maintenance && rime_ffi::RimeStartMaintenance(0) != 0 {
                rime_ffi::RimeJoinMaintenanceThread();
            }
        }

        Ok(Self::new(vec![
            shared_data_dir,
            user_data_dir,
            distribution_name,
            distribution_code_name,
            distribution_version,
            app_name,
        ]))
    }
}

impl Engine {
    /// Initializes the process-wide librime engine, or reuses the one that is
    /// already running.
    ///
    /// The first caller's [`EngineConfig`] wins; later callers only open new
    /// sessions. Diagnostics like the shared data path therefore reflect the
    /// first TSF activation in the process.
    pub fn initialize(config: EngineConfig) -> Result<Self, EngineError> {
        if let Some(inner) = PROCESS_ENGINE.get() {
            return Ok(Self {
                inner: Arc::clone(inner),
            });
        }

        let _guard = ENGINE_INIT_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(inner) = PROCESS_ENGINE.get() {
            return Ok(Self {
                inner: Arc::clone(inner),
            });
        }

        let inner = Arc::new(EngineInner::initialize(&config)?);
        let _ = PROCESS_ENGINE.set(Arc::clone(&inner));
        Ok(Self { inner })
    }

    pub fn deploy(&self) -> Result<(), EngineError> {
        let started = unsafe { rime_ffi::RimeStartMaintenance(1) };
        if started == 0 {
            return Err(EngineError::DeploymentFailed);
        }
        unsafe {
            rime_ffi::RimeJoinMaintenanceThread();
        }
        Ok(())
    }

    pub fn create_session(&self) -> Result<Session, EngineError> {
        let session_id = unsafe { rime_ffi::RimeCreateSession() };
        if session_id == 0 {
            return Err(EngineError::SessionCreationFailed);
        }
        Ok(Session {
            session_id,
            _engine: Arc::clone(&self.inner),
        })
    }
}

pub struct Session {
    session_id: RimeSessionId,
    _engine: Arc<EngineInner>,
}

impl Session {
    pub fn process_key(&mut self, key: KeyEvent) -> Result<KeyOutcome, EngineError> {
        self.ensure_available()?;
        let handled =
            unsafe { rime_ffi::RimeProcessKey(self.session_id, key.keysym as i32, key.modifiers.to_rime_mask()) };
        Ok(if handled == 0 {
            KeyOutcome::NotHandled
        } else {
            KeyOutcome::Handled
        })
    }

    pub fn context(&self) -> Result<ContextView, EngineError> {
        self.ensure_available()?;
        let mut context = RimeContext::default();
        let has_context = unsafe { rime_ffi::RimeGetContext(self.session_id, &mut context) != 0 };
        if !has_context {
            return Err(EngineError::ContextReadFailed);
        }
        let result = read_context(&context);
        unsafe {
            rime_ffi::RimeFreeContext(&mut context);
        }
        result
    }

    pub fn take_commit(&mut self) -> Result<Option<String>, EngineError> {
        self.ensure_available()?;
        let mut commit = RimeCommit::default();
        let has_commit = unsafe { rime_ffi::RimeGetCommit(self.session_id, &mut commit) != 0 };
        if !has_commit {
            return Ok(None);
        }
        let result = read_commit(&commit);
        unsafe {
            rime_ffi::RimeFreeCommit(&mut commit);
        }
        result
    }

    pub fn select_candidate(&mut self, index: usize) -> Result<(), EngineError> {
        self.ensure_available()?;
        let selected = unsafe { rime_ffi::RimeSelectCandidate(self.session_id, index) };
        if selected == 0 {
            return Err(EngineError::ContextReadFailed);
        }
        Ok(())
    }

    pub fn select_candidate_on_current_page(&mut self, index: usize) -> Result<(), EngineError> {
        self.ensure_available()?;
        let selected = unsafe { rime_ffi::RimeSelectCandidateOnCurrentPage(self.session_id, index) };
        if selected == 0 {
            return Err(EngineError::ContextReadFailed);
        }
        Ok(())
    }

    pub fn set_ascii_mode(&mut self, enabled: bool) {
        if self.session_id == 0 {
            return;
        }
        let option = match CString::new("ascii_mode") {
            Ok(value) => value,
            Err(_) => return,
        };
        unsafe {
            rime_ffi::RimeSetOption(self.session_id, option.as_ptr(), bool_to_rime(enabled));
        }
    }

    pub fn is_ascii_mode(&self) -> bool {
        if self.session_id == 0 {
            return false;
        }
        let option = match CString::new("ascii_mode") {
            Ok(value) => value,
            Err(_) => return false,
        };
        unsafe { rime_ffi::RimeGetOption(self.session_id, option.as_ptr()) != 0 }
    }

    /// Returns true when the visible output is full-width: either Rime's
    /// full-shape switch is on, or Chinese punctuation is in use.
    pub fn is_full_width(&self) -> bool {
        self.status_flags()
            .is_some_and(|(full_shape, ascii_punct)| full_shape || !ascii_punct)
    }

    /// Returns Rime's full-shape switch (`半角`/`全角`).
    pub fn is_full_shape(&self) -> bool {
        self.status_flags().is_some_and(|(full_shape, _)| full_shape)
    }

    /// Returns true when Rime uses ASCII punctuation.
    pub fn is_ascii_punct(&self) -> bool {
        self.status_flags().is_some_and(|(_, ascii_punct)| ascii_punct)
    }

    fn status_flags(&self) -> Option<(bool, bool)> {
        if self.session_id == 0 {
            return None;
        }
        let mut status = RimeStatus::default();
        let has_status = unsafe { rime_ffi::RimeGetStatus(self.session_id, &mut status) != 0 };
        if !has_status {
            return None;
        }
        let flags = (status.is_full_shape != 0, status.is_ascii_punct != 0);
        unsafe {
            rime_ffi::RimeFreeStatus(&mut status);
        }
        Some(flags)
    }

    pub fn clear_composition(&mut self) {
        if self.session_id == 0 {
            return;
        }
        unsafe {
            rime_ffi::RimeClearComposition(self.session_id);
        }
    }

    /// Replaces the current composition input without synthesizing key events.
    ///
    /// This is the testing-oriented `RimeSetInput` path: digits and symbols stay
    /// part of the input instead of acting as candidate-selection keys.
    pub fn set_input(&mut self, input: &str) -> Result<(), EngineError> {
        self.ensure_available()?;
        let input = CString::new(input).map_err(|_| EngineError::InvalidInput)?;
        let accepted = unsafe { rime_ffi::RimeSetInput(self.session_id, input.as_ptr()) };
        if accepted == 0 {
            return Err(EngineError::SetInputFailed);
        }
        Ok(())
    }

    pub fn commit_composition(&mut self) -> Result<bool, EngineError> {
        self.ensure_available()?;
        let committed = unsafe { rime_ffi::RimeCommitComposition(self.session_id) };
        Ok(committed != 0)
    }

    fn ensure_available(&self) -> Result<(), EngineError> {
        if self.session_id == 0 {
            return Err(EngineError::SessionUnavailable);
        }
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if self.session_id == 0 {
            return;
        }
        unsafe {
            rime_ffi::RimeDestroySession(self.session_id);
        }
        self.session_id = 0;
    }
}

fn path_to_c_string(path: &Path) -> Result<CString, EngineError> {
    CString::new(path.to_string_lossy().as_bytes()).map_err(|_| EngineError::InitializationFailed)
}

fn bool_to_rime(value: bool) -> Bool {
    if value {
        1
    } else {
        0
    }
}

fn read_context(context: &RimeContext) -> Result<ContextView, EngineError> {
    let preedit = read_c_string(context.composition.preedit)?;
    let candidate_count = context.menu.num_candidates.max(0) as usize;
    let mut candidates = Vec::with_capacity(candidate_count);
    if candidate_count > 0 && !context.menu.candidates.is_null() {
        for index in 0..candidate_count {
            let candidate: &RimeCandidate = unsafe { &*context.menu.candidates.add(index) };
            candidates.push(read_c_string(candidate.text)?);
        }
    }

    Ok(ContextView {
        preedit,
        caret: context.composition.cursor_pos.max(0) as usize,
        candidates,
        highlighted: context.menu.highlighted_candidate_index.max(0) as usize,
        page_no: context.menu.page_no.max(0) as usize,
        is_last_page: context.menu.is_last_page != 0,
    })
}

fn read_commit(commit: &RimeCommit) -> Result<Option<String>, EngineError> {
    let text = read_c_string(commit.text)?;
    if text.is_empty() {
        Ok(None)
    } else {
        Ok(Some(text))
    }
}

fn read_c_string(pointer: *const std::ffi::c_char) -> Result<String, EngineError> {
    if pointer.is_null() {
        return Ok(String::new());
    }
    let value = unsafe { CStr::from_ptr(pointer) };
    value
        .to_str()
        .map(|text| text.to_owned())
        .map_err(|_| EngineError::InvalidUtf8)
}
