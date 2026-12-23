use std::mem::{size_of, ManuallyDrop};

use windows::core::{implement, Interface, Result, BOOL};
use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::UI::TextServices::{
    ITfComposition, ITfContext, ITfContextComposition, ITfEditSession, ITfEditSession_Impl, ITfInsertAtSelection,
    ITfRange, TF_AE_NONE, TF_ANCHOR_END, TF_ANCHOR_START, TF_DEFAULT_SELECTION, TF_ES_ASYNCDONTCARE, TF_ES_READ,
    TF_ES_READWRITE, TF_ES_SYNC, TF_IAS_QUERYONLY, TF_SELECTION, TF_SELECTIONSTYLE,
};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetGUIThreadInfo, GetWindowRect, GUITHREADINFO};

use crate::state::{ComPtr, CompositionUpdate, ConversionStartOutcome, SharedState};

const CANDIDATE_GAP: i32 = 6;
const FALLBACK_WINDOW_OFFSET_X: i32 = 16;
const FALLBACK_WINDOW_OFFSET_Y: i32 = 48;

#[implement(ITfEditSession)]
pub struct CompositionEditSession {
    pub state: SharedState,
    pub context: ComPtr<ITfContext>,
    pub update: CompositionUpdate,
}

impl ITfEditSession_Impl for CompositionEditSession_Impl {
    fn DoEditSession(&self, ec: u32) -> Result<()> {
        let context = self.context.get().clone();
        if let Some(commit) = self.update.commit.as_ref() {
            commit_text(&self.state, &context, ec, commit)?;
            return Ok(());
        }

        match self.update.preedit.as_ref() {
            Some(preedit) => update_composition(&self.state, &context, ec, preedit, &self.update)?,
            None => end_composition(&self.state, &context, ec)?,
        }
        Ok(())
    }
}

/// Starts a composition that owns the English suffix and shows the pinyin query.
#[implement(ITfEditSession)]
pub struct ConversionStartEditSession {
    pub state: SharedState,
    pub context: ComPtr<ITfContext>,
    pub source: String,
}

impl ITfEditSession_Impl for ConversionStartEditSession_Impl {
    fn DoEditSession(&self, ec: u32) -> Result<()> {
        let outcome = start_conversion(&self.state, &self.context, ec, &self.source);
        let mut state = match self.state.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        };
        state.conversion_start_outcome = Some(outcome);
        Ok(())
    }
}

fn start_conversion(state: &SharedState, context: &ITfContext, ec: u32, source: &str) -> ConversionStartOutcome {
    let (existing_composition, sink) = {
        let state = match state.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        };
        (state.composition.is_some(), state.composition_sink.as_ref().cloned())
    };
    if existing_composition {
        return ConversionStartOutcome::Failed;
    }
    let Some(sink) = sink else {
        return ConversionStartOutcome::Failed;
    };

    let Some(caret) = current_selection(context, ec) else {
        crate::debug_log::log("start_conversion failed: no selection");
        return ConversionStartOutcome::Failed;
    };
    // Seed the candidate anchor while the caret still sits after the already
    // laid-out English text. Some hosts return no text-extent immediately
    // after StartComposition, so this is the most reliable anchor for the
    // first candidate frame.
    let seed_anchor = range_anchor(context, ec, &caret);
    let source_len = source.len();
    let mut shifted = 0_i32;
    if unsafe { caret.ShiftStart(ec, -(source_len as i32), &mut shifted, std::ptr::null()) }.is_err() {
        crate::debug_log::log(&format!(
            "start_conversion failed: ShiftStart error source_len={source_len}"
        ));
        return ConversionStartOutcome::Failed;
    }
    if shifted == 0 {
        crate::debug_log::log(&format!(
            "start_conversion unsupported: shift source_len={source_len} shifted=0"
        ));
        return ConversionStartOutcome::UnsupportedRange;
    }
    if shifted != -(source_len as i32) {
        crate::debug_log::log(&format!(
            "start_conversion mismatch: shift source_len={source_len} shifted={shifted}"
        ));
        return ConversionStartOutcome::Mismatch;
    }

    let mut buffer = vec![0_u16; source_len];
    let mut read = 0_u32;
    if unsafe { caret.GetText(ec, 0, &mut buffer, &mut read) }.is_err() {
        return ConversionStartOutcome::Failed;
    }
    let text = String::from_utf16_lossy(&buffer);
    if read as usize != source_len || text != source {
        crate::debug_log::log(&format!(
            "start_conversion mismatch: text source_len={source_len} read={read} matched={}",
            read as usize == source_len && text == source
        ));
        return ConversionStartOutcome::Mismatch;
    }

    let Ok(composition_services) = context.cast::<ITfContextComposition>() else {
        return ConversionStartOutcome::Failed;
    };
    let composition = match unsafe { composition_services.StartComposition(ec, &caret, sink.get()) } {
        Ok(composition) => composition,
        Err(_) => return ConversionStartOutcome::Failed,
    };
    let result = (|| -> Result<()> {
        let range = unsafe { composition.GetRange()? };
        let text: Vec<u16> = source.encode_utf16().collect();
        unsafe {
            range.SetText(ec, 0, &text)?;
            range.Collapse(ec, TF_ANCHOR_END)?;
        }
        set_selection(context, ec, &range)
    })();
    if result.is_err() {
        let _ = unsafe { composition.EndComposition(ec) };
        return ConversionStartOutcome::Failed;
    }

    let mut state = match state.lock() {
        Ok(state) => state,
        Err(poisoned) => poisoned.into_inner(),
    };
    if state.composition.is_none() {
        state.composition = Some(ComPtr::new(composition));
        state.last_candidate_anchor = seed_anchor;
        ConversionStartOutcome::Started
    } else {
        drop(state);
        let _ = unsafe { composition.EndComposition(ec) };
        ConversionStartOutcome::Failed
    }
}

