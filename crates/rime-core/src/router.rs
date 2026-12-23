//! Normalizes platform key events for timing features.
//!
//! The observer is deliberately independent from Rime: both the TSF sinks and
//! the replay harness feed it the same [`RawKey`] values, so ring contents and
//! trigger snapshots are produced by one implementation.

use intent_core::timing::{self, TailCluster, TimingConfig, TriggerSnapshot};
use intent_core::token_ring::{Token, TokenKind, TokenRing};

use crate::keymap::{
    VK_BACK, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SPACE,
    VK_TAB, VK_UP,
};
use crate::model::Modifiers;

const VK_SHIFT: u32 = 0x10;
const VK_CONTROL: u32 = 0x11;
const VK_MENU: u32 = 0x12;
const VK_CAPITAL: u32 = 0x14;
const VK_LWIN: u32 = 0x5B;
const VK_RWIN: u32 = 0x5C;

const SCAN_SHIFT_LEFT: u32 = 0x2A;
const SCAN_SHIFT_RIGHT: u32 = 0x36;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawKey {
    pub vk: u32,
    pub scan_code: u32,
    pub modifiers: Modifiers,
    pub t_ns: u64,
    pub is_repeat: bool,
    pub is_key_up: bool,
    pub windows_key: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyClass {
    Letter(char),
    Digit(char),
    Punct(char),
    Space,
    Enter,
    Tab,
    Backspace,
    CursorJump,
    Clear,
    ControlChord,
    ShiftLeft,
    ShiftRight,
    Modifier,
    Other,
}

impl KeyClass {
    pub fn token_kind(self) -> Option<TokenKind> {
        match self {
            Self::Letter(_) => Some(TokenKind::Letter),
            Self::Digit(_) => Some(TokenKind::Digit),
            Self::Punct(_) => Some(TokenKind::Punct),
            Self::Space => Some(TokenKind::Space),
            Self::Enter => Some(TokenKind::Enter),
            Self::Tab => Some(TokenKind::Tab),
            _ => None,
        }
    }

    pub fn character(self) -> Option<char> {
        match self {
            Self::Letter(ch) | Self::Digit(ch) | Self::Punct(ch) => Some(ch),
            Self::Space => Some(' '),
            Self::Enter => Some('\n'),
            Self::Tab => Some('\t'),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObservedKey {
    pub class: KeyClass,
    pub shift_tap: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EventId {
    t_ns: u64,
    vk: u32,
    scan_code: u32,
    is_key_up: bool,
    is_repeat: bool,
}

#[derive(Debug, Clone, Copy)]
struct ShiftTapTracker {
    shift_down: bool,
    used_as_modifier: bool,
    shift_down_t_ns: Option<u64>,
}

impl ShiftTapTracker {
    const fn new() -> Self {
        Self {
            shift_down: false,
            used_as_modifier: false,
            shift_down_t_ns: None,
        }
    }

    fn observe(&mut self, class: KeyClass, raw: &RawKey) -> bool {
        if raw.is_key_up {
            if class != KeyClass::ShiftLeft || !self.shift_down {
                return false;
            }
            let tap = !self.used_as_modifier;
            self.shift_down = false;
            self.used_as_modifier = false;
            return tap;
        }

        if class == KeyClass::ShiftLeft {
            if !self.shift_down {
                self.shift_down = true;
                self.used_as_modifier = false;
                self.shift_down_t_ns = Some(raw.t_ns);
            }
            return false;
        }

        if class == KeyClass::ShiftRight {
            return false;
        }

        if self.shift_down {
            self.used_as_modifier = true;
        }
        false
    }

    fn last_shift_down_t_ns(&self) -> Option<u64> {
        self.shift_down_t_ns
    }
}

pub struct InputObserver {
    ring: TokenRing,
    shift: ShiftTapTracker,
    last_event: Option<EventId>,
}

impl InputObserver {
    pub fn new() -> Self {
        Self {
            ring: TokenRing::new(),
            shift: ShiftTapTracker::new(),
            last_event: None,
        }
    }

    pub fn ring(&self) -> &TokenRing {
        &self.ring
    }

    pub fn clear(&mut self) {
        self.ring.clear();
        self.last_event = None;
        self.shift = ShiftTapTracker::new();
    }

    pub fn observe(&mut self, raw: &RawKey) -> Option<ObservedKey> {
        let event = EventId {
            t_ns: raw.t_ns,
            vk: raw.vk,
            scan_code: raw.scan_code,
            is_key_up: raw.is_key_up,
            is_repeat: raw.is_repeat,
        };
        if self.last_event == Some(event) {
            return None;
        }
        self.last_event = Some(event);

        let class = classify_raw(raw);
        let shift_tap = self.shift.observe(class, raw);

        if !raw.is_key_up {
            match class {
                KeyClass::Letter(_)
                | KeyClass::Digit(_)
                | KeyClass::Punct(_)
                | KeyClass::Space
                | KeyClass::Enter
                | KeyClass::Tab => {
                    if let (Some(kind), Some(ch)) = (class.token_kind(), class.character()) {
                        self.ring.append(Token::new(ch as u8, raw.t_ns, kind, raw.is_repeat));
                    }
                }
                KeyClass::Backspace => {
                    self.ring.pop();
                }
                KeyClass::CursorJump | KeyClass::Clear | KeyClass::ControlChord => {
                    self.ring.clear();
                }
                KeyClass::ShiftLeft | KeyClass::ShiftRight | KeyClass::Modifier | KeyClass::Other => {}
            }
        }

        Some(ObservedKey { class, shift_tap })
    }

    pub fn take_trigger(&mut self, config: &TimingConfig) -> TriggerSnapshot {
        let last_key_t_ns = self.ring.last().map(|token| token.t_ns);
        let trigger_t_ns = self.shift.last_shift_down_t_ns().or(last_key_t_ns).unwrap_or_default();
        let gap_ns = last_key_t_ns.map(|last| timing::trigger_gap(trigger_t_ns, last));
        let tail_tokens = self.ring.tail_tokens();
        let run_text = if tail_tokens.is_empty() {
            None
        } else {
            Some(tail_tokens.iter().map(|token| token.as_char()).collect())
        };
        let tail: Option<TailCluster> = timing::tail_cluster(&tail_tokens, config);
        let timing_boundary = tail.as_ref().and_then(|cluster| {
            cluster.split_igi.map(|_| {
                tail_tokens[..cluster.start_token]
                    .iter()
                    .map(|token| token.as_char().len_utf8())
                    .sum()
            })
        });
        self.ring.clear();

        TriggerSnapshot {
            trigger_t_ns,
            last_key_t_ns,
            gap_ns,
            tail,
            run_text,
            timing_boundary,
        }
    }
}

impl Default for InputObserver {
    fn default() -> Self {
        Self::new()
    }
}

pub fn classify_raw(raw: &RawKey) -> KeyClass {
    if raw.vk == VK_SHIFT {
        return match raw.scan_code {
            SCAN_SHIFT_LEFT => KeyClass::ShiftLeft,
            SCAN_SHIFT_RIGHT => KeyClass::ShiftRight,
            _ => KeyClass::Modifier,
        };
    }

    if matches!(raw.vk, VK_CONTROL | VK_MENU | VK_LWIN | VK_RWIN | VK_CAPITAL) {
        return KeyClass::Modifier;
    }

    if raw.windows_key || raw.modifiers.ctrl || raw.modifiers.alt {
        return KeyClass::ControlChord;
    }

    if let Some(ch) = letter_or_digit(raw) {
        return match ch {
            '0'..='9' => KeyClass::Digit(ch),
            '!'..='~' | ' ' => match ch {
                '!' | '@' | '#' | '$' | '%' | '^' | '&' | '*' | '(' | ')' => KeyClass::Punct(ch),
                _ => KeyClass::Letter(ch),
            },
            _ => KeyClass::Other,
        };
    }

    if let Some(ch) = crate::symbols::symbol_char(raw.vk, raw.modifiers.shift) {
        return KeyClass::Punct(ch);
    }

    match raw.vk {
        VK_SPACE => KeyClass::Space,
        VK_RETURN => KeyClass::Enter,
        VK_TAB => KeyClass::Tab,
        VK_BACK => KeyClass::Backspace,
        VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN | VK_PRIOR | VK_NEXT | VK_HOME | VK_END | VK_DELETE => {
            KeyClass::CursorJump
        }
        VK_ESCAPE => KeyClass::Clear,
        _ => KeyClass::Other,
    }
}

fn letter_or_digit(raw: &RawKey) -> Option<char> {
    if raw.vk >= 0x41 && raw.vk <= 0x5A {
        let lowercase = char::from(b'a' + (raw.vk - 0x41) as u8);
        let uppercase = char::from(b'A' + (raw.vk - 0x41) as u8);
        return Some(if raw.modifiers.shift ^ raw.modifiers.caps_lock {
            uppercase
        } else {
            lowercase
        });
    }

    if raw.vk >= 0x31 && raw.vk <= 0x39 {
        let digit = char::from(b'1' + (raw.vk - 0x31) as u8);
        if raw.modifiers.shift {
            return Some(match digit {
                '1' => '!',
                '2' => '@',
                '3' => '#',
                '4' => '$',
                '5' => '%',
                '6' => '^',
                '7' => '&',
                '8' => '*',
                '9' => '(',
                _ => digit,
            });
        }
        return Some(digit);
    }

    if raw.vk == 0x30 {
        return Some(if raw.modifiers.shift { ')' } else { '0' });
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Modifiers;

    fn key(vk: u32, scan_code: u32, t_ms: u64) -> RawKey {
        RawKey {
            vk,
            scan_code,
            modifiers: Modifiers::default(),
            t_ns: t_ms * 1_000_000,
            is_repeat: false,
            is_key_up: false,
            windows_key: false,
        }
    }

    fn with_modifiers(mut key: RawKey, modifiers: Modifiers) -> RawKey {
        key.modifiers = modifiers;
        key
    }

    fn letter(ch: char, t_ms: u64) -> RawKey {
        key(ch.to_ascii_uppercase() as u32, 0, t_ms)
    }

    #[test]
    fn classifies_letters_digits_and_punctuation() {
        assert_eq!(classify_raw(&letter('a', 0)), KeyClass::Letter('a'));
        assert_eq!(classify_raw(&key(0x31, 0, 0)), KeyClass::Digit('1'));
        assert_eq!(classify_raw(&key(0xBC, 0, 0)), KeyClass::Punct(','));
        assert_eq!(
            classify_raw(&with_modifiers(
                key(0xBC, 0, 0),
                Modifiers {
                    shift: true,
                    ..Modifiers::default()
                }
            )),
            KeyClass::Punct('<')
        );
        assert_eq!(classify_raw(&key(0x20, 0, 0)), KeyClass::Space);
    }

    #[test]
    fn shift_plus_letter_is_not_a_tap() {
        let mut observer = InputObserver::new();
        assert!(!observer.observe(&key(0x10, 0x2A, 0)).expect("down").shift_tap);
        assert!(!observer.observe(&letter('a', 1)).expect("letter").shift_tap);
        let mut up = key(0x10, 0x2A, 2);
        up.is_key_up = true;
        assert!(!observer.observe(&up).expect("up").shift_tap);
    }

    #[test]
    fn standalone_shift_is_a_tap() {
        let mut observer = InputObserver::new();
        observer.observe(&key(0x10, 0x2A, 0)).expect("down");
        let mut up = key(0x10, 0x2A, 1);
        up.is_key_up = true;
        assert!(observer.observe(&up).expect("up").shift_tap);
    }

    #[test]
    fn backspace_and_cursor_jump_change_the_ring() {
        let mut observer = InputObserver::new();
        for (index, ch) in "abc".chars().enumerate() {
            observer.observe(&letter(ch, index as u64)).expect("letter");
        }
        observer.observe(&key(VK_BACK, 0, 10)).expect("backspace");
        assert_eq!(observer.ring().tail_text(), "ab");

        observer.observe(&key(VK_LEFT, 0, 11)).expect("cursor");
        assert!(observer.ring().is_empty());
    }

    #[test]
    fn duplicate_observations_are_ignored() {
        let mut observer = InputObserver::new();
        let event = letter('a', 0);
        assert!(observer.observe(&event).is_some());
        assert!(observer.observe(&event).is_none());
        assert_eq!(observer.ring().len(), 1);
    }

    #[test]
    fn pause_between_syllables_keeps_the_full_run_and_reports_boundary() {
        let mut observer = InputObserver::new();
        for (ch, t_ms) in [('n', 0), ('i', 100), ('h', 550), ('a', 650), ('o', 750)] {
            observer.observe(&letter(ch, t_ms)).expect("letter");
        }
        observer.observe(&key(0x10, 0x2A, 900)).expect("shift down");
        let mut up = key(0x10, 0x2A, 920);
        up.is_key_up = true;
        assert!(observer.observe(&up).expect("shift up").shift_tap);

        let snapshot = observer.take_trigger(&TimingConfig::default());
        assert_eq!(snapshot.run_text.as_deref(), Some("nihao"));
        assert_eq!(snapshot.tail.as_ref().map(|tail| tail.letters.as_str()), Some("hao"));
        assert_eq!(snapshot.timing_boundary, Some(2));
    }

    #[test]
    fn trigger_uses_shift_down_time_and_last_cluster() {
        let mut observer = InputObserver::new();
        for (index, ch) in "abcd".chars().enumerate() {
            observer.observe(&letter(ch, index as u64 * 80 + 100)).expect("letter");
        }
        observer.observe(&key(0x10, 0x2A, 500)).expect("shift down");
        let mut up = key(0x10, 0x2A, 520);
        up.is_key_up = true;
        assert!(observer.observe(&up).expect("shift up").shift_tap);

        let snapshot = observer.take_trigger(&TimingConfig::default());
        assert_eq!(snapshot.trigger_t_ns, 500_000_000);
        assert_eq!(snapshot.last_key_t_ns, Some(340_000_000));
        assert_eq!(snapshot.gap_ns, Some(160_000_000));
        assert_eq!(snapshot.tail.as_ref().map(|tail| tail.letters.as_str()), Some("abcd"));
        assert_eq!(snapshot.run_text.as_deref(), Some("abcd"));
        assert_eq!(snapshot.timing_boundary, None);
        assert!(observer.ring().is_empty());
    }
}
