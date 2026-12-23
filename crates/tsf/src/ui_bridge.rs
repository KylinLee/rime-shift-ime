//! GPUI candidate UI bridge.
//!
//! The TSF DLL never links GPUI. A per-session helper process owns the GPUI
//! window and receives full snapshots over a named pipe. Every failure path
//! falls back to the existing Win32 candidate window.

use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io::ErrorKind;
use std::mem::size_of;
use std::os::windows::io::AsRawHandle;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use intent_core::adaptive::{
    default_model_path, AdaptiveModel, LEARNING_MODE_CHINESE, LEARNING_MODE_ENGLISH, LEARNING_RELOAD_MODEL,
    LEARNING_RESET, WM_LEARNING_COMMAND,
};
use ui_protocol::{read_frame, write_frame, CandidateSnapshot, UiCommand, UiEvent, UiMode, UiTheme, PROTOCOL_VERSION};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::Pipes::PeekNamedPipe;
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId, OpenProcessToken};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW, KillTimer, PostMessageW, RegisterClassW,
    SetTimer, SetWindowLongPtrW, CREATESTRUCTW, GWLP_USERDATA, HWND_MESSAGE, WINDOW_STYLE, WM_NCCREATE, WM_NCDESTROY,
    WM_TIMER, WNDCLASSW,
};

use crate::candidate_window::CandidateWindow;
use crate::state::SharedState;

const BRIDGE_CLASS: PCWSTR = w!("RimeShiftImeUiBridge");
const WM_UI_EVENT: u32 = 0x8000 + 1;
const ADAPTIVE_TIMER_ID: usize = 0x5253;
const ADAPTIVE_POLL_MS: u32 = 250;
const COMMAND_QUEUE: usize = 64;
const CONNECT_ATTEMPTS: usize = 30;
const CONNECT_DELAY: Duration = Duration::from_millis(50);
const LAUNCH_BACKOFF_MIN: Duration = Duration::from_secs(5);
const LAUNCH_BACKOFF_MAX: Duration = Duration::from_secs(60);
const ERROR_LOG_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Debug)]
enum BridgeEvent {
    Ui(UiEvent),
    Disconnected,
}

struct BridgeInner {
    hwnd: AtomicIsize,
    connected: AtomicBool,
    shutdown: AtomicBool,
    state: Mutex<Option<SharedState>>,
    adaptive_mtime: Mutex<Option<SystemTime>>,
    pipe_name: String,
    client_id: u64,
}

impl BridgeInner {
    fn post(&self, event: BridgeEvent) {
        let hwnd = self.hwnd.load(Ordering::Acquire);
        if hwnd == 0 {
            return;
        }
        let pointer = Box::into_raw(Box::new(event)) as isize;
        unsafe {
            if PostMessageW(Some(HWND(hwnd as *mut c_void)), WM_UI_EVENT, WPARAM(0), LPARAM(pointer)).is_err() {
                drop(Box::from_raw(pointer as *mut BridgeEvent));
            }
        }
    }

    fn dispatch(&self, event: BridgeEvent) {
        match event {
            BridgeEvent::Ui(event) => {
                crate::debug_log::log(&format!("ui event {event:?}"));
                let state = self
                    .state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone();
                if let Some(state) = state {
                    crate::ui_actions::handle_ui_event(&state, event);
                }
            }
            BridgeEvent::Disconnected => {
                self.connected.store(false, Ordering::Release);
                let state = self
                    .state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone();
                if let Some(state) = state {
                    let mut state = state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    state.candidate_ui.on_gpui_disconnected();
                }
            }
        }
    }
}

pub struct UiBridge {
    inner: Arc<BridgeInner>,
    commands: SyncSender<UiCommand>,
}

impl UiBridge {
    pub fn new() -> Self {
        let inner = Arc::new(BridgeInner {
            hwnd: AtomicIsize::new(0),
            connected: AtomicBool::new(false),
            shutdown: AtomicBool::new(false),
            state: Mutex::new(None),
            adaptive_mtime: Mutex::new(None),
            pipe_name: pipe_name(),
            client_id: unsafe { GetCurrentProcessId() } as u64,
        });
        let (commands, receiver) = sync_channel(COMMAND_QUEUE);
        crate::debug_log::log(&format!("ui bridge pipe={}", inner.pipe_name));

        // An elevated host must not own the per-session pipe: its security
        // descriptor would deny medium-integrity hosts, which then keep
        // spawning helpers that can never create the same pipe. Such hosts
        // fall back to the Win32 candidate window.
        if elevated_process() {
            crate::debug_log::log("ui bridge disabled in elevated host; using Win32 candidates");
            inner.shutdown.store(true, Ordering::Release);
            return Self { inner, commands };
        }

        create_message_window(&inner);
        let _ = spawn_worker(Arc::clone(&inner), receiver);
        Self { inner, commands }
    }

