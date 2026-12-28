//! What a host shows in a terminal's pane in place of its screen, such as the
//! chat on an agent. The pane keeps its place in the layout, its header and
//! its shortcuts; only the terminal's own screen and keys step aside.

use gpui::*;
use std::collections::HashMap;
use std::rc::Rc;

/// The key context of a pane showing a view of the host's. Not `TerminalPane`:
/// that one's keys are typed into the terminal.
pub const HOSTED_PANE_CONTEXT: &str = okena_ui::shortcuts::HOSTED_PANE_CONTEXT;

/// Puts the keyboard in a [`PaneView`].
pub type FocusPaneView = Rc<dyn Fn(&mut Window, &mut App)>;

#[derive(Clone)]
pub struct PaneView {
    pub view: AnyView,
    pub focus: FocusPaneView,
}

/// The views one layout shows, by terminal id.
#[derive(Default)]
pub struct PaneViews(HashMap<String, PaneView>);

impl PaneViews {
    pub fn get(&self, terminal_id: &str) -> Option<&PaneView> {
        self.0.get(terminal_id)
    }

    /// Show exactly `views`. Says so only when that changes something, so it
    /// can be called on every frame.
    pub fn set(&mut self, views: HashMap<String, PaneView>, cx: &mut Context<Self>) {
        let same = self.0.len() == views.len()
            && views.iter().all(|(id, new)| self.0.get(id).is_some_and(|old| old.view.entity_id() == new.view.entity_id()));
        if !same {
            self.0 = views;
            cx.notify();
        }
    }
}
