//! Navigation actions for the diff viewer: file/commit/folder selection,
//! view-mode toggles, detach handling, close.

use super::DiffViewer;
use super::DiffViewerEvent;
use super::cursor::{DiffCursor, Jump};
use super::side_by_side;
use crate::settings::{git_settings, set_git_settings};

use okena_core::types::DiffViewMode;
use okena_files::file_tree::{
    FileTreeNavigationDirection, FileTreeRow, adjacent_file_tree_item, indexed_file_tree_rows,
};
use okena_git::DiffMode;

use gpui::*;

const REVISION_PAGE_SIZE: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RevisionTarget {
    Uncommitted,
    Commit(usize),
}

pub(super) fn history_starts_at_head(commits: &[okena_git::CommitLogEntry]) -> bool {
    commits.first().is_some_and(|commit| {
        commit
            .refs
            .iter()
            .any(|reference| reference == "HEAD" || reference.starts_with("HEAD -> "))
    })
}

fn newer_revision_target(
    is_uncommitted: bool,
    commit_index: usize,
    history_includes_uncommitted: bool,
) -> Option<RevisionTarget> {
    if is_uncommitted {
        None
    } else if commit_index > 0 {
        Some(RevisionTarget::Commit(commit_index - 1))
    } else if history_includes_uncommitted {
        Some(RevisionTarget::Uncommitted)
    } else {
        None
    }
}

fn older_revision_target(
    is_uncommitted: bool,
    commit_index: usize,
    commit_count: usize,
    history_includes_uncommitted: bool,
) -> Option<RevisionTarget> {
    if is_uncommitted {
        (history_includes_uncommitted && commit_count > 0).then_some(RevisionTarget::Commit(0))
    } else if commit_index + 1 < commit_count {
        Some(RevisionTarget::Commit(commit_index + 1))
    } else {
        None
    }
}

impl DiffViewer {
    pub(super) fn open_current_file(&self, cx: &mut Context<Self>) {
        let Some(file) = self.files.get(self.selected_file_index) else {
            return;
        };
        if let Some(target) = Self::file_target(file, &self.diff_mode) {
            cx.emit(super::DiffViewerEvent::OpenFile(target));
        }
    }

    pub(super) fn file_target(
        file: &okena_git::DiffFileEntry,
        mode: &okena_git::DiffMode,
    ) -> Option<okena_files::file_viewer::FileTarget> {
        use okena_files::file_viewer::{FilePosition, FileSource, FileTarget};

        let (relative_path, source) = if let Some(path) = &file.new_path {
            let source = match mode {
                okena_git::DiffMode::WorkingTree => FileSource::WorkingTree,
                okena_git::DiffMode::Staged => FileSource::Index,
                okena_git::DiffMode::Commit(revision) => FileSource::GitRevision(revision.clone()),
                okena_git::DiffMode::BranchCompare { head, .. } => {
                    FileSource::GitRevision(head.clone())
                }
            };
            (path.clone(), source)
        } else {
            let path = file.old_path.clone()?;
            let source = match mode {
                okena_git::DiffMode::WorkingTree => FileSource::Index,
                okena_git::DiffMode::Staged => FileSource::GitRevision("HEAD".to_string()),
                okena_git::DiffMode::Commit(revision) => {
                    FileSource::GitRevision(format!("{revision}^"))
                }
                okena_git::DiffMode::BranchCompare { base, head } => FileSource::BranchMergeBase {
                    base: base.clone(),
                    head: head.clone(),
                },
            };
            (path, source)
        };

        Some(FileTarget {
            relative_path,
            source,
            position: FilePosition::default(),
        })
    }

    pub(super) fn file_tree_rows(&self, include_collapsed: bool) -> Vec<FileTreeRow<usize>> {
        indexed_file_tree_rows(&self.file_tree, &self.expanded_folders, include_collapsed)
    }

    pub(super) fn toggle_folder(&mut self, path: &str, cx: &mut Context<Self>) {
        if self.expanded_folders.contains(path) {
            self.expanded_folders.remove(path);
        } else {
            self.expanded_folders.insert(path.to_string());
        }
        cx.notify();
    }

    pub(super) fn toggle_mode(&mut self, cx: &mut Context<Self>) {
        if !self.is_uncommitted() {
            return;
        }
        let new_mode = self.diff_mode.toggle();
        self.load_diff_async(new_mode, self.open_path(), cx);
    }

