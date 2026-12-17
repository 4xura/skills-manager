use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

use crate::git::{self, GitSource};
use crate::install::{receipts, skill_locations};
use crate::locations::SkillLocations;
use crate::settings::{Settings, is_link, relative, slash, valid_id};

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Recipe {
    pub id: String,
    pub archive_title: Option<String>,
    pub archive_origin: Option<String>,
    pub archive_executables: BTreeSet<String>,
    pub archive_category: Option<String>,
    pub repo: String,
    pub patterns: Vec<String>,
    pub plugin_manifest: Option<String>,
    pub git_tree: bool,
    pub adapter: Option<serde_json::Value>,
    pub extra_resources: Vec<Resource>,
    pub text_replacements: BTreeMap<String, String>,
}
#[derive(Debug, Clone, Deserialize, serde::Serialize, PartialEq, Eq)]
pub struct Resource {
    pub source: String,
    pub destination: String,
}
#[derive(Deserialize)]
struct Catalog {
    entries: Vec<Recipe>,
}
#[derive(Clone, Debug)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub relative: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallStatus {
    Installed,
    Partial,
    Available,
    External,
    Incomplete,
    NeedsAttention,
    OtherProfile,
}

impl InstallStatus {
    pub const ALL: [Self; 7] = [
        Self::Installed,
        Self::Partial,
        Self::Available,
        Self::External,
        Self::Incomplete,
        Self::NeedsAttention,
        Self::OtherProfile,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Installed => "Installed",
            Self::Partial => "Partial",
            Self::Available => "Available",
            Self::External => "External",
            Self::Incomplete => "Incomplete",
            Self::NeedsAttention => "Needs attention",
            Self::OtherProfile => "Other profile",
        }
    }
}
#[derive(Clone, Debug)]
pub struct Package {
    pub id: String,
    pub category: String,
    pub repo: PathBuf,
    pub git: Option<GitSource>,
    pub catalog: Option<PathBuf>,
    pub collection: Option<PathBuf>,
    pub coverage: BTreeMap<String, crate::providers::Targets>,
    pub locations: BTreeMap<String, SkillLocations>,
    pub external: BTreeMap<String, crate::providers::Targets>,
    pub recipe: Recipe,
    pub skills: Vec<Skill>,
    pub installed: BTreeSet<String>,
    pub recorded: bool,
    pub other_profile: bool,
    pub duplicate: bool,
    pub incomplete: bool,
    pub problem: Option<String>,
}
impl Package {
    pub fn unit_names(&self) -> BTreeSet<String> {
        self.skills
            .iter()
            .map(|s| s.name.clone())
            .chain(self.installed.iter().cloned())
            .collect()
    }
    pub fn has_installation(&self) -> bool {
        self.recorded
            || !self.external.is_empty()
            || self
                .locations
                .values()
                .any(|s| s.shared.present() || s.claude.present())
    }
    pub fn removable(&self) -> bool {
        self.recorded && !self.other_profile && !self.duplicate
    }
    pub fn count_label(&self) -> String {
        if self.recipe.adapter.is_some() {
            "Bundle".into()
        } else if self.skills.is_empty() && !self.installed.is_empty() {
            format!("{} recorded", self.installed.len())
        } else {
            format!(
                "{} skill{}",
                self.skills.len(),
                if self.skills.len() == 1 { "" } else { "s" }
            )
        }
    }
    // A receipt determines what this package can modify. A different package
    // can already supply the same name at one or both discovery locations.
    pub fn skill_status(&self, name: &str) -> InstallStatus {
        if self.other_profile {
            return InstallStatus::OtherProfile;
        }
        let present = self.locations.get(name).is_some_and(|slot| {
            slot.shared.present() || slot.claude.present() || slot.has_claude_variant
        });
        if self.installed.contains(name) {
            if present || self.recipe.adapter.is_some() {
                InstallStatus::Installed
            } else {
                InstallStatus::Incomplete
            }
        } else if present || self.external.contains_key(name) {
            InstallStatus::External
        } else {
            InstallStatus::Available
        }
    }

