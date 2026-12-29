//! The message box inside a pane of a split layout, with the default shortcuts.

use super::composer::Composer;
use super::model::{ChatActivity, ChatRow, CommandReply};
use super::{AgentChat, Fetched, Pending};
use crate::keybindings::KeybindingConfig;
use crate::settings::{GlobalSettings, SettingsState};
use crate::theme::{AppTheme, GlobalTheme, ThemeMode};
use crate::views::layout::layout_container::LayoutContainer;
use crate::views::layout::pane_drag::PaneMoveState;
use crate::views::layout::pane_view::{PaneView, PaneViews};
use gpui::{
    App, AppContext as _, Context, Entity, IntoElement, Modifiers, MouseButton, MouseDownEvent, ParentElement as _, Render, Styled as _,
    TestAppContext, VisualTestContext, Window, div, point, px, size,
};
use okena_core::api::ActionRequest;
use okena_core::claude_remote::ApiClaudeSession;
use okena_terminal::TerminalsRegistry;
use okena_terminal::backend::TerminalBackend;
use okena_terminal::shell_config::ShellType;
use okena_terminal::terminal::{Terminal, TerminalSize, TerminalTransport};
use okena_transport::remote_action::RemoteActionClient;
use okena_views_terminal::ActionDispatch;
use okena_workspace::focus::FocusManager;
use okena_workspace::request_broker::RequestBroker;
use okena_workspace::state::{SplitDirection, WindowId, Workspace, WorkspaceData};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

/// What was typed into the terminals, by id.
#[derive(Default)]
struct Typed(Mutex<Vec<(String, String)>>);

impl TerminalTransport for Typed {
    fn send_input(&self, terminal_id: &str, data: &[u8]) {
        self.0.lock().push((terminal_id.into(), String::from_utf8_lossy(data).into_owned()));
    }
    fn resize(&self, _: &str, _: u16, _: u16) {}
    fn uses_mouse_backend(&self) -> bool {
        false
    }
}

struct Backend(Arc<Typed>);

impl TerminalBackend for Backend {
    fn transport(&self) -> Arc<dyn TerminalTransport> {
        self.0.clone()
    }
    fn create_terminal(&self, _: &str, _: Option<&ShellType>) -> anyhow::Result<String> {
        anyhow::bail!("none here")
    }
    fn reconnect_terminal(&self, id: &str, _: &str, _: Option<&ShellType>) -> anyhow::Result<String> {
        Ok(id.into())
    }
    fn kill(&self, _: &str) {}
    fn capture_buffer(&self, _: &str) -> Option<std::path::PathBuf> {
        None
    }
    fn supports_buffer_capture(&self) -> bool {
        false
    }
    fn is_remote(&self) -> bool {
        true
    }
    fn get_shell_pid(&self, _: &str) -> Option<u32> {
        None
    }
    fn get_service_pids(&self, _: &str) -> Vec<u32> {
        vec![]
    }
}

/// What the layout asked for.
#[derive(Clone, Default)]
struct Asked(Arc<Mutex<Vec<String>>>);

impl ActionDispatch for Asked {
    fn dispatch(&self, action: ActionRequest, _: &mut App) {
        self.0.lock().push(match action {
            ActionRequest::CloseTerminal { terminal_id, .. } => format!("close {terminal_id}"),
            ActionRequest::SetFullscreen { terminal_id, .. } => format!("zoom {terminal_id:?}"),
            other => format!("{other:?}"),
        });
    }
    fn shares_local_filesystem(&self) -> bool {
        true
    }
    fn split_terminal(&self, _: &str, path: &[usize], direction: SplitDirection, _: &mut App) {
        self.0.lock().push(format!("split {path:?} {direction:?}"));
    }
    fn add_tab(&self, _: &str, path: &[usize], _: bool, _: &mut App) {
        self.0.lock().push(format!("tab {path:?}"));
    }
}

struct Root(Entity<LayoutContainer<Asked>>);

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

