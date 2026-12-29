//! What the chat view shows, worked out from the daemon's Claude transcript
//! and session: pure, so every rule here is tested without a window.

use okena_core::claude_remote::{
    ApiClaudeDialog, ApiClaudeEntry, ApiClaudePromptOrigin, ApiClaudeRunInfo, ApiClaudeSession,
    ApiClaudeTranscriptPage,
};

/// The transcript as the view holds it: what the daemon has sent so far, and
/// where to ask for more.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct Transcript {
    pub entries: Vec<ApiClaudeEntry>,
    pub session_id: Option<String>,
    /// Byte offset to pass back for the next page.
    pub cursor: u64,
    /// Whether a page has arrived yet.
    pub loaded: bool,
}

impl Transcript {
    /// Take a page in. A reset or another session replaces what is held:
    /// the cursor counted from a file that is no longer the one being read.
    /// Returns whether anything changed.
    pub fn apply(&mut self, page: ApiClaudeTranscriptPage) -> bool {
        let replace = page.reset || page.session_id != self.session_id;
        let changed = replace || !page.entries.is_empty() || !self.loaded;
        if replace {
            self.entries = page.entries;
        } else {
            self.entries.extend(page.entries);
        }
        self.session_id = page.session_id;
        self.cursor = page.cursor;
        self.loaded = true;
        changed
    }

    /// The query for the next poll: new entries after the cursor, or the
    /// first page while nothing is held.
    pub fn query(&self) -> Vec<(&'static str, String)> {
        match (&self.session_id, self.loaded) {
            (Some(session), true) => vec![
                ("cursor", self.cursor.to_string()),
                ("session_id", session.clone()),
            ],
            _ => Vec::new(),
        }
    }
}

/// One tool call and, once it has come back, its result.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ToolCall {
    /// The transcript's `tool_use_id`, which its result names.
    pub id: String,
    pub name: String,
    pub summary: String,
    pub result: Option<ToolResult>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ToolResult {
    pub text: String,
    pub is_error: bool,
}

/// A tool call as an opened row lists it.
pub(crate) struct ToolLine<'a> {
    pub name: &'a str,
    pub summary: &'a str,
    /// The first line of its result, and whether that is an error.
    pub result: Option<(&'a str, bool)>,
}

impl ToolLine<'_> {
    pub fn text(&self) -> String {
        let result = self.result.map(|(line, _)| format!("\n{line}")).unwrap_or_default();
        format!("{} {}{result}", self.name, self.summary)
    }
}

pub(crate) fn tool_lines(calls: &[ToolCall]) -> Vec<ToolLine<'_>> {
    calls
        .iter()
        .map(|call| ToolLine {
            name: &call.name,
            summary: &call.summary,
            result: call
                .result
                .as_ref()
                .and_then(|r| Some((r.text.lines().find(|l| !l.trim().is_empty())?, r.is_error))),
        })
        .collect()
}

/// One row of the chat.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ChatRow {
    /// Something the user sent, typed in the terminal or sent from a client.
    User { key: String, text: String, from_client: bool },
    /// Claude's own words.
    Assistant { key: String, text: String },
    /// A run of tool calls with nothing said between them, folded into one
    /// line the user can open.
    Tools { key: String, calls: Vec<ToolCall> },
}

impl ChatRow {
    pub fn key(&self) -> &str {
        match self {
            Self::User { key, .. } | Self::Assistant { key, .. } | Self::Tools { key, .. } => key,
        }
    }
}

/// A message without the tags Claude Code wraps pasted text in, and without
/// the blank lines around it.
pub(crate) fn without_paste_tags(text: &str) -> String {
    let is_tag = |line: &str| {
        let line = line.trim();
        line == "</pasted_content>" || (line.starts_with("<pasted_content") && line.ends_with('>') && !line.contains("><"))
    };
    let lines: Vec<&str> = text.lines().filter(|line| !is_tag(line)).collect();
    lines.join("\n").trim_matches('\n').trim_end().to_string()
}

/// A long message cut to its start, `None` when it is short enough to show
/// whole. The brief okena opens a session with runs to pages.
pub(crate) fn shortened(text: &str) -> Option<String> {
    const LINES: usize = 6;
    const CHARS: usize = 480;
    // Some slack, so nothing folds only to hide a line or two.
    if text.lines().count() <= LINES + 3 && text.chars().count() <= CHARS + 160 {
        return None;
    }
    let start: String = text.lines().take(LINES).collect::<Vec<_>>().join("\n");
    let start: String = start.chars().take(CHARS).collect();
    Some(format!("{}…", start.trim_end()))
}

/// Transcript entries → chat rows. Consecutive tool calls share a row, each
/// result folded into its call. Keys come from the entries, not positions,
/// so a row keeps its key (and whether it is open) as the transcript grows.
pub(crate) fn chat_rows(entries: &[ApiClaudeEntry]) -> Vec<ChatRow> {
    let mut rows: Vec<ChatRow> = Vec::new();
    for entry in entries {
        match entry {
            ApiClaudeEntry::User { uuid, text, origin, .. } => {
                if text.trim().is_empty() {
                    continue;
                }
                rows.push(ChatRow::User {
                    key: format!("u:{uuid}:{}", rows.len()),
                    text: text.clone(),
                    from_client: *origin == ApiClaudePromptOrigin::Channel,
                });
            }
            ApiClaudeEntry::Assistant { uuid, text, .. } => {
                if text.trim().is_empty() {
                    continue;
                }
                rows.push(ChatRow::Assistant {
                    key: format!("a:{uuid}:{}", rows.len()),
                    text: text.clone(),
                });
            }
            ApiClaudeEntry::ToolUse { tool_use_id, name, summary, .. } => {
                push_call(
                    &mut rows,
                    ToolCall {
                        id: tool_use_id.clone(),
                        name: name.clone(),
                        summary: summary.clone(),
                        result: None,
                    },
                );
            }
            ApiClaudeEntry::ToolResult { tool_use_id, text, is_error, .. } => {
                let result = ToolResult { text: text.clone(), is_error: *is_error };
                let call = rows
                    .iter_mut()
                    .rev()
                    .filter_map(|row| match row {
                        ChatRow::Tools { calls, .. } => Some(calls),
                        _ => None,
                    })
                    .flat_map(|calls| calls.iter_mut().rev())
                    .find(|call| call.id == *tool_use_id && call.result.is_none());
                match call {
                    Some(call) => call.result = Some(result),
                    // Its call fell off the front of the first page.
                    None => push_call(
                        &mut rows,
                        ToolCall {
                            id: tool_use_id.clone(),
                            name: "Tool".to_string(),
                            summary: String::new(),
                            result: Some(result),
                        },
                    ),
                }
            }
        }
    }
    rows
}

