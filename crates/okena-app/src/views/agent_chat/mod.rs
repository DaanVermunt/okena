//! The agent chat: a Claude session read as a conversation instead of a
//! terminal. Your prompts as bubbles, Claude's words as Markdown, runs of
//! tool calls folded into one line, and what it waits on (a question, a
//! permission) as a card with buttons. The terminal stays one click away in
//! the project column's header.
//!
//! Everything comes from the daemon's Claude routes (`/v1/claude/terminals/…`,
//! `docs/reference/claude-remote.md`), the same ones the phone's chat reads.
//! The transcript has no push, so the view polls it.

mod composer;
mod dictation;
mod images;
mod model;
mod queue;
mod select;
#[cfg(test)]
mod pane_tests;
mod vim;

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::*;
use gpui_component::input::Copy;
use gpui_component::tooltip::Tooltip;
use gpui_component::{h_flex, v_flex};
use okena_core::claude_remote::{
    ApiClaudeDecision, ApiClaudeDialog, ApiClaudePromptDelivery, ApiClaudePromptRequest,
    ApiClaudePromptResponse, ApiClaudeQueueChange, ApiClaudeSession, ApiClaudeTranscriptPage,
};
use okena_markdown::{MarkdownDocument, MarkdownTextRun};
use okena_transport::remote_action::{JsonRequestError, RemoteActionClient};
use okena_ui::tokens::{ui_text, ui_text_md, ui_text_ms};

use crate::theme::theme;
use composer::{Composer, ComposerEvent, Draft};
use select::TextSelection;
use model::{ChatActivity, ChatRow, CommandReply, LocalCommand, Question, Transcript};

/// How often the session and the transcript are asked for.
const POLL: Duration = Duration::from_millis(1200);
/// How close to the end still counts as reading the newest message.
const PIN_SLACK: f32 = 48.0;
/// How long a message may be on its way before the chat stops waiting for it.
const PENDING: Duration = Duration::from_secs(60);
/// How long Claude's reply to a command may be missing from its screen before
/// the chat has the screen drawn again.
const REDRAW_AFTER: Duration = Duration::from_secs(2);
/// How long Claude may take over a command before the chat says where to look.
const SLOW_COMMAND: Duration = Duration::from_secs(8);
/// How wide the conversation and the message box get.
const COLUMN: f32 = 760.0;

/// What one poll brought back.
struct Fetched {
    session: Result<ApiClaudeSession, JsonRequestError>,
    page: Option<Result<ApiClaudeTranscriptPage, JsonRequestError>>,
    /// What Claude's screen says about the command it was sent.
    reply: Option<CommandReply>,
}

/// A message sent and not yet in the transcript.
struct Pending {
    text: String,
    /// How many rows there were when it went, and when that was.
    after: usize,
    at: Instant,
    /// A command that Claude answers on its screen, which is read until it has.
    answers: bool,
    /// The screen showed it as done, a poll ago.
    done: bool,
    /// Its screen was drawn again to find the answer.
    redrawn: bool,
}

impl Pending {
    /// `text`, a `command` or not, that Claude just got, with `after` rows
    /// before it.
    fn new(text: String, after: usize, command: Option<LocalCommand>) -> Self {
        Self {
            text,
            after,
            at: Instant::now(),
            answers: command == Some(LocalCommand::Answers),
            done: false,
            redrawn: false,
        }
    }
}

/// Claude opens a screen in its terminal for what was sent, so that is what
/// should show.
pub struct OpensTerminal;

impl EventEmitter<OpensTerminal> for AgentChat {}

pub struct AgentChat {
    client: RemoteActionClient,
    /// The agent's terminal as its daemon knows it, without this client's
    /// connection prefix.
    terminal_id: String,
    transcript: Transcript,
    rows: Vec<ChatRow>,
    session: Option<ApiClaudeSession>,
    /// Why the last poll failed, in words for the user.
    error: Option<String>,
    /// Folded rows the user opened (tool runs, long messages), by row key.
    open_rows: HashSet<String>,
    /// Parsed Markdown per assistant row: its text, the theme it was
    /// highlighted for, and the document.
    docs: HashMap<String, (String, bool, Rc<MarkdownDocument>)>,
    composer: Entity<Composer>,
    sending: bool,
    /// What happened to the last thing sent, until the next one.
    note: Option<String>,
    /// Options picked so far, by dialog id and question.
    picks: HashMap<(String, String), Vec<String>>,
    scroll: ScrollHandle,
    /// Whether the newest message stays in view. Kept here and applied on each
    /// draw: a scroll asked for while the chat is out of sight is lost, and
    /// the chat would come into view on its oldest message.
    follows_end: bool,
    /// The text on screen that can be selected, each with the place of its row,
    /// as of the last frame.
    shown: Vec<(usize, MarkdownTextRun)>,
    selection: Option<TextSelection>,
    _drag_scroll: Option<Task<()>>,
    /// What was copied last, to say so on its button for a moment.
    copied: Option<String>,
    /// What okena tracks the agent's pane doing, handed in by the column:
    /// the only working signal for an agent without okena's hooks.
    pane_activity: Option<okena_core::agent_activity::AgentActivity>,
    /// Since when the agent has been working, for the working row's clock.
    working_since: Option<Instant>,
    pending: Option<Pending>,
    /// The queued message in the message box, by id. What was being written
    /// before waits in [`Drafts`].
    editing: Option<String>,
    /// How many rows there were when the queue was last read.
    rows_at_queue: usize,
    /// The model Claude asks to confirm a switch to, on its screen.
    switch_to: Option<String>,
    _poll: Task<()>,
    _composer_events: Subscription,
}

/// Chat (`true`) or terminal, as picked per agent session (by project id).
/// Kept here, not on the column: a column is dropped while its session is
/// out of view, and coming back to the session must find the same view.
#[derive(Default)]
struct ViewChoices(HashMap<String, bool>);

impl Global for ViewChoices {}

/// What was picked for the session `project_id`; `None` follows the
/// `agent_chat_by_default` setting.
pub fn view_choice(project_id: &str, cx: &App) -> Option<bool> {
    cx.try_global::<ViewChoices>()
        .and_then(|choices| choices.0.get(project_id).copied())
}

/// Pick chat (`true`) or terminal for the session `project_id`.
pub fn set_view_choice(project_id: &str, chat: bool, cx: &mut App) {
    cx.default_global::<ViewChoices>()
        .0
        .insert(project_id.to_string(), chat);
}

/// The message being written to each agent, by its connection and terminal.
/// Kept here for the same reason as [`ViewChoices`]: a look at another agent
/// must not cost what was typed.
#[derive(Default)]
struct Drafts(HashMap<(String, String), Draft>);

impl Global for Drafts {}

