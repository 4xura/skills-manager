use anyhow::{Context, Result, ensure};
use jsonc_parser::cst::{CstInputValue, CstObject, CstRootNode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use toml_edit::DocumentMut;

use crate::settings::{Settings, anchor, is_link, regular_chain, save_json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Agent {
    Codex,
    OpenCode,
}
impl Agent {
    pub const ALL: [Self; 2] = [Self::Codex, Self::OpenCode];
    pub fn label(self) -> &'static str {
        match self {
            Self::Codex => "Codex",
            Self::OpenCode => "OpenCode",
        }
    }
}
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Targets {
    pub codex: bool,
    pub claude: bool,
    pub opencode: bool,
}
impl Targets {
    #[cfg(test)]
    pub const ALL: Self = Self {
        codex: true,
        claude: true,
        opencode: true,
    };
    pub fn any(self) -> bool {
        self.codex || self.claude || self.opencode
    }
    pub fn get(self, a: Agent) -> bool {
        match a {
            Agent::Codex => self.codex,
            Agent::OpenCode => self.opencode,
        }
    }
    pub fn set(&mut self, a: Agent, on: bool) {
        match a {
            Agent::Codex => self.codex = on,
            Agent::OpenCode => self.opencode = on,
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Ledger {
    config: PathBuf,
    rules: BTreeMap<String, OwnedRule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    layout: Option<OriginalLayout>,
}
#[derive(Clone, Serialize, Deserialize)]
struct OriginalLayout {
    permission: Container,
    skill: Container,
    had_array: bool,
}
#[derive(Clone, Serialize, Deserialize)]
enum Container {
    Absent,
    Scalar(String),
    Existing,
}
impl Container {
    fn capture(value: Option<&Value>) -> Self {
        match value {
            None => Self::Absent,
            Some(Value::String(s)) => Self::Scalar(s.clone()),
            _ => Self::Existing,
        }
    }
    fn restore(&self, parent: &CstObject, key: &str) -> Result<()> {
        let Some(prop) = parent.get(key) else {
            return Ok(());
        };
        let Some(obj) = prop.object_value() else {
            return Ok(());
        };
        let source = obj.to_string();
        if source.contains("//") || source.contains("/*") {
            return Ok(());
        }
        match self {
            Self::Absent if obj.properties().is_empty() => prop.remove(),
            Self::Scalar(original) if json_value(&source)? == json!({"*":original}) => {
                prop.set_value(input(original))
            }
            _ => {}
        }
        Ok(())
    }
}
#[derive(Clone, Serialize, Deserialize)]
struct OwnedRule {
    array: bool,
    previous: Option<String>,
    index: usize,
    effect: String,
    #[serde(default)]
    occurrences: usize,
}

struct Document {
    path: PathBuf,
    original: String,
}
impl Document {
    fn read(path: PathBuf) -> Result<Self> {
        let original = match fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e).with_context(|| format!("Reading {}", path.display())),
        };
        Ok(Self { path, original })
    }
    fn check(&self, next: &str) -> Result<()> {
        if next == self.original {
            return Ok(());
        }
        regular_chain(
            self.path
                .parent()
                .context("Invalid agent configuration path")?,
        )?;
        ensure!(
            !is_link(&self.path)?,
            "Linked agent configuration: {}",
            self.path.display()
        );
        ensure!(
            Self::read(self.path.clone())?.original == self.original,
            "Agent settings changed since the operation started. Refresh and retry."
        );
        Ok(())
    }
    fn write(&self, next: &str) -> Result<()> {
        if self.original == next {
            return Ok(());
        }
        self.check(next)?;
        let dir = self.path.parent().unwrap();
        fs::create_dir_all(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        file.write_all(next.as_bytes())?;
        if let Ok(meta) = fs::metadata(&self.path) {
            file.as_file().set_permissions(meta.permissions())?;
        }
        file.as_file().sync_all()?;
        file.persist(&self.path)?;
        Ok(())
    }
}

pub struct Policy {
    codex: Document,
    toml: String,
    parsed: DocumentMut,
    open: Document,
    json: CstRootNode,
    rules: Value,
    ledger: Ledger,
    ledger_path: PathBuf,
    original_ledger: Ledger,
    v2: Option<bool>,
}

fn parsed_toml(s: &str) -> Result<DocumentMut> {
    s.trim_start_matches('\u{feff}')
        .parse()
        .map_err(|_| anyhow::anyhow!("Could not parse Codex config.toml. Check its TOML syntax."))
}
fn json_value(s: &str) -> Result<Value> {
    Ok(
        jsonc_parser::parse_to_serde_value(s.trim_start_matches('\u{feff}'), &Default::default())
            .map_err(|_| anyhow::anyhow!("Could not parse the OpenCode JSON/JSONC settings."))?
            .unwrap_or_else(|| json!({})),
    )
}
fn rule_matches(pattern: &str, s: &str) -> bool {
    glob::Pattern::new(pattern).is_ok_and(|p| p.matches(s))
}
fn input(s: &str) -> CstInputValue {
    CstInputValue::String(s.into())
}
fn object(parent: &CstObject, key: &str) -> Result<CstObject> {
    // OpenCode V1 accepts a scalar shorthand. Its '*' rule has the same scope.
    if let Some(prop) = parent.get(key)
        && let Some(s) = prop.value().and_then(|n| n.as_string_lit())
    {
        let rule = s.decoded_value()?;
        prop.set_value(CstInputValue::Object(vec![("*".into(), input(&rule))]));
    }
    parent
        .object_value_or_create(key)
        .with_context(|| format!("Expected an OpenCode {key} object"))
}
fn skill_rule(name: &str, effect: &str) -> CstInputValue {
    CstInputValue::Object(vec![
        ("action".into(), input("skill")),
        ("resource".into(), input(name)),
        ("effect".into(), input(effect)),
    ])
}

impl Policy {
    pub fn observed(
        &self,
        cfg: &Settings,
        standard: &crate::settings::Roots,
        name: &str,
    ) -> Targets {
        let rel = Path::new("skills").join(name).join("SKILL.md");
        let shared = cfg.roots.agents.join(&rel);
        let codex = cfg.roots.codex.join(&rel);
        let claude = cfg.roots.claude.join(&rel).is_file();
        let common = shared.is_file();
        let home_shared = cfg.roots.agents == standard.agents;
        let native_open = cfg
            .opencode_config
            .parent()
            .is_some_and(|d| d.join(&rel).is_file());
        Targets {
            codex: (common && home_shared && self.codex_allows(name, &shared))
                || (codex.is_file() && self.codex_allows(name, &anchor(codex))),
            claude,
            opencode: (native_open
                || common && (home_shared || self.uses_shared(&cfg.roots.agents.join("skills")))
                || claude && cfg.roots.claude == standard.claude)
                && self.open_allows(name),
        }
    }
    pub fn load(cfg: &Settings) -> Result<Self> {
        let codex = Document::read(cfg.roots.codex.join("config.toml"))?;
        let open = Document::read(cfg.opencode_config.clone())?;
        let toml = codex.original.clone();
        let parsed = parsed_toml(&toml)?;
        let rules = json_value(&open.original)?;
        ensure!(
            rules.is_object(),
            "OpenCode configuration must be an object"
        );
        let json = CstRootNode::parse(
            open.original.trim_start_matches('\u{feff}'),
            &Default::default(),
        )
        .map_err(|_| anyhow::anyhow!("Invalid OpenCode JSONC"))?;
        let ledger_path = cfg
            .roots
            .agents
            .join("install-manifests/skills-manager-provider-rules.json");
        let ledger = match fs::read(&ledger_path) {
            Ok(b) => serde_json::from_slice(&b)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ledger::default(),
            Err(e) => return Err(e.into()),
        };
        let v2 = if rules.get("permissions").is_some() {
            Some(true)
        } else if rules.get("permission").is_some() {
            Some(false)
        } else {
            None
        };
        Ok(Self {
            codex,
            toml,
            parsed,
            open,
            json,
            rules,
            original_ledger: ledger.clone(),
            ledger,
            ledger_path,
            v2,
        })
    }
    pub fn codex_allows(&self, name: &str, path: &Path) -> bool {
        let mut enabled = true;
        if let Some(items) = self.parsed.get("skills").and_then(|x| x.get("config")) {
            let matches = |n: Option<&str>, p: Option<&str>| {
                n == Some(name)
                    || p.is_some_and(|p| {
                        Path::new(p) == path || anchor(p.into()) == anchor(path.into())
                    })
            };
            if let Some(tables) = items.as_array_of_tables() {
                for t in tables {
                    if matches(
                        t.get("name").and_then(|v| v.as_str()),
                        t.get("path").and_then(|v| v.as_str()),
                    ) {
                        enabled = t.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true);
                    }
                }
            } else if let Some(arr) = items.as_array() {
                for t in arr.iter().filter_map(|v| v.as_inline_table()) {
                    if matches(
                        t.get("name").and_then(|v| v.as_str()),
                        t.get("path").and_then(|v| v.as_str()),
                    ) {
                        enabled = t.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true);
                    }
                }
            }
        }
        enabled
    }
    pub fn open_allows(&self, name: &str) -> bool {
        let mut allow = true;
        if let Some(v) = self.rules.get("permission") {
            if let Some(s) = v.as_str() {
                allow = s != "deny";
            }
            if let Some(actions) = v.as_object() {
                for (k, r) in actions {
                    if !rule_matches(k, "skill") {
                        continue;
                    }
                    if let Some(s) = r.as_str() {
                        allow = s != "deny";
                    }
                    if let Some(resources) = r.as_object() {
                        for (pat, effect) in resources {
                            if rule_matches(pat, name) {
                                allow = effect != "deny";
                            }
                        }
                    }
                }
            }
        }
        if let Some(entries) = self.rules.get("permissions").and_then(Value::as_array) {
            for r in entries {
                if r.get("action")
                    .and_then(Value::as_str)
                    .is_some_and(|s| rule_matches(s, "skill"))
                    && r.get("resource")
                        .and_then(Value::as_str)
                        .is_some_and(|s| rule_matches(s, name))
                {
                    allow = r.get("effect") != Some(&json!("deny"));
                }
            }
        }
        allow
    }
    fn refresh_json(&mut self) -> Result<()> {
        self.rules = json_value(&self.json.to_string())?;
        Ok(())
    }
    fn open_v2(&mut self) -> bool {
        *self.v2.get_or_insert_with(|| {
            let programs: &[&str] = if cfg!(windows) {
                &["opencode.exe", "opencode.cmd"]
            } else {
                &["opencode"]
            };
            programs
                .iter()
                .find_map(|program| {
                    crate::git::quiet_command(program)
                        .arg("--version")
                        .output()
                        .ok()
                        .filter(|o| o.status.success())
                })
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .and_then(|s| {
                    s.trim()
                        .trim_start_matches('v')
                        .split('.')
                        .next()?
                        .parse::<u32>()
                        .ok()
                })
                .is_none_or(|v| v >= 2)
        })
    }
    fn undo_open(&mut self, name: &str) -> Result<()> {
        let Some(owned) = self.ledger.rules.remove(name) else {
            return Ok(());
        };
        ensure!(
            self.ledger.config == self.open.path,
            "Use the OpenCode settings file originally used for this profile: {}",
            self.ledger.config.display()
        );
        if let Some(root) = self.json.object_value() {
            if owned.array {
                if let Some(arr) = root.array_value("permissions") {
                    let rule = json!({"action":"skill","resource":name,"effect":owned.effect});
                    let matches: Vec<_> = arr
                        .elements()
                        .into_iter()
                        .filter(|n| json_value(&n.to_string()).ok().as_ref() == Some(&rule))
                        .collect();
                    if matches.len() == owned.occurrences + 1
                        && let Some(last) = matches.into_iter().last()
                    {
                        last.remove();
                    }
                }
            } else if let Some(perm) = root.object_value("permission")
                && let Some(skills) = perm.object_value("skill")
                && let Some(prop) = skills.get(name)
                && prop
                    .value()
                    .is_some_and(|v| json_value(&v.to_string()).ok() == Some(json!(owned.effect)))
            {
                prop.remove();
                if let Some(before) = owned.previous {
                    skills.insert(
                        owned.index.min(skills.properties().len()),
                        name,
                        input(&before),
                    );
                }
            }
        }
        if self.ledger.rules.is_empty()
            && let Some(layout) = self.ledger.layout.take()
            && let Some(root) = self.json.object_value()
        {
            if let Some(perm) = root.object_value("permission") {
                layout.skill.restore(&perm, "skill")?;
            }
            layout.permission.restore(&root, "permission")?;
            if !layout.had_array
                && let Some(array) = root.array_value("permissions")
                && array.elements().is_empty()
                && !array.to_string().contains("//")
                && !array.to_string().contains("/*")
                && let Some(prop) = root.get("permissions")
            {
                prop.remove();
            }
        }
        self.refresh_json()
    }
    fn set_open(&mut self, name: &str, desired: Option<bool>) -> Result<()> {
        if desired.is_some_and(|v| v == self.open_allows(name)) {
            return Ok(());
        }
        self.undo_open(name)?;
        let Some(on) = desired else {
            return Ok(());
        };
        if self.open_allows(name) == on {
            return Ok(());
        }
        ensure!(
            self.ledger.rules.is_empty() || self.ledger.config == self.open.path,
            "This profile already manages a different OpenCode config file"
        );
        self.ledger.config = self.open.path.clone();
        if self.ledger.rules.is_empty() {
            self.ledger.layout = Some(OriginalLayout {
                permission: Container::capture(self.rules.get("permission")),
                skill: Container::capture(self.rules.pointer("/permission/skill")),
                had_array: self.rules.get("permissions").is_some(),
            });
        }
        let array = self.open_v2();
        let root = self
            .json
            .object_value_or_create()
            .context("Expected an OpenCode settings object")?;
        let effect = if on { "allow" } else { "deny" };
        let mut occurrences = 0;
        let (previous, index) = if array {
            let arr = root
                .array_value_or_create("permissions")
                .context("Expected an OpenCode permissions array")?;
            let rule = json!({"action":"skill","resource":name,"effect":effect});
            occurrences = arr
                .elements()
                .iter()
                .filter(|n| json_value(&n.to_string()).ok().as_ref() == Some(&rule))
                .count();
            let index = arr.elements().len();
            arr.append(skill_rule(name, effect));
            (None, index)
        } else {
            let perm = object(&root, "permission")?;
            let skills = object(&perm, "skill")?;
            let mut previous = None;
            let mut index = skills.properties().len();
            if let Some(existing) = skills.get(name) {
                index = existing.property_index();
                previous = Some(
                    existing
                        .value()
                        .and_then(|v| v.as_string_lit())
                        .context("Expected a per-skill OpenCode permission string")?
                        .decoded_value()?,
                );
                existing.remove();
            }
            skills.append(name, input(effect));
            (previous, index)
        };
        self.ledger.rules.insert(
            name.into(),
            OwnedRule {
                array,
                previous,
                index,
                effect: effect.into(),
                occurrences,
            },
        );
        self.refresh_json()?;
        ensure!(
            self.open_allows(name) == on,
            "An existing OpenCode rule overrides the setting for {name}"
        );
        Ok(())
    }
    pub fn set(&mut self, name: &str, path: &Path, desired: Option<Targets>) -> Result<()> {
        let block = |enabled| {
            format!(
                "\n# Skills Manager · {name}\n[[skills.config]]\npath = {}\nenabled = {enabled}\n# End Skills Manager · {name}\n",
                toml_edit::Value::from(path.to_string_lossy().as_ref())
            )
        };
        if desired.is_none_or(|d| d.codex != self.codex_allows(name, path)) {
            for flag in [true, false] {
                let text = block(flag);
                self.toml = self
                    .toml
                    .replace(&text, "")
                    .replace(&text.replace('\n', "\r\n"), "");
            }
            self.parsed = parsed_toml(&self.toml)?;
            if let Some(targets) = desired
                && self.codex_allows(name, path) != targets.codex
            {
                let mut addition = block(targets.codex);
                if self.toml.contains("\r\n") {
                    addition = addition.replace('\n', "\r\n");
                }
                if parsed_toml(&format!("{}{addition}", self.toml)).is_err()
                    && let Some(skills) = self.parsed.get_mut("skills")
                {
                    if let Some(inline) = skills.as_inline_table() {
                        *skills = toml_edit::Item::Table(inline.clone().into_table());
                    }
                    if let Some(config) = skills.get_mut("config")
                        && config.is_array()
                    {
                        let tables = if config.as_array().is_some_and(|a| a.is_empty()) {
                            toml_edit::ArrayOfTables::new()
                        } else {
                            config.clone().into_array_of_tables().map_err(|_| {
                                anyhow::anyhow!("Codex skills.config must be an array of tables")
                            })?
                        };
                        *config = toml_edit::Item::ArrayOfTables(tables);
                    }
                    self.toml = self.parsed.to_string();
                }
                self.toml.push_str(&addition);
                self.parsed = parsed_toml(&self.toml)?;
            }
        }
        self.set_open(name, desired.map(|d| d.opencode))
    }
    pub fn uses_shared(&self, path: &Path) -> bool {
        let check = |v: &Value| v.as_str().is_some_and(|s| Path::new(s) == path);
        self.rules
            .pointer("/skills/paths")
            .and_then(Value::as_array)
            .is_some_and(|a| a.iter().any(check))
            || self
                .rules
                .get("skills")
                .and_then(Value::as_array)
                .is_some_and(|a| a.iter().any(check))
    }
    fn open_text(&self) -> String {
        let text = self.json.to_string();
        if self.open.original.starts_with('\u{feff}') {
            format!("\u{feff}{text}")
        } else {
            text
        }
    }
    pub fn preflight(&self) -> Result<()> {
        self.codex.check(&self.toml)?;
        self.open.check(&self.open_text())
    }
    pub fn commit(self) -> Result<()> {
        self.preflight()?;
        let open_text = self.open_text();
        self.codex.write(&self.toml)?;
        if open_text != self.open.original {
            let mut journal = self.original_ledger.clone();
            journal.config = self.ledger.config.clone();
            if self.ledger.layout.is_some() {
                journal.layout = self.ledger.layout.clone();
            }
            journal.rules.extend(self.ledger.rules.clone());
            save_json(&self.ledger_path, &journal)?;
            self.open.write(&open_text)?;
        }
        if !self.original_ledger.rules.is_empty() || !self.ledger.rules.is_empty() {
            save_json(&self.ledger_path, &self.ledger)?;
        }
        Ok(())
    }
}
