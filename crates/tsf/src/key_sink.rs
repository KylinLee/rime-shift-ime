use std::sync::Arc;

use intent_core::intent::plan_shift_conversion;
use intent_core::scoring::IntentFeatures;
use rime_core::keymap::{
    is_letter_or_digit, is_printable_key, is_shift_left, map_key, VK_BACK, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE,
    VK_HOME, VK_LEFT, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SPACE, VK_TAB, VK_UP,
};
use rime_core::router::{classify_raw, KeyClass};
use rime_core::KeyOutcome;
use windows::core::{implement, Ref, Result, BOOL};
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::TextServices::{ITfContext, ITfKeyEventSink, ITfKeyEventSink_Impl};

use rime_core::conversion_input::{handle_conversion_key, ConversionAction};

use crate::edit_session::{request_conversion_start, request_update};
use crate::key_support::{current_modifiers, raw_key, scan_code, send_backspaces, virtual_key};
use crate::pending_input::{self, PendingAction};
use crate::state::{
    BackspaceFallbackPending, ComPtr, CompositionUpdate, ConversionStartOutcome, ServiceState, SharedState,
};
#[cfg(debug_assertions)]
use crate::trace_recorder::RouteDetails;

#[cfg(debug_assertions)]
fn route_details<'a>(
    stage: &'a str,
    eaten: Option<bool>,
    outcome: Option<&'a str>,
    composing: bool,
    commit: bool,
) -> RouteDetails<'a> {
    RouteDetails {
        stage,
        eaten,
        outcome,
        composing,
        commit,
    }
}

#[implement(ITfKeyEventSink)]
pub struct KeySink {
    pub state: SharedState,
}

impl ITfKeyEventSink_Impl for KeySink_Impl {
    fn OnSetFocus(&self, fforeground: BOOL) -> Result<()> {
        let mut state = match self.state.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        };
        state.keyboard_focus = fforeground.as_bool();
        if !fforeground.as_bool() {
            state.candidate_ui.hide();
            state.last_candidate_anchor = None;
            state.observer.clear();
            state.shift_tap_pending = false;
            state.conversion = None;
            state.backspace_fallback = None;
            state.undo_watch = None;
            state.last_trigger = None;
        }
        Ok(())
    }

    fn OnTestKeyDown(&self, _pic: Ref<ITfContext>, wparam: WPARAM, lparam: LPARAM) -> Result<BOOL> {
        let eaten = self.should_eat_key(wparam, lparam);
        #[cfg(debug_assertions)]
        {
            let mut state = match self.state.lock() {
                Ok(state) => state,
                Err(poisoned) => poisoned.into_inner(),
            };
            let t_ns = state.now_ns();
            let raw = raw_key(wparam, lparam, t_ns, false);
            let composing = state.composition.is_some();
            state.record_trace_route(&raw, route_details("test_down", Some(eaten), None, composing, false));
        }
        Ok(BOOL::from(eaten))
    }

    fn OnTestKeyUp(&self, _pic: Ref<ITfContext>, wparam: WPARAM, lparam: LPARAM) -> Result<BOOL> {
        Ok(BOOL::from(self.is_left_shift(wparam, lparam)))
    }

    fn OnKeyDown(&self, pic: Ref<ITfContext>, wparam: WPARAM, lparam: LPARAM) -> Result<BOOL> {
        Ok(BOOL::from(self.handle_key_down(pic, wparam, lparam)?))
    }

    fn OnKeyUp(&self, pic: Ref<ITfContext>, wparam: WPARAM, lparam: LPARAM) -> Result<BOOL> {
        Ok(BOOL::from(self.handle_key_up(pic, wparam, lparam)?))
    }

    fn OnPreservedKey(&self, _pic: Ref<ITfContext>, _rguid: *const windows::core::GUID) -> Result<BOOL> {
        Ok(BOOL::from(false))
    }
}

