#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod elevation;
mod log;
mod model;
mod pipe;
mod view;

use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use gpui::{px, size, App, AppContext, Application, Bounds, WindowBounds, WindowKind, WindowOptions};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, SetWindowsHookExW, ShowWindow, UnhookWindowsHookEx, CBT_CREATEWNDW,
    HCBT_CREATEWND, SW_SHOWNOACTIVATE, WH_CBT, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

use crate::model::UiShared;
use crate::view::CandidateView;

/// Hidden topmost owner of the GPUI window.
///
/// Windows only propagates `WS_EX_TOPMOST` to a top-level window when it is
/// created owned by a topmost window. A later `SetWindowPos(HWND_TOPMOST)` is
/// ignored for GPUI's DirectComposition window, so the owner must exist before
/// `CreateWindowExW` runs.
static OWNER_HWND: AtomicIsize = AtomicIsize::new(0);

fn main() {
    // GPUI lays out in logical pixels. Without explicit per-monitor DPI
    // awareness Windows virtualizes SetWindowPos, leaving the right edge of
    // the panel clipped at 125% scaling.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let Some(pipe_name) = parse_pipe_name() else {
        eprintln!("usage: rime-shift-ime-ui --pipe \\\\.\\pipe\\rime-shift-ime-ui-<session>");
        std::process::exit(2);
    };
    if elevation::is_elevated() {
        log::log("refusing to run as an elevated helper");
        return;
    }
    let Some(_singleton) = pipe::acquire_singleton(&pipe_name) else {
        return;
    };
    let shared = UiShared::new();
    log::log(&format!("starting pipe={pipe_name}"));
    pipe::spawn(pipe_name, Arc::clone(&shared));
    spawn_idle_watch(Arc::clone(&shared));

    Application::new().run(move |cx: &mut App| {
        if shared.should_quit() {
            cx.quit();
            return;
        }
        create_topmost_owner();
        let hook = install_create_window_hook();
        let bounds = Bounds::new(gpui::point(px(0.0), px(0.0)), size(px(360.0), px(120.0)));
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            focus: false,
            show: false,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            titlebar: None,
            window_background: gpui::WindowBackgroundAppearance::Transparent,
            ..Default::default()
        };
        let _window = cx
            .open_window(options, move |window, cx| {
                cx.new(|cx| CandidateView::new(window, cx, Arc::clone(&shared)))
            })
            .expect("open GPUI candidate window");
        if let Some(hook) = hook {
            unsafe {
                let _ = UnhookWindowsHookEx(hook);
            }
        }
        log::log("GPUI window opened");
    });
}

fn create_topmost_owner() {
    let owner = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("STATIC"),
            w!(""),
            WS_POPUP,
            -10_000,
            -10_000,
            1,
            1,
            None,
            None,
            None,
            None,
        )
    };
    match owner {
        Ok(owner) => {
            OWNER_HWND.store(owner.0 as isize, Ordering::Release);
            unsafe {
                let _ = ShowWindow(owner, SW_SHOWNOACTIVATE);
            }
            log::log(&format!("topmost owner hwnd={owner:?}"));
        }
        Err(error) => log::log(&format!("CreateWindowExW owner failed: {error}")),
    }
}

fn install_create_window_hook() -> Option<windows::Win32::UI::WindowsAndMessaging::HHOOK> {
    match unsafe { SetWindowsHookExW(WH_CBT, Some(attach_topmost_owner), None, GetCurrentThreadId()) } {
        Ok(hook) => Some(hook),
        Err(error) => {
            log::log(&format!("SetWindowsHookExW failed: {error}"));
            None
        }
    }
}

/// Makes the GPUI DirectComposition window a child of the topmost owner while
/// it is being created. `WS_EX_TOPMOST` cannot be applied afterwards.
unsafe extern "system" fn attach_topmost_owner(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HCBT_CREATEWND as i32 {
        let create = lparam.0 as *mut CBT_CREATEWNDW;
        if !create.is_null() {
            let create_struct = (*create).lpcs;
            if !create_struct.is_null() {
                let owner = OWNER_HWND.load(Ordering::Acquire);
                if owner != 0 && ((*create_struct).dwExStyle & WS_EX_NOREDIRECTIONBITMAP).0 != 0 {
                    (*create_struct).hwndParent = HWND(owner as *mut c_void);
                    crate::log::log(&format!("cbt owner set hwnd={}", wparam.0));
                }
            }
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

fn parse_pipe_name() -> Option<String> {
    let mut arguments = std::env::args().skip(1);
    match arguments.next().as_deref() {
        Some("--pipe") => arguments.next(),
        _ => None,
    }
}

fn spawn_idle_watch(shared: Arc<UiShared>) {
    let _ = std::thread::Builder::new()
        .name("ui-idle-watch".to_owned())
        .spawn(move || loop {
            std::thread::sleep(Duration::from_secs(1));
            if shared.idle_expired() {
                shared.request_quit();
            }
            if shared.should_quit() {
                break;
            }
        });
}
