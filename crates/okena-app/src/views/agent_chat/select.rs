//! Selecting the conversation's text with the mouse, across messages, and
//! copying it.

use std::ops::Range;
use std::time::Duration;

use gpui::*;
use okena_markdown::MarkdownTextRun;

use super::model::{ChatRow, tool_lines};
use super::{AgentChat, images, model};

/// The same as in a rendered document.
const HIGHLIGHT: u32 = 0x3390ff40;
/// How far beside a line the pointer still is on it: words and inline code
/// differ in height.
const LINE_SLACK: f32 = 3.0;
/// How often the chat scrolls while a drag is past its edge.
const SCROLL_TICK: Duration = Duration::from_millis(16);

/// A place in the conversation: a row, and a character in its text.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Spot {
    row: String,
    at: usize,
}

#[derive(Debug, Clone)]
pub(super) struct TextSelection {
    from: Spot,
    to: Spot,
    /// Where the pointer is, while the button is down.
    pointer: Option<Point<Pixels>>,
}

/// The first and last character selected, each with the place of its row.
pub(super) type Ends = ((usize, usize), (usize, usize));

/// What of the row at `row` is selected, in characters.
pub(super) fn selected_in(ends: Option<Ends>, row: usize) -> Option<(usize, usize)> {
    let ((first, from), (last, to)) = ends?;
    (first..=last)
        .contains(&row)
        .then_some((if row == first { from } else { 0 }, if row == last { to } else { usize::MAX }))
        .filter(|(from, to)| from < to)
}

/// `text` with the characters `selected` highlighted over `styles`.
pub(super) fn styled(
    text: &str,
    styles: Vec<(Range<usize>, HighlightStyle)>,
    selected: Option<(usize, usize)>,
) -> StyledText {
    let byte = |at: usize| text.char_indices().nth(at).map_or(text.len(), |(byte, _)| byte);
    let selected = selected.map(|(from, to)| (byte(from)..byte(to), HighlightStyle {
        background_color: Some(rgba(HIGHLIGHT).into()),
        ..Default::default()
    }));
    let selected = selected.filter(|(range, _)| !range.is_empty());
    StyledText::new(text.to_string()).with_highlights(combine_highlights(styles, selected))
}

/// The word at `at`, or the run of spaces or signs there.
fn word_at(text: &str, at: usize) -> (usize, usize) {
    let kind = |c: &char| if c.is_alphanumeric() || *c == '_' { 0 } else if c.is_whitespace() { 1 } else { 2 };
    let chars: Vec<char> = text.chars().collect();
    let Some(this) = chars.get(at).filter(|c| **c != '\n') else {
        return (at, at);
    };
    let same = |c: &&char| **c != '\n' && kind(c) == kind(this);
    let before = chars[..at].iter().rev().take_while(same).count();
    let after = chars[at..].iter().take_while(same).count();
    (at - before, at + after)
}

/// The line of `text` that `at` is in.
fn line_at(text: &str, at: usize) -> (usize, usize) {
    let chars: Vec<char> = text.chars().collect();
    let at = at.min(chars.len());
    let before = chars[..at].iter().rev().take_while(|c| **c != '\n').count();
    let after = chars[at..].iter().take_while(|c| **c != '\n').count();
    (at - before, at + after)
}

impl AgentChat {
    /// The selection's ends in reading order; `None` without one, or when a row
    /// it ends in is gone.
    pub(super) fn selection_ends(&self) -> Option<Ends> {
        let selection = self.selection.as_ref().filter(|s| s.from != s.to)?;
        let place = |spot: &Spot| Some((self.rows.iter().position(|row| row.key() == spot.row)?, spot.at));
        let (from, to) = (place(&selection.from)?, place(&selection.to)?);
        Some(if from <= to { (from, to) } else { (to, from) })
    }

    /// Whether the mouse button is down on a selection.
    pub(super) fn is_selecting(&self) -> bool {
        self.selection.as_ref().is_some_and(|s| s.pointer.is_some())
    }

