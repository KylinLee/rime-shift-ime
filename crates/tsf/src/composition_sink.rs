use windows::core::{implement, Interface, Ref, Result};
use windows::Win32::UI::TextServices::{ITfComposition, ITfCompositionSink, ITfCompositionSink_Impl};

use crate::state::SharedState;

#[implement(ITfCompositionSink)]
pub struct CompositionSink {
    pub state: SharedState,
}

impl ITfCompositionSink_Impl for CompositionSink_Impl {
    fn OnCompositionTerminated(&self, _ecwrite: u32, pcomposition: Ref<ITfComposition>) -> Result<()> {
        let Ok(terminated) = pcomposition.ok() else {
            return Ok(());
        };
        let mut state = match self.state.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        };
        let is_current = state
            .composition
            .as_ref()
            .is_some_and(|current| current.get().as_raw() == terminated.as_raw());
        if is_current {
            state.composition = None;
            state.conversion = None;
            state.backspace_fallback = None;
            state.candidate_ui.hide();
            state.observer.clear();
            state.pending = None;
            state.shift_tap_pending = false;
            state.last_trigger = None;
        }
        Ok(())
    }
}
