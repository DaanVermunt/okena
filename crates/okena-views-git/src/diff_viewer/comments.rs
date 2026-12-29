//! Review comments: writing them on lines of the open file, keeping them on
//! those lines while the file changes, and sending them all to a terminal.

use super::cursor::{Pane, line_on};
use super::types::SideBySideSide;
use super::{DiffViewer, DiffViewerEvent};
use crate::review_store::{CommentSide, ReviewComment};
use gpui::*;
use okena_core::send_payload::{CodeBlock, ReviewReceipt, SendChunk, SendPayload};
use okena_files::selection::Selection2DNonEmpty;
use okena_git::DiffMode;
use okena_ui::simple_input::{InputChangedEvent, SimpleInputState};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::PathBuf;

/// Lines of one side of a file, 1-based and inclusive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CommentLines {
    pub side: CommentSide,
    pub first: usize,
    pub last: usize,
}

pub(super) struct CommentEditor {
    pub input: Entity<SimpleInputState>,
    /// The comment being changed; `None` writes a new one.
    editing: Option<u64>,
    path: String,
    pub lines: CommentLines,
    code: String,
}

/// Comments of the open file by the row they appear under.
#[derive(Default)]
pub(super) struct PlacedComments {
    pub rows: BTreeMap<usize, Vec<PlacedComment>>,
    pub editor_row: Option<usize>,
}

pub(super) struct PlacedComment {
    pub comment: ReviewComment,
    /// The commented lines no longer exist.
    pub is_outdated: bool,
}

impl PlacedComments {
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty() && self.editor_row.is_none()
    }

    fn all_rows(&self) -> BTreeSet<usize> {
        self.rows.keys().copied().chain(self.editor_row).collect()
    }
}

/// The lines a comment on `rows` is about: those as they are now, or as they
/// were when the rows only remove something (or `prefer` asks for it).
fn lines_of_rows(
    rows: impl Iterator<Item = (Option<usize>, Option<usize>)>,
    prefer: CommentSide,
) -> Option<CommentLines> {
    let rows: Vec<_> = rows.collect();
    let other = match prefer {
        CommentSide::Old => CommentSide::New,
        CommentSide::New => CommentSide::Old,
    };
    [prefer, other].into_iter().find_map(|side| {
        let mut lines = rows
            .iter()
            .filter_map(|(old, new)| line_on(side, *old, *new));
        let first = lines.next()?;
        Some(CommentLines {
            side,
            first,
            last: lines.next_back().unwrap_or(first),
        })
    })
}

/// Where `code` starts now (1-based), nearest to where it was.
fn relocate(content: &[&str], code: &[&str], first: usize) -> Option<usize> {
    if code.is_empty() {
        return None;
    }
    content
        .windows(code.len())
        .enumerate()
        .filter(|(_, lines)| *lines == code)
        .map(|(index, _)| index + 1)
        .min_by_key(|start| start.abs_diff(first))
}

fn review_intro(mode: &DiffMode) -> String {
    match mode {
        DiffMode::WorkingTree | DiffMode::Staged => {
            "Review comments on the uncommitted changes:".to_string()
        }
        DiffMode::Commit(hash) => format!(
            "Review comments on commit {}:",
            hash.get(..10).unwrap_or(hash)
        ),
        DiffMode::BranchCompare { base, head } => {
            format!("Review comments on the changes from {base} to {head}:")
        }
    }
}

fn review_payload(
    intro: String,
    comments: &[ReviewComment],
    project: &str,
    absolute_path: impl Fn(&str) -> PathBuf,
) -> SendPayload {
    let mut chunks = vec![SendChunk::Text(intro)];
    for comment in comments {
        chunks.push(SendChunk::Code(CodeBlock {
            absolute_path: absolute_path(&comment.path),
            first: comment.first,
            last: comment.last,
            text: comment.code.clone(),
        }));
        let body = comment.body.trim();
        chunks.push(SendChunk::Text(match comment.side {
            CommentSide::New => body.to_string(),
            CommentSide::Old => {
                format!("(Removed lines, numbered as before the change.)\n{body}")
            }
        }));
    }
    SendPayload {
        chunks,
        note: None,
        review: Some(ReviewReceipt {
            project: project.to_string(),
            comments: comments.iter().map(|comment| comment.id).collect(),
        }),
    }
}