    pub(super) fn clear_selection(&mut self, cx: &mut Context<Self>) -> bool {
        let had = self.selection_ends().is_some();
        if self.selection.take().is_some() {
            cx.notify();
        }
        had
    }

    /// The text of `row` that places in it count in: what it shows, unless it
    /// is folded.
    fn row_text(&self, row: &ChatRow) -> String {
        match row {
            ChatRow::User { key, text, .. } => self.said(key, text).shown,
            ChatRow::Assistant { key, .. } => {
                self.docs.get(key).map(|(_, _, doc)| doc.plain_text.clone()).unwrap_or_default()
            }
            ChatRow::Tools { key, calls } if self.open_rows.contains(key) => {
                tool_lines(calls).into_iter().map(|line| line.text() + "\n").collect()
            }
            ChatRow::Tools { .. } => String::new(),
        }
    }

    /// What is selected, as text to paste.
    pub(super) fn selected_text(&self) -> Option<String> {
        let ends = self.selection_ends()?;
        let parts: Vec<String> = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(at, row)| {
                let (from, to) = selected_in(Some(ends), at)?;
                let text = match row {
                    ChatRow::Assistant { key, .. } => self.docs.get(key)?.2.copy_text(from, to),
                    _ => {
                        let text: String = self.row_text(row).chars().take(to).skip(from).collect();
                        images::copied(&text)
                    }
                };
                Some(text.trim_end().to_string()).filter(|text| !text.is_empty())
            })
            .collect();
        (!parts.is_empty()).then(|| parts.join("\n\n"))
    }

    /// The character nearest to `position`.
    fn spot_at(&self, position: Point<Pixels>) -> Option<Spot> {
        // Past an edge it is the text at that edge, not what is scrolled away.
        let view = self.scroll.bounds();
        let position = point(position.x, position.y.clamp(view.top(), view.bottom().max(view.top())));
        let beside = |at: Pixels, from: Pixels, to: Pixels| f32::from((from - at).max(at - to).max(px(0.0)));
        let (row, run) = self.shown.iter().min_by(|(_, a), (_, b)| {
            let distance = |run: &MarkdownTextRun| {
                let bounds = run.bounds();
                let off_line = beside(position.y, bounds.top(), bounds.bottom());
                ((off_line - LINE_SLACK).max(0.0), beside(position.x, bounds.left(), bounds.right()))
            };
            distance(a).partial_cmp(&distance(b)).unwrap_or(std::cmp::Ordering::Equal)
        })?;
        let bounds = run.bounds();
        let on_run = point(position.x, position.y.clamp(bounds.top(), (bounds.bottom() - px(1.0)).max(bounds.top())));
        let (Ok(at) | Err(at)) = run.index_for_position(on_run);
        Some(Spot { row: self.rows.get(*row)?.key().to_string(), at })
    }

    pub(super) fn press_text(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // The keyboard stays with the message box, which is also how the copy
        // key gets here.
        self.focus(window, cx);
        let Some(spot) = self.spot_at(event.position) else {
            return;
        };
        cx.notify();
        if event.click_count >= 2 {
            let text = self.rows.iter().find(|row| row.key() == spot.row).map(|row| self.row_text(row));
            let text = text.unwrap_or_default();
            let (from, to) = if event.click_count == 2 { word_at(&text, spot.at) } else { line_at(&text, spot.at) };
            let spot = |at| Spot { row: spot.row.clone(), at };
            self.selection = Some(TextSelection { from: spot(from), to: spot(to), pointer: None });
            return;
        }
        let from = match self.selection.take().filter(|_| event.modifiers.shift) {
            Some(selection) => selection.from,
            None => spot.clone(),
        };
        self.selection = Some(TextSelection { from, to: spot, pointer: Some(event.position) });
        self._drag_scroll = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(SCROLL_TICK).await;
                if !this.update(cx, |this, cx| this.scroll_with_drag(cx)).unwrap_or(false) {
                    break;
                }
            }
        }));
    }

    /// Scroll on while the drag is past an edge, faster the further it is.
    /// Returns whether there is a drag.
    fn scroll_with_drag(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(pointer) = self.selection.as_ref().and_then(|s| s.pointer) else {
            return false;
        };
        let view = self.scroll.bounds();
        let past = (pointer.y - view.bottom()).max(px(0.0)) - (view.top() - pointer.y).max(px(0.0));
        let old = self.scroll.offset();
        let new = (old.y - past * 0.2).clamp(-self.scroll.max_offset().y, px(0.0));
        if past != px(0.0) && new != old.y {
            self.scroll.set_offset(point(old.x, new));
            self.scrolled_by_hand();
            cx.notify();
        }
        self.drag_text(pointer, cx);
        true
    }

    fn drag_text(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let to = self.spot_at(position);
        if let Some(selection) = self.selection.as_mut().filter(|s| s.pointer.is_some()) {
            selection.pointer = Some(position);
            if let Some(to) = to.filter(|to| *to != selection.to) {
                selection.to = to;
                cx.notify();
            }
        }
    }

    /// Follow a drag wherever it goes, also outside the chat.
    pub(super) fn track_drag(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (moved, released) = (cx.weak_entity(), cx.weak_entity());
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        let _ = moved.update(cx, |this, cx| {
                            if this.is_selecting() {
                                this.drag_text(event.position, cx);
                            }
                        });
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                        let _ = released.update(cx, |this, _| {
                            if let Some(selection) = &mut this.selection {
                                selection.pointer = None;
                            }
                        });
                    }
                });
            },
        )
        .absolute()
        .size_0()
    }

    /// Copy what is selected, if anything is.
    pub(super) fn copy_selection(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self.selected_text() {
            cx.stop_propagation();
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// Draw `text`, character `start` of the row at `row`, so it can be
    /// selected.
    pub(super) fn selectable(
        &mut self,
        row: usize,
        start: usize,
        text: &str,
        selected: Option<(usize, usize)>,
    ) -> StyledText {
        let selected = selected
            .map(|(from, to)| (from.saturating_sub(start), to.saturating_sub(start)))
            .filter(|(from, to)| from < to);
        let styled = styled(text, Vec::new(), selected);
        self.shown.push((row, MarkdownTextRun::new(styled.layout().clone(), text.to_string(), start)));
        styled
    }
}

/// How a message of the user's shows.
pub(super) struct Said {
    pub shown: String,
    pub paths: Vec<std::path::PathBuf>,
    /// Whether it is long enough to fold.
    pub folds: bool,
}

impl AgentChat {
    pub(super) fn said(&self, key: &str, text: &str) -> Said {
        let (text, paths) = images::labelled(&model::without_paste_tags(text));
        let short = model::shortened(&text);
        let folds = short.is_some();
        let shown = if self.open_rows.contains(key) { text } else { short.unwrap_or(text) };
        Said { shown, paths, folds }
    }
}

#[cfg(test)]
mod tests {
    use super::{line_at, selected_in, word_at};

    #[test]
    fn rows_between_the_ends_are_selected_whole() {
        let ends = Some(((1, 4), (3, 2)));
        let rows: Vec<_> = (0..5).map(|row| selected_in(ends, row)).collect();
        assert_eq!(rows, [None, Some((4, usize::MAX)), Some((0, usize::MAX)), Some((0, 2)), None]);
        assert_eq!(selected_in(Some(((1, 4), (1, 6))), 1), Some((4, 6)));
        assert_eq!(selected_in(Some(((1, 4), (2, 0))), 2), None);
    }

    #[test]
    fn a_double_click_takes_a_word_and_a_triple_click_the_line() {
        let text = "één foo_bar();\nnext";
        assert_eq!(word_at(text, 1), (0, 3));
        assert_eq!(word_at(text, 6), (4, 11));
        assert_eq!(word_at(text, 12), (11, 14));
        assert_eq!(word_at(text, 14), (14, 14), "the end of the line");
        assert_eq!(word_at(text, 99), (99, 99));
        assert_eq!(line_at(text, 6), (0, 14));
        assert_eq!(line_at(text, 14), (0, 14));
        assert_eq!(line_at(text, 17), (15, 19));
    }
}