    pub(super) fn toggle_view_mode(&mut self, cx: &mut Context<Self>) {
        let place = self.stay_here();
        let shown_mode = self.effective_view_mode();
        self.view_mode = self.view_mode.toggle();
        self.clear_text_selection();
        self.update_side_by_side_cache();
        if self.effective_view_mode() != shown_mode {
            // Rows differ between layouts, so measured heights are stale even when the count matches.
            self.wrapped_list.reset(self.row_count());
            self.rows_changed(cx);
            self.apply_jump(place, cx);
        }
        // Persist through ExtensionSettingsStore
        let mut gs = git_settings(cx);
        gs.diff_view_mode = self.view_mode;
        set_git_settings(&gs, cx);
        cx.notify();
    }

    pub(super) fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sidebar_visible = !self.sidebar_visible;
        cx.notify();
    }

    pub(super) fn toggle_line_wrap(&mut self, cx: &mut Context<Self>) {
        self.wrap_lines = !self.wrap_lines;
        let was_variable = self.uses_variable_list();
        self.sync_list_kind();
        if was_variable && self.uses_variable_list() {
            // Comments keep the list, but its rows get another height.
            self.wrapped_list.remeasure();
        }
        self.scroll_x = 0.0;
        self.scrollbar_drag = None;
        self.h_scrollbar_drag = None;

        let mut gs = git_settings(cx);
        gs.diff_wrap_lines = self.wrap_lines;
        set_git_settings(&gs, cx);
        cx.notify();
    }

    /// Rows of the current file in the effective layout.
    pub(super) fn row_count(&self) -> usize {
        match self.effective_view_mode() {
            DiffViewMode::Unified => self
                .current_file
                .as_ref()
                .map_or(0, |file| file.items.len()),
            DiffViewMode::SideBySide => self.side_by_side_lines.len(),
        }
    }

    /// Rebuilds the wrapped list for `count` rows, scrolled to `top` (clamped to the last row).
    pub(super) fn reset_wrapped_list(&self, count: usize, top: ListOffset) {
        self.wrapped_list.reset(count);
        let last = count.saturating_sub(1);
        self.wrapped_list.scroll_to(if top.item_ix > last {
            row_top(last)
        } else {
            top
        });
    }

    pub(super) fn toggle_ignore_whitespace(&mut self, cx: &mut Context<Self>) {
        self.ignore_whitespace = !self.ignore_whitespace;
        let mode = self.diff_mode.clone();
        self.load_diff_async(mode, self.open_path(), cx);
        // Persist through ExtensionSettingsStore
        let mut gs = git_settings(cx);
        gs.diff_ignore_whitespace = self.ignore_whitespace;
        set_git_settings(&gs, cx);
    }

    pub(super) fn update_side_by_side_cache(&mut self) {
        if self.view_mode == DiffViewMode::SideBySide {
            if let Some(file) = &self.current_file {
                self.side_by_side_lines = side_by_side::to_side_by_side(&file.items);
            } else {
                self.side_by_side_lines.clear();
            }
        } else {
            self.side_by_side_lines.clear();
        }
    }

    /// Path of the open file, to select it again in another listing.
    pub(super) fn open_path(&self) -> Option<String> {
        self.file_stats
            .get(self.selected_file_index)
            .map(|file| file.path.clone())
    }

    /// Put the tree cursor on a file, opening it unless it already is.
    pub(super) fn select_file(&mut self, index: usize, cx: &mut Context<Self>) {
        self.tree_folder = None;
        if index == self.selected_file_index && self.current_file.is_some() {
            cx.notify();
            return;
        }
        self.open_file(index, Jump::FirstChange, cx);
    }

    /// Open a file with the cursor where `jump` says.
    pub(super) fn open_file(&mut self, index: usize, jump: Jump, cx: &mut Context<Self>) {
        if index >= self.file_stats.len() {
            return;
        }
        self.tree_folder = None;
        if index == self.selected_file_index
            && self.current_file.is_some()
            && self.pending_jump.is_none()
        {
            self.clear_text_selection();
            self.apply_jump(jump, cx);
            return;
        }
        self.save_comment(cx);
        self.expand_ancestors(index);
        self.selected_file_index = index;
        self.clear_text_selection();
        self.scroll_x = 0.0;
        self.current_file = None;
        self.side_by_side_lines.clear();
        self.cursor = DiffCursor::default();
        self.is_file_outdated = false;
        self.rows_changed(cx);
        self.pending_jump = Some(jump);

        self.process_current_file_async(cx);
        self.reveal_tree_cursor();
        cx.notify();
    }

    /// Open every folder above a file.
    pub(super) fn expand_ancestors(&mut self, index: usize) {
        let Some(file) = self.file_stats.get(index) else {
            return;
        };
        let mut ancestor = String::new();
        let mut components = file.path.split(['/', '\\']).peekable();
        while let Some(component) = components.next() {
            if components.peek().is_none() {
                break;
            }
            if !ancestor.is_empty() {
                ancestor.push('/');
            }
            ancestor.push_str(component);
            self.expanded_folders.insert(ancestor.clone());
        }
    }

    fn navigate_file_tree(
        &mut self,
        direction: FileTreeNavigationDirection,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = self.adjacent_file_index(direction) {
            self.select_file(index, cx);
        }
    }

    pub(super) fn adjacent_file_index(
        &self,
        direction: FileTreeNavigationDirection,
    ) -> Option<usize> {
        let all = self.file_tree_rows(true);
        adjacent_file_tree_item(&all, &all, Some(&self.selected_file_index), direction)
    }

    pub(super) fn file_navigation_position(&self) -> Option<(usize, usize)> {
        let files = self.files_in_tree_order();
        let position = files
            .iter()
            .position(|index| *index == self.selected_file_index)?;
        Some((position + 1, files.len()))
    }

    pub(super) fn prev_file(&mut self, cx: &mut Context<Self>) {
        self.navigate_file_tree(FileTreeNavigationDirection::Previous, cx);
    }

    pub(super) fn next_file(&mut self, cx: &mut Context<Self>) {
        self.navigate_file_tree(FileTreeNavigationDirection::Next, cx);
    }

    /// Close the diff, keeping a comment that is being written.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.save_comment(cx);
        cx.emit(DiffViewerEvent::Close);
    }

    pub(super) fn back(&mut self, cx: &mut Context<Self>) {
        self.save_comment(cx);
        cx.emit(DiffViewerEvent::Back);
    }

    pub(super) fn back_or_close(&mut self, cx: &mut Context<Self>) {
        if self.can_go_back {
            self.back(cx);
        } else {
            self.close(cx);
        }
    }

    /// Mark the viewer as hosted inside a detached window.
    pub fn set_detached(&mut self, detached: bool, cx: &mut Context<Self>) {
        if self.is_detached != detached {
            self.is_detached = detached;
            cx.notify();
        }
    }

    /// Whether this viewer is hosted in a detached window.
    pub fn is_detached(&self) -> bool {
        self.is_detached
    }

    /// Request to detach the viewer into a separate OS window.
    pub(super) fn request_detach(&self, cx: &mut Context<Self>) {
        cx.emit(DiffViewerEvent::Detach);
    }

    /// Whether this is a diff against a base branch.
    pub fn is_against_base(&self) -> bool {
        matches!(self.diff_mode, DiffMode::BranchCompare { .. })
    }

    /// Whether this diff shows changes not committed yet.
    pub fn is_uncommitted(&self) -> bool {
        matches!(self.diff_mode, DiffMode::WorkingTree | DiffMode::Staged)
    }

    pub(super) fn shows_revision_bar(&self) -> bool {
        self.is_uncommitted() || matches!(self.diff_mode, DiffMode::Commit(_))
    }

    pub(super) fn can_navigate_newer(&self) -> bool {
        newer_revision_target(
            self.is_uncommitted(),
            self.commit_index,
            self.history_includes_uncommitted,
        )
        .is_some()
    }

    pub(super) fn can_navigate_older(&self) -> bool {
        older_revision_target(
            self.is_uncommitted(),
            self.commit_index,
            self.commits.len(),
            self.history_includes_uncommitted,
        )
        .is_some()
    }

    pub(super) fn navigate_newer(&mut self, cx: &mut Context<Self>) {
        let Some(target) = newer_revision_target(
            self.is_uncommitted(),
            self.commit_index,
            self.history_includes_uncommitted,
        ) else {
            return;
        };
        self.navigate_to_revision(target, cx);
    }

    pub(super) fn navigate_older(&mut self, cx: &mut Context<Self>) {
        let Some(target) = older_revision_target(
            self.is_uncommitted(),
            self.commit_index,
            self.commits.len(),
            self.history_includes_uncommitted,
        ) else {
            return;
        };
        self.navigate_to_revision(target, cx);
    }

    fn navigate_to_revision(&mut self, target: RevisionTarget, cx: &mut Context<Self>) {
        match target {
            RevisionTarget::Uncommitted => {
                self.commit_message = None;
                self.load_diff_async(self.uncommitted_mode.clone(), None, cx);
            }
            RevisionTarget::Commit(index) => {
                if self.is_uncommitted() {
                    self.uncommitted_mode = self.diff_mode.clone();
                }
                self.commit_index = index;
                self.navigate_to_current_commit(cx);
            }
        }
    }

    fn navigate_to_current_commit(&mut self, cx: &mut Context<Self>) {
        let commit = &self.commits[self.commit_index];
        self.commit_message = Some(commit.message.clone());
        let mode = DiffMode::Commit(commit.hash.clone());
        self.load_diff_async(mode, None, cx);
    }

    pub(super) fn load_commit_history_async(&mut self, cx: &mut Context<Self>) {
        if self.commit_history_loading || !self.commits.is_empty() {
            return;
        }

        self.commit_history_loading = true;
        cx.notify();

        let provider = self.provider.clone();
        cx.spawn(async move |this, cx| {
            let result =
                smol::unblock(move || provider.get_commit_graph(REVISION_PAGE_SIZE, None)).await;

            let _ = this.update(cx, |this, cx| {
                this.commit_history_loading = false;
                if let Ok(commits) = result {
                    this.commits = commits;
                    this.commit_index = 0;
                    this.history_includes_uncommitted = true;
                }
                cx.notify();
            });
        })
        .detach();
    }
}

