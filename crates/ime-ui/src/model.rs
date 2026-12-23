//! UI-side state: client registry, active snapshot and pure window geometry.
//!
//! This module deliberately has no GPUI or Win32 dependency so the routing and
//! geometry rules can be unit-tested on any platform.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ui_protocol::{CandidateSnapshot, UiEvent, UiTheme};

pub const WINDOW_WIDTH: f32 = 360.0;
/// Content width that leaves room for the panel's padding and border.
pub const PANEL_WIDTH: f32 = WINDOW_WIDTH - WINDOW_PADDING * 2.0 - 2.0;
pub const WINDOW_PADDING: f32 = 8.0;
pub const PREEDIT_ROW_HEIGHT: f32 = 24.0;
pub const CANDIDATE_ROW_HEIGHT: f32 = 28.0;
pub const OVERLAY_ROW_HEIGHT: f32 = 38.0;
pub const WINDOW_MIN_HEIGHT: f32 = 40.0;
pub const WINDOW_MAX_HEIGHT: f32 = 420.0;
pub const WINDOW_GAP: i32 = 6;
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
pub const WHEEL_PAGE_COOLDOWN: Duration = Duration::from_millis(150);

/// Throttles page actions, not wheel events.
///
/// Every wheel event updates the latest requested direction. A page fires
/// immediately when the cooldown has elapsed; otherwise the pending direction
/// is flushed when the cooldown expires, so reversing direction mid-gesture
/// takes effect on the next page.
#[derive(Debug, Default, Clone)]
pub struct WheelPager {
    last_page_at: Option<Instant>,
    pending_direction: Option<i32>,
}

impl WheelPager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records the latest direction (`1` = next, `-1` = previous) and emits a
    /// page immediately when allowed.
    pub fn record(&mut self, direction: i32, now: Instant) -> Option<i32> {
        if direction == 0 {
            return None;
        }
        self.pending_direction = Some(direction.signum());
        if self.cooldown_remaining(now).is_some() {
            return None;
        }
        let direction = self.pending_direction.take()?;
        self.last_page_at = Some(now);
        Some(direction)
    }

    pub fn cooldown_remaining(&self, now: Instant) -> Option<Duration> {
        let last = self.last_page_at?;
        let elapsed = now.saturating_duration_since(last);
        (elapsed < WHEEL_PAGE_COOLDOWN).then(|| WHEEL_PAGE_COOLDOWN - elapsed)
    }

    pub fn flush(&mut self, now: Instant) -> Option<i32> {
        self.pending_direction?;
        if self.cooldown_remaining(now).is_some() {
            return None;
        }
        let direction = self.pending_direction.take()?;
        self.last_page_at = Some(now);
        Some(direction)
    }

    pub fn clear_pending(&mut self) {
        self.pending_direction = None;
    }
}

struct ClientState {
    snapshot: Option<CandidateSnapshot>,
    events: flume::Sender<UiEvent>,
}

pub struct UiModel {
    clients: BTreeMap<u64, ClientState>,
    active: Option<u64>,
    theme: UiTheme,
    quit: bool,
    last_activity: Instant,
}

impl Default for UiModel {
    fn default() -> Self {
        Self {
            clients: BTreeMap::new(),
            active: None,
            theme: UiTheme::daylight(),
            quit: false,
            last_activity: Instant::now(),
        }
    }
}

pub struct UiShared {
    model: Mutex<UiModel>,
    wake_tx: flume::Sender<()>,
    wake_rx: flume::Receiver<()>,
}

impl UiShared {
    pub fn new() -> Arc<Self> {
        let (wake_tx, wake_rx) = flume::unbounded();
        Arc::new(Self {
            model: Mutex::new(UiModel::default()),
            wake_tx,
            wake_rx,
        })
    }

    pub fn attach_client(&self, client_id: u64, events: flume::Sender<UiEvent>) {
        let mut model = self.model();
        model.clients.insert(client_id, ClientState { snapshot: None, events });
        model.last_activity = Instant::now();
        drop(model);
        self.wake();
    }

    pub fn detach_client(&self, client_id: u64) {
        let mut model = self.model();
        model.clients.remove(&client_id);
        if model.active == Some(client_id) {
            model.active = None;
        }
        model.last_activity = Instant::now();
        drop(model);
        self.wake();
    }

    pub fn show(&self, client_id: u64, snapshot: CandidateSnapshot) {
        let mut model = self.model();
        let Some(client) = model.clients.get_mut(&client_id) else {
            return;
        };
        client.snapshot = Some(snapshot);
        model.active = Some(client_id);
        model.last_activity = Instant::now();
        drop(model);
        self.wake();
    }

