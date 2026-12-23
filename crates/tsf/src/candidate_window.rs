use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect, GetMonitorInfoW, GetStockObject,
    InvalidateRect, MonitorFromPoint, SelectObject, SetBkMode, SetTextColor, DEFAULT_GUI_FONT, DT_LEFT, DT_SINGLELINE,
    DT_VCENTER, HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTONEAREST, PAINTSTRUCT, TRANSPARENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW, GetWindowLongPtrW,
    LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassW, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    TranslateMessage, CREATESTRUCTW, GWLP_USERDATA, HWND_TOPMOST, IDC_ARROW, MSG, SWP_NOACTIVATE, SWP_SHOWWINDOW,
    SW_HIDE, SW_SHOWNOACTIVATE, WM_CLOSE, WM_DESTROY, WM_NCCREATE, WM_NCDESTROY, WM_PAINT, WNDCLASSW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const WINDOW_CLASS_NAME: PCWSTR = w!("RimeShiftImeCandidateWindow");
const LINE_HEIGHT: i32 = 24;
const VERTICAL_PADDING: i32 = 6;
const HORIZONTAL_PADDING: i32 = 10;
const WINDOW_WIDTH: i32 = 260;
const MAX_VISIBLE_CANDIDATES: usize = 9;

#[derive(Debug, Default)]
struct CandidateModel {
    candidates: Vec<String>,
    highlighted: usize,
    anchor_x: i32,
    anchor_y: i32,
}

pub struct CandidateWindow {
    hwnd: Arc<AtomicIsize>,
    model: Arc<Mutex<CandidateModel>>,
    thread: Option<JoinHandle<()>>,
}

impl CandidateWindow {
    pub fn new() -> Self {
        let hwnd = Arc::new(AtomicIsize::new(0));
        let model = Arc::new(Mutex::new(CandidateModel::default()));
        let (ready_sender, ready_receiver) = mpsc::channel();

        let thread_hwnd = Arc::clone(&hwnd);
        let thread_model = Arc::clone(&model);
        let thread = thread::Builder::new()
            .name("rime-shift-ime-candidates".to_owned())
            .spawn(move || run_window_thread(thread_hwnd, thread_model, ready_sender))
            .ok();

        match ready_receiver.recv_timeout(Duration::from_secs(2)) {
            Ok(()) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {}
        }

        Self { hwnd, model, thread }
    }

    pub fn update(&self, candidates: &[String], highlighted: usize, anchor: Option<(i32, i32)>) {
        let (anchor_x, anchor_y, visible_count) = {
            let mut model = match self.model.lock() {
                Ok(model) => model,
                Err(poisoned) => poisoned.into_inner(),
            };
            model.candidates.clear();
            model
                .candidates
                .extend(candidates.iter().take(MAX_VISIBLE_CANDIDATES).cloned());
            model.highlighted = highlighted.min(model.candidates.len().saturating_sub(1));
            if let Some((x, y)) = anchor {
                model.anchor_x = x;
                model.anchor_y = y;
            }
            (model.anchor_x, model.anchor_y, model.candidates.len() as i32)
        };

        let hwnd_value = self.hwnd.load(Ordering::Acquire);
        if hwnd_value == 0 || visible_count == 0 {
            self.hide();
            return;
        }

        let height = visible_count * LINE_HEIGHT + VERTICAL_PADDING * 2;
        let (window_x, window_y) = clamp_to_work_area(anchor_x, anchor_y, WINDOW_WIDTH, height);
        let hwnd = HWND(hwnd_value as *mut c_void);
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                window_x,
                window_y,
                WINDOW_WIDTH,
                height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let _ = InvalidateRect(Some(hwnd), None, true);
        }
    }

    pub fn hide(&self) {
        let hwnd_value = self.hwnd.load(Ordering::Acquire);
        if hwnd_value == 0 {
            return;
        }
        unsafe {
            let _ = ShowWindow(HWND(hwnd_value as *mut c_void), SW_HIDE);
        }
    }
}

