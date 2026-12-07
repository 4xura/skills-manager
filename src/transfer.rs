use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use walkdir::WalkDir;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

use crate::archive::{self, MANIFEST, MAX_BYTES, MAX_MANIFEST, Paths, Reader, portable};
use crate::categories::Category;
use crate::library::{self, Library, Package, Resource};
use crate::locations::{Entry, Location};
use crate::providers::Targets;
use crate::settings::{self, Settings, disjoint, is_link, regular_chain, slash, valid_id};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Installed {
    pub shared: bool,
    pub linked: bool,
    pub agents: Option<Targets>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Unit {
    pub name: String,
    pub dir: String,
    pub category: Category,
    pub installed: Option<Installed>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Bundle {
    pub id: String,
    pub title: String,
    pub category: Category,
    pub skills: Vec<Unit>,
    #[serde(default)]
    pub origin: Option<String>,
    #[serde(default)]
    pub adapter: bool,
    #[serde(default)]
    resources: Vec<Resource>,
    #[serde(default)]
    replacements: BTreeMap<String, String>,
}
#[derive(Serialize, Deserialize)]
struct Manifest {
    #[serde(default)]
    categories: Vec<Category>,
    format: String,
    version: u32,
    packages: Vec<Bundle>,
}
#[derive(Clone)]
pub struct Preview {
    categories: Vec<Category>,
    pub file: PathBuf,
    pub packages: Vec<Bundle>,
    pub bytes: u64,
    pub digest: String,
    // Each archive root is mapped into its own generated package source.
    roots: BTreeMap<String, String>,
}
pub struct Import {
    pub preview: Preview,
    pub ids: BTreeSet<String>,
    pub destination: PathBuf,
    pub restore: bool,
}
pub struct Export {
    pub file: PathBuf,
    pub packages: Vec<Package>,
    pub replace: bool,
    pub skipped: Vec<String>,
}
#[derive(Clone, Default)]
pub struct Report {
    pub archive: Option<PathBuf>,
    pub operation: String,
    pub path: PathBuf,
    pub completed: Vec<String>,
    pub skipped: Vec<String>,
    pub failed: Vec<String>,
    pub notes: Vec<String>,
}
impl Report {
    pub fn new(operation: &str, path: &Path) -> Self {
        Self {
            operation: operation.into(),
            path: path.into(),
            ..Default::default()
        }
    }
    pub fn summary(&self) -> String {
        let verb = if self.operation == "Export" {
            "exported"
        } else {
            "imported"
        };
        if self.completed.is_empty() && !self.failed.is_empty() {
            return format!("{} failed", self.operation);
        }
        if self.completed.is_empty() {
            return format!("Nothing {verb}");
        }
        let n = self.completed.len();
        format!(
            "{n} package{} {verb}{}",
            if n == 1 { "" } else { "s" },
            if self.failed.is_empty() {
                ""
            } else {
                " with errors"
            }
        )
    }
    pub fn lines(&self) -> Vec<String> {
        let mut lines = vec![format!("{} · {}", self.summary(), self.path.display())];
        if let Some(file) = &self.archive {
            lines.push(format!("Archive · {}", file.display()));
        }
        for (label, list) in [
            ("Completed", &self.completed),
            ("Skipped", &self.skipped),
            ("Failed", &self.failed),
            ("Note", &self.notes),
        ] {
            lines.extend(list.iter().map(|msg| format!("{label} · {msg}")));
        }
        lines
    }
}

pub fn export_problem(p: &Package) -> Option<String> {
    if p.duplicate {
        return Some("Duplicate package ID".into());
    }
    if p.repo.as_os_str().is_empty() || !p.repo.is_dir() {
        return Some("Source folder is unavailable".into());
    }
    if p.skills.is_empty() {
        return Some(
            p.problem
                .clone()
                .unwrap_or_else(|| "No source skills".into()),
        );
    }
    None
}
fn clean_category(c: &Category) -> Result<()> {
    ensure!(
        !c.name.trim().is_empty()
            && c.name.trim() == c.name
            && c.name.chars().count() <= 48
            && !c.name.chars().any(char::is_control),
        "Invalid category name"
    );
    Ok(())
}
fn relative_dir(dir: &str) -> Result<()> {
    if !dir.is_empty() {
        portable(dir)?;
        ensure!(
            !dir.split('/').any(archive::omitted),
            "Reserved skill directory {dir}"
        );
    }
    Ok(())
}
fn beneath<'a>(path: &'a str, root: &str) -> Option<&'a str> {
    if root.is_empty() {
        Some(path)
    } else if path == root {
        Some("")
    } else {
        path.strip_prefix(root)?.strip_prefix('/')
    }
}
fn join(a: &str, b: &str) -> String {
    if a.is_empty() {
        b.into()
    } else if b.is_empty() {
        a.into()
    } else {
        format!("{a}/{b}")
    }
}