    pub fn update(&self, client_id: u64, snapshot: CandidateSnapshot) {
        self.show(client_id, snapshot);
    }

    pub fn hide(&self, client_id: u64) {
        let mut model = self.model();
        if let Some(client) = model.clients.get_mut(&client_id) {
            client.snapshot = None;
        }
        if model.active == Some(client_id) {
            model.active = None;
        }
        model.last_activity = Instant::now();
        drop(model);
        self.wake();
    }

    pub fn set_theme(&self, theme: UiTheme) {
        let mut model = self.model();
        model.theme = theme;
        model.last_activity = Instant::now();
        drop(model);
        self.wake();
    }

    pub fn snapshot(&self) -> Option<CandidateSnapshot> {
        let model = self.model();
        let active = model.active?;
        model.clients.get(&active).and_then(|client| client.snapshot.clone())
    }

    pub fn theme(&self) -> UiTheme {
        self.model().theme
    }

    pub fn send_event(&self, event: UiEvent) -> bool {
        let model = self.model();
        let Some(active) = model.active else {
            return false;
        };
        let Some(client) = model.clients.get(&active) else {
            return false;
        };
        client.events.send(event).is_ok()
    }

    pub fn should_quit(&self) -> bool {
        self.model().quit
    }

    pub fn request_quit(&self) {
        let mut model = self.model();
        model.quit = true;
        drop(model);
        self.wake();
    }

    /// Quits when no client has been connected for `IDLE_TIMEOUT`.
    pub fn idle_expired(&self) -> bool {
        let model = self.model();
        model.clients.is_empty() && model.last_activity.elapsed() >= IDLE_TIMEOUT
    }

    pub fn wake_rx(&self) -> &flume::Receiver<()> {
        &self.wake_rx
    }

    fn wake(&self) {
        let _ = self.wake_tx.send(());
    }

