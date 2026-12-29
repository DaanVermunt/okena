# Claude remote

A chat view of `claude` sessions running in Okena panes. Web and mobile clients
can read the conversation, send prompts, interrupt a turn, and answer permission
dialogs, `AskUserQuestion` and plan approval. It works when Claude Code's own
Remote Control is off, for example behind the AI proxy (`ANTHROPIC_BASE_URL`
set). Unix only.

## Turning it on

Settings → Terminal → **Claude Remote** (`claude_remote`, default off). The
nested **Use MCP Channel for Prompts** (`claude_remote_channel`, default on)
selects how prompts are delivered.

Only panes created after the change are affected, and `claude` must be started
in them. Nothing is written to `~/.claude`.

Dialogs need no setting for a `claude` that okena starts, see
[Dialogs without the setting](#dialogs-without-the-setting).

## Where the chat is

The chat is offered for a terminal whose `claude` is connected (hooks or MCP
channel attached; `claude_sessions` in `GET /v1/state`) or has an open dialog
(`claude_dialogs`).

- **Web**: the **Claude** button in a terminal's header opens the chat panel: a
  drawer on wide screens, full screen on phones.
- **Mobile**: the terminal gets a Terminal / Chat switch in the app bar; the chat replaces the terminal and its key toolbar. The composer's **+** uploads a
  picked file to the daemon host (`POST /v1/files/upload`) and adds its path
  to the message; the terminal's compose sheet has the same **Attach**. Running
  subagents are listed under the status strip, and an `Agent` call links to its
  subagent's transcript. Terminal tabs and
  drawer rows show the agent state and the count of open dialogs, and the
  drawer's **Chat** pill opens a terminal straight in the chat. A project with
  an open dialog is listed under Needs attention.
- **Desktop**: an agent session with a pane that runs `claude` gets a
  **Chat | Terminal** switch in its column's header. It opens on the terminal,
  or on the chat with Settings → General → **Open Claude Agents in Chat View**
  (`agent_chat_by_default`); the switch overrides that per session, and the
  pick stays while the app runs, also when the session goes out of view and
  comes back. The chat takes the place of the screen in each pane of the
  session where Claude runs; the pane keeps its header, and splits, tabs, focus
  mode, dragging and their shortcuts work as they do with terminals
  (`okena-views-terminal/src/layout/pane_view.rs`). None of the chat's keys
  reach the terminal. Prompts
  show in a hairline box (a long one, such as the session's brief, folds to
  its start), Claude's text as Markdown (a table wider than the chat scrolls
  sideways in its place) with a copy button on each reply and
  each code block under the pointer, and consecutive tool calls fold into one
  line ("Read 3
  files, ran 1 command") that opens to each call and its result's first line.
  The line under the message box says when Claude waits for you and which subagents run, and what Claude runs with: how full its
  context is, the model, the effort and the permission mode
  ([Run info](#run-info)). A copied picture or image file pastes into the box
  as an **Image** chip, among the text and edited like a letter; the pointer on
  it shows the picture, there and in the sent message. It is uploaded when the
  message goes ([Attached files](#attached-files)). What is written and not sent
  waits, per agent, while another agent shows and until okena quits. On macOS the
  microphone button starts the system's dictation in the box. A line at the end of the chat says what a
  working Claude is doing. The box takes vim keys with Settings → General →
  **Vim Mode** (`agent_chat_vim`), and names the mode whenever it is not
  insert; Esc or Ctrl+C leaves a mode, and only Esc interrupts Claude. `AskUserQuestion` dialogs are cards with the options and their descriptions (a
  lone single-choice question is answered on click); a message sent meanwhile is
  the answer in your own words, to the first question without one. Permission prompts have
  Allow / Always allow / Deny. Enter sends; a message sent mid-turn waits
  in a list above the box, where it can be edited and cancelled
  ([Queued prompts](#queued-prompts)); **Interrupt** (or Esc) sends Escape to the pane. Typing `/`, anywhere in
  the message, offers commands in a menu at the cursor, narrowed loosely by what
  follows it, with the selected one's description beside it: Claude's own and,
  when the daemon is on this machine, the `commands` and `skills` of the project
  and the user, and of their enabled plugins (`slack:standup`). Up and Down (or
  Ctrl+P and Ctrl+N) select, Enter or Tab takes it, Esc closes the menu.
  After `/model` and `/effort` the menu goes on with their choices, which Claude
  saves for new sessions too. For those two and `/mcp`, given an argument, the
  chat reads the pane's screen until Claude has answered, shows the line it
  printed, and sends nothing else meanwhile. (Without an answer in two seconds it
  resizes the pane once, so that Claude draws it all again: a restarted daemon
  has only what was drawn since.) When Claude asks to confirm a model
  switch (the conversation is cached for the current one), the chat shows that
  as a card, whose buttons press Enter or Escape in the pane if it still asks.
  A command that opens a screen in Claude (`/mcp`, `/config`, …) turns the
  session to **Terminal**. The conversation is selected with the mouse, across
  messages and opened tool calls (two clicks for a word, three for a line, Shift
  to extend), and copied with the copy shortcut, lists with their markers; folded
  tool calls are left out. The chat opens on its newest message and follows it
  until you scroll up or open a folded row. It polls `…/transcript` and
  `GET /v1/claude/terminals/{id}` every 1.2 s
  (`okena-app/src/views/agent_chat/`). It needs no setting: the transcript is
  found as in [Finding a pane's conversation](#finding-a-panes-conversation),
  and a prompt is typed into the pane whenever `claude` is in front, with or
  without hooks. It works the same for a session on another machine: the
  chat asks that machine's daemon.
- **CLI**: `okena claude start | ls | show | find | subagents | log | prompt |
  answer | interrupt` uses the same endpoints, for people and for agents driving other
  sessions. `log` prints a cursor (`<session_id>:<offset>`) to pass back with
  `--cursor` for only the newer entries, and an `older` cursor (`older_cursor`
  in `--json`) to pass to `--before` for the page before it. `start` runs
  `claude` in a pane, see
  [Starting a session](#starting-a-session). See `okena skill show`.

## Finding a pane's conversation

The daemon names a pane's session and transcript from the first of:

1. Okena's hooks, once they have reported.
2. The session the bundled plugin reported in the pane's agent status.
3. The transcript Okena's status line last reported.
4. The file Claude keeps for each running process,
   `<config dir>/sessions/<pid>.json` (`sessionId`, `cwd`), for a `claude` at
   most three levels below the pane's root process. The config dir is the one
   Okena gives its panes, then `~/.claude`. The transcript is
   `<config dir>/projects/<cwd, every character but a letter or digit made
   ->/<sessionId>.jsonl`, else that file name in any project folder. Looked up
   on the blocking pool, reused for 3 s per pane
   (`okena-daemon-core/src/claude_pane_session.rs`).
5. The session last saved for the pane (`ProjectData::agent_sessions`), so a
   `claude` that exited still shows its conversation.

The first three are held in memory and arrive only when Claude next acts, so
after a daemon restart an idle agent is found by the fourth.

## How a session is connected

1. The daemon writes a Bun preload script and gives new panes
   `BUN_OPTIONS=--preload=<file>`, `OKENA_BIN`,
   `OKENA_CLAUDE_REMOTE_CHANNEL` and `OKENA_PROFILE`. The `claude` binary is Bun-compiled, so the
   preload runs inside it before Claude Code parses its arguments. On Linux
   `OKENA_BIN` is `<profile dir>/bin/okena`, which the daemon points at its own
   binary at every start, so panes outlive the build they started from.
2. For an interactive run, the preload appends `--settings` with Okena's hooks
   and, with the channel on, `--mcp-config` plus
   `--dangerously-load-development-channels server:okena-remote`. Claude shows
   a confirmation dialog for the development channel at every start.
3. The hooks run `okena claude-remote hook permission|event`. The channel runs
   `okena claude-remote channel` (stdio MCP). Both talk to the daemon over
   its Unix socket.

The preload's location, environment and the cases it leaves alone are in
[`integrations/claude-code/okena-remote/README.md`](../../integrations/claude-code/okena-remote/README.md).

## Starting a session

Before it connects, `claude` may wait on a start-up dialog: the folder-trust
question, then the development-channels warning that Okena's own
`--dangerously-load-development-channels` causes. While neither the hooks nor
the channel are attached, a session read reads the pane's screen:
`startup_dialog` names the dialog only while `claude` is the foreground
process, so a dialog left on screen by a `claude` that exited does not count (a
dialog on screen costs a foreground probe). It is `trust`, `channels`,
`onboarding` (the first-run theme or login screen), `bypass_permissions` (the
`--dangerously-skip-permissions` warning), `resume_picker` (`--resume` without
an id), `unknown` (another list of options under a rule and a question) or
`null`. Except for `trust` and `channels`, a screen is named by the last `❯`
list on it only, since text above may be left by a program that exited.
`startup_text` (at most 1000 characters) is the screen's question and options
as `question [option | option]`, for any of them. A client older than a
variant fails to parse a session that shows it, so new variants come with
this field. `/v1/state` does not carry either: it would cost a foreground
probe of every pane on every poll.
`?probe_foreground=true` also reports that process as `foreground_command`
(absent at a shell prompt).

`okena claude start <term>` needs a shell prompt in the pane: it refuses a pane
whose foreground is another program (or a `claude` started without Okena's
hooks) and one with a connected `claude`. Another program gets 12 more probes
250 ms apart to let go first (about 3 s plus the probes themselves, not counted
in `--timeout`): a fresh pane's prompt often runs a short `git` for its branch
indicator. A prompt counts only when two probes in a row show it free, since a
chain of commands shows no foreground program for a moment between them. It
types `claude`, followed by
whatever comes after `--` (`okena claude start p:1 -- --model opus --resume
<id>`; each argument quoted for a POSIX shell, plain ones left bare), or resumes
one already waiting on a start-up dialog, and polls the session. With `--`
arguments it refuses to resume: the waiting `claude` runs with arguments start
cannot see, so it says to rerun without them (the trust error after a start
with arguments says the same). Control characters in an argument are refused,
since the pane's line editor would act on them, and so is an argument that
needs quoting when the pane's shell (its own, else the project default, else
the global `default_shell`, else `$SHELL`) is not sh, bash, zsh, dash, ksh or WSL. Which arguments still let Okena connect is the
preload's decision (`GUARDED_FLAGS` and `SUBCOMMANDS` in
`integrations/claude-code/okena-remote/preload.js`); the CLI does not copy it,
and after typed `--` arguments a connection timeout names them as one possible
cause, next to a slow start. It accepts the
channels warning; the trust dialog only with `--trust`, else it exits 1 and
leaves the dialog open, and a second run with `--trust` resumes from it. It
answers nothing else: once `onboarding`, `bypass_permissions` or
`resume_picker` has shown for 2 s (a new `claude` may not have drawn over one
an exited `claude` left yet), it exits 1 with `startup_text` and what to do (finish onboarding once,
or set `hasCompletedOnboarding` and `theme` in the config directory's
`.claude.json`; answer the warning in the pane or start without
`--dangerously-skip-permissions`; pick the session in the pane or pass
`-- --resume <id>`), and leaves the screen open. An `unknown` screen may pass
on its own, so it keeps waiting, and a timeout while one shows names its
`startup_text`. A pane that already shows an `unknown` screen before start
types anything is refused, as a `claude` without Okena's hooks shows its own
lists. A key
is sent only when a fresh read of the screen still shows the dialog the session
named: an arrow towards the confirming option, or Enter on it, at most one key
per 700 ms. Once the channel is attached (with `claude_remote_channel` off:
once the hooks are), it sends `--prompt-file` as the first prompt and prints
`terminal`, `session_id` and `delivery` (`-` or `null` without a prompt). It
exits 1 when Claude Remote is off or `claude` does not connect within
`--timeout` (60 s).

`--wait` then blocks until the turn ends and prints `state`: `idle` once the
turn ran (the pane was seen busy, or the transcript shows a reply after the
prompt; the hooks run async, so an idle pane alone proves nothing) and the pane
is idle with nothing queued; `dialog` when a dialog waits for an answer;
`disconnected` (exit 1) when `claude` left; `timeout` (exit 1) after
`--wait-timeout` (3600 s).

## Client endpoints

All take the bearer token. Errors have a plain-text body. A session read
(`GET /v1/claude/terminals/{id}`) and a prompt spawn (or reattach) a pane of
the saved workspace that nothing has spawned yet, as `okena read` does: a
headless daemon spawns no pane at start, so after a restart the first
`claude start` or `claude show` brings it up. The transcript and subagent
routes do the same only while the hooks have not reported a transcript;
answering a dialog never does.

| Endpoint | Purpose |
|---|---|
| `GET /v1/claude/terminals/{id}?probe_foreground=` | Session: `session_id`, `hooks_attached`, `busy`, `queue` ([Queued prompts](#queued-prompts)), open `dialogs`, `running_subagents`, `pr_links`, `startup_dialog`, `startup_text`, `foreground_command`, `run` ([Run info](#run-info)) |
| `GET /v1/claude/sessions/{session_id}` | The session of the pane that runs it, same shape as above (`terminal_id` names the pane); `404` when no pane does |
| `GET /v1/claude/terminals/{id}/transcript?cursor=&before=&session_id=&agent_id=` | Transcript page, see [Transcript](#transcript) |
| `GET /v1/claude/terminals/{id}/subagents` | The session's subagents, see [Subagents](#subagents) |
| `POST /v1/claude/terminals/{id}/prompt` | `{ "text", "expect_session_id"?, "hold_while_busy"? }` → `{ "delivery" }`, see [Prompts](#prompts) |
| `POST /v1/claude/terminals/{id}/queue/{prompt_id}` | `{ "action": "edit" \| "cancel" \| "hold" \| "release", "text"? }`, see [Queued prompts](#queued-prompts); `404` once the prompt left the queue |
| `POST /v1/claude/terminals/{id}/dialogs/{dialog_id}` | `{ "decision": "allow" \| "deny" \| "answer", "always"?, "message"?, "answers"? }`; `404` once the dialog is answered or gone |

Dialog ids are opaque strings, unique across daemon restarts. String values
over 16 KiB in a dialog's `tool_input` are cut for clients; the answer to
Claude uses the full input.

## Turns and liveness

Hooks keep `busy`: `UserPromptSubmit` and the tool hooks set it, `Stop` (or
`StopFailure`, when an API error ends the turn) clears it and types the next
`queued` prompt. An interrupt (Escape, also answering a permission dialog with
"No") fires neither, so the daemon also reads the end of each turn from the
transcript: Claude writes a `turn_duration` record, or a `[Request interrupted
by user…]` message when interrupted while generating. A recorded end at or
after the time the turn's first hook (`UserPromptSubmit`, or a tool hook for a
turn Claude started itself) reached the daemon ends it like `Stop`. The
transcript is read on session reads, so this lands on the next one. A `Stop`
that arrives after the transcript already ended the turn types nothing more.

A `claude` that is killed or crashes sends no `SessionEnd`. While its hooks are
attached and no channel polls, a session read probes the pane's foreground at
most every 5 s. When the probe finds the pane's shell running no process at
all, the session counts as gone: hooks detached, `session_id` and `busy`
`null`, dialogs cancelled, queued prompts dropped, and the pane leaves
`claude_sessions` and `GET /v1/claude/sessions/{session_id}`. A prompt whose
probe finds the same does the same. A probe that fails, an OS without process
probing, or a shell replaced by `exec claude` never counts as gone, and neither
does a hook arriving while the probe runs. A later hook of that session
attaches it again. With the channel on, this starts once the dead channel stops polling
(within its 25 s poll timeout).

A permission dialog whose hook stops waiting (Claude answered or dismissed it
in the terminal) is removed at once.

## Sessions by id

A session's `session_id` is the session `claude` runs in the pane now: the
hooks' session until its `SessionEnd`, after which it is `null` until a new one
(or `--resume`) starts. Before any hook has reported, as after a daemon restart,
it is the session the daemon recorded from the pane; that record is not cleared
when `claude` exits, so it is a weaker signal.

`GET /v1/claude/sessions/{session_id}` (`okena claude find`) finds the pane
whose hooks report that session and no `SessionEnd` (of two such panes, the
lowest terminal id). A session is known once a hook reported it, so after a
daemon restart only after its next hook event.

## Prompts

`POST /v1/claude/terminals/{id}/prompt` returns how the prompt was delivered:

| `delivery` | When |
|---|---|
| `channel` | The channel server is polling, the prompt is not a slash command, and `claude` acts on the channel (below). Claude queues the prompt after a running turn. The TUI shows it as `← okena-remote: …`. |
| `pty` | No working channel or a slash command, Claude is idle: the text is pasted into the pane and submitted. |
| `queued` | No working channel or a slash command, Claude is in a turn: the prompt is typed in when the turn ends (see [Turns and liveness](#turns-and-liveness)). |

A polling channel server does not prove that `claude` acts on what it hands
over: one without a claude.ai login, or one started without
`--dangerously-load-development-channels`, takes the prompt and drops it. So
the first channel prompt of a session goes to an idle `claude` only, and the
request waits up to 5 s for the `UserPromptSubmit` hook of that prompt (Claude
submits it as `<channel source="okena-remote">…</channel>`). If it comes, the
answer is `channel` and the channel is used for the rest of the session, busy
or not. If not, the prompt is taken back when no poll took it yet, typed into
the pane (`pty`, or `queued`), and the channel is skipped until the next
`SessionStart`. A session that ends, or another that takes the pane, while
the request waits ends it with `409`; nothing is typed, though a `claude` that
already took the prompt from the channel may still run it. Until the channel
has confirmed a prompt, a busy `claude` gets `queued`, or the channel when
nothing can be typed into the pane (see Limitations); after a daemon restart,
before the first hook, a `claude` the daemon sees busy gets `409`. The prompt
can arrive twice when its hook comes after the daemon has started typing it
(the daemon logs the fallback), or reports other text than was sent. Before the first hook of a pane, the
check cannot tell a delayed submit of an ended session from a resumed one, and
takes it.

`400` means an empty prompt or one over 64 KiB. `409` means the prompt cannot
be delivered: no `claude` runs in the pane, Claude is busy and no `Stop` hook
will arrive (no hooks attached), 32 prompts are already queued, or
`expect_session_id` names another session than the pane's `session_id` (see
[Sessions by id](#sessions-by-id)). `okena claude prompt --session <id>` sends
it. The check covers a session that changed before the prompt arrived, not one
that changes while it is being typed into the pane. A prompt is
typed into the pane only while its foreground process is `claude`; queued
prompts are dropped if `claude` is gone when the turn ends. Claude skips
slash-command parsing and attachments for channel prompts, so a prompt starting
with `/` always goes through the pane. A command that opens a picker (`/model`
without an argument) can be answered only in the terminal. **Interrupt** sends
Escape to the pane.

### Queued prompts

A session's `queue` lists the prompts the daemon holds until Claude's turn ends
(`id`, `text`), next one first. `queued_prompts` counts those and the ones
waiting for the channel server, which are out of reach. A prompt sent with
`hold_while_busy`, as the desktop chat does, always joins the queue while Claude
is in a turn or others wait: it does not go to the channel, and it is accepted
without hooks as long as the pane's [agent status](agent-status.md) says Claude
works. When nothing says so, it is typed at once and waits in Claude's own
queue, where only the terminal can change it.

`edit` replaces a prompt's text in its place. `hold` keeps it, and those behind
it, from being delivered for 10 s, so it does not leave while someone edits it;
the client repeats it, and `edit` or `release` ends it. An image that was
already uploaded shows as its `@<path>` in an edit.

One prompt is typed per turn, on the `Stop` hook or else by a check every second
while the queue is not empty: once Claude is not `busy`, has no open dialog and
is the pane's foreground process, and no list that a typed slash command opened
(`/model`) waits for a choice. An interrupt ends the turn too, so the next
prompt follows it. The queue is dropped when `claude` exits and, with hooks,
when another session starts in the pane (`/clear`); it does not survive a daemon
restart.

### Attached files

A prompt attaches a file by mentioning it: `POST /v1/files/upload` stores it on
the daemon's host as `okena-remote-paste-…`, and the prompt holds `@<path>`.
Claude then gets an image as a picture, without a tool call. It reads mentions
only in what is typed, so a prompt with a mention of an uploaded file skips the
channel, like a slash command. Claude's picker stays open on a mention that ends
the prompt (`@path`, or `/command` after other text) and takes the Enter, so the
daemon types a space after one.

## Run info

`run` in a session says what Claude runs with; a field is absent while unknown.

| Field | From |
|---|---|
| `model`, `effort` | Okena's status line, else the transcript's last reply |
| `context_tokens` | the same: the input, cached or not, of the last reply |
| `context_window` | Okena's status line only, so a `claude` Okena did not launch has none |
| `permission_mode` | the transcript, where Claude records it with each prompt: a switch shows after the next one |

The status line counts only while it speaks of the pane's current transcript.
It is held in memory: after a daemon restart it returns with Claude's next step.

## Dialogs

The `PermissionRequest` hook waits for a remote answer while Claude shows its
own dialog in the terminal. The first answer wins: answering in the terminal
releases the waiting hook and removes the dialog from clients.

| Client decision | Hook output |
|---|---|
| Allow | `allow` with the unchanged input as `updatedInput` (Claude drops an allow without it for `ExitPlanMode`) |
| Always allow | the same, plus Claude's own suggestions with `destination: "session"` |
| Deny | `deny` with the message, default "Denied from Okena remote" |
| Answer (`AskUserQuestion`) | `allow` with `updatedInput` = original input + `answers` (multi-select labels joined with `, `) |

`ExitPlanMode` carries `plan` and `planFilePath` only when Claude wrote a plan
file; otherwise the plan is in the transcript.

### Dialogs without the setting

A `claude` that okena starts itself gets `--settings` with okena's status hooks
(`agent-hooks-claude.json` in the profile), so the preload leaves it alone. That
file holds the `PermissionRequest` hook too, as
`okena claude-remote hook permission --dialogs-only`, whatever the setting is.
Unix only, and only with `harness.agent_mcp_injection` on.

With `dialogs_only` the hub keeps the dialog and nothing else: the session does
not count as connected and has no turn state of its own, since no hook would end
the turn. While a dialog is open the pane is busy, so no prompt is typed into it.

Claude leaves the hook running when the terminal answers (only Esc there ends
it). So `okena agent-event`, which runs after every tool and at the start and end
of a turn, also posts to `/v1/claude/hook/event` with `dialogs_only`: a tool that
ran closes the dialog that asked for it, a turn's start or end closes them all. A
command allowed in the terminal keeps its card until it is done.

A subagent's dialogs stay in the terminal: Claude refuses a background
subagent's call by itself, which a waiting hook would hold up. A `claude` started
before okena wrote the hook has none until it is started or resumed again.

## Transcript

A pane's transcript is the one its hooks reported, else the session the pane
reported over [OSC 9001](agent-status.md) (the bundled plugin, `okena agent
report`), else the transcript okena's status line last reported for it
(`agent_usage_report`; Claude names the file `<session id>.jsonl`). The last
covers every `claude` okena starts, with Claude Remote off; it is held in
memory, so after a daemon restart it returns with the session's next status
line.

`GET /v1/claude/terminals/{id}/transcript?cursor=&session_id=` reads the
session JSONL from `transcript_path` incrementally. Without a cursor it returns
a first page: the last 200 entries, read from at most the last 4 MB.
`?before=<start>&session_id=` returns the page before that offset instead (the
same 200 entries and 4 MB); pass the `start` of the oldest page you hold to
page back through a long session. `start` is 0 when the page reaches the
transcript's beginning; a line bigger than the 4 MB window is skipped. A
`before` of another session, or past the end of a rewritten file, gets a first
page with `reset`. The `cursor` of an older page is its own end: keep reading
newer entries with the cursor of your newest page. Entries are `user`,
`assistant`, `tool_use` and `tool_result`. Each carries `timestamp`, when
Claude recorded it (RFC 3339 as Claude wrote it on its JSONL line; `null` when
the line has none or it does not parse); the entries of one line share it. User entries carry `origin`
(`channel` for remote prompts). `reset: true` means the client must drop what
it has (new session or rewritten file).

## Pull requests

Claude Code records each pull request a session creates or touches as a
`pr-link` line in the transcript. The session's `pr_links` lists them, newest
first, one per `url`, with `number`, `repository` (`owner/repo`) and
`last_seen_at` (the newest record's timestamp); at most 50, and only `https://`
URLs. `claude_pr_links` in `GET /v1/state` carries the same lists for the
terminals in `claude_sessions`.

The web chat panel's header and the mobile chat's status strip show each as a
`#<number>` chip that opens the PR.

The daemon reads only the lines appended since its last read, after the
`SessionStart`, `PostToolUse`, `PostToolUseFailure`, `Stop` and `StopFailure`
hooks and on every session read; `/v1/state` reads no files. A new PR bumps
`state_version`.

## Subagents

The `SubagentStart` and `SubagentStop` hooks keep the session's
`running_subagents` (`agent_id`, `agent_type`). A stop that arrives before its
start, as async hooks may, wins.

`GET /v1/claude/terminals/{id}/subagents` lists the subagents Claude Code
recorded next to the session transcript (`<session>/subagents/agent-<id>.jsonl`),
oldest first, at most 200. `tool_use_id`, `agent_type` and `description` come
from `agent-<id>.meta.json` and are missing when Claude wrote none; `running`
mirrors `running_subagents`. The transcript route with `agent_id` reads that
subagent's transcript; an id that is not ASCII letters, digits, `-` or `_` is a
`404`. Workflow agents (`subagents/workflows/`) are not listed.

## Limitations

- State lives in daemon memory. After a daemon restart the channel reconnects
  on its own, but hooks count as attached only after the next hook event, and a
  dialog that was waiting is answerable only in the terminal. Without the
  channel, an idle `claude` is not listed as connected until its next step.
- A `claude` that dies without a `SessionEnd` hook stays listed as connected
  until a session read finds the pane's shell running nothing (see
  [Turns and liveness](#turns-and-liveness)). Until its channel stops polling,
  a prompt is still accepted for a channel that worked and lost.
- A prompt is typed into the pane only when the pane's foreground process is
  named `claude`. One started with `exec` or through a wrapper gets prompts
  only through the channel; when it does not act on the channel, a prompt to it
  idle fails with `409` after the 5 s check.
- Hook events run asynchronously. Events from an ended session, and events
  from another session than the current one before its `SessionStart`, are
  ignored.
- An interrupt ends `busy` only once a session read finds its end in the
  transcript. One that lands before the turn's first hook reached the daemon
  (hooks run async) is older than the turn and does not end it; the next
  `Stop` does.
- Clients poll (1 s); there are no push notifications.
- `running_subagents` lives in daemon memory like the rest; after a restart it
  fills again only with subagents started afterwards.
- The Claude Code JSONL format and channel API are undocumented and may change
  between versions. Verified on Claude Code 2.1.301.