#[implement(ITfEditSession)]
pub struct CandidateAnchorProbeEditSession {
    pub state: SharedState,
    pub context: ComPtr<ITfContext>,
}

impl ITfEditSession_Impl for CandidateAnchorProbeEditSession_Impl {
    fn DoEditSession(&self, ec: u32) -> Result<()> {
        let selection = selection_anchor(&self.context, ec);
        let fallback = if selection.is_none() { caret_anchor() } else { None };
        if crate::debug_log::is_enabled() {
            crate::debug_log::log(&format!("pre selection={selection:?} fallback={fallback:?}"));
        }
        if let Some(anchor) = selection {
            let mut state = match self.state.lock() {
                Ok(state) => state,
                Err(poisoned) => poisoned.into_inner(),
            };
            state.last_candidate_anchor = Some(anchor);
        }
        Ok(())
    }
}

#[implement(ITfEditSession)]
pub struct CandidateAnchorEditSession {
    pub state: SharedState,
    pub context: ComPtr<ITfContext>,
    pub preedit: String,
    pub caret: usize,
    pub candidates: Vec<String>,
    pub highlighted: usize,
    pub generation: u64,
}

impl ITfEditSession_Impl for CandidateAnchorEditSession_Impl {
    fn DoEditSession(&self, ec: u32) -> Result<()> {
        let composition = {
            let state = match self.state.lock() {
                Ok(state) => state,
                Err(poisoned) => poisoned.into_inner(),
            };
            if state.candidate_anchor_generation != self.generation {
                return Ok(());
            }
            state.composition.as_ref().cloned()
        };
        let Some(composition) = composition else {
            let mut state = match self.state.lock() {
                Ok(state) => state,
                Err(poisoned) => poisoned.into_inner(),
            };
            if state.candidate_anchor_generation == self.generation {
                state.candidate_ui.hide();
            }
            return Ok(());
        };

        // The post-update selection rect can reflect layout changes (sticky
        // headers, scrolling) sooner than a composition range's rect. Keep a
        // fresher anchor instead of blindly preferring the composition rect.
        let selection = selection_anchor(&self.context, ec);
        let composition_fresh = composition_anchor(&self.context, ec, composition.get());
        let last_anchor = {
            let state = match self.state.lock() {
                Ok(state) => state,
                Err(poisoned) => poisoned.into_inner(),
            };
            if state.candidate_anchor_generation != self.generation {
                return Ok(());
            }
            state.last_candidate_anchor
        };
        if crate::debug_log::is_enabled() {
            crate::debug_log::log(&format!(
                "post selection={selection:?} composition={composition_fresh:?} last={last_anchor:?}"
            ));
        }

        let mut state = match self.state.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        };
        if state.candidate_anchor_generation != self.generation {
            return Ok(());
        }
        let next_anchor = choose_candidate_anchor(selection, composition_fresh, state.last_candidate_anchor);
        if let Some(anchor) = next_anchor {
            state.last_candidate_anchor = Some(anchor);
        }
        let anchor = state
            .last_candidate_anchor
            .filter(|(x, y)| point_inside_foreground_window(*x, *y))
            .or_else(caret_anchor)
            .unwrap_or_default();
        if crate::debug_log::is_enabled() {
            crate::debug_log::log(&format!("final anchor={anchor:?}"));
        }
        let generation = state.ui_generation.wrapping_add(1);
        state.ui_generation = generation;
        let chinese = !state.is_ascii_mode();
        let (page, total_pages, full_width) = state.session.as_ref().map_or((0, None, false), |session| {
            let full_width = session.is_full_width();
            match session.context() {
                Ok(context) => {
                    let page = context.page_no;
                    let total_pages = context.is_last_page.then_some(page + 1);
                    (page, total_pages, full_width)
                }
                Err(_) => (0, None, full_width),
            }
        });
        state.candidate_ui.update(
            &self.preedit,
            self.caret,
            &self.candidates,
            self.highlighted,
            Some(anchor),
            generation,
            chinese,
            page,
            total_pages,
            full_width,
        );
        Ok(())
    }
}