#[gpui::test]
fn a_chat_shares_a_split_with_a_terminal(cx: &mut TestAppContext) {
    let key = |mac: &'static str, other: &'static str| if cfg!(target_os = "macos") { mac } else { other };
    cx.update(|cx| {
        gpui_component::init(cx);
        crate::keybindings::apply_keybindings(cx, &KeybindingConfig::defaults());
        let theme = cx.new(|_| AppTheme::new(ThemeMode::Dark, true));
        cx.set_global(GlobalTheme(theme));
        cx.set_global(okena_ui::theme::GlobalThemeProvider(|_| okena_ui::theme::DARK_THEME));
        cx.set_global(okena_extensions::ExtensionSettingsStore::new(|_, _| None, |_, _, _| {}));
        let settings = cx.new(|_| SettingsState::new(Default::default()));
        cx.set_global(GlobalSettings(settings));
        cx.set_global(okena_ui::tokens::GlobalUiFontSize(|_| 13.0));
    });
    let terminal = |id: &str| serde_json::json!({ "type": "terminal", "terminal_id": id });
    let project = serde_json::json!({
        "id": "p", "name": "p", "path": ".",
        "layout": {
            "type": "split", "direction": "horizontal", "sizes": [50.0, 50.0],
            "children": [terminal("claude"), terminal("shell")],
        },
    });
    let mut data = WorkspaceData::empty();
    data.projects.push(serde_json::from_value(project).unwrap());
    let window_id = WindowId::Extra("0d2dd6c1-7f39-4bb1-9f0c-1f3ac0c4a001".parse().unwrap());
    let workspace = cx.new(|_| Workspace::new(data));
    let focus = cx.new(|_| FocusManager::new());
    focus.update(cx, |fm, cx| {
        workspace.update(cx, |ws, cx| ws.set_focused_terminal(fm, "p".into(), vec![0], cx));
    });

    let typed = Arc::new(Typed::default());
    let terminals = TerminalsRegistry::default();
    for id in ["claude", "shell"] {
        let terminal = Terminal::new(id.into(), TerminalSize::default(), typed.clone(), ".".into());
        terminals.lock().insert(id.into(), Arc::new(terminal));
    }
    let asked = Asked::default();
    let composer = cx.new(|_| Composer::new("Reply"));
    let views = cx.new(|_| PaneViews::default());
    let layout = cx.new(|cx| {
        let (broker, pane_move) = (cx.new(|_| RequestBroker::new()), cx.new(|_| PaneMoveState::default()));
        LayoutContainer::new(
            workspace,
            focus.clone(),
            broker,
            window_id,
            "p".into(),
            ".".into(),
            vec![],
            Arc::new(Backend(typed.clone())),
            terminals,
            Default::default(),
            pane_move,
            views.clone(),
            Some(asked.clone()),
            |cx| cx.new(|_| gpui::Empty).into(),
            cx,
        )
    });
    let window = cx.open_window(size(px(600.0), px(600.0)), move |_, _| Root(layout));
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    vcx.run_until_parked();

    // Opened as a terminal, switched to the chat while the layout shows.
    let hosted = {
        let composer = composer.clone();
        PaneView {
            view: composer.clone().into(),
            focus: Rc::new(move |window, cx| composer.update(cx, |c, cx| c.focus(window, cx))),
        }
    };
    let show = HashMap::from([("claude".to_string(), hosted)]);
    vcx.update(|_, cx| views.update(cx, |v, cx| v.set(show, cx)));
    vcx.run_until_parked();
    typed.0.lock().clear();

    let said = |vcx: &mut VisualTestContext| {
        vcx.run_until_parked();
        vcx.update(|_, cx| composer.read(cx).value(cx))
    };
    let focused = |vcx: &mut VisualTestContext, at: usize| {
        vcx.run_until_parked();
        vcx.update(|_, cx| focus.read(cx).is_focused("p", &[at]))
    };

    // The focused pane's keyboard went to the message box with it.
    vcx.simulate_input("hi");
    assert_eq!(said(&mut vcx), "hi");
    vcx.simulate_keystrokes(key("cmd-d", "ctrl-shift-d"));
    vcx.simulate_keystrokes(key("cmd-t", "ctrl-shift-t"));
    vcx.simulate_keystrokes("shift-escape");
    vcx.simulate_keystrokes(key("cmd-w", "ctrl-shift-w"));
    assert_eq!(
        *asked.0.lock(),
        ["split [0] Vertical", "tab [0]", "zoom Some(\"claude\")", "close claude"]
    );

    // To the terminal below and back, past the text box's own use of the keys.
    vcx.simulate_keystrokes("cmd-alt-down");
    assert!(focused(&mut vcx, 1));
    vcx.simulate_keystrokes("x");
    assert_eq!(*typed.0.lock(), [("shell".to_string(), "x".to_string())]);
    typed.0.lock().clear();
    vcx.simulate_keystrokes("cmd-alt-up");
    assert!(focused(&mut vcx, 0));
    vcx.simulate_input("!");
    vcx.simulate_keystrokes("escape tab backspace");
    assert_eq!(said(&mut vcx), "hi");

    // A click says which pane is meant, on either side.
    vcx.simulate_click(point(px(300.0), px(500.0)), Modifiers::default());
    assert!(focused(&mut vcx, 1));
    vcx.simulate_click(point(px(300.0), px(150.0)), Modifiers::default());
    assert!(focused(&mut vcx, 0));
    vcx.simulate_input("?");
    assert!(said(&mut vcx).contains('?'));
    assert!(typed.0.lock().iter().all(|(id, _)| id != "claude"), "{:?}", typed.0.lock());

    // Back to the terminal, and its keys are its own again.
    vcx.update(|_, cx| views.update(cx, |v, cx| v.set(HashMap::new(), cx)));
    vcx.run_until_parked();
    vcx.simulate_keystrokes("y");
    assert_eq!(typed.0.lock().last().unwrap(), &("claude".to_string(), "y".to_string()));
}