    fn model(&self) -> std::sync::MutexGuard<'_, UiModel> {
        self.model.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// Height of the visible panel in logical pixels.
pub fn window_height(snapshot: &CandidateSnapshot) -> f32 {
    let mut height = WINDOW_PADDING * 2.0;
    if !snapshot.preedit.is_empty() || !snapshot.candidates.is_empty() {
        height += PREEDIT_ROW_HEIGHT;
    }
    height += snapshot.candidates.len() as f32 * CANDIDATE_ROW_HEIGHT;
    if snapshot.overlay.is_some() {
        height += OVERLAY_ROW_HEIGHT;
    }
    height.clamp(WINDOW_MIN_HEIGHT, WINDOW_MAX_HEIGHT)
}

/// Places the panel below the caret, then above it when the work area is full.
/// All coordinates are physical pixels; `work` is `(left, top, right, bottom)`.
pub fn place_window(anchor_x: i32, anchor_y: i32, width: i32, height: i32, work: (i32, i32, i32, i32)) -> (i32, i32) {
    let (left, top, right, bottom) = work;
    let below = anchor_y + WINDOW_GAP;
    let above = anchor_y - height - WINDOW_GAP;
    let y = if below + height <= bottom {
        below
    } else if above >= top {
        above
    } else {
        below
    };
    let max_x = (right - width).max(left);
    let max_y = (bottom - height).max(top);
    (anchor_x.clamp(left, max_x), y.clamp(top, max_y))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ui_protocol::{ConfirmOverlay, UiMode};

    fn snapshot(generation: u64, preedit: &str, candidates: usize) -> CandidateSnapshot {
        CandidateSnapshot {
            generation,
            preedit: preedit.to_owned(),
            caret: preedit.len(),
            candidates: (0..candidates).map(|index| format!("候选{index}")).collect(),
            highlighted: 0,
            page: 0,
            total_pages: Some(1),
            anchor_x: 100,
            anchor_y: 200,
            mode: UiMode {
                chinese: true,
                full_width: false,
            },
            theme: UiTheme::daylight(),
            overlay: None,
        }
    }

    #[test]
    fn active_client_owns_the_snapshot() {
        let shared = UiShared::new();
        let (events_a, _events_a_rx) = flume::unbounded();
        let (events_b, _events_b_rx) = flume::unbounded();
        shared.attach_client(1, events_a);
        shared.attach_client(2, events_b);

        shared.show(1, snapshot(1, "ni", 2));
        assert_eq!(shared.snapshot().expect("a").generation, 1);
        shared.show(2, snapshot(2, "hao", 3));
        assert_eq!(shared.snapshot().expect("b").generation, 2);

        shared.hide(2);
        assert!(shared.snapshot().is_none());
    }

    #[test]
    fn hiding_a_background_client_keeps_the_active_one() {
        let shared = UiShared::new();
        let (events_a, _events_a_rx) = flume::unbounded();
        let (events_b, _events_b_rx) = flume::unbounded();
        shared.attach_client(1, events_a);
        shared.attach_client(2, events_b);
        shared.show(1, snapshot(1, "ni", 1));
        shared.hide(2);
        assert_eq!(shared.snapshot().expect("active").generation, 1);
    }

    #[test]
    fn detaching_the_active_client_clears_the_window() {
        let shared = UiShared::new();
        let (events, _events_rx) = flume::unbounded();
        shared.attach_client(1, events);
        shared.show(1, snapshot(1, "ni", 1));
        shared.detach_client(1);
        assert!(shared.snapshot().is_none());
    }

    #[test]
    fn events_route_to_the_active_client() {
        let shared = UiShared::new();
        let (events, events_rx) = flume::unbounded();
        shared.attach_client(7, events);
        shared.show(7, snapshot(7, "ni", 2));
        assert!(shared.send_event(UiEvent::Select {
            generation: 7,
            index: 1
        }));
        assert_eq!(
            events_rx.try_recv().expect("event"),
            UiEvent::Select {
                generation: 7,
                index: 1
            }
        );
    }

    #[test]
    fn events_without_an_active_client_are_dropped() {
        let shared = UiShared::new();
        assert!(!shared.send_event(UiEvent::Dismiss { generation: 1 }));
    }

    #[test]
    fn theme_is_global() {
        let shared = UiShared::new();
        shared.set_theme(UiTheme::dark());
        assert_eq!(shared.theme(), UiTheme::dark());
    }

    #[test]
    fn height_tracks_content() {
        let mut state = snapshot(1, "", 0);
        state.overlay = None;
        assert_eq!(window_height(&state), WINDOW_MIN_HEIGHT);
        state.preedit = "ni'hao".to_owned();
        state.candidates = vec!["你好".to_owned(); 9];
        state.overlay = Some(ConfirmOverlay {
            original: "nihao".to_owned(),
            converted: "你好".to_owned(),
            hint: "Esc".to_owned(),
            expires_ms: 500,
        });
        let expected = WINDOW_PADDING * 2.0 + PREEDIT_ROW_HEIGHT + 9.0 * CANDIDATE_ROW_HEIGHT + OVERLAY_ROW_HEIGHT;
        assert_eq!(window_height(&state), expected);
    }

    #[test]
    fn placement_prefers_below_then_above() {
        let work = (0, 0, 1920, 1080);
        assert_eq!(place_window(100, 200, 360, 200, work), (100, 206));
        assert_eq!(place_window(100, 1000, 360, 200, work), (100, 794));
    }

    #[test]
    fn placement_clamps_to_the_work_area() {
        let work = (0, 0, 1920, 1080);
        assert_eq!(place_window(1900, 200, 360, 200, work), (1560, 206));
        assert_eq!(place_window(-50, -50, 360, 200, work), (0, 0));
    }

    #[test]
    fn quit_flag_is_sticky() {
        let shared = UiShared::new();
        assert!(!shared.should_quit());
        shared.request_quit();
        assert!(shared.should_quit());
    }

    #[test]
    fn wheel_pager_throttles_actions_and_uses_latest_direction() {
        let start = Instant::now();
        let mut pager = WheelPager::new();
        assert_eq!(pager.record(1, start), Some(1));

        // Within the cooldown no page is emitted; the latest direction wins.
        assert_eq!(pager.record(1, start + Duration::from_millis(30)), None);
        assert_eq!(pager.record(-1, start + Duration::from_millis(100)), None);
        assert_eq!(
            pager.cooldown_remaining(start + Duration::from_millis(100)),
            Some(Duration::from_millis(50))
        );
        assert_eq!(pager.flush(start + Duration::from_millis(120)), None);
        assert_eq!(pager.flush(start + Duration::from_millis(150)), Some(-1));
        assert_eq!(pager.flush(start + Duration::from_millis(160)), None);
    }

    #[test]
    fn wheel_pager_allows_one_page_per_cooldown_and_immediate_after_idle() {
        let start = Instant::now();
        let mut pager = WheelPager::new();
        assert_eq!(pager.record(1, start), Some(1));
        assert_eq!(pager.record(1, start + Duration::from_millis(149)), None);
        assert_eq!(pager.record(1, start + Duration::from_millis(150)), Some(1));
        assert_eq!(pager.record(-1, start + Duration::from_millis(400)), Some(-1));
        assert_eq!(pager.record(1, start + Duration::from_millis(401)), None);
        pager.clear_pending();
        assert_eq!(pager.flush(start + Duration::from_millis(600)), None);
    }
}
