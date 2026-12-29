//! The messages waiting for Claude to finish its turn, listed above the message
//! box, where each can be edited or cancelled. The daemon keeps and delivers
//! them; one being edited here is held there, for as long as this chat says so.

use gpui::prelude::*;
use gpui::*;
use gpui_component::tooltip::Tooltip;
use gpui_component::{h_flex, v_flex};
use okena_core::claude_remote::{ApiClaudeQueueChange, ApiClaudeQueuedPrompt, ApiClaudeSession};
use okena_transport::remote_action::{JsonRequestError, RemoteActionClient};
use okena_ui::tokens::ui_text_ms;

use super::model::LocalCommand;
use super::{AgentChat, COLUMN, Drafts, Pending, images, plain_error, upload_images};
use crate::theme::theme;

/// How tall the list gets before it scrolls.
const MAX_HEIGHT: f32 = 150.0;

/// Tell the daemon to `change` the queued message `id`.
pub(super) fn change(
    client: &RemoteActionClient,
    terminal_id: &str,
    id: &str,
    change: &ApiClaudeQueueChange,
) -> Result<(), JsonRequestError> {
    client
        .post_json::<serde_json::Value, _>(&["v1", "claude", "terminals", terminal_id, "queue", id], change)
        .map(|_| ())
}

/// How many queued messages are out of reach: Claude's channel has them.
pub(super) fn handed_over(session: &ApiClaudeSession) -> usize {
    (session.queued_prompts as usize).saturating_sub(session.queue.len())
}

fn is_gone(error: &JsonRequestError) -> bool {
    matches!(error, JsonRequestError::Status { status: 404, .. })
}

impl AgentChat {
    fn queue(&self) -> &[ApiClaudeQueuedPrompt] {
        self.session.as_ref().map_or(&[], |session| &session.queue)
    }

    /// Ask for the session now rather than at the next poll.
    pub(super) fn poll_now(&mut self, cx: &mut Context<Self>) {
        self._poll = Self::poll(cx);
    }

    /// See which messages left the queue since the last session, before `new`
    /// takes its place. Returns whether anything changed.
    pub(super) fn follow_queue(&mut self, new: &ApiClaudeSession, cx: &mut Context<Self>) -> bool {
        let rows_before = std::mem::replace(&mut self.rows_at_queue, self.rows.len());
        let mut changed = false;
        if self.editing.as_ref().is_some_and(|id| !new.queue.iter().any(|p| p.id == *id)) {
            self.lose_edit(cx);
            changed = true;
        }
        // One cancelled here is not in the old queue any more; one dropped with
        // its session leaves no busy Claude.
        let delivered = self.queue().iter().rfind(|p| !new.queue.iter().any(|q| q.id == p.id));
        if let Some(prompt) = delivered.filter(|_| new.busy == Some(true) && self.pending.is_none()) {
            let text = prompt.text.clone();
            let command = LocalCommand::of(&text, self.composer.read(cx).commands());
            if command == Some(LocalCommand::OpensScreen) {
                self.note = Some(format!("{} is open. Switch to Terminal to see it", text.trim()));
            } else {
                self.pending = Some(Pending::new(text, rows_before, command));
            }
            changed = true;
        }
        changed
    }

    /// Put the queued message in the message box. The daemon holds it there
    /// until it is saved or let go.
    fn edit_queued(&mut self, prompt: ApiClaudeQueuedPrompt, window: &mut Window, cx: &mut Context<Self>) {
        if self.sending || self.editing.as_ref() == Some(&prompt.id) {
            return;
        }
        if let Some(other) = self.editing.replace(prompt.id.clone()) {
            self.change_queued(other, ApiClaudeQueueChange::Release, cx);
        }
        self.note = None;
        self.change_queued(prompt.id, ApiClaudeQueueChange::Hold, cx);
        self.composer.update(cx, |composer, cx| {
            composer.set_value(prompt.text, cx);
            composer.take_text(window, cx);
        });
        cx.notify();
    }

    /// Leave the message being edited as it was.
    pub(super) fn stop_editing(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.editing.take() {
            self.change_queued(id, ApiClaudeQueueChange::Release, cx);
            self.restore_draft(cx);
        }
    }

    /// The message box as it was before the edit.
    fn restore_draft(&mut self, cx: &mut Context<Self>) {
        let draft = cx.try_global::<Drafts>().and_then(|drafts| drafts.0.get(&self.draft_key()).cloned());
        self.composer.update(cx, |composer, cx| match draft {
            Some(draft) => composer.restore(draft, cx),
            None => composer.set_value("", cx),
        });
        cx.notify();
    }

    /// The message being edited left the queue: what is in the box is a message
    /// of its own now.
    fn lose_edit(&mut self, cx: &mut Context<Self>) {
        self.editing = None;
        self.keep_draft(cx);
        self.note = Some("That message is no longer queued. Enter sends this as a new one".to_string());
        cx.notify();
    }

