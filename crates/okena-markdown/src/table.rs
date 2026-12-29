//! A table that scrolls sideways when it is wider than the place it is in.

use gpui::prelude::*;
use gpui::*;
use gpui_component::scroll::{Scrollbar, ScrollbarMode};
use gpui_component::v_flex;

/// How far the scrollbar hangs into the space below the table, so a table that
/// needs none is not taller for it. [`node_spacing`](super::style::node_spacing)
/// leaves more than this.
const SCROLLBAR_DROP: Pixels = px(12.0);

/// The rows of a table, header first, each as wide as the widest.
///
/// How far it is scrolled is kept under `id` and the ids of the elements around
/// it, so a caller drawing several documents gives each block an id of its own.
#[derive(IntoElement)]
pub struct ScrollingTable {
    id: ElementId,
    rows: Vec<Div>,
}

impl ScrollingTable {
    pub fn new(id: impl Into<ElementId>, rows: impl IntoIterator<Item = Div>) -> Self {
        Self { id: id.into(), rows: rows.into_iter().collect() }
    }
}

impl RenderOnce for ScrollingTable {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let scroll = window
            .use_keyed_state(self.id.clone(), cx, |_, _| ScrollHandle::new())
            .read(cx)
            .clone();
        let mut area = div()
            .id(self.id)
            .debug_selector(|| "markdown-table".to_string())
            .flex()
            .w_full()
            .overflow_x_scroll()
            .track_scroll(&scroll)
            .child(v_flex().flex_none().min_w_full().children(self.rows));
        // The wheel keeps scrolling the page when the pointer is on a table.
        area.style().restrict_scroll_to_axis = Some(true);
        div()
            .relative()
            .w_full()
            // After the table has scrolled: a place that only scrolls down would
            // take a sideways scroll for one of its own.
            .on_scroll(|event, window, cx| {
                let delta = event.delta.pixel_delta(window.line_height());
                if delta.x.abs() > delta.y.abs() {
                    cx.stop_propagation();
                }
            })
            .child(area)
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .bottom(-SCROLLBAR_DROP)
                    .child(
                        Scrollbar::horizontal(&scroll)
                            .id("scrollbar")
                            .mode(ScrollbarMode::Always)
                            // Not over the last row, where the scrolled area ends.
                            .viewport_from_layout(),
                    ),
            )
    }
}
