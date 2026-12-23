//! Handles select/page events coming back from the GPUI candidate window.
//!
//! The UI helper never owns a Rime session. It sends a generation-stamped hit
//! result; this module validates it on the TSF thread, mutates the session and
//! drives the same edit-session path as keyboard selection.

use rime_core::keymap::{map_key, VK_NEXT, VK_PRIOR};
use rime_core::{ConversionSelection, Modifiers};
use ui_protocol::UiEvent;
use windows::Win32::UI::TextServices::ITfContext;

use crate::edit_session::request_update;
use crate::state::{ComPtr, CompositionUpdate, ServiceState, SharedState};

type UiOutcome = (ComPtr<ITfContext>, CompositionUpdate, Option<String>);

pub fn handle_ui_event(shared: &SharedState, event: UiEvent) {
    let outcome = {
        let mut state = match shared.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        };
        match event {
            UiEvent::Ready { .. } => None,
            UiEvent::Select { generation, index } => {
                if generation != state.ui_generation {
                    return;
                }
                select(&mut state, index)
            }
            UiEvent::Page { generation, delta } => {
                if generation != state.ui_generation {
                    return;
                }
                page(&mut state, delta)
            }
            UiEvent::Dismiss { generation } => {
                if generation == state.ui_generation {
                    state.candidate_ui.hide();
                }
                None
            }
        }
    };

    let Some((context, update, undo_original)) = outcome else {
        return;
    };
    if let Err(error) = request_update(&context, shared.clone(), update) {
        eprintln!("[rime-shift-ime] UI event update failed: {error}");
        return;
    }
    if let Some(original) = undo_original {
        crate::text_edit_sink::arm(&context, shared.clone(), original);
    }
}

fn select(state: &mut ServiceState, index: usize) -> Option<UiOutcome> {
    let context = state.active_context.as_ref()?.get().clone();
    if let Some(conversion) = state.conversion.as_mut() {
        let session = state.session.as_mut()?;
        let selection = conversion.select(session, index).ok()?;
        let original = conversion.original.clone();
        match selection {
            ConversionSelection::Commit(text) => {
                state.conversion = None;
                state.observer.clear();
                state.ui_generation = state.ui_generation.wrapping_add(1);
                state.candidate_ui.hide();
                return Some((ComPtr::new(context), CompositionUpdate::commit(text), Some(original)));
            }
            ConversionSelection::Updated => {
                let view = conversion.view();
                state.ui_generation = state.ui_generation.wrapping_add(1);
                return Some((
                    ComPtr::new(context),
                    CompositionUpdate::preedit_with_caret(view.preedit, view.candidates, view.highlighted, view.caret),
                    None,
                ));
            }
            ConversionSelection::Ignore => return None,
        }
    }

    if state.pending.is_some() {
        let text = {
            let ServiceState { pending, session, .. } = state;
            let pending = pending.as_mut()?;
            let session = session.as_mut()?;
            let text = pending.select(session, index)?;
            session.clear_composition();
            text
        };
        state.pending = None;
        state.observer.clear();
        state.shift_tap_pending = false;
        state.ui_generation = state.ui_generation.wrapping_add(1);
        state.candidate_ui.hide();
        return Some((ComPtr::new(context), CompositionUpdate::commit(text), None));
    }

    // Ordinary Rime composition: the candidate list is a page-local view of
    // the session's current menu. Selecting a candidate may consume only one
    // segment; keep the composition alive when Rime reports remaining input.
    let session = state.session.as_mut()?;
    session.select_candidate_on_current_page(index).ok()?;
    let commit = session.take_commit().ok().flatten();
    if let Some(text) = commit.filter(|text| !text.is_empty()) {
        session.clear_composition();
        state.observer.clear();
        state.shift_tap_pending = false;
        state.ui_generation = state.ui_generation.wrapping_add(1);
        state.candidate_ui.hide();
        return Some((ComPtr::new(context), CompositionUpdate::commit(text), None));
    }

    let context_view = session.context().ok();
    if let Some(view) = context_view.filter(|view| !view.preedit.is_empty() || !view.candidates.is_empty()) {
        let caret = view.caret_utf16();
        state.ui_generation = state.ui_generation.wrapping_add(1);
        return Some((
            ComPtr::new(context),
            CompositionUpdate::preedit_with_caret(view.preedit, view.candidates, view.highlighted, caret),
            None,
        ));
    }

    session.clear_composition();
    state.ui_generation = state.ui_generation.wrapping_add(1);
    state.candidate_ui.hide();
    Some((ComPtr::new(context), CompositionUpdate::clear(), None))
}

fn page(state: &mut ServiceState, delta: i32) -> Option<UiOutcome> {
    if delta == 0 {
        return None;
    }
    let context = state.active_context.as_ref()?.get().clone();
    let key = map_key(if delta > 0 { VK_NEXT } else { VK_PRIOR }, Modifiers::default())?;
    if let Some(conversion) = state.conversion.as_mut() {
        let session = state.session.as_mut()?;
        conversion.navigate(session, key).ok()?;
        let view = conversion.view();
        state.ui_generation = state.ui_generation.wrapping_add(1);
        return Some((
            ComPtr::new(context),
            CompositionUpdate::preedit_with_caret(view.preedit, view.candidates, view.highlighted, view.caret),
            None,
        ));
    }
    if let Some(pending) = state.pending.as_mut() {
        let session = state.session.as_mut()?;
        pending.navigate(session, key);
        let view = pending.view();
        state.ui_generation = state.ui_generation.wrapping_add(1);
        return Some((
            ComPtr::new(context),
            CompositionUpdate::preedit_with_caret(view.preedit, view.candidates, view.highlighted, view.caret),
            None,
        ));
    }

    let session = state.session.as_mut()?;
    session.process_key(key).ok()?;
    let _ = session.take_commit();
    let view = session.context().ok()?;
    state.ui_generation = state.ui_generation.wrapping_add(1);
    let update = if view.preedit.is_empty() && view.candidates.is_empty() {
        CompositionUpdate::clear()
    } else {
        let caret = view.caret_utf16();
        CompositionUpdate::preedit_with_caret(view.preedit, view.candidates, view.highlighted, caret)
    };
    Some((ComPtr::new(context), update, None))
}
