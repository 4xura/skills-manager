use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use crate::library::{Library, Package};
use crate::style::{group, group_color};

pub const UNASSIGNED: &str = "@unassigned";
pub const COLORS: [[u8; 3]; 8] = [
    [174, 145, 226],
    [105, 180, 219],
    [111, 195, 169],
    [231, 173, 110],
    [217, 139, 173],
    [140, 157, 223],
    [202, 187, 111],
    [154, 164, 178],
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Category {
    pub id: String,
    pub name: String,
    pub color: [u8; 3],
}

#[derive(Clone, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Categories {
    pub items: Vec<Category>,
    removed: BTreeSet<String>,
    packages: BTreeMap<String, String>,
    skills: BTreeMap<String, BTreeMap<String, String>>,
}

impl Categories {
    pub fn import_definition(&mut self, incoming: &Category) -> String {
        if let Some(c) = self
            .items
            .iter()
            .find(|c| c.name.to_lowercase() == incoming.name.to_lowercase())
        {
            return c.id.clone();
        }
        self.create();
        let c = self.items.last_mut().expect("new category");
        c.name = incoming.name.clone();
        c.color = incoming.color;
        c.id.clone()
    }
    pub fn definition(&self, id: &str) -> Category {
        self.items
            .iter()
            .find(|c| c.id == id)
            .cloned()
            .unwrap_or_else(|| {
                let [r, g, b, _] = group_color(id, false).to_array();
                Category {
                    id: id.into(),
                    name: if id == UNASSIGNED {
                        "Uncategorized".into()
                    } else {
                        group(id)
                    },
                    color: [r, g, b],
                }
            })
    }
    pub fn list(&self, lib: &Library) -> Vec<Category> {
        let mut result = self.items.clone();
        let mut ids: BTreeSet<_> = result.iter().map(|c| c.id.clone()).collect();
        for p in &lib.packages {
            for id in std::iter::once(p.category.as_str())
                .filter(|id| !self.removed.contains(*id))
                .chain(std::iter::once(self.package(p)))
                .chain(p.skills.iter().map(|s| self.skill(p, &s.name)))
            {
                if ids.insert(id.to_owned()) {
                    result.push(self.definition(id));
                }
            }
        }
        result
    }
    pub fn package<'a>(&'a self, p: &'a Package) -> &'a str {
        let id = self.packages.get(&p.id).unwrap_or(&p.category);
        if self.removed.contains(id) {
            UNASSIGNED
        } else {
            id
        }
    }
    pub fn skill<'a>(&'a self, p: &'a Package, skill: &str) -> &'a str {
        self.skills
            .get(&p.id)
            .and_then(|m| m.get(skill))
            .map(String::as_str)
            .unwrap_or_else(|| self.package(p))
    }
    pub fn assign(&mut self, p: &str, names: Option<&BTreeSet<String>>, category: &str) {
        if let Some(names) = names {
            let entries = self.skills.entry(p.into()).or_default();
            for name in names {
                entries.insert(name.clone(), category.into());
            }
        } else {
            self.packages.insert(p.into(), category.into());
            self.skills.remove(p);
        }
    }
    pub fn create(&mut self) {
        let mut n = 1;
        while self
            .items
            .iter()
            .any(|c| c.id == format!("@custom-{n}") || c.name == format!("Category {n}"))
            || self.removed.contains(&format!("@custom-{n}"))
        {
            n += 1;
        }
        self.items.push(Category {
            id: format!("@custom-{n}"),
            name: format!("Category {n}"),
            color: COLORS[self.items.len() % COLORS.len()],
        });
    }
    pub fn inherit(&mut self, p: &str, names: Option<&BTreeSet<String>>) {
        if let Some(names) = names {
            if let Some(overrides) = self.skills.get_mut(p) {
                overrides.retain(|key, _| !names.contains(key));
            }
        } else {
            self.packages.remove(p);
            self.skills.remove(p);
        }
    }
    pub fn delete(&mut self, id: &str) {
        self.items.retain(|c| c.id != id);
        self.removed.insert(id.into());
        for key in self
            .packages
            .values_mut()
            .chain(self.skills.values_mut().flat_map(|v| v.values_mut()))
        {
            if key == id {
                *key = UNASSIGNED.into();
            }
        }
    }
    pub fn validate(&self) -> Result<()> {
        let mut names = BTreeSet::new();
        for c in &self.items {
            ensure!(
                !c.name.trim().is_empty() && c.name.trim().chars().count() <= 48,
                "Category names must contain 1–48 characters"
            );
            ensure!(
                names.insert(c.name.trim().to_lowercase()),
                "Each category needs a distinct name"
            );
        }
        Ok(())
    }
}
