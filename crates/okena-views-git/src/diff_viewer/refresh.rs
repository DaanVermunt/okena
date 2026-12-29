//! Keeping an open diff up to date while an agent works, without moving the
//! reader.

use super::DiffViewer;
use super::cursor::{Jump, is_inside};
use super::provider::DiffListing;
use super::types::{FileStats, FileTreeNode};
use gpui::*;
use okena_git::{DiffFileEntry, DiffMode};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

const REFRESH_EVERY: Duration = Duration::from_secs(3);

/// `diffs` under the indexes of `new`, without those whose file changed.
fn carry_over<T>(
    old: &[DiffFileEntry],
    new: &[DiffFileEntry],
    mut diffs: HashMap<usize, T>,
) -> HashMap<usize, T> {
    let old_index: HashMap<&str, usize> = old
        .iter()
        .enumerate()
        .map(|(index, file)| (file.display_name(), index))
        .collect();
    new.iter()
        .enumerate()
        .filter_map(|(index, file)| {
            let previous = *old_index.get(file.display_name())?;
            if &old[previous] != file {
                return None;
            }
            Some((index, diffs.remove(&previous)?))
        })
        .collect()
}

/// The file to show when `selected` left the comparison: the next one in the
/// old order that is still there, else the one before it.
fn neighbour_still_there(
    old: &[DiffFileEntry],
    order: &[usize],
    selected: usize,
    new: &[DiffFileEntry],
) -> Option<usize> {
    let at = order.iter().position(|index| *index == selected)?;
    let after = order[at + 1..].iter();
    let before = order[..at].iter().rev();
    after.chain(before).find_map(|index| {
        let path = old.get(*index)?.display_name();
        new.iter().position(|file| file.display_name() == path)
    })
}

fn sorted_entries(listing: DiffListing) -> Vec<DiffFileEntry> {
    let mut files = match listing {
        DiffListing::Files(files) => files,
        DiffListing::Full(result) => result.files.iter().map(DiffFileEntry::from).collect(),
    };
    files.sort_by(|a, b| a.display_name().cmp(b.display_name()));
    files
}

impl DiffViewer {
    /// Check for changes every few seconds for as long as the viewer lives.
    pub(super) fn start_refreshing(&mut self, cx: &mut Context<Self>) {
        if self.refresh_task.is_some() {
            return;
        }
        self.refresh_task = Some(cx.spawn(async move |this, cx| {
            let mut pause = REFRESH_EVERY;
            loop {
                cx.background_executor().timer(pause).await;
                let Ok(window) = this.update(cx, |this, _| this.window) else {
                    return;
                };
                let is_watched = window.is_some_and(|window| {
                    cx.update_window(window, |_, window, cx| {
                        this.update(cx, |this, cx| {
                            // Also beside another app: that is where someone
                            // watches an agent work.
                            window.is_visible()
                                && (this.is_detached
                                    || this.focus_handle.contains_focused(window, cx))
                        })
                        .unwrap_or(false)
                    })
                    .unwrap_or(false)
                });
                if !is_watched {
                    continue;
                }
                let Ok(refresh) = this.update(cx, |this, cx| this.refresh(cx)) else {
                    return;
                };
                if let Some(refresh) = refresh {
                    let started = Instant::now();
                    refresh.await;
                    // On a repository where git is slow, look less often.
                    pause = REFRESH_EVERY.max(started.elapsed() * 10);
                }
            }
        }));
    }

    /// Fetch the changed files again and update what differs. `None` when
    /// there is nothing to refresh: a commit never changes.
    pub(super) fn refresh(&mut self, cx: &mut Context<Self>) -> Option<Task<()>> {
        if self.loading || matches!(self.diff_mode, DiffMode::Commit(_)) {
            return None;
        }
        self.refresh_generation = self.refresh_generation.wrapping_add(1);
        let generation = self.refresh_generation;
        let listing_generation = self.listing_generation;
        let provider = self.provider.clone();
        let ignore_whitespace = self.ignore_whitespace;
        // An empty view may have fallen back from unstaged to staged changes;
        // look at both.
        let modes = if self.files.is_empty() && self.is_uncommitted() {
            vec![DiffMode::WorkingTree, DiffMode::Staged]
        } else {
            vec![self.diff_mode.clone()]
        };
        Some(cx.spawn(async move |this, cx| {
            let result = smol::unblock(move || {
                let mut found = (modes[0].clone(), Vec::new());
                for mode in modes {
                    let listing = provider.get_diff_files(mode.clone(), ignore_whitespace)?;
                    found = (mode, sorted_entries(listing));
                    if !found.1.is_empty() {
                        break;
                    }
                }
                Ok::<_, String>(found)
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                if this.refresh_generation != generation
                    || this.listing_generation != listing_generation
                {
                    return;
                }
                match result {
                    Ok((mode, files)) => this.apply_refresh(mode, files, cx),
                    // Keep what is on screen; the next round may work.
                    Err(error) => log::debug!("diff refresh failed: {error}"),
                }
            });
        }))
    }