impl Bundle {
    fn validate(&self) -> Result<()> {
        ensure!(valid_id(&self.id), "Invalid package ID {}", self.id);
        ensure!(
            !self.title.is_empty()
                && self.title.len() <= 240
                && !self.title.chars().any(char::is_control),
            "Invalid package title"
        );
        clean_category(&self.category)?;
        ensure!(
            self.replacements.len() <= 256
                && self
                    .replacements
                    .iter()
                    .all(|(from, to)| !from.is_empty() && from.len() <= 8192 && to.len() <= 8192),
            "Invalid resource rewrite rules in {}",
            self.id
        );
        if let Some(origin) = &self.origin {
            ensure!(
                crate::git::slug(origin)? == *origin,
                "Invalid GitHub repository"
            );
        }
        ensure!(!self.skills.is_empty(), "{} has no skills", self.id);
        let mut names = BTreeSet::new();
        for s in &self.skills {
            ensure!(
                valid_id(&s.name) && s.name.len() <= 64 && names.insert(&s.name),
                "Invalid or duplicate skill {}",
                s.name
            );
            relative_dir(&s.dir)?;
            clean_category(&s.category)?;
        }
        if self.adapter {
            ensure!(
                self.skills.len() == 1 && self.skills[0].name == self.id,
                "Invalid adapter declaration"
            );
        }
        for r in &self.resources {
            portable(&r.source)?;
            portable(&r.destination)?;
            ensure!(
                r.destination
                    .starts_with(&format!("skill-resources/{}/", self.id))
                    && !r.source.split('/').any(archive::omitted),
                "Invalid shared resource in {}",
                self.id
            );
        }
        Ok(())
    }
}