    pub fn present_count(&self) -> usize {
        self.skills
            .iter()
            .filter(|s| {
                matches!(
                    self.skill_status(&s.name),
                    InstallStatus::Installed | InstallStatus::External
                )
            })
            .count()
    }

    pub fn install_status(&self) -> InstallStatus {
        if self.other_profile {
            InstallStatus::OtherProfile
        } else if self.incomplete
            || self
                .installed
                .iter()
                .any(|n| self.skill_status(n) == InstallStatus::Incomplete)
        {
            InstallStatus::Incomplete
        } else if self.problem.is_some() {
            InstallStatus::NeedsAttention
        } else if !self.recorded && self.has_installation() {
            InstallStatus::External
        } else if !self.recorded {
            InstallStatus::Available
        } else if self.present_count() < self.skills.len() {
            InstallStatus::Partial
        } else {
            InstallStatus::Installed
        }
    }
    pub fn state(&self) -> &'static str {
        self.install_status().label()
    }
}
#[derive(Default)]
pub struct Library {
    pub packages: Vec<Package>,
    pub warnings: Vec<String>,
    pub agent_error: Option<String>,
}

pub fn excluded(s: &str) -> bool {
    matches!(
        s,
        ".git" | "node_modules" | "__pycache__" | ".venv" | "work" | ".pytest_cache" | ".DS_Store"
    )
}

pub fn frontmatter(text: &str) -> Result<(String, String)> {
    let mut lines = text.trim_start_matches('\u{feff}').lines();
    ensure!(
        lines.next().is_some_and(|s| s.trim_end() == "---"),
        "SKILL.md needs YAML frontmatter"
    );
    let mut name = String::new();
    let mut description = String::new();
    let mut in_description = false;
    let mut closed = false;
    for line in lines {
        if line.trim_end() == "---" {
            closed = true;
            break;
        }
        if let Some(value) = line.strip_prefix("name:") {
            name = value.trim().trim_matches(['\'', '"']).to_owned();
        }
        if let Some(value) = line.strip_prefix("description:") {
            let v = value.trim();
            description = if v.starts_with(['>', '|']) {
                String::new()
            } else {
                v.trim_matches(['\'', '"']).to_owned()
            };
            in_description = true;
        } else if in_description && line.starts_with(char::is_whitespace) {
            if !description.is_empty() {
                description.push(' ');
            }
            description.push_str(line.trim().trim_end_matches(['\'', '"']));
        } else {
            in_description = false;
        }
    }
    ensure!(
        closed && valid_id(&name) && name.len() <= 64,
        "Invalid or missing skill name in frontmatter: {name}"
    );
    Ok((name, description))
}

fn header(path: &Path) -> Result<String> {
    let mut lines = BufReader::new(fs::File::open(path)?).lines();
    let mut header = lines.next().context("Empty SKILL.md")??;
    for line in lines {
        let line = line?;
        header.push('\n');
        header.push_str(&line);
        if line == "---" || header.len() > 128 * 1024 {
            break;
        }
    }
    Ok(header)
}

fn git_file(root: &Path, path: &Path) -> Result<String> {
    Ok(String::from_utf8(git::run(
        root,
        ["show", &format!("HEAD:{}", slash(path))],
    )?)?)
}

fn by_pattern(repo: &Path, pattern: &str) -> Result<Vec<PathBuf>> {
    relative(pattern)?;
    let expression = format!("{}/{}", glob::Pattern::escape(&slash(repo)), pattern);
    let mut paths = Vec::new();
    for m in glob::glob(&expression)? {
        let path = m?;
        if path.is_file() && path.file_name().is_some_and(|s| s == "SKILL.md") {
            paths.push(
                path.strip_prefix(repo)?
                    .parent()
                    .unwrap_or(Path::new(""))
                    .to_owned(),
            );
        }
    }
    Ok(paths)
}