pub fn request_update(context: &ITfContext, state: SharedState, update: CompositionUpdate) -> Result<()> {
    let (client_id, generation) = {
        let mut state = match state.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        };
        state.candidate_anchor_generation = state.candidate_anchor_generation.wrapping_add(1);
        (state.client_id, state.candidate_anchor_generation)
    };

    let candidates = update.candidates.clone();
    let highlighted = update.highlighted;
    let preedit = update.preedit.clone().unwrap_or_default();
    let caret = update.caret.unwrap_or(0);

    if !candidates.is_empty() {
        let probe = CandidateAnchorProbeEditSession {
            state: state.clone(),
            context: ComPtr::new(context.clone()),
        };
        let probe: ITfEditSession = probe.into();
        if let Ok(result) = unsafe { context.RequestEditSession(client_id, &probe, TF_ES_SYNC | TF_ES_READ) } {
            let _ = result.ok();
        }
    }

    let edit_session = CompositionEditSession {
        state: state.clone(),
        context: ComPtr::new(context.clone()),
        update,
    };
    let edit_session: ITfEditSession = edit_session.into();
    let result = unsafe { context.RequestEditSession(client_id, &edit_session, TF_ES_SYNC | TF_ES_READWRITE)? };
    result.ok()?;

    if candidates.is_empty() {
        return Ok(());
    }

    let anchor_session = CandidateAnchorEditSession {
        state,
        context: ComPtr::new(context.clone()),
        preedit,
        caret,
        candidates,
        highlighted,
        generation,
    };
    let anchor_session: ITfEditSession = anchor_session.into();
    let result = unsafe { context.RequestEditSession(client_id, &anchor_session, TF_ES_ASYNCDONTCARE | TF_ES_READ)? };
    result.ok()
}

/// Starts the candidate composition for one trailing English suffix.
pub fn request_conversion_start(
    context: &ITfContext,
    state: SharedState,
    source: String,
) -> Result<ConversionStartOutcome> {
    let client_id = {
        let mut state = match state.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        };
        state.conversion_start_outcome = None;
        state.client_id
    };
    let edit_session = ConversionStartEditSession {
        state: state.clone(),
        context: ComPtr::new(context.clone()),
        source,
    };
    let edit_session: ITfEditSession = edit_session.into();
    let requested = unsafe { context.RequestEditSession(client_id, &edit_session, TF_ES_SYNC | TF_ES_READWRITE) };
    if let Err(error) = requested.and_then(|result| result.ok()) {
        let mut state = match state.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        };
        state.conversion_start_outcome = Some(ConversionStartOutcome::Failed);
        return Err(error);
    }
    let outcome = {
        let mut state = match state.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        };
        state
            .conversion_start_outcome
            .take()
            .unwrap_or(ConversionStartOutcome::Failed)
    };
    Ok(outcome)
}

fn commit_text(state: &SharedState, context: &ITfContext, ec: u32, commit: &str) -> Result<()> {
    let text: Vec<u16> = commit.encode_utf16().collect();
    let composition = {
        let mut state = match state.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        };
        state.composition.take()
    };

    let result = if let Some(composition) = composition {
        let operation = (|| -> Result<()> {
            let range = unsafe { composition.get().GetRange()? };
            unsafe {
                range.SetText(ec, 0, &text)?;
                range.Collapse(ec, TF_ANCHOR_END)?;
            }
            let _ = set_selection(context, ec, &range);
            let end_result = unsafe { composition.get().EndComposition(ec) };
            let _ = set_selection(context, ec, &range);
            end_result
        })();
        if operation.is_err() {
            let _ = unsafe { composition.get().EndComposition(ec) };
        }
        operation
    } else {
        insert_text_at_selection(context, ec, &text)
    };

    hide_candidate_window(state);
    result
}

