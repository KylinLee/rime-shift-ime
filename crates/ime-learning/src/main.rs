#![cfg_attr(not(test), windows_subsystem = "windows")]

//! Guided adaptive-learning window.
//!
//! Only keys that arrive while this window is in the foreground are observed.
//! Samples stay in memory for the lifetime of the window; only the fitted
//! model is written to disk. The TSF side applies the model through its
//! message window, so the next retry is decided by the freshly fitted model.

use std::ffi::c_void;
use std::fs::OpenOptions;
use std::io::Write;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use intent_core::adaptive::{
    AdaptiveModel, LearningIntent, LearningSample, LEARNING_MODE_CHINESE, LEARNING_MODE_ENGLISH, LEARNING_RESET,
    WM_LEARNING_COMMAND,
};
use intent_core::config::Params;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetStockObject, UpdateWindow, COLOR_WINDOW, DEFAULT_GUI_FONT, HBRUSH};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, LoadLibraryW};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    keybd_event, GetKeyState, SetFocus, KEYEVENTF_KEYUP, VK_BACK, VK_CAPITAL, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END,
    VK_ESCAPE, VK_HOME, VK_LEFT, VK_LSHIFT, VK_LWIN, VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_RSHIFT,
    VK_RWIN, VK_SHIFT, VK_TAB, VK_UP,
};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowExW,
    GetForegroundWindow, GetMessageW, GetParent, GetWindowThreadProcessId, KillTimer, LoadCursorW, PostMessageW,
    PostQuitMessage, RegisterClassW, SendMessageW, SetTimer, SetWindowTextW, SetWindowsHookExW, ShowWindow,
    TranslateMessage, UnhookWindowsHookEx, HC_ACTION, HHOOK, HMENU, HWND_MESSAGE, IDC_ARROW, KBDLLHOOKSTRUCT, LLKHF_UP,
    MSG, SW_SHOW, WH_KEYBOARD_LL, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLOSE, WM_COMMAND, WM_CREATE, WM_DESTROY,
    WM_LBUTTONDOWN, WM_SETFOCUS, WM_SETFONT, WM_TIMER, WNDCLASSW, WS_CAPTION, WS_CHILD, WS_EX_CLIENTEDGE,
    WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
};

const WINDOW_CLASS: PCWSTR = w!("RimeShiftImeLearning");
const WINDOW_TITLE: PCWSTR = w!("Rime Shift IME · 自适应学习");
const BRIDGE_CLASS: PCWSTR = w!("RimeShiftImeUiBridge");
const EDIT_ID: usize = 100;
const RETRY_ID: usize = 101;
const NEXT_ID: usize = 102;
const FINISH_ID: usize = 103;
const WM_LEARNING_SAMPLE: u32 = WM_APP + 1;
const WM_LEARNING_EDIT_CLICK: u32 = WM_APP + 2;
const PREPARE_TIMER_ID: usize = 1;
const PREPARE_TIMER_MS: u32 = 80;
const CANCEL_TICKS: u8 = 3;
const SWITCH_ATTEMPT_LIMIT: u8 = 12;
const EM_SETEDITSTYLE: u32 = 0x0400 + 204;
const EM_GETEDITSTYLE: u32 = 0x0400 + 205;
const SES_USECTF: usize = 0x0001_0000;