impl AgentChat {
    /// A chat on the agent running in `terminal_id`, which may carry the
    /// client's connection prefix.
    /// `project_dir` is where the agent runs, for the project's own slash
    /// commands; they are only read when that directory is on this machine.
    pub fn new(
        client: RemoteActionClient,
        terminal_id: &str,
        project_dir: Option<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        let terminal_id = okena_transport::client::strip_prefix(terminal_id, client.connection_id());
        let composer = cx.new(|_| Composer::new("Message Claude, / for commands"));
        let draft = cx
            .try_global::<Drafts>()
            .and_then(|drafts| drafts.0.get(&(client.connection_id().to_string(), terminal_id.clone())).cloned());
        if let Some(draft) = draft {
            composer.update(cx, |composer, cx| composer.restore(draft, cx));
        }
        let poll = Self::poll(cx);
        let composer_events = cx.subscribe(&composer, |this, _, event: &ComposerEvent, cx| match event {
            ComposerEvent::Changed => {
                this.keep_draft(cx);
                this.clear_selection(cx);
                // A growing box takes room from the chat above: whoever reads
                // its end keeps seeing it.
                this.follows_end |= this.is_pinned();
                cx.notify();
            }
            ComposerEvent::Submit => this.send(cx),
            ComposerEvent::Escape => {
                if this.clear_selection(cx) {
                    // What it was for.
                } else if this.editing.is_some() {
                    this.stop_editing(cx);
                } else if this.switch_to.is_some() {
                    this.answer_switch(false, cx);
                } else if this.activity() == ChatActivity::Working {
                    this.interrupt(cx);
                }
            }
        });
        if client.is_local_daemon() {
            let claude_dir = okena_workspace::claude_env::resolve_claude_dir(&crate::settings::settings(cx));
            let composer = composer.downgrade();
            cx.spawn(async move |_, cx| {
                let own = crate::blocking::unblock(move || {
                    model::read_own_commands(&claude_dir, project_dir.as_deref().map(std::path::Path::new))
                })
                .await;
                let _ = composer.update(cx, |composer, _| composer.add_commands(own));
            })
            .detach();
        }
        Self {
            client,
            terminal_id,
            transcript: Transcript::default(),
            rows: Vec::new(),
            session: None,
            error: None,
            open_rows: HashSet::new(),
            docs: HashMap::new(),
            composer,
            sending: false,
            note: None,
            picks: HashMap::new(),
            scroll: ScrollHandle::new(),
            follows_end: true,
            shown: Vec::new(),
            selection: None,
            _drag_scroll: None,
            copied: None,
            pane_activity: None,
            working_since: None,
            pending: None,
            editing: None,
            rows_at_queue: 0,
            switch_to: None,
            _poll: poll,
            _composer_events: composer_events,
        }
    }

    /// Hand in what okena tracks the agent's pane doing.
    pub fn set_pane_activity(
        &mut self,
        activity: Option<okena_core::agent_activity::AgentActivity>,
        cx: &mut Context<Self>,
    ) {
        if self.pane_activity != activity {
            self.pane_activity = activity;
            self.track_working();
            cx.notify();
        }
    }

    /// Which of the [`Drafts`] is this chat's.
    fn draft_key(&self) -> (String, String) {
        (self.client.connection_id().to_string(), self.terminal_id.clone())
    }

    /// Remember what the message box holds for when this agent is back in view.
    fn keep_draft(&self, cx: &mut Context<Self>) {
        if self.editing.is_some() {
            return;
        }
        let draft = self.composer.read(cx).draft(cx);
        let drafts = &mut cx.default_global::<Drafts>().0;
        match draft {
            Some(draft) => drafts.insert(self.draft_key(), draft),
            None => drafts.remove(&self.draft_key()),
        };
    }

    fn activity(&self) -> ChatActivity {
        if self.switch_to.is_some() {
            return ChatActivity::NeedsYou;
        }
        let activity = ChatActivity::of(self.session.as_ref(), self.pane_activity);
        // Just sent and not answered yet: it is working on it.
        if self.pending.is_some() && activity != ChatActivity::NeedsYou {
            return ChatActivity::Working;
        }
        activity
    }

    /// Start or stop the working clock as the activity changes.
    fn track_working(&mut self) {
        if self.activity() == ChatActivity::Working {
            self.working_since.get_or_insert_with(Instant::now);
        } else {
            self.working_since = None;
        }
    }

