//! Searching every changed file of the comparison at once.

use super::DiffViewer;
use super::cursor::{Jump, Pane};
use super::provider::GitProvider;
use super::render::field_border;
use crate::review_store::CommentSide;
use gpui::prelude::*;
use gpui::*;
use gpui_component::{h_flex, v_flex};
use okena_core::theme::ThemeColors;
use okena_files::in_page_search::compute_matches;
use okena_git::{DiffLineType, DiffMode, FileDiff};
use okena_ui::icon_button::icon_button;
use okena_ui::simple_input::{InputChangedEvent, SimpleInput, SimpleInputState};
use okena_ui::tokens::{ui_text_md, ui_text_ms};
use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;

pub(super) const MIN_WIDTH: f32 = 360.0;
const ROW_HEIGHT: f32 = 24.0;
/// Enough to see that the search is too broad.
const MAX_HITS: usize = 1000;
/// Longer lines (minified code) are cut around the match.
const SNIPPET_LEAD: usize = 24;
const SNIPPET_LEN: usize = 200;
/// Files read at the same time when whole files are searched.
const PARALLEL_READS: usize = 8;

pub(super) struct SearchedFile {
    path: String,
    lines: Vec<SearchedLine>,
}

struct SearchedLine {
    side: CommentSide,
    number: usize,
    text: String,
}

struct Hit {
    path: String,
    side: CommentSide,
    line: usize,
    snippet: String,
    ranges: Vec<Range<usize>>,
}

#[derive(Default)]
struct Hits {
    hits: Vec<Hit>,
    is_cut_off: bool,
}

/// A row of the result list.
#[derive(Debug, PartialEq, Eq)]
enum ResultRow {
    File { path: String, count: usize },
    Hit(usize),
}

pub(super) struct SearchAll {
    pub input: Entity<SimpleInputState>,
    case_sensitive: bool,
    /// Only added and removed lines, not the rest of the changed files.
    changed_only: bool,
    /// The text searched, loaded once per comparison and `changed_only`.
    files: Option<Arc<Vec<SearchedFile>>>,
    hits: Vec<Hit>,
    rows: Vec<ResultRow>,
    selected: usize,
    status: String,
    generation: u64,
    scroll: UniformListScrollHandle,
}

/// The added and removed lines of a file.
fn changed_lines(file: &FileDiff) -> Vec<SearchedLine> {
    file.hunks
        .iter()
        .flat_map(|hunk| &hunk.lines)
        .filter_map(|line| {
            let (side, number) = match line.line_type {
                DiffLineType::Added => (CommentSide::New, line.new_line_num?),
                DiffLineType::Removed => (CommentSide::Old, line.old_line_num?),
                DiffLineType::Context | DiffLineType::Header => return None,
            };
            Some(SearchedLine {
                side,
                number,
                text: line.content.clone(),
            })
        })
        .collect()
}

/// Every line of the file as it is now, with the removed lines among them.
fn all_lines(file: &FileDiff, content: &str) -> Vec<SearchedLine> {
    let mut lines: Vec<SearchedLine> = changed_lines(file)
        .into_iter()
        .filter(|line| line.side == CommentSide::Old)
        .collect();
    lines.extend(
        content
            .lines()
            .enumerate()
            .map(|(index, text)| SearchedLine {
                side: CommentSide::New,
                number: index + 1,
                text: text.to_string(),
            }),
    );
    lines.sort_by_key(|line| (line.number, line.side == CommentSide::New));
    lines
}

