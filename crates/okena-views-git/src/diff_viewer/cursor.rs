//! Which side has the keyboard, where the cursor is, and stepping through
//! changes.
//!
//! Rows are those of the effective layout: display items in unified view,
//! paired lines in split view.

use super::DiffViewer;
use super::types::{DiffViewMode, DisplayItem, SideBySideLine};
use crate::review_store::CommentSide;
use gpui::*;
use okena_files::file_tree::{FileTreeNavigationDirection, FileTreeRow};
use okena_git::DiffLineType;
use std::ops::Range;

/// Rows kept visible above a change that was jumped to.
const LEAD_ROWS: usize = 4;

/// The side the arrow keys act on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Pane {
    Tree,
    Diff,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RowKind {
    Context,
    Changed,
    /// A hunk header.
    Header,
    /// A row that stands for hidden lines.
    Expander,
}

/// Where the cursor goes once the file being loaded is on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Jump {
    FirstChange,
    LastChange,
    /// A line, revealed first when it is hidden.
    Line(CommentSide, usize),
    /// The same file again: stay where the reader was.
    Stay {
        cursor: Place,
        top: Place,
        on_change: bool,
    },
}

/// A row that can be found again after the rows were rebuilt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Place {
    row: usize,
    old: Option<usize>,
    new: Option<usize>,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct DiffCursor {
    pub row: usize,
    /// Other end of a line selection made with the keyboard.
    pub anchor: Option<usize>,
    /// The cursor landed on a change as a whole rather than on one line.
    pub on_change: bool,
}

impl DiffCursor {
    fn at(row: usize) -> Self {
        Self {
            row,
            ..Self::default()
        }
    }

    /// Rows selected with the keyboard.
    pub fn selected_rows(&self) -> Option<Range<usize>> {
        let anchor = self.anchor?;
        Some(anchor.min(self.row)..anchor.max(self.row) + 1)
    }
}

/// Runs of changed rows, in order.
pub(super) fn change_ranges(kinds: impl Iterator<Item = RowKind>) -> Vec<Range<usize>> {
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for (row, kind) in kinds.enumerate() {
        if kind != RowKind::Changed {
            continue;
        }
        match ranges.last_mut() {
            Some(range) if range.end == row => range.end = row + 1,
            _ => ranges.push(row..row + 1),
        }
    }
    ranges
}

/// The change to go to from `row`. Backwards from inside a change goes to its
/// own start first.
pub(super) fn adjacent_change(
    changes: &[Range<usize>],
    row: usize,
    forward: bool,
) -> Option<&Range<usize>> {
    if forward {
        changes.iter().find(|change| change.start > row)
    } else {
        changes.iter().rev().find(|change| change.start < row)
    }
}

/// The row `steps` away from `row`, never resting on a hunk header.
fn step_row(kinds: &[RowKind], row: usize, steps: isize) -> usize {
    let mut target = row
        .saturating_add_signed(steps)
        .min(kinds.len().saturating_sub(1));
    let forward = steps >= 0;
    while kinds.get(target) == Some(&RowKind::Header) {
        let next = if forward {
            target + 1
        } else {
            target.wrapping_sub(1)
        };
        if next >= kinds.len() {
            return row;
        }
        target = next;
    }
    target
}

fn item_kind(item: &DisplayItem) -> RowKind {
    match item {
        DisplayItem::Expander(_) => RowKind::Expander,
        DisplayItem::Line(line) => match line.line_type {
            DiffLineType::Header => RowKind::Header,
            DiffLineType::Context => RowKind::Context,
            DiffLineType::Added | DiffLineType::Removed => RowKind::Changed,
        },
    }
}

fn pair_kind(line: &SideBySideLine) -> RowKind {
    if line.expander.is_some() {
        return RowKind::Expander;
    }
    if line.is_header {
        return RowKind::Header;
    }
    let changed = [&line.left, &line.right]
        .into_iter()
        .flatten()
        .any(|side| side.line_type != DiffLineType::Context);
    if changed {
        RowKind::Changed
    } else {
        RowKind::Context
    }
}

impl DiffViewer {
    // ── Rows ────────────────────────────────────────────────────────────────