/// Add a call to the tool row at the end, or start one.
fn push_call(rows: &mut Vec<ChatRow>, call: ToolCall) {
    match rows.last_mut() {
        Some(ChatRow::Tools { calls, .. }) => calls.push(call),
        _ => rows.push(ChatRow::Tools { key: format!("t:{}", call.id), calls: vec![call] }),
    }
}

/// One line for a run of tool calls: "Read 4 files, searched 2 patterns,
/// ran 1 command", in the order each kind first appears.
pub(crate) fn tools_summary(calls: &[ToolCall]) -> String {
    let mut counts: Vec<(&'static str, &'static str, &'static str, usize)> = Vec::new();
    for call in calls {
        let (verb, one, many) = tool_kind(&call.name);
        match counts.iter_mut().find(|(v, o, _, _)| *v == verb && *o == one) {
            Some(entry) => entry.3 += 1,
            None => counts.push((verb, one, many, 1)),
        }
    }
    let phrase = counts
        .iter()
        .map(|(verb, one, many, n)| {
            let noun = if *n == 1 { one } else { many };
            if noun.is_empty() {
                format!("{verb} {n}×")
            } else {
                format!("{verb} {n} {noun}")
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    let mut chars = phrase.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// The verb and nouns a tool's calls are counted under.
fn tool_kind(name: &str) -> (&'static str, &'static str, &'static str) {
    match name {
        "Read" | "NotebookRead" => ("read", "file", "files"),
        "Grep" | "Glob" | "LS" => ("searched", "pattern", "patterns"),
        "Bash" | "BashOutput" | "KillShell" => ("ran", "command", "commands"),
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => ("edited", "file", "files"),
        "Task" | "Agent" => ("started", "subagent", "subagents"),
        "WebFetch" | "WebSearch" => ("looked up", "page", "pages"),
        "TodoWrite" => ("updated", "todo list", "todo lists"),
        _ if name.starts_with("mcp__") => ("called", "tool", "tools"),
        _ => ("used", "tool", "tools"),
    }
}

/// What the agent is doing, for the chat's status line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChatActivity {
    Loading,
    NeedsYou,
    Working,
    Ready,
    /// Claude runs without okena's hooks, so busy and dialogs are unknown.
    Unhooked,
}

impl ChatActivity {
    /// From the daemon's Claude session and the activity okena tracks for
    /// the pane (`ApiProject::agent_activity`). The second is what says an
    /// agent without okena's hooks is working; a waiting dialog comes first.
    pub fn of(
        session: Option<&ApiClaudeSession>,
        pane: Option<okena_core::agent_activity::AgentActivity>,
    ) -> Self {
        use okena_core::agent_activity::AgentActivity as A;
        match (session, pane) {
            (None, _) => Self::Loading,
            (Some(s), _) if !s.dialogs.is_empty() => Self::NeedsYou,
            (Some(s), _) if s.busy == Some(true) => Self::Working,
            (Some(_), Some(A::Working)) => Self::Working,
            (Some(_), Some(A::NeedsInput | A::Blocked)) => Self::NeedsYou,
            (Some(s), Some(_)) if s.hooks_attached || s.busy.is_some() => Self::Ready,
            (Some(_), Some(A::Waiting | A::Done | A::ReadyForReview)) => Self::Ready,
            (Some(s), _) if !s.hooks_attached && s.busy.is_none() => Self::Unhooked,
            (Some(_), _) => Self::Ready,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Loading => "Connecting…",
            Self::NeedsYou => "Waiting for you",
            Self::Working => "Working",
            Self::Ready => "Ready",
            Self::Unhooked => "Running",
        }
    }
}

/// What a working agent is doing right now, for the working row: the tool
/// call still waiting for its result, else thinking.
pub(crate) fn current_step(rows: &[ChatRow]) -> String {
    if let Some(ChatRow::Tools { calls, .. }) = rows.last()
        && let Some(call) = calls.last().filter(|c| c.result.is_none())
    {
        let summary = call.summary.trim();
        let (verb, _, _) = tool_kind(&call.name);
        let verb = match verb {
            "ran" => "Running",
            "read" => "Reading",
            "searched" => "Searching",
            "edited" => "Editing",
            "started" => "Running a subagent",
            "looked up" => "Looking up",
            _ => "Using",
        };
        return if summary.is_empty() || summary == call.name {
            format!("{verb} {}", call.name)
        } else {
            format!("{verb} · {summary}")
        };
    }
    "Thinking…".to_string()
}

/// Whether the transcript already holds `sent` as the user's message after
/// the first `after` rows, so its pending bubble can go.
pub(crate) fn has_user_message(rows: &[ChatRow], after: usize, sent: &str) -> bool {
    rows.iter().skip(after).any(|row| matches!(row, ChatRow::User { text, .. } if text.trim() == sent.trim()))
}

/// A model by the name Claude goes by: `claude-opus-5-6` is "Opus 5.6". An id
/// of another shape is shown as it is.
pub(crate) fn model_label(id: &str) -> String {
    let Some((_, name)) = id.rsplit_once("claude-") else {
        return id.to_string();
    };
    let name = name.split(['[', '@', ':']).next().unwrap_or(name);
    let (version, words): (Vec<&str>, Vec<&str>) = name
        .split('-')
        // A date says when it was released, not which it is.
        .filter(|part| !part.is_empty() && !(part.len() == 8 && part.parse::<u32>().is_ok()))
        .partition(|part| part.bytes().all(|b| b.is_ascii_digit()));
    let words = words.into_iter().map(capitalized).collect::<Vec<_>>().join(" ");
    format!("{words} {}", version.join(".")).trim().to_string()
}

fn capitalized(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

pub(crate) fn effort_label(effort: &str) -> String {
    match effort {
        "xhigh" => "Extra high".to_string(),
        other => capitalized(other),
    }
}

/// A permission mode in words, `acceptEdits` as "Accept edits".
pub(crate) fn mode_label(mode: &str) -> String {
    let words = mode.chars().fold(String::new(), |mut words, c| {
        if c.is_uppercase() {
            words.push(' ');
        }
        words.extend(c.to_lowercase());
        words
    });
    match mode {
        "dontAsk" => "Don't ask".to_string(),
        // What the settings and the CLI call Claude's default.
        "default" => "Manual".to_string(),
        _ => capitalized(&words),
    }
}

/// How full the context is, from 0 to 1.
pub(crate) fn context_used(run: &ApiClaudeRunInfo) -> Option<f32> {
    let (tokens, window) = (run.context_tokens?, run.context_window.filter(|w| *w > 0)?);
    Some((tokens as f64 / window as f64).min(1.0) as f32)
}

/// "85k": a token count at a glance.
pub(crate) fn short_count(tokens: u64) -> String {
    match tokens {
        0..1_000 => tokens.to_string(),
        1_000..999_500 => format!("{}k", (tokens + 500) / 1_000),
        _ => format!("{:.1}M", tokens as f64 / 1e6).replace(".0M", "M"),
    }
}

/// "12s", "3m 04s": how long the agent has been at it.
pub(crate) fn elapsed_label(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else {
        format!("{}m {:02}s", secs / 60, secs % 60)
    }
}

/// One question of an `AskUserQuestion` dialog.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Question {
    pub question: String,
    pub header: Option<String>,
    pub multi_select: bool,
    pub options: Vec<QuestionOption>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct QuestionOption {
    pub label: String,
    pub description: Option<String>,
}

/// The questions a dialog asks, or `None` when it is not an
/// `AskUserQuestion` of the expected shape (it is then a permission prompt).
pub(crate) fn dialog_questions(dialog: &ApiClaudeDialog) -> Option<Vec<Question>> {
    if dialog.tool_name != "AskUserQuestion" {
        return None;
    }
    let questions = dialog.tool_input.get("questions")?.as_array()?;
    let parsed: Option<Vec<Question>> = questions
        .iter()
        .map(|q| {
            Some(Question {
                question: q.get("question")?.as_str()?.to_string(),
                header: q.get("header").and_then(|h| h.as_str()).map(str::to_string),
                multi_select: q.get("multiSelect").and_then(|m| m.as_bool()).unwrap_or(false),
                options: q
                    .get("options")?
                    .as_array()?
                    .iter()
                    .map(|o| {
                        Some(QuestionOption {
                            label: o.get("label")?.as_str()?.to_string(),
                            description: o
                                .get("description")
                                .and_then(|d| d.as_str())
                                .map(str::to_string),
                        })
                    })
                    .collect::<Option<Vec<_>>>()?,
            })
        })
        .collect();
    parsed.filter(|qs| !qs.is_empty())
}

/// `picks` (one list per question) with `text`, an answer in the user's own
/// words, added: to the first question that has none, else to the last.
pub(crate) fn answer_in_words(questions: &[Question], mut picks: Vec<Vec<String>>, text: &str) -> Vec<Vec<String>> {
    let at = picks.iter().position(Vec::is_empty).unwrap_or(picks.len().saturating_sub(1));
    if let (Some(question), Some(picked)) = (questions.get(at), picks.get_mut(at)) {
        if !question.multi_select {
            picked.clear();
        }
        picked.push(text.to_string());
    }
    picks
}

/// What a permission dialog asks to do, in one line: the tool and its most
/// telling argument.
pub(crate) fn dialog_summary(dialog: &ApiClaudeDialog) -> String {
    if dialog.tool_name == "ExitPlanMode" {
        let heading = dialog
            .tool_input
            .get("plan")
            .and_then(|p| p.as_str())
            .and_then(|plan| {
                plan.lines()
                    .map(|line| line.trim_start_matches('#').trim())
                    .find(|line| !line.is_empty())
            });
        return match heading {
            Some(heading) => format!("Plan: {heading}"),
            None => "Plan ready to approve".to_string(),
        };
    }
    const FIELDS: [&str; 7] = ["command", "file_path", "path", "url", "pattern", "query", "description"];
    let detail = FIELDS
        .iter()
        .find_map(|field| dialog.tool_input.get(*field).and_then(|v| v.as_str()))
        .filter(|v| !v.is_empty())
        .map(|v| v.split_whitespace().collect::<Vec<_>>().join(" "));
    match detail {
        Some(detail) => format!("{}: {detail}", dialog.tool_name),
        None => dialog.tool_name.clone(),
    }
}

/// A slash command the message box offers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SlashCommand {
    /// Without the slash.
    pub name: String,
    pub description: String,
    /// What can follow it, as its author wrote it: `[pr] [--dry]`. Empty when
    /// it says nothing.
    pub argument_hint: String,
    /// It opens a picker or a screen in Claude's terminal, so the chat makes
    /// way for that.
    pub in_terminal: bool,
}

/// What a message that is one of Claude's own commands does, for those that
/// don't just run a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LocalCommand {
    /// It opens a screen in the terminal.
    OpensScreen,
    /// Claude carries it out at once and prints a line: `/model opus`.
    Answers,
}

impl LocalCommand {
    pub fn of(message: &str, commands: &[SlashCommand]) -> Option<Self> {
        let message = message.trim();
        let (name, args) = message.split_once(char::is_whitespace).unwrap_or((message, ""));
        let name = name.strip_prefix('/')?;
        // Given what to do, these three need no screen.
        if matches!(name, "model" | "effort" | "mcp") && !args.is_empty() {
            return Some(Self::Answers);
        }
        commands.iter().any(|c| c.in_terminal && c.name == name).then_some(Self::OpensScreen)
    }
}

/// What Claude's screen says about a command it was just sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CommandReply {
    /// It asks whether to switch to this model, "Yes" being selected: the
    /// conversation is cached for the current one.
    ConfirmModel(String),
    /// What it printed when it was done.
    Done(String),
}

/// Read Claude's reply to `command` off its `screen`; `None` while there is
/// none, or one this does not know.
pub(crate) fn command_reply(screen: &str, command: &str) -> Option<CommandReply> {
    let lines: Vec<&str> = screen.lines().map(str::trim).collect();
    if let Some(at) = lines.iter().rposition(|line| *line == "Switch model?") {
        let asked = &lines[at..];
        let model = asked
            .iter()
            .filter_map(|line| line.strip_prefix('❯')?.trim_start().strip_prefix("1. Yes, switch to "))
            .next()?;
        return asked
            .iter()
            .any(|line| line.starts_with("enter to confirm"))
            .then(|| CommandReply::ConfirmModel(model.to_string()));
    }
    let echoed = |line: &&str| line.strip_prefix('❯').is_some_and(|said| said.trim() == command.trim());
    let mut after = lines[lines.iter().rposition(echoed)? + 1..].iter();
    let mut reply = after.next()?.strip_prefix('⎿')?.trim().to_string();
    // A long one wraps, up to the blank line below it.
    for line in after.take_while(|line| !line.is_empty()) {
        reply.push(' ');
        reply.push_str(line);
    }
    Some(CommandReply::Done(reply))
}

/// Claude Code's own commands that make sense from a chat.
const BUILTIN_COMMANDS: &[(&str, &str, bool)] = &[
    ("clear", "Start a new conversation", false),
    ("compact", "Summarise the conversation to free context", false),
    ("context", "Show how much context is used", false),
    ("review", "Review a pull request", false),
    ("code-review", "Review the current changes for bugs", false),
    ("security-review", "Review the current changes for security problems", false),
    ("simplify", "Clean up the current changes", false),
    ("loop", "Run a prompt again and again", false),
    ("schedule", "Set up a task that runs in the cloud on a schedule", false),
    ("debug", "Turn on debug logging for this session", false),
    ("init", "Write a CLAUDE.md for this project", false),
    ("todos", "List the current todo items", false),
    ("usage", "Show plan usage limits", false),
    ("export", "Export the conversation", false),
    ("model", "Pick the model", true),
    ("effort", "Pick how much Claude thinks", true),
    ("permissions", "Allow or deny tools", true),
    ("agents", "Manage subagents", true),
    ("mcp", "Manage MCP servers. /mcp reconnect all runs from here", true),
    ("memory", "Edit memory files", true),
    ("resume", "Resume an earlier conversation", true),
    ("rewind", "Go back to an earlier point", true),
    ("status", "Show version, model and account", true),
    ("config", "Open settings", true),
    ("help", "List every command", true),
];

pub(crate) fn builtin_commands() -> Vec<SlashCommand> {
    BUILTIN_COMMANDS
        .iter()
        .map(|(name, description, in_terminal)| SlashCommand {
            name: name.to_string(),
            description: description.to_string(),
            argument_hint: builtin_argument_hint(name).to_string(),
            in_terminal: *in_terminal,
        })
        .collect()
}

/// What can follow one of Claude Code's own commands, for those that take more
/// than a choice.
fn builtin_argument_hint(command: &str) -> &'static str {
    match command {
        "compact" => "<optional custom summarization instructions>",
        "loop" => "[interval] [prompt]",
        "code-review" => "[low|medium|high|xhigh|max] [--comment] [--fix] [pr|branch|path]",
        _ => "",
    }
}

/// What can follow the command that is all there is to `text`, until something
/// does. Only at the start of the message, as Claude runs no other.
pub(crate) fn argument_hint<'a>(text: &str, commands: &'a [SlashCommand]) -> Option<&'a str> {
    let name = text.strip_prefix('/')?.trim_end_matches(' ');
    let command = commands.iter().find(|c| c.name == name)?;
    Some(command.argument_hint.as_str()).filter(|hint| !hint.is_empty())
}