fn update_composition(
    state: &SharedState,
    context: &ITfContext,
    ec: u32,
    preedit: &str,
    update: &CompositionUpdate,
) -> Result<()> {
    let Some(composition) = ensure_composition(state, context, ec)? else {
        return Ok(());
    };
    let range = unsafe { composition.get().GetRange()? };
    let text: Vec<u16> = preedit.encode_utf16().collect();
    unsafe {
        range.SetText(ec, 0, &text)?;
        match update.caret {
            Some(caret) => {
                if set_caret_in_range(context, ec, &range, caret.min(text.len())).is_err() {
                    range.Collapse(ec, TF_ANCHOR_END)?;
                    set_selection(context, ec, &range)?;
                }
            }
            None => {
                range.Collapse(ec, TF_ANCHOR_END)?;
                set_selection(context, ec, &range)?;
            }
        }
    }

    if update.candidates.is_empty() {
        hide_candidate_window(state);
    }
    Ok(())
}

fn set_caret_in_range(context: &ITfContext, ec: u32, range: &ITfRange, caret: usize) -> Result<()> {
    let caret_range = unsafe { range.Clone()? };
    unsafe {
        caret_range.Collapse(ec, TF_ANCHOR_START)?;
        let mut shifted = 0_i32;
        caret_range.ShiftEnd(ec, caret as i32, &mut shifted, std::ptr::null())?;
        caret_range.Collapse(ec, TF_ANCHOR_END)?;
    }
    set_selection(context, ec, &caret_range)
}

fn ensure_composition(state: &SharedState, context: &ITfContext, ec: u32) -> Result<Option<ComPtr<ITfComposition>>> {
    let existing = {
        let state = match state.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        };
        state.composition.as_ref().cloned()
    };
    if let Some(composition) = existing {
        return Ok(Some(composition));
    }

    let sink = {
        let state = match state.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        };
        state.composition_sink.as_ref().cloned()
    };
    let Some(sink) = sink else {
        return Ok(None);
    };

    let insert: ITfInsertAtSelection = context.cast()?;
    let range = unsafe { insert.InsertTextAtSelection(ec, TF_IAS_QUERYONLY, &[])? };
    let composition_services: ITfContextComposition = context.cast()?;
    let composition = ComPtr::new(unsafe { composition_services.StartComposition(ec, &range, sink.get())? });
    {
        let mut state = match state.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        };
        if state.composition.is_none() {
            state.composition = Some(composition.clone());
        }
    }
    Ok(Some(composition))
}

fn end_composition(state: &SharedState, context: &ITfContext, ec: u32) -> Result<()> {
    let composition = {
        let mut state = match state.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        };
        state.composition.take()
    };

    if let Some(composition) = composition {
        if let Ok(range) = unsafe { composition.get().GetRange() } {
            let _ = unsafe { range.SetText(ec, 0, &[]) };
            let _ = unsafe { range.Collapse(ec, TF_ANCHOR_START) };
            let _ = set_selection(context, ec, &range);
        }
        let _ = unsafe { composition.get().EndComposition(ec) };
    }

    hide_candidate_window(state);
    Ok(())
}

fn hide_candidate_window(state: &SharedState) {
    let mut state = match state.lock() {
        Ok(state) => state,
        Err(poisoned) => poisoned.into_inner(),
    };
    state.candidate_ui.hide();
}

fn choose_candidate_anchor(
    selection: Option<(i32, i32)>,
    composition: Option<(i32, i32)>,
    last: Option<(i32, i32)>,
) -> Option<(i32, i32)> {
    // Some hosts report a fresh selection rect after sticky/scroll layout
    // changes, while a composition range can still carry the previous frame's
    // coordinates. Keep an existing fresh anchor over the composition rect.
    selection.or(last).or(composition)
}

pub(crate) fn current_selection(context: &ITfContext, ec: u32) -> Option<ITfRange> {
    let mut selection = [TF_SELECTION::default()];
    let mut fetched = 0u32;
    unsafe {
        context
            .GetSelection(ec, TF_DEFAULT_SELECTION, &mut selection, &mut fetched)
            .ok()?
    };
    if fetched == 0 {
        return None;
    }
    unsafe { ManuallyDrop::take(&mut selection[0].range) }
}

fn selection_anchor(context: &ITfContext, ec: u32) -> Option<(i32, i32)> {
    let range = current_selection(context, ec)?;
    range_anchor(context, ec, &range)
}

