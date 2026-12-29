//! The file tree as a to-do list: filtering by name, and files marked as
//! viewed.

use super::DiffViewer;
use super::cursor::{Jump, Pane, is_inside};
use gpui::*;
use okena_files::file_tree::FileTreeRow;
use okena_git::DiffFileEntry;
use okena_ui::simple_input::{InputChangedEvent, SimpleInputState};
use std::collections::HashSet;

/// The tree narrowed to file names matching what was typed.
pub(super) struct FileFilter {
    pub input: Entity<SimpleInputState>,
    query: String,
    /// Open folders to return to when the filter goes. `None` when filtering
    /// began before there were any: then they all open.
    expanded_before: Option<HashSet<String>>,
    /// The file that was open, and where in it.
    opened_before: Option<(String, Jump)>,
}

/// Every word of `query` appears in `path`, in any order and any case.
fn matches_filter(path: &str, query: &str) -> bool {
    let path = path.to_lowercase();
    query
        .to_lowercase()
        .split_whitespace()
        .all(|word| path.contains(word))
}

/// What a viewed mark is tied to. Changes when the content of the file does.
fn viewed_key(file: &DiffFileEntry) -> String {
    match &file.fingerprint {
        Some(fingerprint) => fingerprint.clone(),
        // Older daemon: line counts catch most changes.
        None => format!("+{}-{}", file.lines_added, file.lines_removed),
    }
}

/// The first of `order` after `current` that is not viewed, wrapping around.
fn next_unviewed(
    order: &[usize],
    current: usize,
    forward: bool,
    is_viewed: impl Fn(usize) -> bool,
) -> Option<usize> {
    let at = order.iter().position(|index| *index == current);
    let count = order.len();
    (1..=count)
        .map(|step| match (at, forward) {
            (Some(at), true) => order[(at + step) % count],
            (Some(at), false) => order[(at + count - step) % count],
            (None, true) => order[step - 1],
            (None, false) => order[count - step],
        })
        .find(|index| *index != current && !is_viewed(*index))
}

impl DiffViewer {
    // ── Which files are shown ───────────────────────────────────────────────

    pub(super) fn shows_file(&self, path: &str) -> bool {
        self.composition.accepts(path)
            && self
                .file_filter
                .as_ref()
                .is_none_or(|filter| matches_filter(path, &filter.query))
    }

    /// Files in the order the tree lists them, closed folders included.
    pub(super) fn files_in_tree_order(&self) -> Vec<usize> {
        self.file_tree_rows(true)
            .into_iter()
            .filter_map(|row| match row {
                FileTreeRow::File { item, .. } => Some(item),
                FileTreeRow::Folder { .. } | FileTreeRow::Loading { .. } => None,
            })
            .collect()
    }

    /// Rebuild the tree after a filter changed, keeping a visible file open so
    /// the diff pane never goes blank behind a filter.
    pub(super) fn apply_file_filters(&mut self, cx: &mut Context<Self>) {
        self.build_file_tree();
        self.tree_folder = None;
        let order = self.files_in_tree_order();
        if !order.contains(&self.selected_file_index)
            && let Some(first) = order.first()
        {
            self.open_file(*first, Jump::FirstChange, cx);
        }
        self.reveal_tree_cursor();
        cx.notify();
    }

    // ── Filter by name ──────────────────────────────────────────────────────

    pub(super) fn open_file_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_all = None;
        self.sidebar_visible = true;
        self.pane = Pane::Tree;
        if let Some(filter) = &self.file_filter {
            filter.input.update(cx, |input, cx| {
                input.select_all(cx);
                input.focus(window, cx);
            });
            cx.notify();
            return;
        }
        let input = cx.new(|cx| {
            SimpleInputState::new(cx)
                .placeholder("Filter files")
                .icon("icons/search.svg")
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        cx.subscribe(&input, |this, input, _: &InputChangedEvent, cx| {
            let query = input.read(cx).value().to_string();
            if let Some(filter) = &mut this.file_filter
                && filter.query != query
            {
                filter.query = query;
                this.apply_file_filters(cx);
            }
        })
        .detach();
        self.file_filter = Some(FileFilter {
            input,
            query: String::new(),
            expanded_before: (!self.file_stats.is_empty()).then(|| self.expanded_folders.clone()),
            opened_before: self.open_path().map(|path| (path, self.stay_here())),
        });
        cx.notify();
    }

    /// Enter in the filter: go on with the file it found.
    pub(super) fn accept_file_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_blank = self
            .file_filter
            .as_ref()
            .is_none_or(|filter| filter.query.trim().is_empty());
        if is_blank {
            self.clear_file_filter(false, cx);
        } else if self.files_in_tree_order().is_empty() {
            return;
        }
        window.focus(&self.focus_handle, cx);
        self.set_pane(Pane::Diff, cx);
    }

