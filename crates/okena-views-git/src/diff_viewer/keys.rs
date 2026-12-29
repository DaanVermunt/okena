//! Every keyboard command of the diff: its name and default keys (which the
//! host registers and lets the user change), what it does, and the overlay
//! that lists them.

use super::DiffViewer;
use crate::*;
use gpui::prelude::*;
use gpui::*;
use gpui_component::{h_flex, v_flex};
use okena_core::theme::ThemeColors;
use okena_ui::modal::{modal_backdrop, modal_content};
use okena_ui::shortcuts::{bindings_for_action, format_binding};
use okena_ui::tokens::{ui_text_md, ui_text_ms, ui_text_xl};

/// Where the plain keys work: in the diff, but not while typing in one of its
/// text fields.
const OUTSIDE_FIELDS: &str = "DiffViewer && !SimpleInput";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffKeyGroup {
    Move,
    Review,
    Find,
    View,
}

impl DiffKeyGroup {
    const ALL: [Self; 4] = [Self::Move, Self::Review, Self::Find, Self::View];

    fn title(self) -> &'static str {
        match self {
            Self::Move => "Move",
            Self::Review => "Review",
            Self::Find => "Find",
            Self::View => "View",
        }
    }
}

pub struct DiffAction {
    /// Name in keybindings.json.
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub group: DiffKeyGroup,
    /// Default keys, the one to advertise last. `cmd-` stands for Ctrl where
    /// there is no Cmd key.
    pub keys: &'static [&'static str],
    pub context: &'static str,
    pub factory: fn() -> Box<dyn Action>,
}

macro_rules! diff_actions {
    ($($group:ident $action:ident $name:literal $description:literal $keys:expr, $context:expr;)*) => {
        /// The commands only the diff has. The host builds its default
        /// keybindings and their descriptions from this list.
        pub const DIFF_ACTIONS: &[DiffAction] = &[$(DiffAction {
            id: stringify!($action),
            name: $name,
            description: $description,
            group: DiffKeyGroup::$group,
            keys: &$keys,
            context: $context,
            factory: || Box::new($action),
        }),*];
    };
}

diff_actions! {
    Move DiffMoveDown "Diff: Down" "Next row of the tree, or next line" ["down", "j"], OUTSIDE_FIELDS;
    Move DiffMoveUp "Diff: Up" "Previous row of the tree, or previous line" ["up", "k"], OUTSIDE_FIELDS;
    Move DiffMoveRight "Diff: Open Folder or Scroll Right" "Open the folder, or scroll the code right" ["right", "l"], OUTSIDE_FIELDS;
    Move DiffMoveLeft "Diff: Close Folder or Scroll Left" "Close the folder, or scroll the code left" ["left", "h"], OUTSIDE_FIELDS;
    Move DiffSwitchPane "Diff: Switch Side" "Switch between the file tree and the code" ["tab"], OUTSIDE_FIELDS;
    Move DiffOpen "Diff: Open" "Go into the file, or open the folder or hidden lines" ["enter"], OUTSIDE_FIELDS;
    Move DiffNextChange "Diff: Next Change" "Next change, on into the next file" ["] c", "n"], OUTSIDE_FIELDS;
    Move DiffPreviousChange "Diff: Previous Change" "Previous change, back into the previous file" ["[ c", "p"], OUTSIDE_FIELDS;
    Move DiffNextUnviewed "Diff: Next Unviewed File" "Next file not marked as viewed" ["cmd-down"], OUTSIDE_FIELDS;
    Move DiffPreviousUnviewed "Diff: Previous Unviewed File" "Previous file not marked as viewed" ["cmd-up"], OUTSIDE_FIELDS;
    Move DiffHalfPageDown "Diff: Half Page Down" "Half a page down" ["ctrl-d"], OUTSIDE_FIELDS;
    Move DiffHalfPageUp "Diff: Half Page Up" "Half a page up" ["ctrl-u"], OUTSIDE_FIELDS;
    Move DiffTop "Diff: Top" "First row" ["g g"], OUTSIDE_FIELDS;
    Move DiffBottom "Diff: Bottom" "Last row" ["shift-g"], OUTSIDE_FIELDS;
    Review DiffToggleViewed "Diff: Mark as Viewed" "Mark the file or folder as viewed, or unmark it" ["v"], OUTSIDE_FIELDS;
    Review DiffSelectLines "Diff: Select Lines" "Select whole lines" ["shift-v"], OUTSIDE_FIELDS;
    Review DiffComment "Diff: Comment" "Comment on the selection, the change or the line" ["c"], OUTSIDE_FIELDS;
    Review DiffSendReview "Diff: Send Review" "Send all comments to the terminal you came from" ["cmd-enter"], DIFF_VIEWER_KEY_CONTEXT;
    Find DiffFilterFiles "Diff: Filter Files" "Filter files by name" ["/"], OUTSIDE_FIELDS;
    Find DiffSearchAll "Diff: Search All Changed Files" "Search all changed files" ["cmd-shift-f"], DIFF_VIEWER_KEY_CONTEXT;
    View DiffToggleStaged "Diff: Staged or Unstaged" "Switch between unstaged and staged changes" ["t"], OUTSIDE_FIELDS;
    View DiffOlderRevision "Diff: Older Commit" "Older commit" ["] r"], OUTSIDE_FIELDS;
    View DiffNewerRevision "Diff: Newer Commit" "Newer commit" ["[ r"], OUTSIDE_FIELDS;
    View DiffShowKeys "Diff: Show Keys" "Show or hide this list" ["?"], OUTSIDE_FIELDS;
    View DiffClose "Diff: Close" "Close the diff" ["q"], OUTSIDE_FIELDS;
}

