use crate::library::Package;
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Location {
    SharedInstall,
    ClaudeLink,
}

impl Location {
    pub const ALL: [Self; 2] = [Self::SharedInstall, Self::ClaudeLink];

    pub fn label(self) -> &'static str {
        match self {
            Self::SharedInstall => "Shared install",
            Self::ClaudeLink => "Claude link",
        }
    }
    pub fn help(self) -> &'static str {
        match self {
            Self::SharedInstall => {
                "One copy in ~/.agents/skills/. Codex, OpenCode, Pi, and DeepSeek Harness can discover skills here."
            }
            Self::ClaudeLink => {
                "Links this skill into ~/.claude/skills/ for Claude Code. The files stay in the shared folder."
            }
        }
    }
    pub fn action(self, enable: bool) -> &'static str {
        match (self, enable) {
            (Self::SharedInstall, true) => "Install shared copy",
            (Self::SharedInstall, false) => "Uninstall",
            (Self::ClaudeLink, true) => "Link to Claude",
            (Self::ClaudeLink, false) => "Remove Claude link",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Entry {
    #[default]
    Missing,
    Managed,
    External,
    Occupied,
}

impl Entry {
    pub fn present(self) -> bool {
        matches!(self, Self::Managed | Self::External)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SkillLocations {
    pub shared: Entry,
    pub claude: Entry,
    pub has_claude_variant: bool,
}

impl SkillLocations {
    pub fn entry(self, location: Location) -> Entry {
        match location {
            Location::SharedInstall => self.shared,
            Location::ClaudeLink => self.claude,
        }
    }
    pub fn can_change(self, location: Location, enable: bool) -> bool {
        match (location, enable) {
            (Location::SharedInstall, true) => self.shared == Entry::Missing,
            (Location::SharedInstall, false) => {
                self.shared == Entry::Managed && self.claude != Entry::External
            }
            (Location::ClaudeLink, true) => {
                self.claude == Entry::Missing
                    && (self.has_claude_variant
                        || matches!(self.shared, Entry::Missing | Entry::Managed))
            }
            (Location::ClaudeLink, false) => self.claude == Entry::Managed,
        }
    }
}

pub struct ColumnState {
    pub present: usize,
    pub total: usize,
    pub enable: bool,
    pub candidates: BTreeSet<String>,
}

pub struct LocationChange {
    pub package: Package,
    pub location: Location,
    pub enable: bool,
    pub selected: BTreeSet<String>,
}

impl Package {
    pub fn location_column(&self, location: Location) -> ColumnState {
        let total = self.locations.len();
        let present = self
            .locations
            .values()
            .filter(|v| v.entry(location).present())
            .count();
        let eligible = |name: &str, slot: SkillLocations, enable| {
            slot.can_change(location, enable)
                && !(enable && !self.installed.contains(name) && self.external.contains_key(name))
                && (!enable
                    || self.problem.is_none()
                    || location == Location::ClaudeLink
                        && (slot.shared == Entry::Managed || slot.has_claude_variant))
        };
        let enable = self.locations.iter().any(|(n, s)| eligible(n, *s, true));
        let candidates = self
            .locations
            .iter()
            .filter(|(n, s)| eligible(n, **s, enable))
            .map(|(n, _)| n.clone())
            .collect();
        ColumnState {
            present,
            total,
            enable,
            candidates,
        }
    }
}