impl DiffViewer {
    /// The comparison comments belong to. Staging a file keeps its comments.
    fn review_scope(&self) -> String {
        match &self.diff_mode {
            DiffMode::WorkingTree | DiffMode::Staged => "uncommitted".to_string(),
            DiffMode::Commit(hash) => format!("commit:{hash}"),
            DiffMode::BranchCompare { base, head } => format!("branch:{base}...{head}"),
        }
    }

    /// Unsent comments of this comparison.
    pub(super) fn review_comments(&self, cx: &App) -> Vec<ReviewComment> {
        self.review
            .read(cx)
            .comments(&self.review_project, &self.review_scope())
            .into_iter()
            .cloned()
            .collect()
    }

    /// Comments on files the comparison no longer holds.
    pub(super) fn stray_comments(&self, cx: &App) -> Vec<ReviewComment> {
        let mut comments = self.review_comments(cx);
        comments.retain(|comment| !self.file_stats.iter().any(|file| file.path == comment.path));
        comments
    }

    fn current_path(&self) -> Option<&str> {
        self.file_stats
            .get(self.selected_file_index)
            .map(|file| file.path.as_str())
    }

    fn content_of(&self, side: CommentSide) -> Option<&str> {
        match side {
            CommentSide::Old => self.current_file_old_content.as_deref(),
            CommentSide::New => self.current_file_new_content.as_deref(),
        }
    }

    // ── What a comment would be about ───────────────────────────────────────

    /// Rows selected with the mouse or the keyboard.
    fn selected_rows(&self) -> Option<Range<usize>> {
        if let Some(((start, _), (end, _))) = self.selection.normalized_non_empty() {
            return Some(start..end + 1);
        }
        self.cursor.selected_rows()
    }

    /// The selection, else the change just jumped to, else the cursor line.
    fn comment_target(&self) -> Option<CommentLines> {
        let rows = self.selected_rows().unwrap_or_else(|| {
            let row = self.cursor.row;
            let change = self.changes.iter().find(|change| change.contains(&row));
            match change {
                Some(change) if self.cursor.on_change => change.clone(),
                _ => row..row + 1,
            }
        });
        let prefer = if self.selection_side == Some(SideBySideSide::Left) {
            CommentSide::Old
        } else {
            CommentSide::New
        };
        lines_of_rows(rows.map(|row| self.row_lines(row)), prefer)
    }

    /// Whether `row` is among the lines being commented on right now.
    pub(super) fn is_being_commented(&self, row: usize) -> bool {
        let Some(editor) = &self.comment_editor else {
            return false;
        };
        if self.placed_comments.editor_row.is_none() {
            return false;
        }
        let (old, new) = self.row_lines(row);
        line_on(editor.lines.side, old, new)
            .is_some_and(|line| (editor.lines.first..=editor.lines.last).contains(&line))
    }

    // ── Writing ─────────────────────────────────────────────────────────────

