//! What an agent's right-click menu in the sidebar offers, and in which order
//! (`sidebar.agent_list.menu`).

use serde::{Deserialize, Serialize};

/// One entry of the menu. Some stand for what fits the agent at that moment
/// (`Pin` is "Pin to top" or "Unpin"), and one that does not apply to an agent
/// is left out of its menu whatever is chosen here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentMenuItem {
    MoveToTop,
    MoveToBottom,
    Pin,
    View,
    Settle,
    Wake,
    SnoozeHour,
    SnoozeFourHours,
    SnoozeDay,
    Orchestrator,
    NewAgent,
    Resident,
    Rename,
    Space,
    Archive,
    Delete,
}

impl AgentMenuItem {
    /// Every item, in the order the menu has until one is chosen.
    pub const ALL: [Self; 16] = [
        Self::MoveToTop,
        Self::MoveToBottom,
        Self::Pin,
        Self::View,
        Self::Settle,
        Self::Wake,
        Self::SnoozeHour,
        Self::SnoozeFourHours,
        Self::SnoozeDay,
        Self::Orchestrator,
        Self::NewAgent,
        Self::Resident,
        Self::Rename,
        Self::Space,
        Self::Archive,
        Self::Delete,
    ];

    /// Its name in the settings file.
    pub const fn id(self) -> &'static str {
        match self {
            Self::MoveToTop => "move_to_top",
            Self::MoveToBottom => "move_to_bottom",
            Self::Pin => "pin",
            Self::View => "view",
            Self::Settle => "settle",
            Self::Wake => "wake",
            Self::SnoozeHour => "snooze_1h",
            Self::SnoozeFourHours => "snooze_4h",
            Self::SnoozeDay => "snooze_1d",
            Self::Orchestrator => "orchestrator",
            Self::NewAgent => "new_agent",
            Self::Resident => "resident",
            Self::Rename => "rename",
            Self::Space => "space",
            Self::Archive => "archive",
            Self::Delete => "delete",
        }
    }

    fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|item| item.id() == id)
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::MoveToTop => "Move to Top",
            Self::MoveToBottom => "Move to Bottom",
            Self::Pin => "Pin / Unpin",
            Self::View => "Add to / Remove from Agents View",
            Self::Settle => "Settle",
            Self::Wake => "Wake Now",
            Self::SnoozeHour => "Snooze 1 Hour",
            Self::SnoozeFourHours => "Snooze 4 Hours",
            Self::SnoozeDay => "Snooze 1 Day",
            Self::Orchestrator => "Make Orchestrator / Plain Agent",
            Self::NewAgent => "New Agent",
            Self::Resident => "Make Resident",
            Self::Rename => "Rename",
            Self::Space => "Move to Space",
            Self::Archive => "Archive",
            Self::Delete => "Delete",
        }
    }

    pub const fn describe(self) -> &'static str {
        match self {
            Self::MoveToTop | Self::MoveToBottom => "Where agents are in a custom order",
            Self::Pin => "Where agents are not in a custom order",
            Self::View => "Whether this window's Agents overview shows it",
            Self::Settle => "On an agent that asks for you: mark it seen until it does something new",
            Self::Wake => "On a snoozed agent",
            Self::SnoozeHour | Self::SnoozeFourHours | Self::SnoozeDay => {
                "On an agent that is not snoozed"
            }
            Self::Orchestrator => "Give or take the role, where the software factory is on",
            Self::NewAgent => "Another agent on the same work",
            Self::Resident => "Keep an agent that is on no ticket or document",
            Self::Rename => "Change its name",
            Self::Space => "One line per other space",
            Self::Archive => "Stop it and move it to Closed agents, where it can be resumed. Its worktrees stay",
            Self::Delete => "Asks first, and can take its worktrees along",
        }
    }
}

/// `sidebar.agent_list.menu`. Kept as names, so that a settings file from a
/// newer okena, with an item this one does not know, still loads.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMenuSettings {
    /// The items in the order chosen. One left out goes where it is by default.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub order: Vec<String>,
    /// The items turned off.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden: Vec<String>,
}

impl AgentMenuSettings {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Every item once, in the order chosen, those turned off included.
    pub fn arranged(&self) -> Vec<AgentMenuItem> {
        let mut items: Vec<AgentMenuItem> = Vec::with_capacity(AgentMenuItem::ALL.len());
        for item in self.order.iter().filter_map(|id| AgentMenuItem::from_id(id)) {
            if !items.contains(&item) {
                items.push(item);
            }
        }
        // One the order does not name comes after the item it follows by default.
        for (i, item) in AgentMenuItem::ALL.into_iter().enumerate() {
            if items.contains(&item) {
                continue;
            }
            let at = i
                .checked_sub(1)
                .and_then(|before| items.iter().position(|x| *x == AgentMenuItem::ALL[before]))
                .map_or(0, |before| before + 1);
            items.insert(at, item);
        }
        items
    }

    pub fn shows(&self, item: AgentMenuItem) -> bool {
        !self.hidden.iter().any(|id| id == item.id())
    }

    pub fn set_shown(&mut self, item: AgentMenuItem, on: bool) {
        self.hidden.retain(|id| id != item.id());
        if !on {
            self.hidden.push(item.id().to_string());
        }
    }

    /// Put `item` where `target` is, the ones between making room.
    pub fn move_to(&mut self, item: AgentMenuItem, target: AgentMenuItem) {
        let mut items = self.arranged();
        let (Some(from), Some(to)) = (
            items.iter().position(|x| *x == item),
            items.iter().position(|x| *x == target),
        ) else {
            return;
        };
        let moved = items.remove(from);
        items.insert(to, moved);
        self.order = if items == AgentMenuItem::ALL {
            Vec::new()
        } else {
            items.into_iter().map(|x| x.id().to_string()).collect()
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_moved_item_takes_the_place_of_its_target_both_ways() {
        let mut menu = AgentMenuSettings::default();
        assert_eq!(menu.arranged(), AgentMenuItem::ALL);
        menu.move_to(AgentMenuItem::Archive, AgentMenuItem::MoveToTop);
        assert_eq!(menu.arranged()[..2], [AgentMenuItem::Archive, AgentMenuItem::MoveToTop]);
        menu.move_to(AgentMenuItem::Archive, AgentMenuItem::Space);
        assert!(menu.is_default(), "back where it was, nothing is kept");
    }

    #[test]
    fn an_order_with_unknown_double_and_missing_items_still_has_each_once() {
        let menu: AgentMenuSettings = serde_json::from_value(serde_json::json!({
            "order": ["delete", "from_the_future", "rename", "delete"],
            "hidden": ["from_the_future", "pin"],
        }))
        .unwrap();
        let items = menu.arranged();
        assert_eq!(items.len(), AgentMenuItem::ALL.len());
        for item in AgentMenuItem::ALL {
            assert_eq!(items.iter().filter(|x| **x == item).count(), 1, "{item:?}");
        }
        let at = |item| items.iter().position(|x| *x == item).unwrap();
        assert!(at(AgentMenuItem::Delete) < at(AgentMenuItem::Rename));
        assert_eq!(at(AgentMenuItem::Archive), at(AgentMenuItem::Rename) + 2);
        assert!(!menu.shows(AgentMenuItem::Pin));
        assert!(menu.shows(AgentMenuItem::Archive));
    }
}