    pub(super) fn row_kinds(&self) -> Vec<RowKind> {
        match self.effective_view_mode() {
            DiffViewMode::Unified => self
                .current_file
                .iter()
                .flat_map(|file| &file.items)
                .map(item_kind)
                .collect(),
            DiffViewMode::SideBySide => self.side_by_side_lines.iter().map(pair_kind).collect(),
        }
    }

    /// Line numbers of `row` as (old, new).
    pub(super) fn row_lines(&self, row: usize) -> (Option<usize>, Option<usize>) {
        match self.effective_view_mode() {
            DiffViewMode::Unified => {
                match self.current_file.as_ref().and_then(|f| f.items.get(row)) {
                    Some(DisplayItem::Line(line)) => (line.old_line_num, line.new_line_num),
                    _ => (None, None),
                }
            }
            DiffViewMode::SideBySide => match self.side_by_side_lines.get(row) {
                Some(line) => (
                    line.left.as_ref().map(|side| side.line_num),
                    line.right.as_ref().map(|side| side.line_num),
                ),
                None => (None, None),
            },
        }
    }

    pub(super) fn row_of_line(&self, side: CommentSide, line: usize) -> Option<usize> {
        (0..self.row_count()).find(|row| {
            let (old, new) = self.row_lines(*row);
            line_on(side, old, new) == Some(line)
        })
    }

    /// The expander hiding `line`, by row.
    pub(super) fn expander_of_line(&self, side: CommentSide, line: usize) -> Option<usize> {
        let hides = |expander: &super::types::ExpanderRow| {
            let (first, last) = match side {
                CommentSide::Old => expander.old_range,
                CommentSide::New => expander.new_range,
            };
            (first..=last).contains(&line)
        };
        match self.effective_view_mode() {
            DiffViewMode::Unified => self.current_file.as_ref()?.items.iter().position(
                |item| matches!(item, DisplayItem::Expander(expander) if hides(expander)),
            ),
            DiffViewMode::SideBySide => self
                .side_by_side_lines
                .iter()
                .position(|line| line.expander.as_ref().is_some_and(hides)),
        }
    }

    /// Recompute everything derived from the rows. Call after they change.
    pub(super) fn rows_changed(&mut self, cx: &mut App) {
        self.changes = change_ranges(self.row_kinds().into_iter());
        self.cursor.row = self.cursor.row.min(self.row_count().saturating_sub(1));
        self.place_comments(cx);
    }

    // ── Placing the cursor ──────────────────────────────────────────────────

    fn place_of(&self, row: usize) -> Place {
        let (old, new) = self.row_lines(row);
        Place { row, old, new }
    }

    fn row_at(&self, place: Place) -> usize {
        place
            .new
            .and_then(|line| self.row_of_line(CommentSide::New, line))
            .or_else(|| {
                place
                    .old
                    .and_then(|line| self.row_of_line(CommentSide::Old, line))
            })
            .unwrap_or(place.row)
            .min(self.row_count().saturating_sub(1))
    }

    /// Where the cursor is, for [`Self::return_to`] once rows were inserted.
    pub(super) fn place_in_rows(&self) -> Place {
        self.place_of(self.cursor.row)
    }

    /// Put the cursor back on its line without scrolling.
    pub(super) fn return_to(&mut self, place: Place) {
        self.cursor = DiffCursor::at(self.row_at(place));
    }

    /// The position to return to when the rows of this file are rebuilt.
    pub(super) fn stay_here(&self) -> Jump {
        Jump::Stay {
            cursor: self.place_of(self.cursor.row),
            top: self.place_of(self.top_row()),
            on_change: self.cursor.on_change,
        }
    }