impl Drop for CandidateWindow {
    fn drop(&mut self) {
        let hwnd_value = self.hwnd.load(Ordering::Acquire);
        if hwnd_value != 0 {
            unsafe {
                let _ = PostMessageW(Some(HWND(hwnd_value as *mut c_void)), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run_window_thread(hwnd_slot: Arc<AtomicIsize>, model: Arc<Mutex<CandidateModel>>, ready_sender: mpsc::Sender<()>) {
    let instance = crate::module_instance();
    register_window_class(instance);

    let parameter = Box::into_raw(Box::new(model)) as *const c_void;
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
            WINDOW_CLASS_NAME,
            w!(""),
            WS_POPUP,
            0,
            0,
            WINDOW_WIDTH,
            LINE_HEIGHT * MAX_VISIBLE_CANDIDATES as i32,
            None,
            None,
            Some(instance),
            Some(parameter),
        )
    };

    let Ok(hwnd) = hwnd else {
        unsafe {
            drop(Box::from_raw(parameter as *mut Arc<Mutex<CandidateModel>>));
        }
        let _ = ready_sender.send(());
        return;
    };

    hwnd_slot.store(hwnd.0 as isize, Ordering::Release);
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
    let _ = ready_sender.send(());

    let mut message = MSG::default();
    unsafe {
        loop {
            let result = GetMessageW(&mut message, None, 0, 0).0;
            if result <= 0 {
                break;
            }
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

fn clamp_to_work_area(x: i32, y: i32, width: i32, height: i32) -> (i32, i32) {
    let monitor = unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        return (x, y);
    }

    let work = info.rcWork;
    let max_x = (work.right - width).max(work.left);
    let max_y = (work.bottom - height).max(work.top);
    (x.clamp(work.left, max_x), y.clamp(work.top, max_y))
}

fn register_window_class(instance: HINSTANCE) {
    let cursor = unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default();
    let window_class = WNDCLASSW {
        style: Default::default(),
        lpfnWndProc: Some(window_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: instance,
        hIcon: Default::default(),
        hCursor: cursor,
        hbrBackground: Default::default(),
        lpszMenuName: PCWSTR::null(),
        lpszClassName: WINDOW_CLASS_NAME,
    };
    unsafe {
        let _ = RegisterClassW(&window_class);
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match message {
        WM_NCCREATE => {
            let create_struct = unsafe { &*(lparam.0 as *const CREATESTRUCTW) };
            let model_pointer = create_struct.lpCreateParams as *mut Arc<Mutex<CandidateModel>>;
            if model_pointer.is_null() {
                return LRESULT(0);
            }
            let model = unsafe { *Box::from_raw(model_pointer) };
            let stored = Box::into_raw(Box::new(model)) as isize;
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, stored);
            }
            LRESULT(1)
        }
        WM_PAINT => {
            paint_window(hwnd);
            LRESULT(0)
        }
        WM_CLOSE => {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe {
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        WM_NCDESTROY => {
            let stored = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
            if stored != 0 {
                unsafe {
                    drop(Box::from_raw(stored as *mut Arc<Mutex<CandidateModel>>));
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                }
            }
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

fn paint_window(hwnd: HWND) {
    let stored = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
    if stored == 0 {
        return;
    }
    let model = unsafe { &*(stored as *const Arc<Mutex<CandidateModel>>) };
    let model = match model.lock() {
        Ok(model) => model,
        Err(poisoned) => poisoned.into_inner(),
    };

    let mut paint = PAINTSTRUCT::default();
    let hdc = unsafe { BeginPaint(hwnd, &mut paint) };
    if hdc.is_invalid() {
        unsafe {
            let _ = EndPaint(hwnd, &paint);
        }
        return;
    }

    let mut client = RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut client) };
    let background = unsafe { CreateSolidBrush(COLORREF(0x00F7F7F7)) };
    unsafe {
        let _ = FillRect(hdc, &client, background);
        let _ = DeleteObject(HGDIOBJ(background.0));
        let _ = SetBkMode(hdc, TRANSPARENT);
        let _ = SetTextColor(hdc, COLORREF(0x00202020));
        let font = GetStockObject(DEFAULT_GUI_FONT);
        let _ = SelectObject(hdc, font);
    }

    for (index, candidate) in model.candidates.iter().enumerate() {
        let top = VERTICAL_PADDING + index as i32 * LINE_HEIGHT;
        let mut line = RECT {
            left: HORIZONTAL_PADDING,
            top,
            right: client.right - HORIZONTAL_PADDING,
            bottom: top + LINE_HEIGHT,
        };
        if index == model.highlighted {
            let highlight = unsafe { CreateSolidBrush(COLORREF(0x00E8F0FE)) };
            unsafe {
                let _ = FillRect(hdc, &line, highlight);
                let _ = DeleteObject(HGDIOBJ(highlight.0));
            }
        }
        let mut text: Vec<u16> = format!("{}. {}", index + 1, candidate).encode_utf16().collect();
        unsafe {
            let _ = DrawTextW(hdc, &mut text, &mut line, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        }
    }

    unsafe {
        let _ = EndPaint(hwnd, &paint);
    }
}