/// What can follow a command: a heading, and each choice with what it means.
type Choices = (&'static str, &'static [(&'static str, &'static str)]);

/// Claude saves both as the default too; it has no way to pick for one session.
const MODELS: Choices = (
    "Model, for new sessions too",
    &[
        ("opus", "Claude Code's current Opus"),
        ("sonnet", "Claude Code's current Sonnet"),
        ("haiku", "Claude Code's current Haiku"),
        ("fable", "Claude Code's current Fable"),
        ("opus[1m]", "Opus with room for 1 million tokens"),
        ("opusplan", "Opus to plan, Sonnet to carry it out"),
        ("default", "What your account starts with"),
    ],
);
const EFFORTS: Choices = (
    "Effort, for new sessions too",
    &[
        ("low", "The quickest, for simple work"),
        ("medium", "Less thinking than high"),
        ("high", "More thinking, for harder work"),
        ("xhigh", "More still"),
        ("max", "The most, for this session only"),
        ("auto", "What the model starts with"),
    ],
);

pub(crate) fn choices(command: &str) -> Option<Choices> {
    match command {
        "model" => Some(MODELS),
        "effort" => Some(EFFORTS),
        _ => None,
    }
}

/// The first word after a command that has [`choices`], with the caret at its
/// end: the command, where the word starts, and the word. Only for a message
/// that starts with the command, as Claude runs no other.
pub(crate) fn choice_word(text: &str, caret: usize) -> Option<(&str, usize, &str)> {
    let (before, after) = text.split_at_checked(caret)?;
    let (command, word) = before.strip_prefix('/')?.split_once(' ')?;
    (after.trim().is_empty() && !word.contains(char::is_whitespace)).then_some((command, caret - word.len(), word))
}

