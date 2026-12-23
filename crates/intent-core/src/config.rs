//! YAML parameter layer shared by the TSF DLL, replayer, evaluator and tuner.
//!
//! M4 reads the file once at activation. M5 owns hot reload; this module only
//! guarantees one validated source of truth for every consumer.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::intent::{IntentConfig, DEFAULT_BLACKLIST};
use crate::scoring::ScoringConfig;
use crate::timing::TimingConfig;

/// Explicit config path, useful for tests, tuning runs and development installs.
pub const CONFIG_PATH_ENV: &str = "RIME_SHIFT_IME_CONFIG";

/// Default user config path. On Windows this is
/// `%APPDATA%\rime-shift-ime\params.yaml`.
pub const CONFIG_DIR_NAME: &str = "rime-shift-ime";
pub const CONFIG_FILE_NAME: &str = "params.yaml";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Params {
    pub timing: TimingConfig,
    pub scoring: ScoringConfig,
    pub blacklist: Vec<String>,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            timing: TimingConfig::default(),
            scoring: ScoringConfig::default(),
            blacklist: DEFAULT_BLACKLIST.iter().map(|entry| (*entry).to_owned()).collect(),
        }
    }
}

impl Params {
    pub fn intent_config(&self) -> IntentConfig {
        IntentConfig::new(self.blacklist.clone(), self.scoring)
    }

    pub fn validate(&self) -> Result<(), String> {
        self.timing.validate()?;
        self.scoring.validate()?;
        for entry in &self.blacklist {
            if entry.is_empty() {
                return Err("blacklist entries must not be empty".to_owned());
            }
            if !entry.is_ascii() {
                return Err(format!("blacklist entry {entry:?} must be ASCII"));
            }
        }
        Ok(())
    }

    pub fn from_yaml(yaml: &str) -> Result<Self, String> {
        let params: Self = serde_yaml::from_str(yaml).map_err(|error| format!("invalid YAML config: {error}"))?;
        params.validate()?;
        Ok(params)
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let yaml = std::fs::read_to_string(path)
            .map_err(|error| format!("could not read config {}: {error}", path.display()))?;
        Self::from_yaml(&yaml).map_err(|error| format!("{}: {error}", path.display()))
    }

    /// Loads `RIME_SHIFT_IME_CONFIG` when set, otherwise the default user
    /// config if it exists. A missing default file is not an error; a missing
    /// explicitly requested file is.
    pub fn load_from_env() -> Result<Option<Self>, String> {
        if let Some(path) = std::env::var_os(CONFIG_PATH_ENV) {
            let path = PathBuf::from(path);
            return Self::load(&path).map(Some);
        }
        let Some(path) = default_config_path() else {
            return Ok(None);
        };
        if !path.is_file() {
            return Ok(None);
        }
        Self::load(&path).map(Some)
    }

    /// Serializes only the tunable sections. The blacklist stays out so a
    /// tuned file does not freeze a stale copy of the built-in defaults.
    pub fn to_tunable_yaml(&self) -> Result<String, String> {
        #[derive(Serialize)]
        struct Tunable<'a> {
            timing: &'a TimingConfig,
            scoring: &'a ScoringConfig,
        }
        serde_yaml::to_string(&Tunable {
            timing: &self.timing,
            scoring: &self.scoring,
        })
        .map_err(|error| format!("could not serialize config: {error}"))
    }
}

pub fn default_config_path() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA")?;
    Some(PathBuf::from(base).join(CONFIG_DIR_NAME).join(CONFIG_FILE_NAME))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn default_params_are_valid() {
        Params::default().validate().expect("defaults");
        assert_eq!(Params::default().blacklist.len(), DEFAULT_BLACKLIST.len());
    }

    #[test]
    fn minimal_yaml_keeps_defaults() {
        let params = Params::from_yaml("scoring:\n  base_gap_ms: 120\n").expect("params");
        assert_eq!(params.scoring.base_gap_ms, 120);
        assert_eq!(params.timing, TimingConfig::default());
        assert_eq!(params.blacklist.len(), DEFAULT_BLACKLIST.len());
    }

    #[test]
    fn unknown_fields_are_rejected() {
        let error = Params::from_yaml("scoring:\n  unknown_weight: 1\n").expect_err("unknown field");
        assert!(error.contains("unknown"), "{error}");
    }

    #[test]
    fn invalid_values_are_rejected() {
        let error = Params::from_yaml("timing:\n  fallback_letters: 0\n").expect_err("invalid timing");
        assert!(error.contains("fallback_letters"), "{error}");

        let error =
            Params::from_yaml("scoring:\n  base_gap_ms: 900\n  pinyin_gap_ms: 600\n").expect_err("invalid gap bands");
        assert!(error.contains("base_gap_ms"), "{error}");
    }

    #[test]
    fn tunable_yaml_round_trips_without_blacklist() {
        let params = Params {
            scoring: ScoringConfig {
                base_gap_ms: 120,
                ..ScoringConfig::default()
            },
            ..Params::default()
        };
        let yaml = params.to_tunable_yaml().expect("serialize");
        assert!(!yaml.contains("blacklist"), "{yaml}");
        let reloaded = Params::from_yaml(&yaml).expect("reload");
        assert_eq!(reloaded.scoring, params.scoring);
        assert_eq!(reloaded.timing, params.timing);
        assert_eq!(reloaded.blacklist, Params::default().blacklist);
    }

    #[test]
    fn blacklist_entries_must_be_ascii_and_non_empty() {
        let mut params = Params::default();
        params.blacklist.push(String::new());
        assert!(params.validate().is_err());

        let mut params = Params::default();
        params.blacklist.push("拼音".to_owned());
        assert!(params.validate().is_err());
    }

    #[test]
    fn serde_json_defaults_match_yaml_defaults() {
        let params: Params = serde_json::from_value(json!({})).expect("empty params");
        assert_eq!(params, Params::default());
    }
}
