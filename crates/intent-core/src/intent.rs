//! Pure English-to-Chinese Shift conversion decisions.
//!
//! Region selection is lexical (see `region.rs`); timing is only boundary
//! evidence and an intent gate. Engine calls and document edits live above it.

use crate::region::{select_conversion_region, RegionChoice, RegionRejection, RegionSelection};
use crate::scoring::{IntentFeatures, ScoringConfig};

/// Code words that keep their English form even when they are valid pinyin.
///
/// Matching is exact per segment (not substring) and ASCII case-insensitive.
/// `data` is here because `da-ta` is valid pinyin but overwhelmingly an
/// identifier in English mode; `nihaodata` is not blocked.
pub const DEFAULT_BLACKLIST: &[&str] = &[
    "and",
    "args",
    "array",
    "async",
    "atomic",
    "await",
    "axios",
    "bool",
    "box",
    "branch",
    "break",
    "buffer",
    "cache",
    "cargo",
    "case",
    "catch",
    "cell",
    "char",
    "class",
    "client",
    "code",
    "commit",
    "config",
    "const",
    "continue",
    "crate",
    "css",
    "data",
    "date",
    "default",
    "delete",
    "dir",
    "document",
    "double",
    "dyn",
    "else",
    "end",
    "enum",
    "env",
    "error",
    "event",
    "export",
    "extern",
    "false",
    "fetch",
    "file",
    "final",
    "float",
    "fn",
    "for",
    "form",
    "function",
    "git",
    "github",
    "goto",
    "heap",
    "hello",
    "help",
    "home",
    "host",
    "html",
    "http",
    "https",
    "id",
    "if",
    "image",
    "impl",
    "import",
    "in",
    "index",
    "input",
    "insert",
    "int",
    "interface",
    "item",
    "js",
    "json",
    "key",
    "label",
    "layout",
    "left",
    "length",
    "let",
    "line",
    "linux",
    "list",
    "load",
    "local",
    "lock",
    "log",
    "long",
    "loop",
    "main",
    "map",
    "master",
    "match",
    "max",
    "mean",
    "menu",
    "merge",
    "metrics",
    "min",
    "minute",
    "mod",
    "mode",
    "move",
    "mut",
    "mutex",
    "name",
    "namespace",
    "new",
    "nil",
    "node",
    "none",
    "not",
    "npm",
    "null",
    "object",
    "ok",
    "open",
    "options",
    "or",
    "origin",
    "output",
    "package",
    "page",
    "param",
    "params",
    "pass",
    "path",
    "payload",
    "port",
    "post",
    "print",
    "private",
    "protected",
    "pub",
    "public",
    "pull",
    "push",
    "python",
    "queue",
    "rate",
    "rc",
    "read",
    "ref",
    "remote",
    "remove",
    "repo",
    "request",
    "response",
    "result",
    "return",
    "right",
    "row",
    "rust",
    "same",
    "save",
    "second",
    "select",
    "self",
    "send",
    "server",
    "set",
    "setting",
    "short",
    "sizeof",
    "size",
    "slow",
    "some",
    "spawn",
    "sql",
    "stack",
    "static",
    "status",
    "str",
    "stream",
    "string",
    "struct",
    "style",
    "sum",
    "super",
    "switch",
    "symbol",
    "sync",
    "table",
    "template",
    "test",
    "text",
    "theme",
    "then",
    "this",
    "thread",
    "throw",
    "time",
    "token",
    "toml",
    "top",
    "trait",
    "true",
    "try",
    "type",
    "typeof",
    "undefined",
    "union",
    "unsigned",
    "unsafe",
    "up",
    "update",
    "url",
    "use",
    "user",
    "usize",
    "value",
    "var",
    "vec",
    "view",
    "void",
    "where",
    "while",
    "width",
    "window",
    "write",
    "yaml",
    "yield",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntentAction {
    Convert,
    SwitchOnly,
}

/// The trailing suffix that an interactive conversion can own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversionTarget {
    /// Byte offset of the suffix inside the typed run.
    pub source_offset: usize,
    /// Suffix replaced by the composition; also the initial engine query.
    pub source: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IntentConfig {
    pub blacklist: Vec<String>,
    pub scoring: ScoringConfig,
}

impl Default for IntentConfig {
    fn default() -> Self {
        Self {
            blacklist: DEFAULT_BLACKLIST.iter().map(|entry| (*entry).to_owned()).collect(),
            scoring: ScoringConfig::default(),
        }
    }
}

impl IntentConfig {
    pub fn new(blacklist: Vec<String>, scoring: ScoringConfig) -> Self {
        Self { blacklist, scoring }
    }

    pub fn is_blacklisted(&self, letters: &str) -> bool {
        self.blacklist.iter().any(|entry| entry.eq_ignore_ascii_case(letters))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecisionReason {
    Convert,
    EmptyInput,
    NonAscii,
    TrailingSymbol,
    Uppercase,
    Blacklisted,
    NoPinyin,
    AmbiguousRegion,
    FastShift,
    BelowThreshold,
}

impl DecisionReason {
    pub fn label(self) -> &'static str {
        match self {
            Self::Convert => "convert",
            Self::EmptyInput => "empty_input",
            Self::NonAscii => "non_ascii",
            Self::TrailingSymbol => "trailing_symbol",
            Self::Uppercase => "uppercase",
            Self::Blacklisted => "blacklisted",
            Self::NoPinyin => "no_pinyin",
            Self::AmbiguousRegion => "ambiguous_region",
            Self::FastShift => "fast_shift",
            Self::BelowThreshold => "below_threshold",
        }
    }
}

/// Full decision for one Shift tap, including the chosen region and the reason.
#[derive(Debug, Clone, PartialEq)]
pub struct IntentDecision {
    pub action: IntentAction,
    /// Exact suffix to hand to the engine when `action == Convert`.
    pub target: Option<ConversionTarget>,
    /// Region metadata whenever a lexically valid region was found.
    pub region: Option<RegionChoice>,
    pub reason: DecisionReason,
    pub confidence: f32,
}

impl IntentDecision {
    fn switch_only(reason: DecisionReason, region: Option<RegionChoice>) -> Self {
        Self {
            action: IntentAction::SwitchOnly,
            target: None,
            region,
            reason,
            confidence: 0.0,
        }
    }
}

fn rejection_reason(rejection: RegionRejection) -> DecisionReason {
    match rejection {
        RegionRejection::EmptyInput => DecisionReason::EmptyInput,
        RegionRejection::NonAscii => DecisionReason::NonAscii,
        RegionRejection::TrailingSymbol => DecisionReason::TrailingSymbol,
        RegionRejection::Uppercase => DecisionReason::Uppercase,
        RegionRejection::Blacklisted => DecisionReason::Blacklisted,
        RegionRejection::NoPinyin => DecisionReason::NoPinyin,
        RegionRejection::Ambiguous => DecisionReason::AmbiguousRegion,
    }
}

/// Plans one English-to-Chinese conversion.
///
/// The region is selected lexically first (see [`select_conversion_region`]);
/// timing is admitted only as boundary evidence and as the intent gate. Hard
/// safety gates (blacklist, complete pinyin, fast Shift) remain authoritative.
pub fn plan_shift_conversion(
    run_text: &str,
    timing_boundary: Option<usize>,
    features: &IntentFeatures,
    config: &IntentConfig,
) -> IntentDecision {
    let region = match select_conversion_region(run_text, timing_boundary, &config.blacklist) {
        RegionSelection::Selected(region) => region,
        RegionSelection::Rejected(rejection) => {
            return IntentDecision::switch_only(rejection_reason(rejection), None);
        }
    };
    let source_offset = region.segment_offset + region.prefix_len;
    let target = ConversionTarget {
        source_offset,
        source: region.input.clone(),
    };
    if config.scoring.is_fast_gap(features.gap_ns) {
        return IntentDecision::switch_only(DecisionReason::FastShift, Some(region));
    }
    if !config.scoring.allows_conversion(features) {
        return IntentDecision::switch_only(DecisionReason::BelowThreshold, Some(region));
    }
    IntentDecision {
        action: IntentAction::Convert,
        target: Some(target),
        region: Some(region),
        reason: DecisionReason::Convert,
        confidence: 1.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::region::RegionEvidence;

    fn plan(text: &str) -> IntentDecision {
        plan_shift_conversion(text, None, &IntentFeatures::default(), &IntentConfig::default())
    }

    #[test]
    fn plain_pinyin_converts() {
        for text in [
            "nihao",
            "zhengzaixiedaima",
            "wozhengzaixiedaima",
            "ni2026hao",
            "nihao2016",
        ] {
            let decision = plan(text);
            assert_eq!(decision.action, IntentAction::Convert, "{text}");
            assert_eq!(decision.reason, DecisionReason::Convert, "{text}");
            let target = decision.target.expect("target");
            assert_eq!(target.source, text, "{text}");
            assert_eq!(target.source_offset, 0, "{text}");
        }
    }

    #[test]
    fn english_prefix_is_kept_outside_the_region() {
        let decision = plan("printnihao");
        assert_eq!(decision.action, IntentAction::Convert);
        let target = decision.target.expect("target");
        assert_eq!(target.source, "nihao");
        assert_eq!(target.source_offset, "print".len());
        let region = decision.region.expect("region");
        assert_eq!(region.prefix_len, "print".len());
        assert_eq!(region.evidence, RegionEvidence::EnglishPrefix(5));
    }

    #[test]
    fn syllable_pauses_do_not_split_complete_pinyin() {
        let decision = plan_shift_conversion("nihao", Some(2), &IntentFeatures::default(), &IntentConfig::default());
        assert_eq!(decision.action, IntentAction::Convert);
        assert_eq!(decision.target.expect("target").source, "nihao");

        let decision = plan_shift_conversion(
            "printnihaoma",
            Some(7),
            &IntentFeatures::default(),
            &IntentConfig::default(),
        );
        assert_eq!(decision.action, IntentAction::Convert);
        assert_eq!(decision.target.expect("target").source, "nihaoma");
    }

    #[test]
    fn fast_shift_tap_never_deletes() {
        let config = IntentConfig::default();
        let features = IntentFeatures {
            gap_ns: Some(40_000_000),
            ..IntentFeatures::default()
        };
        let decision = plan_shift_conversion("nihao", None, &features, &config);
        assert_eq!(decision.action, IntentAction::SwitchOnly);
        assert_eq!(decision.reason, DecisionReason::FastShift);
        assert!(decision.target.is_none());
        assert!(decision.region.is_some());
    }

    #[test]
    fn normal_gap_keeps_the_m3_decision() {
        let config = IntentConfig::default();
        let features = IntentFeatures {
            gap_ns: Some(140_000_000),
            ..IntentFeatures::default()
        };
        let decision = plan_shift_conversion("nihao", None, &features, &config);
        assert_eq!(decision.action, IntentAction::Convert);
    }

    #[test]
    fn a_higher_threshold_keeps_valid_pinyin_english() {
        let mut config = IntentConfig::default();
        config.scoring.convert_threshold = 2.0;
        let features = IntentFeatures {
            gap_ns: Some(140_000_000),
            ..IntentFeatures::default()
        };
        let decision = plan_shift_conversion("nihao", None, &features, &config);
        assert_eq!(decision.action, IntentAction::SwitchOnly);
        assert_eq!(decision.reason, DecisionReason::BelowThreshold);
    }

    #[test]
    fn timing_score_applies_to_the_selected_region() {
        let mut config = IntentConfig::default();
        config.scoring.convert_threshold = 1.5;
        config.scoring.typing_gap_weight = 1.0;
        let features = IntentFeatures {
            gap_ns: Some(140_000_000),
            ..IntentFeatures::default()
        };
        let decision = plan_shift_conversion("printnihao", Some(7), &features, &config);
        assert_eq!(decision.action, IntentAction::Convert);
        assert_eq!(decision.target.expect("target").source, "nihao");
    }

    #[test]
    fn blacklist_is_exact_per_segment() {
        for text in ["data", "map", "and", "axios", "void", "name", "open", "page", "line"] {
            let decision = plan(text);
            assert_eq!(decision.action, IntentAction::SwitchOnly, "{text}");
            assert_eq!(decision.reason, DecisionReason::Blacklisted, "{text}");
        }
        let decision = plan("nihaodata");
        assert_eq!(decision.action, IntentAction::Convert);
        assert_eq!(decision.target.expect("target").source, "nihaodata");
    }

    #[test]
    fn mixed_case_segments_stay_english() {
        for text in ["NiHao", "printNihao", "MAP"] {
            let decision = plan(text);
            assert_eq!(decision.action, IntentAction::SwitchOnly, "{text}");
            assert_eq!(decision.reason, DecisionReason::Uppercase, "{text}");
        }
    }

    #[test]
    fn targets_only_cover_the_final_suffix() {
        let target = |text: &str| plan(text).target;
        assert_eq!(
            target("nihao"),
            Some(ConversionTarget {
                source_offset: 0,
                source: "nihao".to_owned(),
            })
        );
        assert_eq!(
            target("printnihao"),
            Some(ConversionTarget {
                source_offset: 5,
                source: "nihao".to_owned(),
            })
        );
        assert_eq!(
            target("ni2026hao"),
            Some(ConversionTarget {
                source_offset: 0,
                source: "ni2026hao".to_owned(),
            })
        );
        assert_eq!(
            target("foo,nihao").map(|target| target.source),
            Some("nihao".to_owned())
        );
        assert_eq!(target("nihao,metrics."), None);
        assert_eq!(target("a.json"), None);
        assert_eq!(target("map"), None);
    }

    #[test]
    fn trailing_symbols_and_invalid_segments_only_switch() {
        assert_eq!(plan("nihao,metrics.").reason, DecisionReason::TrailingSymbol);
        for text in ["c++", "v1.2.3", "a.json", "print", "json", "2016"] {
            let decision = plan(text);
            assert_eq!(decision.action, IntentAction::SwitchOnly, "{text}");
            assert_ne!(decision.reason, DecisionReason::Convert, "{text}");
        }
    }

    #[test]
    fn trailing_letters_of_english_words_stay_outside_the_region() {
        for text in ["hellonihao", "printnihaoma"] {
            let decision = plan(text);
            assert_eq!(decision.action, IntentAction::Convert, "{text}");
            assert_eq!(
                decision.target.expect("target").source,
                if text == "hellonihao" { "nihao" } else { "nihaoma" }
            );
        }
    }

    proptest::proptest! {
        #[test]
        fn every_convert_target_is_a_complete_pinyin_suffix(text in "[a-zA-Z0-9.,+_\\-]{0,32}") {
            let decision = plan_shift_conversion(&text, None, &IntentFeatures::default(), &IntentConfig::default());
            if decision.action == IntentAction::Convert {
                let target = decision.target.expect("target");
                let letters = crate::pinyin::letters_only(&target.source);
                proptest::prop_assert!(!letters.is_empty());
                proptest::prop_assert!(crate::pinyin::is_valid_pinyin(&letters));
                proptest::prop_assert!(text.ends_with(&target.source));
                proptest::prop_assert_eq!(target.source_offset + target.source.len(), text.len());
            } else {
                proptest::prop_assert!(decision.target.is_none());
            }
        }

        #[test]
        fn action_matches_target_presence(text in "[a-z0-9.,+_\\-]{0,32}") {
            let decision = plan(&text);
            proptest::prop_assert_eq!(decision.action == IntentAction::Convert, decision.target.is_some());
        }
    }
}