fn loose_layout(repo: &Path) -> Result<Vec<PathBuf>> {
    if repo.join("SKILL.md").is_file() {
        return Ok(vec![PathBuf::new()]);
    }
    for pattern in [
        "skills/*/SKILL.md",
        "skills/.curated/*/SKILL.md",
        ".agents/skills/*/SKILL.md",
        ".claude/skills/*/SKILL.md",
        "plugins/*/skills/*/SKILL.md",
    ] {
        let found = by_pattern(repo, pattern)?;
        if !found.is_empty() {
            return Ok(found);
        }
    }
    let mut paths = Vec::new();
    let mut tree = WalkDir::new(repo)
        .max_depth(12)
        .follow_links(false)
        .into_iter();
    while let Some(e) = tree.next() {
        let e = e?;
        let name = e.file_name().to_string_lossy();
        if e.depth() > 0 && (excluded(&name) || name.starts_with('.') || is_link(e.path())?) {
            if e.file_type().is_dir() {
                tree.skip_current_dir();
            }
        } else if e.file_type().is_dir() && e.path().join("SKILL.md").is_file() {
            paths.push(e.path().strip_prefix(repo)?.to_owned());
            tree.skip_current_dir();
        }
    }
    Ok(paths)
}

// Repositories sometimes move their top-level skills into a marketplace plugin.
// Rebase only the conventional skills glob, and only for one declared local plugin.
fn marketplace_skills(repo: &Path) -> Result<Vec<PathBuf>> {
    let manifest = repo.join(".claude-plugin/marketplace.json");
    if !manifest.is_file() {
        return Ok(Vec::new());
    }
    crate::settings::regular_chain(manifest.parent().unwrap())?;
    ensure!(
        !is_link(&manifest)?,
        "Linked marketplace manifest at {}",
        manifest.display()
    );
    let data: serde_json::Value = serde_json::from_slice(&fs::read(&manifest)?)
        .with_context(|| format!("Reading {}", manifest.display()))?;
    let Some([plugin]) = data["plugins"].as_array().map(Vec::as_slice) else {
        return Ok(Vec::new());
    };
    let Some(local) = plugin["source"].as_str().and_then(|s| s.strip_prefix("./")) else {
        return Ok(Vec::new());
    };
    let prefix = relative(local)?;
    let root = repo.join(&prefix);
    crate::settings::regular_chain(&root.join("skills"))?;
    let mut dirs = Vec::new();
    for dir in by_pattern(&root, "skills/*/SKILL.md")? {
        crate::settings::regular_chain(&root.join(&dir))?;
        dirs.push(prefix.join(dir));
    }
    Ok(dirs)
}