struct Sequence {
    text: &'static str,
    expected: LearningIntent,
    timing_eligible: bool,
    scoring_eligible: bool,
    mode: SequenceMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SequenceMode {
    English,
    #[expect(dead_code, reason = "phase-2 Chinese sequences reuse the same page logic")]
    Chinese,
}

impl SequenceMode {
    fn command(self) -> usize {
        match self {
            Self::English => LEARNING_MODE_ENGLISH,
            Self::Chinese => LEARNING_MODE_CHINESE,
        }
    }
}

const SEQUENCES: &[Sequence] = &[
    Sequence {
        text: "nihao",
        expected: LearningIntent::Convert,
        timing_eligible: true,
        scoring_eligible: true,
        mode: SequenceMode::English,
    },
    Sequence {
        text: "zaijian",
        expected: LearningIntent::Convert,
        timing_eligible: true,
        scoring_eligible: true,
        mode: SequenceMode::English,
    },
    Sequence {
        text: "jintiantianqi",
        expected: LearningIntent::Convert,
        timing_eligible: true,
        scoring_eligible: true,
        mode: SequenceMode::English,
    },
    Sequence {
        text: "womenshi",
        expected: LearningIntent::Convert,
        timing_eligible: true,
        scoring_eligible: true,
        mode: SequenceMode::English,
    },
    Sequence {
        text: "ni2026hao",
        expected: LearningIntent::Convert,
        timing_eligible: true,
        scoring_eligible: true,
        mode: SequenceMode::English,
    },
    Sequence {
        text: "printnihao",
        expected: LearningIntent::ConvertSuffix,
        timing_eligible: false,
        scoring_eligible: false,
        mode: SequenceMode::English,
    },
    Sequence {
        text: "map",
        expected: LearningIntent::KeepEnglish,
        timing_eligible: false,
        scoring_eligible: false,
        mode: SequenceMode::English,
    },
    Sequence {
        text: "world",
        expected: LearningIntent::KeepEnglish,
        timing_eligible: false,
        scoring_eligible: false,
        mode: SequenceMode::English,
    },
];

#[derive(Debug, Clone, Copy)]
struct KeySample {
    t_ns: u64,
    vk: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Preparing {
    cancel_ticks: u8,
    switch_attempts: u8,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Phase {
    /// Escape is in flight; the page must not record any keys.
    Preparing(Preparing),
    /// The IME session was switched; keystrokes are being collected.
    Recording,
    /// Shift was pressed; the sample is about to be finalized.
    AwaitingSample,
}

struct Controls {
    edit: isize,
    instruction: isize,
    prompt: isize,
    status: isize,
}

struct Session {
    main: isize,
    edit: isize,
    instruction: isize,
    prompt: isize,
    status: isize,
    sequence_index: usize,
    samples: Vec<LearningSample>,
    keys: Vec<KeySample>,
    trigger_t_ns: Option<u64>,
    phase: Phase,
    ime_ready: bool,
    base_params: Params,
    started: Instant,
    ctrl_down: bool,
    alt_down: bool,
    win_down: bool,
    held_keys: [bool; 256],
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);
static HOOK: OnceLock<isize> = OnceLock::new();
const EDIT_SUBCLASS_ID: usize = 1;

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    let Ok(module) = (unsafe { GetModuleHandleW(None) }) else {
        log("GetModuleHandleW failed");
        return;
    };
    let instance = HINSTANCE(module.0);
    // RichEdit 4.1 is TSF-aware (unlike the classic EDIT control, whose
    // CUAS text store does not expose the document to selection shifting).
    // Keep the library loaded for the lifetime of the process.
    if unsafe { LoadLibraryW(w!("Msftedit.dll")) }.is_err() {
        log("LoadLibraryW(Msftedit.dll) failed");
        return;
    }

    let window_class = WNDCLASSW {
        lpfnWndProc: Some(window_proc),
        hInstance: instance,
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
        hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as usize as *mut c_void),
        lpszClassName: WINDOW_CLASS,
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassW(&window_class);
    }

    let hwnd = match unsafe {
        CreateWindowExW(
            Default::default(),
            WINDOW_CLASS,
            WINDOW_TITLE,
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_VISIBLE,
            160,
            160,
            760,
            420,
            None,
            None,
            Some(instance),
            None,
        )
    } {
        Ok(hwnd) => hwnd,
        Err(error) => {
            log(&format!("CreateWindowExW failed: {error}"));
            return;
        }
    };

    let Some(controls) = setup_controls(hwnd) else {
        log("control creation failed");
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        return;
    };