    /// Put the cursor where `jump` says, now that the rows are there.
    pub(super) fn apply_jump(&mut self, jump: Jump, cx: &mut Context<Self>) {
        self.cursor.anchor = None;
        match jump {
            Jump::FirstChange => {
                let first = self.changes.first().cloned();
                self.cursor_on_change(first);
                let row = self.cursor.row;
                // Start at the top of the file while that shows the change.
                let top = if row + LEAD_ROWS < self.visible_rows() {
                    0
                } else {
                    row.saturating_sub(LEAD_ROWS)
                };
                self.scroll_to_row(top, ScrollStrategy::Top);
            }
            Jump::LastChange => {
                let last = self.changes.last().cloned();
                self.cursor_on_change(last);
                self.scroll_to_row(
                    self.cursor.row.saturating_sub(LEAD_ROWS),
                    ScrollStrategy::Top,
                );
            }
            Jump::Line(side, line) => {
                if self.row_of_line(side, line).is_none()
                    && let Some(row) = self.expander_of_line(side, line)
                {
                    self.expand_row(row, cx);
                }
                if let Some(row) = self.row_of_line(side, line) {
                    self.cursor = DiffCursor::at(row);
                    let lead = self.visible_rows() / 3;
                    self.scroll_to_row(row.saturating_sub(lead), ScrollStrategy::Top);
                }
            }
            Jump::Stay {
                cursor,
                top,
                on_change,
            } => {
                let row = self.row_at(cursor);
                self.cursor = DiffCursor {
                    row,
                    anchor: None,
                    on_change: on_change && self.changes.iter().any(|change| change.start == row),
                };
                self.scroll_to_row(self.row_at(top), ScrollStrategy::Top);
            }
        }
        cx.notify();
    }

    fn cursor_on_change(&mut self, change: Option<Range<usize>>) {
        self.cursor = match change {
            Some(change) => DiffCursor {
                row: change.start,
                anchor: None,
                on_change: true,
            },
            None => DiffCursor::at(0),
        };
    }

    /// 0-based index of the change under the cursor.
    pub(super) fn current_change(&self) -> Option<usize> {
        let row = self.cursor.row;
        self.changes.iter().position(|change| change.contains(&row))
    }

    pub(super) fn step_change(&mut self, forward: bool, cx: &mut Context<Self>) {
        // A file still loading decides its own first change; do not skip it.
        if self.pending_jump.is_some() {
            return;
        }
        self.pane = Pane::Diff;
        if let Some(change) = adjacent_change(&self.changes, self.cursor.row, forward).cloned() {
            let row = change.start;
            self.cursor_on_change(Some(change));
            self.clear_text_selection();
            self.reveal_change(row);
            cx.notify();
            return;
        }
        let direction = if forward {
            FileTreeNavigationDirection::Next
        } else {
            FileTreeNavigationDirection::Previous
        };
        match self.adjacent_file_index(direction) {
            Some(index) => {
                let jump = if forward {
                    Jump::FirstChange
                } else {
                    Jump::LastChange
                };
                self.open_file(index, jump, cx);
            }
            None => self.set_notice(
                if forward {
                    "This is the last change"
                } else {
                    "This is the first change"
                },
                cx,
            ),
        }
    }

    // ── Moving ──────────────────────────────────────────────────────────────

    pub(super) fn set_pane(&mut self, pane: Pane, cx: &mut Context<Self>) {
        self.pane = pane;
        if pane == Pane::Diff {
            self.tree_folder = None;
        }
        cx.notify();
    }