/// Dragging over a question and its answer, and the copy key, with the keyboard
/// in the message box as it always is.
#[gpui::test]
fn the_conversation_is_selected_and_copied(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_component::init(cx);
        let theme = cx.new(|_| AppTheme::new(ThemeMode::Dark, true));
        cx.set_global(GlobalTheme(theme));
        let settings = cx.new(|_| SettingsState::new(Default::default()));
        cx.set_global(GlobalSettings(settings));
        cx.set_global(okena_ui::tokens::GlobalUiFontSize(|_| 13.0));
    });
    let config = serde_json::json!({"id": "c", "name": "x", "host": "127.0.0.1", "port": 1});
    let client = RemoteActionClient::new(serde_json::from_value(config).unwrap(), String::new());
    let (chat, vcx) = cx.add_window_view(|_, cx| {
        let mut chat = AgentChat::new(client, "t", None, cx);
        chat._poll = gpui::Task::ready(());
        chat.rows = vec![
            ChatRow::User { key: "u".into(), text: "why so slow".into(), from_client: true },
            ChatRow::Assistant { key: "a".into(), text: "Two **big** reasons:\n\n- disk\n- network\n".into() },
            ChatRow::User { key: "v".into(), text: "thanks".into(), from_client: true },
        ];
        chat
    });
    vcx.run_until_parked();
    // Where the text `needle` starts.
    let at = |vcx: &mut VisualTestContext, row: usize, character: usize| {
        vcx.run_until_parked();
        vcx.update(|_, cx| {
            let chat = chat.read(cx);
            let runs = chat.shown.iter().filter(|(r, _)| *r == row);
            let mut run = runs.map(|(_, run)| run).filter(|run| run.index_for_position(run.bounds().origin) <= Ok(character));
            let run = run.next_back().unwrap();
            let from = run.bounds();
            // The first place, left to right, that is this character.
            (0..)
                .map(|x| point(from.left() + px(x as f32), from.center().y))
                .find(|p| match run.index_for_position(*p) { Ok(i) | Err(i) => i >= character })
                .unwrap()
        })
    };
    let copy = if cfg!(target_os = "macos") { "cmd-c" } else { "ctrl-c" };
    let copied = |vcx: &mut VisualTestContext| {
        vcx.write_to_clipboard(gpui::ClipboardItem::new_string("nothing".into()));
        vcx.simulate_keystrokes(copy);
        vcx.read_from_clipboard().and_then(|c| c.text()).unwrap()
    };
    let drag = |vcx: &mut VisualTestContext, from, to| {
        vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
        vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
        vcx.run_until_parked();
        vcx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    };

    let (from, to) = (at(vcx, 0, 4), at(vcx, 2, 6));
    drag(vcx, from, to);
    assert_eq!(copied(vcx), "so slow\n\nTwo big reasons:\n\n- disk\n- network\n\nthanks");
    // Upwards is the same, and it can stop halfway.
    let to = at(vcx, 1, 7);
    drag(vcx, to, from);
    assert_eq!(copied(vcx), "so slow\n\nTwo big");

    // Moving on without the button changes nothing, and a new click ends it.
    let elsewhere = at(vcx, 2, 3);
    vcx.simulate_mouse_move(elsewhere, None, Modifiers::default());
    assert_eq!(copied(vcx), "so slow\n\nTwo big");
    vcx.simulate_click(from, Modifiers::default());
    assert_eq!(copied(vcx), "nothing");

    // Held below the chat, it scrolls on to what comes next.
    vcx.update(|_, cx| {
        chat.update(cx, |chat, cx| {
            // Reading the start, not following the end.
            chat.follows_end = false;
            chat.rows.extend((0..60).map(|i| ChatRow::User { key: format!("m{i}"), text: format!("more {i}"), from_client: true }));
            cx.notify();
        })
    });
    vcx.run_until_parked();
    let below = vcx.update(|_, cx| chat.read(cx).scroll.bounds().bottom_left()) + point(px(0.0), px(200.0));
    vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    vcx.simulate_mouse_move(below, MouseButton::Left, Modifiers::default());
    for _ in 0..200 {
        vcx.executor().advance_clock(std::time::Duration::from_millis(16));
        vcx.run_until_parked();
    }
    vcx.simulate_mouse_up(below, MouseButton::Left, Modifiers::default());
    let long = copied(vcx);
    assert!(long.starts_with("so slow") && long.contains("more 58"), "{long}");
    vcx.update(|_, cx| chat.update(cx, |chat, cx| {
        chat.scroll.set_offset(point(px(0.0), px(0.0)));
        chat.scrolled_by_hand();
        cx.notify();
    }));
    vcx.run_until_parked();

    // Two clicks for a word; typing goes to the message and ends the selection.
    let event = |click_count| MouseDownEvent { button: MouseButton::Left, position: from, click_count, ..Default::default() };
    vcx.simulate_event(event(2));
    assert_eq!(copied(vcx), "so");
    vcx.simulate_event(event(3));
    assert_eq!(copied(vcx), "why so slow");
    vcx.simulate_input("ok");
    vcx.run_until_parked();
    assert_eq!(copied(vcx), "nothing");
    assert_eq!(vcx.update(|_, cx| chat.read(cx).composer.read(cx).value(cx)), "ok");
}