fn load_files(
    provider: &dyn GitProvider,
    mode: DiffMode,
    ignore_whitespace: bool,
    changed_only: bool,
) -> Result<Vec<SearchedFile>, String> {
    let diffs = provider
        .get_diff(mode.clone(), ignore_whitespace)?
        .files
        .into_iter()
        .filter(|file| !file.is_binary)
        .collect::<Vec<_>>();
    if changed_only {
        return Ok(diffs
            .iter()
            .map(|file| SearchedFile {
                path: file.display_name().to_string(),
                lines: changed_lines(file),
            })
            .collect());
    }
    let mut files = Vec::with_capacity(diffs.len());
    for batch in diffs.chunks(PARALLEL_READS) {
        let loaded = std::thread::scope(|scope| {
            let reads: Vec<_> = batch
                .iter()
                .map(|file| {
                    let mode = mode.clone();
                    scope.spawn(move || {
                        let path = file.display_name();
                        let (_, content) = provider.get_file_contents(path, mode)?;
                        Ok::<_, String>(SearchedFile {
                            path: path.to_string(),
                            lines: all_lines(file, &content.unwrap_or_default()),
                        })
                    })
                })
                .collect();
            reads
                .into_iter()
                .map(|read| {
                    read.join()
                        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
                })
                .collect::<Result<Vec<_>, _>>()
        })?;
        files.extend(loaded);
    }
    Ok(files)
}

/// The part of `text` to show for `ranges`, which move along with it.
fn snippet(text: &str, ranges: &[Range<usize>]) -> (String, Vec<Range<usize>>) {
    let indent = text.len() - text.trim_start().len();
    let first = ranges.first().map_or(indent, |range| range.start);
    let mut start = indent.min(first);
    if first - start > SNIPPET_LEN / 2 {
        start = text.floor_char_boundary(first - SNIPPET_LEAD);
    }
    let end = text.floor_char_boundary((start + SNIPPET_LEN).min(text.len()));
    let moved = ranges
        .iter()
        .filter(|range| range.start >= start && range.end <= end)
        .map(|range| range.start - start..range.end - start)
        .collect();
    (text[start..end].to_string(), moved)
}

fn find_hits(files: &[SearchedFile], query: &str, case_sensitive: bool) -> Hits {
    let mut found = Hits::default();
    for file in files {
        let matches = compute_matches(
            query,
            case_sensitive,
            file.lines.iter().map(|line| line.text.as_str()),
        );
        for matches in matches.chunk_by(|a, b| a.cell == b.cell) {
            if found.hits.len() == MAX_HITS {
                found.is_cut_off = true;
                return found;
            }
            let line = &file.lines[matches[0].cell];
            // Overlapping matches would highlight the same letters twice.
            let mut ranges: Vec<Range<usize>> = Vec::new();
            for found in matches {
                if ranges.last().is_none_or(|last| last.end <= found.start) {
                    ranges.push(found.start..found.end);
                }
            }
            let (snippet, ranges) = snippet(&line.text, &ranges);
            found.hits.push(Hit {
                path: file.path.clone(),
                side: line.side,
                line: line.number,
                snippet,
                ranges,
            });
        }
    }
    found
}

fn result_rows(hits: &[Hit]) -> Vec<ResultRow> {
    let mut rows = Vec::new();
    let mut next = 0;
    for file in hits.chunk_by(|a, b| a.path == b.path) {
        rows.push(ResultRow::File {
            path: file[0].path.clone(),
            count: file.len(),
        });
        rows.extend((next..next + file.len()).map(ResultRow::Hit));
        next += file.len();
    }
    rows
}

fn status_text(query: &str, hits: &[Hit], is_cut_off: bool) -> String {
    if query.is_empty() {
        return String::new();
    }
    if hits.is_empty() {
        return "No results".to_string();
    }
    let files = hits
        .iter()
        .map(|hit| hit.path.as_str())
        .collect::<HashSet<_>>()
        .len();
    let plural = |count: usize, one: &str| {
        if count == 1 {
            format!("1 {one}")
        } else {
            format!("{count} {one}s")
        }
    };
    if is_cut_off {
        return format!("First {} lines, narrow the search", hits.len());
    }
    format!(
        "{} in {}",
        plural(hits.len(), "line"),
        plural(files, "file")
    )
}