fn examine(reader: &mut Reader, file: &Path) -> Result<Preview> {
    let mut roots = BTreeMap::new();
    let mut packages = Vec::new();
    let mut categories = Vec::new();
    let entries: BTreeSet<String> = reader.members.iter().map(|m| m.name.clone()).collect();
    let has_child = |path: &str| {
        let prefix = format!("{path}/");
        entries
            .range(prefix.clone()..)
            .next()
            .is_some_and(|n| n.starts_with(&prefix))
    };
    let dirs: BTreeMap<_, _> = reader
        .members
        .iter()
        .filter(|m| {
            !m.directory
                && (m.name == "SKILL.md" || m.name.ends_with("/SKILL.md"))
                && !m.name.split('/').any(archive::omitted)
        })
        .map(|m| {
            (
                m.name.rsplit_once('/').map_or("", |(d, _)| d).to_owned(),
                m.index,
            )
        })
        .collect();
    if let Some(m) = reader.members.iter().find(|m| m.name == MANIFEST) {
        ensure!(
            !m.directory && m.size <= MAX_MANIFEST,
            "Invalid or oversized migration manifest"
        );
        let raw = reader.text(m.index, MAX_MANIFEST)?;
        let manifest: Manifest =
            serde_json::from_str(&raw).context("Invalid Skills Manager migration manifest")?;
        ensure!(
            manifest.format == "skills-manager-library" && manifest.version == 1,
            "Unsupported Skills Manager ZIP format or version"
        );
        categories = manifest.categories;
        for c in &categories {
            clean_category(c)?;
        }
        for b in manifest.packages {
            b.validate()?;
            let root = format!("packages/{}/source", b.id);
            ensure!(
                roots.insert(b.id.clone(), root.clone()).is_none(),
                "Duplicate package ID {}",
                b.id
            );
            if b.adapter {
                ensure!(has_child(&root), "Missing adapter source for {}", b.id);
            } else {
                for skill in &b.skills {
                    let i = *dirs
                        .get(&join(&root, &skill.dir))
                        .with_context(|| format!("Missing SKILL.md for {}", skill.name))?;
                    let name = reader.skill_name(i)?;
                    ensure!(
                        name == skill.name,
                        "Skill name disagrees with manifest for {}",
                        skill.name
                    );
                }
            }
            for r in &b.resources {
                let path = join(&root, &r.source);
                ensure!(
                    entries.contains(&path) || has_child(&path),
                    "Missing package resource {}",
                    r.source
                );
            }
            packages.push(b);
        }
    } else {
        let mut sorted: Vec<_> = dirs.into_iter().collect();
        sorted.sort_by_key(|(d, _)| d.len());
        let mut chosen = BTreeSet::<String>::new();
        let category = Category {
            id: "Imported".into(),
            name: "Imported".into(),
            color: [156, 146, 211],
        };
        for (dir, index) in sorted {
            if Path::new(&dir)
                .ancestors()
                .skip(1)
                .any(|a| chosen.contains(&slash(a)))
            {
                continue;
            }
            let name = reader
                .skill_name(index)
                .with_context(|| format!("Reading {}/SKILL.md", dir))?;
            ensure!(
                roots.insert(name.clone(), dir.clone()).is_none(),
                "Multiple skill directories use the name {name}"
            );
            chosen.insert(dir);
            packages.push(Bundle {
                id: name.clone(),
                title: name.clone(),
                category: category.clone(),
                origin: None,
                adapter: false,
                resources: vec![],
                replacements: BTreeMap::new(),
                skills: vec![Unit {
                    name,
                    dir: String::new(),
                    category: category.clone(),
                    installed: None,
                }],
            });
        }
    }
    ensure!(
        !packages.is_empty(),
        "No portable packages or SKILL.md files were found"
    );
    Ok(Preview {
        categories,
        file: file.into(),
        bytes: reader.members.iter().map(|m| m.size).sum(),
        digest: reader.digest.clone(),
        packages,
        roots,
    })
}
pub fn preview(file: &Path) -> Result<Preview> {
    examine(&mut Reader::open(file)?, file)
}
pub fn suggested_folder(file: &Path, parent: &Path) -> PathBuf {
    let stem = file
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("skills");
    let name: String = stem
        .chars()
        .take(70)
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '-' | '_' | ' ') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let name = name.trim();
    let name = if portable(name).is_ok() {
        name
    } else {
        "skills"
    };
    let mut dest = parent.join(name);
    let mut i = 2;
    while dest.exists() {
        dest = parent.join(format!("{name}-{i}"));
        i += 1;
    }
    dest
}