/// A table wider than the chat: sideways moves the table, up and down the
/// chat, its bar drags without selecting, and what comes into view is selected
/// like any text.
#[gpui::test]
fn a_wide_table_scrolls_inside_the_conversation(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_component::init(cx);
        let theme = cx.new(|_| AppTheme::new(ThemeMode::Dark, true));
        cx.set_global(GlobalTheme(theme));
        let settings = cx.new(|_| SettingsState::new(Default::default()));
        cx.set_global(GlobalSettings(settings));
        cx.set_global(okena_ui::tokens::GlobalUiFontSize(|_| 13.0));
    });
    let config = serde_json::json!({"id": "c", "name": "x", "host": "127.0.0.1", "port": 1});
    let client = RemoteActionClient::new(serde_json::from_value(config).unwrap(), String::new());
    let cell = "a cell with quite some words in it, so the table is wide";
    let table = format!("| A | B | C | D |\n| --- | --- | --- | --- |\n| {cell} | {cell} | {cell} | last |\n");
    let (chat, vcx) = cx.add_window_view(|_, cx| {
        let mut chat = AgentChat::new(client, "t", None, cx);
        chat._poll = gpui::Task::ready(());
        chat.rows = vec![ChatRow::Assistant { key: "a".into(), text: table }];
        chat.rows.extend((0..60).map(|i| ChatRow::User { key: format!("m{i}"), text: format!("more {i}"), from_client: true }));
        chat
    });
    vcx.simulate_resize(size(px(700.0), px(600.0)));
    vcx.run_until_parked();
    vcx.update(|_, cx| chat.update(cx, |chat, cx| {
        chat.scroll.set_offset(point(px(0.0), px(0.0)));
        chat.scrolled_by_hand();
        cx.notify();
    }));
    // How far the table and the chat are scrolled, and where the last cell is.
    let scrolled = |vcx: &mut VisualTestContext| {
        vcx.run_until_parked();
        let table = vcx.debug_bounds("markdown-table").unwrap();
        vcx.update(|_, cx| {
            let chat = chat.read(cx);
            let runs: Vec<_> = chat.shown.iter().filter(|(row, _)| *row == 0).map(|(_, run)| run.bounds()).collect();
            (table.left() - runs[0].left(), chat.scroll.offset().y, *runs.last().unwrap(), table)
        })
    };
    let wheel = |vcx: &mut VisualTestContext, at, x: f32, y: f32| {
        let delta = gpui::ScrollDelta::Pixels(point(px(x), px(y)));
        vcx.simulate_event(gpui::ScrollEvent { position: at, delta, ..Default::default() });
    };

    let (start, top, last, table) = scrolled(vcx);
    assert_eq!(top, px(0.0));
    assert!(table.right() < px(700.0) && last.left() > px(700.0), "{table:?} {last:?}");
    wheel(vcx, table.center(), -100.0, 0.0);
    let (x, y, ..) = scrolled(vcx);
    assert_eq!((x - start, y), (px(100.0), px(0.0)), "sideways moves only the table");
    wheel(vcx, table.center(), 0.0, -20.0);
    let (x, y, ..) = scrolled(vcx);
    assert_eq!((x - start, y), (px(100.0), px(-20.0)), "down moves only the chat");
    wheel(vcx, table.center(), 0.0, 20.0);

    // The bar, back to the start.
    let (_, _, _, table) = scrolled(vcx);
    let bar = point(table.left() + px(120.0), table.bottom() + px(5.0));
    let to = bar - point(px(110.0), px(0.0));
    vcx.simulate_mouse_down(bar, MouseButton::Left, Modifiers::default());
    vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
    vcx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    let (x, y, ..) = scrolled(vcx);
    assert_eq!((x, y), (start, px(0.0)), "dragged back");
    assert!(vcx.update(|_, cx| chat.read(cx).selection_ends()).is_none(), "the bar selects nothing");

    // The last cell comes into view, and is selected there.
    wheel(vcx, table.center(), -5000.0, 0.0);
    let (_, _, last, table) = scrolled(vcx);
    assert!(last.right() <= table.right(), "{last:?} in {table:?}");
    let (from, to) = (point(last.left(), last.center().y), point(last.right(), last.center().y));
    vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
    vcx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    vcx.run_until_parked();
    assert_eq!(vcx.update(|_, cx| chat.read(cx).selected_text()).as_deref(), Some("last"));
}

/// `/model opus` in a conversation, from Claude's question to its answer.
#[gpui::test]
fn a_model_switch_is_confirmed_in_the_chat(cx: &mut TestAppContext) {
    let config = serde_json::json!({"id": "c", "name": "x", "host": "127.0.0.1", "port": 1});
    let client = RemoteActionClient::new(serde_json::from_value(config).unwrap(), String::new());
    let chat = cx.new(|cx| AgentChat::new(client, "t", None, cx));
    let session = serde_json::json!({
        "terminal_id": "t", "has_transcript": true, "hooks_attached": true, "channel_attached": false,
        "busy": false, "queued_prompts": 0, "dialogs": [],
    });
    let session: ApiClaudeSession = serde_json::from_value(session).unwrap();
    let poll = |cx: &mut TestAppContext, reply: Option<CommandReply>| {
        chat.update(cx, |chat, cx| {
            chat.take(Fetched { session: Ok(session.clone()), page: None, reply }, cx);
            (chat.activity(), chat.switch_to.clone(), chat.note.clone())
        })
    };
    let done = || Some(CommandReply::Done("Set model to Opus 5.5".into()));
    chat.update(cx, |chat, _| {
        chat._poll = gpui::Task::ready(());
        chat.pending = Some(Pending {
            text: "/model opus".into(),
            after: 0,
            at: std::time::Instant::now(),
            answers: true,
            done: false,
            redrawn: false,
        });
    });

    // The last `/model opus` said so too, so one look is not enough.
    assert_eq!(poll(cx, done()), (ChatActivity::Working, None, None));
    let asks = Some(CommandReply::ConfirmModel("Opus 5.5".into()));
    assert_eq!(poll(cx, asks), (ChatActivity::NeedsYou, Some("Opus 5.5".into()), None));

    // Nothing else goes to Claude while it asks: it would be the answer.
    chat.update(cx, |chat, cx| chat.composer.update(cx, |c, cx| c.set_value("go on", cx)));
    chat.update(cx, |chat, cx| {
        chat.send(cx);
        assert!(!chat.sending);
        assert_eq!(chat.composer.read(cx).value(cx), "go on");
        chat.note = None;
    });

    assert_eq!(poll(cx, done()), (ChatActivity::Working, None, None));
    assert_eq!(poll(cx, done()), (ChatActivity::Ready, None, Some("Set model to Opus 5.5".into())));
}