fn discover(repo: &Path, recipe: &Recipe) -> Result<Vec<Skill>> {
    ensure!(
        repo.is_dir(),
        "Source folder is missing: {}",
        repo.display()
    );
    if recipe.adapter.is_some() {
        return Ok(vec![Skill {
            name: recipe.id.clone(),
            description:
                "This collection package provides its own client-specific installation recipe."
                    .into(),
            relative: PathBuf::new(),
        }]);
    }
    let mut paths = if let Some(plugin) = &recipe.plugin_manifest {
        let manifest = relative(plugin)?;
        let raw = if recipe.git_tree {
            git_file(repo, &manifest)?
        } else {
            fs::read_to_string(repo.join(manifest))?
        };
        #[derive(Deserialize)]
        struct Plugin {
            skills: Vec<String>,
        }
        serde_json::from_str::<Plugin>(&raw)?
            .skills
            .iter()
            .map(|p| relative(p.trim_start_matches("./")))
            .collect::<Result<Vec<_>>>()?
    } else if recipe.patterns.is_empty() {
        loose_layout(repo)?
    } else {
        let mut dirs = Vec::new();
        for pattern in &recipe.patterns {
            dirs.extend(by_pattern(repo, pattern)?);
        }
        if dirs.is_empty() && !recipe.git_tree && recipe.patterns == ["skills/*/SKILL.md"] {
            dirs = marketplace_skills(repo)?;
        }
        ensure!(
            !dirs.is_empty(),
            "No skill manifests match the catalog pattern(s) {} in {}. Check the paths in install-catalog.json, then rescan.",
            recipe.patterns.join(", "),
            repo.display()
        );
        dirs
    };
    paths.sort();
    paths.dedup();
    let mut names = BTreeSet::new();
    let mut skills = Vec::new();
    for dir in paths {
        let file = dir.join("SKILL.md");
        let text = if recipe.git_tree {
            git_file(repo, &file)?
        } else {
            ensure!(
                !is_link(&repo.join(&file))?,
                "Linked skill manifest at {}",
                file.display()
            );
            header(&repo.join(&file)).with_context(|| format!("Cannot read {}", file.display()))?
        };
        let (name, description) =
            frontmatter(&text).with_context(|| format!("Reading {}", file.display()))?;
        ensure!(
            names.insert(name.clone()),
            "Duplicate skill name {name} in this source"
        );
        skills.push(Skill {
            name,
            description,
            relative: dir,
        });
    }
    ensure!(
        !skills.is_empty(),
        "No skills found in {}. Check that the source contains SKILL.md files, then rescan.",
        repo.display()
    );
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(skills)
}

fn package(
    recipe: Recipe,
    category: String,
    repo: PathBuf,
    boundary: &Path,
    catalog: Option<PathBuf>,
) -> Result<Package> {
    ensure!(valid_id(&recipe.id), "Invalid package ID {}", recipe.id);
    let (skills, mut problem) = match discover(&repo, &recipe) {
        Ok(s) => (s, None),
        Err(e) => (vec![], Some(format!("{e:#}"))),
    };
    let git = GitSource::detect(&repo, boundary);
    if recipe.archive_title.is_some()
        && recipe.adapter.is_some()
        && problem.is_none()
        && catalog
            .as_ref()
            .and_then(|p| p.ancestors().nth(3))
            .is_none_or(|r| !r.join(".installer/manage.py").is_file())
    {
        problem = Some("Imported adapter source. Restore the original trusted collection’s .installer folder to this collection before installing.".into());
    }
    Ok(Package {
        id: recipe.id.clone(),
        category,
        repo,
        git,
        collection: catalog
            .as_ref()
            .and_then(|p| p.ancestors().nth(3))
            .map(Path::to_owned),
        catalog,
        coverage: Default::default(),
        locations: Default::default(),
        external: Default::default(),
        recipe,
        skills,
        installed: BTreeSet::new(),
        recorded: false,
        other_profile: false,
        duplicate: false,
        incomplete: false,
        problem,
    })
}

pub fn local_package(path: &Path) -> Result<Package> {
    let path =
        dunce::canonicalize(path).with_context(|| format!("Cannot open {}", path.display()))?;
    let label = path
        .file_name()
        .context("Choose a skill folder or repository")?
        .to_string_lossy();
    let stem = label
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .take(56)
        .collect::<String>();
    let id = format!(
        "source-{}-{:x}",
        stem.trim_matches('-'),
        u64::from_be_bytes(Sha256::digest(slash(&path).as_bytes())[..8].try_into()?)
    );
    package(
        Recipe {
            id,
            ..Default::default()
        },
        "My sources".into(),
        path.clone(),
        &path,
        None,
    )
}

fn catalog_paths(root: &Path) -> Result<Vec<PathBuf>> {
    ensure!(
        root.is_dir(),
        "Collection folder is missing: {}",
        root.display()
    );
    let pattern = format!(
        "{}/*/*/install-catalog.json",
        glob::Pattern::escape(&slash(root))
    );
    Ok(glob::glob(&pattern)?.collect::<std::result::Result<Vec<_>, _>>()?)
}