    let base_params = match Params::load_from_env() {
        Ok(Some(params)) => params,
        Ok(None) => Params::default(),
        Err(error) => {
            log(&format!("params load failed, using defaults: {error}"));
            Params::default()
        }
    };
    *lock_session() = Some(Session {
        main: hwnd.0 as isize,
        edit: controls.edit,
        instruction: controls.instruction,
        prompt: controls.prompt,
        status: controls.status,
        sequence_index: 0,
        samples: Vec::new(),
        keys: Vec::new(),
        trigger_t_ns: None,
        phase: Phase::Preparing(Preparing {
            cancel_ticks: CANCEL_TICKS,
            switch_attempts: 0,
        }),
        ime_ready: false,
        base_params,
        started: Instant::now(),
        ctrl_down: false,
        alt_down: false,
        win_down: false,
        held_keys: [false; 256],
    });

    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = UpdateWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
        match SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), Some(instance), 0) {
            Ok(hook) => {
                let _ = HOOK.set(hook.0 as isize);
            }
            Err(error) => log(&format!("SetWindowsHookExW failed: {error}")),
        }
    }
    begin_sequence(0);

    let mut message = MSG::default();
    while unsafe { GetMessageW(&mut message, None, 0, 0) }.as_bool() {
        unsafe {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    if let Some(hook) = HOOK.get() {
        unsafe {
            let _ = UnhookWindowsHookEx(HHOOK(*hook as *mut c_void));
        }
    }
}

fn setup_controls(hwnd: HWND) -> Option<Controls> {
    let font = unsafe { GetStockObject(DEFAULT_GUI_FONT) };
    let instruction = create_control(
        hwnd,
        w!("STATIC"),
        "",
        Default::default(),
        WS_CHILD | WS_VISIBLE,
        (24, 18, 700, 46),
        0,
    )?;
    let prompt = create_control(
        hwnd,
        w!("STATIC"),
        "",
        Default::default(),
        WS_CHILD | WS_VISIBLE,
        (24, 68, 700, 28),
        0,
    )?;
    let edit = create_control(
        hwnd,
        w!("RICHEDIT50W"),
        "",
        WS_EX_CLIENTEDGE,
        WS_CHILD | WS_VISIBLE | WS_TABSTOP,
        (24, 102, 700, 30),
        EDIT_ID,
    )?;
    let status = create_control(
        hwnd,
        w!("STATIC"),
        "",
        Default::default(),
        WS_CHILD | WS_VISIBLE,
        (24, 146, 700, 150),
        0,
    )?;

    for control in [instruction, prompt, edit, status] {
        if !font.0.is_null() {
            unsafe {
                let _ = SendMessageW(control, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
            }
        }
    }

    // RichEdit only exposes the real document to TSF when its CTF edit style
    // is enabled. Without this, direct typing leaves the TSF selection stale
    // and English->Chinese conversion fails with a document mismatch.
    unsafe {
        let _ = SendMessageW(
            edit,
            EM_SETEDITSTYLE,
            Some(WPARAM(SES_USECTF)),
            Some(LPARAM(SES_USECTF as isize)),
        );
        let style = SendMessageW(edit, EM_GETEDITSTYLE, None, None).0;
        log(&format!("richedit style=0x{style:X} (SES_USECTF=0x{SES_USECTF:X})"));
    }

    // The RichEdit does not forward WM_PARENTNOTIFY for clicks. Subclass it so
    // any click in the input box resets the sequence; the edit proc stays thin
    // and only posts a message to the main window.
    let subclassed = unsafe { SetWindowSubclass(edit, Some(edit_subclass_proc), EDIT_SUBCLASS_ID, 0) };
    if !subclassed.as_bool() {
        log("SetWindowSubclass(edit) failed");
    }

    for (text, id, x) in [
        ("重试本组", RETRY_ID, 24),
        ("下一条", NEXT_ID, 156),
        ("完成", FINISH_ID, 288),
    ] {
        let button = create_control(
            hwnd,
            w!("BUTTON"),
            text,
            Default::default(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP,
            (x, 312, 116, 32),
            id,
        )?;
        if !font.0.is_null() {
            unsafe {
                let _ = SendMessageW(button, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
            }
        }
    }

    Some(Controls {
        edit: edit.0 as isize,
        instruction: instruction.0 as isize,
        prompt: prompt.0 as isize,
        status: status.0 as isize,
    })
}

fn create_control(
    parent: HWND,
    class: PCWSTR,
    text: &str,
    ex_style: WINDOW_EX_STYLE,
    style: WINDOW_STYLE,
    rect: (i32, i32, i32, i32),
    id: usize,
) -> Option<HWND> {
    let text = wide(text);
    let menu = (id != 0).then_some(HMENU(id as isize as *mut c_void));
    match unsafe {
        CreateWindowExW(
            ex_style,
            class,
            PCWSTR(text.as_ptr()),
            style,
            rect.0,
            rect.1,
            rect.2,
            rect.3,
            Some(parent),
            menu,
            None,
            None,
        )
    } {
        Ok(control) => Some(control),
        Err(error) => {
            log(&format!("CreateWindowExW({id}) failed: {error}"));
            None
        }
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match message {
        WM_CREATE => LRESULT(0),
        WM_SETFOCUS => {
            reset_modifier_flags();
            LRESULT(0)
        }
        WM_LEARNING_EDIT_CLICK => {
            begin_sequence(current_sequence_index());
            LRESULT(0)
        }
        WM_COMMAND => {
            match wparam.0 & 0xffff {
                RETRY_ID => begin_sequence(current_sequence_index()),
                NEXT_ID => begin_sequence((current_sequence_index() + 1) % SEQUENCES.len()),
                FINISH_ID => unsafe {
                    let _ = DestroyWindow(hwnd);
                },
                _ => {}
            }
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == PREPARE_TIMER_ID => {
            advance_prepare(hwnd);
            LRESULT(0)
        }
        WM_LEARNING_SAMPLE => {
            finalize_sample();
            LRESULT(0)
        }
        WM_CLOSE => {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

unsafe extern "system" fn edit_subclass_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _refdata: usize,
) -> LRESULT {
    if message == WM_LBUTTONDOWN {
        if let Ok(parent) = unsafe { GetParent(hwnd) } {
            unsafe {
                let _ = PostMessageW(Some(parent), WM_LEARNING_EDIT_CLICK, WPARAM(0), LPARAM(0));
            }
        }
    }
    unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        handle_hook_key(info.vkCode, info.scanCode, info.flags.contains(LLKHF_UP));
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

fn handle_hook_key(vk: u32, scan_code: u32, is_up: bool) {
    let mut guard = lock_session();
    let Some(session) = guard.as_mut() else {
        return;
    };
    let key_index = (vk & 0xff) as usize;
    let is_repeat = !is_up && session.held_keys[key_index];
    session.held_keys[key_index] = !is_up;

    match vk {
        value if value == VK_CONTROL.0 as u32 => session.ctrl_down = !is_up,
        value if value == VK_MENU.0 as u32 => session.alt_down = !is_up,
        value if value == VK_LWIN.0 as u32 || value == VK_RWIN.0 as u32 => session.win_down = !is_up,
        _ => {}
    }

    if is_left_shift(vk, scan_code) && !is_up {
        let foreground = unsafe { GetForegroundWindow() } == window(session.main);
        if is_repeat
            || session.ctrl_down
            || session.alt_down
            || session.win_down
            || session.phase != Phase::Recording
            || !session.ime_ready
            || !foreground
        {
            return;
        }
        let main = session.main;
        let trigger_t_ns = elapsed_ns(session.started);
        session.trigger_t_ns = Some(trigger_t_ns);
        session.phase = Phase::AwaitingSample;
        drop(guard);
        unsafe {
            let _ = PostMessageW(Some(window(main)), WM_LEARNING_SAMPLE, WPARAM(0), LPARAM(0));
        }
        return;
    }

    if is_up || is_modifier_key(vk) || session.phase != Phase::Recording || !session.ime_ready {
        return;
    }
    if unsafe { GetForegroundWindow() } != window(session.main) {
        return;
    }
    if session.ctrl_down || session.alt_down || session.win_down || is_repeat {
        return;
    }

    session.keys.push(KeySample {
        t_ns: elapsed_ns(session.started),
        vk,
    });
}

fn advance_prepare(hwnd: HWND) {
    let (attempt, should_switch, edit, mode_command) = {
        let mut guard = lock_session();
        let Some(session) = guard.as_mut() else {
            return;
        };
        let Phase::Preparing(preparing) = &mut session.phase else {
            unsafe {
                let _ = KillTimer(Some(hwnd), PREPARE_TIMER_ID);
            }
            return;
        };
        let mode_command = SEQUENCES[session.sequence_index % SEQUENCES.len()].mode.command();
        if preparing.cancel_ticks > 0 {
            preparing.cancel_ticks -= 1;
            (0, false, session.edit, mode_command)
        } else {
            preparing.switch_attempts = preparing.switch_attempts.saturating_add(1);
            (preparing.switch_attempts, true, session.edit, mode_command)
        }
    };
    if !should_switch {
        return;
    }

    let _ = send_local_command(LEARNING_RESET);
    let mode_sent = send_local_command(mode_command);

    let mut guard = lock_session();
    let Some(session) = guard.as_mut() else {
        return;
    };
    if !matches!(session.phase, Phase::Preparing(preparing) if preparing.cancel_ticks == 0) {
        return;
    }
    if mode_sent > 0 || attempt >= SWITCH_ATTEMPT_LIMIT {
        session.ime_ready = mode_sent > 0;
        session.phase = Phase::Recording;
        let ready = session.ime_ready;
        let index = session.sequence_index;
        let samples = session.samples.len();
        drop(guard);
        unsafe {
            let _ = KillTimer(Some(hwnd), PREPARE_TIMER_ID);
        }
        set_text(edit, "");
        set_status(&recording_status(index, samples, ready));
        log(&format!(
            "prepare finished sequence={} ready={ready} local_bridges={mode_sent}",
            index + 1
        ));
    } else if attempt == 1 || attempt % 4 == 0 {
        drop(guard);
        set_status(&format!(
            "正在等待学习页的输入法会话（第 {attempt} 次尝试）。\n请确认任务栏输入法为 Rime Shift IME。"
        ));
    }
}

fn begin_sequence(index: usize) {
    log(&format!("begin sequence index={index}"));
    let (main, edit, instruction, prompt, status) = {
        let mut guard = lock_session();
        let Some(session) = guard.as_mut() else {
            return;
        };
        session.sequence_index = index % SEQUENCES.len();
        session.keys.clear();
        session.trigger_t_ns = None;
        session.ime_ready = false;
        session.ctrl_down = false;
        session.alt_down = false;
        session.win_down = false;
        session.held_keys = [false; 256];
        session.phase = Phase::Preparing(Preparing {
            cancel_ticks: CANCEL_TICKS,
            switch_attempts: 0,
        });
        (
            session.main,
            session.edit,
            session.instruction,
            session.prompt,
            session.status,
        )
    };

    let sequence = &SEQUENCES[index % SEQUENCES.len()];
    set_text(
        instruction,
        &format!(
            "第 {}/{} 组。点击输入框可随时重来。\n输入下面这串字符，输入完立即按左 Shift。期望：{}。",
            index % SEQUENCES.len() + 1,
            SEQUENCES.len(),
            sequence.expected.label()
        ),
    );
    set_text(prompt, &format!("请输入：{}", sequence.text));
    set_text(status, "正在取消上一次输入并切换到本组要求的模式…");
    set_text(edit, "");
    unsafe {
        let _ = SetFocus(Some(window(edit)));
    }
    // Escape is synthesized at the system level. Only send it when this page
    // owns the foreground, otherwise it would clear text in another app.
    if unsafe { GetForegroundWindow() } == window(main) {
        send_escape();
    }
    unsafe {
        let _ = SetTimer(Some(window(main)), PREPARE_TIMER_ID, PREPARE_TIMER_MS, None);
    }
}

fn finalize_sample() {
    let (index, trigger_t_ns, keys, base_params, ime_ready) = {
        let mut guard = lock_session();
        let Some(session) = guard.as_mut() else {
            return;
        };
        if session.phase != Phase::AwaitingSample {
            let phase = session.phase;
            drop(guard);
            log(&format!("finalize skipped: phase={phase:?}"));
            return;
        }
        (
            session.sequence_index,
            session.trigger_t_ns.unwrap_or_default(),
            std::mem::take(&mut session.keys),
            session.base_params.clone(),
            session.ime_ready,
        )
    };

    let sequence = &SEQUENCES[index];
    if !ime_ready || !local_bridge_alive() {
        set_status(
            "没有找到学习页的输入法会话，本次按键未计入样本。\n请确认任务栏输入法为 Rime Shift IME，然后点击“重试本组”。",
        );
        return;
    }
    let caps_lock = (unsafe { GetKeyState(i32::from(VK_CAPITAL.0)) } & 1) != 0;
    if caps_lock {
        set_status("Caps Lock 已开启，输入会变成大写，本次未计入样本。\n请关闭 Caps Lock 后点击“重试本组”。");
        return;
    }
    let trigger_text = keys_to_text(&keys);
    if trigger_text != sequence.text {
        set_status(&format!(
            "输入不匹配：期望 {:?}，实际 {:?}。\n可以点击输入框或“重试本组”重新输入。",
            sequence.text, trigger_text
        ));
        return;
    }

    let sample = match build_sample(sequence, &keys, trigger_t_ns) {
        Ok(sample) => sample,
        Err(reason) => {
            set_status(&format!("本次没有计入样本：{reason}\n请点击“重试本组”。"));
            return;
        }
    };
    let sample_gap_ms = sample.trigger_gap_ms;
    let previous_gate_ms =
        AdaptiveModel::load_default().map_or(base_params.scoring.base_gap_ms, |model| model.scoring.base_gap_ms);
    let samples = {
        let mut guard = lock_session();
        let Some(session) = guard.as_mut() else {
            return;
        };
        session.samples.push(sample);
        session.samples.clone()
    };
    let model = AdaptiveModel::fit(&samples, &base_params);
    let saved = model.save_default();
    let sample_count = samples.len();
    let scoring_status = scoring_status(&model);
    let gate_status = match sample_gap_ms {
        Some(gap) if gap < previous_gate_ms as f64 => format!(
            "本次触发间隙 {gap:.0}ms 低于快速 Shift 硬门 {previous_gate_ms}ms：\n只切换了模式，没有转换（文档未改动）。请稍晚一点按左 Shift 重试。"
        ),
        Some(gap) => format!(
            "本次触发间隙 {gap:.0}ms（快速 Shift 硬门 {previous_gate_ms}ms）。"
        ),
        None => "本次没有测到触发间隙。".to_owned(),
    };

    match saved {
        Ok(path) => {
            log(&format!(
                "model saved path={} samples={sample_count} base_gap={} pinyin_gap={} typing_ref={:.1}",
                path.display(),
                model.scoring.base_gap_ms,
                model.scoring.pinyin_gap_ms,
                model.scoring.typing_reference_ms
            ));
            set_status(&format!(
                "已记录 {sample_count} 条样本，模型已保存，TSF 将在 250ms 内自动加载。\n\
                 {gate_status}\n\
                 base_gap={}ms  pinyin_gap={}ms  typing_ref={:.1}ms\n\
                 {scoring_status}\n\
                 当前候选由旧模型产生；点击“重试本组”后使用新模型。",
                model.scoring.base_gap_ms, model.scoring.pinyin_gap_ms, model.scoring.typing_reference_ms
            ));
        }
        Err(error) => {
            log(&format!("model save failed: {error}"));
            set_status(&format!(
                "训练完成，但模型写入失败：{error}\n请点击“重试本组”或检查目录权限。"
            ));
        }
    }
}

fn keys_to_text(keys: &[KeySample]) -> String {
    let mut text = String::with_capacity(keys.len());
    for key in keys {
        match key.vk {
            0x41..=0x5A => text.push((b'a' + (key.vk - 0x41) as u8) as char),
            0x30..=0x39 => text.push((b'0' + (key.vk - 0x30) as u8) as char),
            _ => text.push('?'),
        }
    }
    text
}

fn build_sample(sequence: &Sequence, keys: &[KeySample], trigger_t_ns: u64) -> Result<LearningSample, String> {
    if keys.iter().any(|key| is_editing_key(key.vk)) {
        return Err("本次包含退格、方向键等编辑键，节奏会被污染".to_owned());
    }
    let Some(last_key) = keys.last() else {
        return Err("没有记录到 Shift 之前的按键".to_owned());
    };
    if trigger_t_ns == 0 {
        return Err("没有记录到 Shift 的时间戳".to_owned());
    }

    let mut letter_gaps_ms = Vec::new();
    for pair in keys.windows(2) {
        if is_letter(pair[0].vk) && is_letter(pair[1].vk) {
            let gap_ms = pair[1].t_ns.saturating_sub(pair[0].t_ns) as f64 / 1_000_000.0;
            if gap_ms > 0.0 {
                letter_gaps_ms.push(gap_ms);
            }
        }
    }
    let trigger_gap_ms = trigger_t_ns.saturating_sub(last_key.t_ns) as f64 / 1_000_000.0;

    Ok(LearningSample {
        expected: sequence.expected,
        timing_eligible: sequence.timing_eligible,
        scoring_eligible: sequence.scoring_eligible,
        trigger_gap_ms: (trigger_gap_ms > 0.0).then_some(trigger_gap_ms),
        log_variance: log_variance(&letter_gaps_ms),
        letter_gap_median_ms: median(&letter_gaps_ms),
        letter_gaps_ms,
    })
}

fn scoring_status(model: &AdaptiveModel) -> String {
    if model.scoring_fitted {
        format!(
            "评分权重：已用 {} 条 Convert/KeepEnglish 样本重新拟合。",
            model.scoring_samples
        )
    } else if model.scoring_samples > 0 {
        format!(
            "评分权重：已有 {} 条标签样本，但缺少 KeepEnglish 样本，权重保持不变。",
            model.scoring_samples
        )
    } else {
        "评分权重：当前序列集不参与权重学习，权重保持不变。".to_owned()
    }
}

fn recording_status(index: usize, samples: usize, ready: bool) -> String {
    let sequence = &SEQUENCES[index % SEQUENCES.len()];
    let mode = if ready {
        "模式已切换。"
    } else {
        "警告：未找到输入法会话，本次按键不会计入样本。"
    };
    format!(
        "{mode}\n第 {}/{} 组：输入 {}，输入完立即按左 Shift。\n已累计 {samples} 条样本。",
        index % SEQUENCES.len() + 1,
        SEQUENCES.len(),
        sequence.text
    )
}

fn send_local_command(command: usize) -> usize {
    let current_process = unsafe { GetCurrentProcessId() };
    let mut count = 0;
    enumerate_bridges(|hwnd| {
        if window_process_id(hwnd) == current_process {
            let handled = unsafe { SendMessageW(hwnd, WM_LEARNING_COMMAND, Some(WPARAM(command)), Some(LPARAM(0))) };
            if handled.0 != 0 {
                count += 1;
            }
        }
    });
    count
}

fn local_bridge_alive() -> bool {
    let current_process = unsafe { GetCurrentProcessId() };
    let mut alive = false;
    enumerate_bridges(|hwnd| {
        alive |= window_process_id(hwnd) == current_process;
    });
    alive
}

fn window_process_id(hwnd: HWND) -> u32 {
    let mut process_id = 0_u32;
    unsafe {
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut process_id));
    }
    process_id
}

fn enumerate_bridges(mut visit: impl FnMut(HWND)) {
    let mut after = None;
    let mut seen = 0;
    while let Ok(hwnd) = unsafe { FindWindowExW(Some(HWND_MESSAGE), after, BRIDGE_CLASS, PCWSTR::null()) } {
        visit(hwnd);
        seen += 1;
        if seen >= 64 {
            break;
        }
        after = Some(hwnd);
    }
}

fn send_escape() {
    unsafe {
        keybd_event(VK_ESCAPE.0 as u8, 0, Default::default(), 0);
        keybd_event(VK_ESCAPE.0 as u8, 0, KEYEVENTF_KEYUP, 0);
    }
}

fn set_status(message: &str) {
    if let Some(status) = current_status() {
        set_text(status, message);
    }
}

fn set_text(handle: isize, message: &str) {
    let message = wide(message);
    if let Err(error) = unsafe { SetWindowTextW(window(handle), PCWSTR(message.as_ptr())) } {
        log(&format!("SetWindowTextW(0x{handle:X}) failed: {error}"));
    }
}

fn current_sequence_index() -> usize {
    lock_session().as_ref().map_or(0, |session| session.sequence_index)
}

fn reset_modifier_flags() {
    if let Some(session) = lock_session().as_mut() {
        session.ctrl_down = false;
        session.alt_down = false;
        session.win_down = false;
    }
}

fn current_status() -> Option<isize> {
    lock_session().as_ref().map(|session| session.status)
}

fn lock_session() -> std::sync::MutexGuard<'static, Option<Session>> {
    SESSION.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn window(raw: isize) -> HWND {
    HWND(raw as *mut c_void)
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn elapsed_ns(started: Instant) -> u64 {
    started.elapsed().as_nanos() as u64
}

fn is_left_shift(vk: u32, scan_code: u32) -> bool {
    vk == VK_LSHIFT.0 as u32 || (vk == VK_SHIFT.0 as u32 && scan_code == 0x2a)
}

fn is_modifier_key(vk: u32) -> bool {
    vk == VK_CONTROL.0 as u32
        || vk == VK_MENU.0 as u32
        || vk == VK_LWIN.0 as u32
        || vk == VK_RWIN.0 as u32
        || vk == VK_SHIFT.0 as u32
        || vk == VK_LSHIFT.0 as u32
        || vk == VK_RSHIFT.0 as u32
}

fn is_letter(vk: u32) -> bool {
    (0x41..=0x5a).contains(&vk)
}

fn is_editing_key(vk: u32) -> bool {
    vk == VK_BACK.0 as u32
        || vk == VK_DELETE.0 as u32
        || vk == VK_LEFT.0 as u32
        || vk == VK_RIGHT.0 as u32
        || vk == VK_UP.0 as u32
        || vk == VK_DOWN.0 as u32
        || vk == VK_HOME.0 as u32
        || vk == VK_END.0 as u32
        || vk == VK_PRIOR.0 as u32
        || vk == VK_NEXT.0 as u32
        || vk == VK_ESCAPE.0 as u32
        || vk == VK_TAB.0 as u32
        || vk == VK_RETURN.0 as u32
}

fn log_variance(gaps_ms: &[f64]) -> Option<f64> {
    if gaps_ms.len() < 2 {
        return None;
    }
    let logs: Vec<f64> = gaps_ms.iter().map(|gap| gap.max(1.0).ln()).collect();
    let mean = logs.iter().sum::<f64>() / logs.len() as f64;
    let variance = logs.iter().map(|value| (value - mean).powi(2)).sum::<f64>() / logs.len() as f64;
    Some(variance)
}

fn median(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|left, right| left.total_cmp(right));
    let middle = sorted.len() / 2;
    if sorted.len() % 2 == 0 {
        Some((sorted[middle - 1] + sorted[middle]) / 2.0)
    } else {
        Some(sorted[middle])
    }
}

fn log(message: &str) {
    let Some(base) = std::env::var_os("LOCALAPPDATA") else {
        return;
    };
    let directory = std::path::PathBuf::from(base).join("rime-shift-ime");
    if std::fs::create_dir_all(&directory).is_err() {
        return;
    }
    let Ok(mut file) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(directory.join("learning.log"))
    else {
        return;
    };
    let _ = writeln!(file, "{message}");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(t_ns: u64, character: u8) -> KeySample {
        KeySample {
            t_ns,
            vk: u32::from(character),
        }
    }

    #[test]
    fn adjacent_letters_produce_gaps_and_the_last_key_produces_the_trigger_gap() {
        let keys = [
            key(0, b'N'),
            key(80_000_000, b'I'),
            key(170_000_000, b'H'),
            key(260_000_000, b'A'),
            key(350_000_000, b'O'),
        ];
        let sample = build_sample(&SEQUENCES[0], &keys, 500_000_000).expect("sample");
        assert_eq!(sample.letter_gaps_ms, vec![80.0, 90.0, 90.0, 90.0]);
        assert_eq!(sample.trigger_gap_ms, Some(150.0));
        assert_eq!(sample.letter_gap_median_ms, Some(90.0));
        assert_eq!(sample.expected, LearningIntent::Convert);
    }

    #[test]
    fn digits_break_the_letter_run_but_still_count_for_the_trigger_gap() {
        // n i 2 0 2 6 h a o: only n-i, h-a, a-o are letter rhythm samples.
        let keys = [
            key(0, b'N'),
            key(80_000_000, b'I'),
            key(200_000_000, b'2'),
            key(300_000_000, b'0'),
            key(400_000_000, b'2'),
            key(500_000_000, b'6'),
            key(600_000_000, b'H'),
            key(680_000_000, b'A'),
            key(760_000_000, b'O'),
        ];
        let sample = build_sample(&SEQUENCES[4], &keys, 900_000_000).expect("sample");
        assert_eq!(sample.letter_gaps_ms, vec![80.0, 80.0, 80.0]);
        assert_eq!(sample.trigger_gap_ms, Some(140.0));
    }

    #[test]
    fn editing_keys_invalidate_the_sample() {
        let keys = [key(0, b'N'), key(80_000_000, b'I'), key(100_000_000, 0x08)];
        assert!(build_sample(&SEQUENCES[0], &keys, 200_000_000).is_err());
    }
}
