use windows::core::{implement, Result};
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::TextServices::{ITfKeyTraceEventSink, ITfKeyTraceEventSink_Impl};

use crate::key_sink::finalize_backspace_fallback;
use crate::key_support::raw_key;
use crate::state::SharedState;

#[implement(ITfKeyTraceEventSink)]
pub struct KeyTraceSink {
    pub state: SharedState,
}

impl ITfKeyTraceEventSink_Impl for KeyTraceSink_Impl {
    fn OnKeyTraceDown(&self, wparam: WPARAM, lparam: LPARAM) -> Result<()> {
        self.observe(wparam, lparam, false);
        Ok(())
    }

    fn OnKeyTraceUp(&self, wparam: WPARAM, lparam: LPARAM) -> Result<()> {
        self.observe(wparam, lparam, true);
        Ok(())
    }
}

impl KeyTraceSink {
    fn observe(&self, wparam: WPARAM, lparam: LPARAM, is_key_up: bool) {
        let mut state = match self.state.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        };
        if !state.keyboard_focus || state.session.is_none() {
            return;
        }

        let t_ns = state.now_ns();
        let raw = raw_key(wparam, lparam, t_ns, is_key_up);
        if state.backspace_fallback.is_some() {
            if !is_key_up || raw.vk != rime_core::keymap::VK_BACK {
                return;
            }
            let done = if let Some(pending) = state.backspace_fallback.as_mut() {
                pending.remaining_backspaces = pending.remaining_backspaces.saturating_sub(1);
                pending.remaining_backspaces == 0
            } else {
                false
            };
            if done {
                let ready = finalize_backspace_fallback(&mut state);
                drop(state);
                if let Some((context, update)) = ready {
                    crate::debug_log::log("backspace conversion fallback: backspaces done, starting composition");
                    if let Err(error) = crate::edit_session::request_update(context.get(), self.state.clone(), update) {
                        eprintln!("[rime-shift-ime] backspace conversion start failed: {error}");
                    }
                }
            }
            return;
        }
        let _ = state.observe_key(&raw);
    }
}