fn recipes(path: &Path) -> Result<Vec<(Recipe, PathBuf)>> {
    let data = fs::read_to_string(path)?;
    let catalog: Catalog = serde_json::from_str(data.trim_start_matches('\u{feff}'))?;
    let wrapper = path.parent().unwrap();
    catalog
        .entries
        .into_iter()
        .map(|r| {
            let repo = if r.repo == "." || r.repo.is_empty() {
                wrapper.to_path_buf()
            } else {
                wrapper.join(relative(&r.repo)?)
            };
            Ok((r, repo))
        })
        .collect()
}

pub(crate) fn read_package_catalog(path: &Path) -> Result<Vec<Package>> {
    let wrapper = path.parent().context("Missing package folder")?;
    let category = wrapper
        .parent()
        .and_then(Path::file_name)
        .context("Missing category")?
        .to_string_lossy();
    recipes(path)?
        .into_iter()
        .map(|(r, repo)| {
            let group = r
                .archive_category
                .clone()
                .unwrap_or_else(|| category.to_string());
            package(r, group, repo, wrapper, Some(path.into()))
        })
        .collect()
}

fn collection_packages(root: &Path, warnings: &mut Vec<String>) -> Result<Vec<Package>> {
    let paths = catalog_paths(root)?;
    let mut packages = Vec::new();
    if paths.is_empty() {
        for sub in loose_layout(root)? {
            let mut p = local_package(&root.join(&sub))?;
            p.collection = Some(root.to_owned());
            p.git = GitSource::detect(&p.repo, root);
            if sub.components().count() > 1 {
                p.category = sub
                    .components()
                    .next()
                    .unwrap()
                    .as_os_str()
                    .to_string_lossy()
                    .into_owned();
            }
            packages.push(p);
        }
        return Ok(packages);
    }
    // Catalogs are independent. Bound parallel filesystem and Git work on
    // shared and mounted collections, then sort the resulting library once.
    for chunk in paths.chunks(4) {
        std::thread::scope(|scope| {
            let readers: Vec<_> = chunk
                .iter()
                .map(|path| (path, scope.spawn(move || read_package_catalog(path))))
                .collect();
            for (path, reader) in readers {
                match reader
                    .join()
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("Catalog reader stopped")))
                {
                    Ok(entries) => packages.extend(entries),
                    Err(e) => warnings.push(format!("{} — {e:#}", path.display())),
                }
            }
        });
    }
    Ok(packages)
}