struct Writer {
    zip: ZipWriter<File>,
    paths: Paths,
    seen: BTreeSet<String>,
    bytes: u64,
}
impl Writer {
    fn tree(
        &mut self,
        source: &Path,
        prefix: &str,
        modes: &BTreeSet<String>,
        repo_rel: &str,
    ) -> Result<()> {
        regular_chain(source.parent().context("Missing source parent")?)?;
        ensure!(!is_link(source)?, "Linked source: {}", source.display());
        let walk = WalkDir::new(source)
            .follow_links(false)
            .follow_root_links(false)
            .sort_by_file_name()
            .into_iter()
            .filter_entry(|e| {
                e.depth() == 0 || !archive::omitted(&e.file_name().to_string_lossy())
            });
        for e in walk {
            let e = e?;
            let p = e.path();
            ensure!(
                !is_link(p)? && (e.file_type().is_file() || e.file_type().is_dir()),
                "Linked or special source entry: {}",
                p.display()
            );
            let local = p.strip_prefix(source)?;
            ensure!(
                local.to_str().is_some(),
                "Filename is not UTF-8: {}",
                p.display()
            );
            #[cfg(unix)]
            ensure!(
                !local.to_string_lossy().contains('\\'),
                "Backslash in source filename: {}",
                p.display()
            );
            let tail = slash(local);
            let name = join(prefix, &tail);
            if !self.seen.insert(name.clone()) {
                continue;
            }
            self.paths.add(&name, e.file_type().is_dir())?;
            if e.file_type().is_dir() {
                self.zip.add_directory(
                    format!("{name}/"),
                    SimpleFileOptions::default().unix_permissions(0o755),
                )?;
            } else {
                let mut file = File::open(p)?;
                let meta = file.metadata()?;
                ensure!(
                    meta.len() <= archive::MAX_FILE
                        && (p.file_name().is_none_or(|n| n != "SKILL.md")
                            || meta.len() <= MAX_MANIFEST),
                    "Source exceeds the file size limit: {}",
                    p.display()
                );
                self.bytes = self
                    .bytes
                    .checked_add(meta.len())
                    .context("Export size overflow")?;
                ensure!(
                    self.bytes <= MAX_BYTES - MAX_MANIFEST,
                    "Export exceeds 8 GiB"
                );
                #[cfg(unix)]
                let executable = {
                    use std::os::unix::fs::PermissionsExt;
                    meta.permissions().mode() & 0o111 != 0
                };
                #[cfg(not(unix))]
                let executable = false;
                let executable = executable
                    || modes.contains(&join(repo_rel, &tail))
                    || p.extension().is_some_and(|s| s == "sh");
                #[cfg(windows)]
                let executable = if !executable && meta.len() >= 2 {
                    use std::io::Seek;
                    let mut first = [0; 2];
                    file.read_exact(&mut first)?;
                    file.rewind()?;
                    first == *b"#!"
                } else {
                    executable
                };
                let opts = SimpleFileOptions::default()
                    .system(zip::System::Unix)
                    .compression_method(CompressionMethod::Deflated)
                    .large_file(meta.len() >= u32::MAX as u64)
                    .unix_permissions(if executable { 0o755 } else { 0o644 });
                self.zip.start_file(&name, opts)?;
                let n = io::copy(&mut (&mut file).take(meta.len() + 1), &mut self.zip)?;
                ensure!(
                    n == meta.len() && file.metadata()?.modified()? == meta.modified()?,
                    "Source changed during export: {}",
                    p.display()
                );
            }
        }
        Ok(())
    }
}
fn snapshot(w: &mut Writer, cfg: &Settings, p: &Package) -> Result<Bundle> {
    if let Some(e) = export_problem(p) {
        bail!("{e}");
    }
    regular_chain(&p.repo)?;
    let mut pack = Bundle {
        id: p.id.clone(),
        title: crate::app::title(p),
        category: cfg.categories.definition(cfg.categories.package(p)),
        origin: p
            .git
            .as_ref()
            .map(|g| g.slug.clone())
            .or_else(|| p.recipe.archive_origin.clone()),
        adapter: p.recipe.adapter.is_some(),
        resources: p.recipe.extra_resources.clone(),
        replacements: p.recipe.text_replacements.clone(),
        skills: vec![],
    };
    let prefix = format!("packages/{}/source", p.id);
    let temp = tempfile::tempdir_in(dunce::canonicalize(std::env::temp_dir())?)?;
    let mut modes = p.recipe.archive_executables.clone();
    if cfg!(windows) && (p.git.is_some() || p.recipe.git_tree || p.repo.join(".git").exists()) {
        let index = crate::git::run(&p.repo, ["ls-files", "--stage", "-z", "--", "."])?;
        for row in index
            .split(|b| *b == 0)
            .filter_map(|b| std::str::from_utf8(b).ok())
        {
            if row.starts_with("100755 ")
                && let Some((_, path)) = row.split_once('\t')
            {
                modes.insert(path.into());
            }
        }
    }
    for s in &p.skills {
        let dir = slash(&s.relative);
        relative_dir(&dir)?;
        let installed = p.locations.get(&s.name).and_then(|loc| {
            let shared = loc.shared == Entry::Managed;
            let linked = loc.claude == Entry::Managed;
            (shared || linked).then(|| Installed {
                shared,
                linked,
                agents: p.coverage.get(&s.name).copied(),
            })
        });
        pack.skills.push(Unit {
            name: s.name.clone(),
            dir: dir.clone(),
            category: cfg.categories.definition(cfg.categories.skill(p, &s.name)),
            installed,
        });
        if !pack.adapter {
            let source = if p.recipe.git_tree {
                crate::install::git_tree(&p.repo, &s.relative, temp.path())?
            } else {
                p.repo.join(&s.relative)
            };
            w.tree(&source, &join(&prefix, &dir), &modes, &dir)
                .with_context(|| format!("Packing {}", s.name))?;
        }
    }
    pack.validate()?;
    if pack.adapter {
        w.tree(&p.repo, &prefix, &modes, "")?;
    }
    for r in &pack.resources {
        w.tree(
            &p.repo.join(portable(&r.source)?),
            &join(&prefix, &r.source),
            &modes,
            &r.source,
        )?;
    }
    for entry in fs::read_dir(&p.repo)? {
        let entry = entry?;
        let n = entry.file_name().to_string_lossy().into_owned();
        let upper = n.to_ascii_uppercase();
        if ["LICENSE", "LICENCE", "NOTICE", "COPYING"]
            .iter()
            .any(|stem| upper == *stem || upper.starts_with(&format!("{stem}.")))
            && entry.file_type()?.is_file()
        {
            w.tree(&entry.path(), &join(&prefix, &n), &modes, &n)?;
        }
    }
    Ok(pack)
}