    pub(super) fn start_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.current_path().map(str::to_string) else {
            return;
        };
        if self.pending_jump.is_some() {
            return;
        }
        let Some(lines) = self.comment_target() else {
            self.set_notice("Put the cursor on a line to comment on it", cx);
            return;
        };
        // Commenting on the same lines again changes the comment there.
        let existing = self.review_comments(cx).into_iter().find(|comment| {
            comment.path == path
                && (comment.side, comment.first, comment.last)
                    == (lines.side, lines.first, lines.last)
        });
        if let Some(comment) = existing {
            self.edit_comment(&comment, window, cx);
            return;
        }
        let code = self
            .content_of(lines.side)
            .map(|content| {
                content
                    .lines()
                    .skip(lines.first - 1)
                    .take(lines.last + 1 - lines.first)
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();
        self.open_comment_editor(None, path, lines, code, String::new(), window, cx);
    }

    pub(super) fn edit_comment(
        &mut self,
        comment: &ReviewComment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_comment_editor(
            Some(comment.id),
            comment.path.clone(),
            CommentLines {
                side: comment.side,
                first: comment.first,
                last: comment.last,
            },
            comment.code.clone(),
            comment.body.clone(),
            window,
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn open_comment_editor(
        &mut self,
        editing: Option<u64>,
        path: String,
        lines: CommentLines,
        code: String,
        body: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.save_comment(cx);
        self.set_pane(Pane::Diff, cx);
        let input = cx.new(|cx| {
            SimpleInputState::new(cx)
                .multiline()
                .submit_on_enter()
                .placeholder("Write a comment")
                .default_value(body)
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        cx.subscribe(&input, |this, _, _: &InputChangedEvent, cx| {
            // The box grows with its text.
            if let Some(row) = this.placed_comments.editor_row {
                this.wrapped_list.remeasure_items(row..row + 1);
            }
            cx.notify();
        })
        .detach();
        self.comment_editor = Some(CommentEditor {
            input,
            editing,
            path,
            lines,
            code,
        });
        self.place_comments(cx);
        if let Some(row) = self.placed_comments.editor_row {
            self.reveal_change(row);
        }
        cx.notify();
    }

    /// Store what is being written. An emptied comment is deleted.
    pub(super) fn save_comment(&mut self, cx: &mut App) {
        let Some(editor) = self.comment_editor.take() else {
            return;
        };
        let body = editor.input.read(cx).value().trim().to_string();
        let project = self.review_project.clone();
        let scope = self.review_scope();
        self.review
            .update(cx, |review, cx| match (editor.editing, body.is_empty()) {
                (Some(id), true) => review.remove_comments(&project, &[id], cx),
                (Some(id), false) => review.edit_comment(&project, id, body, cx),
                (None, true) => {}
                (None, false) => {
                    review.add_comment(
                        &project,
                        ReviewComment {
                            id: 0,
                            scope,
                            path: editor.path,
                            side: editor.lines.side,
                            first: editor.lines.first,
                            last: editor.lines.last,
                            code: editor.code,
                            body,
                        },
                        cx,
                    );
                }
            });
    }

    /// Enter in the box, or its Save button.
    pub(super) fn submit_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.save_comment(cx);
        self.after_comment(window, cx);
    }

    pub(super) fn cancel_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.comment_editor = None;
        self.after_comment(window, cx);
    }

    fn after_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_text_selection();
        self.cursor.anchor = None;
        window.focus(&self.focus_handle, cx);
        self.place_comments(cx);
        if self.is_file_outdated {
            self.reload_current_file(cx);
        }
        cx.notify();
    }

    pub(super) fn delete_comment(&mut self, id: u64, cx: &mut Context<Self>) {
        if self
            .comment_editor
            .as_ref()
            .is_some_and(|editor| editor.editing == Some(id))
        {
            self.comment_editor = None;
        }
        self.review.update(cx, |review, cx| {
            review.remove_comments(&self.review_project, &[id], cx);
        });
        self.place_comments(cx);
        cx.notify();
    }

    // ── Placing ─────────────────────────────────────────────────────────────

    fn row_under_lines(&self, side: CommentSide, last: usize) -> Option<usize> {
        self.row_of_line(side, last)
            .or_else(|| self.expander_of_line(side, last))
    }

    /// Work out under which rows the comments of the open file go, and store
    /// where the lines of those that moved are now.
    ///
    /// Not for the observer of the store: another viewer can have other content
    /// of the same file, and the two would move a comment back and forth forever.
    pub(super) fn place_comments(&mut self, cx: &mut App) {
        let moved = self.show_comments(cx);
        if !moved.is_empty() {
            self.review.update(cx, |review, cx| {
                for (id, first, last) in moved {
                    review.move_comment(&self.review_project, id, first, last, cx);
                }
            });
        }
    }

    /// [`Self::place_comments`] without storing: returns the comments whose
    /// lines moved, with their first and last line now.
    pub(super) fn show_comments(&mut self, cx: &App) -> Vec<(u64, usize, usize)> {
        let mut placed = PlacedComments::default();
        let mut moved = Vec::new();
        let path = self.current_path().unwrap_or_default().to_string();
        if self.row_count() > 0 {
            for mut comment in self.review_comments(cx) {
                if comment.path != path {
                    continue;
                }
                let mut is_outdated = false;
                if let Some(content) = self.content_of(comment.side) {
                    let content: Vec<&str> = content.lines().collect();
                    let code: Vec<&str> = comment.code.split('\n').collect();
                    match relocate(&content, &code, comment.first) {
                        Some(first) if first != comment.first => {
                            comment.last = first + (comment.last - comment.first);
                            comment.first = first;
                            moved.push((comment.id, comment.first, comment.last));
                        }
                        Some(_) => {}
                        None => is_outdated = true,
                    }
                }
                let row = (!is_outdated)
                    .then(|| self.row_under_lines(comment.side, comment.last))
                    .flatten()
                    .unwrap_or(0);
                placed.rows.entry(row).or_default().push(PlacedComment {
                    comment,
                    is_outdated,
                });
            }
            placed.editor_row = self
                .comment_editor
                .as_ref()
                .filter(|editor| editor.path == path)
                .map(|editor| {
                    self.row_under_lines(editor.lines.side, editor.lines.last)
                        .unwrap_or(0)
                });
        }

        let mut stale_rows = self.placed_comments.all_rows();
        stale_rows.extend(placed.all_rows());
        self.placed_comments = placed;
        self.sync_list_kind();
        if self.uses_variable_list() {
            let count = self.wrapped_list.item_count();
            for row in stale_rows.into_iter().filter(|row| *row < count) {
                self.wrapped_list.remeasure_items(row..row + 1);
            }
        }
        moved
    }

    /// Whether the comment being edited hides its stored version.
    pub(super) fn is_editing(&self, id: u64) -> bool {
        self.comment_editor
            .as_ref()
            .is_some_and(|editor| editor.editing == Some(id))
    }

    // ── Sending ─────────────────────────────────────────────────────────────

    /// Hand every comment of this comparison to the terminal the reader came
    /// from. They stay stored until the host has really pasted them.
    pub(super) fn send_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.comment_editor.is_some() {
            self.submit_comment(window, cx);
        }
        let mut comments = self.review_comments(cx);
        if comments.is_empty() {
            self.set_notice("No comments to send yet", cx);
            return;
        }
        let order = self.files_in_tree_order();
        comments.sort_by_key(|comment| {
            let position = order.iter().position(|index| {
                self.file_stats
                    .get(*index)
                    .is_some_and(|file| file.path == comment.path)
            });
            (
                position.unwrap_or(usize::MAX),
                comment.path.clone(),
                comment.first,
            )
        });
        let payload = review_payload(
            review_intro(&self.diff_mode),
            &comments,
            &self.review_project,
            |path| {
                self.provider
                    .absolute_file_path(path)
                    .map_or_else(|| PathBuf::from(path), PathBuf::from)
            },
        );
        cx.emit(DiffViewerEvent::SendToTerminal(payload));
    }
}

#[cfg(test)]
mod tests {
    use super::super::provider::RemoteGitProvider;
    use super::super::types::{DiffDisplayFile, DisplayItem, ExpanderRow, FileStats};
    use super::super::{CommitNavigation, DiffViewer};
    use super::{CommentLines, lines_of_rows, relocate, review_payload};
    use crate::review_store::{CommentSide, ReviewComment};
    use gpui::{AppContext as _, TestAppContext};
    use okena_core::types::DiffViewMode;
    use okena_transport::remote_action::RemoteActionClient;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    fn lines(side: CommentSide, first: usize, last: usize) -> Option<CommentLines> {
        Some(CommentLines { side, first, last })
    }