fn composition_anchor(context: &ITfContext, ec: u32, composition: &ITfComposition) -> Option<(i32, i32)> {
    let range = unsafe { composition.GetRange().ok()? };
    unsafe { range.Collapse(ec, TF_ANCHOR_END).ok()? };
    range_anchor(context, ec, &range)
}

fn range_anchor(context: &ITfContext, ec: u32, range: &ITfRange) -> Option<(i32, i32)> {
    let view = unsafe { context.GetActiveView().ok()? };
    let mut rectangle = RECT::default();
    let mut clipped = BOOL::from(false);
    unsafe { view.GetTextExt(ec, range, &mut rectangle, &mut clipped).ok()? };
    if rectangle.left == 0 && rectangle.top == 0 {
        return None;
    }
    if !rectangle_inside_foreground_window(&rectangle) {
        return None;
    }
    Some((rectangle.left, rectangle.bottom + CANDIDATE_GAP))
}

fn point_inside_foreground_window(x: i32, y: i32) -> bool {
    let mut window = RECT::default();
    let foreground = unsafe { GetForegroundWindow() };
    if foreground.is_invalid() || unsafe { GetWindowRect(foreground, &mut window) }.is_err() {
        return true;
    }
    x >= window.left && x <= window.right && y >= window.top && y <= window.bottom + FALLBACK_WINDOW_OFFSET_Y
}

fn rectangle_inside_foreground_window(rectangle: &RECT) -> bool {
    let mut window = RECT::default();
    let foreground = unsafe { GetForegroundWindow() };
    if foreground.is_invalid() || unsafe { GetWindowRect(foreground, &mut window) }.is_err() {
        return true;
    }
    rectangle.left >= window.left
        && rectangle.left <= window.right
        && rectangle.top >= window.top
        && rectangle.top <= window.bottom
}

fn caret_anchor() -> Option<(i32, i32)> {
    unsafe {
        let mut info = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        if GetGUIThreadInfo(0, &mut info).is_ok() && !info.hwndCaret.is_invalid() {
            let mut point = POINT {
                x: info.rcCaret.left,
                y: info.rcCaret.bottom,
            };
            if ClientToScreen(info.hwndCaret, &mut point).as_bool() {
                return Some((point.x, point.y + CANDIDATE_GAP));
            }
        }

        let foreground = GetForegroundWindow();
        if !foreground.is_invalid() {
            let mut window = RECT::default();
            if GetWindowRect(foreground, &mut window).is_ok() {
                return Some((
                    window.left + FALLBACK_WINDOW_OFFSET_X,
                    window.top + FALLBACK_WINDOW_OFFSET_Y,
                ));
            }
        }
    }
    None
}

fn insert_text_at_selection(context: &ITfContext, ec: u32, text: &[u16]) -> Result<()> {
    let insert: ITfInsertAtSelection = context.cast()?;
    let range = unsafe { insert.InsertTextAtSelection(ec, TF_IAS_QUERYONLY, &[])? };
    unsafe {
        range.SetText(ec, 0, text)?;
        range.Collapse(ec, TF_ANCHOR_END)?;
    }
    set_selection(context, ec, &range)?;
    Ok(())
}

pub(crate) fn set_selection(context: &ITfContext, ec: u32, range: &ITfRange) -> Result<()> {
    let selection = TF_SELECTION {
        range: ManuallyDrop::new(Some(range.clone())),
        style: TF_SELECTIONSTYLE {
            ase: TF_AE_NONE,
            fInterimChar: BOOL::from(false),
        },
    };
    unsafe {
        context.SetSelection(ec, std::slice::from_ref(&selection))?;
    }
    drop(ManuallyDrop::into_inner(selection.range));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_selection_anchor_wins_over_composition_and_last() {
        assert_eq!(
            choose_candidate_anchor(Some((583, 106)), Some((581, 161)), Some((574, 106))),
            Some((583, 106))
        );
    }

    #[test]
    fn fresh_pre_probe_anchor_wins_over_stale_composition_after_relayout() {
        // Sticky input scrolled: the probe saw y=106 while the composition
        // range still reports the old y=161.
        assert_eq!(
            choose_candidate_anchor(None, Some((581, 161)), Some((574, 106))),
            Some((574, 106))
        );
    }

    #[test]
    fn composition_anchor_is_used_when_nothing_else_is_available() {
        assert_eq!(choose_candidate_anchor(None, Some((581, 161)), None), Some((581, 161)));
        assert_eq!(choose_candidate_anchor(None, None, None), None);
    }
}
