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

/// A tab added from the chat, and back to the chat by a click on its tab.
#[gpui::test]
fn a_new_tab_takes_the_keyboard_and_the_chat_gets_it_back(cx: &mut TestAppContext) {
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
        "layout": terminal("claude"),
    });
    let mut data = WorkspaceData::empty();
    data.projects.push(serde_json::from_value(project).unwrap());
    let window_id = WindowId::Extra("0d2dd6c1-7f39-4bb1-9f0c-1f3ac0c4a004".parse().unwrap());
    let workspace = cx.new(|_| Workspace::new(data));
    let focus = cx.new(|_| FocusManager::new());
    focus.update(cx, |fm, cx| {
        workspace.update(cx, |ws, cx| ws.set_focused_terminal(fm, "p".into(), vec![], cx));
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
            workspace.clone(),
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
    let sent = || std::mem::take(&mut *typed.0.lock());

    vcx.simulate_input("hi");
    assert_eq!(said(&mut vcx), "hi");
    vcx.simulate_keystrokes(key("cmd-t", "ctrl-shift-t"));
    assert_eq!(*asked.0.lock(), ["tab []"]);

    // The daemon's answer: the new tab is in front and has the keyboard.
    vcx.update(|_, cx| {
        focus.update(cx, |fm, cx| {
            workspace.update(cx, |ws, cx| {
                let leaf = serde_json::from_value(terminal("shell")).unwrap();
                ws.add_tab_with_leaf(fm, "p", &[], leaf, cx);
            });
        });
    });
    vcx.run_until_parked();
    vcx.simulate_keystrokes("x");
    assert_eq!(sent(), [("shell".to_string(), "x".to_string())]);
    assert_eq!(said(&mut vcx), "hi");

    // A click on the first tab: the chat is still there, message and all.
    vcx.simulate_click(point(px(40.0), px(14.0)), Modifiers::default());
    assert!(asked.0.lock().last().unwrap().starts_with("SetActiveTab"), "{:?}", asked.0.lock());
    vcx.update(|_, cx| workspace.update(cx, |ws, cx| ws.set_active_tab("p", &[], 0, cx)));
    vcx.run_until_parked();
    vcx.simulate_input("!");
    assert_eq!(said(&mut vcx), "hi!");
    assert!(sent().is_empty());

    // Another one, from inside the group.
    vcx.simulate_keystrokes(key("cmd-t", "ctrl-shift-t"));
    assert_eq!(asked.0.lock().last().unwrap(), "tab [0]");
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
    vcx.update(|_, cx| chat.read(cx).scroll.set_offset(point(px(0.0), px(0.0))));
    vcx.update(|_, cx| chat.update(cx, |_, cx| cx.notify()));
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