    #[test]
    fn a_comment_is_about_the_new_lines_unless_all_were_removed() {
        use CommentSide::{New, Old};
        let replaced = [
            (Some(4), None),
            (Some(5), None),
            (None, Some(4)),
            (None, Some(5)),
            (None, Some(6)),
        ];
        let of = |rows: &[(Option<usize>, Option<usize>)], prefer| {
            lines_of_rows(rows.iter().copied(), prefer)
        };
        assert_eq!(of(&replaced, New), lines(New, 4, 6));
        assert_eq!(of(&replaced, Old), lines(Old, 4, 5));
        assert_eq!(of(&replaced[..2], New), lines(Old, 4, 5));
        assert_eq!(of(&replaced[2..3], New), lines(New, 4, 4));
        assert_eq!(of(&[(None, None)], New), None, "a hunk header");
    }

    #[test]
    fn a_comment_follows_its_lines() {
        let content = ["a", "x", "b", "a", "b", "c"];
        assert_eq!(relocate(&content, &["a", "b"], 1), Some(4));
        assert_eq!(relocate(&content, &["b"], 3), Some(3));
        assert_eq!(relocate(&content, &["b"], 5), Some(5), "the nearest one");
        assert_eq!(relocate(&content, &["gone"], 2), None);
        assert_eq!(relocate(&["a"], &["a", "b"], 1), None);
    }