    pub(super) fn toggle_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.pane {
            // The search results stand in for the tree.
            Pane::Diff if self.search_all.is_some() => self.open_search_all(window, cx),
            Pane::Tree => self.set_pane(Pane::Diff, cx),
            Pane::Diff => {
                self.sidebar_visible = true;
                self.set_pane(Pane::Tree, cx);
            }
        }
    }

    /// Up and down, by row of the active side.
    pub(super) fn move_cursor(&mut self, steps: isize, cx: &mut Context<Self>) {
        match self.pane {
            Pane::Tree => self.move_in_tree(steps, cx),
            Pane::Diff => self.move_to_row(steps, cx),
        }
    }

    fn move_to_row(&mut self, steps: isize, cx: &mut Context<Self>) {
        let kinds = self.row_kinds();
        if kinds.is_empty() {
            return;
        }
        let row = step_row(&kinds, self.cursor.row, steps);
        self.cursor.row = row;
        self.cursor.on_change = false;
        self.clear_text_selection();
        self.reveal_row(row);
        cx.notify();
    }

    pub(super) fn move_half_page(&mut self, forward: bool, cx: &mut Context<Self>) {
        let half = match self.pane {
            Pane::Tree => 10,
            Pane::Diff => (self.visible_rows() / 2).max(1),
        };
        let steps = isize::try_from(half).unwrap_or(1);
        self.move_cursor(if forward { steps } else { -steps }, cx);
    }

    pub(super) fn move_to_edge(&mut self, end: bool, cx: &mut Context<Self>) {
        let rows = match self.pane {
            Pane::Tree => self.file_tree_rows(false).len(),
            Pane::Diff => self.row_count(),
        };
        let steps = isize::try_from(rows).unwrap_or(isize::MAX);
        self.move_cursor(if end { steps } else { -steps }, cx);
        if !end && self.pane == Pane::Diff {
            self.scroll_to_row(0, ScrollStrategy::Top);
        }
    }

    pub(super) fn move_sideways(&mut self, right: bool, cx: &mut Context<Self>) {
        match self.pane {
            Pane::Tree => self.fold_in_tree(right, cx),
            Pane::Diff => {
                let step = if right { 40.0 } else { -40.0 };
                self.scroll_x = (self.scroll_x + step).clamp(0.0, self.max_scroll_x());
                cx.notify();
            }
        }
    }

    /// Enter: open what the cursor is on.
    pub(super) fn activate(&mut self, cx: &mut Context<Self>) {
        match (self.pane, self.tree_folder.clone()) {
            (Pane::Tree, Some(folder)) => self.toggle_folder(&folder, cx),
            (Pane::Tree, None) => self.set_pane(Pane::Diff, cx),
            (Pane::Diff, _) => {
                let row = self.cursor.row;
                if self.row_kinds().get(row) == Some(&RowKind::Expander) {
                    self.expand_row(row, cx);
                }
            }
        }
    }

    pub(super) fn toggle_line_selection(&mut self, cx: &mut Context<Self>) {
        if self.row_count() == 0 {
            return;
        }
        self.pane = Pane::Diff;
        self.cursor.anchor = match self.cursor.anchor {
            Some(_) => None,
            None => Some(self.cursor.row),
        };
        self.cursor.on_change = false;
        self.clear_text_selection();
        cx.notify();
    }

    /// A click in the diff puts the cursor on that line.
    pub(super) fn click_row(&mut self, row: usize, cx: &mut Context<Self>) {
        self.set_pane(Pane::Diff, cx);
        self.cursor = DiffCursor::at(row);
    }

    pub(super) fn clear_text_selection(&mut self) {
        self.selection.clear();
        self.selection_side = None;
    }

    pub(super) fn expand_row(&mut self, row: usize, cx: &mut Context<Self>) {
        // In split view the expander sits at another index of the unified items.
        let expander = match self.effective_view_mode() {
            DiffViewMode::Unified => {
                match self.current_file.as_ref().and_then(|f| f.items.get(row)) {
                    Some(DisplayItem::Expander(expander)) => Some(expander.clone()),
                    _ => None,
                }
            }
            DiffViewMode::SideBySide => self
                .side_by_side_lines
                .get(row)
                .and_then(|line| line.expander.clone()),
        };
        if let Some(expander) = expander {
            self.expand_context_by_range(expander.old_range, expander.new_range, cx);
        }
    }

    // ── Tree ────────────────────────────────────────────────────────────────

    /// The visible tree row the cursor is on. A file inside a closed folder is
    /// represented by that folder.
    pub(super) fn tree_cursor_row(&self, rows: &[FileTreeRow<usize>]) -> Option<usize> {
        if let Some(folder) = &self.tree_folder {
            return rows
                .iter()
                .position(|row| matches!(row, FileTreeRow::Folder { path, .. } if path == folder));
        }
        let selected = self.selected_file_index;
        rows.iter()
            .position(|row| matches!(row, FileTreeRow::File { item, .. } if *item == selected))
            .or_else(|| {
                let file = &self.file_stats.get(selected)?.path;
                rows.iter().rposition(
                    |row| matches!(row, FileTreeRow::Folder { path, .. } if is_inside(file, path)),
                )
            })
    }

    fn move_in_tree(&mut self, steps: isize, cx: &mut Context<Self>) {
        let rows = self.file_tree_rows(false);
        if rows.is_empty() {
            return;
        }
        let target = match self.tree_cursor_row(&rows) {
            Some(row) => row.saturating_add_signed(steps).min(rows.len() - 1),
            None => 0,
        };
        self.go_to_tree_row(&rows, target, cx);
    }

    fn go_to_tree_row(
        &mut self,
        rows: &[FileTreeRow<usize>],
        target: usize,
        cx: &mut Context<Self>,
    ) {
        match rows.get(target) {
            Some(FileTreeRow::Folder { path, .. }) => self.tree_folder = Some(path.clone()),
            Some(FileTreeRow::File { item, .. }) => self.select_file(*item, cx),
            _ => return,
        }
        self.tree_scroll_handle.scroll_to_item(target);
        cx.notify();
    }

    /// Left closes the folder under the cursor, or goes to the parent folder.
    /// Right opens it, or goes to its first entry.
    fn fold_in_tree(&mut self, open: bool, cx: &mut Context<Self>) {
        let rows = self.file_tree_rows(false);
        let Some(current) = self.tree_cursor_row(&rows) else {
            return;
        };
        match &rows[current] {
            FileTreeRow::Folder {
                path, is_expanded, ..
            } if *is_expanded != open => {
                self.tree_folder = Some(path.clone());
                self.toggle_folder(path, cx);
            }
            FileTreeRow::Folder { .. } if open => self.go_to_tree_row(&rows, current + 1, cx),
            row if !open => {
                let depth = tree_depth(row);
                let parent = rows[..current]
                    .iter()
                    .rposition(|row| tree_depth(row) < depth);
                if let Some(parent) = parent {
                    self.go_to_tree_row(&rows, parent, cx);
                }
            }
            _ => {}
        }
    }

    pub(super) fn reveal_tree_cursor(&self) {
        let rows = self.file_tree_rows(false);
        if let Some(row) = self.tree_cursor_row(&rows) {
            self.tree_scroll_handle.scroll_to_item(row);
        }
    }

    // ── Scrolling ───────────────────────────────────────────────────────────

    /// Rows that fit in the diff pane.
    pub(super) fn visible_rows(&self) -> usize {
        let height = if self.uses_variable_list() {
            f32::from(self.wrapped_list.viewport_bounds().size.height)
        } else {
            self.scroll_handle
                .0
                .borrow()
                .last_item_size
                .map_or(0.0, |size| f32::from(size.item.height))
        };
        // Before the first layout, assume a small pane.
        if height <= 0.0 {
            return 20;
        }
        (height / self.line_height()).floor().max(1.0) as usize
    }

    /// First row on screen.
    pub(super) fn top_row(&self) -> usize {
        if self.uses_variable_list() {
            return self.wrapped_list.logical_scroll_top().item_ix;
        }
        let state = self.scroll_handle.0.borrow();
        // A scroll asked for since the last frame has not moved the list yet.
        if let Some(target) = &state.deferred_scroll_to_item
            && matches!(target.strategy, ScrollStrategy::Top)
        {
            return target.item_index;
        }
        let offset = f32::from(state.base_handle.offset().y);
        super::nav::first_visible_row(offset, self.line_height())
    }

    pub(super) fn scroll_to_row(&self, row: usize, strategy: ScrollStrategy) {
        if self.uses_variable_list() {
            // The list may not have been rebuilt for these rows yet.
            if self.wrapped_list.item_count() != self.row_count() {
                self.wrapped_list.reset(self.row_count());
            }
            if matches!(strategy, ScrollStrategy::Top) {
                self.wrapped_list.scroll_to(super::nav::row_top(row));
            } else {
                self.wrapped_list.scroll_to_reveal_item(row);
            }
        } else {
            self.scroll_handle.scroll_to_item_strict(row, strategy);
        }
    }

    pub(super) fn uses_variable_list(&self) -> bool {
        self.variable_rows
    }

    /// Switch between the lists for equal and for varying row heights when
    /// comments or line wrapping call for the other one, keeping the top row.
    pub(super) fn sync_list_kind(&mut self) {
        let wanted = self.wrap_lines || !self.placed_comments.is_empty();
        if wanted == self.variable_rows {
            return;
        }
        let top = self.top_row();
        self.variable_rows = wanted;
        self.scrollbar_drag = None;
        if wanted {
            self.reset_wrapped_list(self.row_count(), super::nav::row_top(top));
        } else {
            self.scroll_to_row(top, ScrollStrategy::Top);
        }
    }

    /// Scroll as little as needed to show `row`.
    fn reveal_row(&self, row: usize) {
        let top = self.top_row();
        // A header above the first line cannot take the cursor; show it anyway.
        if row <= top && row <= 2 {
            self.scroll_to_row(0, ScrollStrategy::Top);
        } else {
            self.scroll_to_row(row, ScrollStrategy::Nearest);
        }
    }

    /// Show the change starting at `row` with some context above it. Stays put
    /// when it is already comfortably on screen.
    pub(super) fn reveal_change(&self, row: usize) {
        let top = self.top_row();
        let comfortable = top..(top + self.visible_rows() * 2 / 3);
        if !comfortable.contains(&row) || row < top + 1 {
            self.scroll_to_row(row.saturating_sub(LEAD_ROWS), ScrollStrategy::Top);
        }
    }
}

