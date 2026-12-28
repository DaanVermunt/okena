//! The ARTIFACTS section of the session panel: the reports and web pages the
//! agent published. A click opens one in a tab beside the session's panes, or
//! goes to the tab that already shows it.

use super::{AgentSessionInfo, AgentSessionPanel};
use crate::action_dispatch::dispatcher_for_project;
use crate::theme::theme;
use crate::ui::tokens::ui_text_ms;
use gpui::prelude::*;
use gpui::*;
use gpui_component::{h_flex, v_flex};
use okena_core::api::ActionRequest;
use okena_core::harness::AgentAssetKind;

impl AgentSessionPanel {
    fn open_artifact(&mut self, url: String, closed: bool, cx: &mut Context<Self>) {
        // A closed session has no tabs to open it in.
        if closed {
            okena_core::process::open_url(&url);
            return;
        }
        let layout = self
            .workspace
            .read(cx)
            .project(&self.project_id)
            .and_then(|project| project.layout.clone());
        if let Some(pane) = layout.as_ref().and_then(|l| l.find_artifact_pane(&url)) {
            let (workspace, project_id) = (self.workspace.clone(), self.project_id.clone());
            let window_id = self.window_id;
            self.focus_manager.update(cx, |fm, cx| {
                workspace.update(cx, |ws, cx| {
                    ws.focus_terminal_by_id(fm, window_id, &project_id, pane, cx);
                });
                cx.notify();
            });
            return;
        }
        let beside = self
            .focus_manager
            .read(cx)
            .focused_terminal_state()
            .filter(|focused| focused.project_id == self.project_id)
            .map(|focused| focused.layout_path);
        let Some(dispatcher) = dispatcher_for_project(
            &self.project_id,
            self.window_id,
            &self.workspace,
            &self.focus_manager,
            &self.connections,
            cx,
        ) else {
            log::warn!("No connection to open an artifact on; using the browser");
            okena_core::process::open_url(&url);
            return;
        };
        dispatcher.dispatch(
            ActionRequest::OpenArtifact {
                project_id: self.project_id.clone(),
                url,
                beside,
            },
            cx,
        );
    }

    /// The section, or nothing for a session without artifacts.
    pub(super) fn render_artifacts(
        &self,
        info: &AgentSessionInfo,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let artifacts: Vec<_> = info
            .assets
            .iter()
            .filter(|a| a.kind == AgentAssetKind::Artifact)
            .filter_map(|a| Some((a.title.clone(), a.url.clone()?)))
            .collect();
        if artifacts.is_empty() {
            return None;
        }
        let t = theme(cx);
        let closed = info.closed();
        let mut body = v_flex().w_full().gap(px(2.0)).child(self.section_heading(
            "ARTIFACTS",
            Some(artifacts.len()),
            cx,
        ));
        // The newest first: it is the one just written.
        for (index, (title, url)) in artifacts.into_iter().enumerate().rev() {
            let web = !url.starts_with("file:");
            let browser_url = url.clone();
            body = body.child(
                h_flex()
                    .id(("artifact", index))
                    .w_full()
                    .gap(px(6.0))
                    .px(px(6.0))
                    .py(px(4.0))
                    .rounded(px(4.0))
                    .items_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(t.bg_hover)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_artifact(url.clone(), closed, cx);
                    }))
                    .child(
                        svg()
                            .path(if web {
                                "icons/link.svg"
                            } else {
                                "icons/file-text.svg"
                            })
                            .size(px(12.0))
                            .flex_shrink_0()
                            .text_color(rgb(t.text_muted)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(ui_text_ms(cx))
                            .text_color(rgb(t.text_primary))
                            .child(title),
                    )
                    .child(
                        okena_ui::icon_button::icon_button(
                            ("artifact-browser", index),
                            "icons/external-link.svg",
                            &t,
                        )
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            okena_core::process::open_url(&browser_url);
                        }),
                    ),
            );
        }
        Some(body.into_any_element())
    }
}