    /// Called after the `SharedState` Arc exists; the message window uses it to
    /// dispatch select/page/disconnect events on the TSF thread.
    pub fn attach_state(&self, state: &SharedState) {
        *self.inner.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(state.clone());
    }

    /// Returns true when the snapshot was accepted by the GPUI path. A full
    /// queue is not a failure: the next snapshot supersedes it.
    pub fn update(&self, snapshot: CandidateSnapshot) -> bool {
        if !self.inner.connected.load(Ordering::Acquire) {
            return false;
        }
        match self.commands.try_send(UiCommand::Update(snapshot)) {
            Ok(()) | Err(TrySendError::Full(_)) => true,
            Err(TrySendError::Disconnected(_)) => false,
        }
    }

    pub fn hide(&self) {
        if self.inner.connected.load(Ordering::Acquire) {
            let _ = self.commands.try_send(UiCommand::Hide);
        }
    }

    pub fn set_theme(&self, theme: UiTheme) {
        if self.inner.connected.load(Ordering::Acquire) {
            let _ = self.commands.try_send(UiCommand::Theme(theme));
        }
    }
}

impl Drop for UiBridge {
    fn drop(&mut self) {
        self.inner.shutdown.store(true, Ordering::Release);
        let hwnd = self.inner.hwnd.swap(0, Ordering::AcqRel);
        if hwnd != 0 {
            unsafe {
                let _ = DestroyWindow(HWND(hwnd as *mut c_void));
            }
        }
    }
}

pub struct CandidateUi {
    win32: CandidateWindow,
    bridge: UiBridge,
    last: Option<LastCandidate>,
    theme: UiTheme,
    last_anchor: Option<(i32, i32)>,
}

struct LastCandidate {
    candidates: Vec<String>,
    highlighted: usize,
    anchor: Option<(i32, i32)>,
}

impl CandidateUi {
    pub fn new() -> Self {
        Self {
            win32: CandidateWindow::new(),
            bridge: UiBridge::new(),
            last: None,
            theme: UiTheme::daylight(),
            last_anchor: None,
        }
    }

    pub fn attach_state(&self, state: &SharedState) {
        self.bridge.attach_state(state);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &mut self,
        preedit: &str,
        caret: usize,
        candidates: &[String],
        highlighted: usize,
        anchor: Option<(i32, i32)>,
        generation: u64,
        chinese: bool,
        page: usize,
        total_pages: Option<usize>,
        full_width: bool,
    ) {
        if let Some(anchor) = anchor {
            self.last_anchor = Some(anchor);
        }
        let anchor = self.last_anchor;
        self.last = Some(LastCandidate {
            candidates: candidates.to_vec(),
            highlighted,
            anchor,
        });
        let snapshot = CandidateSnapshot {
            generation,
            preedit: preedit.to_owned(),
            caret,
            candidates: candidates.to_vec(),
            highlighted,
            page,
            total_pages,
            anchor_x: anchor.map_or(0, |(x, _)| x),
            anchor_y: anchor.map_or(0, |(_, y)| y),
            mode: UiMode { chinese, full_width },
            theme: self.theme,
            overlay: None,
        };
        if self.bridge.update(snapshot) {
            crate::debug_log::log(&format!(
                "candidate ui gpui generation={generation} candidates={} page={page} total={total_pages:?} full_width={full_width}",
                candidates.len()
            ));
            self.win32.hide();
        } else {
            crate::debug_log::log(&format!(
                "candidate ui win32 generation={generation} candidates={} page={page} total={total_pages:?} full_width={full_width}",
                candidates.len()
            ));
            self.win32.update(candidates, highlighted, anchor);
        }
    }

    pub fn hide(&mut self) {
        self.last = None;
        self.bridge.hide();
        self.win32.hide();
    }

    pub fn set_theme(&mut self, theme: UiTheme) {
        self.theme = theme;
        self.bridge.set_theme(theme);
    }

