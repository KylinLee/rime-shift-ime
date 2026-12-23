use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    canvas, div, prelude::*, px, rgb, Context, Div, MouseExitEvent, Render, ScrollWheelEvent, Stateful, Window,
};
use raw_window_handle::RawWindowHandle;
use ui_protocol::{CandidateSnapshot, UiEvent, UiTheme};
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetWindowLongPtrW, GetWindowRect, SetWindowLongPtrW, SetWindowPos, ShowWindow, GWL_EXSTYLE,
    HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW,
};

use crate::model::{place_window, window_height, UiShared, WheelPager, PANEL_WIDTH, WINDOW_WIDTH};

const BASE_DPI: f32 = 96.0;
const CANDIDATE_LINE_HEIGHT: f32 = 28.0;
const HOVER_POLL_INTERVAL: Duration = Duration::from_millis(100);

pub struct CandidateView {
    shared: Arc<UiShared>,
    hwnd: HWND,
    snapshot: Option<CandidateSnapshot>,
    last_bounds: Option<(i32, i32, i32, i32)>,
    hovered_candidate: Option<usize>,
    wheel_pager: WheelPager,
    wheel_timer_serial: u64,
    wheel_timer_armed: bool,
}

impl CandidateView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>, shared: Arc<UiShared>) -> Self {
        let hwnd = window_hwnd(window);
        ensure_no_activate(hwnd);
        crate::log::log(&format!("candidate view hwnd={hwnd:?} exstyle=0x{:X}", unsafe {
            GetWindowLongPtrW(hwnd, GWL_EXSTYLE)
        }));
        let mut view = Self {
            shared,
            hwnd,
            snapshot: None,
            last_bounds: None,
            hovered_candidate: None,
            wheel_pager: WheelPager::new(),
            wheel_timer_serial: 0,
            wheel_timer_armed: false,
        };
        view.refresh();
        let shared = Arc::clone(&view.shared);
        cx.spawn(async move |this, cx| {
            while shared.wake_rx().recv_async().await.is_ok() {
                if this
                    .update(cx, |view, cx| {
                        view.refresh();
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
                if shared.should_quit() {
                    let _ = cx.update(|cx| cx.quit());
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(HOVER_POLL_INTERVAL).await;
            let Ok(()) = this.update(cx, |view, cx| {
                if view.hovered_candidate.is_some() && !cursor_inside_window(view.hwnd) {
                    view.hovered_candidate = None;
                    cx.notify();
                }
            }) else {
                break;
            };
        })
        .detach();
        view
    }

    fn refresh(&mut self) {
        let previous_generation = self.snapshot.as_ref().map(|snapshot| snapshot.generation);
        let new_snapshot = self.shared.snapshot();
        if previous_generation != new_snapshot.as_ref().map(|snapshot| snapshot.generation) {
            self.hovered_candidate = None;
        }
        if new_snapshot.is_none() {
            self.wheel_pager.clear_pending();
            self.cancel_wheel_timer();
        }
        self.snapshot = new_snapshot;
        crate::log::log(&format!(
            "refresh snapshot={}",
            self.snapshot.as_ref().map_or(0, |snapshot| snapshot.generation)
        ));
        if let Some(snapshot) = self.snapshot.clone() {
            self.apply_window(&snapshot);
        } else {
            self.hide_window();
        }
    }

    fn apply_window(&mut self, snapshot: &CandidateSnapshot) {
        let scale = window_scale(self.hwnd);
        let width = (WINDOW_WIDTH * scale).round().max(1.0) as i32;
        let height = (window_height(snapshot) * scale).round().max(1.0) as i32;
        let (x, y) = place_window(
            snapshot.anchor_x,
            snapshot.anchor_y,
            width,
            height,
            monitor_work_area(snapshot.anchor_x, snapshot.anchor_y),
        );
        let bounds = (x, y, width, height);
        if self.last_bounds == Some(bounds) {
            return;
        }
        self.last_bounds = Some(bounds);
        crate::log::log(&format!(
            "apply window generation={} bounds={bounds:?} scale={scale:.2}",
            snapshot.generation
        ));
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                width,
                height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            // A background helper cannot promote a hidden window into the
            // topmost band in the same call that shows it. Re-assert after
            // ShowWindow so the candidate window stays above the focused host.
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    }

    fn hide_window(&mut self) {
        if self.last_bounds.take().is_some() {
            crate::log::log("hide window");
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }

    fn select(&self, generation: u64, index: usize) {
        crate::log::log(&format!("select generation={generation} index={index}"));
        let _ = self.shared.send_event(UiEvent::Select { generation, index });
    }

    fn page(&self, generation: u64, delta: i32) {
        crate::log::log(&format!("page generation={generation} delta={delta}"));
        if delta != 0 {
            let _ = self.shared.send_event(UiEvent::Page { generation, delta });
        }
    }

    fn cancel_wheel_timer(&mut self) {
        self.wheel_timer_serial = self.wheel_timer_serial.wrapping_add(1);
        self.wheel_timer_armed = false;
    }

    fn page_current(&self, direction: i32) {
        let Some(snapshot) = self.snapshot.as_ref() else {
            return;
        };
        if snapshot.can_page(direction) {
            self.page(snapshot.generation, direction);
        }
    }

    fn request_wheel_page(&mut self, direction: i32, cx: &mut Context<Self>) {
        let now = Instant::now();
        if let Some(direction) = self.wheel_pager.record(direction, now) {
            self.cancel_wheel_timer();
            self.page_current(direction);
            return;
        }
        let Some(delay) = self.wheel_pager.cooldown_remaining(now) else {
            return;
        };
        if self.wheel_timer_armed {
            return;
        }
        self.wheel_timer_armed = true;
        self.wheel_timer_serial = self.wheel_timer_serial.wrapping_add(1);
        let serial = self.wheel_timer_serial;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            this.update(cx, |view, cx| {
                if view.wheel_timer_serial != serial {
                    return;
                }
                view.wheel_timer_armed = false;
                if let Some(direction) = view.wheel_pager.flush(Instant::now()) {
                    view.page_current(direction);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn render_panel(&self, snapshot: &CandidateSnapshot, cx: &mut Context<Self>) -> Stateful<Div> {
        let theme = snapshot.theme;
        let generation = snapshot.generation;
        let can_prev = snapshot.can_page(-1);
        let can_next = snapshot.can_page(1);
        let page_number = snapshot.page + 1;

        let mut panel = div()
            .id("rime-shift-ime-candidates")
            .relative()
            .flex()
            .flex_col()
            .w(px(PANEL_WIDTH))
            .p(px(8.0))
            .bg(rgb(theme.background))
            .text_color(rgb(theme.foreground))
            .rounded_md()
            .border_1()
            .border_color(rgb(theme.border))
            .shadow_lg()
            .font_family("Microsoft YaHei UI")
            .text_size(px(14.0))
            .on_scroll_wheel(cx.listener(move |this, event: &ScrollWheelEvent, _, cx| {
                let delta = event.delta.pixel_delta(px(CANDIDATE_LINE_HEIGHT)).y;
                let direction = if delta < px(0.0) {
                    1
                } else if delta > px(0.0) {
                    -1
                } else {
                    return;
                };
                this.request_wheel_page(direction, cx);
            }));

        let page_controls = (!snapshot.candidates.is_empty()).then(|| {
            let prev_style = if can_prev {
                rgb(theme.foreground)
            } else {
                rgb(theme.border)
            };
            let next_style = if can_next {
                rgb(theme.foreground)
            } else {
                rgb(theme.border)
            };
            div()
                .flex_none()
                .flex()
                .items_center()
                .w(px(72.0))
                .h(px(16.0))
                .gap_1()
                .child(
                    div()
                        .id("page-prev")
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .w(px(16.0))
                        .h(px(16.0))
                        .rounded_sm()
                        .text_size(px(12.0))
                        .text_color(prev_style)
                        .when(can_prev, |button| {
                            button.cursor_pointer().hover(|style| style.bg(rgb(theme.highlight)))
                        })
                        .on_click(cx.listener(move |this, _, _, _| {
                            if this.snapshot.as_ref().is_some_and(|snapshot| snapshot.can_page(-1)) {
                                this.page(generation, -1);
                            }
                        }))
                        .child("◀"),
                )
                .child(
                    div()
                        .flex_none()
                        .w(px(18.0))
                        .text_center()
                        .text_size(px(12.0))
                        .child(format!("{page_number}")),
                )
                .child(
                    div()
                        .id("page-next")
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .w(px(16.0))
                        .h(px(16.0))
                        .rounded_sm()
                        .text_size(px(12.0))
                        .text_color(next_style)
                        .when(can_next, |button| {
                            button.cursor_pointer().hover(|style| style.bg(rgb(theme.highlight)))
                        })
                        .on_click(cx.listener(move |this, _, _, _| {
                            if this.snapshot.as_ref().is_some_and(|snapshot| snapshot.can_page(1)) {
                                this.page(generation, 1);
                            }
                        }))
                        .child("▶"),
                )
        });

        if !snapshot.preedit.is_empty() || snapshot.overlay.is_some() || !snapshot.candidates.is_empty() {
            let preedit = if snapshot.preedit.is_empty() {
                String::new()
            } else {
                caret_marker(&snapshot.preedit, snapshot.caret)
            };
            let mut row = div()
                .flex()
                .items_center()
                .h(px(24.0))
                .gap_2()
                .child(div().flex_1().min_w(px(0.0)).text_size(px(15.0)).child(preedit));
            if let Some(page_controls) = page_controls {
                row = row.child(page_controls);
            }
            panel = panel.child(row);
        }

        if let Some(overlay) = snapshot.overlay.as_ref() {
            panel = panel.child(
                div()
                    .flex()
                    .flex_col()
                    .h(px(38.0))
                    .justify_center()
                    .text_size(px(11.0))
                    .child(format!("{} → {}", overlay.original, overlay.converted))
                    .child(overlay.hint.clone()),
            );
        }

        for (index, candidate) in snapshot.candidates.iter().enumerate() {
            let keyboard_highlighted = index == snapshot.highlighted;
            let hovered = self.hovered_candidate == Some(index);
            let row = div()
                .id(("candidate", index))
                .flex()
                .items_center()
                .h(px(CANDIDATE_LINE_HEIGHT))
                .px_2()
                .gap_2()
                .rounded_sm()
                .cursor_pointer()
                .when(keyboard_highlighted || hovered, |row| row.bg(rgb(theme.highlight)))
                .on_hover(cx.listener(move |view, hovering: &bool, _window, cx| {
                    if *hovering {
                        if view.hovered_candidate != Some(index) {
                            view.hovered_candidate = Some(index);
                            cx.notify();
                        }
                    } else if view.hovered_candidate == Some(index) {
                        view.hovered_candidate = None;
                        cx.notify();
                    }
                }))
                .child(div().w(px(18.0)).text_size(px(12.0)).child(format!("{}", index + 1)))
                .child(div().flex_1().child(candidate.clone()))
                .on_click(cx.listener(move |this, _event, _window, _cx| {
                    this.select(generation, index);
                }));
            panel = panel.child(row);
        }

        let weak = cx.weak_entity();
        panel = panel.child(
            canvas(
                |_, _, _| (),
                move |_, (), window, _cx| {
                    window.on_mouse_event(move |_: &MouseExitEvent, _phase, _window, cx| {
                        weak.update(cx, |view, cx| {
                            if view.hovered_candidate.take().is_some() {
                                cx.notify();
                            }
                        })
                        .ok();
                    });
                },
            )
            .absolute()
            .inset_0(),
        );

        panel
    }

    fn empty_panel(theme: UiTheme) -> Stateful<Div> {
        div()
            .id("rime-shift-ime-empty")
            .flex()
            .w(px(PANEL_WIDTH))
            .h(px(0.0))
            .bg(rgb(theme.background))
    }
}

impl Render for CandidateView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match self.snapshot.clone() {
            Some(snapshot) if !snapshot.candidates.is_empty() || !snapshot.preedit.is_empty() => {
                self.render_panel(&snapshot, cx)
            }
            _ => Self::empty_panel(self.shared.theme()),
        }
    }
}

fn caret_marker(text: &str, caret_utf16: usize) -> String {
    let mut utf16 = 0_usize;
    for (byte_index, ch) in text.char_indices() {
        if utf16 >= caret_utf16 {
            return format!("{}▏{}", &text[..byte_index], &text[byte_index..]);
        }
        utf16 += ch.len_utf16();
    }
    format!("{text}▏")
}

fn cursor_inside_window(hwnd: HWND) -> bool {
    let mut point = POINT::default();
    let mut rect = RECT::default();
    unsafe {
        if GetCursorPos(&mut point).is_err() || GetWindowRect(hwnd, &mut rect).is_err() {
            return true;
        }
    }
    point.x >= rect.left && point.x <= rect.right && point.y >= rect.top && point.y <= rect.bottom
}

fn window_hwnd(window: &Window) -> HWND {
    let handle = raw_window_handle::HasWindowHandle::window_handle(window).expect("GPUI window handle");
    let RawWindowHandle::Win32(win32) = handle.as_raw() else {
        panic!("GPUI returned a non-Win32 window");
    };
    HWND(win32.hwnd.get() as *mut std::ffi::c_void)
}

fn ensure_no_activate(hwnd: HWND) {
    unsafe {
        let current = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let desired = current | WS_EX_NOACTIVATE.0 as isize | WS_EX_TOOLWINDOW.0 as isize;
        if current != desired {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, desired);
        }
    }
}

fn window_scale(hwnd: HWND) -> f32 {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 {
        1.0
    } else {
        dpi as f32 / BASE_DPI
    }
}

fn monitor_work_area(x: i32, y: i32) -> (i32, i32, i32, i32) {
    let monitor = unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) };
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        return (0, 0, i32::MAX, i32::MAX);
    }
    let work = info.rcWork;
    (work.left, work.top, work.right, work.bottom)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caret_marker_clamps_after_the_end() {
        assert_eq!(caret_marker("nihao", 2), "ni▏hao");
        assert_eq!(caret_marker("nihao", 99), "nihao▏");
        assert_eq!(caret_marker("", 0), "▏");
    }

    #[test]
    fn caret_marker_uses_utf16_offsets() {
        assert_eq!(caret_marker("你好abc", 1), "你▏好abc");
        assert_eq!(caret_marker("你好abc", 2), "你好▏abc");
    }
}