/// The `/word` the caret is at the end of: where its slash is, and the word.
/// Anywhere in the message, but only as a word of its own, so not in a path.
pub(crate) fn slash_word(text: &str, caret: usize) -> Option<(usize, &str)> {
    let (before, after) = text.split_at_checked(caret)?;
    if after.chars().next().is_some_and(|c| !c.is_whitespace()) {
        return None;
    }
    let start = before.rfind(char::is_whitespace).map_or(0, |at| {
        at + before[at..].chars().next().map_or(0, char::len_utf8)
    });
    let word = before[start..].strip_prefix('/')?;
    (!word.contains('/')).then_some((start, word))
}

/// The places in `commands` of those that `word` may mean, the likeliest
/// first: names that start with it, then those with a part that does
/// (`slack:standup` for "st"), then those that hold it, then those that hold
/// its letters in order.
pub(crate) fn matching_commands(word: &str, commands: &[SlashCommand]) -> Vec<usize> {
    let word = word.to_lowercase();
    let rank = |name: &str| {
        let name = name.to_lowercase();
        if name.starts_with(&word) {
            return Some(0);
        }
        if name.split([':', '-', '_']).any(|part| part.starts_with(&word)) {
            return Some(1);
        }
        if name.contains(&word) {
            return Some(2);
        }
        let mut letters = name.chars();
        word.chars().all(|c| letters.any(|l| l == c)).then_some(3)
    };
    let mut found: Vec<(u8, usize)> =
        commands.iter().enumerate().filter_map(|(at, c)| Some((rank(&c.name)?, at))).collect();
    found.sort();
    found.into_iter().map(|(_, at)| at).collect()
}