    #[test]
    fn a_review_pastes_code_with_its_comment_and_names_what_it_carries() {
        let comment = |id, side, body: &str| ReviewComment {
            id,
            scope: "uncommitted".to_string(),
            path: "src/a.rs".to_string(),
            side,
            first: 3,
            last: 4,
            code: "let a = 1;\nlet b = 2;".to_string(),
            body: body.to_string(),
        };
        let payload = review_payload(
            "Review:".to_string(),
            &[
                comment(7, CommentSide::New, "Why two?"),
                comment(9, CommentSide::Old, "Keep this"),
            ],
            "project",
            |path| PathBuf::from("/repo").join(path),
        );
        let code = "./src/a.rs:3-4\n```rust\nlet a = 1;\nlet b = 2;\n```";
        assert_eq!(
            payload.format(Some(Path::new("/repo"))),
            format!(
                "Review:\n\n{code}\n\nWhy two?\n\n{code}\n\n\
                 (Removed lines, numbered as before the change.)\nKeep this"
            )
        );
        let receipt = payload.review.unwrap();
        assert_eq!(receipt.comments, [7, 9]);
        assert_eq!(receipt.project, "project");
    }

    /// Two windows can hold other content of one file (one closed or detached
    /// before an edit), so its comments are on other lines in each.
    #[gpui::test]
    fn viewers_with_other_content_do_not_fight_over_a_comment(cx: &mut TestAppContext) {
        cx.update(|cx| {
            cx.set_global(okena_extensions::ExtensionSettingsStore::new(
                |_, _| None,
                |_, _, _| {},
            ));
        });
        let open = |cx: &mut TestAppContext, content: &str| {
            let config = serde_json::json!({"id": "c", "name": "x", "host": "127.0.0.1", "port": 1});
            let client = RemoteActionClient::new(
                serde_json::from_value(config).unwrap(),
                String::new(),
            );
            let provider = RemoteGitProvider::new(client, "project".into(), "/repo".into());
            let content = content.to_string();
            cx.new(|cx| {
                let mut viewer = DiffViewer::new(
                    Arc::new(provider),
                    None,
                    None,
                    CommitNavigation::default(),
                    false,
                    cx,
                );
                viewer.view_mode = DiffViewMode::Unified;
                viewer.file_stats = vec![FileStats {
                    path: "a.rs".into(),
                    added: 1,
                    removed: 0,
                    is_binary: false,
                    is_new: false,
                    is_deleted: false,
                }];
                let all = (1, content.lines().count());
                viewer.current_file = Some(DiffDisplayFile {
                    items: vec![DisplayItem::Expander(ExpanderRow {
                        old_range: all,
                        new_range: all,
                    })],
                    old_highlighted: Default::default(),
                    new_highlighted: Default::default(),
                    old_line_count: all.1,
                    new_line_count: all.1,
                });
                viewer.current_file_new_content = Some(content);
                viewer
            })
        };
        let before = open(cx, "a\nb\n");
        let after = open(cx, "new\na\nb\n");
        let (review, project, scope) = before.read_with(cx, |viewer, _| {
            (
                viewer.review.clone(),
                viewer.review_project.clone(),
                viewer.review_scope(),
            )
        });
        let id = review.update(cx, |review, cx| {
            let comment = ReviewComment {
                id: 0,
                scope: scope.clone(),
                path: "a.rs".into(),
                side: CommentSide::New,
                first: 1,
                last: 1,
                code: "a".into(),
                body: "Why?".into(),
            };
            review.add_comment(&project, comment, cx)
        });
        let stored = |cx: &mut TestAppContext| {
            review.read_with(cx, |review, _| review.comments(&project, &scope)[0].first)
        };
        assert_eq!(stored(cx), 1, "hearing of a comment does not move it");
        after.update(cx, |viewer, cx| viewer.place_comments(cx));
        assert_eq!(stored(cx), 2, "loading content does");
        // Each shows it where its own content has it.
        for (viewer, first) in [(&before, 1), (&after, 2)] {
            viewer.read_with(cx, |viewer, _| {
                let placed = &viewer.placed_comments.rows[&0][0];
                assert_eq!((placed.comment.id, placed.comment.first), (id, first));
            });
        }
    }
}
