//! An artifact tab: an HTML report or a web page in a native web view.
//!
//! The page is a native view placed over the window, so it does not follow
//! GPUI's painting by itself: it has to be hidden when its tab leaves the
//! screen, and whenever something of okena's own has to be reached beneath it
//! (a dialog, the targets of an explicit move). Only `deferred` elements are
//! drawn above it, which the drop zones of a drag are.
//!
//! Views are kept per window and page, not on the layout container showing
//! them, because moving a tab makes a new container: the page keeps running
//! instead of loading again.

use gpui::prelude::*;
use gpui::*;
use gpui_component::{h_flex, v_flex};
use okena_core::api::ArtifactPage;
use okena_files::theme::theme;
use okena_ui::icon_button::icon_button;
#[cfg(target_os = "macos")]
use okena_ui::resize_handle::HANDLE_OVERHANG;
use okena_ui::tokens::ui_text_ms;
use okena_workspace::state::{WindowId, Workspace};
use std::collections::HashMap;

/// How large a page can be shown, where 1 is its own size: a browser's steps.
const ZOOM_STEPS: [f64; 13] = [
    0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0,
];

#[derive(Default)]
struct ArtifactViews(HashMap<(WindowId, String), Entity<ArtifactView>>);

impl Global for ArtifactViews {}

/// Lives as long as the view is drawn in consecutive frames.
struct Shown;

pub struct ArtifactView {
    page: ArtifactPage,
    /// Whether the page is on this machine or the web, so a web view here can
    /// load it. A file on another machine cannot be.
    reachable: bool,
    /// Which [`Shown`] is the current one. Moving a tab makes the new one
    /// before the old one is released, and the old one must not hide the page.
    shown: Option<EntityId>,
    covered: bool,
    /// One of [`ZOOM_STEPS`]. Kept here, not in the layout as a terminal's is:
    /// that one is found back by a terminal id, which a page has not.
    zoom: f64,
    #[cfg(target_os = "macos")]
    web: Option<Entity<gpui_webview::WebView>>,
    error: Option<String>,
}

/// The icon of an artifact's tab: a report, or a page on the web.
pub fn icon(page: &ArtifactPage) -> &'static str {
    if page.url.starts_with("file:") {
        "icons/file-text.svg"
    } else {
        "icons/link.svg"
    }
}