/// The user's and the project's own commands, as Claude offers them: the
/// `commands` and `skills` of the project and of `claude_dir`, then those of
/// the plugins that are on.
pub(crate) fn read_own_commands(
    claude_dir: &std::path::Path,
    project: Option<&std::path::Path>,
) -> Vec<SlashCommand> {
    let mut found = Vec::new();
    let mut add = |dir: &std::path::Path, prefix: &str| {
        let commands = read_custom_commands(&[dir.join("commands")]);
        for mut command in commands.into_iter().chain(read_skills(&dir.join("skills"))) {
            command.name.insert_str(0, prefix);
            if !found.iter().any(|c: &SlashCommand| c.name == command.name) {
                found.push(command);
            }
        }
    };
    if let Some(project) = project {
        add(&project.join(".claude"), "");
    }
    add(claude_dir, "");
    for (name, dir) in enabled_plugins(claude_dir, project) {
        add(&dir, &format!("{name}:"));
    }
    found
}

/// Each folder with a `SKILL.md` is a skill named after the folder, unless it
/// says only Claude may use it.
fn read_skills(dir: &std::path::Path) -> Vec<SlashCommand> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut skills: Vec<SlashCommand> = entries
        .flatten()
        .filter_map(|entry| {
            let text = std::fs::read_to_string(entry.path().join("SKILL.md")).ok()?;
            if front_matter(&text, "user-invocable").as_deref() == Some("false") {
                return None;
            }
            Some(SlashCommand {
                name: entry.file_name().to_str()?.to_string(),
                description: command_description(&text),
                argument_hint: command_argument_hint(&text),
                in_terminal: false,
            })
        })
        .collect();
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    skills
}

/// The plugins that are on, by name, and the folder each is installed in.
fn enabled_plugins(
    claude_dir: &std::path::Path,
    project: Option<&std::path::Path>,
) -> Vec<(String, std::path::PathBuf)> {
    let read = |path: &str| {
        std::fs::read_to_string(claude_dir.join(path))
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .unwrap_or_default()
    };
    let settings = read("settings.json");
    let installed = read("plugins/installed_plugins.json");
    let Some(plugins) = installed.get("plugins").and_then(|p| p.as_object()) else {
        return Vec::new();
    };
    plugins
        .iter()
        .filter(|(id, _)| {
            settings.get("enabledPlugins").and_then(|on| on.get(id.as_str())?.as_bool()) != Some(false)
        })
        .filter_map(|(id, installs)| {
            let here = installs.as_array()?.iter().find(|install| {
                // Installed for everything, or for this project.
                install.get("projectPath").and_then(|p| p.as_str()).is_none_or(|path| {
                    project.is_some_and(|project| project == std::path::Path::new(path))
                })
            })?;
            let name = id.split('@').next()?.to_string();
            Some((name, here.get("installPath")?.as_str()?.into()))
        })
        .collect()
}

/// Custom commands in Claude's `commands` folders: each `*.md` is a command
/// named after the file, a subfolder adds `folder:` in front. The
/// description is the front matter's `description:`, else the first line.
pub(crate) fn read_custom_commands(dirs: &[std::path::PathBuf]) -> Vec<SlashCommand> {
    fn walk(dir: &std::path::Path, prefix: &str, out: &mut Vec<SlashCommand>, depth: usize) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else { continue };
            if path.is_dir() {
                if depth < 2 {
                    walk(&path, &format!("{prefix}{stem}:"), out, depth + 1);
                }
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            let name = format!("{prefix}{stem}");
            if out.iter().any(|c| c.name == name) {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            out.push(SlashCommand {
                name,
                description: command_description(&text),
                argument_hint: command_argument_hint(&text),
                in_terminal: false,
            });
        }
    }
    let mut out = Vec::new();
    for dir in dirs {
        walk(dir, "", &mut out, 0);
    }
    out
}

/// The value of `key` in a Markdown file's front matter, on one line or as a
/// block below it.
fn front_matter(text: &str, key: &str) -> Option<String> {
    let mut lines = text.strip_prefix("---")?.lines().skip(1).take_while(|line| line.trim() != "---");
    let value = lines.find_map(|line| line.strip_prefix(key)?.strip_prefix(':'))?.trim();
    if !value.is_empty() && !value.starts_with(['>', '|']) {
        // The pair around it, not a quote that is the value's own.
        let unquoted = ['"', '\''].iter().find_map(|q| value.strip_prefix(*q)?.strip_suffix(*q));
        return Some(unquoted.unwrap_or(value).to_string());
    }
    let block: Vec<&str> = lines.take_while(|line| line.starts_with(' ')).map(str::trim).collect();
    Some(block.join(" "))
}

fn command_argument_hint(text: &str) -> String {
    front_matter(text, "argument-hint").unwrap_or_default()
}

