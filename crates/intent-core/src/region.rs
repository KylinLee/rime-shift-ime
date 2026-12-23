//! Lexical selection of the pinyin region to convert.
//!
//! Region selection is deliberately independent of timing: pauses between
//! syllables must never cut a complete pinyin word. Timing is accepted only as
//! boundary evidence when multiple lexically valid suffixes compete, and only
//! after an English prefix match or a whole-segment match has been considered.

use crate::english_words::longest_english_suffix_len;
use crate::pinyin::{is_valid_pinyin, letters_only};

/// Why a region boundary was chosen. Used by traces and the learning page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegionEvidence {
    /// The complete trailing alphanumeric segment is valid pinyin.
    WholeSegment,
    /// The segment starts with digits; those digits stay outside the region.
    LeadingDigits,
    /// The prefix ends with a known English word of the given length.
    EnglishPrefix(usize),
    /// A reliable timing boundary matched this candidate start.
    TimingBoundary,
    /// The only lexically valid suffix.
    OnlyCandidate,
}

/// The trailing text to hand to librime and its exact location in the run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegionChoice {
    /// Byte offset of the final alphanumeric segment in the typed run.
    pub segment_offset: usize,
    /// Bytes kept inside the segment before the region (English prefix/digits).
    pub prefix_len: usize,
    /// Exact suffix sent to the engine; digits and punctuation stay verbatim.
    pub input: String,
    /// Lowercase letters of `input`, used for the complete-pinyin gate.
    pub letters: String,
    pub evidence: RegionEvidence,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegionRejection {
    EmptyInput,
    NonAscii,
    TrailingSymbol,
    Uppercase,
    Blacklisted,
    NoPinyin,
    Ambiguous,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegionSelection {
    Selected(RegionChoice),
    Rejected(RegionRejection),
}

struct Candidate {
    start: usize,
    leading_prefix: bool,
    english_len: usize,
    timing_match: bool,
    input: String,
    letters: String,
}

impl Candidate {
    fn evidence(&self) -> RegionEvidence {
        if self.leading_prefix {
            RegionEvidence::LeadingDigits
        } else if self.english_len > 0 {
            RegionEvidence::EnglishPrefix(self.english_len)
        } else if self.timing_match {
            RegionEvidence::TimingBoundary
        } else {
            RegionEvidence::OnlyCandidate
        }
    }
}

/// Selects the convertible pinyin region inside the current hard-boundary run.
///
/// `timing_boundary`, when present, is a byte offset in `run_text` produced by
/// the timing clusterer after a reliable split. It is evidence only, never a
/// hard cut: the whole-segment rule and English-prefix evidence take priority.
pub fn select_conversion_region(
    run_text: &str,
    timing_boundary: Option<usize>,
    blacklist: &[String],
) -> RegionSelection {
    if run_text.is_empty() {
        return RegionSelection::Rejected(RegionRejection::EmptyInput);
    }
    if !run_text.is_ascii() {
        return RegionSelection::Rejected(RegionRejection::NonAscii);
    }
    let bytes = run_text.as_bytes();
    let Some(last) = bytes.last().copied() else {
        return RegionSelection::Rejected(RegionRejection::EmptyInput);
    };
    if !last.is_ascii_alphanumeric() {
        return RegionSelection::Rejected(RegionRejection::TrailingSymbol);
    }

    let mut segment_offset = bytes.len();
    while segment_offset > 0 && bytes[segment_offset - 1].is_ascii_alphanumeric() {
        segment_offset -= 1;
    }
    let segment = &run_text[segment_offset..];
    if segment.bytes().any(|byte| byte.is_ascii_uppercase()) {
        return RegionSelection::Rejected(RegionRejection::Uppercase);
    }

    let segment_letters = letters_only(segment);
    if segment_letters.is_empty() {
        return RegionSelection::Rejected(RegionRejection::NoPinyin);
    }
    if blacklist
        .iter()
        .any(|entry| entry.eq_ignore_ascii_case(&segment_letters))
    {
        return RegionSelection::Rejected(RegionRejection::Blacklisted);
    }

    // A complete pinyin segment is converted as a whole even when the user
    // paused between syllables. Leading digits are not part of the region.
    if segment.bytes().next().is_some_and(|byte| byte.is_ascii_lowercase()) && is_valid_pinyin(&segment_letters) {
        return RegionSelection::Selected(RegionChoice {
            segment_offset,
            prefix_len: 0,
            input: segment.to_owned(),
            letters: segment_letters,
            evidence: RegionEvidence::WholeSegment,
        });
    }

    let timing_in_segment = timing_boundary.and_then(|boundary| boundary.checked_sub(segment_offset));
    let mut candidates = Vec::new();
    for start in 0..segment.len() {
        if !segment.as_bytes()[start].is_ascii_lowercase() {
            continue;
        }
        let suffix = &segment[start..];
        let letters = letters_only(suffix);
        if letters.is_empty() || !is_valid_pinyin(&letters) {
            continue;
        }
        // Do not start a region with a single-letter vowel syllable that is
        // actually the last letter of an English word (`hello` + `nihao`).
        if starts_with_single_vowel_syllable(&letters)
            && start > 0
            && segment.as_bytes()[start - 1].is_ascii_lowercase()
        {
            continue;
        }
        let prefix = &segment[..start];
        candidates.push(Candidate {
            start,
            leading_prefix: !prefix.bytes().any(|byte| byte.is_ascii_lowercase()),
            english_len: longest_english_suffix_len(prefix),
            timing_match: timing_in_segment == Some(start),
            input: suffix.to_owned(),
            letters,
        });
    }

    if candidates.is_empty() {
        return RegionSelection::Rejected(RegionRejection::NoPinyin);
    }
    if candidates.len() == 1 {
        let candidate = candidates.pop().expect("checked length");
        return RegionSelection::Selected(choice(segment_offset, candidate));
    }

    let has_evidence = candidates
        .iter()
        .any(|candidate| candidate.leading_prefix || candidate.english_len > 0 || candidate.timing_match);
    if !has_evidence {
        return RegionSelection::Rejected(RegionRejection::Ambiguous);
    }
    let best = candidates
        .into_iter()
        .max_by(|left, right| {
            (
                left.leading_prefix,
                left.english_len,
                left.timing_match,
                left.input.len(),
            )
                .cmp(&(
                    right.leading_prefix,
                    right.english_len,
                    right.timing_match,
                    right.input.len(),
                ))
        })
        .expect("checked non-empty");
    RegionSelection::Selected(choice(segment_offset, best))
}

fn choice(segment_offset: usize, candidate: Candidate) -> RegionChoice {
    RegionChoice {
        segment_offset,
        prefix_len: candidate.start,
        evidence: candidate.evidence(),
        input: candidate.input,
        letters: candidate.letters,
    }
}

/// True when one valid segmentation starts with a single-letter vowel syllable
/// (`a`, `e`, `o`) and leaves a valid pinyin remainder.
fn starts_with_single_vowel_syllable(letters: &str) -> bool {
    let Some(first) = letters.chars().next() else {
        return false;
    };
    if !matches!(first, 'a' | 'e' | 'o') {
        return false;
    }
    let rest = &letters[first.len_utf8()..];
    rest.is_empty() || is_valid_pinyin(rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blacklist(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| (*word).to_owned()).collect()
    }

    fn select(run_text: &str, timing_boundary: Option<usize>) -> RegionSelection {
        select_conversion_region(
            run_text,
            timing_boundary,
            &blacklist(&["hello", "map", "world", "data", "and", "void", "axios"]),
        )
    }

    fn selected(run_text: &str, timing_boundary: Option<usize>) -> RegionChoice {
        match select(run_text, timing_boundary) {
            RegionSelection::Selected(choice) => choice,
            RegionSelection::Rejected(reason) => panic!("{run_text:?} rejected: {reason:?}"),
        }
    }

    #[test]
    fn complete_pinyin_ignores_internal_pauses() {
        // Timing split after "ni" would previously yield "hao".
        let choice = selected("nihao", Some(2));
        assert_eq!(choice.input, "nihao");
        assert_eq!(choice.prefix_len, 0);
        assert_eq!(choice.evidence, RegionEvidence::WholeSegment);

        let choice = selected("ni2026hao", Some(2));
        assert_eq!(choice.input, "ni2026hao");
        assert_eq!(choice.evidence, RegionEvidence::WholeSegment);

        let choice = selected("nihaodata", None);
        assert_eq!(choice.input, "nihaodata");

        // `wa-ni-hao` is a complete pinyin segmentation; whole-segment priority
        // keeps it intact even though it also contains the English-looking tail.
        let choice = selected("wanihao", Some(2));
        assert_eq!(choice.input, "wanihao");
        assert_eq!(choice.evidence, RegionEvidence::WholeSegment);
    }

    #[test]
    fn english_prefix_is_detected_even_when_timing_splits_the_pinyin() {
        let choice = selected("printnihao", Some(7));
        assert_eq!(choice.input, "nihao");
        assert_eq!(choice.prefix_len, 5);
        assert_eq!(choice.evidence, RegionEvidence::EnglishPrefix(5));
    }

    #[test]
    fn complete_pinyin_after_an_english_prefix_wins_over_internal_pause() {
        let choice = selected("printnihaoma", Some(7));
        assert_eq!(choice.input, "nihaoma");
        assert_eq!(choice.prefix_len, 5);
        assert_eq!(choice.evidence, RegionEvidence::EnglishPrefix(5));

        let choice = selected("printnihaoma", None);
        assert_eq!(choice.input, "nihaoma");
    }

    #[test]
    fn trailing_letters_of_an_english_word_are_not_absorbed() {
        let choice = selected("hellonihao", None);
        assert_eq!(choice.input, "nihao");
        assert_eq!(choice.evidence, RegionEvidence::EnglishPrefix(5));

        // Whole-pinyin segments stay whole even if they also look like
        // English words; the blacklist is the per-segment exception.
        let choice = selected("metanihao", Some(4));
        assert_eq!(choice.input, "metanihao");
        assert_eq!(choice.evidence, RegionEvidence::WholeSegment);
    }

    #[test]
    fn leading_digits_stay_outside_the_region() {
        let choice = selected("2016nihao", None);
        assert_eq!(choice.input, "nihao");
        assert_eq!(choice.prefix_len, 4);
        assert_eq!(choice.evidence, RegionEvidence::LeadingDigits);

        let choice = selected("printnihao2016", None);
        assert_eq!(choice.input, "nihao2016");
        assert_eq!(choice.prefix_len, 5);
    }

    #[test]
    fn blacklist_and_uppercase_and_trailing_symbols_are_rejected() {
        assert_eq!(
            select("map", None),
            RegionSelection::Rejected(RegionRejection::Blacklisted)
        );
        assert_eq!(
            select("hello", None),
            RegionSelection::Rejected(RegionRejection::Blacklisted)
        );
        assert_eq!(
            select("NiHao", None),
            RegionSelection::Rejected(RegionRejection::Uppercase)
        );
        assert_eq!(
            select("nihao,metrics.", None),
            RegionSelection::Rejected(RegionRejection::TrailingSymbol)
        );
        assert_eq!(
            select("c++", None),
            RegionSelection::Rejected(RegionRejection::TrailingSymbol)
        );
    }

    #[test]
    fn symbols_split_segments_and_only_the_final_alnum_segment_is_considered() {
        let choice = selected("foo,nihao", None);
        assert_eq!(choice.segment_offset, 4);
        assert_eq!(choice.input, "nihao");
        assert_eq!(choice.evidence, RegionEvidence::WholeSegment);
    }

    #[test]
    fn ambiguous_boundary_without_evidence_is_rejected() {
        assert_eq!(
            select("qzxbanihao", None),
            RegionSelection::Rejected(RegionRejection::Ambiguous)
        );
        let choice = selected("qzxbanihao", Some(5));
        assert_eq!(choice.input, "nihao");
        assert_eq!(choice.evidence, RegionEvidence::TimingBoundary);
    }
}