/// The view of the artifact pane `page_id` in this window, made on first use.
#[allow(clippy::too_many_arguments)]
pub fn view_for(
    window_id: WindowId,
    project_id: &str,
    page_id: &str,
    page: &ArtifactPage,
    local: bool,
    workspace: &Entity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ArtifactView> {
    let key = (window_id, page_id.to_string());
    if let Some(view) = cx.default_global::<ArtifactViews>().0.get(&key).cloned() {
        view.update(cx, |view, cx| view.show_page(page, cx));
        return view;
    }
    let reachable = local || !page.url.starts_with("file:");
    let view = cx.new(|cx| ArtifactView::new(page.clone(), reachable, window, cx));
    cx.default_global::<ArtifactViews>()
        .0
        .insert(key.clone(), view.clone());

    // Dropped once the pane is closed, or with its window.
    let project_id = project_id.to_string();
    let closed_key = key.clone();
    let watch = cx.observe(workspace, move |workspace, cx| {
        let open = workspace
            .read(cx)
            .project(&project_id)
            .and_then(|project| project.layout.as_ref())
            .is_some_and(|layout| layout.find_terminal_path(&closed_key.1).is_some());
        if !open {
            cx.default_global::<ArtifactViews>().0.remove(&closed_key);
        }
    });
    let handle = window.window_handle().window_id();
    let window_closed = cx.on_window_closed(move |cx, closed| {
        if closed == handle {
            cx.default_global::<ArtifactViews>().0.remove(&key);
        }
    });
    view.update(cx, |_, cx| {
        cx.on_release(move |_, _| drop((watch, window_closed)))
            .detach();
    });
    view
}

impl ArtifactView {
    fn new(
        page: ArtifactPage,
        reachable: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        #[cfg(target_os = "macos")]
        {
            let mut error = None;
            let web = if reachable {
                match build_web_view(&page.url, window, cx) {
                    Ok(web) => Some(cx.new(|_| web)),
                    Err(e) => {
                        log::error!("Could not open an artifact's web view: {e}");
                        error = Some(e);
                        None
                    }
                }
            } else {
                None
            };
            Self {
                page,
                reachable,
                shown: None,
                covered: false,
                zoom: 1.0,
                web,
                error,
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (window, cx);
            Self {
                page,
                reachable,
                shown: None,
                covered: false,
                zoom: 1.0,
                error: None,
            }
        }
    }

    /// Follow what the layout says the tab shows: load it again when it was
    /// published again.
    fn show_page(&mut self, page: &ArtifactPage, cx: &mut Context<Self>) {
        if self.page == *page {
            return;
        }
        let load = self.page.url != page.url || self.page.revision != page.revision;
        self.page = page.clone();
        if load {
            self.load(cx);
        }
        cx.notify();
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        #[cfg(target_os = "macos")]
        if let Some(web) = &self.web {
            let url = self.page.url.clone();
            web.update(cx, |web, _| web.load_url(&url));
        }
        #[cfg(not(target_os = "macos"))]
        let _ = cx;
    }

    fn back(&mut self, cx: &mut Context<Self>) {
        #[cfg(target_os = "macos")]
        if let Some(web) = &self.web {
            web.update(cx, |web, _| {
                if let Err(error) = web.back() {
                    log::warn!("Artifact could not go back: {error}");
                }
            });
        }
        #[cfg(not(target_os = "macos"))]
        let _ = cx;
    }

    /// Show the page a step larger, or smaller.
    pub fn zoom_by_step(&mut self, larger: bool, cx: &mut Context<Self>) {
        self.set_zoom(next_zoom(self.zoom, larger), cx);
    }

    /// Show the page at its own size, also when it was pinched larger.
    pub fn reset_zoom(&mut self, cx: &mut Context<Self>) {
        self.set_zoom(1.0, cx);
        #[cfg(target_os = "macos")]
        if let Some(web) = &self.web {
            use wry::WebViewExtMacOS as _;
            // SAFETY: a plain property setter, on the main thread as all of GPUI is.
            unsafe { web.read(cx).raw().webview().setMagnification(1.0) };
        }
    }

    fn set_zoom(&mut self, zoom: f64, cx: &mut Context<Self>) {
        #[cfg(target_os = "macos")]
        if let Some(web) = &self.web
            && let Err(error) = web.read(cx).set_zoom(zoom)
        {
            log::warn!("Artifact could not zoom: {error}");
            return;
        }
        self.zoom = zoom;
        cx.notify();
    }

    /// Hide the native view while `covered`, or show it again.
    pub fn set_covered(&mut self, covered: bool, cx: &mut Context<Self>) {
        if self.covered != covered {
            self.covered = covered;
            self.sync_visible(cx);
            cx.notify();
        }
    }

    fn sync_visible(&self, cx: &mut Context<Self>) {
        #[cfg(target_os = "macos")]
        if let Some(web) = &self.web {
            let visible = self.shown.is_some() && !self.covered;
            web.update(cx, |web, _| {
                if web.visible() != visible
                    && let Err(error) = web.set_visible(visible)
                {
                    log::warn!("Artifact web view visibility: {error}");
                }
            });
        }
        #[cfg(not(target_os = "macos"))]
        let _ = cx;
    }

    /// Note that the view is drawn this frame. When a later frame leaves it
    /// out, GPUI drops the keyed state, and the native view is hidden.
    fn note_shown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shown = window.use_keyed_state("artifact-shown", cx, |_, _| Shown);
        let id = shown.entity_id();
        if self.shown == Some(id) {
            return;
        }
        self.shown = Some(id);
        cx.observe_release(&shown, move |this, _, cx| {
            if this.shown == Some(id) {
                this.shown = None;
                this.sync_visible(cx);
            }
        })
        .detach();
        self.sync_visible(cx);
    }

    fn message(&self) -> Option<String> {
        if let Some(error) = &self.error {
            return Some(format!("Could not show this here: {error}"));
        }
        if !self.reachable {
            return Some(
                "This file is on another machine. Opening those here is not supported yet."
                    .to_string(),
            );
        }
        (!cfg!(target_os = "macos"))
            .then(|| "Artifacts open in your browser on this system.".to_string())
    }
}

/// The step after `zoom`, or before it; the outermost one from there on.
fn next_zoom(zoom: f64, larger: bool) -> f64 {
    let step = if larger {
        ZOOM_STEPS.iter().find(|step| **step > zoom)
    } else {
        ZOOM_STEPS.iter().rev().find(|step| **step < zoom)
    };
    step.copied().unwrap_or(zoom)
}

#[cfg(target_os = "macos")]
fn build_web_view(
    url: &str,
    window: &mut Window,
    cx: &mut App,
) -> Result<gpui_webview::WebView, String> {
    // A plain browser view: scripts, network and downloads (to ~/Downloads)
    // work as in a browser. Links asking for a new window go to the real one.
    let builder = wry::WebViewBuilder::new()
        .with_url(url)
        .with_devtools(true)
        .with_accept_first_mouse(true)
        .with_download_started_handler(|_, _| true)
        .with_new_window_req_handler(|url, _| {
            okena_core::process::open_url(&url);
            wry::NewWindowResponse::Deny
        });
    let web =
        gpui_webview::WebView::build(builder, window, cx).map_err(|error| error.to_string())?;
    {
        use wry::WebViewExtMacOS as _;
        // Pinching on the trackpad zooms in, as in a browser.
        // SAFETY: a plain property setter, on the main thread as all of GPUI is.
        unsafe { web.raw().webview().setAllowsMagnification(true) };
    }
    Ok(web)
}

impl Render for ArtifactView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.note_shown(window, cx);
        let t = theme(cx);
        let url = self.page.url.clone();
        let is_file = url.starts_with("file:");
        let bar = h_flex()
            .flex_shrink_0()
            .h(px(26.0))
            .px(px(8.0))
            .gap(px(4.0))
            .items_center()
            .border_b_1()
            .border_color(rgb(t.border))
            .bg(rgb(t.bg_header))
            .child(
                icon_button("artifact-back", "icons/chevron-left.svg", &t)
                    .on_click(cx.listener(|this, _, _, cx| this.back(cx))),
            )
            .child(
                icon_button("artifact-reload", "icons/refresh.svg", &t)
                    .on_click(cx.listener(|this, _, _, cx| this.load(cx))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(ui_text_ms(cx))
                    .text_color(rgb(t.text_muted))
                    .child(if is_file {
                        self.page.title.clone()
                    } else {
                        url.clone()
                    }),
            )
            .when(self.message().is_none(), |bar| {
                bar.child(
                    icon_button("artifact-zoom-out", "icons/minus.svg", &t)
                        .on_click(cx.listener(|this, _, _, cx| this.zoom_by_step(false, cx))),
                )
                .child(
                    div()
                        .id("artifact-zoom-reset")
                        .flex_shrink_0()
                        // As wide at 50% as at 100%, so the buttons stay put.
                        .min_w(px(36.0))
                        .px(px(2.0))
                        .rounded(px(3.0))
                        .text_center()
                        .text_size(ui_text_ms(cx))
                        .text_color(rgb(t.text_secondary))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(t.bg_hover)))
                        .child(format!("{:.0}%", self.zoom * 100.0))
                        .on_click(cx.listener(|this, _, _, cx| this.reset_zoom(cx))),
                )
                .child(
                    icon_button("artifact-zoom-in", "icons/plus.svg", &t)
                        .on_click(cx.listener(|this, _, _, cx| this.zoom_by_step(true, cx))),
                )
            })
            .child(
                icon_button("artifact-browser", "icons/external-link.svg", &t)
                    .on_click(move |_, _, _| okena_core::process::open_url(&url)),
            );
        let body = div().flex_1().min_h_0().w_full().relative();
        let body = match self.message() {
            Some(message) => body.child(
                v_flex()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .text_size(ui_text_ms(cx))
                    .text_color(rgb(t.text_muted))
                    .child(message),
            ),
            #[cfg(target_os = "macos")]
            None => body
                .px(px(HANDLE_OVERHANG))
                .pb(px(HANDLE_OVERHANG))
                .children(self.web.clone()),
            #[cfg(not(target_os = "macos"))]
            None => body,
        };
        v_flex().size_full().child(bar).child(body)
    }
}

#[cfg(test)]
mod tests {
    // Not `use super::*`: the gpui glob would shadow `#[test]`.
    use super::{ZOOM_STEPS, next_zoom};

    #[test]
    fn zoom_goes_a_step_at_a_time_and_stops_at_the_ends() {
        let mut zoom = 1.0;
        zoom = next_zoom(zoom, true);
        assert_eq!(zoom, 1.1);
        zoom = next_zoom(next_zoom(zoom, false), false);
        assert_eq!(zoom, 0.9);
        for (larger, end) in [(true, 3.0), (false, 0.5)] {
            for _ in 0..=ZOOM_STEPS.len() {
                zoom = next_zoom(zoom, larger);
            }
            assert_eq!(zoom, end);
        }
    }
}
