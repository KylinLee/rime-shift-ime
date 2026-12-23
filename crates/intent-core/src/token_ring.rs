//! Fixed-capacity keystroke ring.
//!
//! The ring records printable keystrokes in document order. It deliberately
//! keeps the source of a hard break (space/enter/tab) instead of collapsing it
//! into a single boolean: Chinese-mode space is a candidate commit, while
//! English-mode space is a hard boundary. Consumers interpret the marker by
//! mode.

use std::fmt;

pub const TOKEN_RING_CAPACITY: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    Letter,
    Digit,
    Punct,
    Space,
    Enter,
    Tab,
}

impl TokenKind {
    pub const fn is_hard_break(self) -> bool {
        matches!(self, Self::Space | Self::Enter | Self::Tab)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Token {
    pub ch: u8,
    pub t_ns: u64,
    pub kind: TokenKind,
    pub hard_break: bool,
    pub is_repeat: bool,
}

impl Token {
    pub const EMPTY: Self = Self {
        ch: 0,
        t_ns: 0,
        kind: TokenKind::Letter,
        hard_break: false,
        is_repeat: false,
    };

    pub const fn new(ch: u8, t_ns: u64, kind: TokenKind, is_repeat: bool) -> Self {
        Self {
            ch,
            t_ns,
            kind,
            hard_break: kind.is_hard_break(),
            is_repeat,
        }
    }

    pub fn as_char(self) -> char {
        char::from(self.ch)
    }
}

#[derive(Clone)]
pub struct TokenRing {
    tokens: [Token; TOKEN_RING_CAPACITY],
    start: usize,
    len: usize,
}

impl TokenRing {
    pub fn new() -> Self {
        Self {
            tokens: [Token::EMPTY; TOKEN_RING_CAPACITY],
            start: 0,
            len: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn clear(&mut self) {
        self.start = 0;
        self.len = 0;
    }

    pub fn append(&mut self, token: Token) {
        if self.len == TOKEN_RING_CAPACITY {
            self.tokens[self.start] = token;
            self.start = (self.start + 1) % TOKEN_RING_CAPACITY;
            return;
        }

        let index = (self.start + self.len) % TOKEN_RING_CAPACITY;
        self.tokens[index] = token;
        self.len += 1;
    }

    pub fn pop(&mut self) -> Option<Token> {
        if self.len == 0 {
            return None;
        }

        let index = (self.start + self.len - 1) % TOKEN_RING_CAPACITY;
        let token = self.tokens[index];
        self.len -= 1;
        if self.len == 0 {
            self.start = 0;
        }
        Some(token)
    }

    pub fn get(&self, index: usize) -> Option<&Token> {
        if index >= self.len {
            return None;
        }
        Some(&self.tokens[(self.start + index) % TOKEN_RING_CAPACITY])
    }

    pub fn last(&self) -> Option<&Token> {
        self.get(self.len.checked_sub(1)?)
    }

    pub fn iter(&self) -> TokenIter<'_> {
        TokenIter {
            ring: self,
            index: 0,
            end: self.len,
        }
    }

    pub fn tail_start(&self) -> usize {
        for index in (0..self.len).rev() {
            if self.tokens[(self.start + index) % TOKEN_RING_CAPACITY].hard_break {
                return index + 1;
            }
        }
        0
    }

    pub fn tail_iter(&self) -> TokenIter<'_> {
        TokenIter {
            ring: self,
            index: self.tail_start(),
            end: self.len,
        }
    }

    pub fn tail_tokens(&self) -> Vec<Token> {
        self.tail_iter().copied().collect()
    }

    pub fn tail_text(&self) -> String {
        self.tail_iter().map(|token| token.as_char()).collect()
    }

    pub fn tail_cluster(&self, config: &crate::timing::TimingConfig) -> Option<crate::timing::TailCluster> {
        crate::timing::tail_cluster(&self.tail_tokens(), config)
    }
}

impl Default for TokenRing {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for TokenRing {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TokenRing")
            .field("len", &self.len)
            .field("tokens", &self.iter().collect::<Vec<_>>())
            .finish()
    }
}

pub struct TokenIter<'a> {
    ring: &'a TokenRing,
    index: usize,
    end: usize,
}

impl<'a> Iterator for TokenIter<'a> {
    type Item = &'a Token;

    fn next(&mut self) -> Option<Self::Item> {
        if self.index >= self.end {
            return None;
        }
        let token = self.ring.get(self.index);
        self.index += 1;
        token
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn letter(ch: char, t_ms: u64) -> Token {
        Token::new(ch as u8, t_ms * 1_000_000, TokenKind::Letter, false)
    }

    #[test]
    fn appends_in_order() {
        let mut ring = TokenRing::new();
        ring.append(letter('a', 1));
        ring.append(letter('b', 2));
        assert_eq!(ring.len(), 2);
        assert_eq!(ring.tail_text(), "ab");
        assert_eq!(ring.last().map(|token| token.as_char()), Some('b'));
    }

    #[test]
    fn drops_oldest_when_full() {
        let mut ring = TokenRing::new();
        for index in 0..(TOKEN_RING_CAPACITY + 5) {
            ring.append(letter(char::from(b'a' + (index % 26) as u8), index as u64));
        }
        assert_eq!(ring.len(), TOKEN_RING_CAPACITY);
        assert_eq!(ring.iter().next().map(|token| token.as_char()), Some('f'));
        assert_eq!(ring.last().map(|token| token.as_char()), Some('k'));
    }

    #[test]
    fn backspace_pops_latest() {
        let mut ring = TokenRing::new();
        ring.append(letter('a', 1));
        ring.append(letter('b', 2));
        assert_eq!(ring.pop().map(|token| token.as_char()), Some('b'));
        assert_eq!(ring.pop().map(|token| token.as_char()), Some('a'));
        assert_eq!(ring.pop(), None);
        assert!(ring.is_empty());
    }

    #[test]
    fn hard_break_starts_a_new_tail() {
        let mut ring = TokenRing::new();
        ring.append(letter('a', 1));
        ring.append(Token::new(b' ', 2_000_000, TokenKind::Space, false));
        ring.append(letter('b', 3));
        assert_eq!(ring.tail_text(), "b");

        ring.append(Token::new(b'\r', 4_000_000, TokenKind::Enter, false));
        assert_eq!(ring.tail_start(), ring.len());
        assert!("".eq(&ring.tail_text()));
    }

    proptest! {
        #[test]
        fn ring_keeps_the_newest_tokens(chars in proptest::collection::vec(any::<u8>(), 0..100)) {
            let mut ring = TokenRing::new();
            for (index, ch) in chars.iter().enumerate() {
                ring.append(Token::new(*ch, index as u64, TokenKind::Letter, false));
            }

            let expected_len = chars.len().min(TOKEN_RING_CAPACITY);
            prop_assert_eq!(ring.len(), expected_len);
            prop_assert_eq!(ring.last().map(|token| token.ch), chars.last().copied());

            let expected: Vec<u8> = chars
                .iter()
                .skip(chars.len().saturating_sub(TOKEN_RING_CAPACITY))
                .copied()
                .collect();
            let actual: Vec<u8> = ring.iter().map(|token| token.ch).collect();
            prop_assert_eq!(actual, expected);
        }
    }
}
