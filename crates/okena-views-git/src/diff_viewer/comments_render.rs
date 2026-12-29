//! Rows of the diff with the cursor, the current change and comments drawn
//! onto them.

use super::DiffViewer;
use super::comments::PlacedComment;
use super::cursor::Pane;
use super::line_render::{ACCENT_WIDTH, rgba};
use crate::review_store::{CommentSide, ReviewComment};
use gpui::prelude::*;
use gpui::*;
use gpui_component::{h_flex, v_flex};
use okena_core::theme::ThemeColors;
use okena_ui::button::{button, button_primary};
use okena_ui::icon_button::icon_button;
use okena_ui::simple_input::SimpleInput;
use okena_ui::tokens::{ui_text_md, ui_text_ms};

const COMMENT_MAX_WIDTH: f32 = 720.0;

fn lines_label(comment: &ReviewComment) -> String {
    let kind = match comment.side {
        CommentSide::Old => "removed line",
        CommentSide::New => "line",
    };
    let label = if comment.first == comment.last {
        format!("{kind} {}", comment.first)
    } else {
        format!("{kind}s {}\u{2013}{}", comment.first, comment.last)
    };
    let mut chars = label.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

impl DiffViewer {
    /// Draw the cursor onto a rendered row and put its comments under it.
    pub(super) fn decorate_row(
        &self,
        row: usize,
        element: AnyElement,
        t: &ThemeColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_active = self.pane == Pane::Diff;
        let is_cursor = row == self.cursor.row;
        let is_selected = self
            .cursor
            .selected_rows()
            .is_some_and(|rows| rows.contains(&row));
        let in_change = self.changes.iter().any(|change| {
            change.contains(&row) && (is_cursor || change.contains(&self.cursor.row))
        });

        let tint = if self.is_being_commented(row) {
            Some(0.18)
        } else if is_selected {
            Some(0.16)
        } else if is_active && (is_cursor || (in_change && self.cursor.on_change)) {
            Some(0.10)
        } else {
            None
        };
        let bar = if in_change {
            Some(if is_active { 1.0 } else { 0.55 })
        } else if is_cursor && is_active {
            Some(0.8)
        } else {
            None
        };

        let mut comments = Vec::new();
        if let Some(placed) = self.placed_comments.rows.get(&row) {
            for placed in placed {
                if !self.is_editing(placed.comment.id) {
                    comments.push(self.render_comment(placed, t, cx));
                }
            }
        }
        if self.placed_comments.editor_row == Some(row) {
            comments.extend(self.render_comment_editor(t, cx));
        }

        div()
            .w_full()
            .child(
                div()
                    .w_full()
                    .relative()
                    .children(
                        tint.map(|alpha| {
                            div().absolute().inset_0().bg(rgba(t.border_active, alpha))
                        }),
                    )
                    .child(element)
                    .children(bar.map(|alpha| {
                        div()
                            .absolute()
                            .left_0()
                            .top_0()
                            .bottom_0()
                            .w(px(ACCENT_WIDTH + 1.0))
                            .bg(rgba(t.border_active, alpha))
                    })),
            )
            .children(comments)
            .into_any_element()
    }

    /// The space a comment sits in, aligned with the code above it.
    fn comment_slot(&self, card: impl IntoElement) -> AnyElement {
        div()
            .w_full()
            .py(px(6.0))
            .pl(px(self.line_num_width as f32 * self.char_width() + 24.0))
            .pr(px(24.0))
            .cursor(CursorStyle::Arrow)
            .child(card)
            .into_any_element()
    }

    fn render_comment(
        &self,
        placed: &PlacedComment,
        t: &ThemeColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let comment = &placed.comment;
        let id = comment.id;
        let to_edit = comment.clone();
        self.comment_slot(
            v_flex()
                .max_w(px(COMMENT_MAX_WIDTH))
                .rounded(px(6.0))
                .border_1()
                .border_color(rgb(t.border))
                .bg(rgb(t.bg_primary))
                .child(
                    h_flex()
                        .px(px(10.0))
                        .pt(px(6.0))
                        .gap(px(6.0))
                        .text_size(ui_text_ms(cx))
                        .text_color(rgb(t.text_muted))
                        .child(div().flex_1().child(if placed.is_outdated {
                            "These lines changed since this comment".to_string()
                        } else {
                            lines_label(comment)
                        }))
                        .child(
                            icon_button(("edit-comment", id), "icons/edit.svg", t).on_click(
                                cx.listener(move |this, _, window, cx| {
                                    this.edit_comment(&to_edit, window, cx);
                                }),
                            ),
                        )
                        .child(
                            icon_button(("delete-comment", id), "icons/trash.svg", t).on_click(
                                cx.listener(move |this, _, _, cx| this.delete_comment(id, cx)),
                            ),
                        ),
                )
                .when(placed.is_outdated, |card| {
                    card.child(
                        div()
                            .mx(px(10.0))
                            .mt(px(4.0))
                            .px(px(8.0))
                            .py(px(4.0))
                            .rounded(px(4.0))
                            .bg(rgb(t.bg_secondary))
                            .font(self.file_font.clone())
                            .text_size(ui_text_ms(cx))
                            .text_color(rgb(t.text_muted))
                            .child(comment.code.clone()),
                    )
                })
                .child(
                    div()
                        .px(px(10.0))
                        .pt(px(2.0))
                        .pb(px(8.0))
                        .text_size(ui_text_md(cx))
                        .text_color(rgb(t.text_primary))
                        .child(comment.body.clone()),
                ),
        )
    }

    fn render_comment_editor(&self, t: &ThemeColors, cx: &mut Context<Self>) -> Option<AnyElement> {
        let editor = self.comment_editor.as_ref()?;
        Some(
            self.comment_slot(
                v_flex()
                    .max_w(px(COMMENT_MAX_WIDTH))
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(rgb(t.border_active))
                    .bg(rgb(t.bg_primary))
                    .p(px(6.0))
                    .gap(px(6.0))
                    .child(
                        div()
                            .id("comment-input")
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                                if event.keystroke.key == "escape" {
                                    return;
                                }
                                cx.stop_propagation();
                                if event.keystroke.key == "enter" {
                                    this.submit_comment(window, cx);
                                }
                            }))
                            .child(SimpleInput::new(&editor.input).text_size(ui_text_md(cx))),
                    )
                    .child(
                        h_flex()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex_1()
                                    .pl(px(8.0))
                                    .text_size(ui_text_ms(cx))
                                    .text_color(rgb(t.text_muted))
                                    .child(
                                        "Enter saves \u{00B7} Shift+Enter new line \u{00B7} Esc cancels",
                                    ),
                            )
                            .child(button("cancel-comment", "Cancel", t).on_click(
                                cx.listener(|this, _, window, cx| this.cancel_comment(window, cx)),
                            ))
                            .child(button_primary("save-comment", "Save", t).on_click(
                                cx.listener(|this, _, window, cx| this.submit_comment(window, cx)),
                            )),
                    ),
            ),
        )
    }

    /// Comments on files that left the comparison, so none is sent or kept
    /// without being seen.
    pub(super) fn render_stray_comments(
        &self,
        t: &ThemeColors,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let comments = self.stray_comments(cx);
        if comments.is_empty() {
            return None;
        }
        let mut rows = Vec::new();
        for comment in comments {
            let id = comment.id;
            rows.push(
                h_flex()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(format!(
                                "{}:{}  {}",
                                comment.path,
                                comment.first,
                                comment.body.lines().next().unwrap_or_default()
                            )),
                    )
                    .child(
                        icon_button(("delete-stray-comment", id), "icons/trash.svg", t).on_click(
                            cx.listener(move |this, _, _, cx| this.delete_comment(id, cx)),
                        ),
                    ),
            );
        }
        Some(
            v_flex()
                .flex_shrink_0()
                .max_w(px(COMMENT_MAX_WIDTH))
                .px(px(16.0))
                .py(px(8.0))
                .gap(px(4.0))
                .border_t_1()
                .border_color(rgb(t.border))
                .text_size(ui_text_ms(cx))
                .text_color(rgb(t.text_secondary))
                .child(
                    div()
                        .text_color(rgb(t.text_muted))
                        .child("Comments on files no longer in this diff"),
                )
                .children(rows)
                .into_any_element(),
        )
    }
}