pub fn scan(settings: &Settings) -> Library {
    let mut result = Library::default();
    for root in &settings.collections {
        match collection_packages(root, &mut result.warnings) {
            Ok(p) => result.packages.extend(p),
            Err(e) => result.warnings.push(format!("{e:#}")),
        }
    }
    for s in &settings.sources {
        match local_package(&s.path) {
            Ok(p) => result.packages.push(p),
            Err(e) => result.warnings.push(format!("{e:#}")),
        }
    }
    // Nested collection roots and an individually registered folder can point
    // at the same package. Keep its first location in the user's collection order.
    let mut sources = BTreeSet::new();
    result
        .packages
        .retain(|p| sources.insert((p.id.clone(), crate::settings::anchor(p.repo.clone()))));
    let mut ids = BTreeSet::new();
    let mut duplicates = BTreeSet::new();
    for p in &result.packages {
        if !ids.insert(p.id.clone()) {
            duplicates.insert(p.id.clone());
        }
    }
    let policy = crate::providers::Policy::load(settings);
    if let Err(e) = &policy {
        let msg = format!("Agent settings: {e:#}");
        result.agent_error = Some(msg.clone());
        result.warnings.push(msg);
    }
    let records = receipts(&settings.roots);
    match &records {
        Ok(receipts) => {
            for (id, receipt) in receipts {
                let names = receipt.names();
                let other_profile = !receipt.belongs_to(&settings.provider_roots());
                let coverage = if !other_profile && let Ok(policy) = &policy {
                    receipt.coverage(settings, policy)
                } else {
                    BTreeMap::new()
                };
                if let Some(p) = result.packages.iter_mut().find(|p| &p.id == id) {
                    p.recorded = true;
                    p.installed = names;
                    p.other_profile = other_profile;
                    p.coverage = coverage;
                    p.incomplete = receipt.pending;
                } else {
                    result.packages.push(Package {
                        id: id.clone(),
                        category: "Installed records".into(),
                        repo: PathBuf::new(),
                        git: None,
                        catalog: None,
                        collection: None,
                        coverage,
                        locations: Default::default(),
                        external: Default::default(),
                        recipe: Recipe {
                            id: id.clone(),
                            ..Default::default()
                        },
                        skills: Vec::new(),
                        installed: names,
                        recorded: true,
                        other_profile,
                        duplicate: false,
                        incomplete: receipt.pending,
                        problem: Some("The source is unavailable. Its recorded installation can still be removed.".into()),
                    });
                }
            }
        }
        Err(e) => result
            .warnings
            .push(format!("Reading installation records: {e:#}")),
    }
    let locations: BTreeMap<_, _> = duplicates
        .iter()
        .map(|id| {
            (
                id.clone(),
                result
                    .packages
                    .iter()
                    .filter(|p| &p.id == id)
                    .map(|p| p.repo.display().to_string())
                    .collect::<Vec<_>>()
                    .join(" and "),
            )
        })
        .collect();
    let standard = crate::settings::Roots::default();
    let mut observations = BTreeMap::new();
    for p in &mut result.packages {
        if !p.other_profile
            && let Ok(records) = &records
        {
            p.locations = p
                .unit_names()
                .into_iter()
                .map(|n| {
                    let state = skill_locations(&settings.roots, &n, records.get(&p.id));
                    (n, state)
                })
                .collect();
        }
        if !p.other_profile
            && let Ok(policy) = &policy
        {
            for s in &p.skills {
                let actual = *observations
                    .entry(s.name.clone())
                    .or_insert_with(|| policy.observed(settings, &standard, &s.name));
                let managed = p.coverage.get(&s.name).copied().unwrap_or_default();
                let extra = crate::providers::Targets {
                    codex: actual.codex && !managed.codex,
                    claude: actual.claude && !managed.claude,
                    opencode: actual.opencode && !managed.opencode,
                };
                if extra.any() {
                    p.external.insert(s.name.clone(), extra);
                }
            }
        }
        if p.other_profile {
            p.problem = Some("These files belong to a different installation profile. Manage them on the original profile, or choose a separate shared agents root in Settings.".into());
        }
        if duplicates.contains(&p.id) {
            p.duplicate = true;
            p.problem = Some(format!(
                "Package ID {} is declared by {}. Choose a single source for this ID.",
                p.id, locations[&p.id]
            ));
        }
    }
    result
        .packages
        .sort_by(|a, b| (&a.category, &a.id).cmp(&(&b.category, &b.id)));
    result
}

pub fn add_local(settings: &mut Settings, path: &Path) -> Result<()> {
    let p = local_package(path)?;
    if let Some(e) = p.problem {
        bail!("{e}");
    }
    ensure!(
        !settings.sources.iter().any(|s| s.path == p.repo),
        "This folder is already in your library"
    );
    for root in settings.collections.iter().filter(|r| r.is_dir()) {
        if catalog_paths(root)?.is_empty() {
            ensure!(
                !loose_layout(root)?
                    .iter()
                    .any(|sub| crate::settings::anchor(root.join(sub)) == p.repo),
                "This skill is already in a collection"
            );
        }
        for catalog in catalog_paths(root)? {
            if let Ok(entries) = recipes(&catalog) {
                ensure!(
                    !entries.iter().any(|(_, dir)| dir == &p.repo),
                    "This folder already has a collection package"
                );
            }
        }
    }
    settings
        .sources
        .push(crate::settings::Source { path: p.repo });
    Ok(())
}