    /// Put the keyboard in the message box.
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.composer.update(cx, |composer, cx| composer.focus(window, cx));
    }

    /// The terminal this chat reads, as its daemon knows it.
    pub fn terminal_id(&self) -> &str {
        &self.terminal_id
    }

    /// Ask for the session and new transcript entries until the view goes.
    fn poll(cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                let Ok((client, terminal_id, query, command, editing)) = this.update(cx, |this, _| {
                    let command = this.pending.as_mut().filter(|p| p.answers).map(|p| {
                        let redraw = !p.redrawn && p.at.elapsed() > REDRAW_AFTER;
                        p.redrawn |= redraw;
                        (p.text.clone(), redraw)
                    });
                    (this.client.clone(), this.terminal_id.clone(), this.transcript.query(), command, this.editing.clone())
                }) else {
                    break;
                };
                let fetched = crate::blocking::unblock(move || {
                    // Before the queue is read, which says how that went.
                    if let Some(id) = editing {
                        let _gone = queue::change(&client, &terminal_id, &id, &ApiClaudeQueueChange::Hold);
                    }
                    let mut fetched = fetch(&client, &terminal_id, &query);
                    // Last, so it shows what a command the transcript has did.
                    fetched.reply = command.and_then(|(command, redraw)| {
                        let read = || read_reply(&client, &terminal_id, &command).ok().flatten();
                        read().or_else(|| {
                            if !redraw {
                                return None;
                            }
                            redraw_screen(&client, &terminal_id);
                            read()
                        })
                    });
                    fetched
                })
                .await;
                if this.update(cx, |this, cx| this.take(fetched, cx)).is_err() {
                    break;
                }
                cx.background_executor().timer(POLL).await;
            }
        })
    }

    fn take(&mut self, fetched: Fetched, cx: &mut Context<Self>) {
        let follows = (self.follows_end || self.is_pinned()) && !self.is_selecting();
        let mut changed = false;
        match fetched.session {
            Ok(session) => {
                changed |= self.follow_queue(&session, cx);
                if self.session.as_ref() != Some(&session) {
                    // Picks for a dialog that is gone mean nothing any more.
                    self.picks.retain(|(dialog, _), _| session.dialogs.iter().any(|d| d.id == *dialog));
                    self.session = Some(session);
                    changed = true;
                }
                if self.error.take().is_some() {
                    changed = true;
                }
            }
            Err(error) => {
                let message = session_error(&error);
                if self.error.as_deref() != Some(&message) {
                    self.error = Some(message);
                    changed = true;
                }
            }
        }
        match fetched.page {
            Some(Ok(page)) => {
                if self.transcript.apply(page) {
                    self.rows = model::chat_rows(&self.transcript.entries);
                    let keys: HashSet<&str> = self.rows.iter().map(ChatRow::key).collect();
                    self.docs.retain(|key, _| keys.contains(key.as_str()));
                    changed = true;
                }
            }
            Some(Err(error)) if self.error.is_none() => {
                self.error = Some(transcript_error(&error));
                changed = true;
            }
            Some(Err(_)) | None => {}
        }
        changed |= self.settle_pending(fetched.reply);
        self.track_working();
        // The working row's clock moves on every poll.
        changed |= self.working_since.is_some();
        if changed {
            self.follows_end = follows;
            cx.notify();
        }
    }

    /// See what became of the message on its way. Returns whether anything
    /// changed.
    fn settle_pending(&mut self, reply: Option<CommandReply>) -> bool {
        let Some(pending) = &mut self.pending else {
            return self.switch_to.take().is_some();
        };
        let (switch_to, said) = match reply {
            Some(CommandReply::ConfirmModel(model)) => (Some(model), None),
            Some(CommandReply::Done(said)) => (None, Some(said)),
            None => (None, None),
        };
        let mut changed = self.switch_to != switch_to;
        self.switch_to = switch_to;
        // Its time starts when Claude gets it, and stops while it asks.
        if self.switch_to.is_some() || self.session.as_ref().is_some_and(|s| queue::handed_over(s) > 0) {
            pending.at = Instant::now();
        }
        // Without a conversation yet the transcript never has a command. One
        // look at the screen could still show the same command's last reply.
        let done = model::has_user_message(&self.rows, pending.after, &pending.text)
            || (said.is_some() && pending.done);
        pending.done = said.is_some();
        if done {
            if said.is_some() {
                self.note = said;
            }
            self.pending = None;
            changed = true;
        } else if pending.at.elapsed() > PENDING {
            self.pending = None;
            changed = true;
        } else if pending.answers && pending.at.elapsed() > SLOW_COMMAND && self.note.is_none() {
            self.note = Some("Claude is taking its time. Switch to Terminal to see its screen".to_string());
            changed = true;
        }
        changed
    }

    /// Whether the user is reading the end of the chat, so what arrives next
    /// should stay in view. Scrolled up, they are reading something older.
    fn is_pinned(&self) -> bool {
        self.above_end() <= px(PIN_SLACK)
    }

    /// How far the chat is scrolled up from its end, as last drawn.
    fn above_end(&self) -> Pixels {
        self.scroll.max_offset().y + self.scroll.offset().y
    }

    /// The user scrolled: the end is only followed from the end itself, or the
    /// next draw would undo a small step up.
    fn scrolled_by_hand(&mut self) {
        self.follows_end = self.above_end() < px(1.0);
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).value(cx).trim().to_string();
        if text.is_empty() || self.sending {
            return;
        }
        if let Some(id) = self.editing.clone() {
            self.save_edit(id, text, cx);
            return;
        }
        if self.answer_in_words(&text, cx) {
            return;
        }
        // It may be asking something on its screen, which would get this as
        // the answer.
        if let Some(pending) = self.pending.as_ref().filter(|p| p.answers) {
            self.note = Some(match self.switch_to {
                Some(_) => "First answer the question above".to_string(),
                None => format!("Waiting for {}", pending.text),
            });
            cx.notify();
            return;
        }
        let command = LocalCommand::of(&text, self.composer.read(cx).commands());
        self.sending = true;
        self.note = None;
        cx.notify();
        let client = self.client.clone();
        let terminal_id = self.terminal_id.clone();
        let images = self.composer.read(cx).images_in(&text);
        // On its way it is no draft any more, also when the chat goes out of
        // view before Claude has it. Unless it does not get there.
        let key = self.draft_key();
        let unsent = cx.default_global::<Drafts>().0.remove(&key);
        cx.spawn(async move |this, cx| {
            let result = crate::blocking::unblock(move || {
                let body = ApiClaudePromptRequest {
                    text: upload_images(&client, &text, images)?,
                    expect_session_id: None,
                    hold_while_busy: true,
                };
                let response = client
                    .post_json::<ApiClaudePromptResponse, _>(
                        &["v1", "claude", "terminals", &terminal_id, "prompt"],
                        &body,
                    )
                    .map_err(|e| plain_error(&e))?;
                Ok::<_, String>((body.text, response))
            })
            .await;
            if let (Err(_), Some(draft)) = (&result, unsent) {
                cx.update(|cx| {
                    cx.default_global::<Drafts>().0.entry(key).or_insert(draft);
                });
            }
            let _ = this.update(cx, |this, cx| {
                this.sending = false;
                match result {
                    Ok((sent, response)) => {
                        this.composer.update(cx, |composer, cx| composer.set_value("", cx));
                        let queued = response.delivery == ApiClaudePromptDelivery::Queued;
                        if queued {
                            // It shows in the queue until Claude gets it.
                            this.poll_now(cx);
                        } else if command == Some(LocalCommand::OpensScreen) {
                            // Nothing to wait for here: what it does shows there.
                            cx.emit(OpensTerminal);
                        } else {
                            this.pending = Some(Pending::new(sent, this.rows.len(), command));
                        }
                        this.track_working();
                        this.follows_end = true;
                    }
                    Err(error) => this.note = Some(format!("Not sent: {error}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn decide(&mut self, dialog_id: String, decision: ApiClaudeDecision, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let terminal_id = self.terminal_id.clone();
        cx.spawn(async move |this, cx| {
            let result = crate::blocking::unblock(move || {
                client.post_json::<serde_json::Value, _>(
                    &["v1", "claude", "terminals", &terminal_id, "dialogs", &dialog_id],
                    &decision,
                )
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.note = match result {
                    Ok(_) => None,
                    Err(JsonRequestError::Status { status: 404, .. }) => {
                        Some("That question was already answered".to_string())
                    }
                    Err(error) => Some(format!("Not answered: {}", plain_error(&error))),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Pick an option. A lone single-choice question is answered at once;
    /// otherwise picks gather until every question has one.
    fn pick(&mut self, dialog: &ApiClaudeDialog, questions: &[Question], qi: usize, label: String, cx: &mut Context<Self>) {
        let question = &questions[qi];
        let key = (dialog.id.clone(), question.question.clone());
        if questions.len() == 1 && !question.multi_select {
            let answers = [(question.question.clone(), label)].into_iter().collect();
            self.decide(dialog.id.clone(), ApiClaudeDecision::Answer { answers }, cx);
            return;
        }
        let picked = self.picks.entry(key).or_default();
        if question.multi_select {
            match picked.iter().position(|p| *p == label) {
                Some(at) => {
                    picked.remove(at);
                }
                None => picked.push(label),
            }
        } else {
            *picked = vec![label];
        }
        cx.notify();
    }

    fn submit_picks(&mut self, dialog: &ApiClaudeDialog, questions: &[Question], cx: &mut Context<Self>) {
        let mut answers = std::collections::BTreeMap::new();
        for q in questions {
            match self.picks.get(&(dialog.id.clone(), q.question.clone())) {
                Some(picked) if !picked.is_empty() => {
                    answers.insert(q.question.clone(), picked.join(", "));
                }
                _ => return,
            }
        }
        self.decide(dialog.id.clone(), ApiClaudeDecision::Answer { answers }, cx);
    }

    /// The questions Claude waits on, oldest dialog first.
    fn open_questions(&self) -> Option<(ApiClaudeDialog, Vec<Question>)> {
        let dialogs = &self.session.as_ref()?.dialogs;
        dialogs.iter().find_map(|d| Some((d.clone(), model::dialog_questions(d)?)))
    }

    /// Take a message as the answer to the question Claude waits on. `false`
    /// when there is none, or the message is a command or an edit of a queued one.
    fn answer_in_words(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        if text.starts_with('/') || self.editing.is_some() {
            return false;
        }
        let Some((dialog, questions)) = self.open_questions() else {
            return false;
        };
        cx.notify();
        if !self.composer.read(cx).images_in(text).is_empty() {
            self.note = Some("An answer can't hold images".to_string());
            return true;
        }
        let key = |q: &Question| (dialog.id.clone(), q.question.clone());
        let picks = questions.iter().map(|q| self.picks.get(&key(q)).cloned().unwrap_or_default()).collect();
        for (q, picked) in questions.iter().zip(model::answer_in_words(&questions, picks, text)) {
            self.picks.insert(key(q), picked);
        }
        self.note = None;
        self.composer.update(cx, |composer, cx| composer.set_value("", cx));
        cx.default_global::<Drafts>().0.remove(&self.draft_key());
        self.submit_picks(&dialog, &questions, cx);
        true
    }

    /// Put `text` on the clipboard and say so on the button `key` names.
    fn copy(&mut self, key: String, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copied = Some(key.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(1500)).await;
            let _ = this.update(cx, |this, cx| {
                if this.copied.as_deref() == Some(key.as_str()) {
                    this.copied = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Answer the model switch Claude asks to confirm on its screen.
    fn answer_switch(&mut self, yes: bool, cx: &mut Context<Self>) {
        let Some((command, model)) = self.pending.as_ref().map(|p| p.text.clone()).zip(self.switch_to.take()) else {
            return;
        };
        self.track_working();
        cx.notify();
        let client = self.client.clone();
        let terminal_id = self.terminal_id.clone();
        cx.spawn(async move |this, cx| {
            let result = crate::blocking::unblock(move || {
                // Answered in the terminal meanwhile, the key would do something
                // else there.
                if read_reply(&client, &terminal_id, &command)? != Some(CommandReply::ConfirmModel(model)) {
                    return Ok(());
                }
                let key = if yes { okena_core::keys::SpecialKey::Enter } else { okena_core::keys::SpecialKey::Escape };
                client.post_action(okena_core::api::ActionRequest::SendSpecialKey { terminal_id, key }).map(|_| ())
            })
            .await;
            if let Err(error) = result {
                let _ = this.update(cx, |this, cx| {
                    this.note = Some(format!("Not answered: {error}"));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Stop Claude's turn, as Esc in its terminal does.
    fn interrupt(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let terminal_id = self.terminal_id.clone();
        cx.spawn(async move |this, cx| {
            let result = crate::blocking::unblock(move || {
                client.post_action(okena_core::api::ActionRequest::SendSpecialKey {
                    terminal_id,
                    key: okena_core::keys::SpecialKey::Escape,
                })
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.note = Some(match result {
                    Ok(_) => "Interrupted".to_string(),
                    Err(error) => format!("Not interrupted: {error}"),
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn markdown(&mut self, key: &str, text: &str, is_dark: bool) -> Rc<MarkdownDocument> {
        if let Some((held, dark, doc)) = self.docs.get(key)
            && held == text
            && *dark == is_dark
        {
            return doc.clone();
        }
        // Compact: a reply reads at the size of the message it answers.
        let mut doc = MarkdownDocument::parse(text).compact();
        doc.highlight_code_blocks(is_dark);
        let doc = Rc::new(doc);
        self.docs.insert(key.to_string(), (text.to_string(), is_dark, doc.clone()));
        doc
    }
}

/// `text` as Claude gets it. Claude reads files on its own machine, so the
/// `images` go there.
fn upload_images(
    client: &RemoteActionClient,
    text: &str,
    images: HashMap<char, std::sync::Arc<Image>>,
) -> Result<String, String> {
    let mut paths = HashMap::new();
    for (place, image) in images {
        let (extension, bytes) = images::for_claude(&image)?;
        let stored = client.upload_file(extension, bytes).map_err(|e| plain_error(&e))?;
        paths.insert(place, stored.path);
    }
    Ok(images::with_mentions(text, &paths))
}

/// One poll's requests. The transcript is only asked for once the session
/// says it has one.
fn fetch(client: &RemoteActionClient, terminal_id: &str, query: &[(&'static str, String)]) -> Fetched {
    let session = client.get_json::<ApiClaudeSession>(&["v1", "claude", "terminals", terminal_id], &[]);
    let wants_page = session.as_ref().is_ok_and(|s| s.has_transcript);
    let page = wants_page.then(|| {
        let query: Vec<(&str, &str)> = query.iter().map(|(k, v)| (*k, v.as_str())).collect();
        client.get_json::<ApiClaudeTranscriptPage>(
            &["v1", "claude", "terminals", terminal_id, "transcript"],
            &query,
        )
    });
    Fetched { session, page, reply: None }
}

/// What Claude's screen says about `command`.
fn read_reply(client: &RemoteActionClient, terminal_id: &str, command: &str) -> Result<Option<CommandReply>, String> {
    let screen = client.post_action(okena_core::api::ActionRequest::ReadContent {
        terminal_id: terminal_id.to_string(),
        scrollback: None,
    })?;
    let screen = screen.as_ref().and_then(|s| s["content"].as_str()).unwrap_or_default();
    Ok(model::command_reply(screen, command))
}

/// Have Claude draw its whole screen again, as it does for a new size. A daemon
/// that restarted has only what Claude drew since, and no pane shows the
/// terminal to size it while the chat is in its place.
fn redraw_screen(client: &RemoteActionClient, terminal_id: &str) {
    for cols in [119, 120] {
        let resize = okena_core::api::ActionRequest::Resize { terminal_id: terminal_id.to_string(), cols, rows: 40 };
        if let Err(error) = client.post_action(resize) {
            log::debug!("agent chat: redrawing {terminal_id}: {error}");
        }
        std::thread::sleep(Duration::from_millis(400));
    }
}

fn plain_error(error: &JsonRequestError) -> String {
    match error {
        JsonRequestError::Status { status, body } if body.trim().is_empty() => {
            format!("the daemon answered {status}")
        }
        JsonRequestError::Status { body, .. } => body.trim().to_string(),
        JsonRequestError::Transport(message) => message.clone(),
    }
}

fn session_error(error: &JsonRequestError) -> String {
    match error {
        JsonRequestError::Status { status: 404 | 409, .. } => {
            "Claude isn't running in this terminal. Switch to Terminal to see what is.".to_string()
        }
        other => format!("Can't reach the agent: {}", plain_error(other)),
    }
}

fn transcript_error(error: &JsonRequestError) -> String {
    match error {
        JsonRequestError::Status { status: 404, .. } => "No conversation yet".to_string(),
        other => format!("Can't read the conversation: {}", plain_error(other)),
    }
}

impl Render for AgentChat {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let is_dark = t.is_dark();
        let working_row = self.working_since.map(|since| self.render_working(since, cx));
        let pending_row = self.pending.as_ref().map(|pending| {
            let (shown, paths) = images::labelled(&pending.text);
            let (text, _) = images::sent_text("chat-pending".into(), &shown, paths, self.client.is_local_daemon(), None, &t);
            user_box(&t, cx)
                .opacity(0.6)
                .child(text)
        });

        if self.follows_end && !self.is_selecting() {
            self.scroll.scroll_to_bottom();
        }
        self.shown.clear();
        let ends = self.selection_ends();
        let rows: Vec<AnyElement> = self
            .rows
            .clone()
            .into_iter()
            .enumerate()
            .map(|(at, row)| self.render_row(at, row, select::selected_in(ends, at), is_dark, cx))
            .collect();

        let empty = self.rows.is_empty();
        let placeholder = if let Some(error) = &self.error {
            Some(error.clone())
        } else if empty && self.session.as_ref().is_some_and(|s| !s.has_transcript) {
            Some(
                "No conversation yet: Claude hasn't saved a message for this session. \
                 It shows here as soon as it does."
                    .to_string(),
            )
        } else if empty && self.transcript.loaded {
            Some("No messages yet".to_string())
        } else if empty {
            Some("Loading the conversation…".to_string())
        } else {
            None
        };

        let mut dialogs: Vec<AnyElement> = self
            .session
            .as_ref()
            .map(|s| s.dialogs.clone())
            .unwrap_or_default()
            .into_iter()
            .map(|dialog| self.render_dialog(dialog, cx))
            .collect();
        dialogs.extend(self.switch_to.clone().map(|model| self.render_switch(model, cx)));

        v_flex()
            .size_full()
            .min_h_0()
            .bg(rgb(t.bg_primary))
            // Before the message box, which has the keyboard, takes it.
            .capture_action(cx.listener(|this, _: &Copy, _, cx| this.copy_selection(cx)))
            .child(self.track_drag(cx))
            .child(
                div()
                    .id("agent-chat-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .on_scroll(cx.listener(|_, _, _, cx| {
                        // Once the wheel has moved it.
                        let chat = cx.entity();
                        cx.defer(move |cx| chat.update(cx, |chat, _| chat.scrolled_by_hand()));
                    }))
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::press_text))
                    .child(
                        v_flex()
                            .w_full()
                            .max_w(px(COLUMN))
                            .mx_auto()
                            .px(px(16.0))
                            .py(px(16.0))
                            .gap(px(14.0))
                            .children(rows)
                            .children(pending_row)
                            .children(working_row)
                            .when_some(placeholder, |d, text| {
                                d.child(
                                    div()
                                        .py(px(40.0))
                                        .flex()
                                        .justify_center()
                                        .text_size(ui_text_md(cx))
                                        .text_color(rgb(t.text_muted))
                                        .child(text),
                                )
                            }),
                    ),
            )
            .when(!dialogs.is_empty(), |d| {
                d.child(
                    // A long one scrolls, so the message box stays in view.
                    div().id("agent-chat-dialogs").flex_shrink_0().max_h(relative(0.6)).overflow_y_scroll().child(
                        v_flex()
                            .w_full()
                            .max_w(px(COLUMN))
                            .mx_auto()
                            .px(px(16.0))
                            .py(px(8.0))
                            .gap(px(8.0))
                            .children(dialogs),
                    ),
                )
            })
            .children(self.render_queue(cx))
            .child(self.render_composer(cx))
    }
}

impl AgentChat {
    /// The row at `at`, with the characters `selected` of its text highlighted.
    fn render_row(
        &mut self,
        at: usize,
        row: ChatRow,
        selected: Option<(usize, usize)>,
        is_dark: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = theme(cx);
        match row {
            ChatRow::User { key, text, .. } => {
                let open = self.open_rows.contains(&key);
                let select::Said { shown, paths, folds } = self.said(&key, &text);
                let id = SharedString::from(format!("chat-said-{key}"));
                let (text, layout) =
                    images::sent_text(id, &shown, paths, self.client.is_local_daemon(), selected, &t);
                self.shown.push((at, MarkdownTextRun::new(layout, shown, 0)));
                user_box(&t, cx)
                    .child(div().cursor_text().child(text))
                    .when(folds, |d| {
                        d.child(
                            div()
                                .id(SharedString::from(format!("chat-more-{key}")))
                                .cursor_pointer()
                                .pt(px(4.0))
                                .text_size(ui_text_ms(cx))
                                .text_color(rgb(t.text_muted))
                                .hover(|s| s.text_color(rgb(t.text_primary)))
                                .child(if open { "Show less" } else { "Show more" })
                                .on_click(cx.listener(move |this, _, _, cx| this.toggle_row(&key, cx))),
                        )
                    })
                    .into_any_element()
            }
            ChatRow::Assistant { key, text } => {
                let doc = self.markdown(&key, &text, is_dark);
                let blocks = self.render_markdown(at, &key, &doc, selected, cx);
                let copy_key = format!("{key}:all");
                let copied = self.copied.as_deref() == Some(copy_key.as_str());
                let group = SharedString::from(format!("chat-reply-{key}"));
                v_flex()
                    .group(group.clone())
                    .relative()
                    .w_full()
                    .cursor_text()
                    .text_size(ui_text_md(cx))
                    .text_color(rgb(t.text_primary))
                    .children(blocks)
                    .child(
                        // Over the gap below the reply, so showing it moves nothing.
                        div()
                            .absolute()
                            .right_0()
                            .bottom(px(-12.0))
                            .when(!copied, |d| d.invisible().group_hover(group, |s| s.visible()))
                            .child(
                                self.copy_button(SharedString::from(format!("chat-copy-{key}")), copied, cx)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.copy(copy_key.clone(), text.clone(), cx)
                                    })),
                            ),
                    )
                    .into_any_element()
            }
            ChatRow::Tools { key, calls } => {
                let open = self.open_rows.contains(&key);
                let mut lines = Vec::new();
                let mut start = 0;
                for line in model::tool_lines(&calls).into_iter().filter(|_| open) {
                    let name = self.selectable(at, start, line.name, selected);
                    let after_name = start + line.name.chars().count() + 1;
                    let summary = self.selectable(at, after_name, line.summary, selected);
                    let result = line.result.map(|(text, is_error)| {
                        let after_summary = after_name + line.summary.chars().count() + 1;
                        (self.selectable(at, after_summary, text, selected), is_error)
                    });
                    start += line.text().chars().count() + 1;
                    lines.push((name, summary, result));
                }
                let failed = calls.iter().filter(|c| c.result.as_ref().is_some_and(|r| r.is_error)).count();
                v_flex()
                    .w_full()
                    .gap(px(4.0))
                    .text_size(ui_text_ms(cx))
                    .text_color(rgb(t.text_muted))
                    .child(
                        h_flex()
                            .id(SharedString::from(format!("chat-tools-{key}")))
                            .cursor_pointer()
                            .self_start()
                            .gap(px(5.0))
                            .hover(|s| s.text_color(rgb(t.text_primary)))
                            .child(
                                svg()
                                    .path(if open { "icons/chevron-down.svg" } else { "icons/chevron-right.svg" })
                                    .size(px(10.0))
                                    .text_color(rgb(t.text_muted)),
                            )
                            .child(model::tools_summary(&calls))
                            .when(failed > 0, |d| {
                                d.child(div().text_color(rgb(t.error)).child(format!("{failed} failed")))
                            })
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle_row(&key, cx))),
                    )
                    .when(open, |d| {
                        d.child(
                            v_flex()
                                .ml(px(4.0))
                                .pl(px(11.0))
                                .border_l_1()
                                .border_color(rgb(t.border))
                                .gap(px(3.0))
                                .cursor_text()
                                .children(lines.into_iter().map(|(name, summary, result)| {
                                    v_flex()
                                        .w_full()
                                        .child(
                                            h_flex()
                                                .gap(px(8.0))
                                                .child(div().flex_shrink_0().text_color(rgb(t.text_secondary)).child(name))
                                                .child(div().min_w_0().truncate().child(summary)),
                                        )
                                        .when_some(result, |d, (line, is_error)| {
                                            d.child(
                                                div()
                                                    .pl(px(12.0))
                                                    .truncate()
                                                    .when(is_error, |d| d.text_color(rgb(t.error)))
                                                    .child(line),
                                            )
                                        })
                                })),
                        )
                    })
                    .into_any_element()
            }
        }
    }

    fn toggle_row(&mut self, key: &str, cx: &mut Context<Self>) {
        // What opens is read from its start.
        self.follows_end = false;
        if !self.open_rows.remove(key) {
            self.open_rows.insert(key.to_string());
        }
        cx.notify();
    }

    /// The line at the end of the chat while the agent works: a breathing dot,
    /// what it is doing, and for how long.
    fn render_working(&self, since: Instant, cx: &App) -> AnyElement {
        let t = theme(cx);
        h_flex()
            .gap(px(8.0))
            .text_size(ui_text_ms(cx))
            .text_color(rgb(t.text_muted))
            .child(
                div().size(px(5.0)).rounded_full().bg(rgb(t.text_muted)).with_animation(
                    "chat-working-dot",
                    Animation::new(Duration::from_millis(1600))
                        .repeat()
                        .with_easing(pulsating_between(0.25, 1.0)),
                    |el, delta| el.opacity(delta),
                ),
            )
            .child(div().min_w_0().truncate().child(model::current_step(&self.rows)))
            .child(div().flex_shrink_0().child(model::elapsed_label(since.elapsed().as_secs())))
            .into_any_element()
    }

    /// A small muted copy icon, a check for a moment once used.
    fn copy_button(&self, id: SharedString, copied: bool, cx: &App) -> Stateful<Div> {
        let t = theme(cx);
        let icon = if copied { "icons/check.svg" } else { "icons/copy.svg" };
        okena_ui::icon_button::icon_button_sized(id, icon, 20.0, 12.0, &t)
            .tooltip(move |window, cx| Tooltip::new(if copied { "Copied" } else { "Copy" }).build(window, cx))
    }

    /// A reply's Markdown, each code block on a quiet ground of its own
    /// with a copy button while the pointer is over it.
    fn render_markdown(
        &mut self,
        row: usize,
        key: &str,
        doc: &MarkdownDocument,
        selected: Option<(usize, usize)>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        use okena_markdown::RenderedNode;
        let t = theme(cx);
        (0..doc.node_count())
            .filter_map(|idx| {
                let (above, mut below) = doc.node_spacing(idx);
                if idx + 1 == doc.node_count() {
                    // The gap between rows follows.
                    below = px(0.0);
                }
                let block: AnyElement = match doc.render_node(idx, &t, cx, selected)? {
                    RenderedNode::Simple { div, text_runs, .. } => {
                        self.shown.extend(text_runs.into_iter().map(|run| (row, run)));
                        div.into_any_element()
                    }
                    RenderedNode::CodeBlock { language, mut lines } => {
                        for line in &mut lines {
                            self.shown.extend(line.text_runs.drain(..).map(|run| (row, run)));
                        }
                        let source = doc.code_block_source(idx).unwrap_or_default().to_string();
                        let copy_key = format!("{key}:code:{idx}");
                        let copied = self.copied.as_deref() == Some(copy_key.as_str());
                        let group = SharedString::from(format!("chat-code-{copy_key}"));
                        div()
                            .group(group.clone())
                            .relative()
                            .w_full()
                            .rounded(px(4.0))
                            .bg(rgb(t.bg_secondary))
                            .overflow_hidden()
                            .child(
                                v_flex()
                                    .px(px(10.0))
                                    .py(px(8.0))
                                    .font_family(okena_markdown::CODE_FONT)
                                    .children(lines.into_iter().map(|line| line.div)),
                            )
                            .child(
                                h_flex()
                                    .absolute()
                                    .top(px(4.0))
                                    .right(px(4.0))
                                    .pl(px(6.0))
                                    .gap(px(4.0))
                                    .bg(rgb(t.bg_secondary))
                                    .text_size(ui_text(11.0, cx))
                                    .text_color(rgb(t.text_muted))
                                    .when(!copied, |d| d.invisible().group_hover(group, |s| s.visible()))
                                    .children(language)
                                    .child(
                                        self.copy_button(
                                            SharedString::from(format!("chat-copy-{copy_key}")),
                                            copied,
                                            cx,
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.copy(copy_key.clone(), source.clone(), cx)
                                        })),
                                    ),
                            )
                            .into_any_element()
                    }
                    RenderedNode::Table { header, rows } => {
                        let lines = header.into_iter().chain(rows).map(|line| {
                            self.shown.extend(line.text_runs.into_iter().map(|run| (row, run)));
                            line.div
                        });
                        okena_markdown::ScrollingTable::new("table", lines).into_any_element()
                    }
                };
                // The id keeps how far a table is scrolled to that table.
                let id = SharedString::from(format!("chat-block-{key}-{idx}"));
                Some(div().id(id).w_full().pt(above).pb(below).child(block).into_any_element())
            })
            .collect()
    }

    /// Claude's question whether to switch models in a conversation that is
    /// cached for the current one.
    fn render_switch(&self, model: String, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx);
        card(&t)
            .child(card_heading("Claude has a question", &t, cx))
            .child(
                div()
                    .text_size(ui_text_md(cx))
                    .text_color(rgb(t.text_primary))
                    .child(format!("Switch to {model}?")),
            )
            .child(div().text_size(ui_text_ms(cx)).text_color(rgb(t.text_muted)).child(
                "Its next reply is slower and uses more tokens: it has to read the whole conversation again.",
            ))
            .child(
                h_flex()
                    .gap(px(8.0))
                    .child(
                        option_button("chat-switch-yes", format!("Switch to {model}"), false, &t, cx)
                            .on_click(cx.listener(|this, _, _, cx| this.answer_switch(true, cx))),
                    )
                    .child(
                        option_button("chat-switch-no", "Keep the current model", false, &t, cx)
                            .on_click(cx.listener(|this, _, _, cx| this.answer_switch(false, cx))),
                    ),
            )
            .into_any_element()
    }

    fn render_dialog(&mut self, dialog: ApiClaudeDialog, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx);
        let card = card(&t);

        if let Some(questions) = model::dialog_questions(&dialog) {
            let questions = Rc::new(questions);
            let lone = questions.len() == 1 && !questions[0].multi_select;
            let all_picked = questions.iter().all(|q| {
                self.picks.get(&(dialog.id.clone(), q.question.clone())).is_some_and(|p| !p.is_empty())
            });
            let dialog = Rc::new(dialog);
            let mut card = card.child(card_heading("Claude has a question", &t, cx));
            for (qi, q) in questions.iter().enumerate() {
                let picked = self.picks.get(&(dialog.id.clone(), q.question.clone())).cloned().unwrap_or_default();
                card = card
                    .child(div().text_size(ui_text_md(cx)).text_color(rgb(t.text_primary)).child(q.question.clone()))
                    .child(v_flex().gap(px(6.0)).children(q.options.iter().enumerate().map(|(oi, option)| {
                        let label = option.label.clone();
                        let (dialog, questions) = (dialog.clone(), questions.clone());
                        option_button(
                            format!("chat-q-{}-{qi}-{oi}", dialog.id),
                            format!("{} · {}", oi + 1, option.label),
                            picked.contains(&option.label),
                            &t,
                            cx,
                        )
                        .debug_selector(|| format!("chat-option-{qi}-{oi}"))
                        .when_some(option.description.clone().filter(|d| !d.is_empty()), |d, description| {
                            d.child(div().text_color(rgb(t.text_muted)).child(description))
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.pick(&dialog, &questions, qi, label.clone(), cx);
                        }))
                    })))
                    // Answered in words, and waiting for the other questions.
                    .children(picked.iter().filter(|p| !q.options.iter().any(|o| o.label == **p)).map(|words| {
                        div().text_size(ui_text_ms(cx)).text_color(rgb(t.text_primary)).child(format!("Your answer: {words}"))
                    }));
            }
            card = card.child(
                div()
                    .text_size(ui_text_ms(cx))
                    .text_color(rgb(t.text_muted))
                    .child("Or type your own answer in the message box"),
            );
            if !lone {
                let (dialog, questions) = (dialog.clone(), questions.clone());
                card = card.child(
                    h_flex().justify_end().child(
                        okena_ui::button::button_primary(format!("chat-q-submit-{}", dialog.id), "Answer", &t)
                            .when(!all_picked, |d| d.opacity(0.5))
                            .on_click(cx.listener(move |this, _, _, cx| this.submit_picks(&dialog, &questions, cx))),
                    ),
                );
            }
            return card.into_any_element();
        }

        let id = dialog.id.clone();
        let (allow, always, deny) = (id.clone(), id.clone(), id.clone());
        card.child(card_heading("Claude asks permission", &t, cx))
            .child(
                div()
                    .text_size(ui_text_md(cx))
                    .text_color(rgb(t.text_primary))
                    .child(model::dialog_summary(&dialog)),
            )
            .child(
                h_flex()
                    .gap(px(8.0))
                    .child(option_button(format!("chat-allow-{id}"), "Allow", false, &t, cx).on_click(cx.listener(
                        move |this, _, _, cx| this.decide(allow.clone(), ApiClaudeDecision::Allow { always: false }, cx),
                    )))
                    .child(option_button(format!("chat-always-{id}"), "Always allow", false, &t, cx).on_click(cx.listener(
                        move |this, _, _, cx| this.decide(always.clone(), ApiClaudeDecision::Allow { always: true }, cx),
                    )))
                    .child(option_button(format!("chat-deny-{id}"), "Deny", false, &t, cx).on_click(cx.listener(
                        move |this, _, _, cx| this.decide(deny.clone(), ApiClaudeDecision::Deny { message: None }, cx),
                    ))),
            )
            .into_any_element()
    }

    /// The message box: the bottom of the panel rather than a card on it, with
    /// one quiet line under the text.
    fn render_composer(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let activity = self.activity();
        let vim = self.composer.read(cx).vim_status(cx);
        let can_send = !self.sending && !self.composer.read(cx).value(cx).trim().is_empty();

        // Only what the conversation above does not already say.
        let mut status: Vec<String> = Vec::new();
        if matches!(activity, ChatActivity::Loading | ChatActivity::Unhooked | ChatActivity::NeedsYou) {
            status.push(activity.label().to_string());
        }
        if let Some(session) = &self.session {
            let running: Vec<&str> = session.running_subagents.iter().map(|a| a.agent_type.as_str()).collect();
            if !running.is_empty() {
                let s = if running.len() == 1 { "" } else { "s" };
                status.push(format!("{} subagent{s}: {}", running.len(), running.join(", ")));
            }
            // The others are listed above the box.
            let handed_over = queue::handed_over(session);
            if handed_over > 0 {
                status.push(format!("{handed_over} queued"));
            }
        }
        if self.editing.is_some() {
            status.push("Editing a queued message: Enter saves, Esc cancels".to_string());
        }
        status.extend(self.note.clone());

        let icon = |id: &'static str, icon: &'static str, tip: &'static str| {
            okena_ui::icon_button::icon_button_sized(id, icon, 24.0, 14.0, &t)
                .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        };

        v_flex()
            .w_full()
            .border_t_1()
            .border_color(rgb(t.border))
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(COLUMN))
                    .mx_auto()
                    .px(px(16.0))
                    .pt(px(8.0))
                    .pb(px(8.0))
                    .gap(px(4.0))
                    .child(
                        // One selection at a time: the copy key is for the last.
                        div()
                            .capture_any_mouse_down(cx.listener(|this, _, _, cx| {
                                this.clear_selection(cx);
                            }))
                            .child(self.composer.clone()),
                    )
                    .child(
                        h_flex()
                            .h(px(24.0))
                            .gap(px(10.0))
                            .text_size(ui_text_ms(cx))
                            .text_color(rgb(t.text_muted))
                            // Typing needs no label: the caret is a bar then.
                            .when_some(vim.filter(|(mode, _)| *mode != vim::Mode::Insert), |d, (mode, partial)| {
                                d.child(mode.label())
                                    .when(!partial.is_empty(), |d| d.child(partial))
                            })
                            .child(div().flex_1().min_w_0().truncate().child(status.join(" · ")))
                            .children(self.render_run_info(cx))
                            .when(activity == ChatActivity::Working, |d| {
                                d.child(
                                    icon("agent-chat-interrupt", "icons/stop.svg", "Interrupt (Esc)")
                                        .on_click(cx.listener(|this, _, _, cx| this.interrupt(cx))),
                                )
                            })
                            .when(dictation::AVAILABLE, |d| {
                                d.child(icon("agent-chat-dictate", "icons/mic.svg", "Dictate").on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.composer.update(cx, |composer, cx| composer.take_text(window, cx));
                                        dictation::start(window);
                                    },
                                )))
                            })
                            .child(
                                icon("agent-chat-send", "icons/send.svg", if self.editing.is_some() { "Save (Enter)" } else { "Send (Enter) · Shift+Enter for a new line" })
                                    .when(!can_send, |d| d.opacity(0.4))
                                    .on_click(cx.listener(|this, _, _, cx| this.send(cx))),
                            ),
                    ),
            )
    }

    /// What Claude runs with: how full its context is, the model, the effort and
    /// the permission mode. In a narrow column the last ones drop off, by
    /// wrapping to a line that is not shown.
    fn render_run_info(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        let t = theme(cx);
        let run = &self.session.as_ref()?.run;
        let item = |id: &'static str, tip: String| {
            h_flex()
                .id(id)
                .h(px(24.0))
                .flex_shrink_0()
                .whitespace_nowrap()
                .gap(px(5.0))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        };
        let used = model::context_used(run);
        let context = run.context_tokens.map(|tokens| match used.zip(run.context_window) {
            Some((used, window)) => item(
                "agent-chat-context",
                format!(
                    "Context: {} of {} tokens",
                    model::short_count(tokens),
                    model::short_count(window)
                ),
            )
            .child(context_ring(used, &t))
            .child(format!("{:.0}%", used * 100.0)),
            None => item("agent-chat-context", "Context in use".to_string())
                .child(format!("{} tokens", model::short_count(tokens))),
        });
        let model = run.model.as_ref().map(|id| {
            item("agent-chat-model", format!("Model: {id}. Change it with /model"))
                .child(model::model_label(id))
        });
        let effort = run.effort.as_ref().map(|effort| {
            item("agent-chat-effort", "Effort. Change it with /effort".to_string())
                .child(model::effort_label(effort))
        });
        let mode = run.permission_mode.as_ref().map(|mode| {
            item("agent-chat-mode", "Permission mode of the last message".to_string())
                .child(model::mode_label(mode))
        });
        let items: Vec<_> = [context, model, effort, mode].into_iter().flatten().collect();
        (!items.is_empty()).then(|| {
            h_flex()
                .h(px(24.0))
                .min_w_0()
                .flex_wrap()
                .overflow_hidden()
                .justify_end()
                .gap_x(px(12.0))
                .children(items)
        })
    }
}

/// What Claude waits on, above the message box.
fn card(t: &okena_core::theme::ThemeColors) -> Div {
    v_flex()
        .w_full()
        .gap(px(8.0))
        .p(px(12.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(rgb(t.border))
        .bg(rgb(t.bg_secondary))
}

fn card_heading(label: &'static str, t: &okena_core::theme::ThemeColors, cx: &App) -> Div {
    h_flex()
        .gap(px(6.0))
        .text_size(ui_text_ms(cx))
        .text_color(rgb(t.text_muted))
        .child(div().size(px(5.0)).rounded_full().bg(rgb(t.warning)))
        .child(label)
}

fn option_button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    selected: bool,
    t: &okena_core::theme::ThemeColors,
    cx: &App,
) -> Stateful<Div> {
    let hover = rgb(t.bg_hover);
    div()
        .id(id.into())
        .cursor_pointer()
        .px(px(8.0))
        .py(px(3.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(rgb(if selected { t.text_muted } else { t.border }))
        .bg(rgb(if selected { t.bg_hover } else { t.bg_primary }))
        .hover(move |s| s.bg(hover))
        .text_size(ui_text_ms(cx))
        .text_color(rgb(t.text_primary))
        .child(label.into())
}

/// A ring that fills clockwise as the context does, and turns to the warning
/// color when little is left.
fn context_ring(used: f32, t: &okena_core::theme::ThemeColors) -> impl IntoElement {
    const SIZE: f32 = 12.0;
    const WIDTH: f32 = 2.0;
    let track: Hsla = rgb(t.border).into();
    let filled: Hsla = rgb(if used >= 0.8 { t.warning } else { t.text_secondary }).into();
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let radius = px((SIZE - WIDTH) / 2.0);
            let at = |turn: f32| {
                let angle = (turn - 0.25) * std::f32::consts::TAU;
                bounds.center() + point(radius * angle.cos(), radius * angle.sin())
            };
            let mut arc = |turn: f32, color: Hsla| {
                // In two halves: an arc that ends where it starts is no arc.
                let mut path = PathBuilder::stroke(px(WIDTH));
                path.move_to(at(0.0));
                for end in [turn / 2.0, turn] {
                    path.arc_to(point(radius, radius), px(0.0), false, true, at(end));
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            };
            arc(1.0, track);
            if used > 0.0 {
                arc(used, filled);
            }
        },
    )
    .flex_shrink_0()
    .size(px(SIZE))
}

/// What the user said: a hairline box across the column, on the chat's own
/// ground.
fn user_box(t: &okena_core::theme::ThemeColors, cx: &App) -> Div {
    div()
        .w_full()
        .px(px(10.0))
        .py(px(8.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(rgb(t.border))
        .text_size(ui_text_md(cx))
        .text_color(rgb(t.text_primary))
}