/// One agent at a time, as when focused: the chat of the other is dropped with
/// its column, and built again on the way back.
#[gpui::test]
fn a_draft_waits_while_another_agent_shows(cx: &mut TestAppContext) {
    struct OneAgent(Entity<AgentChat>);
    impl Render for OneAgent {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }
    // Takes one message, and refuses the next: nobody listens any more.
    let daemon = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = daemon.local_addr().unwrap().port();
    let chat = move |id: &str, cx: &mut App| -> Entity<AgentChat> {
        let config = serde_json::json!({"id": "c", "name": "x", "host": "127.0.0.1", "port": port});
        let client = RemoteActionClient::new(serde_json::from_value(config).unwrap(), String::new());
        cx.new(|cx| {
            let mut chat = AgentChat::new(client, id, None, cx);
            chat._poll = gpui::Task::ready(());
            chat
        })
    };
    cx.update(|cx| {
        gpui_component::init(cx);
        let theme = cx.new(|_| AppTheme::new(ThemeMode::Dark, true));
        cx.set_global(GlobalTheme(theme));
        let settings = cx.new(|_| SettingsState::new(Default::default()));
        cx.set_global(GlobalSettings(settings));
        cx.set_global(okena_ui::tokens::GlobalUiFontSize(|_| 13.0));
    });
    let (root, vcx) = cx.add_window_view(|_, cx| OneAgent(chat("remote:c:one", cx)));
    let switch = |vcx: &mut VisualTestContext, id: &str| {
        vcx.run_until_parked();
        let gone = vcx.update(|window, cx| {
            let next = chat(id, cx);
            next.read(cx).composer.clone().update(cx, |composer, cx| composer.focus(window, cx));
            root.update(cx, |root, cx| {
                cx.notify();
                std::mem::replace(&mut root.0, next).downgrade()
            })
        });
        vcx.run_until_parked();
        assert!(gone.upgrade().is_none(), "the chat that is out of view was kept");
    };
    let said = |vcx: &mut VisualTestContext| {
        vcx.run_until_parked();
        vcx.update(|_, cx| root.read(cx).0.read(cx).composer.read(cx).value(cx))
    };

    switch(vcx, "remote:c:one");
    vcx.simulate_input("compare this with");
    switch(vcx, "remote:c:two");
    assert_eq!(said(vcx), "", "a draft is its own agent's");
    vcx.simulate_input("other");
    switch(vcx, "remote:c:one");
    assert_eq!(said(vcx), "compare this with");
    // Typing goes on where it stopped, now with a picture.
    vcx.simulate_input(" that ");
    vcx.write_to_clipboard(gpui::ClipboardItem::new_image(&gpui::Image::from_bytes(gpui::ImageFormat::Png, vec![1])));
    vcx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-v" } else { "ctrl-v" });
    let written = said(vcx);
    assert!(written.starts_with("compare this with that ") && written.chars().count() > 23, "{written:?}");
    switch(vcx, "remote:c:two");
    assert_eq!(said(vcx), "other");
    switch(vcx, "remote:c:one");
    assert_eq!(said(vcx), written);
    vcx.update(|_, cx| {
        let composer = root.read(cx).0.read(cx).composer.clone();
        assert_eq!(composer.read(cx).images_in(&written).len(), 1);
    });
    // Emptied by hand, it stays empty.
    vcx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-a backspace" } else { "ctrl-a backspace" });
    switch(vcx, "remote:c:two");
    switch(vcx, "remote:c:one");
    assert_eq!(said(vcx), "");

    // Sent, and out of view before Claude has it: gone when it arrives, back
    // when it does not.
    let send_and_leave = |vcx: &mut VisualTestContext, text: &str| {
        vcx.simulate_input(text);
        vcx.run_until_parked();
        vcx.update(|_, cx| {
            let chat_now = root.read(cx).0.clone();
            chat_now.update(cx, |chat, cx| chat.send(cx));
            let next = chat("remote:c:two", cx);
            root.update(cx, |root, _| root.0 = next);
        });
        switch(vcx, "remote:c:one");
    };
    let answer = std::thread::spawn(move || {
        use std::io::{Read as _, Write as _};
        let (mut stream, _) = daemon.accept().unwrap();
        let mut asked = String::new();
        while !asked.contains("arrives") {
            let mut some = [0; 4096];
            let n = stream.read(&mut some).unwrap();
            assert!(n > 0, "{asked}");
            asked.push_str(&String::from_utf8_lossy(&some[..n]));
        }
        let body = r#"{"delivery":"pty"}"#;
        write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}", body.len()).unwrap();
    });
    send_and_leave(vcx, "arrives");
    answer.join().unwrap();
    assert_eq!(said(vcx), "");
    send_and_leave(vcx, "is lost");
    switch(vcx, "remote:c:two");
    switch(vcx, "remote:c:one");
    assert_eq!(said(vcx), "is lost");
}

