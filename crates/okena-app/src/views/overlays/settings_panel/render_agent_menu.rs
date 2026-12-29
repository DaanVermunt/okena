//! Settings → Agent List → "Right-Click Menu": which items an agent's menu in
//! the sidebar has, and their order, by dragging or with the arrows.

use crate::settings::settings_entity;
use crate::theme::theme;
use crate::ui::tokens::ui_text_md;
use crate::workspace::settings::{AgentMenuItem, AgentMenuSettings};
use gpui::prelude::*;
use gpui::*;
use okena_ui::button::button;
use okena_ui::icon_button::icon_button;

use super::SettingsPanel;
use super::components::*;

/// A menu item being dragged to another place.
#[derive(Clone)]
struct MenuItemDrag(AgentMenuItem);

struct MenuItemDragView(AgentMenuItem);

impl Render for MenuItemDragView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        div()
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(4.0))
            .bg(rgb(t.bg_primary))
            .border_1()
            .border_color(rgb(t.border_active))
            .text_size(ui_text_md(cx))
            .text_color(rgb(t.text_primary))
            .child(self.0.label())
    }
}

fn update_menu(cx: &mut App, change: impl FnOnce(&mut AgentMenuSettings)) {
    settings_entity(cx).update(cx, |state, cx| {
        state.update_agent_list(|list| change(&mut list.menu), cx);
    });
}

impl SettingsPanel {
    pub(super) fn render_agent_menu_items(
        &self,
        menu: &AgentMenuSettings,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = theme(cx);
        let items = menu.arranged();
        let mut section = section_container(&t);
        for (i, item) in items.iter().copied().enumerate() {
            let id = item.id();
            // The neighbour each arrow swaps it with.
            let arrow = |name: &str, icon: &'static str, target: Option<AgentMenuItem>| {
                let button_id = format!("agent-menu-{name}-{id}");
                icon_button(ElementId::Name(button_id.clone().into()), icon, &t)
                    .debug_selector(move || button_id)
                    .when(target.is_none(), |b| b.opacity(0.3))
                    .when_some(target, |b, target| {
                        b.on_click(move |_, _, cx| update_menu(cx, |menu| menu.move_to(item, target)))
                    })
            };
            let up = i.checked_sub(1).map(|above| items[above]);
            let down = items.get(i + 1).copied();
            let shown = menu.shows(item);
            section = section.child(
                settings_row_with_desc(
                    format!("agent-menu-item-{id}"),
                    item.label(),
                    item.describe(),
                    &t,
                    cx,
                    i + 1 < items.len(),
                )
                .debug_selector(move || format!("agent-menu-item-{id}"))
                .on_drag(MenuItemDrag(item), |drag, _, _, cx| {
                    cx.new(|_| MenuItemDragView(drag.0))
                })
                .drag_over::<MenuItemDrag>(move |style, _, _, _| {
                    style.bg(okena_ui::theme::with_alpha(t.border_active, 0.18))
                })
                .on_drop(move |drag: &MenuItemDrag, _, cx| {
                    let dragged = drag.0;
                    update_menu(cx, |menu| menu.move_to(dragged, item));
                })
                .child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(6.0))
                        .child(arrow("up", "icons/chevron-up.svg", up))
                        .child(arrow("down", "icons/chevron-down.svg", down))
                        .child(
                            toggle_switch(format!("agent-menu-{id}-toggle"), shown, &t)
                                .debug_selector(move || format!("agent-menu-{id}-toggle"))
                                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                    update_menu(cx, |menu| menu.set_shown(item, !shown));
                                }),
                        ),
                ),
            );
        }
        div()
            .child(section_header("Right-Click Menu", &t, cx))
            .child(section_note(
                "Drag to reorder. An item that does not apply to an agent stays out of its menu.",
                &t,
                cx,
            ))
            .child(section)
            .when(!menu.is_default(), |d| {
                d.child(
                    div().flex().justify_end().mx(px(16.0)).mb(px(6.0)).child(
                        button("agent-menu-reset", "Restore Default Menu", &t)
                            .debug_selector(|| "agent-menu-reset".to_string())
                            .on_click(|_, _, cx| update_menu(cx, |menu| *menu = Default::default())),
                    ),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::super::SettingsPanel;
    use crate::settings::{GlobalSettings, SettingsState, settings};
    use crate::theme::{AppTheme, GlobalTheme, ThemeMode};
    use crate::workspace::settings::{AgentMenuItem, AgentMenuSettings, AppSettings};
    use crate::workspace::state::{Workspace, WorkspaceData};
    use gpui::{
        AppContext, Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext, px,
        size,
    };

    fn center(vcx: &mut VisualTestContext, selector: &'static str) -> Point<Pixels> {
        vcx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector}")).center()
    }

    fn click(vcx: &mut VisualTestContext, selector: &'static str) {
        let at = center(vcx, selector);
        vcx.simulate_click(at, Modifiers::default());
        vcx.run_until_parked();
    }

    fn menu(vcx: &mut VisualTestContext) -> AgentMenuSettings {
        vcx.update(|_, cx| settings(cx).sidebar.agent_list.menu)
    }

    #[gpui::test]
    fn the_menu_is_chosen_by_switch_arrow_and_drag_and_restored(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            let theme = cx.new(|_| AppTheme::new(ThemeMode::Dark, true));
            cx.set_global(GlobalTheme(theme));
            cx.set_global(okena_ui::theme::GlobalThemeProvider(crate::theme::theme));
            let state = cx.new(|_| SettingsState::new(AppSettings::default()));
            cx.set_global(GlobalSettings(state));
        });
        let workspace = cx.new(|_| Workspace::new(WorkspaceData::empty()));
        let (panel, vcx) = cx.add_window_view(|_, cx| {
            SettingsPanel::new_at(workspace, Some("agent-list"), None, None, None, cx)
        });
        vcx.simulate_resize(size(px(1200.0), px(900.0)));
        vcx.run_until_parked();
        // The menu is at the foot of a page that scrolls.
        let to_foot = |vcx: &mut VisualTestContext| {
            panel.update(vcx, |panel, cx| {
                panel.content_scroll.scroll_to_bottom();
                cx.notify();
            });
            vcx.run_until_parked();
        };
        to_foot(vcx);
        assert!(vcx.debug_bounds("agent-menu-reset").is_none(), "nothing to restore yet");

        click(vcx, "agent-menu-snooze_1d-toggle");
        assert!(!menu(vcx).shows(AgentMenuItem::SnoozeDay));
        to_foot(vcx);
        click(vcx, "agent-menu-up-archive");
        let at = |menu: AgentMenuSettings, item| {
            menu.arranged().iter().position(|x| *x == item).expect("listed")
        };
        assert!(at(menu(vcx), AgentMenuItem::Archive) < at(menu(vcx), AgentMenuItem::Space));

        let from = center(vcx, "agent-menu-item-archive");
        let to = center(vcx, "agent-menu-item-new_agent");
        vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
        let part = from + gpui::point(px(0.0), px(-20.0));
        vcx.simulate_mouse_move(part, MouseButton::Left, Modifiers::default());
        vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
        vcx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
        vcx.run_until_parked();
        let now = menu(vcx);
        assert_eq!(at(now.clone(), AgentMenuItem::Archive) + 1, at(now, AgentMenuItem::NewAgent));
        let archive = center(vcx, "agent-menu-item-archive").y;
        assert!(archive < center(vcx, "agent-menu-item-new_agent").y);

        click(vcx, "agent-menu-reset");
        assert!(menu(vcx).is_default());
    }
}
