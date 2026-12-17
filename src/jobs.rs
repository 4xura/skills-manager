use anyhow::{Context, Result, bail, ensure};
use eframe::egui;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use crate::git::{self, Status};
use crate::install::{self, Action};
use crate::library::{self, InstallStatus, Library, Package};
use crate::locations::LocationChange;
use crate::providers::Agent;
use crate::settings::Settings;

pub type Selection = Vec<(Package, Option<BTreeSet<String>>)>;
pub struct UpdateItem {
    pub package: Package,
    pub review: Result<git::CheckoutReview, String>,
    pub restore: bool,
}
impl UpdateItem {
    pub fn ready(&self) -> bool {
        self.review
            .as_ref()
            .is_ok_and(|r| r.changes.is_empty() || self.restore && r.missing_only)
    }
}
pub enum Task {
    InspectZip(PathBuf),
    ExportZip(crate::transfer::Export),
    ImportZip(Box<crate::transfer::Import>),
    Scan,
    Save(Box<Settings>),
    AddLocal(PathBuf),
    AddGit(String),
    Locations(Vec<LocationChange>),
    Sync(Box<Package>, BTreeSet<String>),
    ReaderPermission {
        owner: String,
        name: String,
        reader: Agent,
        allow: bool,
    },
    Uninstall(Selection),
    ReviewUpdates(Vec<Package>),
    Update(Vec<UpdateItem>, bool),
}
impl Task {
    pub fn save(cfg: Settings) -> Self {
        Self::Save(Box::new(cfg))
    }
}
pub enum Event {
    UpdatePreview(Vec<UpdateItem>),
    ZipPreview(crate::transfer::Preview),
    TransferReport(crate::transfer::Report),
    Library(Library),
    Settings(Box<Settings>),
    Reveal(PathBuf),
    Check(String, Status),
    Progress(String),
    Log(String),
    Finished(Result<String, String>),
}

pub struct CheckRun {
    pub rx: Receiver<(git::GitSource, Status)>,
    pub total: usize,
    pub done: usize,
    pub failed: usize,
    cancel: Arc<AtomicBool>,
}
impl Drop for CheckRun {
    fn drop(&mut self) {
        self.cancel();
    }
}
impl CheckRun {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Release);
    }
}
pub fn check_sources(ctx: &egui::Context, packages: &[Package]) -> CheckRun {
    let repos: Vec<_> = packages
        .iter()
        .filter(|p| !p.duplicate)
        .filter_map(|p| p.git.clone())
        .map(|g| (g.root.clone(), g))
        .collect::<BTreeMap<_, _>>()
        .into_values()
        .collect();
    let total = repos.len();
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let (tx, rx) = mpsc::channel();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let cursor = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..total.min(4) {
                scope.spawn(|| {
                    while !flag.load(Ordering::Acquire) {
                        let Some(repo) = repos.get(cursor.fetch_add(1, Ordering::Relaxed)) else {
                            break;
                        };
                        let state = git::check_source(repo, git::Operation::Check, Some(&flag))
                            .unwrap_or_else(|e| Status::Failed(format!("{e:#}")));
                        if flag.load(Ordering::Acquire) || tx.send((repo.clone(), state)).is_err() {
                            break;
                        }
                        ctx.request_repaint();
                    }
                });
            }
        });
        drop(tx);
        ctx.request_repaint();
    });
    CheckRun {
        rx,
        total,
        done: 0,
        failed: 0,
        cancel,
    }
}
#[derive(Clone)]
struct Feed {
    tx: Sender<Event>,
    ctx: egui::Context,
}
impl Feed {
    fn send(&self, e: Event) {
        let _ = self.tx.send(e);
        self.ctx.request_repaint();
    }
}

pub fn start(ctx: &egui::Context, cfg: Settings, data: PathBuf, task: Task) -> Receiver<Event> {
    let (tx, rx) = mpsc::channel();
    let feed = Feed {
        tx,
        ctx: ctx.clone(),
    };
    std::thread::spawn(move || {
        let mut cfg = cfg;
        let rescan = match &task {
            Task::Scan | Task::InspectZip(_) | Task::ExportZip(_) | Task::ReviewUpdates(_) => false,
            Task::Save(new) => {
                new.collections != cfg.collections
                    || new.opencode_config != cfg.opencode_config
                    || new.roots != cfg.roots
                    || new.sources != cfg.sources
            }
            _ => true,
        };
        let result = run(&feed, &mut cfg, &data, task);
        if rescan {
            feed.send(Event::Library(library::scan(&cfg)));
        }
        feed.send(Event::Finished(result.map_err(|e| format!("{e:#}"))));
    });
    rx
}

