use rime_core::keymap::{map_key, VK_DELETE, VK_DOWN, VK_END, VK_HOME, VK_LEFT, VK_NEXT, VK_PRIOR, VK_RIGHT, VK_UP};
use rime_core::router::{KeyClass, RawKey};
use rime_core::PendingView;

use crate::state::ServiceState;

pub enum PendingAction {
    Update(PendingView),
    Commit(String),
    Cancel,
    EndEmpty,
    Ignore,
    PassThrough,
}

pub fn enter_pending(state: &mut ServiceState, half_symbol: char) -> Option<PendingView> {
    let (controller, view) = {
        let session = state.session.as_mut()?;
        let mut controller = rime_core::PendingController::begin(session);
        controller.insert_symbol(session, half_symbol);
        let view = controller.view();
        (controller, view)
    };
    state.pending = Some(controller);
    Some(view)
}

pub fn handle_pending_key(state: &mut ServiceState, raw: &RawKey, class: KeyClass) -> PendingAction {
    let ServiceState { pending, session, .. } = state;
    let Some(controller) = pending.as_mut() else {
        return PendingAction::Ignore;
    };
    let Some(session) = session.as_mut() else {
        return PendingAction::Cancel;
    };

    match class {
        KeyClass::Letter(ch) => {
            controller.insert_letter(session, ch);
            PendingAction::Update(controller.view())
        }
        KeyClass::Digit(ch) => {
            controller.insert_digit(session, ch);
            PendingAction::Update(controller.view())
        }
        KeyClass::Punct(ch) => {
            controller.insert_symbol(session, ch);
            PendingAction::Update(controller.view())
        }
        KeyClass::Space => PendingAction::Commit(controller.materialize_chinese(session)),
        KeyClass::Enter => PendingAction::Commit(controller.raw_chinese()),
        KeyClass::Backspace => {
            if controller.backspace(session) {
                PendingAction::Update(controller.view())
            } else {
                PendingAction::EndEmpty
            }
        }
        KeyClass::CursorJump => {
            match raw.vk {
                VK_LEFT => controller.move_left(session),
                VK_RIGHT => controller.move_right(session),
                VK_HOME => controller.move_home(session),
                VK_END => controller.move_end(session),
                VK_UP | VK_DOWN | VK_PRIOR | VK_NEXT => {
                    if let Some(event) = map_key(raw.vk, raw.modifiers) {
                        controller.navigate(session, event);
                    }
                }
                VK_DELETE => {}
                _ => {}
            }
            PendingAction::Update(controller.view())
        }
        KeyClass::Tab => {
            if let Some(event) = map_key(raw.vk, raw.modifiers) {
                controller.navigate(session, event);
            }
            PendingAction::Update(controller.view())
        }
        KeyClass::Clear => PendingAction::Cancel,
        KeyClass::ControlChord => PendingAction::PassThrough,
        KeyClass::ShiftLeft | KeyClass::ShiftRight | KeyClass::Modifier => PendingAction::Ignore,
        KeyClass::Other => PendingAction::Ignore,
    }
}