pub(super) fn line_on(side: CommentSide, old: Option<usize>, new: Option<usize>) -> Option<usize> {
    match side {
        CommentSide::Old => old,
        CommentSide::New => new,
    }
}

/// Whether `file` lies somewhere below `folder`.
pub(super) fn is_inside(file: &str, folder: &str) -> bool {
    file.strip_prefix(folder)
        .is_some_and(|rest| rest.starts_with(['/', '\\']))
}

fn tree_depth(row: &FileTreeRow<usize>) -> usize {
    match row {
        FileTreeRow::Folder { depth, .. }
        | FileTreeRow::File { depth, .. }
        | FileTreeRow::Loading { depth } => *depth,
    }
}

#[cfg(test)]
mod tests {
    use super::{DiffCursor, RowKind, adjacent_change, change_ranges, is_inside, step_row};
    use RowKind::{Changed as C, Context as X, Expander as E, Header as H};

    #[test]
    fn a_change_is_a_run_of_changed_rows() {
        let kinds = [H, X, C, C, X, C, E, H, C];
        assert_eq!(change_ranges(kinds.into_iter()), [2..4, 5..6, 8..9]);
        assert!(change_ranges([H, X].into_iter()).is_empty());
    }

    #[test]
    fn stepping_goes_to_the_start_of_the_next_or_own_change() {
        let changes = [2..4, 5..6, 8..9];
        let start = |row, forward| adjacent_change(&changes, row, forward).map(|c| c.start);
        assert_eq!(start(0, true), Some(2));
        assert_eq!(start(2, true), Some(5));
        assert_eq!(start(8, true), None);
        assert_eq!(
            start(3, false),
            Some(2),
            "back to the start of its own change"
        );
        assert_eq!(start(5, false), Some(2));
        assert_eq!(start(2, false), None);
    }