pub(super) fn row_top(item_ix: usize) -> ListOffset {
    ListOffset {
        item_ix,
        offset_in_item: px(0.0),
    }
}

/// Row at the top of a uniform-height list scrolled to `offset_y` (zero or negative).
pub(super) fn first_visible_row(offset_y: f32, row_height: f32) -> usize {
    if row_height <= 0.0 {
        return 0;
    }
    (-offset_y / row_height).max(0.0) as usize
}

#[cfg(test)]
mod tests {
    use super::{
        RevisionTarget, first_visible_row, history_starts_at_head, newer_revision_target,
        older_revision_target,
    };
    use okena_git::CommitLogEntry;

    fn commit(reference: &str) -> CommitLogEntry {
        CommitLogEntry {
            hash: "abcdef0".to_string(),
            parents: Vec::new(),
            message: "Message".to_string(),
            author: "Author".to_string(),
            timestamp: 0,
            refs: vec![reference.to_string()],
        }
    }

    #[test]
    fn detects_only_histories_rooted_at_head() {
        assert!(history_starts_at_head(&[commit("HEAD -> main")]));
        assert!(history_starts_at_head(&[commit("HEAD")]));
        assert!(!history_starts_at_head(&[commit("feature")]));
        assert!(!history_starts_at_head(&[]));
    }

