use std::fmt;
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub shared_data_dir: PathBuf,
    pub user_data_dir: PathBuf,
    pub distribution_name: String,
    pub distribution_code_name: String,
    pub distribution_version: String,
    pub app_name: String,
    pub min_log_level: i32,
    /// Runs librime's maintenance/deployment during initialization.
    ///
    /// Deployment rewrites the shared `build/` workspace and must not run from
    /// every TSF host: the installer deploys once, while hosts only consume the
    /// result. The CLI keeps this enabled for standalone use.
    pub start_maintenance: bool,
}

#[derive(Debug)]
pub enum EngineError {
    DataDirectoryMissing(PathBuf),
    InitializationFailed,
    DeploymentFailed,
    SessionCreationFailed,
    SessionUnavailable,
    ContextReadFailed,
    CommitReadFailed,
    StatusReadFailed,
    SetInputFailed,
    InvalidInput,
    ConversionProducedNoText,
    InvalidUtf8,
    Io(std::io::Error),
}

impl fmt::Display for EngineError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DataDirectoryMissing(path) => {
                write!(formatter, "Rime data directory is missing: {}", path.display())
            }
            Self::InitializationFailed => write!(formatter, "Rime initialization failed"),
            Self::DeploymentFailed => write!(formatter, "Rime workspace deployment failed"),
            Self::SessionCreationFailed => write!(formatter, "Rime session creation failed"),
            Self::SessionUnavailable => write!(formatter, "Rime session is no longer available"),
            Self::ContextReadFailed => write!(formatter, "Rime context read failed"),
            Self::CommitReadFailed => write!(formatter, "Rime commit read failed"),
            Self::StatusReadFailed => write!(formatter, "Rime status read failed"),
            Self::SetInputFailed => write!(formatter, "Rime rejected the injected input"),
            Self::InvalidInput => write!(formatter, "Rime input contains an interior NUL"),
            Self::ConversionProducedNoText => write!(formatter, "Rime conversion produced no text"),
            Self::InvalidUtf8 => write!(formatter, "Rime returned invalid UTF-8"),
            Self::Io(error) => write!(formatter, "I/O error: {error}"),
        }
    }
}

impl std::error::Error for EngineError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<std::io::Error> for EngineError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub caps_lock: bool,
}

impl Modifiers {
    pub const fn bits(self) -> u8 {
        let mut bits = 0;
        if self.shift {
            bits |= 1;
        }
        if self.ctrl {
            bits |= 1 << 1;
        }
        if self.alt {
            bits |= 1 << 2;
        }
        if self.caps_lock {
            bits |= 1 << 3;
        }
        bits
    }

    pub const fn from_bits(bits: u8) -> Self {
        Self {
            shift: bits & 1 != 0,
            ctrl: bits & (1 << 1) != 0,
            alt: bits & (1 << 2) != 0,
            caps_lock: bits & (1 << 3) != 0,
        }
    }

    pub fn to_rime_mask(self) -> i32 {
        let mut mask = 0;
        if self.shift {
            mask |= 1;
        }
        if self.caps_lock {
            mask |= 1 << 1;
        }
        if self.ctrl {
            mask |= 1 << 2;
        }
        if self.alt {
            mask |= 1 << 3;
        }
        mask
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyEvent {
    pub keysym: u32,
    pub modifiers: Modifiers,
}

impl KeyEvent {
    pub const fn new(keysym: u32, modifiers: Modifiers) -> Self {
        Self { keysym, modifiers }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyOutcome {
    Handled,
    NotHandled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextView {
    pub preedit: String,
    pub caret: usize,
    pub candidates: Vec<String>,
    pub highlighted: usize,
    pub page_no: usize,
    pub is_last_page: bool,
}

impl ContextView {
    pub fn is_composing(&self) -> bool {
        !self.preedit.is_empty()
    }

    /// Converts the engine caret offset to a UTF-16 offset for TSF.
    ///
    /// Rime reports an offset into the preedit; pinyin preedits are ASCII, so
    /// this is normally an identity conversion. Non-ASCII preedits are handled
    /// by backing up to a character boundary.
    pub fn caret_utf16(&self) -> usize {
        let mut byte_index = self.caret.min(self.preedit.len());
        while !self.preedit.is_char_boundary(byte_index) {
            byte_index -= 1;
        }
        self.preedit[..byte_index].encode_utf16().count()
    }
}
