use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use walkdir::WalkDir;

use crate::git;
use crate::library::{Package, excluded, frontmatter};
use crate::locations::{Entry, Location, SkillLocations};
use crate::providers::{Agent, Policy, Targets};
use crate::settings::{
    Client, Roots, Settings, disjoint, is_link, regular_chain, relative, save_json, slash, valid_id,
};

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct Artifact {
    root: String,
    path: String,
}
impl Artifact {
    fn new(root: &str, path: &Path) -> Self {
        Self {
            root: root.into(),
            path: slash(&path.components().collect::<PathBuf>()),
        }
    }
    fn resolve(&self, roots: &Roots) -> Result<PathBuf> {
        let p = relative(&self.path)?;
        let first = p
            .components()
            .next()
            .map(|c| c.as_os_str().to_string_lossy());
        let allowed = match self.root.as_str() {
            "agents" => matches!(
                first.as_deref(),
                Some("skills" | "skill-resources" | "skill-variants")
            ),
            "claude" => matches!(first.as_deref(), Some("skills" | "agents")),
            "codex" => matches!(first.as_deref(), Some("agents" | "skills")),
            "opencode" => first.as_deref() == Some("skills"),
            _ => false,
        };
        ensure!(
            allowed && p.components().count() >= 2,
            "Unexpected installation artifact: {}",
            self.path
        );
        Ok(roots.get(&self.root)?.join(p))
    }
    fn skill(&self) -> Option<&str> {
        let mut parts = self.path.split('/');
        matches!(parts.next(), Some("skills" | "skill-variants"))
            .then(|| parts.next())
            .flatten()
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct OwnedFile {
    #[serde(flatten)]
    at: Artifact,
    sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    previous_sha256: Option<String>,
}
impl OwnedFile {
    fn matches(&self, hash: &str) -> bool {
        self.sha256 == hash || self.previous_sha256.as_deref() == Some(hash)
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Link {
    #[serde(flatten)]
    at: Artifact,
    target: Artifact,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Receipt {
    version: u32,
    owner: String,
    roots: Roots,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pending: bool,
    #[serde(default)]
    files: Vec<OwnedFile>,
    #[serde(default)]
    links: Vec<Link>,
    #[serde(default)]
    dirs: Vec<Artifact>,
}
impl Receipt {
    pub fn coverage(&self, cfg: &Settings, policy: &Policy) -> BTreeMap<String, Targets> {
        let standard = Roots::default();
        let shared_root = cfg.roots.agents == standard.agents;
        let open_dir = cfg.opencode_config.parent();
        let mut result = BTreeMap::new();
        for name in self.names() {
            let rel = Path::new("skills").join(&name);
            let shared = cfg.roots.agents.join(&rel).join("SKILL.md");
            let shared_exists = shared.is_file();
            let variant = cfg
                .roots
                .agents
                .join("skill-variants")
                .join(&name)
                .join("claude");
            let linked_to_skill = |dir: &Path| {
                dir.join("SKILL.md").is_file()
                    && (matches_link(dir, shared.parent().unwrap()) || matches_link(dir, &variant))
            };
            let claude = linked_to_skill(&cfg.roots.claude.join(&rel));
            let codex = (shared_exists && shared_root
                || linked_to_skill(&cfg.roots.codex.join(&rel)))
                && policy.codex_allows(&name, &shared);
            let open = (shared_exists
                && (shared_root || policy.uses_shared(&cfg.roots.agents.join("skills")))
                || claude && cfg.roots.claude == standard.claude
                || open_dir.is_some_and(|r| linked_to_skill(&r.join(&rel))))
                && policy.open_allows(&name);
            result.insert(
                name,
                Targets {
                    codex,
                    claude,
                    opencode: open,
                },
            );
        }
        result
    }
    pub fn belongs_to(&self, roots: &Roots) -> bool {
        let mut recorded = self.roots.clone();
        if roots.opencode.is_none() {
            recorded.opencode = None;
        }
        if recorded.opencode.is_none() && roots.opencode.is_some() {
            recorded.opencode = roots.opencode.clone();
        }
        &recorded == roots || (recorded.agents.is_absolute() && recorded.resolved() == *roots)
    }
    fn empty(id: &str, roots: &Roots) -> Self {
        Self {
            version: 1,
            owner: id.into(),
            roots: roots.clone(),
            pending: false,
            files: vec![],
            links: vec![],
            dirs: vec![],
        }
    }
    pub fn names(&self) -> BTreeSet<String> {
        self.files
            .iter()
            .filter(|f| {
                f.at.path.ends_with("/SKILL.md")
                    && (f.at.path.split('/').count() == 3
                        || f.at.path.starts_with("skill-variants/"))
            })
            .filter_map(|f| f.at.skill().map(str::to_owned))
            .collect()
    }
    fn path(&self) -> PathBuf {
        self.roots
            .agents
            .join("install-manifests")
            .join(format!("{}.json", self.owner))
    }
    fn save(&self) -> Result<()> {
        save_json(&self.path(), self)
    }
}

pub fn receipts(roots: &Roots) -> Result<BTreeMap<String, Receipt>> {
    let mut result = BTreeMap::new();
    let dir = roots.agents.join("install-manifests");
    regular_chain(&dir)?;
    if !dir.exists() {
        return Ok(result);
    }
    for f in fs::read_dir(dir)? {
        let path = f?.path();
        let id = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        if path.extension().is_none_or(|s| s != "json") || !valid_id(id) {
            continue;
        }
        ensure!(
            !is_link(&path)?,
            "Unexpected linked record {}",
            path.display()
        );
        let value: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)
            .with_context(|| format!("Invalid record {}", path.display()))?;
        if value.get("owner").is_none() {
            continue;
        }
        let r: Receipt = serde_json::from_value(value)?;
        ensure!(
            r.version == 1 && r.owner == id,
            "Unsupported ownership record {}",
            path.display()
        );
        result.insert(id.to_owned(), r);
    }
    Ok(result)
}

fn hash(path: &Path) -> Result<String> {
    let mut digest = Sha256::new();
    std::io::copy(&mut fs::File::open(path)?, &mut digest)?;
    Ok(format!("{:x}", digest.finalize()))
}

fn exists(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

struct Plan {
    staging: tempfile::TempDir,
    files: BTreeMap<Artifact, OwnedFile>,
    dirs: BTreeSet<Artifact>,
    links: BTreeMap<Artifact, Link>,
}

fn normalized_manifest(text: &str) -> Result<String> {
    let mut text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let (_, description) = frontmatter(&text)?;
    if description.chars().count() > 1024 {
        let mut lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
        let end = lines
            .iter()
            .enumerate()
            .skip(1)
            .find(|(_, s)| s.as_str() == "---")
            .context("Missing frontmatter delimiter")?
            .0;
        if let Some(start) = lines[..end]
            .iter()
            .position(|s| s.starts_with("description:"))
        {
            let count = lines[start + 1..end]
                .iter()
                .take_while(|s| s.starts_with(char::is_whitespace))
                .count();
            let shortened = format!(
                "{}...",
                description
                    .chars()
                    .take(1021)
                    .collect::<String>()
                    .trim_end()
            );
            lines.splice(
                start..=start + count,
                [format!(
                    "description: {}",
                    serde_json::to_string(&shortened)?
                )],
            );
            text = lines.join("\n");
        }
    }
    if cfg!(windows) {
        text = text.replace('\n', "\r\n");
    }
    Ok(text)
}

impl Plan {
    fn new() -> Result<Self> {
        Ok(Self {
            staging: tempfile::tempdir_in(dunce::canonicalize(std::env::temp_dir())?)?,
            files: BTreeMap::new(),
            dirs: BTreeSet::new(),
            links: BTreeMap::new(),
        })
    }
    fn staged(&self, at: &Artifact) -> PathBuf {
        self.staging
            .path()
            .join("ready")
            .join(&at.root)
            .join(&at.path)
    }
    fn stage(
        &mut self,
        source: &Path,
        dest: &Path,
        pkg: &Package,
        roots: &Roots,
        manifest: bool,
    ) -> Result<()> {
        let at = Artifact::new("agents", dest);
        at.resolve(roots)?;
        ensure!(
            !is_link(source)?,
            "Source contains a link: {}",
            source.display()
        );
        if source.is_dir() {
            self.dirs.insert(at);
            return Ok(());
        }
        ensure!(
            fs::symlink_metadata(source)?.is_file(),
            "Expected a regular file at {}",
            source.display()
        );
        let target = self.staged(&at);
        fs::create_dir_all(target.parent().unwrap())?;
        let ext = source
            .extension()
            .and_then(|x| x.to_str())
            .unwrap_or_default();
        let rewrite =
            !pkg.recipe.text_replacements.is_empty() && matches!(ext, "md" | "txt" | "sh" | "py");
        if manifest || rewrite {
            let mut content = fs::read_to_string(source)?;
            let growth_limit = content.len().saturating_add(16 * 1024 * 1024);
            for (from, to) in &pkg.recipe.text_replacements {
                let replacement = to
                    .replace("{agents}", &slash(&roots.agents))
                    .replace("{claude}", &slash(&roots.claude))
                    .replace("{codex}", &slash(&roots.codex));
                if pkg.recipe.archive_title.is_some() && replacement.len() > from.len() {
                    ensure!(
                        !from.is_empty()
                            && content
                                .matches(from)
                                .count()
                                .saturating_mul(replacement.len() - from.len())
                                .saturating_add(content.len())
                                <= growth_limit,
                        "Resource rewrite exceeds the portable expansion limit for {}",
                        source.display()
                    );
                }
                content = content.replace(from, &replacement);
            }
            if manifest {
                content = normalized_manifest(&content)?;
            }
            if !cfg!(windows) && ext == "sh" {
                content = content.replace("\r\n", "\n");
            }
            fs::write(&target, content)?;
        } else if !cfg!(windows) && ext == "sh" {
            let bytes = fs::read(source)?;
            let converted: Vec<_> = bytes
                .iter()
                .enumerate()
                .filter_map(|(i, c)| {
                    (*c != b'\r' || bytes.get(i + 1) != Some(&b'\n')).then_some(*c)
                })
                .collect();
            fs::write(&target, converted)?;
        } else {
            fs::copy(source, &target)?;
        }
        #[cfg(unix)]
        fs::set_permissions(&target, fs::metadata(source)?.permissions())?;
        let record = OwnedFile {
            at: at.clone(),
            sha256: hash(&target)?,
            previous_sha256: None,
        };
        if let Some(old) = self.files.insert(at, record.clone()) {
            ensure!(
                old.sha256 == record.sha256,
                "Overlapping package files disagree at {}",
                dest.display()
            );
        }
        Ok(())
    }
    fn tree(
        &mut self,
        source: &Path,
        dest: &Path,
        pkg: &Package,
        roots: &Roots,
        skill_root: bool,
    ) -> Result<()> {
        regular_chain(source.parent().context("Invalid source directory")?)?;
        let entries = WalkDir::new(source)
            .follow_links(false)
            .into_iter()
            .filter_entry(|e| e.depth() == 0 || !excluded(&e.file_name().to_string_lossy()));
        for e in entries {
            let e = e?;
            let rel = e.path().strip_prefix(source)?;
            self.stage(
                e.path(),
                &if rel.as_os_str().is_empty() {
                    dest.to_owned()
                } else {
                    dest.join(rel)
                },
                pkg,
                roots,
                skill_root && rel == Path::new("SKILL.md"),
            )?;
        }
        // Include intermediate resource directories so uninstall can prune them.
        let dir = if source.is_dir() {
            dest
        } else {
            dest.parent().unwrap()
        };
        for parent in dir.ancestors().filter(|p| p.components().count() >= 2) {
            self.dirs.insert(Artifact::new("agents", parent));
        }
        Ok(())
    }
}

pub(crate) fn git_tree(repo: &Path, dir: &Path, temp: &Path) -> Result<PathBuf> {
    let data = git::run(repo, ["archive", "--format=tar", "HEAD", "--", &slash(dir)])?;
    let mut tar = tar::Archive::new(data.as_slice());
    for file in tar.entries()? {
        let mut file = file?;
        let path = file.path()?.into_owned();
        ensure!(
            path.components().all(|c| matches!(c, Component::Normal(_))),
            "Invalid archive member"
        );
        if !path.starts_with(dir) {
            continue;
        }
        ensure!(
            file.header().entry_type().is_dir() || file.header().entry_type().is_file(),
            "Linked Git archive member {}",
            path.display()
        );
        ensure!(file.unpack_in(temp)?, "Archive member escapes staging");
    }
    Ok(temp.join(dir))
}

fn plan(pkg: &Package, roots: &Roots, client: Client, names: &BTreeSet<String>) -> Result<Plan> {
    let mut plan = Plan::new()?;
    ensure!(
        !names.is_empty()
            && names
                .iter()
                .all(|n| pkg.skills.iter().any(|s| s.name == *n)),
        "Choose skills present in this package"
    );
    regular_chain(&pkg.repo)?;
    for skill in pkg.skills.iter().filter(|s| names.contains(&s.name)) {
        let source = if pkg.recipe.git_tree {
            let temp = plan.staging.path().join("archive");
            fs::create_dir_all(&temp)?;
            git_tree(&pkg.repo, &skill.relative, &temp)?
        } else {
            pkg.repo.join(&skill.relative)
        };
        let dest = Path::new("skills").join(&skill.name);
        let text = fs::read_to_string(source.join("SKILL.md"))?;
        ensure!(
            frontmatter(&text)?.0 == skill.name,
            "Source changed; refresh the library before installing"
        );
        plan.tree(&source, &dest, pkg, roots, true)?;
        if client.uses_claude() {
            let at = Artifact::new("claude", &dest);
            plan.links.insert(
                at.clone(),
                Link {
                    at,
                    target: Artifact::new("agents", &dest),
                },
            );
        }
    }
    for resource in &pkg.recipe.extra_resources {
        let dest = relative(&resource.destination)?;
        let base = Path::new("skill-resources").join(&pkg.id);
        ensure!(
            dest.starts_with(&base) && dest != base,
            "Resource destination escapes its package"
        );
        plan.tree(
            &pkg.repo.join(relative(&resource.source)?),
            &dest,
            pkg,
            roots,
            false,
        )?;
    }
    Ok(plan)
}

fn matches_link(path: &Path, target: &Path) -> bool {
    if !is_link(path).unwrap_or(false) {
        return false;
    }
    let Ok(actual) = fs::read_link(path) else {
        return false;
    };
    let absolute = path.parent().unwrap().join(actual);
    dunce::simplified(&absolute) == dunce::simplified(target)
        || dunce::canonicalize(absolute)
            .ok()
            .zip(dunce::canonicalize(target).ok())
            .is_some_and(|(a, b)| a == b)
}

// Inspect the two locations independently of client permissions. A standalone
// Claude installation can be usable by Claude without being a discovery link.
pub fn skill_locations(roots: &Roots, name: &str, receipt: Option<&Receipt>) -> SkillLocations {
    if !valid_id(name) {
        return SkillLocations {
            shared: Entry::Occupied,
            claude: Entry::Occupied,
            has_claude_variant: false,
        };
    }
    let rel = Path::new("skills").join(name);
    let shared_dir = roots.agents.join(&rel);
    let file = shared_dir.join("SKILL.md");
    let link = roots.claude.join(&rel);
    let variant = roots
        .agents
        .join("skill-variants")
        .join(name)
        .join("claude");
    let manifest = Artifact::new("agents", &rel.join("SKILL.md"));
    let owns_shared = receipt.is_some_and(|r| r.files.iter().any(|f| f.at == manifest));
    let shared = match fs::symlink_metadata(&shared_dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Entry::Missing,
        Ok(m)
            if m.is_dir()
                && is_link(&shared_dir).is_ok_and(|v| !v)
                && file.is_file()
                && is_link(&file).is_ok_and(|v| !v) =>
        {
            if owns_shared {
                Entry::Managed
            } else {
                Entry::External
            }
        }
        Ok(m)
            if owns_shared
                && m.is_dir()
                && is_link(&shared_dir).is_ok_and(|v| !v)
                && exists(&file).is_ok_and(|v| !v) =>
        {
            Entry::Missing
        }
        _ => Entry::Occupied,
    };
    let at = Artifact::new("claude", &rel);
    let recorded = receipt
        .and_then(|r| r.links.iter().find(|l| l.at == at))
        .and_then(|l| l.target.resolve(roots).ok());
    let claude = match fs::symlink_metadata(&link) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Entry::Missing,
        Ok(_) if matches_link(&link, &shared_dir) || matches_link(&link, &variant) => {
            let owned = recorded.is_some_and(|p| matches_link(&link, &p));
            match (link.join("SKILL.md").is_file(), owned) {
                (true, true) => Entry::Managed,
                (true, false) => Entry::External,
                (false, true) => Entry::Missing,
                (false, false) => Entry::Occupied,
            }
        }
        _ => Entry::Occupied,
    };
    let variant_file = variant.join("SKILL.md");
    let has_claude_variant = variant_file.is_file()
        && receipt.is_some_and(|r| {
            let artifact = Artifact::new(
                "agents",
                &Path::new("skill-variants")
                    .join(name)
                    .join("claude/SKILL.md"),
            );
            r.files.iter().any(|f| f.at == artifact)
        });
    SkillLocations {
        shared,
        claude,
        has_claude_variant,
    }
}

fn make_link(path: &Path, target: &Path) -> Result<()> {
    regular_chain(path.parent().unwrap())?;
    if matches_link(path, target) {
        return Ok(());
    }
    fs::create_dir_all(path.parent().unwrap())?;
    #[cfg(windows)]
    junction::create(target, path)?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, path)?;
    Ok(())
}

// Convert an old standalone Claude copy only if every entry matches the staged
// skill. Removing individual verified files also makes the conversion retryable.
fn matching_copy(dir: &Path, target: &Artifact, plan: &Plan, remove: bool) -> Result<()> {
    regular_chain(dir)?;
    for entry in WalkDir::new(dir).follow_links(false).contents_first(true) {
        let entry = entry?;
        let path = entry.path();
        let at = Artifact::new(
            &target.root,
            &Path::new(&target.path).join(path.strip_prefix(dir)?),
        );
        ensure!(
            !is_link(path)?,
            "Preserved a link inside the existing Claude folder: {}",
            path.display()
        );
        if entry.file_type().is_dir() {
            ensure!(
                plan.dirs.contains(&at),
                "Preserved an unrelated Claude directory: {}",
                path.display()
            );
            if remove {
                fs::remove_dir(path)?;
            }
        } else {
            let expected = plan.files.get(&at).with_context(|| {
                format!("Preserved an unrelated Claude file: {}", path.display())
            })?;
            ensure!(
                entry.file_type().is_file() && hash(path)? == expected.sha256,
                "Preserved a modified Claude file: {}",
                path.display()
            );
            if remove {
                fs::remove_file(path)?;
            }
        }
    }
    Ok(())
}

fn remove_link(path: &Path) -> Result<()> {
    #[cfg(windows)]
    fs::remove_dir(path)?;
    #[cfg(unix)]
    fs::remove_file(path)?;
    Ok(())
}

fn peer_paths(
    all: &BTreeMap<String, Receipt>,
    owner: &str,
    roots: &Roots,
) -> Result<BTreeSet<PathBuf>> {
    let mut others = BTreeSet::new();
    for r in all.values().filter(|r| r.owner != owner) {
        for at in r
            .files
            .iter()
            .map(|f| &f.at)
            .chain(r.links.iter().map(|l| &l.at))
            .chain(&r.dirs)
        {
            // Every receipt was read from this shared agents root. This also
            // protects files recorded by Windows when viewed from WSL.
            if at.root == "agents" {
                others.insert(at.resolve(roots)?);
            } else if r.roots.get(&at.root)?.is_absolute() {
                others.insert(at.resolve(&r.roots)?);
            }
        }
    }
    Ok(others)
}

fn prepare_receipt(plan: &Plan, old: &Receipt, others: &BTreeSet<PathBuf>) -> Result<Receipt> {
    let roots = &old.roots;
    let mut next = old.clone();
    let mut files: BTreeMap<_, _> = old
        .files
        .iter()
        .map(|f| (f.at.clone(), f.clone()))
        .collect();
    let mut links: BTreeMap<_, _> = old
        .links
        .iter()
        .map(|l| (l.at.clone(), l.clone()))
        .collect();
    for at in &plan.dirs {
        regular_chain(&at.resolve(roots)?)?;
    }
    for record in plan.files.values() {
        let dest = record.at.resolve(roots)?;
        regular_chain(dest.parent().unwrap())?;
        ensure!(
            !is_link(&dest)?,
            "Refusing a linked destination: {}",
            dest.display()
        );
        let mut next = record.clone();
        if dest.exists() {
            ensure!(dest.is_file(), "Expected a file at {}", dest.display());
            let current = hash(&dest)?;
            let prior = files.get(&record.at);
            let shared = others.contains(&dest);
            ensure!(
                prior.is_some() || shared,
                "An unmanaged file occupies {}",
                dest.display()
            );
            ensure!(
                current == record.sha256 || (!shared && prior.is_some_and(|f| f.matches(&current))),
                "Preserved a modified or shared file: {}",
                dest.display()
            );
            if current != record.sha256 {
                next.previous_sha256 = Some(current);
            }
        }
        files.insert(next.at.clone(), next);
    }
    for link in plan.links.values() {
        let dest = link.at.resolve(roots)?;
        regular_chain(dest.parent().unwrap())?;
        if exists(&dest)? && !matches_link(&dest, &link.target.resolve(roots)?) {
            ensure!(
                !is_link(&dest)? && dest.is_dir(),
                "Claude discovery entry points elsewhere: {}",
                dest.display()
            );
            matching_copy(&dest, &link.target, plan, false)?;
        }
        links.insert(link.at.clone(), link.clone());
    }
    next.files = files.into_values().collect();
    next.links = links.into_values().collect();
    next.dirs = old
        .dirs
        .iter()
        .cloned()
        .chain(plan.dirs.iter().cloned())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    Ok(next)
}

fn apply_plan(plan: &Plan, receipt: &mut Receipt) -> Result<()> {
    // Journal new hashes together with their prior managed hashes before writes.
    // Interrupted operations can be retried or uninstalled with the same record.
    receipt.pending = true;
    receipt.save()?;
    for d in &plan.dirs {
        fs::create_dir_all(d.resolve(&receipt.roots)?)?;
    }
    let history: BTreeMap<_, _> = receipt.files.iter().map(|r| (&r.at, r)).collect();
    for f in plan.files.values() {
        let dest = f.at.resolve(&receipt.roots)?;
        let parent = dest.parent().unwrap();
        regular_chain(parent)?;
        ensure!(!is_link(&dest)?, "Destination changed: {}", dest.display());
        if dest.exists() {
            let existing = hash(&dest)?;
            if existing == f.sha256 {
                continue;
            }
            ensure!(
                history
                    .get(&f.at)
                    .is_some_and(|r| r.previous_sha256.as_ref() == Some(&existing)),
                "Preserved a file changed during installation: {}",
                dest.display()
            );
        }
        fs::create_dir_all(parent)?;
        let tmp = tempfile::NamedTempFile::new_in(parent)?;
        fs::copy(plan.staged(&f.at), tmp.path())?;
        tmp.persist(&dest)?;
    }
    for l in plan.links.values() {
        let path = l.at.resolve(&receipt.roots)?;
        if !is_link(&path)? && path.is_dir() {
            matching_copy(&path, &l.target, plan, true)?;
        }
        make_link(&path, &l.target.resolve(&receipt.roots)?)?;
    }
    for f in &mut receipt.files {
        if plan.files.contains_key(&f.at) {
            f.previous_sha256 = None;
        }
    }
    receipt.pending = false;
    receipt.save()
}

fn remove_where(
    r: &mut Receipt,
    others: &BTreeSet<PathBuf>,
    remove: impl Fn(&Artifact) -> bool,
) -> Result<Vec<String>> {
    let mut retained = vec![];
    let mut links = Vec::new();
    for l in &r.links {
        if !remove(&l.at) {
            links.push(l.clone());
            continue;
        }
        let p = l.at.resolve(&r.roots)?;
        regular_chain(p.parent().unwrap())?;
        if others.contains(&p) || !exists(&p)? {
            continue;
        }
        if matches_link(&p, &l.target.resolve(&r.roots)?) {
            remove_link(&p)?;
        } else {
            links.push(l.clone());
            retained.push(p.display().to_string());
        }
    }
    let mut files = vec![];
    for f in &r.files {
        if !remove(&f.at) {
            files.push(f.clone());
            continue;
        }
        let p = f.at.resolve(&r.roots)?;
        regular_chain(p.parent().unwrap())?;
        if others.contains(&p) || !exists(&p)? {
            continue;
        }
        if !is_link(&p)? && p.is_file() && f.matches(&hash(&p)?) {
            fs::remove_file(&p)?;
        } else {
            files.push(f.clone());
            retained.push(p.display().to_string());
        }
    }
    r.dirs.sort_by_key(|d| std::cmp::Reverse(d.path.len()));
    let mut dirs = vec![];
    for d in &r.dirs {
        if !remove(d) {
            dirs.push(d.clone());
            continue;
        }
        let p = d.resolve(&r.roots)?;
        if others.contains(&p) || !p.exists() || regular_chain(&p).is_err() {
            continue;
        }
        if fs::read_dir(&p)?.next().is_none() {
            fs::remove_dir(p)?;
        } else if files
            .iter()
            .any(|f| f.at.root == d.root && Path::new(&f.at.path).starts_with(&d.path))
        {
            dirs.push(d.clone());
        }
    }
    r.files = files;
    r.links = links;
    r.dirs = dirs;
    if r.files.is_empty() && r.links.is_empty() {
        if r.path().exists() {
            fs::remove_file(r.path())?;
        }
    } else {
        r.save()?;
    }
    Ok(retained)
}

fn adapter(pkg: &Package, settings: &Settings) -> Result<String> {
    let root = pkg
        .collection
        .as_ref()
        .context("This package requires its original collection")?;
    let catalog = pkg.catalog.as_ref().context("Missing collection catalog")?;
    ensure!(
        settings.collections.contains(root)
            && catalog.starts_with(root)
            && pkg.recipe.adapter.is_some(),
        "Expected a collection recipe"
    );
    let helper = root.join(".installer/manage.py");
    ensure!(
        helper.is_file(),
        "Missing collection adapter host at {}",
        helper.display()
    );
    let mut command = git::quiet_command(if cfg!(windows) { "python" } else { "python3" });
    command
        .arg("-B")
        .arg(&helper)
        .args(["install", "--catalog"])
        .arg(catalog)
        .args([
            "--package",
            &pkg.id,
            "--platform",
            if settings.client == Client::All {
                "All"
            } else {
                settings.client.label()
            },
        ])
        .arg("--agents-root")
        .arg(&settings.roots.agents)
        .arg("--claude-root")
        .arg(&settings.roots.claude)
        .arg("--codex-root")
        .arg(&settings.roots.codex)
        .arg("--skip-tool-index");
    let out = command
        .output()
        .context("This collection adapter requires Python 3.11 or newer")?;
    let log = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    ensure!(out.status.success(), "{log}");
    Ok(log)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Install,
    Remove,
}
impl Action {
    pub fn label(self) -> &'static str {
        match self {
            Self::Install => "Install",
            Self::Remove => "Uninstall",
        }
    }
}

pub fn change(
    settings: &Settings,
    pkg: &Package,
    action: Action,
    only: Option<&BTreeSet<String>>,
) -> Result<String> {
    if action == Action::Install {
        for root in [
            &settings.roots.agents,
            &settings.roots.claude,
            &settings.roots.codex,
        ] {
            disjoint(&pkg.repo, root)?;
        }
    } else if !settings.roots.agents.join("install-manifests").exists() {
        return Ok("No recorded installation".into());
    }
    let _lock = lock_profile(settings)?;
    change_profile_locked(settings, pkg, action, only)
}

fn change_profile_locked(
    settings: &Settings,
    pkg: &Package,
    action: Action,
    only: Option<&BTreeSet<String>>,
) -> Result<String> {
    if action == Action::Remove {
        let all = receipts(&settings.roots)?;
        let mut policy = Policy::load(settings)?;
        let mut cleanup = Vec::new();
        if let Some(old) = all.get(&pkg.id) {
            ensure!(
                old.belongs_to(&settings.provider_roots()),
                "Use the original profile roots for {}",
                pkg.id
            );
            for name in old
                .names()
                .into_iter()
                .filter(|n| only.is_none_or(|set| set.contains(n)))
            {
                if !all
                    .iter()
                    .any(|(id, r)| id != &pkg.id && r.names().contains(&name))
                {
                    cleanup.push(name);
                }
            }
        }
        let result = change_locked(settings, pkg, action, only)?;
        for name in cleanup {
            let file = settings
                .roots
                .agents
                .join("skills")
                .join(&name)
                .join("SKILL.md");
            policy.set(&name, &file, file.is_file().then_some(Targets::default()))?;
        }
        policy.commit()?;
        return Ok(result);
    }
    change_locked(settings, pkg, action, only)
}

/// Refresh the selected installation without changing the reader's access rules.
pub fn sync_selection(
    settings: &Settings,
    pkg: &Package,
    names: &BTreeSet<String>,
) -> Result<String> {
    ensure!(
        pkg.removable() && !names.is_empty(),
        "Select installed skills to sync"
    );
    let _lock = lock_profile(settings)?;
    let receipt = receipts(&settings.roots)?
        .remove(&pkg.id)
        .context("This installation has been removed")?;
    ensure!(
        receipt.belongs_to(&settings.provider_roots()) && names.is_subset(&receipt.names()),
        "The installation changed. Refresh the library and select the skills again."
    );
    ensure!(
        names
            .iter()
            .all(|name| pkg.skills.iter().any(|s| s.name == *name)),
        "A selected skill is missing from the source"
    );
    let mut cfg = settings.clone();
    cfg.client = Client::OpenCode; // Shared payload only. Existing links remain attached.
    if pkg.recipe.adapter.is_some() {
        // Collection adapters sync a whole bundle for its recorded platforms.
        ensure!(
            receipt.names() == *names,
            "Select the entire bundle to sync this collection adapter"
        );
        let owns = |root: &str| {
            receipt.files.iter().any(|f| f.at.root == root)
                || receipt.links.iter().any(|l| l.at.root == root)
        };
        cfg.client = match (owns("codex"), owns("claude")) {
            (true, true) => Client::All,
            (_, true) => Client::Claude,
            (true, _) => Client::Codex,
            _ => Client::OpenCode,
        };
    }
    let details = change_locked(&cfg, pkg, Action::Install, Some(names))?;
    Ok(format!(
        "Synced {} in {}. {details}",
        crate::app::quantity(names.len(), "skill"),
        pkg.id
    ))
}

pub fn set_reader_access(
    cfg: &Settings,
    owner: &str,
    name: &str,
    reader: Agent,
    allow: bool,
) -> Result<String> {
    ensure!(
        valid_id(owner) && valid_id(name),
        "Invalid package or skill name"
    );
    let roots = cfg.provider_roots();
    roots.validate()?;
    let _lock = lock_profile(cfg)?;
    let records = receipts(&cfg.roots)?;
    let mut receipt = records
        .get(owner)
        .context("This installation has been removed")?
        .clone();
    ensure!(
        receipt.belongs_to(&roots)
            && skill_locations(&cfg.roots, name, Some(&receipt)).shared == Entry::Managed,
        "Choose a shared installation managed by this profile"
    );
    let rel = Path::new("skills").join(name);
    let file = roots.agents.join(&rel).join("SKILL.md");
    let others = peer_paths(&records, owner, &roots)?;
    ensure!(
        allow || !others.contains(&file),
        "Another package also owns this shared skill"
    );
    let mut policy = Policy::load(cfg)?;
    let mut desired = Targets {
        codex: policy.codex_allows(name, &file),
        opencode: policy.open_allows(name),
        claude: false,
    };
    desired.set(reader, allow);
    policy.set(name, &file, Some(desired))?;
    policy.preflight()?;
    if allow && roots.agents != Roots::default().agents {
        let key = match reader {
            Agent::Codex => "codex",
            Agent::OpenCode => "opencode",
        };
        let at = Artifact::new(key, &rel);
        let path = at.resolve(&roots)?;
        for collection in &cfg.collections {
            disjoint(collection, &path)?;
        }
        if !(matches_link(&path, file.parent().unwrap())
            || reader == Agent::OpenCode && policy.uses_shared(&roots.agents.join("skills")))
        {
            ensure!(!exists(&path)?, "Another entry occupies {}", path.display());
            if reader == Agent::OpenCode {
                receipt.roots.opencode = roots.opencode.clone();
            }
            let mut plan = Plan::new()?;
            plan.links.insert(
                at.clone(),
                Link {
                    at,
                    target: Artifact::new("agents", &rel),
                },
            );
            let mut next = prepare_receipt(&plan, &receipt, &others)?;
            apply_plan(&plan, &mut next)?;
        }
    }
    policy.commit()?;
    Ok(format!(
        "{} access {} for {name}",
        reader.label(),
        if allow { "enabled" } else { "disabled" }
    ))
}

pub fn set_location(
    settings: &Settings,
    pkg: &Package,
    location: Location,
    enable: bool,
    names: &BTreeSet<String>,
) -> Result<String> {
    ensure!(
        !names.is_empty() && names.iter().all(|n| valid_id(n)),
        "Choose valid skills for the location change"
    );
    ensure!(
        valid_id(&pkg.id) && !pkg.duplicate && !pkg.other_profile,
        "Resolve this package's installation profile first"
    );
    if enable && !pkg.repo.as_os_str().is_empty() {
        for dest in [
            &settings.roots.agents,
            &settings.roots.claude,
            &settings.roots.codex,
        ] {
            disjoint(&pkg.repo, dest)?;
            for root in &settings.collections {
                disjoint(root, dest)?;
            }
        }
    }
    let _lock = lock_profile(settings)?;
    let all = receipts(&settings.roots)?;
    let old = all.get(&pkg.id);
    if let Some(r) = old {
        ensure!(
            r.belongs_to(&settings.provider_roots()),
            "Use the original profile for {}",
            pkg.id
        );
    }
    let others = peer_paths(&all, &pkg.id, &settings.roots)?;
    let installed = old.map(Receipt::names).unwrap_or_default();
    let mut changes = BTreeSet::new();
    let mut need_copy = BTreeSet::new();
    let mut need_adapter = false;
    for n in names {
        ensure!(
            installed.contains(n) || pkg.skills.iter().any(|s| s.name == *n),
            "Unknown skill {n}"
        );
        let state = skill_locations(&settings.roots, n, old);
        let entry = state.entry(location);
        ensure!(
            entry != Entry::Occupied,
            "A different or damaged entry occupies the {} location for {n}",
            location.label()
        );
        if entry.present() == enable {
            continue;
        }
        ensure!(
            state.can_change(location, enable),
            "The {} location for {n} is managed outside this package",
            location.label()
        );
        let root = match location {
            Location::SharedInstall => &settings.roots.agents,
            Location::ClaudeLink => &settings.roots.claude,
        };
        let mut dest = root.join("skills").join(n);
        if location == Location::SharedInstall {
            dest.push("SKILL.md");
        }
        ensure!(
            enable || !others.contains(&dest),
            "Another package also owns {}",
            dest.display()
        );
        if enable
            && state.shared == Entry::Missing
            && !(location == Location::ClaudeLink && state.has_claude_variant)
        {
            need_copy.insert(n.clone());
        }
        need_adapter |= location == Location::ClaudeLink
            && pkg.recipe.adapter.is_some()
            && !state.has_claude_variant;
        changes.insert(n.clone());
    }
    if changes.is_empty() {
        return Ok(format!("{} is already up to date", location.label()));
    }
    if location == Location::SharedInstall && !enable {
        return change_profile_locked(settings, pkg, Action::Remove, Some(&changes));
    }
    if !enable {
        let mut receipt = old.context("Missing Claude link ownership record")?.clone();
        let retained = remove_where(&mut receipt, &others, |at| {
            at.root == "claude"
                && at
                    .path
                    .strip_prefix("skills/")
                    .is_some_and(|n| changes.contains(n))
        })?;
        ensure!(
            retained.is_empty(),
            "A Claude entry changed during unlinking. Preserved {}",
            retained.join(", ")
        );
        return Ok(format!(
            "Removed Claude discovery links for {} skill(s)",
            changes.len()
        ));
    }
    let mut cfg = settings.clone();
    if need_adapter {
        // Let a collection recipe choose its own Claude instruction variant.
        cfg.client = if need_copy.is_empty() {
            Client::Claude
        } else {
            Client::All
        };
        change_locked(&cfg, pkg, Action::Install, Some(&changes))?;
    } else {
        if !need_copy.is_empty() {
            // This legacy installer mode writes the shared payload without
            // creating a Claude link or editing individual agents' policies.
            cfg.client = Client::OpenCode;
            change_locked(&cfg, pkg, Action::Install, Some(&need_copy))?;
        }
        if location == Location::ClaudeLink {
            let receipt = receipts(&cfg.roots)?
                .remove(&pkg.id)
                .context("Missing shared installation record")?;
            let mut plan = Plan::new()?;
            for n in &changes {
                let rel = Path::new("skills").join(n);
                let state = skill_locations(&cfg.roots, n, Some(&receipt));
                let target = if state.has_claude_variant {
                    Path::new("skill-variants").join(n).join("claude")
                } else {
                    ensure!(
                        state.shared == Entry::Managed,
                        "Missing managed shared copy for {n}"
                    );
                    rel.clone()
                };
                regular_chain(&cfg.roots.agents.join(&target))?;
                let at = Artifact::new("claude", &rel);
                plan.links.insert(
                    at.clone(),
                    Link {
                        at,
                        target: Artifact::new("agents", &target),
                    },
                );
            }
            let mut next = prepare_receipt(&plan, &receipt, &others)?;
            apply_plan(&plan, &mut next)?;
        }
    }
    let records = receipts(&cfg.roots)?;
    for n in &changes {
        ensure!(
            skill_locations(&cfg.roots, n, records.get(&pkg.id)).entry(location) == Entry::Managed,
            "Could not verify {} for {n}",
            location.label()
        );
    }
    Ok(format!(
        "{} completed for {} skill(s)",
        location.label(),
        changes.len()
    ))
}

fn lock_profile(settings: &Settings) -> Result<crate::settings::Lock> {
    settings.roots.validate()?;
    let dir = settings.roots.agents.join("install-manifests");
    regular_chain(&dir)?;
    fs::create_dir_all(&dir)?;
    crate::settings::Lock::acquire(
        &dir.join(".skills-manager.lock"),
        "Another manager is changing this installation profile",
    )
}

pub fn set_targets(
    settings: &Settings,
    pkg: &Package,
    desired: &BTreeMap<String, Targets>,
    sync: bool,
) -> Result<String> {
    ensure!(!desired.is_empty(), "Choose a skill to change");
    ensure!(
        !pkg.duplicate && !pkg.other_profile,
        "Resolve this package's installation profile first"
    );
    let mut cfg = settings.clone();
    let open_dir = cfg
        .opencode_config
        .parent()
        .context("Choose an absolute OpenCode configuration file")?
        .to_owned();
    ensure!(
        cfg.opencode_config.is_absolute(),
        "Choose an absolute OpenCode configuration file"
    );
    let custom = cfg.roots.agents != Roots::default().agents;
    if custom {
        cfg.roots.opencode = Some(open_dir.clone());
    }
    if desired.values().any(|t| t.any()) {
        for target in [
            &cfg.roots.agents,
            &cfg.roots.claude,
            &cfg.roots.codex,
            &open_dir,
        ] {
            if !pkg.repo.as_os_str().is_empty() {
                disjoint(&pkg.repo, target)?;
            }
            for root in &cfg.collections {
                disjoint(root, target)?;
            }
        }
    }
    let _lock = lock_profile(&cfg)?;
    let all = receipts(&cfg.roots)?;
    if let Some(old) = all.get(&pkg.id) {
        ensure!(
            old.belongs_to(&cfg.roots),
            "Choose the profile used for the existing installation"
        );
    }
    let mut policy = Policy::load(&cfg)?;
    let others = peer_paths(&all, &pkg.id, &cfg.roots)?;
    let old_names = all.get(&pkg.id).map(Receipt::names).unwrap_or_default();
    let mut groups: BTreeMap<Targets, BTreeSet<String>> = BTreeMap::new();
    for (name, &target) in desired {
        ensure!(
            valid_id(name)
                && (pkg.skills.iter().any(|s| s.name == *name) || old_names.contains(name)),
            "Unknown skill {name}"
        );
        let file = cfg.roots.agents.join("skills").join(name).join("SKILL.md");
        if target.any()
            && (sync || !old_names.contains(name) || !file.is_file())
            && let Some(problem) = &pkg.problem
        {
            bail!("{problem}");
        }
        if others.contains(&file)
            && let Some(previous) = pkg.coverage.get(name)
        {
            ensure!(
                !(previous.codex && !target.codex
                    || previous.opencode && !target.opencode
                    || previous.claude && !target.claude),
                "{name} is also owned by another installed package. Uninstall one owner before disabling this shared skill for an agent."
            );
        }
        groups.entry(target).or_default().insert(name.clone());
    }
    // Apply opt-outs before the shared file enters the agents' discovery paths.
    for (name, &target) in desired
        .iter()
        .filter(|(n, t)| t.any() || old_names.contains(*n))
    {
        let file = cfg.roots.agents.join("skills").join(name).join("SKILL.md");
        if !target.any() && others.contains(&file) {
            continue;
        }
        let interim = Targets {
            codex: target.codex && policy.codex_allows(name, &file),
            opencode: target.opencode && policy.open_allows(name),
            claude: target.claude,
        };
        policy.set(name, &file, Some(interim))?;
    }
    policy.commit()?;
    let mut messages = Vec::new();
    let file_changes = (|| -> Result<()> {
        for (target, mut names) in groups.into_iter().rev() {
            if !target.any() {
                // Disabling the three managed clients must leave shared storage
                // available to other readers, including Pi and DeepSeek Harness.
                names.retain(|n| old_names.contains(n));
                if names.is_empty() {
                    continue;
                }
            }
            cfg.client = match (target.codex, target.claude, target.opencode) {
                (true, true, _) => Client::All,
                (_, true, _) => Client::Claude,
                (true, _, _) => Client::Codex,
                _ => Client::OpenCode,
            };
            let copy: BTreeSet<_> = names
                .iter()
                .filter(|name| {
                    if !target.any() {
                        return sync
                            && pkg.skills.iter().any(|s| &s.name == *name)
                            && cfg
                                .roots
                                .agents
                                .join("skills")
                                .join(name)
                                .join("SKILL.md")
                                .is_file();
                    }
                    sync || pkg.recipe.adapter.is_some()
                        || !old_names.contains(*name)
                        || !cfg
                            .roots
                            .agents
                            .join("skills")
                            .join(name)
                            .join("SKILL.md")
                            .is_file()
                })
                .cloned()
                .collect();
            if !copy.is_empty() {
                messages.push(change_locked(&cfg, pkg, Action::Install, Some(&copy))?);
            }
            let mut receipt = receipts(&cfg.roots)?
                .remove(&pkg.id)
                .context("Missing installation record after install")?;
            {
                if custom {
                    receipt.roots.opencode = Some(open_dir.clone());
                }
                let mut links = Plan::new()?;
                for name in &names {
                    let rel = Path::new("skills").join(name);
                    let variant = Path::new("skill-variants").join(name).join("claude");
                    let source = if cfg.roots.agents.join(&rel).join("SKILL.md").is_file() {
                        &rel
                    } else {
                        &variant
                    };
                    for (key, enabled) in [
                        ("claude", target.claude && pkg.recipe.adapter.is_none()),
                        ("codex", custom && target.codex),
                        ("opencode", custom && target.opencode),
                    ] {
                        if enabled {
                            let at = Artifact::new(key, &rel);
                            links.links.insert(
                                at.clone(),
                                Link {
                                    at,
                                    target: Artifact::new("agents", source),
                                },
                            );
                        }
                    }
                }
                if !links.links.is_empty() {
                    let mut next = prepare_receipt(&links, &receipt, &others)?;
                    apply_plan(&links, &mut next)?;
                    receipt = next;
                }
            }
            let kept = remove_where(&mut receipt, &others, |at| {
                let skill = at.skill().is_some_and(|n| names.contains(n));
                (skill
                    && match at.root.as_str() {
                        "claude" => !target.claude,
                        "codex" => !target.codex,
                        "opencode" => !target.opencode,
                        _ => false,
                    })
                    || pkg.recipe.adapter.is_some()
                        && at.path.starts_with("agents/")
                        && ((at.root == "claude" && !target.claude)
                            || (at.root == "codex" && !target.codex))
            })?;
            if !kept.is_empty() {
                messages.push(format!("Preserved modified entries: {}", kept.join(", ")));
            }
        }
        Ok(())
    })();
    let mut final_policy = Policy::load(&cfg)?;
    for (name, &target) in desired {
        let file = cfg.roots.agents.join("skills").join(name).join("SKILL.md");
        if !target.any() && others.contains(&file) {
            continue;
        }
        let installed = file.is_file()
            || cfg
                .roots
                .claude
                .join("skills")
                .join(name)
                .join("SKILL.md")
                .is_file();
        if file_changes.is_ok() || !installed {
            final_policy.set(name, &file, installed.then_some(target))?;
        }
    }
    final_policy.commit()?;
    file_changes?;
    Ok(messages.join("\n"))
}

fn change_locked(
    settings: &Settings,
    pkg: &Package,
    action: Action,
    only: Option<&BTreeSet<String>>,
) -> Result<String> {
    let roots = &settings.roots;
    roots.validate()?;
    ensure!(valid_id(&pkg.id), "Invalid package ID");
    ensure!(
        !pkg.duplicate,
        "Two source packages declare the same ID. Resolve the duplicate before making changes."
    );
    if action == Action::Install {
        if let Some(problem) = &pkg.problem {
            bail!("{problem}");
        }
        for target in [&roots.agents, &roots.claude, &roots.codex] {
            disjoint(&pkg.repo, target)?;
            for collection in &settings.collections {
                disjoint(collection, target)?;
            }
        }
    }
    let registry = roots.agents.join("install-manifests");
    regular_chain(&registry)?;
    if action == Action::Remove && !registry.exists() {
        return Ok("No recorded installation".into());
    }
    fs::create_dir_all(&registry)?;
    let all = receipts(roots)?;
    let mut old = all
        .get(&pkg.id)
        .cloned()
        .unwrap_or_else(|| Receipt::empty(&pkg.id, roots));
    ensure!(
        old.belongs_to(roots),
        "Use the original installation profile roots for {}",
        pkg.id
    );
    let open_root = old
        .roots
        .opencode
        .clone()
        .or_else(|| roots.opencode.clone());
    old.roots = roots.clone();
    old.roots.opencode = open_root;
    let others = peer_paths(&all, &pkg.id, roots)?;
    let retained = match action {
        Action::Install => {
            if pkg.recipe.adapter.is_some() {
                return adapter(pkg, settings);
            }
            let names = only
                .cloned()
                .unwrap_or_else(|| pkg.skills.iter().map(|s| s.name.clone()).collect());
            let plan = plan(pkg, roots, settings.client, &names)?;
            let mut next = prepare_receipt(&plan, &old, &others)?;
            apply_plan(&plan, &mut next)?;
            remove_where(&mut next, &others, |at| {
                if at.root == "claude" {
                    return only.is_none() && at.skill().is_some_and(|n| !names.contains(n));
                }
                let selected = only.is_none()
                    || at.skill().is_some_and(|n| names.contains(n))
                    || at.path.starts_with("skill-resources/");
                selected
                    && at.root == "agents"
                    && !plan.files.contains_key(at)
                    && !plan.dirs.contains(at)
            })?
        }
        Action::Remove => {
            let whole = only.is_none_or(|names| old.names().is_subset(names));
            remove_where(&mut old, &others, |at| {
                whole
                    || at
                        .skill()
                        .is_some_and(|n| only.is_some_and(|set| set.contains(n)))
            })?
        }
    };
    Ok(if retained.is_empty() {
        format!("{} completed", action.label())
    } else {
        format!(
            "{} completed. Preserved {} modified entries:\n{}",
            action.label(),
            retained.len(),
            retained.join("\n")
        )
    })
}