    pub(super) fn save_edit(&mut self, id: String, text: String, cx: &mut Context<Self>) {
        self.sending = true;
        self.note = None;
        cx.notify();
        let client = self.client.clone();
        let terminal_id = self.terminal_id.clone();
        let images = self.composer.read(cx).images_in(&text);
        cx.spawn(async move |this, cx| {
            let result = crate::blocking::unblock({
                let id = id.clone();
                move || {
                    let text = upload_images(&client, &text, images)?;
                    let edit = ApiClaudeQueueChange::Edit { text: text.clone() };
                    match change(&client, &terminal_id, &id, &edit) {
                        Ok(()) => Ok(Some(text)),
                        Err(error) if is_gone(&error) => Ok(None),
                        Err(error) => Err(plain_error(&error)),
                    }
                }
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.sending = false;
                match result {
                    Ok(Some(text)) => {
                        let queue = this.session.as_mut().map(|session| &mut session.queue);
                        if let Some(prompt) = queue.and_then(|queue| queue.iter_mut().find(|p| p.id == id)) {
                            prompt.text = text;
                        }
                        if this.editing.take().is_some() {
                            this.restore_draft(cx);
                        }
                        this.poll_now(cx);
                    }
                    Ok(None) if this.editing.is_some() => this.lose_edit(cx),
                    Ok(None) => {}
                    Err(error) => this.note = Some(format!("Not saved: {error}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn cancel_queued(&mut self, id: String, cx: &mut Context<Self>) {
        if self.sending {
            return;
        }
        if self.editing.as_ref() == Some(&id) {
            self.editing = None;
            self.restore_draft(cx);
        }
        self.change_queued(id, ApiClaudeQueueChange::Cancel, cx);
    }

    fn change_queued(&mut self, id: String, wanted: ApiClaudeQueueChange, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let terminal_id = self.terminal_id.clone();
        cx.spawn(async move |this, cx| {
            let result = crate::blocking::unblock({
                let (id, wanted) = (id.clone(), wanted.clone());
                move || change(&client, &terminal_id, &id, &wanted)
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                match (result, &wanted) {
                    (Ok(()), ApiClaudeQueueChange::Cancel) => {
                        // Not to be taken for one that Claude got.
                        if let Some(session) = &mut this.session {
                            session.queue.retain(|p| p.id != id);
                            session.queued_prompts = session.queued_prompts.saturating_sub(1);
                        }
                        this.poll_now(cx);
                    }
                    (Err(error), ApiClaudeQueueChange::Cancel) if is_gone(&error) => {
                        this.note = Some("Too late to cancel: that message is no longer queued".to_string());
                        this.poll_now(cx);
                    }
                    (Err(error), ApiClaudeQueueChange::Hold) if is_gone(&error) => {
                        if this.editing.as_ref() == Some(&id) {
                            this.lose_edit(cx);
                        }
                    }
                    (Err(error), ApiClaudeQueueChange::Cancel) => {
                        this.note = Some(format!("Not cancelled: {}", plain_error(&error)));
                    }
                    // A hold is repeated with each poll, and runs out by itself.
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_queue(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let queue = self.queue();
        if queue.is_empty() {
            return None;
        }
        let t = theme(cx);
        let rows: Vec<_> = queue
            .iter()
            .map(|prompt| {
                let id = &prompt.id;
                let editing = self.editing.as_ref() == Some(id);
                let (shown, _) = images::labelled(&prompt.text);
                let shown = shown.split_whitespace().collect::<Vec<_>>().join(" ");
                let button = |name: &str, icon: &'static str, tip: &'static str| {
                    let id = format!("chat-queue-{name}-{id}");
                    okena_ui::icon_button::icon_button_sized(id.clone(), icon, 22.0, 13.0, &t)
                        .debug_selector(move || id)
                        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                };
                let (to_edit, to_cancel) = (prompt.clone(), id.clone());
                h_flex()
                    .w_full()
                    .flex_shrink_0()
                    .gap(px(4.0))
                    .pl(px(8.0))
                    .pr(px(4.0))
                    .py(px(2.0))
                    .rounded(px(4.0))
                    .when(editing, |d| d.bg(rgb(t.bg_selection)))
                    .child(div().flex_1().min_w_0().truncate().text_color(rgb(t.text_primary)).child(shown))
                    .child(
                        button("edit", "icons/edit.svg", "Edit").on_click(
                            cx.listener(move |this, _, window, cx| this.edit_queued(to_edit.clone(), window, cx)),
                        ),
                    )
                    .child(
                        button("cancel", "icons/close.svg", "Cancel this message")
                            .on_click(cx.listener(move |this, _, _, cx| this.cancel_queued(to_cancel.clone(), cx))),
                    )
            })
            .collect();
        Some(
            v_flex()
                .w_full()
                .max_w(px(COLUMN))
                .mx_auto()
                .px(px(16.0))
                .pb(px(8.0))
                .gap(px(2.0))
                .text_size(ui_text_ms(cx))
                .child(
                    div()
                        .px(px(8.0))
                        .text_color(rgb(t.text_muted))
                        .child(format!("{} queued · sent one by one when Claude finishes", queue.len())),
                )
                .child(
                    v_flex()
                        .id("agent-chat-queue")
                        .w_full()
                        .max_h(px(MAX_HEIGHT))
                        .overflow_y_scroll()
                        .children(rows),
                ),
        )
    }
}
