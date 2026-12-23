//! Pending mixed Chinese/Latin stream.
//!
//! While pending, Rime is only used as a candidate service for the active
//! letter run. Symbols are held here, displayed verbatim, and never sent to
//! the engine. The same buffer/controller is used by TSF and the replay tool.

use crate::keymap::XK_LEFT;
use crate::model::{KeyEvent, Modifiers};
use crate::symbols;
use crate::Session;

#[derive(Debug, Clone, PartialEq, Eq)]
enum PendingToken {
    Letter(char),
    Digit(char),
    Symbol(String),
}

impl PendingToken {
    fn is_text(&self) -> bool {
        matches!(self, Self::Letter(_) | Self::Digit(_))
    }

    fn text(&self) -> String {
        match self {
            Self::Letter(ch) | Self::Digit(ch) => ch.to_string(),
            Self::Symbol(symbol) => symbol.clone(),
        }
    }

    fn last_char(&self) -> Option<char> {
        match self {
            Self::Letter(ch) | Self::Digit(ch) => Some(*ch),
            Self::Symbol(symbol) => symbol.chars().last(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct PendingBuffer {
    tokens: Vec<PendingToken>,
    cursor: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub start: usize,
    pub end: usize,
    pub raw: String,
    pub letters: String,
    pub cursor_letters: usize,
    pub has_digit: bool,
}

impl PendingBuffer {
    pub fn new() -> Self {
        Self {
            tokens: Vec::new(),
            cursor: 0,
        }
    }

    pub fn from_raw_letters(raw: &str) -> Self {
        let mut buffer = Self::new();
        for ch in raw.chars() {
            if ch.is_ascii_alphabetic() {
                buffer.tokens.push(PendingToken::Letter(ch));
            } else if ch.is_ascii_digit() {
                buffer.tokens.push(PendingToken::Digit(ch));
            }
        }
        buffer.cursor = buffer.tokens.len();
        buffer
    }

    pub fn is_empty(&self) -> bool {
        self.tokens.is_empty()
    }

    pub fn len(&self) -> usize {
        self.tokens.len()
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn insert_letter(&mut self, ch: char) {
        self.tokens.insert(self.cursor, PendingToken::Letter(ch));
        self.cursor += 1;
    }

    pub fn insert_digit(&mut self, ch: char) {
        self.tokens.insert(self.cursor, PendingToken::Digit(ch));
        self.cursor += 1;
    }

    pub fn insert_symbol(&mut self, symbol: String) {
        self.tokens.insert(self.cursor, PendingToken::Symbol(symbol));
        self.cursor += 1;
    }

    pub fn backspace(&mut self) -> bool {
        if self.cursor == 0 {
            return false;
        }
        self.cursor -= 1;
        self.tokens.remove(self.cursor);
        true
    }

    pub fn move_left(&mut self) -> bool {
        if self.cursor == 0 {
            return false;
        }
        self.cursor -= 1;
        true
    }

    pub fn move_right(&mut self) -> bool {
        if self.cursor >= self.tokens.len() {
            return false;
        }
        self.cursor += 1;
        true
    }

    pub fn move_home(&mut self) {
        self.cursor = 0;
    }

    pub fn move_end(&mut self) {
        self.cursor = self.tokens.len();
    }

    pub fn render(&self) -> String {
        self.tokens.iter().map(PendingToken::text).collect()
    }

    pub fn raw_english(&self) -> String {
        self.tokens
            .iter()
            .map(|token| match token {
                PendingToken::Letter(ch) | PendingToken::Digit(ch) => ch.to_string(),
                PendingToken::Symbol(symbol) => symbols::flip_to_halfwidth(symbol),
            })
            .collect()
    }

    pub fn last_char_before_cursor(&self) -> Option<char> {
        self.tokens[..self.cursor]
            .iter()
            .rev()
            .find_map(PendingToken::last_char)
    }

    pub fn caret_utf16(&self) -> usize {
        self.tokens[..self.cursor]
            .iter()
            .map(|token| token.text().encode_utf16().count())
            .sum()
    }

    pub fn active_segment(&self) -> Option<Segment> {
        let mut start = if self.cursor < self.tokens.len() && self.tokens[self.cursor].is_text() {
            Some(self.cursor)
        } else if self.cursor > 0 && self.tokens[self.cursor - 1].is_text() {
            Some(self.cursor - 1)
        } else {
            None
        }?;

        let mut end = start + 1;
        while start > 0 && self.tokens[start - 1].is_text() {
            start -= 1;
        }
        while end < self.tokens.len() && self.tokens[end].is_text() {
            end += 1;
        }

        let mut raw = String::new();
        let mut letters = String::new();
        let mut has_digit = false;
        let mut cursor_letters = 0;
        for index in start..end {
            match self.tokens[index] {
                PendingToken::Letter(ch) => {
                    raw.push(ch);
                    letters.push(ch);
                    if index < self.cursor {
                        cursor_letters += 1;
                    }
                }
                PendingToken::Digit(ch) => {
                    raw.push(ch);
                    has_digit = true;
                }
                PendingToken::Symbol(_) => {}
            }
        }

        Some(Segment {
            start,
            end,
            raw,
            letters,
            cursor_letters,
            has_digit,
        })
    }

    pub fn segments(&self) -> Vec<Segment> {
        let mut segments = Vec::new();
        let mut index = 0;
        while index < self.tokens.len() {
            if !self.tokens[index].is_text() {
                index += 1;
                continue;
            }
            let start = index;
            while index < self.tokens.len() && self.tokens[index].is_text() {
                index += 1;
            }
            segments.push(self.segment_for_range(start, index));
        }
        segments
    }

    fn segment_for_range(&self, start: usize, end: usize) -> Segment {
        let mut raw = String::new();
        let mut letters = String::new();
        let mut has_digit = false;
        for token in &self.tokens[start..end] {
            match token {
                PendingToken::Letter(ch) => {
                    raw.push(*ch);
                    letters.push(*ch);
                }
                PendingToken::Digit(ch) => {
                    raw.push(*ch);
                    has_digit = true;
                }
                PendingToken::Symbol(_) => {}
            }
        }
        Segment {
            start,
            end,
            raw,
            letters,
            cursor_letters: 0,
            has_digit,
        }
    }

    pub fn symbol_at(&self, index: usize) -> Option<&str> {
        match self.tokens.get(index) {
            Some(PendingToken::Symbol(symbol)) => Some(symbol),
            _ => None,
        }
    }
}

impl Default for PendingBuffer {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingView {
    pub preedit: String,
    pub caret: usize,
    pub candidates: Vec<String>,
    pub highlighted: usize,
}

pub struct PendingController {
    buffer: PendingBuffer,
    candidates: Vec<String>,
    highlighted: usize,
}

impl PendingController {
    /// Captures the current Rime composition as the initial letter run.
    pub fn begin(session: &Session) -> Self {
        let raw = session
            .context()
            .ok()
            .map(|context| context.preedit)
            .unwrap_or_default();
        let buffer = PendingBuffer::from_raw_letters(&raw);
        Self {
            buffer,
            candidates: Vec::new(),
            highlighted: 0,
        }
    }

    pub fn insert_letter(&mut self, session: &mut Session, ch: char) {
        self.buffer.insert_letter(ch);
        self.rebuild(session);
    }

    pub fn insert_digit(&mut self, session: &mut Session, ch: char) {
        self.buffer.insert_digit(ch);
        self.rebuild(session);
    }

    pub fn insert_symbol(&mut self, session: &mut Session, half: char) {
        let previous = self.buffer.last_char_before_cursor();
        let symbol = symbols::chinese_symbol(half, previous).unwrap_or_else(|| half.to_string());
        self.buffer.insert_symbol(symbol);
        self.rebuild(session);
    }

    pub fn backspace(&mut self, session: &mut Session) -> bool {
        let changed = self.buffer.backspace();
        if changed {
            self.rebuild(session);
        }
        !self.buffer.is_empty()
    }

    pub fn move_left(&mut self, session: &mut Session) {
        if self.buffer.move_left() {
            self.rebuild(session);
        }
    }

    pub fn move_right(&mut self, session: &mut Session) {
        if self.buffer.move_right() {
            self.rebuild(session);
        }
    }

    pub fn move_home(&mut self, session: &mut Session) {
        self.buffer.move_home();
        self.rebuild(session);
    }

    pub fn move_end(&mut self, session: &mut Session) {
        self.buffer.move_end();
        self.rebuild(session);
    }

    pub fn navigate(&mut self, session: &mut Session, key: KeyEvent) {
        if self.candidates.is_empty() {
            return;
        }
        let _ = session.process_key(key);
        let _ = session.take_commit();
        self.read_candidates(session);
    }

    /// Selects a candidate for the active segment and materializes the whole
    /// pending stream. Returns `None` when the index is outside the current
    /// page.
    pub fn select(&mut self, session: &mut Session, index: usize) -> Option<String> {
        if index >= self.candidates.len() {
            return None;
        }
        self.highlighted = index;
        Some(self.materialize_chinese(session))
    }

    pub fn raw_chinese(&self) -> String {
        self.buffer.render()
    }

    pub fn raw_english(&self) -> String {
        self.buffer.raw_english()
    }

    pub fn view(&self) -> PendingView {
        PendingView {
            preedit: self.buffer.render(),
            caret: self.buffer.caret_utf16(),
            candidates: self.candidates.clone(),
            highlighted: self.highlighted,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.buffer.is_empty()
    }

    pub fn buffer(&self) -> &PendingBuffer {
        &self.buffer
    }

    /// Materializes every letter run with its first/highlighted candidate and
    /// keeps symbols verbatim. The caller must end the TSF composition with the
    /// returned string.
    pub fn materialize_chinese(&mut self, session: &mut Session) -> String {
        let segments = self.buffer.segments();
        let mut output = String::new();
        let mut index = 0;
        while index < self.buffer.len() {
            if let Some(symbol) = self.buffer.symbol_at(index) {
                output.push_str(symbol);
                index += 1;
                continue;
            }

            let Some(segment) = segments.iter().find(|segment| segment.start == index) else {
                index += 1;
                continue;
            };
            output.push_str(&self.materialize_segment(session, segment));
            index = segment.end;
        }

        session.clear_composition();
        self.candidates.clear();
        self.highlighted = 0;
        output
    }

    fn materialize_segment(&mut self, session: &mut Session, segment: &Segment) -> String {
        if segment.raw.is_empty() {
            return String::new();
        }
        if segment.has_digit {
            return segment.raw.clone();
        }

        let active = self
            .buffer
            .active_segment()
            .is_some_and(|active| active.start == segment.start && active.end == segment.end);
        if active && !self.candidates.is_empty() {
            return self
                .candidates
                .get(self.highlighted)
                .cloned()
                .unwrap_or_else(|| segment.raw.clone());
        }

        let candidate = query_segment_candidate(session, &segment.letters);
        session.clear_composition();
        candidate.unwrap_or_else(|| segment.raw.clone())
    }

    fn rebuild(&mut self, session: &mut Session) {
        session.clear_composition();
        self.candidates.clear();
        self.highlighted = 0;

        let Some(segment) = self.buffer.active_segment() else {
            return;
        };
        if segment.letters.is_empty() {
            return;
        }

        for ch in segment.letters.chars() {
            let event = KeyEvent::new(ch.to_ascii_lowercase() as u32, Modifiers::default());
            if session.process_key(event).is_err() {
                return;
            }
        }
        let _ = session.take_commit();

        let total_letters = segment.letters.chars().count();
        let left_moves = total_letters.saturating_sub(segment.cursor_letters);
        for _ in 0..left_moves {
            let _ = session.process_key(KeyEvent::new(XK_LEFT, Modifiers::default()));
        }
        self.read_candidates(session);
    }

    fn read_candidates(&mut self, session: &Session) {
        if let Ok(context) = session.context() {
            self.candidates = context.candidates;
            self.highlighted = context.highlighted.min(self.candidates.len().saturating_sub(1));
        } else {
            self.candidates.clear();
            self.highlighted = 0;
        }
    }
}

fn query_segment_candidate(session: &mut Session, letters: &str) -> Option<String> {
    session.clear_composition();
    for ch in letters.chars() {
        let event = KeyEvent::new(ch.to_ascii_lowercase() as u32, Modifiers::default());
        if session.process_key(event).is_err() {
            return None;
        }
    }
    let _ = session.take_commit();
    session
        .context()
        .ok()
        .and_then(|context| context.candidates.first().cloned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_render_and_raw_english() {
        let mut buffer = PendingBuffer::from_raw_letters("nihao");
        buffer.insert_symbol("，".to_owned());
        for ch in "shijie".chars() {
            buffer.insert_letter(ch);
        }
        assert_eq!(buffer.render(), "nihao，shijie");
        assert_eq!(buffer.raw_english(), "nihao,shijie");
        assert_eq!(buffer.caret_utf16(), "nihao，shijie".encode_utf16().count());
    }

    #[test]
    fn backspace_crosses_symbol() {
        let mut buffer = PendingBuffer::from_raw_letters("ni");
        buffer.insert_symbol("，".to_owned());
        assert_eq!(buffer.render(), "ni，");
        assert!(buffer.backspace());
        assert_eq!(buffer.render(), "ni");
        assert!(buffer.backspace());
        assert_eq!(buffer.render(), "n");
    }

    #[test]
    fn cursor_selects_the_segment_around_it() {
        let mut buffer = PendingBuffer::from_raw_letters("nihao");
        buffer.insert_symbol("，".to_owned());
        for ch in "shijie".chars() {
            buffer.insert_letter(ch);
        }

        assert_eq!(
            buffer.active_segment().map(|segment| segment.letters),
            Some("shijie".to_owned())
        );
        buffer.move_left();
        assert_eq!(
            buffer.active_segment().map(|segment| segment.letters),
            Some("shijie".to_owned())
        );
        while buffer.cursor() > 5 {
            buffer.move_left();
        }
        assert_eq!(buffer.cursor(), 5);
        assert_eq!(
            buffer.active_segment().map(|segment| segment.letters),
            Some("nihao".to_owned())
        );
    }

    #[test]
    fn caret_tracks_cursor() {
        let mut buffer = PendingBuffer::from_raw_letters("ni");
        buffer.insert_symbol("，".to_owned());
        buffer.insert_letter('h');
        assert_eq!(buffer.caret_utf16(), "ni，h".encode_utf16().count());
        buffer.move_left();
        assert_eq!(buffer.caret_utf16(), "ni，".encode_utf16().count());
    }

    #[test]
    fn last_char_before_cursor_handles_symbols() {
        let mut buffer = PendingBuffer::from_raw_letters("ni");
        buffer.insert_symbol("。".to_owned());
        assert_eq!(buffer.last_char_before_cursor(), Some('。'));
        buffer.move_left();
        assert_eq!(buffer.last_char_before_cursor(), Some('i'));
    }
}