/// Two messages wait for Claude: the first is edited and the second cancelled,
/// by their buttons, while another message is being written.
#[gpui::test]
fn queued_messages_are_edited_and_cancelled(cx: &mut TestAppContext) {
    use std::io::{Read as _, Write as _};
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_component::init(cx);
        let theme = cx.new(|_| AppTheme::new(ThemeMode::Dark, true));
        cx.set_global(GlobalTheme(theme));
        let settings = cx.new(|_| SettingsState::new(Default::default()));
        cx.set_global(GlobalSettings(settings));
        cx.set_global(okena_ui::tokens::GlobalUiFontSize(|_| 13.0));
    });
    let session = |queue: &[(&str, &str)], busy: bool| {
        let queue: Vec<_> = queue.iter().map(|(id, text)| serde_json::json!({"id": id, "text": text})).collect();
        serde_json::json!({
            "terminal_id": "t", "has_transcript": false, "hooks_attached": false, "channel_attached": false,
            "busy": busy, "queued_prompts": queue.len(), "queue": queue, "dialogs": [],
        })
    };
    // The daemon: what it says of the session, and the changes it was sent.
    let says = Arc::new(Mutex::new(session(&[("a", "first"), ("b", "second")], true)));
    let changes = Arc::new(Mutex::new(Vec::<String>::new()));
    let daemon = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = daemon.local_addr().unwrap().port();
    let (state, sent) = (says.clone(), changes.clone());
    std::thread::spawn(move || {
        for stream in daemon.incoming() {
            let (mut stream, mut asked) = (stream.unwrap(), Vec::new());
            let (head, body) = loop {
                let mut some = [0; 4096];
                let n = stream.read(&mut some).unwrap_or(0);
                asked.extend_from_slice(&some[..n]);
                let text = String::from_utf8_lossy(&asked).into_owned();
                let Some((head, body)) = text.split_once("\r\n\r\n") else {
                    if n == 0 { break Default::default() }
                    continue;
                };
                let length = head.to_ascii_lowercase().split("content-length: ").nth(1)
                    .and_then(|l| l.lines().next()?.trim().parse().ok()).unwrap_or(0);
                if body.len() >= length || n == 0 {
                    break (head.to_string(), body.to_string());
                }
            };
            let mut reply = "{}".to_string();
            if let Some(id) = head.split("/queue/").nth(1).and_then(|rest| rest.split(' ').next()) {
                sent.lock().push(format!("{id} {body}"));
            } else {
                reply = state.lock().to_string();
            }
            let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{reply}", reply.len());
        }
    });
    let config = serde_json::json!({"id": "c", "name": "x", "host": "127.0.0.1", "port": port});
    let client = RemoteActionClient::new(serde_json::from_value(config).unwrap(), String::new());
    let (chat, vcx) = cx.add_window_view(|_, cx| AgentChat::new(client, "t", None, cx));
    let until = |vcx: &mut VisualTestContext, what: &str, done: &dyn Fn(&AgentChat, &App) -> bool| {
        for _ in 0..500 {
            vcx.run_until_parked();
            if vcx.update(|_, cx| done(chat.read(cx), cx)) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("never: {what}");
    };
    let queued = |chat: &AgentChat| -> Vec<String> {
        chat.session.iter().flat_map(|s| &s.queue).map(|p| p.text.clone()).collect()
    };
    let click = |vcx: &mut VisualTestContext, button: &'static str| {
        vcx.run_until_parked();
        let at = vcx.debug_bounds(button).unwrap_or_else(|| panic!("no {button}")).center();
        vcx.simulate_click(at, Modifiers::default());
    };
    let boxed = |text: &'static str| move |chat: &AgentChat, cx: &App| chat.composer.read(cx).value(cx) == text;

    until(vcx, "the queue shows", &|chat, _| queued(chat) == ["first", "second"]);
    vcx.update(|window, cx| chat.read(cx).composer.clone().update(cx, |c, cx| c.focus(window, cx)));
    vcx.simulate_input("half a thought");

    // Escape leaves the message as it was, and brings back what was written.
    click(vcx, "chat-queue-edit-a");
    until(vcx, "in the box", &boxed("first"));
    until(vcx, "held", &|_, _| changes.lock().iter().any(|c| c == r#"a {"action":"hold"}"#));
    vcx.simulate_input(" nonsense");
    vcx.simulate_keystrokes("escape");
    until(vcx, "the draft is back", &boxed("half a thought"));
    until(vcx, "let go", &|_, _| changes.lock().iter().any(|c| c == r#"a {"action":"release"}"#));

    click(vcx, "chat-queue-edit-a");
    until(vcx, "in the box", &boxed("first"));
    vcx.simulate_input(", better");
    *says.lock() = session(&[("a", "first, better"), ("b", "second")], true);
    vcx.simulate_keystrokes("enter");
    until(vcx, "saved", &|chat, _| chat.editing.is_none() && queued(chat) == ["first, better", "second"]);
    assert!(changes.lock().iter().any(|c| c == r#"a {"action":"edit","text":"first, better"}"#));
    until(vcx, "the draft is back", &boxed("half a thought"));

    *says.lock() = session(&[("a", "first, better")], true);
    click(vcx, "chat-queue-cancel-b");
    until(vcx, "cancelled", &|chat, _| queued(chat) == ["first, better"]);
    assert_eq!(changes.lock().last().unwrap(), r#"b {"action":"cancel"}"#);
    assert!(vcx.update(|_, cx| chat.read(cx).pending.is_none()), "a cancelled message is not on its way");

    // Claude gets the other: on its way until the transcript has it.
    *says.lock() = session(&[], true);
    vcx.update(|_, cx| chat.update(cx, |chat, cx| chat.poll_now(cx)));
    until(vcx, "delivered", &|chat, _| chat.pending.as_ref().is_some_and(|p| p.text == "first, better"));

    // Delivered while it was being edited: the text is kept, as a new message.
    *says.lock() = session(&[("c", "third")], true);
    vcx.update(|_, cx| chat.update(cx, |chat, cx| chat.poll_now(cx)));
    until(vcx, "queued", &|chat, _| queued(chat) == ["third"]);
    click(vcx, "chat-queue-edit-c");
    until(vcx, "in the box", &boxed("third"));
    *says.lock() = session(&[], true);
    vcx.update(|_, cx| chat.update(cx, |chat, cx| chat.poll_now(cx)));
    until(vcx, "the edit ends", &|chat, _| chat.editing.is_none() && chat.note.is_some());
    assert!(vcx.update(|_, cx| boxed("third")(chat.read(cx), cx)));
}

/// Claude asks two things: one is answered with a click, the other in the
/// message box, and both go to the daemon as one answer.
#[gpui::test]
fn a_question_is_answered_with_a_click_and_in_words(cx: &mut TestAppContext) {
    use std::io::{Read as _, Write as _};
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_component::init(cx);
        let theme = cx.new(|_| AppTheme::new(ThemeMode::Dark, true));
        cx.set_global(GlobalTheme(theme));
        let settings = cx.new(|_| SettingsState::new(Default::default()));
        cx.set_global(GlobalSettings(settings));
        cx.set_global(okena_ui::tokens::GlobalUiFontSize(|_| 13.0));
    });
    let daemon = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let config = serde_json::json!({
        "id": "c", "name": "x", "host": "127.0.0.1", "port": daemon.local_addr().unwrap().port(),
    });
    let asked = std::thread::spawn(move || {
        let (mut stream, _) = daemon.accept().unwrap();
        let mut asked = String::new();
        while !asked.contains("}}") {
            let mut some = [0; 4096];
            let n = stream.read(&mut some).unwrap();
            assert!(n > 0, "{asked}");
            asked.push_str(&String::from_utf8_lossy(&some[..n]));
        }
        write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nconnection: close\r\ncontent-length: 2\r\n\r\n{{}}").unwrap();
        asked
    });
    let client = RemoteActionClient::new(serde_json::from_value(config).unwrap(), String::new());
    let question = |text: &str| serde_json::json!({
        "question": text, "header": "h", "multiSelect": false,
        "options": [{"label": "Yes", "description": "Frees 104 GB"}, {"label": "No", "description": "Keeps all"}],
    });
    let session: ApiClaudeSession = serde_json::from_value(serde_json::json!({
        "terminal_id": "t", "has_transcript": true, "hooks_attached": false, "channel_attached": false,
        "busy": true, "queued_prompts": 0,
        "dialogs": [{
            "id": "d1", "tool_name": "AskUserQuestion", "permission_suggestions": [], "created_at_ms": 1,
            "tool_input": {"questions": [question("Delete?"), question("When?")]},
        }],
    }))
    .unwrap();
    let (chat, vcx) = cx.add_window_view(|_, cx| {
        let mut chat = AgentChat::new(client, "t", None, cx);
        chat._poll = gpui::Task::ready(());
        chat.session = Some(session);
        chat
    });
    vcx.run_until_parked();

    let second = vcx.debug_bounds("chat-option-0-1").expect("the options show").center();
    vcx.simulate_click(second, Modifiers::default());
    let write = |vcx: &mut VisualTestContext, text: &str| {
        vcx.update(|_, cx| {
            chat.update(cx, |chat, cx| {
                chat.composer.update(cx, |c, cx| c.set_value(text, cx));
                chat.send(cx);
            })
        });
    };
    // A queued message being edited is saved, and answers nothing.
    vcx.update(|_, cx| {
        chat.update(cx, |chat, cx| {
            chat.editing = Some("q1".into());
            chat.composer.update(cx, |c, cx| c.set_value("better", cx));
            assert!(!chat.answer_in_words("better", cx));
            chat.editing = None;
        })
    });
    write(vcx, "after lunch");
    vcx.run_until_parked();

    let asked = asked.join().unwrap();
    assert!(asked.starts_with("POST /v1/claude/terminals/t/dialogs/d1 "), "{asked}");
    let body: serde_json::Value = serde_json::from_str(asked.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(body["decision"], "answer");
    assert_eq!(body["answers"], serde_json::json!({"Delete?": "No", "When?": "after lunch"}));
    vcx.update(|_, cx| assert_eq!(chat.read(cx).composer.read(cx).value(cx), "", "it was the answer, not a message"));
}

/// A conversation of 200 messages arrives while the chat is out of sight, as
/// in a tab behind another, or before its first frame. It opens on the newest.
#[gpui::test]
fn a_chat_opens_on_its_newest_message(cx: &mut TestAppContext) {
    struct Tab(Entity<AgentChat>, bool);
    impl Render for Tab {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            use gpui::prelude::FluentBuilder as _;
            let chat = gpui::AnyView::from(self.0.clone()).cached(gpui::StyleRefinement::default().size_full());
            div().size_full().when(self.1, |d| d.child(chat))
        }
    }
    cx.update(|cx| {
        gpui_component::init(cx);
        let theme = cx.new(|_| AppTheme::new(ThemeMode::Dark, true));
        cx.set_global(GlobalTheme(theme));
        let settings = cx.new(|_| SettingsState::new(Default::default()));
        cx.set_global(GlobalSettings(settings));
        cx.set_global(okena_ui::tokens::GlobalUiFontSize(|_| 13.0));
    });
    let session = serde_json::json!({
        "terminal_id": "t", "has_transcript": true, "hooks_attached": false, "channel_attached": false,
        "busy": false, "queued_prompts": 0, "dialogs": [],
    });
    let session: ApiClaudeSession = serde_json::from_value(session).unwrap();
    let page = |from: usize, to: usize, reset: bool| {
        let entries: Vec<_> = (from..to)
            .map(|i| serde_json::json!({
                "kind": "assistant", "uuid": format!("m{i}"), "text": format!("message {i}\n\n- one\n- two"),
            }))
            .collect();
        let page = serde_json::json!({
            "session_id": "s", "entries": entries, "cursor": to, "start": from, "reset": reset,
        });
        serde_json::from_value(page).unwrap()
    };
    for shown_first in [true, false] {
        let config = serde_json::json!({"id": "c", "name": "x", "host": "127.0.0.1", "port": 1});
        let client = RemoteActionClient::new(serde_json::from_value(config).unwrap(), String::new());
        let (tab, vcx) = cx.add_window_view(|_, cx| {
            let chat = cx.new(|cx| {
                let mut chat = AgentChat::new(client, "t", None, cx);
                chat._poll = gpui::Task::ready(());
                chat
            });
            Tab(chat, shown_first)
        });
        vcx.simulate_resize(size(px(700.0), px(600.0)));
        let chat = vcx.update(|_, cx| tab.read(cx).0.clone());
        let arrives = |vcx: &mut VisualTestContext, page| {
            vcx.run_until_parked();
            chat.update(vcx, |chat, cx| {
                chat.take(Fetched { session: Ok(session.clone()), page: Some(Ok(page)), reply: None }, cx);
            });
            // The rest of the window goes on drawing.
            tab.update(vcx, |_, cx| cx.notify());
            vcx.run_until_parked();
        };
        let show = |vcx: &mut VisualTestContext, shown| {
            tab.update(vcx, |tab, cx| {
                tab.1 = shown;
                cx.notify();
            });
            vcx.run_until_parked();
        };
        let above_end = |vcx: &mut VisualTestContext| {
            vcx.run_until_parked();
            vcx.update(|_, cx| {
                let scroll = &chat.read(cx).scroll;
                assert!(scroll.max_offset().y > px(1000.0), "{:?}", scroll.max_offset());
                scroll.max_offset().y + scroll.offset().y
            })
        };

        arrives(vcx, page(0, 200, true));
        show(vcx, true);
        assert_eq!(above_end(vcx), px(0.0), "opened, shown first: {shown_first}");
        // More of it while the terminal shows.
        show(vcx, false);
        arrives(vcx, page(200, 230, false));
        show(vcx, true);
        assert_eq!(above_end(vcx), px(0.0), "back from the terminal, shown first: {shown_first}");

        // A small step up holds through a redraw, and a larger one through a
        // new message, in sight or not.
        let wheel = |vcx: &mut VisualTestContext, y: f32| {
            let delta = gpui::ScrollDelta::Pixels(point(px(0.0), px(y)));
            vcx.simulate_event(gpui::ScrollEvent { position: point(px(300.0), px(200.0)), delta, ..Default::default() });
            chat.update(vcx, |_, cx| cx.notify());
        };
        wheel(vcx, 10.0);
        assert_eq!(above_end(vcx), px(10.0));
        wheel(vcx, 190.0);
        let offset = |vcx: &mut VisualTestContext| vcx.update(|_, cx| chat.read(cx).scroll.offset().y);
        assert_eq!(above_end(vcx), px(200.0));
        let reading = offset(vcx);
        arrives(vcx, page(230, 231, false));
        show(vcx, false);
        arrives(vcx, page(231, 232, false));
        show(vcx, true);
        assert_eq!(offset(vcx), reading, "what is read stays in place");
        // Back at the end, it follows again.
        wheel(vcx, -5000.0);
        arrives(vcx, page(232, 240, false));
        assert_eq!(above_end(vcx), px(0.0));
    }
}
