//! Undo caret correction.
//!
//! TSF hosts choose where the caret lands after undoing a document change. The
//! host restores the deleted English but places the caret at the start of the
//! restored range (`ni|hao`). This sink notices that restore and moves the
//! selection to the end of the restored suffix.

use windows::core::{implement, Interface, Ref, Result};
use windows::Win32::UI::TextServices::{
    ITfContext, ITfEditRecord, ITfEditSession, ITfEditSession_Impl, ITfSource, ITfTextEditSink, ITfTextEditSink_Impl,
    TF_ANCHOR_END, TF_ES_ASYNCDONTCARE, TF_ES_READWRITE,
};

use crate::edit_session::{current_selection, set_selection};
use crate::state::{ComPtr, SharedState, UndoWatch};

#[implement(ITfTextEditSink)]
pub struct TextEditSink {
    pub state: SharedState,
}

impl ITfTextEditSink_Impl for TextEditSink_Impl {
    fn OnEndEdit(&self, pic: Ref<ITfContext>, ec: u32, _record: Ref<ITfEditRecord>) -> Result<()> {
        let Ok(context) = pic.ok() else {
            return Ok(());
        };
        let watch = {
            let state = match self.state.lock() {
                Ok(state) => state,
                Err(poisoned) => poisoned.into_inner(),
            };
            state.undo_watch.clone()
        };
        let Some(watch) = watch else {
            return Ok(());
        };
        if watch.original.is_empty() {
            return Ok(());
        }
        let context = context.clone();

        let forward = read_forward(&context, ec, watch.original.len());
        if forward.as_deref() == Some(watch.original.as_str()) {
            let client_id = {
                let mut state = match self.state.lock() {
                    Ok(state) => state,
                    Err(poisoned) => poisoned.into_inner(),
                };
                state.undo_watch = None;
                state.client_id
            };
            let session = SelectAfterUndo {
                context: ComPtr::new(context.clone()),
                original: watch.original,
            };
            let session: ITfEditSession = session.into();
            let _ = unsafe { context.RequestEditSession(client_id, &session, TF_ES_ASYNCDONTCARE | TF_ES_READWRITE) };
            return Ok(());
        }

        let backward = read_backward(&context, ec, watch.original.len());
        if backward.as_deref() == Some(watch.original.as_str()) {
            let mut state = match self.state.lock() {
                Ok(state) => state,
                Err(poisoned) => poisoned.into_inner(),
            };
            state.undo_watch = None;
        }
        Ok(())
    }
}

#[implement(ITfEditSession)]
struct SelectAfterUndo {
    context: ComPtr<ITfContext>,
    original: String,
}

impl ITfEditSession_Impl for SelectAfterUndo_Impl {
    fn DoEditSession(&self, ec: u32) -> Result<()> {
        let Some(range) = current_selection(&self.context, ec) else {
            return Ok(());
        };
        let length = self.original.len() as i32;
        let mut shifted = 0_i32;
        if unsafe { range.ShiftEnd(ec, length, &mut shifted, std::ptr::null()) }.is_err() || shifted != length {
            return Ok(());
        }
        let mut buffer = vec![0_u16; self.original.len()];
        let mut read = 0_u32;
        if unsafe { range.GetText(ec, 0, &mut buffer, &mut read) }.is_err() || read as usize != buffer.len() {
            return Ok(());
        }
        if String::from_utf16_lossy(&buffer) != self.original {
            return Ok(());
        }
        let _ = unsafe { range.Collapse(ec, TF_ANCHOR_END) };
        let _ = set_selection(&self.context, ec, &range);
        Ok(())
    }
}

/// Advises the text edit sink on the context and arms the undo watch.
pub fn arm(context: &ITfContext, state: SharedState, original: String) {
    ensure(context, state.clone());
    let mut state = match state.lock() {
        Ok(state) => state,
        Err(poisoned) => poisoned.into_inner(),
    };
    state.undo_watch = Some(UndoWatch { original });
}

fn ensure(context: &ITfContext, state: SharedState) {
    let already_advised = {
        let state = match state.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        };
        state
            .text_edit_context
            .as_ref()
            .is_some_and(|current| current.get().as_raw() == context.as_raw())
    };
    if already_advised {
        return;
    }

    let (previous_source, previous_cookie) = {
        let mut state = match state.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        };
        (state.text_edit_source.take(), state.text_edit_cookie.take())
    };
    if let (Some(source), Some(cookie)) = (previous_source, previous_cookie) {
        unsafe {
            let _ = source.get().UnadviseSink(cookie);
        }
    }

    let sink: ITfTextEditSink = TextEditSink { state: state.clone() }.into();
    let Ok(source) = context.cast::<ITfSource>() else {
        eprintln!("[rime-shift-ime] text edit sink: context has no ITfSource");
        return;
    };
    let Ok(cookie) = (unsafe { source.AdviseSink(&ITfTextEditSink::IID, &sink) }) else {
        eprintln!("[rime-shift-ime] text edit sink: AdviseSink failed");
        return;
    };

    let mut state = match state.lock() {
        Ok(state) => state,
        Err(poisoned) => poisoned.into_inner(),
    };
    state.text_edit_sink = Some(ComPtr::new(sink));
    state.text_edit_source = Some(ComPtr::new(source));
    state.text_edit_cookie = Some(cookie);
    state.text_edit_context = Some(ComPtr::new(context.clone()));
}

fn read_forward(context: &ITfContext, ec: u32, length: usize) -> Option<String> {
    let range = current_selection(context, ec)?;
    let requested = length as i32;
    let mut shifted = 0_i32;
    unsafe { range.ShiftEnd(ec, requested, &mut shifted, std::ptr::null()) }.ok()?;
    if shifted != requested {
        return None;
    }
    read_range(&range, ec, length)
}

fn read_backward(context: &ITfContext, ec: u32, length: usize) -> Option<String> {
    let range = current_selection(context, ec)?;
    let requested = -(length as i32);
    let mut shifted = 0_i32;
    unsafe { range.ShiftStart(ec, requested, &mut shifted, std::ptr::null()) }.ok()?;
    if shifted != requested {
        return None;
    }
    read_range(&range, ec, length)
}

fn read_range(range: &windows::Win32::UI::TextServices::ITfRange, ec: u32, length: usize) -> Option<String> {
    let mut buffer = vec![0_u16; length];
    let mut read = 0_u32;
    unsafe { range.GetText(ec, 0, &mut buffer, &mut read) }.ok()?;
    if read as usize != length {
        return None;
    }
    Some(String::from_utf16_lossy(&buffer))
}