pub fn export(cfg: &Settings, request: &Export, progress: impl Fn(String)) -> Result<Report> {
    let output = output_path(&request.file)?;
    let path = &output;
    ensure!(
        path.is_absolute()
            && path
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("zip")),
        "Choose an absolute .zip filename"
    );
    let parent = path.parent().context("Choose a save folder")?;
    regular_chain(parent)?;
    ensure!(!request.packages.is_empty(), "Choose at least one package");
    ensure!(
        !is_link(path)? && (!path.exists() || request.replace && path.is_file()),
        "The ZIP already exists. Choose another name or confirm replacement."
    );
    for p in &request.packages {
        disjoint(&p.repo, path)?;
    }
    fs::create_dir_all(parent)?;
    let prior = fs::metadata(path)
        .ok()
        .map(|m| (m.len(), m.modified().ok()));
    let staged = tempfile::NamedTempFile::new_in(parent)?;
    let mut writer = Writer {
        zip: ZipWriter::new(staged.reopen()?),
        paths: Paths::default(),
        seen: BTreeSet::new(),
        bytes: 0,
    };
    let mut manifest = Manifest {
        categories: vec![],
        format: "skills-manager-library".into(),
        version: 1,
        packages: vec![],
    };
    let mut ids = BTreeSet::new();
    for (i, p) in request.packages.iter().enumerate() {
        ensure!(ids.insert(&p.id), "Duplicate package ID {}", p.id);
        progress(format!(
            "Exporting {}/{} · {}",
            i + 1,
            request.packages.len(),
            p.id
        ));
        manifest
            .packages
            .push(snapshot(&mut writer, cfg, p).with_context(|| format!("Exporting {}", p.id))?);
    }
    let used: BTreeSet<_> = manifest
        .packages
        .iter()
        .flat_map(|p| {
            std::iter::once(&p.category.name).chain(p.skills.iter().map(|s| &s.category.name))
        })
        .collect();
    manifest.categories = cfg
        .categories
        .items
        .iter()
        .filter(|c| used.contains(&c.name))
        .cloned()
        .collect();
    let json = serde_json::to_vec_pretty(&manifest)?;
    ensure!(
        json.len() as u64 <= MAX_MANIFEST,
        "Migration manifest is too large"
    );
    writer.paths.add(MANIFEST, false)?;
    writer.zip.start_file(
        MANIFEST,
        SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
    )?;
    writer.zip.write_all(&json)?;
    writer.zip.finish()?;
    staged.as_file().sync_all()?;
    progress("Checking the completed ZIP".into());
    preview(staged.path())?;
    ensure!(
        !is_link(path)?
            && fs::metadata(path)
                .ok()
                .map(|m| (m.len(), m.modified().ok()))
                == prior,
        "Save destination changed during export"
    );
    if prior.is_some() {
        staged.persist(path)?;
    } else {
        staged.persist_noclobber(path)?;
    }
    let mut report = Report::new("Export", path);
    report.skipped = request.skipped.clone();
    report.completed = manifest.packages.into_iter().map(|p| p.title).collect();
    Ok(report)
}