    /// Show every file again. `go_back` returns to the file that was open
    /// before filtering, for someone who gives up on finding another.
    pub(super) fn clear_file_filter(&mut self, go_back: bool, cx: &mut Context<Self>) {
        let Some(filter) = self.file_filter.take() else {
            return;
        };
        self.apply_file_filters(cx);
        if go_back
            && let Some((path, jump)) = filter.opened_before
            && self.open_path().as_ref() != Some(&path)
            && let Some(index) = self.file_stats.iter().position(|file| file.path == path)
        {
            self.open_file(index, jump, cx);
        }
        if let Some(expanded) = filter.expanded_before {
            self.expanded_folders = expanded;
        }
        self.expand_ancestors(self.selected_file_index);
        self.reveal_tree_cursor();
        cx.notify();
    }

    // ── Viewed ──────────────────────────────────────────────────────────────

    pub(super) fn is_viewed(&self, index: usize, cx: &App) -> bool {
        self.files.get(index).is_some_and(|file| {
            self.review.read(cx).is_viewed(
                &self.review_project,
                file.display_name(),
                &viewed_key(file),
            )
        })
    }

    /// (viewed, all) of the files below `folder`, or of the whole comparison.
    pub(super) fn viewed_count(&self, folder: Option<&str>, cx: &App) -> (usize, usize) {
        let mut count = (0, 0);
        for (index, file) in self.files.iter().enumerate() {
            let path = file.display_name();
            let counts = match folder {
                Some(folder) => is_inside(path, folder) && self.shows_file(path),
                None => true,
            };
            if counts {
                count.0 += usize::from(self.is_viewed(index, cx));
                count.1 += 1;
            }
        }
        count
    }

    fn set_viewed(&self, files: &[usize], viewed: bool, cx: &mut Context<Self>) {
        let marks: Vec<(String, String)> = files
            .iter()
            .filter_map(|index| self.files.get(*index))
            .map(|file| (file.display_name().to_string(), viewed_key(file)))
            .collect();
        self.review.update(cx, |review, cx| {
            review.set_viewed(&self.review_project, &marks, viewed, cx);
        });
    }

    /// Mark or unmark what the cursor is on. Marking a file moves on to the
    /// next one that still needs a look.
    pub(super) fn toggle_viewed(&mut self, cx: &mut Context<Self>) {
        if let (Pane::Tree, Some(folder)) = (self.pane, self.tree_folder.clone()) {
            self.toggle_folder_viewed(&folder, cx);
            return;
        }
        let index = self.selected_file_index;
        if index >= self.files.len() {
            return;
        }
        let viewed = !self.is_viewed(index, cx);
        self.set_viewed(&[index], viewed, cx);
        if viewed {
            self.go_to_unviewed(true, cx);
        }
        cx.notify();
    }

    /// Mark every file shown below `folder`, or unmark them all when they
    /// already are.
    pub(super) fn toggle_folder_viewed(&mut self, folder: &str, cx: &mut Context<Self>) {
        let below: Vec<usize> = self
            .files
            .iter()
            .enumerate()
            .filter(|(_, file)| {
                let path = file.display_name();
                is_inside(path, folder) && self.shows_file(path)
            })
            .map(|(index, _)| index)
            .collect();
        let all_viewed = below.iter().all(|index| self.is_viewed(*index, cx));
        self.set_viewed(&below, !all_viewed, cx);
        cx.notify();
    }

    pub(super) fn first_unviewed(&self, cx: &App) -> Option<usize> {
        let order = self.files_in_tree_order();
        order
            .iter()
            .find(|index| !self.is_viewed(**index, cx))
            .or(order.first())
            .copied()
    }

    pub(super) fn go_to_unviewed(&mut self, forward: bool, cx: &mut Context<Self>) {
        let order = self.files_in_tree_order();
        let current = self.selected_file_index;
        let next = next_unviewed(&order, current, forward, |index| self.is_viewed(index, cx));
        match next {
            Some(index) => self.open_file(index, Jump::FirstChange, cx),
            None if self.is_viewed(current, cx) => self.set_notice("All files viewed", cx),
            None => self.set_notice("This is the only file left", cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{matches_filter, next_unviewed};

    #[test]
    fn a_filter_matches_words_in_any_order_and_case() {
        let path = "crates/okena-views-git/src/Render.rs";
        assert!(matches_filter(path, ""));
        assert!(matches_filter(path, "render git"));
        assert!(matches_filter(path, "RENDER"));
        assert!(!matches_filter(path, "render web"));
    }

    #[test]
    fn unviewed_files_are_found_in_tree_order_and_wrap_around() {
        let order = [4, 2, 7, 1];
        let viewed = |index| index == 7;
        assert_eq!(next_unviewed(&order, 2, true, viewed), Some(1));
        assert_eq!(next_unviewed(&order, 1, true, viewed), Some(4), "wraps");
        assert_eq!(next_unviewed(&order, 1, false, viewed), Some(2));
        assert_eq!(next_unviewed(&order, 4, false, viewed), Some(1));
        // The open file is hidden by a filter.
        assert_eq!(next_unviewed(&order, 9, true, viewed), Some(4));
        assert_eq!(next_unviewed(&order, 9, false, viewed), Some(1));
        // Nothing left but the open file itself.
        assert_eq!(next_unviewed(&order, 4, true, |index| index != 4), None);
        assert_eq!(next_unviewed(&[], 0, true, viewed), None);
    }
}