impl DiffViewer {
    pub(super) fn open_search_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_visible = true;
        self.pane = Pane::Tree;
        if let Some(search) = &self.search_all {
            search.input.update(cx, |input, cx| {
                input.select_all(cx);
                input.focus(window, cx);
            });
            cx.notify();
            return;
        }
        let input = cx.new(|cx| {
            SimpleInputState::new(cx)
                .placeholder("Search all changed files")
                .icon("icons/search.svg")
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        cx.subscribe(&input, |this, _, _: &InputChangedEvent, cx| {
            this.run_search_all(true, cx);
        })
        .detach();
        self.search_all = Some(SearchAll {
            input,
            case_sensitive: false,
            changed_only: true,
            files: None,
            hits: Vec::new(),
            rows: Vec::new(),
            selected: 0,
            status: String::new(),
            generation: 0,
            scroll: UniformListScrollHandle::new(),
        });
        cx.notify();
    }

    pub(super) fn close_search_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_all = None;
        window.focus(&self.focus_handle, cx);
        self.reveal_tree_cursor();
        cx.notify();
    }

    /// The comparison changed: search its new text, without moving the reader.
    pub(super) fn search_all_outdated(&mut self, cx: &mut Context<Self>) {
        if let Some(search) = &mut self.search_all {
            search.files = None;
            self.run_search_all(false, cx);
        }
    }