fn run(feed: &Feed, cfg: &mut Settings, data: &std::path::Path, task: Task) -> Result<String> {
    match task {
        Task::InspectZip(file) => match crate::transfer::preview(&file) {
            Ok(preview) => {
                feed.send(Event::ZipPreview(preview));
                Ok("ZIP ready for review".into())
            }
            Err(e) => transfer_result(feed, "Import", &file, Err(e)),
        },
        Task::ExportZip(request) => {
            let result = crate::transfer::export(cfg, &request, |s| feed.send(Event::Progress(s)));
            transfer_result(feed, "Export", &request.file, result)
        }
        Task::ImportZip(request) => {
            let result =
                crate::transfer::import(cfg, data, &request, |s| feed.send(Event::Progress(s)));
            if result.as_ref().is_ok_and(|r| !r.completed.is_empty()) {
                feed.send(Event::Settings(Box::new(cfg.clone())));
            }
            let result = result.or_else(|e| {
                let mut r = crate::transfer::Report::new("Import", &request.destination);
                r.archive = Some(request.preview.file.clone());
                r.failed.push(format!("{e:#}"));
                Ok(r)
            });
            transfer_result(feed, "Import", &request.destination, result)
        }
        Task::Scan => {
            let lib = library::scan(cfg);
            let problems = lib.packages.iter().filter(|p| p.problem.is_some()).count();
            let warnings = lib.warnings.len();
            feed.send(Event::Library(lib));
            if problems + warnings > 0 {
                Ok(format!(
                    "Library refreshed · {} · see Activity",
                    crate::app::quantity(problems + warnings, "issue")
                ))
            } else {
                Ok("Library refreshed".into())
            }
        }
        Task::Save(mut new) => {
            new.roots = new.roots.resolved();
            if new.roots != cfg.roots {
                new.roots.validate()?;
            }
            if new.opencode_config != cfg.opencode_config {
                ensure!(
                    new.opencode_config.is_absolute() && !new.opencode_config.is_dir(),
                    "Choose an absolute OpenCode configuration file"
                );
            }
            new.normalize_collections();
            new.categories.validate()?;
            for path in new
                .collections
                .iter()
                .filter(|p| !cfg.collections.contains(p))
            {
                ensure!(
                    path.is_dir(),
                    "Collection folder does not exist: {}",
                    path.display()
                );
            }
            new.save(data)?;
            *cfg = *new;
            feed.send(Event::Settings(Box::new(cfg.clone())));
            Ok("Settings saved".into())
        }
        Task::AddLocal(_) | Task::AddGit(_) => {
            let path = match task {
                Task::AddLocal(p) => p,
                Task::AddGit(s) => {
                    let slug = git::slug(&s)?;
                    if let Some(existing) = library::scan(cfg).packages.into_iter().find(|p| {
                        !p.duplicate
                            && p.git
                                .as_ref()
                                .is_some_and(|g| g.slug.eq_ignore_ascii_case(&slug))
                    }) {
                        feed.send(Event::Reveal(existing.repo));
                        return Ok(format!("Using the existing checkout for {slug}"));
                    }
                    git::checkout(data, &slug)?
                }
                _ => unreachable!(),
            };
            let mut new = cfg.clone();
            library::add_local(&mut new, &path)?;
            new.save(data)?;
            *cfg = new;
            feed.send(Event::Settings(Box::new(cfg.clone())));
            Ok(format!("Added {}", path.display()))
        }
        Task::Sync(package, names) => install::sync_selection(cfg, &package, &names),
        Task::ReaderPermission {
            owner,
            name,
            reader,
            allow,
        } => install::set_reader_access(cfg, &owner, &name, reader, allow),
        Task::Locations(changes) => {
            let mut errors = Vec::new();
            let total = changes.len();
            for (index, change) in changes.into_iter().enumerate() {
                let p = &change.package;
                feed.send(Event::Progress(format!(
                    "Applying {}/{} · {}",
                    index + 1,
                    total,
                    p.id
                )));
                match install::set_location(
                    cfg,
                    p,
                    change.location,
                    change.enable,
                    &change.selected,
                ) {
                    Ok(log) => feed.send(Event::Log(format!("{} — {log}", p.id))),
                    Err(e) => {
                        let message = format!("{} — {e:#}", p.id);
                        feed.send(Event::Log(message.clone()));
                        errors.push(message);
                    }
                }
            }
            if let Some(first) = errors.first() {
                bail!("{} package(s) need attention. {first}", errors.len());
            }
            Ok(format!(
                "Updated skill locations for {}",
                crate::app::quantity(total, "package")
            ))
        }
        Task::Uninstall(choices) => {
            let action = Action::Remove;
            let total = choices.len();
            let mut failures = Vec::new();
            for (index, (p, names)) in choices.iter().enumerate() {
                feed.send(Event::Progress(format!(
                    "{} {}/{} · {}",
                    action.label(),
                    index + 1,
                    total,
                    p.id
                )));
                match install::change(cfg, p, action, names.as_ref()) {
                    Ok(log) => feed.send(Event::Log(format!("{} — {log}", p.id))),
                    Err(e) => {
                        let msg = format!("{} — {e:#}", p.id);
                        feed.send(Event::Log(msg.clone()));
                        failures.push(msg);
                    }
                }
            }
            if let Some(first) = failures.first() {
                bail!("{} of {total} packages failed. {first}", failures.len());
            }
            Ok(format!(
                "{} completed for {total} {}",
                action.label(),
                if total == 1 { "package" } else { "packages" }
            ))
        }
        Task::ReviewUpdates(packages) => {
            let items = packages
                .into_iter()
                .map(|package| {
                    let review = package
                        .git
                        .as_ref()
                        .context("Missing GitHub source")
                        .and_then(git::CheckoutReview::read)
                        .map_err(|e| format!("{e:#}"));
                    UpdateItem {
                        package,
                        review,
                        restore: false,
                    }
                })
                .collect();
            feed.send(Event::UpdatePreview(items));
            Ok("Source update ready for review".into())
        }
        Task::Update(items, sync) => {
            let mut failures = Vec::new();
            for item in &items {
                let p = &item.package;
                feed.send(Event::Progress(format!("Updating {}", p.id)));
                let update = || -> Result<()> {
                    let source = p.git.as_ref().context("Missing GitHub source")?;
                    ensure!(item.ready(), "Review local changes before updating");
                    let restore = item.review.as_ref().ok().filter(|_| item.restore);
                    git::check_source(source, git::Operation::Update { restore }, None)?;
                    feed.send(Event::Check(p.id.clone(), Status::Current));
                    feed.send(Event::Log(format!("{} — source is up to date", p.id)));
                    let lib = library::scan(cfg);
                    let fresh = lib.packages.iter().find(|x| x.id == p.id).context(
                        "Source is current, but its package is missing from the catalog",
                    )?;
                    if let Some(reason) = &fresh.problem {
                        bail!("Source is current, but its skills could not be loaded. {reason}");
                    }
                    if sync && p.removable() {
                        if let Some(error) = &lib.agent_error {
                            bail!("{error}");
                        }
                        let log = sync_installed(cfg, p, fresh)
                            .context("Source is current; installation sync failed")?;
                        feed.send(Event::Log(format!("{} — {log}", p.id)));
                    }
                    Ok(())
                };
                if let Err(e) = update() {
                    let msg = format!("{} — {e:#}", p.id);
                    feed.send(Event::Log(msg.clone()));
                    failures.push(msg);
                }
            }
            if let Some(first) = failures.first() {
                bail!("{} update(s) need attention. {first}", failures.len());
            }
            Ok(format!("Updated {} source(s)", items.len()))
        }
    }
}