fn output_path(input: &Path) -> Result<PathBuf> {
    ensure!(
        input.is_absolute()
            && !input
                .components()
                .any(|c| c == std::path::Component::ParentDir),
        "Choose an absolute output path"
    );
    let parent = input.parent().context("Choose a folder or filename")?;
    Ok(settings::anchor(parent.into()).join(input.file_name().context("Invalid output name")?))
}

fn check_destination(cfg: &Settings, lib: &Library, dest: &Path) -> Result<()> {
    ensure!(
        dest.is_absolute()
            && !dest
                .components()
                .any(|p| p == std::path::Component::ParentDir),
        "Choose an absolute destination folder"
    );
    let name = dest
        .file_name()
        .and_then(|s| s.to_str())
        .context("Choose a new collection folder")?;
    portable(name)?;
    ensure!(
        !is_link(dest)? && !dest.try_exists()?,
        "Destination already exists. Choose a new folder to keep its contents intact."
    );
    regular_chain(dest.parent().context("Missing destination parent")?)?;
    for root in [&cfg.roots.agents, &cfg.roots.claude, &cfg.roots.codex] {
        disjoint(root, dest)?;
    }
    if let Some(root) = cfg.opencode_config.parent() {
        disjoint(root, dest)?;
    }
    for p in &lib.packages {
        if !p.repo.as_os_str().is_empty() {
            disjoint(&p.repo, dest)?;
        }
    }
    Ok(())
}

fn restore_package(cfg: &Settings, p: &Package, b: &Bundle) -> Result<()> {
    if b.adapter {
        bail!("Source imported. This bundle requires its original trusted collection adapter.");
    }
    let requested: Vec<_> = b
        .skills
        .iter()
        .filter_map(|s| Some((&s.name, s.installed.as_ref()?)))
        .collect();
    if requested.is_empty() {
        return Ok(());
    }
    for (n, _) in &requested {
        ensure!(
            !p.external.contains_key(*n)
                && !cfg.roots.agents.join("skills").join(n).try_exists()?
                && !cfg.roots.claude.join("skills").join(n).try_exists()?
                && !p.locations.get(*n).is_some_and(|s| matches!(
                    s.shared,
                    Entry::External | Entry::Occupied
                ) || matches!(
                    s.claude,
                    Entry::External | Entry::Occupied
                )),
            "Existing external installation for {n}. Review its locations in the library."
        );
    }
    let shared = requested
        .iter()
        .filter(|(_, i)| i.shared || i.linked)
        .map(|(n, _)| (*n).clone())
        .collect::<BTreeSet<_>>();
    if !shared.is_empty() {
        crate::install::set_location(cfg, p, Location::SharedInstall, true, &shared)?;
    }
    let agents = requested
        .iter()
        .filter_map(|(n, i)| Some(((*n).clone(), i.agents?)))
        .collect::<BTreeMap<_, _>>();
    if !agents.is_empty() {
        crate::install::set_targets(cfg, p, &agents, false)?;
    }
    let links = requested
        .iter()
        .filter(|(_, i)| i.linked && i.agents.is_none())
        .map(|(n, _)| (*n).clone())
        .collect::<BTreeSet<_>>();
    if !links.is_empty() {
        crate::install::set_location(cfg, p, Location::ClaudeLink, true, &links)?;
    }
    Ok(())
}