    /// Search again. `preview` opens the first hit.
    fn run_search_all(&mut self, preview: bool, cx: &mut Context<Self>) {
        let mode = self.diff_mode.clone();
        let ignore_whitespace = self.ignore_whitespace;
        let provider = self.provider.clone();
        let Some(search) = &mut self.search_all else {
            return;
        };
        search.generation = search.generation.wrapping_add(1);
        let generation = search.generation;
        let query = search.input.read(cx).value().to_string();
        let case_sensitive = search.case_sensitive;
        let changed_only = search.changed_only;
        let loaded = search.files.clone();
        if query.is_empty() {
            search.hits.clear();
            search.rows.clear();
            search.status.clear();
            cx.notify();
            return;
        }
        if loaded.is_none() {
            search.status = "Searching\u{2026}".to_string();
        }
        cx.notify();

        let searched = query.clone();
        cx.spawn(async move |this, cx| {
            let result = smol::unblock(move || {
                let files = match loaded {
                    Some(files) => files,
                    None => Arc::new(load_files(
                        &*provider,
                        mode,
                        ignore_whitespace,
                        changed_only,
                    )?),
                };
                let found = find_hits(&files, &query, case_sensitive);
                Ok::<_, String>((files, found))
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                let Some(search) = &mut this.search_all else {
                    return;
                };
                if search.generation != generation {
                    return;
                }
                match result {
                    Ok((files, found)) => {
                        search.files = Some(files);
                        search.status = status_text(&searched, &found.hits, found.is_cut_off);
                        search.rows = result_rows(&found.hits);
                        search.hits = found.hits;
                        if preview {
                            search.selected = 0;
                            this.preview_hit(cx);
                        } else {
                            search.selected =
                                search.selected.min(search.hits.len().saturating_sub(1));
                        }
                    }
                    Err(error) => {
                        search.hits.clear();
                        search.rows.clear();
                        search.status = error;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Show the selected hit in the diff pane.
    fn preview_hit(&mut self, cx: &mut Context<Self>) {
        let Some(search) = &self.search_all else {
            return;
        };
        let Some(hit) = search.hits.get(search.selected) else {
            return;
        };
        let selected = ResultRow::Hit(search.selected);
        if let Some(row) = search.rows.iter().position(|row| *row == selected) {
            search.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        }
        let jump = Jump::Line(hit.side, hit.line);
        let index = self
            .file_stats
            .iter()
            .position(|file| file.path == hit.path);
        if let Some(index) = index {
            self.open_file(index, jump, cx);
        }
        cx.notify();
    }

    fn select_hit(&mut self, hit: usize, cx: &mut Context<Self>) {
        if let Some(search) = &mut self.search_all {
            search.selected = hit.min(search.hits.len().saturating_sub(1));
            self.preview_hit(cx);
        }
    }

    fn step_hit(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(search) = &self.search_all else {
            return;
        };
        let selected = search.selected;
        self.select_hit(
            if forward {
                selected + 1
            } else {
                selected.saturating_sub(1)
            },
            cx,
        );
    }

    fn open_hit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let has_hits = self
            .search_all
            .as_ref()
            .is_some_and(|search| !search.hits.is_empty());
        if has_hits {
            window.focus(&self.focus_handle, cx);
            self.set_pane(Pane::Diff, cx);
        }
    }

    fn change_search_options(
        &mut self,
        change: impl FnOnce(&mut SearchAll),
        cx: &mut Context<Self>,
    ) {
        if let Some(search) = &mut self.search_all {
            change(search);
            self.run_search_all(false, cx);
        }
    }

    pub(super) fn render_search_all(
        &self,
        t: &ThemeColors,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let search = self.search_all.as_ref()?;
        let option = |id: &'static str, label: &'static str, is_on: bool, cx: &App| {
            div()
                .id(id)
                .flex_shrink_0()
                .cursor_pointer()
                .px(px(6.0))
                .py(px(2.0))
                .rounded(px(4.0))
                .text_size(ui_text_ms(cx))
                .text_color(rgb(if is_on { t.text_primary } else { t.text_muted }))
                .when(is_on, |d| d.bg(rgb(t.bg_selection)))
                .hover(|s| s.bg(rgb(t.bg_hover)))
                .child(label)
        };
        let view = cx.entity().downgrade();
        let colors = *t;
        let rows = uniform_list(
            "diff-search-all-results",
            search.rows.len(),
            move |range: Range<usize>, _, cx: &mut App| {
                view.update(cx, |this, cx| {
                    range
                        .filter_map(|row| this.render_result_row(row, &colors, cx))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
            },
        )
        .track_scroll(&search.scroll)
        .flex_1()
        .min_h_0();

        Some(
            v_flex()
                .flex_1()
                .min_h_0()
                .child(
                    v_flex()
                        .flex_shrink_0()
                        .p(px(8.0))
                        .gap(px(6.0))
                        .border_b_1()
                        .border_color(rgb(t.border))
                        .child(
                            h_flex()
                                .gap(px(4.0))
                                .child(
                                    div()
                                        .id("diff-search-all-input")
                                        .flex_1()
                                        .min_w_0()
                                        .rounded(px(4.0))
                                        .border_1()
                                        .border_color(rgb(field_border(
                                            &search.input,
                                            t,
                                            window,
                                            cx,
                                        )))
                                        .bg(rgb(t.bg_secondary))
                                        .on_key_down(cx.listener(
                                            |this, event: &KeyDownEvent, window, cx| {
                                                let key = event.keystroke.key.as_str();
                                                if key == "escape" {
                                                    return;
                                                }
                                                cx.stop_propagation();
                                                match key {
                                                    "enter" => this.open_hit(window, cx),
                                                    "down" => this.step_hit(true, cx),
                                                    "up" => this.step_hit(false, cx),
                                                    _ => {}
                                                }
                                            },
                                        ))
                                        .child(
                                            SimpleInput::new(&search.input)
                                                .text_size(ui_text_md(cx)),
                                        ),
                                )
                                .child(
                                    icon_button("close-search-all", "icons/close.svg", t).on_click(
                                        cx.listener(|this, _, window, cx| {
                                            this.close_search_all(window, cx);
                                        }),
                                    ),
                                ),
                        )
                        .child(
                            h_flex()
                                .gap(px(4.0))
                                .child(
                                    option(
                                        "search-changed-only",
                                        "Changed lines only",
                                        search.changed_only,
                                        cx,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.change_search_options(
                                                |search| {
                                                    search.changed_only = !search.changed_only;
                                                    search.files = None;
                                                },
                                                cx,
                                            );
                                        },
                                    )),
                                )
                                .child(
                                    option("search-case", "Aa", search.case_sensitive, cx)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.change_search_options(
                                                |search| {
                                                    search.case_sensitive = !search.case_sensitive;
                                                },
                                                cx,
                                            );
                                        })),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .whitespace_nowrap()
                                        .text_right()
                                        .text_size(ui_text_ms(cx))
                                        .text_color(rgb(t.text_muted))
                                        .child(search.status.clone()),
                                ),
                        ),
                )
                .child(rows)
                .into_any_element(),
        )
    }

    fn render_result_row(
        &self,
        row: usize,
        t: &ThemeColors,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let search = self.search_all.as_ref()?;
        let base = h_flex()
            .w_full()
            .h(px(ROW_HEIGHT))
            .px(px(10.0))
            .gap(px(8.0))
            .overflow_hidden()
            .whitespace_nowrap()
            .text_size(ui_text_ms(cx));
        Some(match search.rows.get(row)? {
            ResultRow::File { path, count } => {
                let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
                base.child(
                    div()
                        .flex_shrink_0()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(t.text_primary))
                        .child(name.to_string()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_color(rgb(t.text_muted))
                        .child(folder.to_string()),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(rgb(t.text_muted))
                        .child(count.to_string()),
                )
                .into_any_element()
            }
            ResultRow::Hit(index) => {
                let index = *index;
                let hit = search.hits.get(index)?;
                let highlight = HighlightStyle {
                    background_color: Some(rgb(t.search_match_bg).into()),
                    ..HighlightStyle::default()
                };
                let text = StyledText::new(hit.snippet.clone())
                    .with_highlights(hit.ranges.iter().map(|range| (range.clone(), highlight)));
                base.id(("search-hit", index))
                    .cursor_pointer()
                    .when(index == search.selected, |d| d.bg(rgb(t.bg_selection)))
                    .hover(|s| s.bg(rgb(t.bg_hover)))
                    .font(self.file_font.clone())
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(36.0))
                            .text_right()
                            .text_color(rgb(match hit.side {
                                CommentSide::Old => t.diff_removed_fg,
                                CommentSide::New => t.text_muted,
                            }))
                            .child(hit.line.to_string()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_color(rgb(t.text_secondary))
                            .child(text),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select_hit(index, cx);
                        this.open_hit(window, cx);
                    }))
                    .into_any_element()
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CommentSide, ResultRow, SearchedFile, SearchedLine, find_hits, result_rows, snippet,
    };

    fn file(path: &str, lines: &[&str]) -> SearchedFile {
        SearchedFile {
            path: path.to_string(),
            lines: lines
                .iter()
                .enumerate()
                .map(|(index, text)| SearchedLine {
                    side: CommentSide::New,
                    number: index + 1,
                    text: text.to_string(),
                })
                .collect(),
        }
    }

    #[test]
    fn hits_are_lines_grouped_under_their_file() {
        let files = [
            file("a.rs", &["one two one", "none", "  ONE"]),
            file("b.rs", &["nothing here"]),
            file("c.rs", &["one"]),
        ];
        let found = find_hits(&files, "one", false).hits;
        let lines: Vec<_> = found
            .iter()
            .map(|hit| (hit.path.as_str(), hit.line))
            .collect();
        assert_eq!(lines, [("a.rs", 1), ("a.rs", 2), ("a.rs", 3), ("c.rs", 1)]);
        assert_eq!(found[0].ranges, [0..3, 8..11]);
        assert_eq!(found[2].snippet, "ONE");
        assert_eq!(found[2].ranges, std::slice::from_ref(&(0..3)));

        assert_eq!(find_hits(&files, "ONE", true).hits.len(), 1);

        let header = |path: &str, count| ResultRow::File {
            path: path.to_string(),
            count,
        };
        assert_eq!(
            result_rows(&found),
            [
                header("a.rs", 3),
                ResultRow::Hit(0),
                ResultRow::Hit(1),
                ResultRow::Hit(2),
                header("c.rs", 1),
                ResultRow::Hit(3),
            ]
        );
    }

    #[test]
    fn a_match_far_into_a_long_line_stays_visible() {
        let text = format!("{}needle{}", "é".repeat(400), "x".repeat(400));
        let (shown, ranges) = snippet(&text, std::slice::from_ref(&(800..806)));
        assert_eq!(&shown[ranges[0].clone()], "needle");
        assert!(shown.len() < 220);
    }
}