impl DiffViewer {
    /// Whether one of the viewer's own text fields has the keyboard.
    pub(super) fn is_typing(&self, window: &Window, cx: &App) -> bool {
        let inputs = [
            self.search.as_ref().map(|search| &search.input),
            self.file_filter
                .as_ref()
                .filter(|_| self.sidebar_visible)
                .map(|filter| &filter.input),
            self.search_all
                .as_ref()
                .filter(|_| self.sidebar_visible)
                .map(|search| &search.input),
            self.comment_editor.as_ref().map(|editor| &editor.input),
        ];
        inputs
            .into_iter()
            .flatten()
            .any(|input| input.read(cx).focus_handle(cx).is_focused(window))
    }

    /// A dialog or menu on top of the diff keeps its keys from acting below.
    fn has_overlay(&self) -> bool {
        self.delete_confirm.is_some()
            || self.discard_confirm.is_some()
            || self.context_menu.is_some()
            || self.commit_hash_menu.is_some()
            || self.selection_context_menu.is_some()
    }

    /// Wire every command to the viewer's root element.
    pub(super) fn with_key_actions(root: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        /// `run` on `A`, unless the key belongs to a text field or a dialog.
        fn on<A: Action>(
            root: Stateful<Div>,
            cx: &mut Context<DiffViewer>,
            run: impl Fn(&mut DiffViewer, &mut Window, &mut Context<DiffViewer>) + 'static,
        ) -> Stateful<Div> {
            root.on_action(cx.listener(move |this, _: &A, window, cx| {
                if this.is_typing(window, cx) {
                    cx.propagate();
                } else if !this.has_overlay() {
                    this.show_keys = false;
                    run(this, window, cx);
                }
            }))
        }

        let root = on::<DiffMoveDown>(root, cx, |this, _, cx| this.move_cursor(1, cx));
        let root = on::<DiffMoveUp>(root, cx, |this, _, cx| this.move_cursor(-1, cx));
        let root = on::<DiffMoveRight>(root, cx, |this, _, cx| this.move_sideways(true, cx));
        let root = on::<DiffMoveLeft>(root, cx, |this, _, cx| this.move_sideways(false, cx));
        let root = on::<DiffSwitchPane>(root, cx, |this, window, cx| this.toggle_pane(window, cx));
        let root = on::<DiffOpen>(root, cx, |this, _, cx| this.activate(cx));
        let root = on::<DiffNextChange>(root, cx, |this, _, cx| this.step_change(true, cx));
        let root = on::<DiffPreviousChange>(root, cx, |this, _, cx| this.step_change(false, cx));
        let root = on::<DiffNextUnviewed>(root, cx, |this, _, cx| this.go_to_unviewed(true, cx));
        let root =
            on::<DiffPreviousUnviewed>(root, cx, |this, _, cx| this.go_to_unviewed(false, cx));
        let root = on::<DiffHalfPageDown>(root, cx, |this, _, cx| this.move_half_page(true, cx));
        let root = on::<DiffHalfPageUp>(root, cx, |this, _, cx| this.move_half_page(false, cx));
        let root = on::<DiffTop>(root, cx, |this, _, cx| this.move_to_edge(false, cx));
        let root = on::<DiffBottom>(root, cx, |this, _, cx| this.move_to_edge(true, cx));
        let root = on::<DiffToggleViewed>(root, cx, |this, _, cx| this.toggle_viewed(cx));
        let root = on::<DiffSelectLines>(root, cx, |this, _, cx| this.toggle_line_selection(cx));
        let root = on::<DiffComment>(root, cx, |this, window, cx| this.start_comment(window, cx));
        let root = on::<DiffFilterFiles>(root, cx, |this, window, cx| {
            this.open_file_filter(window, cx);
        });
        let root = on::<DiffToggleStaged>(root, cx, |this, _, cx| this.toggle_mode(cx));
        let root = on::<DiffOlderRevision>(root, cx, |this, _, cx| this.navigate_older(cx));
        let root = on::<DiffNewerRevision>(root, cx, |this, _, cx| this.navigate_newer(cx));
        let root = on::<DiffClose>(root, cx, |this, _, cx| this.back_or_close(cx));
        let root = on::<ToggleDiffLineWrap>(root, cx, |this, _, cx| this.toggle_line_wrap(cx));
        let root = on::<ToggleDiffIgnoreWhitespace>(root, cx, |this, _, cx| {
            this.toggle_ignore_whitespace(cx);
        });
        let root = on::<ToggleDiffViewMode>(root, cx, |this, _, cx| this.toggle_view_mode(cx));

        root.on_action(cx.listener(|this, _: &DiffShowKeys, window, cx| {
            if this.is_typing(window, cx) {
                cx.propagate();
            } else if !this.has_overlay() {
                this.show_keys = !this.show_keys;
                cx.notify();
            }
        }))
        // These two also work from the viewer's text fields.
        .on_action(cx.listener(|this, _: &DiffSendReview, window, cx| {
            if !this.has_overlay() {
                this.send_review(window, cx);
            }
        }))
        .on_action(cx.listener(|this, _: &DiffSearchAll, window, cx| {
            if !this.has_overlay() {
                this.open_search_all(window, cx);
            }
        }))
    }