    #[test]
    fn uncommitted_and_head_are_adjacent_revisions() {
        assert_eq!(
            older_revision_target(true, 0, 3, true),
            Some(RevisionTarget::Commit(0))
        );
        assert_eq!(
            newer_revision_target(false, 0, true),
            Some(RevisionTarget::Uncommitted)
        );
    }

    #[test]
    fn alternate_branch_history_does_not_cross_into_uncommitted() {
        assert_eq!(older_revision_target(true, 0, 3, false), None);
        assert_eq!(newer_revision_target(false, 0, false), None);
    }

    #[test]
    fn commit_navigation_stays_within_loaded_history() {
        assert_eq!(
            newer_revision_target(false, 2, false),
            Some(RevisionTarget::Commit(1))
        );
        assert_eq!(
            older_revision_target(false, 1, 3, false),
            Some(RevisionTarget::Commit(2))
        );
        assert_eq!(older_revision_target(false, 2, 3, false), None);
    }

    #[test]
    fn first_visible_row_counts_whole_rows_scrolled_past() {
        assert_eq!(first_visible_row(0.0, 20.0), 0);
        assert_eq!(first_visible_row(-19.9, 20.0), 0);
        assert_eq!(first_visible_row(-20.0, 20.0), 1);
        assert_eq!(first_visible_row(-250.0, 20.0), 12);
        // Overscroll past the top and an unmeasured row height never go negative.
        assert_eq!(first_visible_row(15.0, 20.0), 0);
        assert_eq!(first_visible_row(-250.0, 0.0), 0);
    }
}