    pub fn on_gpui_disconnected(&mut self) {
        if let Some(last) = self.last.as_ref() {
            self.win32.update(&last.candidates, last.highlighted, last.anchor);
        } else {
            self.win32.hide();
        }
    }
}

impl Default for CandidateUi {
    fn default() -> Self {
        Self::new()
    }
}

fn pipe_name() -> String {
    if let Some(name) = std::env::var_os("RIME_SHIFT_IME_UI_PIPE") {
        return name.to_string_lossy().into_owned();
    }
    let mut session_id = 0_u32;
    let process_id = unsafe { GetCurrentProcessId() };
    let _ = unsafe { ProcessIdToSessionId(process_id, &mut session_id) };
    format!(r"\\.\pipe\rime-shift-ime-ui-v{PROTOCOL_VERSION}-{session_id}")
}

fn create_message_window(inner: &Arc<BridgeInner>) -> HWND {
    let instance = crate::module_instance();
    register_bridge_class(instance);
    let parameter = Box::into_raw(Box::new(Arc::clone(inner))) as *const c_void;
    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            BRIDGE_CLASS,
            w!(""),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(instance),
            Some(parameter),
        )
    };
    let hwnd = match hwnd {
        Ok(hwnd) => {
            inner.hwnd.store(hwnd.0 as isize, Ordering::Release);
            hwnd
        }
        Err(error) => {
            unsafe {
                drop(Box::from_raw(parameter as *mut Arc<BridgeInner>));
            }
            eprintln!("[rime-shift-ime] UI bridge window failed: {error}");
            HWND::default()
        }
    };
    if !hwnd.0.is_null() {
        unsafe {
            SetTimer(Some(hwnd), ADAPTIVE_TIMER_ID, ADAPTIVE_POLL_MS, None);
        }
    }
    hwnd
}

fn register_bridge_class(instance: HINSTANCE) {
    let window_class = WNDCLASSW {
        lpfnWndProc: Some(bridge_proc),
        hInstance: instance,
        lpszClassName: BRIDGE_CLASS,
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassW(&window_class);
    }
}