fn command_description(text: &str) -> String {
    let mut lines = text.lines();
    if text.starts_with("---") {
        if let Some(description) = front_matter(text, "description").filter(|d| !d.is_empty()) {
            return description;
        }
        let _ = lines.by_ref().skip(1).find(|line| line.trim() == "---");
    }
    lines
        .map(|l| l.trim().trim_start_matches('#').trim())
        .find(|l| !l.is_empty())
        .unwrap_or("Custom command")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn what_claude_runs_with_reads_as_words() {
        for (id, label) in [
            ("claude-opus-5-6", "Opus 5.6"),
            ("claude-opus-5-6[1m]", "Opus 5.6"),
            ("claude-haiku-4-5-20251001", "Haiku 4.5"),
            ("claude-3-5-sonnet-20241022", "Sonnet 3.5"),
            ("us.anthropic.claude-sonnet-5-6", "Sonnet 5.6"),
            ("glm-4.7", "glm-4.7"),
        ] {
            assert_eq!(model_label(id), label);
        }
        for (mode, label) in [
            ("default", "Manual"),
            ("acceptEdits", "Accept edits"),
            ("bypassPermissions", "Bypass permissions"),
            ("dontAsk", "Don't ask"),
            ("auto", "Auto"),
        ] {
            assert_eq!(mode_label(mode), label);
        }
        assert_eq!(effort_label("high"), "High");
        assert_eq!(effort_label("xhigh"), "Extra high");
        for (count, label) in [(812, "812"), (84_532, "85k"), (999_700, "1M"), (1_250_000, "1.2M")] {
            assert_eq!(short_count(count), label);
        }
    }

    #[test]
    fn the_context_has_a_share_only_when_its_size_is_known() {
        let run = |tokens, window| ApiClaudeRunInfo {
            context_tokens: tokens,
            context_window: window,
            ..Default::default()
        };
        assert_eq!(context_used(&run(Some(50_000), Some(200_000))), Some(0.25));
        assert_eq!(context_used(&run(Some(300_000), Some(200_000))), Some(1.0));
        assert_eq!(context_used(&run(Some(50_000), None)), None);
        assert_eq!(context_used(&run(None, Some(200_000))), None);
    }

    fn user(uuid: &str, text: &str) -> ApiClaudeEntry {
        ApiClaudeEntry::User {
            uuid: uuid.into(),
            timestamp: None,
            text: text.into(),
            origin: ApiClaudePromptOrigin::Terminal,
        }
    }
    fn said(uuid: &str, text: &str) -> ApiClaudeEntry {
        ApiClaudeEntry::Assistant { uuid: uuid.into(), timestamp: None, text: text.into() }
    }
    fn tool(id: &str, name: &str) -> ApiClaudeEntry {
        ApiClaudeEntry::ToolUse {
            uuid: format!("u{id}"),
            timestamp: None,
            tool_use_id: id.into(),
            name: name.into(),
            summary: format!("{name} {id}"),
        }
    }
    fn result(id: &str, text: &str) -> ApiClaudeEntry {
        ApiClaudeEntry::ToolResult {
            uuid: format!("r{id}"),
            timestamp: None,
            tool_use_id: id.into(),
            text: text.into(),
            is_error: false,
        }
    }
    fn page(session: &str, entries: Vec<ApiClaudeEntry>, cursor: u64, reset: bool) -> ApiClaudeTranscriptPage {
        ApiClaudeTranscriptPage {
            session_id: Some(session.into()),
            entries,
            cursor,
            start: 0,
            reset,
        }
    }

    #[test]
    fn tool_calls_between_words_fold_into_one_row_with_their_results() {
        let rows = chat_rows(&[
            user("1", "fix it"),
            said("2", "Looking"),
            tool("a", "Read"),
            result("a", "ok"),
            tool("b", "Grep"),
            tool("c", "Read"),
            result("c", "ok c"),
            result("b", "found"),
            said("3", "Found it"),
            tool("d", "Bash"),
        ]);
        assert_eq!(rows.len(), 5);
        let ChatRow::Tools { calls, key } = &rows[2] else { panic!("tools row") };
        assert_eq!(key, "t:a");
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[1].result.as_ref().map(|r| r.text.as_str()), Some("found"));
        assert_eq!(calls[2].result.as_ref().map(|r| r.text.as_str()), Some("ok c"));
        assert!(matches!(&rows[4], ChatRow::Tools { calls, .. } if calls[0].result.is_none()));
    }

    #[test]
    fn a_result_whose_call_was_cut_off_still_shows() {
        let rows = chat_rows(&[result("gone", "late"), said("1", "next")]);
        let ChatRow::Tools { calls, .. } = &rows[0] else { panic!("tools row") };
        assert_eq!(calls[0].result.as_ref().map(|r| r.text.as_str()), Some("late"));
    }

    #[test]
    fn blank_words_make_no_row() {
        assert!(chat_rows(&[said("1", "  "), user("2", "")]).is_empty());
    }

    #[test]
    fn the_summary_counts_each_kind_in_order() {
        let rows = chat_rows(&[
            tool("a", "Read"),
            tool("b", "Read"),
            tool("c", "Grep"),
            tool("d", "Bash"),
            tool("e", "Read"),
        ]);
        let ChatRow::Tools { calls, .. } = &rows[0] else { panic!() };
        assert_eq!(tools_summary(calls), "Read 3 files, searched 1 pattern, ran 1 command");
    }

    #[test]
    fn a_page_appends_until_the_session_changes_or_resets() {
        let mut t = Transcript::default();
        assert!(t.query().is_empty(), "first poll asks for the first page");
        assert!(t.apply(page("s", vec![said("1", "a")], 10, true)));
        assert_eq!(t.query(), vec![("cursor", "10".into()), ("session_id", "s".into())]);
        assert!(!t.apply(page("s", vec![], 10, false)), "an empty page changes nothing");
        t.apply(page("s", vec![said("2", "b")], 20, false));
        assert_eq!(t.entries.len(), 2);
        t.apply(page("s2", vec![said("3", "c")], 5, false));
        assert_eq!(t.entries.len(), 1, "another session starts over");
        t.apply(page("s2", vec![said("4", "d")], 7, true));
        assert_eq!(t.entries.len(), 1, "a reset starts over");
    }

    fn dialog(tool_name: &str, input: serde_json::Value) -> ApiClaudeDialog {
        ApiClaudeDialog {
            id: "d1".into(),
            tool_name: tool_name.into(),
            tool_input: input,
            permission_suggestions: vec![],
            created_at_ms: 0,
        }
    }

    #[test]
    fn an_ask_dialog_reads_as_questions_and_anything_else_as_a_permission() {
        let ask = dialog(
            "AskUserQuestion",
            json!({"questions": [{"question": "Which?", "header": "Pick", "multiSelect": false,
                "options": [{"label": "A", "description": "first"}, {"label": "B"}]}]}),
        );
        let qs = dialog_questions(&ask).expect("questions");
        assert_eq!(qs[0].options[1].label, "B");
        assert_eq!(qs[0].options[0].description.as_deref(), Some("first"));

        let bash = dialog("Bash", json!({"command": "cargo   test\n-p x"}));
        assert_eq!(dialog_questions(&bash), None);
        assert_eq!(dialog_summary(&bash), "Bash: cargo test -p x");
        let plan = dialog("ExitPlanMode", json!({"plan": "\n## Ship it\nsteps"}));
        assert_eq!(dialog_summary(&plan), "Plan: Ship it");
    }

    #[test]
    fn words_answer_the_first_question_without_an_answer() {
        let question = |multi_select| Question {
            question: "?".into(),
            header: None,
            multi_select,
            options: Vec::new(),
        };
        let own = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let two = [question(false), question(true)];
        assert_eq!(answer_in_words(&two, vec![own(&[]), own(&[])], "x"), [own(&["x"]), own(&[])]);
        assert_eq!(answer_in_words(&two, vec![own(&["a"]), own(&[])], "x"), [own(&["a"]), own(&["x"])]);
        // All answered: more for a multiple choice, instead of a single one.
        assert_eq!(answer_in_words(&two, vec![own(&["a"]), own(&["b"])], "x"), [own(&["a"]), own(&["b", "x"])]);
        assert_eq!(answer_in_words(&two[..1], vec![own(&["a"])], "x"), [own(&["x"])]);
    }

    #[test]
    fn activity_puts_a_waiting_dialog_first() {
        let mut s: ApiClaudeSession = serde_json::from_value(json!({
            "terminal_id": "t", "has_transcript": true, "hooks_attached": true,
            "channel_attached": false, "queued_prompts": 0, "dialogs": [], "busy": true,
        }))
        .unwrap();
        assert_eq!(ChatActivity::of(Some(&s), None), ChatActivity::Working);
        s.dialogs.push(dialog("Bash", json!({})));
        assert_eq!(ChatActivity::of(Some(&s), None), ChatActivity::NeedsYou);
        assert_eq!(ChatActivity::of(None, None), ChatActivity::Loading);
    }

    #[test]
    fn an_unhooked_agent_reads_by_its_pane_activity() {
        use okena_core::agent_activity::AgentActivity as A;
        let s: ApiClaudeSession = serde_json::from_value(json!({
            "terminal_id": "t", "has_transcript": true, "hooks_attached": false,
            "channel_attached": false, "queued_prompts": 0, "dialogs": [],
        }))
        .unwrap();
        assert_eq!(ChatActivity::of(Some(&s), Some(A::Working)), ChatActivity::Working);
        assert_eq!(ChatActivity::of(Some(&s), Some(A::NeedsInput)), ChatActivity::NeedsYou);
        assert_eq!(ChatActivity::of(Some(&s), Some(A::Waiting)), ChatActivity::Ready);
        assert_eq!(ChatActivity::of(Some(&s), None), ChatActivity::Unhooked);
    }

    #[test]
    fn the_step_is_the_call_still_running_else_thinking() {
        let mut rows = chat_rows(&[said("1", "ok"), tool("a", "Bash")]);
        assert_eq!(current_step(&rows), "Running · Bash a");
        rows = chat_rows(&[tool("a", "Bash"), result("a", "done")]);
        assert_eq!(current_step(&rows), "Thinking…");
        assert_eq!(elapsed_label(7), "7s");
        assert_eq!(elapsed_label(184), "3m 04s");
        let rows = chat_rows(&[user("1", "old"), said("2", "x"), user("3", "go on")]);
        assert!(has_user_message(&rows, 2, "go on "));
        assert!(!has_user_message(&rows, 3, "go on"));
    }

    #[test]
    fn a_slash_word_is_found_where_the_caret_is() {
        assert_eq!(slash_word("/", 1), Some((0, "")));
        assert_eq!(slash_word("do it like /du", 14), Some((11, "du")));
        assert_eq!(slash_word("één\n/co", 9), Some((6, "co")));
        assert_eq!(slash_word("/co now", 3), Some((0, "co")));
        assert_eq!(slash_word("/co now", 7), None, "past the word");
        assert_eq!(slash_word("/compact", 3), None, "inside the word");
        assert_eq!(slash_word("see /usr/bin", 12), None, "a path");
        assert_eq!(slash_word("and/or", 6), None);
    }

    #[test]
    fn a_choice_is_the_first_word_after_the_command_itself() {
        assert_eq!(choice_word("/model ", 7), Some(("model", 7, "")));
        assert_eq!(choice_word("/model op", 9), Some(("model", 7, "op")));
        assert_eq!(choice_word("/model", 6), None);
        assert_eq!(choice_word("/model op x", 11), None);
        assert_eq!(choice_word("/model op x", 9), None);
        assert_eq!(choice_word("try /model op", 13), None, "Claude would not run it");
    }

    #[test]
    fn a_command_that_says_what_to_do_opens_no_screen() {
        let commands = builtin_commands();
        let of = |message: &str| LocalCommand::of(message, &commands);
        for message in ["/model", "/effort ", "/mcp", "/config", "/resume abc"] {
            assert_eq!(of(message), Some(LocalCommand::OpensScreen), "{message}");
        }
        for message in ["/model opus", "/effort high", "/mcp reconnect all"] {
            assert_eq!(of(message), Some(LocalCommand::Answers), "{message}");
        }
        for message in ["/compact", "/clear", "use /model opus", "hello"] {
            assert_eq!(of(message), None, "{message}");
        }
    }

    /// Claude Code 2.1.352's own screens.
    #[test]
    fn claudes_reply_to_a_command_is_read_off_its_screen() {
        let asks = "❯ hi there\n\n⏺ pong\n\n▔▔▔▔▔▔▔▔\n  Switch model?\n  \
            Your next response will be slower and use more tokens\n\n  \
            This conversation is cached for the current model. Switching to Opus 5.5 means the full history gets re-read.\n\n  \
            ❯ 1. Yes, switch to Opus 5.5\n    2. No, go back\n\n  enter to confirm · esc to cancel\n";
        let model = |name: &str| Some(CommandReply::ConfirmModel(name.into()));
        let done = |said: &str| Some(CommandReply::Done(said.into()));
        assert_eq!(command_reply(asks, "/model opus"), model("Opus 5.5"));
        // On "No", Enter would not mean yes.
        let on_no = asks.replace("❯ 1.", "  1.").replace("  2.", "❯ 2.");
        assert_eq!(command_reply(&on_no, "/model opus"), None);

        let kept = "❯ /model opus\n  ⎿  Kept model as Sonnet 5.5\n\n────\n❯\n────\n";
        assert_eq!(command_reply(kept, "/model opus"), done("Kept model as Sonnet 5.5"));
        assert_eq!(command_reply(kept, "/model haiku"), None);
        let wrapped = "❯ /effort high\n  ⎿  Set effort level to high (saved as your\n     default for new sessions)\n\n❯\n";
        assert_eq!(
            command_reply(wrapped, "/effort high"),
            done("Set effort level to high (saved as your default for new sessions)")
        );
        // Sent again and still in the box: the reply above is to the last one.
        let again = format!("{kept}❯ /model opus\n────\n");
        assert_eq!(command_reply(&again, "/model opus"), None);
    }

    #[test]
    fn commands_are_matched_loosely_and_the_likeliest_first() {
        let commands: Vec<SlashCommand> =
            ["debug", "slack:standup", "schedule", "duplicate-detection", "clear", "stats"]
                .map(|name| SlashCommand { name: name.into(), ..Default::default() })
                .into();
        let names = |word: &str| -> Vec<&str> {
            matching_commands(word, &commands).into_iter().map(|at| commands[at].name.as_str()).collect()
        };
        assert_eq!(names("du"), ["duplicate-detection", "slack:standup", "schedule", "debug"]);
        assert_eq!(names("ST"), ["stats", "slack:standup"]);
        assert_eq!(names("").len(), commands.len());
        assert!(names("xyz").is_empty());
    }

    #[test]
    fn skills_and_plugins_are_offered_as_claude_names_them() {
        let dir = tempfile::tempdir().unwrap();
        let write = |path: &str, text: &str| {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("home/skills/tidy/SKILL.md", "---\nname: tidy\ndescription: >\n  Tidy up\n  the code\n---\nBody");
        write("home/skills/hidden/SKILL.md", "---\nuser-invocable: false\n---\nBody");
        write("project/.claude/skills/tidy/SKILL.md", "---\ndescription: Ours\n---\n");
        write("on/commands/standup.md", "---\ndescription: Stand up\n---\n");
        write("off/commands/no.md", "No");
        write("other/commands/no.md", "No");
        write("home/settings.json", r#"{"enabledPlugins":{"slack@x":true,"off@x":false}}"#);
        let at = |name: &str| dir.path().join(name).to_str().unwrap().to_string();
        write(
            "home/plugins/installed_plugins.json",
            &json!({"plugins": {
                "slack@x": [{"installPath": at("on")}],
                "off@x": [{"installPath": at("off")}],
                "other@x": [{"installPath": at("other"), "projectPath": "/elsewhere"}],
            }})
            .to_string(),
        );
        let list = |project: Option<&std::path::Path>| -> Vec<(String, String)> {
            read_own_commands(&dir.path().join("home"), project)
                .into_iter()
                .map(|c| (c.name, c.description))
                .collect()
        };
        let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
        assert_eq!(list(None), [pair("tidy", "Tidy up the code"), pair("slack:standup", "Stand up")]);
        assert_eq!(list(Some(&dir.path().join("project")))[0], pair("tidy", "Ours"));
    }

    #[test]
    fn custom_commands_are_read_with_their_descriptions() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("ship.md"), "---\ndescription: \"Ship it\"\n---\nBody").unwrap();
        std::fs::create_dir(dir.path().join("git")).unwrap();
        std::fs::write(dir.path().join("git/sync.md"), "# Sync the branch\nmore").unwrap();
        std::fs::write(dir.path().join("notes.txt"), "not a command").unwrap();
        let found = read_custom_commands(&[dir.path().to_path_buf()]);
        let pairs: Vec<_> = found.iter().map(|c| (c.name.as_str(), c.description.as_str())).collect();
        assert_eq!(pairs, [("git:sync", "Sync the branch"), ("ship", "Ship it")]);
    }

    #[test]
    fn a_command_says_what_can_follow_it_until_something_does() {
        let dir = tempfile::tempdir().unwrap();
        let write = |path: &str, text: &str| {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("skills/qa-round/SKILL.md", "---\nargument-hint: \"[newest|pr:4533] [--dry]\"\n---\n");
        write("skills/plain/SKILL.md", "---\ndescription: Takes nothing\n---\n");
        // YAML reads this one as a list; Claude shows it as written.
        write("commands/new.md", "---\nargument-hint: [bolt-js | bolt-python]\n---\n");
        write("commands/credit.md", "---\nargument-hint: \"<verb>, e.g. 'credit Acme'\"\n---\n");
        let commands = read_own_commands(dir.path(), None);
        let hint = |text: &str| argument_hint(text, &commands);

        assert_eq!(hint("/qa-round"), Some("[newest|pr:4533] [--dry]"));
        assert_eq!(hint("/qa-round "), Some("[newest|pr:4533] [--dry]"));
        assert_eq!(hint("/new "), Some("[bolt-js | bolt-python]"));
        assert_eq!(hint("/credit "), Some("<verb>, e.g. 'credit Acme'"));
        for text in ["", "/", "/qa", "/qa-round n", "/qa-round\n", "then /qa-round ", "/plain ", "/unknown "] {
            assert_eq!(hint(text), None, "{text:?}");
        }
    }

    #[test]
    fn only_a_long_message_folds() {
        assert_eq!(shortened("one\ntwo"), None);
        assert_eq!(shortened(&"line\n".repeat(9)), None);
        assert_eq!(shortened(&"line\n".repeat(30)).unwrap().lines().count(), 6);
        assert_eq!(shortened(&"é".repeat(2000)).unwrap().chars().count(), 481);
    }

    #[test]
    fn pasted_text_shows_without_its_tags() {
        assert_eq!(without_paste_tags("\n\n<pasted_content id=\"3ae4\">\nhello\n  there\n</pasted_content>\n"), "hello\n  there");
        assert_eq!(without_paste_tags("look:\n<pasted_content id=\"1\">\nx\n</pasted_content>\nfix it"), "look:\nx\nfix it");
        assert_eq!(without_paste_tags("the <pasted_content> tag"), "the <pasted_content> tag");
    }
}