    pub(super) fn refresh_now(&mut self, cx: &mut Context<Self>) {
        if let Some(refresh) = self.refresh(cx) {
            refresh.detach();
        }
    }

    fn apply_refresh(&mut self, mode: DiffMode, files: Vec<DiffFileEntry>, cx: &mut Context<Self>) {
        if files == self.files {
            return;
        }
        if files.is_empty() || self.files.is_empty() {
            self.load_diff_async(mode, None, cx);
            return;
        }

        let selected = self.selected_file_index;
        let previous = self.files.get(selected).cloned();
        let same_file = previous.as_ref().and_then(|previous| {
            files
                .iter()
                .position(|file| file.display_name() == previous.display_name())
        });
        let next = same_file
            .or_else(|| {
                let order = self.files_in_tree_order();
                neighbour_still_there(&self.files, &order, selected, &files)
            })
            .unwrap_or(0);
        let is_unchanged = same_file.is_some() && previous.as_ref() == files.get(next);

        let diffs = std::mem::take(&mut self.file_diffs);
        self.file_diffs = carry_over(&self.files, &files, diffs);
        self.files = files;
        self.file_stats = self.files.iter().map(FileStats::from).collect();
        self.selected_file_index = next;
        self.rebuild_tree_in_place();
        self.search_all_outdated(cx);
        self.load_composition_async(cx);

        if same_file.is_none() {
            self.selected_file_index = usize::MAX;
            self.open_file(next, Jump::FirstChange, cx);
        } else if self.pending_jump.is_some() {
            // The load under way would land under the old index.
            self.process_current_file_async(cx);
        } else if !is_unchanged {
            if self.comment_editor.is_some() {
                // Lines must not move under a comment being written.
                self.is_file_outdated = true;
            } else {
                self.reload_current_file(cx);
            }
        }
        cx.notify();
    }

    /// Load the open file again, staying where the reader is.
    pub(super) fn reload_current_file(&mut self, cx: &mut Context<Self>) {
        self.is_file_outdated = false;
        self.pending_jump = Some(self.stay_here());
        self.process_current_file_async(cx);
    }

    /// Rebuild the tree for the new files. Folders keep the state they had;
    /// new ones start open.
    fn rebuild_tree_in_place(&mut self) {
        let mut known = HashSet::new();
        Self::collect_folder_paths(&self.file_tree, "", &mut known);
        let open = std::mem::take(&mut self.expanded_folders);
        self.file_tree = FileTreeNode::default();
        self.build_file_tree();
        self.expanded_folders
            .retain(|folder| open.contains(folder) || !known.contains(folder));
        let is_gone = self.tree_folder.as_ref().is_some_and(|folder| {
            !self
                .files
                .iter()
                .any(|file| is_inside(file.display_name(), folder))
        });
        if is_gone {
            self.tree_folder = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{carry_over, neighbour_still_there};
    use okena_git::DiffFileEntry;
    use std::collections::HashMap;

    fn file(path: &str, fingerprint: &str) -> DiffFileEntry {
        DiffFileEntry {
            old_path: Some(path.to_string()),
            new_path: Some(path.to_string()),
            is_binary: false,
            lines_added: 1,
            lines_removed: 0,
            fingerprint: Some(fingerprint.to_string()),
        }
    }

    #[test]
    fn loaded_diffs_follow_their_file_unless_it_changed() {
        let old = [file("a", "1"), file("b", "1"), file("c", "1")];
        let new = [file("aa", "1"), file("b", "1"), file("c", "2")];
        let new = [
            new[0].clone(),
            old[0].clone(),
            new[1].clone(),
            new[2].clone(),
        ];
        let kept = carry_over(&old, &new, HashMap::from([(0, "a"), (1, "b"), (2, "c")]));
        assert_eq!(kept, HashMap::from([(1, "a"), (2, "b")]));
    }

    #[test]
    fn a_file_that_left_hands_over_to_its_neighbour() {
        let old = [file("a", "1"), file("b", "1"), file("c", "1")];
        // The tree lists them in another order than the listing does.
        let order = [2, 0, 1];
        let without = |gone: &str| -> Vec<DiffFileEntry> {
            old.iter()
                .filter(|file| file.display_name() != gone)
                .cloned()
                .collect()
        };
        assert_eq!(
            neighbour_still_there(&old, &order, 0, &without("a")),
            Some(0)
        );
        // Last in the tree: back to the one before it.
        assert_eq!(
            neighbour_still_there(&old, &order, 1, &without("b")),
            Some(0)
        );
        assert_eq!(neighbour_still_there(&old, &order, 1, &[]), None);
    }
}
