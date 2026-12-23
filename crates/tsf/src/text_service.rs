use std::sync::{Arc, Mutex};

use windows::core::{implement, Interface, Ref, Result};
use windows::Win32::UI::TextServices::{
    ITfCompositionSink, ITfKeyEventSink, ITfKeyTraceEventSink, ITfKeystrokeMgr, ITfSource, ITfTextInputProcessorEx,
    ITfTextInputProcessorEx_Impl, ITfTextInputProcessor_Impl, ITfThreadMgr,
};

use crate::composition_sink::CompositionSink;
use crate::key_sink::KeySink;
use crate::key_trace_sink::KeyTraceSink;
use crate::state::{ComPtr, ServiceState, SharedState};

#[implement(ITfTextInputProcessorEx)]
pub struct TextService {
    state: SharedState,
}

impl TextService {
    pub fn new() -> Self {
        Self {
            state: {
                let state = Arc::new(Mutex::new(ServiceState::new()));
                {
                    let guard = state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    guard.candidate_ui.attach_state(&state);
                }
                state
            },
        }
    }
}

impl ITfTextInputProcessor_Impl for TextService_Impl {
    fn Activate(&self, ptim: Ref<ITfThreadMgr>, tid: u32) -> Result<()> {
        ITfTextInputProcessorEx_Impl::ActivateEx(self, ptim, tid, 0)
    }

    fn Deactivate(&self) -> Result<()> {
        let mut state = match self.state.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        };
        state.deactivate();
        Ok(())
    }
}

impl ITfTextInputProcessorEx_Impl for TextService_Impl {
    fn ActivateEx(&self, ptim: Ref<ITfThreadMgr>, tid: u32, _flags: u32) -> Result<()> {
        let thread_mgr = ptim.ok()?.clone();
        let state = Arc::clone(&self.state);
        let key_sink: ITfKeyEventSink = KeySink {
            state: Arc::clone(&state),
        }
        .into();
        let composition_sink: ITfCompositionSink = CompositionSink {
            state: Arc::clone(&state),
        }
        .into();
        let key_trace_sink: ITfKeyTraceEventSink = KeyTraceSink {
            state: Arc::clone(&state),
        }
        .into();

        {
            let mut guard = match state.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard.thread_mgr = Some(ComPtr::new(thread_mgr.clone()));
            guard.client_id = tid;
            guard.key_sink = Some(ComPtr::new(key_sink.clone()));
            guard.composition_sink = Some(ComPtr::new(composition_sink.clone()));
            if let Err(error) = guard.initialize_engine() {
                guard.deactivate();
                return Err(error);
            }
        }
        crate::debug_log::log("activate");

        let keystroke_mgr: ITfKeystrokeMgr = match thread_mgr.cast() {
            Ok(manager) => manager,
            Err(error) => {
                let mut guard = match state.lock() {
                    Ok(guard) => guard,
                    Err(poisoned) => poisoned.into_inner(),
                };
                guard.deactivate();
                return Err(error);
            }
        };
        if let Err(error) = unsafe { keystroke_mgr.AdviseKeyEventSink(tid, &key_sink, true) } {
            let mut guard = match state.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard.deactivate();
            return Err(error);
        }

        if let Ok(source) = thread_mgr.cast::<ITfSource>() {
            match unsafe { source.AdviseSink(&ITfKeyTraceEventSink::IID, &key_trace_sink) } {
                Ok(cookie) => {
                    let mut guard = match state.lock() {
                        Ok(guard) => guard,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    guard.key_trace_sink = Some(ComPtr::new(key_trace_sink));
                    guard.key_trace_source = Some(ComPtr::new(source));
                    guard.key_trace_cookie = Some(cookie);
                }
                Err(error) => {
                    eprintln!("[rime-shift-ime] key trace sink unavailable: {error}");
                }
            }
        } else {
            eprintln!("[rime-shift-ime] thread manager does not expose ITfSource");
        }
        Ok(())
    }
}
