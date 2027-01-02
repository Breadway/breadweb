//! Spaces and their tabs, and the file they are kept in.

use std::{fs, path::Path};

use anyhow::Result;
use serde::{Deserialize, Serialize};

pub type Id = i32;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tab {
    pub id: Id,
    pub url: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub muted: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Space {
    pub id: Id,
    pub name: String,
    pub icon: String,
    /// Its cookies and logins are not shared with the other spaces.
    #[serde(default)]
    pub own_logins: bool,
    /// Nothing about it is written down, and it is gone once it is closed.
    #[serde(skip)]
    pub private: bool,
    #[serde(default)]
    pub tabs: Vec<Tab>,
    #[serde(default)]
    pub active: Option<Id>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClosedTab {
    pub space: Id,
    pub url: String,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub at: usize,
}

impl Space {
    /// Its tabs as the sidebar shows them.
    pub fn order(&self) -> Vec<&Tab> {
        let pinned = self.tabs.iter().filter(|t| t.pinned);
        pinned
            .chain(self.tabs.iter().filter(|t| !t.pinned))
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub spaces: Vec<Space>,
    /// The id of the space that is shown.
    pub active: Id,
    /// Never used twice, because a space's logins are kept under its id.
    next: Id,
    #[serde(default = "sidebar_width_default")]
    pub sidebar_width: f32,
    #[serde(default = "sidebar_open_default")]
    pub sidebar_open: bool,
    /// Closed tabs that can be opened again, the oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub closed: Vec<ClosedTab>,
}

fn sidebar_width_default() -> f32 {
    240.0
}

fn sidebar_open_default() -> bool {
    true
}

impl Default for State {
    fn default() -> Self {
        let mut state = Self {
            spaces: Vec::new(),
            active: 0,
            next: 1,
            sidebar_width: sidebar_width_default(),
            sidebar_open: sidebar_open_default(),
            closed: Vec::new(),
        };
        state.add_space("Personal", "globe", false);
        state
    }
}

impl State {
    fn id(&mut self) -> Id {
        self.next += 1;
        self.next - 1
    }

    /// The space that is shown. There is always at least one.
    pub fn space(&self) -> &Space {
        let shown = self.spaces.iter().find(|s| s.id == self.active);
        shown.unwrap_or(&self.spaces[0])
    }

    pub fn space_mut(&mut self) -> &mut Space {
        let shown = self.spaces.iter().position(|s| s.id == self.active);
        &mut self.spaces[shown.unwrap_or(0)]
    }

    pub fn find_space(&mut self, id: Id) -> Option<&mut Space> {
        self.spaces.iter_mut().find(|s| s.id == id)
    }

    pub fn home_of(&self, tab: Id) -> Option<&Space> {
        self.spaces
            .iter()
            .find(|s| s.tabs.iter().any(|t| t.id == tab))
    }

    pub fn tab(&self, id: Id) -> Option<&Tab> {
        self.spaces
            .iter()
            .flat_map(|s| &s.tabs)
            .find(|t| t.id == id)
    }

    pub fn tab_mut(&mut self, id: Id) -> Option<&mut Tab> {
        self.spaces
            .iter_mut()
            .flat_map(|s| &mut s.tabs)
            .find(|t| t.id == id)
    }

    /// Adds a space and shows it.
    pub fn add_space(&mut self, name: &str, icon: &str, own_logins: bool) -> Id {
        let id = self.id();
        self.spaces.push(Space {
            id,
            name: name.into(),
            icon: icon.into(),
            own_logins,
            private: false,
            tabs: Vec::new(),
            active: None,
        });
        self.active = id;
        id
    }

    /// Shows the private space, which is made if there is none.
    pub fn show_private(&mut self) -> Id {
        if let Some(space) = self.spaces.iter().find(|s| s.private) {
            self.active = space.id;
            return space.id;
        }
        let id = self.add_space("Private", "mask", true);
        self.space_mut().private = true;
        id
    }

    /// Closes every tab that is not an Essential.
    pub fn keep_essentials(&mut self) {
        for space in &mut self.spaces {
            space.tabs.retain(|t| t.pinned);
            let here = |id: &Id| space.tabs.iter().any(|t| t.id == *id);
            space.active = space.active.filter(here);
        }
    }

    /// What to bring back at startup. A crash recovery keeps every saved tab,
    /// even when the setting says not to reopen tabs.
    pub fn for_reopen(&mut self, reopen_tabs: bool, resumed: bool) {
        if !reopen_tabs && !resumed {
            self.keep_essentials();
        }
    }

    /// Leaves the private space, for what comes from outside it.
    pub fn show_public(&mut self) {
        if self.space().private
            && let Some(space) = self.spaces.iter().find(|s| !s.private)
        {
            self.active = space.id;
        }
    }

    pub fn is_private(&self, tab: Id) -> bool {
        self.home_of(tab).is_some_and(|s| s.private)
    }

    /// One that is not private always stays, as there has to be one to keep.
    pub fn can_remove(&self, id: Id) -> bool {
        self.spaces.iter().any(|s| s.id != id && !s.private)
    }

    /// Removes a space, unless it is the last one, and returns its tabs.
    pub fn remove_space(&mut self, id: Id) -> Vec<Id> {
        let Some(at) = self.spaces.iter().position(|s| s.id == id) else {
            return Vec::new();
        };
        if !self.can_remove(id) {
            return Vec::new();
        }
        let gone = self.spaces.remove(at);
        if self.active == id {
            self.active = self.spaces[at.min(self.spaces.len() - 1)].id;
        }
        gone.tabs.iter().map(|t| t.id).collect()
    }

    /// Adds a tab after the one it came from, or at the end.
    pub fn add_tab(&mut self, url: &str, from: Option<Id>, show: bool) -> Id {
        let id = self.id();
        let home = from.and_then(|f| self.home_of(f)).map(|s| s.id);
        if let Some(home) = home.filter(|_| show) {
            self.active = home;
        }
        let space = match home.and_then(|h| self.spaces.iter().position(|s| s.id == h)) {
            Some(at) => &mut self.spaces[at],
            None => self.space_mut(),
        };
        let at = space
            .tabs
            .iter()
            .position(|t| Some(t.id) == from)
            .map_or(space.tabs.len(), |at| at + 1);
        space.tabs.insert(
            at,
            Tab {
                id,
                url: url.into(),
                title: String::new(),
                pinned: false,
                muted: false,
            },
        );
        if show || space.active.is_none() {
            space.active = Some(id);
        }
        id
    }

    pub fn show_tab(&mut self, id: Id) {
        if let Some(space) = self.home_of(id).map(|s| s.id) {
            self.active = space;
            self.space_mut().active = Some(id);
        }
    }

    /// Put a closed tab back in its space and place.
    pub fn reopen_tab(
        &mut self,
        space: Id,
        url: String,
        pinned: bool,
        muted: bool,
        at: usize,
    ) -> Option<Id> {
        let id = self.id();
        let tab = self.find_space(space)?;
        let at = at.min(tab.tabs.len());
        tab.tabs.insert(
            at,
            Tab {
                id,
                url,
                title: String::new(),
                pinned,
                muted,
            },
        );
        tab.active = Some(id);
        self.active = space;
        Some(id)
    }

    /// Removes a tab and shows its neighbour.
    pub fn remove_tab(&mut self, id: Id) -> Option<Tab> {
        let home = self.home_of(id)?.id;
        let space = self.find_space(home)?;
        let order: Vec<Id> = space.order().iter().map(|t| t.id).collect();
        let place = order.iter().position(|t| *t == id)?;
        if space.active == Some(id) {
            let next = order.get(place + 1);
            space.active = next.or(order[..place].last()).copied();
        }
        let at = space.tabs.iter().position(|t| t.id == id)?;
        Some(space.tabs.remove(at))
    }

    /// The tab this many places along, going round at the ends.
    pub fn along(&self, by: i32) -> Option<Id> {
        let space = self.space();
        let order = space.order();
        let now = order.iter().position(|t| Some(t.id) == space.active)?;
        let to = (now as i32 + by).rem_euclid(order.len() as i32);
        Some(order[to as usize].id)
    }

    pub fn load(file: &Path) -> Result<Option<Self>> {
        let text = match fs::read_to_string(file) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            text => text?,
        };
        let mut state: Self = serde_json::from_str(&text)?;
        anyhow::ensure!(!state.spaces.is_empty(), "there are no spaces in it");
        // An id that is used again could show one space's logins in another.
        let ids = |s: &Space| s.tabs.iter().map(|t| t.id).chain([s.id]).max();
        let most = state.spaces.iter().filter_map(ids).max().unwrap_or(0);
        state.next = state.next.max(most + 1);
        Ok(Some(state))
    }

    pub fn save(&self, file: &Path) -> Result<()> {
        let mut kept = self.clone();
        kept.spaces.retain(|s| !s.private);
        if !kept.spaces.iter().any(|s| s.id == kept.active)
            && let Some(first) = kept.spaces.first()
        {
            kept.active = first.id;
        }
        kept.closed
            .retain(|tab| kept.spaces.iter().any(|space| space.id == tab.space));
        crate::store::save_json(file, &kept)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_tabs(n: i32) -> (State, Vec<Id>) {
        let mut state = State::default();
        let ids = (0..n)
            .map(|i| state.add_tab(&format!("https://{i}.test"), None, true))
            .collect();
        (state, ids)
    }

    #[test]
    fn a_reopened_tab_keeps_its_space_place_and_settings() {
        let (mut state, ids) = with_tabs(3);
        state.tab_mut(ids[1]).unwrap().pinned = true;
        state.tab_mut(ids[1]).unwrap().muted = true;
        let space = state.active;
        let reopened = state
            .reopen_tab(space, "https://restored.test".into(), true, true, 1)
            .unwrap();
        assert_eq!(state.space().active, Some(reopened));
        assert_eq!(state.space().tabs[1].url, "https://restored.test");
        assert!(state.space().tabs[1].pinned);
        assert!(state.space().tabs[1].muted);
    }

    #[test]
    fn closing_a_tab_shows_its_neighbour() {
        let (mut state, ids) = with_tabs(3);
        state.show_tab(ids[1]);
        state.remove_tab(ids[1]);
        assert_eq!(state.space().active, Some(ids[2]));
        state.remove_tab(ids[2]);
        assert_eq!(state.space().active, Some(ids[0]));
        state.remove_tab(ids[0]);
        assert_eq!(state.space().active, None);
    }

    #[test]
    fn closing_another_tab_changes_nothing_else() {
        let (mut state, ids) = with_tabs(3);
        state.remove_tab(ids[0]);
        assert_eq!(state.space().active, Some(ids[2]));
    }

    #[test]
    fn pinned_tabs_come_first_and_stepping_goes_round() {
        let (mut state, ids) = with_tabs(3);
        state.tab_mut(ids[2]).unwrap().pinned = true;
        assert_eq!(state.space().order()[0].id, ids[2]);
        assert_eq!(state.along(1), Some(ids[0]));
        assert_eq!(state.along(-1), Some(ids[1]));
    }

    #[test]
    fn a_link_opens_beside_its_tab_even_in_a_hidden_space() {
        let (mut state, ids) = with_tabs(2);
        let first = state.active;
        let second = state.add_space("Work", "note", true);
        let new = state.add_tab("https://new.test", Some(ids[0]), false);
        assert_eq!(state.active, second);
        assert_eq!(state.home_of(new).unwrap().id, first);
        assert_eq!(state.home_of(new).unwrap().tabs[1].id, new);
    }

    #[test]
    fn the_last_space_stays() {
        let (mut state, ids) = with_tabs(1);
        let first = state.active;
        assert!(state.remove_space(first).is_empty());
        let second = state.add_space("Work", "note", false);
        assert_eq!(state.remove_space(first), ids);
        assert_eq!(state.active, second);
    }

    #[test]
    fn only_essentials_can_be_kept() {
        let (mut state, ids) = with_tabs(2);
        state.tab_mut(ids[0]).unwrap().pinned = true;
        state.keep_essentials();
        assert_eq!(state.space().tabs.len(), 1);
        assert_eq!(state.space().active, None);
    }

    #[test]
    fn crash_recovery_keeps_every_tab_even_when_reopen_is_off() {
        let (mut state, ids) = with_tabs(2);
        state.tab_mut(ids[0]).unwrap().pinned = true;
        state.show_tab(ids[1]);
        let mut normal = state.clone();
        normal.for_reopen(false, false);
        assert_eq!(normal.space().tabs.len(), 1);
        let mut resumed = state.clone();
        resumed.for_reopen(false, true);
        assert_eq!(resumed, state);
        assert_eq!(resumed.space().active, Some(ids[1]));
        let mut reopen_on = state.clone();
        reopen_on.for_reopen(true, false);
        assert_eq!(reopen_on, state);
    }

    #[test]
    fn closed_tabs_are_kept_for_public_spaces_only() {
        let file = std::env::temp_dir().join(format!("breadweb-closed-{}", std::process::id()));
        let (mut state, ids) = with_tabs(2);
        let public = state.active;
        state.closed.push(ClosedTab {
            space: public,
            url: "https://closed.test".into(),
            pinned: false,
            muted: true,
            at: 0,
        });
        let private = state.show_private();
        let secret = state.add_tab("https://secret.test", None, true);
        state.remove_tab(secret);
        state.closed.push(ClosedTab {
            space: private,
            url: "https://secret.test".into(),
            pinned: false,
            muted: false,
            at: 0,
        });
        state.show_tab(ids[0]);
        state.save(&file).unwrap();
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.contains("closed.test") && !text.contains("secret"));
        let back = State::load(&file).unwrap().unwrap();
        assert_eq!(back.closed.len(), 1);
        assert_eq!(back.closed[0].url, "https://closed.test");
        fs::remove_file(file).unwrap();
    }

    #[test]
    fn a_private_space_is_not_written_down() {
        let file = std::env::temp_dir().join(format!("breadweb-private-{}", std::process::id()));
        let (mut state, ids) = with_tabs(1);
        let first = state.active;
        let private = state.show_private();
        let tab = state.add_tab("https://secret.test", None, true);
        assert!(state.is_private(tab) && !state.is_private(ids[0]));
        assert_eq!(state.show_private(), private);
        assert!(!state.can_remove(first) && state.can_remove(private));
        state.save(&file).unwrap();
        assert!(!fs::read_to_string(&file).unwrap().contains("secret"));
        let back = State::load(&file).unwrap().unwrap();
        assert_eq!((back.active, back.spaces.len()), (first, 1));
        fs::remove_file(file).unwrap();
    }

    #[test]
    fn it_is_the_same_after_a_restart_and_ids_are_new() {
        let dir = std::env::temp_dir().join(format!("breadweb-state-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("spaces.json");
        assert!(State::load(&file).unwrap().is_none());
        let (mut state, _) = with_tabs(2);
        let gone = state.add_space("Work", "note", true);
        state.remove_space(gone);
        state.save(&file).unwrap();
        let mut back = State::load(&file).unwrap().unwrap();
        assert_eq!(back, state);
        assert!(back.add_space("New", "note", true) > gone);
        fs::write(&file, "{").unwrap();
        assert!(State::load(&file).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}