impl KeySink {
    fn should_eat_key(&self, wparam: WPARAM, lparam: LPARAM) -> bool {
        let virtual_key = virtual_key(wparam);
        {
            let state = match self.state.lock() {
                Ok(state) => state,
                Err(poisoned) => poisoned.into_inner(),
            };
            if state.backspace_fallback.is_some() {
                return virtual_key != VK_BACK;
            }
        }
        if is_shift_left(virtual_key, scan_code(lparam)) {
            return true;
        }

        {
            let state = match self.state.lock() {
                Ok(state) => state,
                Err(poisoned) => poisoned.into_inner(),
            };
            if state.conversion.is_some() {
                return true;
            }
        }

        let (modifiers, windows_key) = current_modifiers();
        if windows_key || modifiers.ctrl || modifiers.alt {
            return false;
        }

        let state = match self.state.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        };
        if state.session.is_none() || state.is_ascii_mode() {
            return false;
        }
        if state.composition.is_some() {
            return virtual_key != VK_TAB || state.pending.is_some();
        }

        is_letter_or_digit(virtual_key)
            || is_printable_key(virtual_key)
            || rime_core::symbols::symbol_char(virtual_key, modifiers.shift).is_some()
            || matches!(
                virtual_key,
                VK_SPACE
                    | VK_RETURN
                    | VK_BACK
                    | VK_ESCAPE
                    | VK_LEFT
                    | VK_RIGHT
                    | VK_UP
                    | VK_DOWN
                    | VK_PRIOR
                    | VK_NEXT
                    | VK_HOME
                    | VK_END
                    | VK_DELETE
            )
    }

    fn is_left_shift(&self, wparam: WPARAM, lparam: LPARAM) -> bool {
        is_shift_left(virtual_key(wparam), scan_code(lparam))
    }

    fn handle_key_down(&self, pic: Ref<ITfContext>, wparam: WPARAM, lparam: LPARAM) -> Result<bool> {
        let context = pic.ok()?.clone();
        let mut state = match self.state.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        };
        if state.backspace_fallback.is_some() {
            return Ok(virtual_key(wparam) != VK_BACK);
        }
        let t_ns = state.now_ns();
        let raw = raw_key(wparam, lparam, t_ns, false);
        let observed = state.observe_key(&raw);
        let class = observed.map_or_else(|| classify_raw(&raw), |observed| observed.class);
        if state.undo_watch.is_some() && !raw.modifiers.ctrl && !raw.modifiers.alt && !raw.windows_key {
            state.undo_watch = None;
        }

        #[cfg(debug_assertions)]
        {
            let composing = state.composition.is_some();
            state.record_trace_route(&raw, route_details("down_enter", None, None, composing, false));
        }

        if is_shift_left(raw.vk, raw.scan_code) {
            #[cfg(debug_assertions)]
            state.record_trace_route(
                &raw,
                route_details("down_result", None, Some("shift_consume"), false, false),
            );
            return Ok(true);
        }
        if state.conversion.is_some() {
            let action = {
                let ServiceState {
                    conversion, session, ..
                } = &mut *state;
                match (conversion.as_mut(), session.as_mut()) {
                    (Some(conversion), Some(session)) => handle_conversion_key(conversion, session, &raw, class),
                    (Some(_), None) => ConversionAction::Cancel,
                    (None, _) => ConversionAction::Ignore,
                }
            };
            let pass_through = matches!(&action, ConversionAction::CancelAndPass);
            match action {
                ConversionAction::Update(view) => {
                    #[cfg(debug_assertions)]
                    state.record_trace_route(
                        &raw,
                        route_details("down_result", None, Some("convert_preedit"), true, false),
                    );
                    let update = CompositionUpdate::preedit_with_caret(
                        view.preedit,
                        view.candidates,
                        view.highlighted,
                        view.caret,
                    );
                    state.active_context = Some(ComPtr::new(context.clone()));
                    #[cfg(debug_assertions)]
                    state.record_trace_state(&update);
                    drop(state);
                    if let Err(error) = request_update(&context, Arc::clone(&self.state), update) {
                        eprintln!("[rime-shift-ime] conversion update failed: {error}");
                    }
                    return Ok(true);
                }
                ConversionAction::Commit { text, switch_english } => {
                    let original = state
                        .conversion
                        .as_ref()
                        .map(|conversion| conversion.original.clone())
                        .unwrap_or_default();
                    state.conversion = None;
                    state.set_ascii_mode(switch_english);
                    if let Some(session) = state.session.as_mut() {
                        session.clear_composition();
                    }
                    state.observer.clear();
                    state.shift_tap_pending = false;
                    state.pending = None;
                    let update = CompositionUpdate::commit(text);
                    #[cfg(debug_assertions)]
                    {
                        state.record_trace_route(
                            &raw,
                            route_details("down_result", None, Some("convert_commit"), true, true),
                        );
                        state.record_trace_state(&update);
                    }
                    state.active_context = Some(ComPtr::new(context.clone()));
                    drop(state);
                    match request_update(&context, Arc::clone(&self.state), update) {
                        Ok(()) if !switch_english && !original.is_empty() => {
                            crate::text_edit_sink::arm(&context, Arc::clone(&self.state), original);
                        }
                        Ok(()) => {}
                        Err(error) => eprintln!("[rime-shift-ime] conversion commit failed: {error}"),
                    }
                    return Ok(true);
                }
                ConversionAction::CommitAndPass(text) => {
                    let original = state
                        .conversion
                        .as_ref()
                        .map(|conversion| conversion.original.clone())
                        .unwrap_or_default();
                    state.conversion = None;
                    if let Some(session) = state.session.as_mut() {
                        session.clear_composition();
                    }
                    state.observer.clear();
                    state.shift_tap_pending = false;
                    state.pending = None;
                    let update = CompositionUpdate::commit(text);
                    #[cfg(debug_assertions)]
                    {
                        state.record_trace_route(
                            &raw,
                            route_details("down_result", None, Some("convert_commit_pass"), true, true),
                        );
                        state.record_trace_state(&update);
                    }
                    state.active_context = Some(ComPtr::new(context.clone()));
                    drop(state);
                    match request_update(&context, Arc::clone(&self.state), update) {
                        Ok(()) if !original.is_empty() => {
                            crate::text_edit_sink::arm(&context, Arc::clone(&self.state), original);
                        }
                        Ok(()) => {}
                        Err(error) => eprintln!("[rime-shift-ime] conversion commit failed: {error}"),
                    }
                    return Ok(false);
                }
                ConversionAction::Cancel | ConversionAction::CancelAndPass => {
                    let Some(conversion) = state.conversion.take() else {
                        return Ok(true);
                    };
                    state.set_ascii_mode(true);
                    if let Some(session) = state.session.as_mut() {
                        session.clear_composition();
                    }
                    state.observer.clear();
                    state.shift_tap_pending = false;
                    state.pending = None;
                    let update = CompositionUpdate::commit(conversion.original);
                    #[cfg(debug_assertions)]
                    {
                        let outcome = if pass_through {
                            "convert_cancel_pass"
                        } else {
                            "convert_cancel"
                        };
                        state.record_trace_route(&raw, route_details("down_result", None, Some(outcome), true, false));
                        state.record_trace_state(&update);
                    }
                    state.active_context = Some(ComPtr::new(context.clone()));
                    drop(state);
                    if let Err(error) = request_update(&context, Arc::clone(&self.state), update) {
                        eprintln!("[rime-shift-ime] conversion cancel failed: {error}");
                    }
                    return Ok(!pass_through);
                }
                ConversionAction::Ignore => {
                    #[cfg(debug_assertions)]
                    state.record_trace_route(
                        &raw,
                        route_details("down_result", None, Some("convert_ignore"), true, false),
                    );
                    return Ok(true);
                }
            }
        }

        if raw.windows_key || raw.modifiers.ctrl || raw.modifiers.alt {
            #[cfg(debug_assertions)]
            state.record_trace_route(
                &raw,
                route_details("down_result", None, Some("modifier_pass"), false, false),
            );
            return Ok(false);
        }

        if state.pending.is_some() {
            let action = pending_input::handle_pending_key(&mut state, &raw, class);
            match action {
                PendingAction::Update(view) => {
                    #[cfg(debug_assertions)]
                    state.record_trace_route(
                        &raw,
                        route_details("down_result", None, Some("pending_preedit"), true, false),
                    );
                    let update = CompositionUpdate::preedit_with_caret(
                        view.preedit,
                        view.candidates,
                        view.highlighted,
                        view.caret,
                    );
                    state.active_context = Some(ComPtr::new(context.clone()));
                    #[cfg(debug_assertions)]
                    state.record_trace_state(&update);
                    drop(state);
                    let state = Arc::clone(&self.state);
                    if let Err(error) = request_update(&context, state, update) {
                        eprintln!("[rime-shift-ime] pending update failed: {error}");
                    }
                    return Ok(true);
                }
                PendingAction::Commit(text) => {
                    state.pending = None;
                    state.observer.clear();
                    state.shift_tap_pending = false;
                    if let Some(session) = state.session.as_mut() {
                        session.clear_composition();
                    }
                    let update = if text.is_empty() {
                        CompositionUpdate::clear()
                    } else {
                        CompositionUpdate::commit(text)
                    };
                    #[cfg(debug_assertions)]
                    state.record_trace_route(
                        &raw,
                        route_details("down_result", None, Some("pending_commit"), true, false),
                    );
                    #[cfg(debug_assertions)]
                    state.record_trace_state(&update);
                    state.active_context = Some(ComPtr::new(context.clone()));
                    drop(state);
                    let state = Arc::clone(&self.state);
                    if let Err(error) = request_update(&context, state, update) {
                        eprintln!("[rime-shift-ime] pending commit failed: {error}");
                    }
                    return Ok(true);
                }
                PendingAction::Cancel | PendingAction::EndEmpty => {
                    state.pending = None;
                    state.observer.clear();
                    state.shift_tap_pending = false;
                    if let Some(session) = state.session.as_mut() {
                        session.clear_composition();
                    }
                    #[cfg(debug_assertions)]
                    state.record_trace_route(
                        &raw,
                        route_details("down_result", None, Some("pending_cancel"), true, false),
                    );
                    state.active_context = Some(ComPtr::new(context.clone()));
                    drop(state);
                    let state = Arc::clone(&self.state);
                    if let Err(error) = request_update(&context, state, CompositionUpdate::clear()) {
                        eprintln!("[rime-shift-ime] pending cancel failed: {error}");
                    }
                    return Ok(true);
                }
                PendingAction::Ignore => {
                    #[cfg(debug_assertions)]
                    state.record_trace_route(
                        &raw,
                        route_details("down_result", None, Some("pending_ignore"), true, false),
                    );
                    return Ok(true);
                }
                PendingAction::PassThrough => {
                    #[cfg(debug_assertions)]
                    state.record_trace_route(
                        &raw,
                        route_details("down_result", None, Some("pending_pass"), true, false),
                    );
                    return Ok(false);
                }
            }
        }

        if state.session.is_none() || state.is_ascii_mode() {
            #[cfg(debug_assertions)]
            state.record_trace_route(
                &raw,
                route_details("down_result", None, Some("ascii_pass"), false, false),
            );
            return Ok(false);
        }

        if let KeyClass::Punct(half_symbol) = class {
            // A live composition already holds the Chinese preedit/candidates;
            // the TSF composition object is the authoritative state and avoids
            // a second engine context read just to inspect the candidate menu.
            let has_active_composition = state.composition.is_some();
            if has_active_composition {
                if let Some(view) = pending_input::enter_pending(&mut state, half_symbol) {
                    #[cfg(debug_assertions)]
                    state.record_trace_route(
                        &raw,
                        route_details("down_result", None, Some("symbol_pending"), false, false),
                    );
                    let update = CompositionUpdate::preedit_with_caret(
                        view.preedit,
                        view.candidates,
                        view.highlighted,
                        view.caret,
                    );
                    state.active_context = Some(ComPtr::new(context.clone()));
                    #[cfg(debug_assertions)]
                    state.record_trace_state(&update);
                    drop(state);
                    let state = Arc::clone(&self.state);
                    if let Err(error) = request_update(&context, state, update) {
                        eprintln!("[rime-shift-ime] symbol pending failed: {error}");
                    }
                    return Ok(true);
                }
            } else {
                let symbol =
                    rime_core::symbols::chinese_symbol(half_symbol, None).unwrap_or_else(|| half_symbol.to_string());
                if let Some(session) = state.session.as_mut() {
                    session.clear_composition();
                }
                state.observer.clear();
                state.shift_tap_pending = false;
                state.pending = None;
                let update = CompositionUpdate::commit(symbol);
                #[cfg(debug_assertions)]
                {
                    state.record_trace_route(
                        &raw,
                        route_details("down_result", None, Some("symbol_commit"), false, true),
                    );
                    state.record_trace_state(&update);
                }
                state.active_context = Some(ComPtr::new(context.clone()));
                drop(state);
                let state = Arc::clone(&self.state);
                if let Err(error) = request_update(&context, state, update) {
                    eprintln!("[rime-shift-ime] symbol commit failed: {error}");
                }
                return Ok(true);
            }
        }

        let Some(key_event) = map_key(raw.vk, raw.modifiers) else {
            #[cfg(debug_assertions)]
            state.record_trace_route(
                &raw,
                route_details("down_result", None, Some("unmapped_pass"), false, false),
            );
            return Ok(false);
        };
        let Some(session) = state.session.as_mut() else {
            return Ok(false);
        };

        let outcome = match session.process_key(key_event) {
            Ok(outcome) => outcome,
            Err(error) => {
                eprintln!("[rime-shift-ime] process_key failed: {error}");
                #[cfg(debug_assertions)]
                {
                    let detail = format!("process_error: {error}");
                    state.record_trace_route(&raw, route_details("down_result", None, Some(&detail), false, false));
                }
                return Ok(false);
            }
        };
        let commit = match session.take_commit() {
            Ok(commit) => commit,
            Err(error) => {
                eprintln!("[rime-shift-ime] commit failed: {error}");
                None
            }
        };
        let context_view = session.context().ok();

        let composing = context_view.as_ref().is_some_and(|view| !view.preedit.is_empty());
        if outcome == KeyOutcome::NotHandled && !composing && commit.is_none() {
            #[cfg(debug_assertions)]
            state.record_trace_route(
                &raw,
                route_details("down_result", None, Some("not_handled"), false, false),
            );
            let has_composition = state.composition.is_some();
            drop(state);
            if has_composition {
                let state = Arc::clone(&self.state);
                if let Err(error) = request_update(&context, state, CompositionUpdate::clear()) {
                    eprintln!("[rime-shift-ime] stale composition cleanup failed: {error}");
                }
            }
            return Ok(false);
        }

        #[cfg(debug_assertions)]
        {
            let outcome_label = match &commit {
                Some(_) => "commit",
                None if composing => "preedit",
                None => "clear",
            };
            state.record_trace_route(
                &raw,
                route_details("down_result", None, Some(outcome_label), composing, commit.is_some()),
            );
        }

        if commit.is_some() {
            state.observer.clear();
            state.shift_tap_pending = false;
        }

        let update = match commit {
            Some(commit) => CompositionUpdate::commit(commit),
            None => match context_view {
                Some(view) if !view.preedit.is_empty() => {
                    let caret = view.caret_utf16();
                    CompositionUpdate::preedit_with_caret(view.preedit, view.candidates, view.highlighted, caret)
                }
                _ => CompositionUpdate::clear(),
            },
        };

        state.active_context = Some(ComPtr::new(context.clone()));
        #[cfg(debug_assertions)]
        state.record_trace_state(&update);
        drop(state);

        let state = Arc::clone(&self.state);
        if let Err(error) = request_update(&context, state, update) {
            eprintln!("[rime-shift-ime] edit session failed: {error}");
        }
        Ok(true)
    }

    fn handle_key_up(&self, pic: Ref<ITfContext>, wparam: WPARAM, lparam: LPARAM) -> Result<bool> {
        {
            let state = match self.state.lock() {
                Ok(state) => state,
                Err(poisoned) => poisoned.into_inner(),
            };
            if state.backspace_fallback.is_some() {
                return Ok(false);
            }
        }
        let (raw, trigger, was_ascii, context) = {
            let mut state = match self.state.lock() {
                Ok(state) => state,
                Err(poisoned) => poisoned.into_inner(),
            };
            let t_ns = state.now_ns();
            let raw = raw_key(wparam, lparam, t_ns, true);
            let _ = state.observe_key(&raw);

            if !is_shift_left(raw.vk, raw.scan_code) {
                return Ok(false);
            }
            if !state.take_shift_tap() {
                state.last_trigger = None;
                return Ok(true);
            }
            if state.conversion.is_some() {
                // Shift during a candidate composition must not start a second
                // conversion; keep the composition and let Esc/selection decide.
                state.observer.clear();
                state.shift_tap_pending = false;
                return Ok(true);
            }

            let trigger = state.take_trigger();
            let context = pic
                .ok()
                .ok()
                .cloned()
                .or_else(|| state.active_context.as_ref().map(|context| context.get().clone()));
            let was_ascii = state.is_ascii_mode();
            (raw, trigger, was_ascii, context)
        };

        if crate::debug_log::is_enabled() {
            crate::debug_log::log(&format!(
                "trigger gap={:?} last={:?} tail_len={} reliable={:?} split={:?} boundary={:?} run={:?}",
                trigger.gap_ns,
                trigger.last_key_t_ns,
                trigger.tail.as_ref().map_or(0, |tail| tail.letters.len()),
                trigger.tail.as_ref().map(|tail| tail.reliable),
                trigger.tail.as_ref().and_then(|tail| tail.split_igi),
                trigger.timing_boundary,
                trigger.run_text,
            ));
        }

        if was_ascii {
            self.handle_shift_english_to_chinese(context, &raw, &trigger);
        } else {
            self.handle_shift_chinese_to_english(context, &raw);
        }
        Ok(true)
    }

    /// English to Chinese: turn the trailing English suffix into an editable
    /// composition with a candidate window. Escape restores the original text.
    fn handle_shift_english_to_chinese(
        &self,
        context: Option<ITfContext>,
        _raw: &rime_core::RawKey,
        trigger: &intent_core::timing::TriggerSnapshot,
    ) {
        let run_text = trigger.run_text.clone().unwrap_or_default();
        let mut clear_context: Option<ITfContext> = None;
        let started = {
            let mut state = match self.state.lock() {
                Ok(state) => state,
                Err(poisoned) => poisoned.into_inner(),
            };
            let decision = plan_shift_conversion(
                &run_text,
                trigger.timing_boundary,
                &IntentFeatures::from_snapshot(trigger),
                &state.intent_config,
            );
            if crate::debug_log::is_enabled() {
                crate::debug_log::log(&format!(
                    "intent action={:?} reason={} confidence={:.2} region={:?} target={:?}",
                    decision.action,
                    decision.reason.label(),
                    decision.confidence,
                    decision.region,
                    decision.target
                ));
            }

            let target = decision.target;
            let can_start =
                target.is_some() && state.composition.is_none() && state.session.is_some() && context.is_some();
            if can_start {
                let target = target.expect("checked above");
                let source = target.source;
                let backspace_count = source.encode_utf16().count();
                let session = state.session.as_mut().expect("checked above");
                match rime_core::ConversionQuery::begin(session, &source, &source) {
                    Ok(query) => {
                        let view = query.view();
                        state.conversion = Some(query);
                        state.set_ascii_mode(false);
                        if let Some(context) = context.as_ref() {
                            state.active_context = Some(ComPtr::new(context.clone()));
                        }
                        #[cfg(debug_assertions)]
                        state.record_trace_route(
                            _raw,
                            route_details("key_up", None, Some("convert_pending"), false, false),
                        );
                        Some((source, view, backspace_count))
                    }
                    Err(error) => {
                        eprintln!("[rime-shift-ime] conversion query failed; switching mode only: {error}");
                        if let Some(session) = state.session.as_mut() {
                            session.clear_composition();
                            // Degrade to mode switch only: no text is deleted.
                            session.set_ascii_mode(false);
                        }
                        state.conversion = None;
                        state.observer.clear();
                        state.shift_tap_pending = false;
                        state.pending = None;
                        state.candidate_ui.hide();
                        #[cfg(debug_assertions)]
                        state.record_trace_route(
                            _raw,
                            route_details("key_up", None, Some("convert_error"), false, false),
                        );
                        None
                    }
                }
            } else {
                state.toggle_ascii_mode();
                if let Some(session) = state.session.as_mut() {
                    session.clear_composition();
                }
                let was_composing = state.composition.is_some();
                state.observer.clear();
                state.shift_tap_pending = false;
                state.pending = None;
                state.candidate_ui.hide();
                #[cfg(debug_assertions)]
                state.record_trace_route(_raw, route_details("key_up", None, Some("shift_switch"), false, false));
                if was_composing {
                    clear_context = context
                        .clone()
                        .or_else(|| state.active_context.as_ref().map(|context| context.get().clone()));
                    if let Some(context) = clear_context.as_ref() {
                        state.active_context = Some(ComPtr::new(context.clone()));
                    }
                }
                None
            }
        };

        let Some((source, view, backspace_count)) = started else {
            if let Some(context) = clear_context {
                if let Err(error) = request_update(&context, Arc::clone(&self.state), CompositionUpdate::clear()) {
                    eprintln!("[rime-shift-ime] english switch cleanup failed: {error}");
                }
            }
            return;
        };
        let Some(context) = context else {
            let mut state = match self.state.lock() {
                Ok(state) => state,
                Err(poisoned) => poisoned.into_inner(),
            };
            state.conversion = None;
            if let Some(session) = state.session.as_mut() {
                session.clear_composition();
                // Degrade to mode switch only: no text is deleted.
                session.set_ascii_mode(false);
            }
            return;
        };

        let outcome = request_conversion_start(&context, Arc::clone(&self.state), source)
            .unwrap_or(ConversionStartOutcome::Failed);
        match outcome {
            ConversionStartOutcome::Started => {
                let update =
                    CompositionUpdate::preedit_with_caret(view.preedit, view.candidates, view.highlighted, view.caret);
                #[cfg(debug_assertions)]
                let update_for_trace = update.clone();
                if let Err(error) = request_update(&context, Arc::clone(&self.state), update) {
                    eprintln!("[rime-shift-ime] conversion candidate update failed: {error}");
                }
                let mut state = match self.state.lock() {
                    Ok(state) => state,
                    Err(poisoned) => poisoned.into_inner(),
                };
                state.observer.clear();
                state.shift_tap_pending = false;
                state.pending = None;
                #[cfg(debug_assertions)]
                {
                    state.record_trace_route(
                        _raw,
                        route_details("key_up", None, Some("convert_started"), true, false),
                    );
                    state.record_trace_state(&update_for_trace);
                }
            }
            ConversionStartOutcome::UnsupportedRange => {
                let mut state = match self.state.lock() {
                    Ok(state) => state,
                    Err(poisoned) => poisoned.into_inner(),
                };
                let Some(query) = state.conversion.take() else {
                    return;
                };
                state.observer.clear();
                state.shift_tap_pending = false;
                state.pending = None;
                state.candidate_ui.hide();
                state.last_candidate_anchor = None;
                state.backspace_fallback = Some(BackspaceFallbackPending {
                    query,
                    remaining_backspaces: backspace_count,
                });
                crate::debug_log::log(&format!(
                    "backspace conversion fallback: sending {backspace_count} backspaces"
                ));
                #[cfg(debug_assertions)]
                state.record_trace_route(
                    _raw,
                    route_details("key_up", None, Some("fallback_convert_deleting"), false, false),
                );
                drop(state);
                if !send_backspaces(backspace_count) {
                    crate::debug_log::log("backspace conversion failed: SendInput backspaces rejected");
                    let mut state = match self.state.lock() {
                        Ok(state) => state,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    state.backspace_fallback = None;
                    if let Some(session) = state.session.as_mut() {
                        session.clear_composition();
                        session.set_ascii_mode(false);
                    }
                    state.candidate_ui.hide();
                }
            }
            ConversionStartOutcome::Mismatch | ConversionStartOutcome::Failed => {
                let mut state = match self.state.lock() {
                    Ok(state) => state,
                    Err(poisoned) => poisoned.into_inner(),
                };
                state.conversion = None;
                if let Some(session) = state.session.as_mut() {
                    session.clear_composition();
                    // The conversion could not own the document range. Fall
                    // back to a pure mode switch so Shift still reaches the
                    // intended Chinese mode without touching any text.
                    session.set_ascii_mode(false);
                }
                state.observer.clear();
                state.shift_tap_pending = false;
                state.pending = None;
                state.candidate_ui.hide();
                #[cfg(debug_assertions)]
                {
                    let label = match outcome {
                        ConversionStartOutcome::Mismatch => "convert_mismatch",
                        ConversionStartOutcome::Failed => "convert_failed",
                        ConversionStartOutcome::Started => unreachable!(),
                        ConversionStartOutcome::UnsupportedRange => unreachable!(),
                    };
                    state.record_trace_route(_raw, route_details("key_up", None, Some(label), false, false));
                }
            }
        }
    }

    /// Chinese to English: commit the raw pre-edit (or pending stream) as
    /// English and switch the engine to ascii mode.
    fn handle_shift_chinese_to_english(&self, context: Option<ITfContext>, _raw: &rime_core::RawKey) {
        let (update, context) = {
            let mut state = match self.state.lock() {
                Ok(state) => state,
                Err(poisoned) => poisoned.into_inner(),
            };
            let pending_output = state.pending.take().map(|controller| controller.raw_english());
            let rime_output = if pending_output.is_none() {
                state
                    .session
                    .as_ref()
                    .and_then(|session| session.context().ok())
                    .map(|context| {
                        context
                            .preedit
                            .chars()
                            .filter(|character| !character.is_whitespace())
                            .collect::<String>()
                    })
                    .filter(|output| !output.is_empty())
            } else {
                None
            };

            let was_composing = state.composition.is_some();
            state.toggle_ascii_mode();
            if let Some(session) = state.session.as_mut() {
                session.clear_composition();
            }
            state.observer.clear();
            state.shift_tap_pending = false;
            state.candidate_ui.hide();

            let output = pending_output.or(rime_output);
            let update = match output {
                Some(output) if !output.is_empty() => Some(CompositionUpdate::commit(output)),
                _ if was_composing => Some(CompositionUpdate::clear()),
                _ => None,
            };

            #[cfg(debug_assertions)]
            {
                let outcome = if update.as_ref().is_some_and(|update| update.commit.is_some()) {
                    "shift_raw_commit"
                } else {
                    "shift_switch"
                };
                state.record_trace_route(_raw, route_details("key_up", None, Some(outcome), false, false));
                if let Some(update) = update.as_ref() {
                    state.record_trace_state(update);
                }
            }

            let context = context.or_else(|| state.active_context.as_ref().map(|context| context.get().clone()));
            if let Some(context) = context.as_ref() {
                state.active_context = Some(ComPtr::new(context.clone()));
            }
            (update, context)
        };

        let (Some(update), Some(context)) = (update, context) else {
            return;
        };
        if let Err(error) = request_update(&context, Arc::clone(&self.state), update) {
            eprintln!("[rime-shift-ime] shift commit failed: {error}");
        }
    }
}

/// Finalizes the Backspace fallback after all synthetic Backspaces were seen.
/// The pinyin query becomes a normal composition at the caret; Escape can
/// still restore the original English text.
pub(crate) fn finalize_backspace_fallback(state: &mut ServiceState) -> Option<(ComPtr<ITfContext>, CompositionUpdate)> {
    let pending = state.backspace_fallback.take()?;
    let view = pending.query.view();
    let context = state
        .active_context
        .as_ref()
        .map(|context| ComPtr::new(context.get().clone()));
    state.conversion = Some(pending.query);
    state.observer.clear();
    state.shift_tap_pending = false;
    state.pending = None;
    match context {
        Some(context) => Some((
            context,
            CompositionUpdate::preedit_with_caret(view.preedit, view.candidates, view.highlighted, view.caret),
        )),
        None => {
            state.conversion = None;
            if let Some(session) = state.session.as_mut() {
                session.clear_composition();
                session.set_ascii_mode(false);
            }
            state.candidate_ui.hide();
            None
        }
    }
}
