use std::mem::size_of;

use rime_core::router::RawKey;
use rime_core::Modifiers;
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, VK_BACK, VK_CAPITAL, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};

pub fn virtual_key(wparam: WPARAM) -> u32 {
    wparam.0 as u32
}

pub fn scan_code(lparam: LPARAM) -> u32 {
    ((lparam.0 >> 16) & 0xFF) as u32
}

pub fn is_repeat(lparam: LPARAM) -> bool {
    ((lparam.0 >> 30) & 1) != 0
}

pub fn current_modifiers() -> (Modifiers, bool) {
    let shift = key_down(VK_SHIFT);
    let ctrl = key_down(VK_CONTROL);
    let alt = key_down(VK_MENU);
    let caps_lock = (unsafe { GetKeyState(i32::from(VK_CAPITAL.0)) } & 1) != 0;
    let windows_key = key_down(VK_LWIN) || key_down(VK_RWIN);
    (
        Modifiers {
            shift,
            ctrl,
            alt,
            caps_lock,
        },
        windows_key,
    )
}

pub fn raw_key(wparam: WPARAM, lparam: LPARAM, t_ns: u64, is_key_up: bool) -> RawKey {
    let (modifiers, windows_key) = current_modifiers();
    RawKey {
        vk: virtual_key(wparam),
        scan_code: scan_code(lparam),
        modifiers,
        t_ns,
        is_repeat: !is_key_up && is_repeat(lparam),
        is_key_up,
        windows_key,
    }
}

fn key_down(key: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(i32::from(key.0)) < 0 }
}

/// Synthesizes `count` Backspace down/up pairs to remove already-committed
/// text when the host TSF context cannot expose preceding text via `ITfRange`.
pub fn send_backspaces(count: usize) -> bool {
    if count == 0 {
        return true;
    }
    let scan_code = unsafe { MapVirtualKeyW(u32::from(VK_BACK.0), MAPVK_VK_TO_VSC) } as u16;
    let mut inputs = Vec::with_capacity(count * 2);
    for _ in 0..count {
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_BACK,
                    wScan: scan_code,
                    dwFlags: KEYBD_EVENT_FLAGS(0),
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_BACK,
                    wScan: scan_code,
                    dwFlags: KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
    }
    let sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
    sent == inputs.len() as u32
}
