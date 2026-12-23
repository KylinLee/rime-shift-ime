//! Versioned message protocol between the TSF DLL and the GPUI UI helper.
//!
//! Every command is a full snapshot. The UI never owns a Rime session and
//! never mutates the host document; it only renders and reports hit-test
//! results. Frames are length-prefixed and size-capped so a broken helper
//! cannot make the TSF reader allocate unbounded memory.

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};

/// Bump whenever a field is removed or its meaning changes. Version 2 also
/// rejects pre-fix UI helpers that deadlocked on concurrent pipe I/O.
pub const PROTOCOL_VERSION: u16 = 2;

/// Upper bound for one frame. Snapshots are a few KiB; anything larger is a
/// protocol error rather than a candidate list.
pub const MAX_FRAME_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum UiCommand {
    Hello { version: u16, client_id: u64 },
    Show(CandidateSnapshot),
    Update(CandidateSnapshot),
    Hide,
    Theme(UiTheme),
    Shutdown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum UiEvent {
    Ready { version: u16 },
    Select { generation: u64, index: usize },
    Page { generation: u64, delta: i32 },
    Dismiss { generation: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct UiTheme {
    /// Packed `0x00RRGGBB`, matching GPUI's `rgb()` helper.
    pub background: u32,
    pub foreground: u32,
    pub highlight: u32,
    pub border: u32,
}

impl UiTheme {
    pub fn daylight() -> Self {
        Self {
            background: 0x00F7F7F7,
            foreground: 0x00202020,
            highlight: 0x00E8F0FE,
            border: 0x00D0D0D0,
        }
    }

    pub fn dark() -> Self {
        Self {
            background: 0x00202020,
            foreground: 0x00F0F0F0,
            highlight: 0x003A3A3A,
            border: 0x00505050,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiMode {
    pub chinese: bool,
    pub full_width: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfirmOverlay {
    pub original: String,
    pub converted: String,
    pub hint: String,
    pub expires_ms: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CandidateSnapshot {
    /// Monotonic per TSF service; stale UI events with an older generation are
    /// dropped.
    pub generation: u64,
    pub preedit: String,
    /// Caret position inside `preedit`, in UTF-16 code units.
    pub caret: usize,
    pub candidates: Vec<String>,
    pub highlighted: usize,
    pub page: usize,
    pub total_pages: Option<usize>,
    /// Physical screen coordinates of the caret's bottom-left corner.
    pub anchor_x: i32,
    pub anchor_y: i32,
    pub mode: UiMode,
    pub theme: UiTheme,
    pub overlay: Option<ConfirmOverlay>,
}

impl CandidateSnapshot {
    /// Returns the candidate index if `index` is inside the current page.
    pub fn candidate_at(&self, index: usize) -> Option<&str> {
        self.candidates.get(index).map(String::as_str)
    }

    pub fn page_count(&self) -> usize {
        self.total_pages.unwrap_or(1).max(1)
    }

    pub fn can_page(&self, delta: i32) -> bool {
        if delta < 0 {
            self.page > 0
        } else if delta > 0 {
            self.total_pages.is_none_or(|total| self.page + 1 < total)
        } else {
            false
        }
    }
}

/// Writes `value` as a little-endian `u32` byte length followed by bincode.
pub fn write_frame<W: Write, T: Serialize>(writer: &mut W, value: &T) -> io::Result<()> {
    let payload = bincode::serialize(value).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if payload.len() > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("frame is {} bytes, limit is {MAX_FRAME_BYTES}", payload.len()),
        ));
    }
    writer.write_all(&(payload.len() as u32).to_le_bytes())?;
    writer.write_all(&payload)?;
    writer.flush()
}

/// Reads one frame. Returns `Ok(None)` on clean EOF before the length prefix.
pub fn read_frame<R: Read, T: for<'de> Deserialize<'de>>(reader: &mut R) -> io::Result<Option<T>> {
    let mut length_bytes = [0_u8; 4];
    let mut filled = 0_usize;
    while filled < length_bytes.len() {
        match reader.read(&mut length_bytes[filled..]) {
            Ok(0) if filled == 0 => return Ok(None),
            Ok(0) => {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "truncated frame length"));
            }
            Ok(read) => filled += read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    let length = u32::from_le_bytes(length_bytes) as usize;
    if length > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("frame length {length} exceeds {MAX_FRAME_BYTES}"),
        ));
    }
    let mut payload = vec![0_u8; length];
    reader.read_exact(&mut payload)?;
    let value = bincode::deserialize(&payload).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    Ok(Some(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot() -> CandidateSnapshot {
        CandidateSnapshot {
            generation: 7,
            preedit: "ni'hao".to_owned(),
            caret: 6,
            candidates: vec!["你好".to_owned(), "你".to_owned()],
            highlighted: 1,
            page: 0,
            total_pages: Some(2),
            anchor_x: 120,
            anchor_y: 240,
            mode: UiMode {
                chinese: true,
                full_width: false,
            },
            theme: UiTheme::dark(),
            overlay: Some(ConfirmOverlay {
                original: "printnihao".to_owned(),
                converted: "print你好".to_owned(),
                hint: "Esc 保留英文".to_owned(),
                expires_ms: 500,
            }),
        }
    }

    #[test]
    fn command_round_trips() {
        let mut buffer = Vec::new();
        write_frame(&mut buffer, &UiCommand::Show(snapshot())).expect("write");
        let decoded: Option<UiCommand> = read_frame(&mut buffer.as_slice()).expect("read");
        assert_eq!(decoded, Some(UiCommand::Show(snapshot())));

        let mut buffer = Vec::new();
        write_frame(
            &mut buffer,
            &UiCommand::Hello {
                version: PROTOCOL_VERSION,
                client_id: 42,
            },
        )
        .expect("write hello");
        let decoded: Option<UiCommand> = read_frame(&mut buffer.as_slice()).expect("read hello");
        assert_eq!(
            decoded,
            Some(UiCommand::Hello {
                version: PROTOCOL_VERSION,
                client_id: 42
            })
        );
    }

    #[test]
    fn event_round_trips() {
        let mut buffer = Vec::new();
        write_frame(
            &mut buffer,
            &UiEvent::Select {
                generation: 7,
                index: 2,
            },
        )
        .expect("write");
        let decoded: Option<UiEvent> = read_frame(&mut buffer.as_slice()).expect("read");
        assert_eq!(
            decoded,
            Some(UiEvent::Select {
                generation: 7,
                index: 2
            })
        );
    }

    #[test]
    fn clean_eof_is_not_an_error() {
        let decoded: Option<UiEvent> = read_frame(&mut &[][..]).expect("eof");
        assert_eq!(decoded, None);
    }

    #[test]
    fn oversized_frame_is_rejected_before_allocation() {
        let mut buffer = Vec::new();
        buffer.extend_from_slice(&((MAX_FRAME_BYTES as u32) + 1).to_le_bytes());
        let error = read_frame::<_, UiEvent>(&mut buffer.as_slice()).expect_err("oversized");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn truncated_payload_is_an_error() {
        let mut buffer = Vec::new();
        buffer.extend_from_slice(&4_u32.to_le_bytes());
        buffer.extend_from_slice(&[1, 2]);
        let error = read_frame::<_, UiEvent>(&mut buffer.as_slice()).expect_err("truncated");
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn truncated_length_prefix_is_an_error_not_eof() {
        let mut buffer = Vec::new();
        buffer.extend_from_slice(&[1, 2]);
        let error = read_frame::<_, UiEvent>(&mut buffer.as_slice()).expect_err("truncated length");
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn page_navigation_is_bounded() {
        let mut state = snapshot();
        assert!(state.can_page(1));
        assert!(!state.can_page(-1));
        state.page = 1;
        assert!(!state.can_page(1));
        assert!(state.can_page(-1));
        state.total_pages = None;
        assert!(state.can_page(1));
    }

    #[test]
    fn candidate_lookup_is_bounds_checked() {
        let state = snapshot();
        assert_eq!(state.candidate_at(0), Some("你好"));
        assert_eq!(state.candidate_at(2), None);
    }
}