fn transfer_result(
    feed: &Feed,
    op: &str,
    path: &std::path::Path,
    result: Result<crate::transfer::Report>,
) -> Result<String> {
    let report = result.unwrap_or_else(|e| {
        let mut r = crate::transfer::Report::new(op, path);
        r.failed.push(format!("{e:#}"));
        r
    });
    let summary = report.summary();
    let failed = !report.failed.is_empty();
    feed.send(Event::Log(report.lines().join("\n")));
    feed.send(Event::TransferReport(report));
    if failed {
        bail!("{summary}");
    }
    Ok(summary)
}

// A checkout update refreshes inactive shared copies too. Retiring an upstream
// skill is a storage operation, separate from changing agent access.
pub(crate) fn sync_installed(cfg: &Settings, before: &Package, fresh: &Package) -> Result<String> {
    if let Some(reason) = &fresh.problem {
        bail!("{reason}");
    }
    let declared: BTreeSet<_> = fresh.skills.iter().map(|s| s.name.clone()).collect();
    let retained: BTreeSet<_> = before.installed.intersection(&declared).cloned().collect();
    let retired: BTreeSet<_> = before.installed.difference(&declared).cloned().collect();
    let full = !before.skills.is_empty()
        && before
            .skills
            .iter()
            .all(|s| before.installed.contains(&s.name));
    ensure!(
        full || !retained.is_empty(),
        "Previously installed skills have been removed upstream; review this package in the library"
    );
    let mut active = BTreeMap::new();
    let mut shared = BTreeSet::new();
    for name in &retained {
        let targets = fresh.coverage.get(name).copied().unwrap_or_default();
        if targets.any() {
            active.insert(name.clone(), targets);
        } else if fresh
            .locations
            .get(name)
            .is_some_and(|s| s.shared == crate::locations::Entry::Managed)
        {
            shared.insert(name.clone());
        }
    }
    if full
        && let Some(defaults) = before
            .coverage
            .values()
            .next()
            .copied()
            .filter(|t| t.any() && before.coverage.values().all(|v| v == t))
    {
        for n in declared.difference(&before.installed) {
            // An upstream addition can have the same name as another source's
            // existing installation. Keep that installation with its owner.
            if fresh.skill_status(n) == InstallStatus::Available {
                active.insert(n.clone(), defaults);
            }
        }
    }
    ensure!(
        !shared.is_empty() || !active.is_empty(),
        "No installed skills to sync"
    );
    let mut log = Vec::new();
    if !shared.is_empty() {
        let mut copy_only = cfg.clone();
        copy_only.client = crate::settings::Client::OpenCode;
        log.push(install::change(
            &copy_only,
            fresh,
            Action::Install,
            Some(&shared),
        )?);
    }
    if !active.is_empty() {
        log.push(install::set_targets(cfg, fresh, &active, true)?);
    }
    if !retired.is_empty() {
        log.push(install::change(cfg, fresh, Action::Remove, Some(&retired))?);
    }
    Ok(log.join("\n"))
}
