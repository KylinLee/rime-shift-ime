//! Key handling for the interactive conversion composition.
//!
//! This module is platform independent so the TSF sink and the replay tool
//! exercise the same query/edit/selection rules.

use crate::keymap::{map_key, VK_DELETE, VK_DOWN, VK_END, VK_HOME, VK_LEFT, VK_NEXT, VK_PRIOR, VK_RIGHT, VK_UP};
use crate::router::{KeyClass, RawKey};
use crate::{ConversionQuery, ConversionSelection, ConversionView, Session};

pub enum ConversionAction {
    Update(ConversionView),
    Commit { text: String, switch_english: bool },
    Cancel,
    CommitAndPass(String),
    CancelAndPass,
    Ignore,
}

pub fn handle_conversion_key(
    conversion: &mut ConversionQuery,
    session: &mut Session,
    raw: &RawKey,
    class: KeyClass,
) -> ConversionAction {
    match class {
        KeyClass::Letter(ch) => match conversion.push_letter(session, ch) {
            Ok(()) => ConversionAction::Update(conversion.view()),
            Err(_) => ConversionAction::Cancel,
        },
        KeyClass::Digit(ch) => {
            let Some(index) = ch.to_digit(10).and_then(|digit| digit.checked_sub(1)) else {
                return ConversionAction::Ignore;
            };
            match conversion.select(session, index as usize) {
                Ok(ConversionSelection::Commit(text)) => ConversionAction::Commit {
                    text,
                    switch_english: false,
                },
                Ok(ConversionSelection::Updated) => ConversionAction::Update(conversion.view()),
                Ok(ConversionSelection::Ignore) => ConversionAction::Ignore,
                Err(_) => ConversionAction::Cancel,
            }
        }
        KeyClass::Space => {
            let highlighted = conversion.highlighted;
            match conversion.select(session, highlighted) {
                Ok(ConversionSelection::Commit(text)) => ConversionAction::Commit {
                    text,
                    switch_english: false,
                },
                Ok(ConversionSelection::Updated) => ConversionAction::Update(conversion.view()),
                Ok(ConversionSelection::Ignore) | Err(_) => ConversionAction::Cancel,
            }
        }
        KeyClass::Enter => {
            let text = conversion.commit_raw(session);
            ConversionAction::Commit {
                text,
                switch_english: true,
            }
        }
        KeyClass::Backspace => match conversion.backspace(session) {
            Ok(true) => ConversionAction::Update(conversion.view()),
            Ok(false) | Err(_) => ConversionAction::Cancel,
        },
        KeyClass::Clear => ConversionAction::Cancel,
        KeyClass::CursorJump => match raw.vk {
            VK_UP | VK_DOWN | VK_PRIOR | VK_NEXT => {
                if let Some(event) = map_key(raw.vk, raw.modifiers) {
                    if conversion.navigate(session, event).is_err() {
                        return ConversionAction::Cancel;
                    }
                }
                ConversionAction::Update(conversion.view())
            }
            VK_LEFT => {
                if conversion.move_left(session).is_err() {
                    return ConversionAction::Cancel;
                }
                ConversionAction::Update(conversion.view())
            }
            VK_RIGHT => {
                if conversion.move_right(session).is_err() {
                    return ConversionAction::Cancel;
                }
                ConversionAction::Update(conversion.view())
            }
            VK_HOME => {
                if conversion.move_home(session).is_err() {
                    return ConversionAction::Cancel;
                }
                ConversionAction::Update(conversion.view())
            }
            VK_END => {
                if conversion.move_end(session).is_err() {
                    return ConversionAction::Cancel;
                }
                ConversionAction::Update(conversion.view())
            }
            VK_DELETE => match conversion.delete(session) {
                Ok(true) => ConversionAction::Update(conversion.view()),
                Ok(false) | Err(_) => ConversionAction::Cancel,
            },
            _ => ConversionAction::Ignore,
        },
        KeyClass::Tab => {
            if let Some(event) = map_key(raw.vk, raw.modifiers) {
                if conversion.navigate(session, event).is_err() {
                    return ConversionAction::Cancel;
                }
            }
            ConversionAction::Update(conversion.view())
        }
        KeyClass::Punct(_) => {
            let highlighted = conversion.highlighted;
            match conversion.select(session, highlighted) {
                Ok(ConversionSelection::Commit(text)) => ConversionAction::CommitAndPass(text),
                Ok(ConversionSelection::Updated) => ConversionAction::Update(conversion.view()),
                Ok(ConversionSelection::Ignore) | Err(_) => ConversionAction::CancelAndPass,
            }
        }
        KeyClass::ControlChord => ConversionAction::Ignore,
        KeyClass::ShiftLeft | KeyClass::ShiftRight | KeyClass::Modifier | KeyClass::Other => ConversionAction::Ignore,
    }
}