    #[test]
    fn the_cursor_never_rests_on_a_header() {
        let kinds = [H, X, C, H, X];
        assert_eq!(step_row(&kinds, 2, 1), 4);
        assert_eq!(step_row(&kinds, 4, -1), 2);
        assert_eq!(step_row(&kinds, 1, -1), 1, "nothing above the first line");
        assert_eq!(step_row(&kinds, 1, -100), 1);
        assert_eq!(step_row(&kinds, 1, 100), 4);
        assert_eq!(step_row(&[X, H], 0, 1), 0, "nothing below either");
    }

    #[test]
    fn selected_rows_cover_both_ends_in_either_direction() {
        let mut cursor = DiffCursor::at(5);
        assert_eq!(cursor.selected_rows(), None);
        cursor.anchor = Some(3);
        assert_eq!(cursor.selected_rows(), Some(3..6));
        cursor.anchor = Some(7);
        assert_eq!(cursor.selected_rows(), Some(5..8));
    }

    #[test]
    fn a_folder_holds_only_its_own_files() {
        assert!(is_inside("src/api/a.rs", "src/api"));
        assert!(is_inside("src/api/a.rs", "src"));
        assert!(!is_inside("src/api_v2/a.rs", "src/api"));
        assert!(!is_inside("src/api", "src/api"));
    }
}