unsafe extern "system" fn bridge_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match message {
        WM_NCCREATE => {
            let create_struct = unsafe { &*(lparam.0 as *const CREATESTRUCTW) };
            let pointer = create_struct.lpCreateParams as *mut Arc<BridgeInner>;
            if pointer.is_null() {
                return LRESULT(0);
            }
            let inner = unsafe { *Box::from_raw(pointer) };
            let stored = Box::into_raw(Box::new(inner)) as isize;
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, stored);
            }
            LRESULT(1)
        }
        WM_UI_EVENT => {
            let stored = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
            if stored != 0 {
                let inner = unsafe { &*(stored as *const Arc<BridgeInner>) };
                let event = unsafe { *Box::from_raw(lparam.0 as *mut BridgeEvent) };
                inner.dispatch(event);
            } else {
                unsafe {
                    drop(Box::from_raw(lparam.0 as *mut BridgeEvent));
                }
            }
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == ADAPTIVE_TIMER_ID => {
            let stored = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
            if stored != 0 {
                let inner = unsafe { &*(stored as *const Arc<BridgeInner>) };
                reload_adaptive(inner, false);
            }
            LRESULT(0)
        }
        WM_LEARNING_COMMAND => {
            let stored = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
            if stored == 0 {
                return LRESULT(0);
            }
            let inner = unsafe { &*(stored as *const Arc<BridgeInner>) };
            let handled = match wparam.0 {
                LEARNING_MODE_ENGLISH => set_learning_mode(inner, true),
                LEARNING_MODE_CHINESE => set_learning_mode(inner, false),
                LEARNING_RELOAD_MODEL => {
                    reload_adaptive(inner, true);
                    true
                }
                LEARNING_RESET => reset_learning(inner),
                _ => false,
            };
            LRESULT(if handled { 1 } else { 0 })
        }
        WM_NCDESTROY => {
            unsafe {
                let _ = KillTimer(Some(hwnd), ADAPTIVE_TIMER_ID);
            }
            let stored = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
            if stored != 0 {
                unsafe {
                    drop(Box::from_raw(stored as *mut Arc<BridgeInner>));
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                }
            }
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

fn set_learning_mode(inner: &Arc<BridgeInner>, english: bool) -> bool {
    let state = inner
        .state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    let Some(state) = state else {
        return false;
    };
    let mut state = state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let changed = state.is_ascii_mode() != english;
    state.set_ascii_mode(english);
    state.candidate_ui.hide();
    if changed {
        crate::debug_log::log(&format!("learning mode english={english}"));
    }
    true
}

fn reset_learning(inner: &Arc<BridgeInner>) -> bool {
    let state = inner
        .state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    let Some(state) = state else {
        return false;
    };
    let mut state = state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(session) = state.session.as_mut() {
        session.clear_composition();
    }
    state.observer.clear();
    state.shift_tap_pending = false;
    state.backspace_fallback = None;
    state.candidate_ui.hide();
    crate::debug_log::log("learning reset");
    true
}

fn reload_adaptive(inner: &Arc<BridgeInner>, force: bool) {
    let Some(path) = default_model_path() else {
        return;
    };
    let modified = std::fs::metadata(&path).and_then(|metadata| metadata.modified()).ok();
    {
        let mut last = inner
            .adaptive_mtime
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !force && *last == modified {
            return;
        }
        *last = modified;
    }
    let Some(model) = AdaptiveModel::load(&path).ok() else {
        crate::debug_log::log(&format!(
            "adaptive model invalid; keeping previous ({})",
            path.display()
        ));
        return;
    };
    let state = inner
        .state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    if let Some(state) = state {
        let mut state = state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        state.apply_adaptive_model(&model);
    }
}

fn spawn_worker(inner: Arc<BridgeInner>, commands: Receiver<UiCommand>) -> Option<JoinHandle<()>> {
    thread::Builder::new()
        .name("rime-shift-ime-ui-bridge".to_owned())
        .spawn(move || worker_loop(inner, commands))
        .ok()
}

fn worker_loop(inner: Arc<BridgeInner>, commands: Receiver<UiCommand>) {
    let mut last_launch: Option<Instant> = None;
    let mut launch_backoff = LAUNCH_BACKOFF_MIN;
    while !inner.shutdown.load(Ordering::Acquire) {
        let Some(connection) = connect(&inner, &mut last_launch, launch_backoff) else {
            launch_backoff = (launch_backoff * 2).min(LAUNCH_BACKOFF_MAX);
            thread::sleep(Duration::from_millis(500));
            continue;
        };
        let Some(mut pipe) = handshake(connection, &inner) else {
            launch_backoff = (launch_backoff * 2).min(LAUNCH_BACKOFF_MAX);
            thread::sleep(Duration::from_millis(500));
            continue;
        };
        launch_backoff = LAUNCH_BACKOFF_MIN;
        while commands.try_recv().is_ok() {}
        inner.connected.store(true, Ordering::Release);
        crate::debug_log::log("ui bridge connected");

        loop {
            if inner.shutdown.load(Ordering::Acquire) || !inner.connected.load(Ordering::Acquire) {
                break;
            }
            match available_bytes(&pipe) {
                Ok(available) if available > 0 => {
                    match read_frame::<_, UiEvent>(&mut pipe) {
                        Ok(Some(event)) => inner.post(BridgeEvent::Ui(event)),
                        Ok(None) => break,
                        Err(error) => {
                            eprintln!("[rime-shift-ime] UI read failed: {error}");
                            break;
                        }
                    }
                    continue;
                }
                Ok(_) => {}
                Err(error) => {
                    eprintln!("[rime-shift-ime] UI peek failed: {error}");
                    break;
                }
            }
            match commands.recv_timeout(Duration::from_millis(5)) {
                Ok(command) => {
                    if let Err(error) = write_frame(&mut pipe, &command) {
                        eprintln!("[rime-shift-ime] UI write failed: {error}");
                        break;
                    }
                    if matches!(command, UiCommand::Shutdown) {
                        break;
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        inner.connected.store(false, Ordering::Release);
        inner.post(BridgeEvent::Disconnected);
        thread::sleep(Duration::from_millis(250));
    }
}

fn connect(inner: &BridgeInner, last_launch: &mut Option<Instant>, launch_backoff: Duration) -> Option<File> {
    let mut launched = false;
    let mut last_error_log: Option<Instant> = None;
    for _ in 0..CONNECT_ATTEMPTS {
        match OpenOptions::new().read(true).write(true).open(&inner.pipe_name) {
            Ok(file) => return Some(file),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => {
                // Access denied means another helper owns the pipe with a
                // different security descriptor. Launching more helpers
                // cannot succeed; just retry the connection with backoff.
                log_rate_limited(&mut last_error_log, &format!("ui pipe open failed: {error}"));
                thread::sleep(CONNECT_DELAY);
                continue;
            }
        }

        let launch_allowed = last_launch.is_none_or(|at| at.elapsed() >= launch_backoff);
        if !launched && launch_allowed {
            launch_helper(&inner.pipe_name);
            *last_launch = Some(Instant::now());
            launched = true;
        }
        thread::sleep(CONNECT_DELAY);
    }
    None
}

fn log_rate_limited(last_log: &mut Option<Instant>, message: &str) {
    if last_log.is_none_or(|at| at.elapsed() >= ERROR_LOG_INTERVAL) {
        crate::debug_log::log(message);
        *last_log = Some(Instant::now());
    }
}

fn elevated_process() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut returned = 0_u32;
        let result = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut TOKEN_ELEVATION as *mut c_void),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        );
        let _ = CloseHandle(token);
        result.is_ok() && elevation.TokenIsElevated != 0
    }
}

fn launch_helper(pipe_name: &str) {
    let Some(path) = ui_helper_path() else {
        eprintln!("[rime-shift-ime] UI helper executable not found");
        return;
    };
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    crate::debug_log::log(&format!("launching UI helper {} pipe={pipe_name}", path.display()));
    match Command::new(&path)
        .arg("--pipe")
        .arg(pipe_name)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
    {
        Ok(child) => crate::debug_log::log(&format!("UI helper started pid={}", child.id())),
        Err(error) => eprintln!("[rime-shift-ime] could not launch {}: {error}", path.display()),
    }
}

fn ui_helper_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("RIME_SHIFT_IME_UI_EXE") {
        return Some(PathBuf::from(path));
    }
    crate::module_path().and_then(|path| path.parent().map(|parent| parent.join("rime-shift-ime-ui.exe")))
}

fn handshake(mut file: File, inner: &BridgeInner) -> Option<File> {
    write_frame(
        &mut file,
        &UiCommand::Hello {
            version: PROTOCOL_VERSION,
            client_id: inner.client_id,
        },
    )
    .ok()?;
    let ready: Option<UiEvent> = read_frame(&mut file).ok()?;
    match ready {
        Some(UiEvent::Ready { version }) if version == PROTOCOL_VERSION => {}
        other => {
            eprintln!("[rime-shift-ime] UI handshake failed: {other:?}");
            return None;
        }
    }
    Some(file)
}

fn available_bytes(file: &File) -> std::io::Result<u32> {
    let mut available = 0_u32;
    unsafe {
        PeekNamedPipe(HANDLE(file.as_raw_handle()), None, 0, None, Some(&mut available), None)?;
    }
    Ok(available)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Manual smoke: `cargo test -p rime-shift-ime-tsf manual_candidate_ui_smoke -- --ignored --nocapture`
    /// While it sleeps, verify that the installed/debug GPUI candidate window appears.
    #[test]
    #[ignore]
    fn manual_candidate_ui_smoke() {
        let exe = std::env::current_exe()
            .ok()
            .and_then(|path| {
                path.parent()
                    .map(|parent| parent.join("..").join("rime-shift-ime-ui.exe"))
            })
            .filter(|path| path.is_file())
            .or_else(|| {
                std::env::var_os("ProgramFiles")
                    .map(PathBuf::from)
                    .map(|path| path.join("RimeShiftIME").join("rime-shift-ime-ui.exe"))
                    .filter(|path| path.is_file())
            });
        if let Some(exe) = exe {
            std::env::set_var("RIME_SHIFT_IME_UI_EXE", exe);
        }

        let mut ui = CandidateUi::new();
        ui.update(
            "ni'hao",
            6,
            &["你好".to_owned(), "拟好".to_owned(), "你".to_owned()],
            0,
            Some((260, 260)),
            1,
            true,
            0,
            None,
            false,
        );
        thread::sleep(Duration::from_secs(2));
        ui.update(
            "ni'hao",
            6,
            &["你好".to_owned(), "拟好".to_owned(), "你".to_owned()],
            1,
            Some((260, 260)),
            2,
            true,
            0,
            None,
            false,
        );
        thread::sleep(Duration::from_secs(10));
        ui.hide();
        thread::sleep(Duration::from_millis(500));
    }
}