pub fn import(
    cfg: &mut Settings,
    data: &Path,
    request: &Import,
    progress: impl Fn(String),
) -> Result<Report> {
    let preview = &request.preview;
    ensure!(
        !request.ids.is_empty() && request.ids.iter().all(|id| preview.roots.contains_key(id)),
        "Choose packages listed in this ZIP"
    );
    let mut archive = Reader::open(&preview.file)?;
    ensure!(
        archive.digest == preview.digest,
        "The ZIP changed after preview. Open it again to review the new contents."
    );
    let current = library::scan(cfg);
    let existing: BTreeSet<_> = current
        .packages
        .iter()
        .filter(|p| !p.repo.as_os_str().is_empty())
        .map(|p| p.id.as_str())
        .collect();
    let output = output_path(&request.destination)?;
    let dest = &output;
    let mut report = Report::new("Import", dest);
    report.archive = Some(preview.file.clone());
    let mut selected = BTreeMap::new();
    for b in &preview.packages {
        if !request.ids.contains(&b.id) {
            continue;
        }
        if existing.contains(b.id.as_str()) {
            report
                .skipped
                .push(format!("{} · already in the library", b.title));
        } else {
            selected.insert(b.id.clone(), b);
        }
    }
    if selected.is_empty() {
        report.notes.push("No new collection was created.".into());
        return Ok(report);
    }
    check_destination(cfg, &current, dest)?;
    let parent = dest.parent().unwrap();
    fs::create_dir_all(parent)?;
    let stage = tempfile::Builder::new()
        .prefix(".skills-import-")
        .tempdir_in(parent)?;
    let packages = stage.path().join("Packages");
    let mut mapping = BTreeMap::new();
    for id in selected.keys() {
        let prefix = preview.roots.get(id).context("Missing package mapping")?;
        mapping.insert(prefix.as_str(), id.as_str());
        fs::create_dir_all(packages.join(id).join("source"))?;
    }
    let mut executable: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut previous = String::new();
    for m in &archive.members {
        if m.name.split('/').any(archive::omitted) {
            continue;
        }
        let Some((root, id)) = Path::new(&m.name)
            .ancestors()
            .find_map(|p| mapping.get_key_value(slash(p).as_str()))
        else {
            continue;
        };
        let rel = beneath(&m.name, root).context("Invalid source mapping")?;
        if rel.is_empty() {
            continue;
        }
        if previous != *id {
            progress(format!("Extracting {}", selected[*id].title));
            previous = (*id).into();
        }
        let target = packages.join(id).join("source").join(portable(rel)?);
        if m.directory {
            fs::create_dir_all(target)?;
            continue;
        }
        fs::create_dir_all(target.parent().unwrap())?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)?;
        let mut input = archive.zip.by_index(m.index)?;
        let n = io::copy(&mut (&mut input).take(m.size + 1), &mut file)
            .with_context(|| format!("Reading {}", m.name))?;
        ensure!(n == m.size, "Incorrect extracted size for {}", m.name);
        if m.executable {
            executable
                .entry((*id).into())
                .or_default()
                .insert(rel.into());
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(fs::Permissions::from_mode(0o755))?;
            }
        }
    }
    let mut next = cfg.clone();
    next.categories.items = cfg.categories.list(&current);
    let needed: BTreeSet<_> = selected
        .values()
        .flat_map(|p| {
            std::iter::once(&p.category.name).chain(p.skills.iter().map(|s| &s.category.name))
        })
        .collect();
    for c in &preview.categories {
        if needed.contains(&c.name) {
            next.categories.import_definition(c);
        }
    }
    for (id, b) in &selected {
        let category = next.categories.import_definition(&b.category);
        next.categories.assign(id, None, &category);
        let mut patterns = Vec::new();
        for s in &b.skills {
            if !b.adapter {
                let rel = join(&s.dir, "SKILL.md");
                let full = packages.join(id).join("source").join(portable(&rel)?);
                ensure!(full.is_file(), "Missing skill {} after extraction", s.name);
                patterns.push(glob::Pattern::escape(&rel));
            }
            let c = next.categories.import_definition(&s.category);
            if c != category {
                next.categories
                    .assign(id, Some(&BTreeSet::from([s.name.clone()])), &c);
            }
        }
        let mut recipe = serde_json::json!({"id":id,"repo":"source","patterns":patterns,
            "archive_category":category,"archive_title":b.title,"archive_origin":b.origin,
            "archive_executables":executable.remove(id).unwrap_or_default(),
            "extra_resources":b.resources,"text_replacements":b.replacements});
        if b.adapter {
            recipe["adapter"] = true.into();
            report.notes.push(format!("{} · custom adapter source. To install, provide the original trusted .installer helper in this collection.", b.title));
        }
        let catalog = packages.join(id).join("install-catalog.json");
        settings::save_json(&catalog, &serde_json::json!({"entries":[recipe]}))?;
        let registered = library::read_package_catalog(&catalog)?
            .pop()
            .context("Empty generated catalog")?;
        if !b.adapter
            && let Some(problem) = registered.problem
        {
            bail!("Validating {}: {problem}", b.title);
        }
        let actual: BTreeSet<_> = registered.skills.iter().map(|s| s.name.as_str()).collect();
        ensure!(
            actual == b.skills.iter().map(|s| s.name.as_str()).collect(),
            "Imported skill list differs from the preview for {}",
            b.title
        );
    }
    next.categories.validate()?;
    next.collections.push(dest.clone());
    next.normalize_collections();
    // Reserve the exact reviewed name. A concurrent creator wins without being overwritten.
    fs::create_dir(dest).with_context(|| format!("Creating new collection {}", dest.display()))?;
    let committed = dest.join("Packages");
    if let Err(e) = fs::rename(&packages, &committed) {
        let _ = fs::remove_dir(dest);
        return Err(e.into());
    }
    if let Err(save) = next.save(data) {
        fs::rename(&committed, &packages).with_context(|| {
            format!(
                "Settings could not be saved ({save:#}). Collection files remain at {}",
                dest.display()
            )
        })?;
        fs::remove_dir(dest).with_context(|| {
            format!("Registration failed ({save:#}); inspect {}", dest.display())
        })?;
        return Err(save.context("Could not register collection; imported files rolled back"));
    }
    *cfg = next;
    report.completed = selected.values().map(|b| b.title.clone()).collect();
    if request.restore {
        let imported = library::scan(cfg);
        for (id, b) in selected {
            if b.adapter || !b.skills.iter().any(|s| s.installed.is_some()) {
                continue;
            }
            if imported.packages.iter().any(|p| p.id == id && p.recorded) {
                report
                    .notes
                    .push(format!("{} · existing device installation kept", b.title));
                continue;
            }
            progress(format!("Restoring installations for {}", b.title));
            let restored = imported
                .packages
                .iter()
                .find(|p| p.id == id && p.collection.as_ref() == Some(dest))
                .context("Imported package is missing from the library")
                .and_then(|p| restore_package(cfg, p, b));
            match restored {
                Ok(()) => report
                    .notes
                    .push(format!("{} · installation selections restored", b.title)),
                Err(e) => report
                    .failed
                    .push(format!("{} · restoring installations: {e:#}", b.title)),
            }
        }
    }
    Ok(report)
}