    pub(super) fn render_keys(
        &self,
        t: &ThemeColors,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.show_keys {
            return None;
        }
        let row = |action: &dyn Action, description: &'static str| {
            let mut keys: Vec<String> = Vec::new();
            let bindings = bindings_for_action(action, window, cx);
            // Cmd and Ctrl both work everywhere; show the one of this platform.
            let is_foreign = |binding: &KeyBinding| {
                let modifiers = binding.keystrokes()[0].modifiers();
                let twin = Modifiers {
                    control: modifiers.platform,
                    platform: modifiers.control,
                    ..*modifiers
                };
                let foreign = if cfg!(target_os = "macos") {
                    modifiers.control
                } else {
                    modifiers.platform
                };
                foreign
                    && bindings.iter().any(|other| {
                        *other.keystrokes()[0].modifiers() == twin
                            && other.keystrokes()[0].key() == binding.keystrokes()[0].key()
                    })
            };
            for binding in bindings.iter().rev().filter(|binding| !is_foreign(binding)) {
                let key = format_binding(binding);
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
            h_flex()
                .gap(px(12.0))
                .py(px(2.0))
                .text_size(ui_text_ms(cx))
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .w(px(150.0))
                        .gap(px(4.0))
                        .flex_wrap()
                        .children(keys.into_iter().map(|key| {
                            div()
                                .px(px(5.0))
                                .py(px(1.0))
                                .rounded(px(4.0))
                                .border_1()
                                .border_color(rgb(t.border))
                                .bg(rgb(t.bg_secondary))
                                .text_color(rgb(t.text_primary))
                                .child(key)
                        })),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(rgb(t.text_secondary))
                        .child(description),
                )
        };
        let group = |group: DiffKeyGroup| {
            let shared: &[(&dyn Action, &'static str)] = match group {
                DiffKeyGroup::View => &[
                    (&ToggleDiffViewMode, "Side by side or one column"),
                    (&ToggleDiffIgnoreWhitespace, "Ignore whitespace changes"),
                    (&ToggleDiffLineWrap, "Wrap long lines"),
                ],
                _ => &[],
            };
            v_flex()
                .child(
                    div()
                        .pb(px(4.0))
                        .text_size(ui_text_md(cx))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(t.text_primary))
                        .child(group.title()),
                )
                .children(
                    DIFF_ACTIONS
                        .iter()
                        .filter(|action| action.group == group)
                        .map(|action| row(&*(action.factory)(), action.description)),
                )
                .children(
                    shared
                        .iter()
                        .map(|(action, description)| row(*action, description)),
                )
        };
        let [moving, review, find, view] = DiffKeyGroup::ALL.map(group);
        let title = div()
            .px(px(20.0))
            .py(px(12.0))
            .border_b_1()
            .border_color(rgb(t.border))
            .text_size(ui_text_xl(cx))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(t.text_primary))
            .child("Keys in the diff");
        let content = h_flex()
            .id("diff-keys-content")
            .min_h_0()
            .overflow_y_scroll()
            .items_start()
            .gap(px(24.0))
            .p(px(20.0))
            .child(div().flex_1().min_w_0().child(moving))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(16.0))
                    .child(review)
                    .child(find)
                    .child(view),
            );
        Some(
            modal_backdrop("diff-keys-backdrop", t)
                .items_center()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.show_keys = false;
                        cx.notify();
                    }),
                )
                .child(
                    modal_content("diff-keys", t)
                        .w(px(820.0))
                        .max_w(relative(0.94))
                        .max_h(relative(0.9))
                        .child(title)
                        .child(content),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::DIFF_ACTIONS;
    use std::collections::HashSet;

    #[test]
    fn no_two_commands_share_a_key_or_start_with_another_ones_key() {
        let keys: Vec<&str> = DIFF_ACTIONS
            .iter()
            .flat_map(|action| action.keys)
            .copied()
            .collect();
        assert_eq!(keys.iter().collect::<HashSet<_>>().len(), keys.len());
        // `g` alone would make `g g` wait for a second key that never comes.
        for key in &keys {
            let prefix = format!("{key} ");
            assert!(
                !keys.iter().any(|other| other.starts_with(&prefix)),
                "{key}"
            );
        }
    }
}
