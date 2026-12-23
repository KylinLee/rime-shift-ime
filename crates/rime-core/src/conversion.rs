//! Interactive conversion query for the TSF composition and the replay tool.
//!
//! The query is kept as raw input plus a caret position. Rime supplies the
//! candidates; the TSF layer owns the composition and the document edit.

use crate::keymap::XK_LEFT;
use crate::{ContextView, EngineError, KeyEvent, Modifiers, Session};

/// Result of selecting a candidate from the interactive conversion menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConversionSelection {
    /// The composition is complete and `text` should be committed.
    Commit(String),
    /// Rime consumed only one segment; the active composition now contains the
    /// selected prefix plus remaining input/candidates.
    Updated,
    /// The index was outside the current page or produced no progress.
    Ignore,
}

/// Interactive conversion query shown in a TSF composition.
///
/// The original English is kept here so Escape can restore it. Candidates come
/// from Rime; when the engine auto-converts a segment with no candidate list
/// (for example `nihao2016`), the preedit text becomes a single synthetic
/// candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversionQuery {
    pub original: String,
    pub query: String,
    pub cursor: usize,
    pub preedit: String,
    pub caret_utf16: usize,
    pub candidates: Vec<String>,
    pub highlighted: usize,
    pub synthetic: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversionView {
    pub preedit: String,
    pub caret: usize,
    pub candidates: Vec<String>,
    pub highlighted: usize,
}

impl ConversionQuery {
    pub fn begin(session: &mut Session, original: &str, query: &str) -> Result<Self, EngineError> {
        let query = query.to_owned();
        if query.is_empty() || query.len() > 32 {
            return Err(EngineError::ConversionProducedNoText);
        }
        session.clear_composition();
        session.set_ascii_mode(false);
        session.set_input(&query)?;
        let cursor = query.len();
        let caret_utf16 = query.encode_utf16().count();
        let (candidates, highlighted, synthetic) = read_candidates(session, &query)?;
        if candidates.is_empty() {
            return Err(EngineError::ConversionProducedNoText);
        }
        Ok(Self {
            original: original.to_owned(),
            preedit: query.clone(),
            query,
            cursor,
            caret_utf16,
            candidates,
            highlighted,
            synthetic,
        })
    }

    pub fn push_letter(&mut self, session: &mut Session, ch: char) -> Result<(), EngineError> {
        if !ch.is_ascii_lowercase() || self.query.len() >= 32 {
            return Ok(());
        }
        self.query.insert(self.cursor, ch);
        self.cursor += 1;
        self.refresh(session)
    }

    /// Returns false when the query became empty and the conversion should cancel.
    pub fn backspace(&mut self, session: &mut Session) -> Result<bool, EngineError> {
        if self.cursor == 0 {
            return Ok(true);
        }
        self.cursor -= 1;
        self.query.remove(self.cursor);
        if self.query.is_empty() {
            return Ok(false);
        }
        self.refresh(session)?;
        Ok(true)
    }

    pub fn delete(&mut self, session: &mut Session) -> Result<bool, EngineError> {
        if self.cursor >= self.query.len() {
            return Ok(true);
        }
        self.query.remove(self.cursor);
        if self.query.is_empty() {
            return Ok(false);
        }
        self.refresh(session)?;
        Ok(true)
    }

    pub fn move_left(&mut self, session: &mut Session) -> Result<(), EngineError> {
        if self.cursor > 0 {
            self.cursor -= 1;
        }
        self.rebuild(session)
    }

    pub fn move_right(&mut self, session: &mut Session) -> Result<(), EngineError> {
        if self.cursor < self.query.len() {
            self.cursor += 1;
        }
        self.rebuild(session)
    }

    pub fn move_home(&mut self, session: &mut Session) -> Result<(), EngineError> {
        self.cursor = 0;
        self.rebuild(session)
    }

    pub fn move_end(&mut self, session: &mut Session) -> Result<(), EngineError> {
        self.cursor = self.query.len();
        self.rebuild(session)
    }

    pub fn navigate(&mut self, session: &mut Session, key: KeyEvent) -> Result<(), EngineError> {
        if self.synthetic || self.candidates.is_empty() {
            return Ok(());
        }
        let _ = session.process_key(key)?;
        let _ = session.take_commit()?;
        self.read_candidates(session)
    }

    pub fn select(&mut self, session: &mut Session, index: usize) -> Result<ConversionSelection, EngineError> {
        if index >= self.candidates.len() {
            return Ok(ConversionSelection::Ignore);
        }
        if self.synthetic {
            let Some(text) = self.candidates.get(index).cloned().filter(|text| !text.is_empty()) else {
                return Ok(ConversionSelection::Ignore);
            };
            session.clear_composition();
            return Ok(ConversionSelection::Commit(text));
        }
        session.select_candidate_on_current_page(index)?;
        let commit = session.take_commit()?;
        if let Some(text) = commit.filter(|text| !text.is_empty()) {
            session.clear_composition();
            return Ok(ConversionSelection::Commit(text));
        }
        let context = session.context()?;
        if context.preedit.is_empty() && context.candidates.is_empty() {
            session.clear_composition();
            return Ok(ConversionSelection::Ignore);
        }
        let caret_utf16 = context.caret_utf16();
        let candidates = context.candidates;
        let highlighted = context.highlighted;
        self.preedit = context.preedit;
        self.caret_utf16 = caret_utf16;
        self.candidates = candidates;
        self.highlighted = highlighted.min(self.candidates.len().saturating_sub(1));
        self.synthetic = false;
        Ok(ConversionSelection::Updated)
    }

    pub fn commit_raw(&mut self, session: &mut Session) -> String {
        session.clear_composition();
        self.query.clone()
    }

    pub fn view(&self) -> ConversionView {
        ConversionView {
            preedit: self.preedit.clone(),
            caret: self.caret_utf16,
            candidates: self.candidates.clone(),
            highlighted: self.highlighted,
        }
    }

    fn refresh(&mut self, session: &mut Session) -> Result<(), EngineError> {
        self.rebuild(session)
    }

    fn rebuild(&mut self, session: &mut Session) -> Result<(), EngineError> {
        session.clear_composition();
        session.set_input(&self.query)?;
        self.sync_caret(session)?;
        self.preedit = self.query.clone();
        self.caret_utf16 = self.query[..self.cursor].encode_utf16().count();
        Ok(())
    }

    fn sync_caret(&mut self, session: &mut Session) -> Result<(), EngineError> {
        let left_moves = self.query.len().saturating_sub(self.cursor);
        for _ in 0..left_moves {
            let _ = session.process_key(KeyEvent::new(XK_LEFT, Modifiers::default()))?;
        }
        self.read_candidates(session)
    }

    fn read_candidates(&mut self, session: &mut Session) -> Result<(), EngineError> {
        let (candidates, highlighted, synthetic) = read_candidates(session, &self.query)?;
        self.candidates = candidates;
        self.highlighted = highlighted;
        self.synthetic = synthetic;
        Ok(())
    }
}

fn read_candidates(session: &Session, query: &str) -> Result<(Vec<String>, usize, bool), EngineError> {
    let context: ContextView = session.context()?;
    if !context.candidates.is_empty() {
        let highlighted = context.highlighted.min(context.candidates.len().saturating_sub(1));
        return Ok((context.candidates, highlighted, false));
    }
    if !context.preedit.is_empty() && context.preedit != query {
        return Ok((vec![context.preedit], 0, true));
    }
    Ok((Vec::new(), 0, false))
}
