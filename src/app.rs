use eframe::egui::{self, *};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError};

use crate::git::Status;
use crate::install::Action;
use crate::jobs::{self, Event, Selection, Task};
use crate::library::{InstallStatus, Library, Package};
use crate::locations::{Location, LocationChange};
use crate::providers::Agent;
use crate::settings::Settings;
use crate::style::column_cell;
use crate::style::{self, Icon, Theme};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Library,
    Installed,
    Updates,
    Sources,
    Settings,
    Categories,
    Activity,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UpdateFilter {
    Behind,
    Current,
    Ahead,
    Diverged,
    Failed,
    Unchecked,
}

impl UpdateFilter {
    fn from_check(check: Option<&Status>) -> Self {
        match check {
            Some(Status::Behind(_)) => Self::Behind,
            Some(Status::Current) => Self::Current,
            Some(Status::Ahead(_)) => Self::Ahead,
            Some(Status::Diverged) => Self::Diverged,
            Some(Status::Failed(_)) => Self::Failed,
            None => Self::Unchecked,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Behind => "Update available",
            Self::Current => "Up to date",
            Self::Ahead => "Ahead",
            Self::Diverged => "Branches diverged",
            Self::Failed => "Check failed",
            Self::Unchecked => "Unchecked",
        }
    }
}

fn status_menu<T: Copy + PartialEq>(
    ui: &mut Ui,
    selected: &mut Option<T>,
    choices: impl IntoIterator<Item = T>,
    label: impl Fn(T) -> &'static str,
) {
    ComboBox::from_id_salt("package-status")
        .width(164.)
        .height(360.)
        .truncate()
        .selected_text(selected.map_or("All statuses", &label))
        .show_ui(ui, |ui| {
            ui.selectable_value(selected, None, "All statuses");
            for item in choices {
                ui.selectable_value(selected, Some(item), label(item));
            }
        });
}
impl Page {
    fn title(self) -> &'static str {
        match self {
            Self::Library => "Skill library",
            Self::Installed => "Installed",
            Self::Updates => "Updates",
            Self::Sources => "Sources",
            Self::Settings => "Settings",
            Self::Categories => "Categories",
            Self::Activity => "Activity",
        }
    }
}
pub enum Dialog {
    Transfer(Box<crate::transfer_ui::TransferDialog>),
    Add,
    Collection(String),
    Assign(Selection),
    Locations(Vec<LocationChange>),
    Detail,
    Remove(Selection),
    Update(Vec<jobs::UpdateItem>, bool),
}
pub(crate) fn refresh_selection(selected: &mut BTreeSet<String>, old: &Package, fresh: &Package) {
    let all = !old.skills.is_empty() && old.skills.iter().all(|s| selected.contains(&s.name));
    let current: BTreeSet<_> = fresh.skills.iter().map(|s| s.name.clone()).collect();
    if all {
        *selected = current;
    } else {
        selected.retain(|name| current.contains(name));
    }
}

pub struct App {
    pub cfg: Settings,
    pub data: PathBuf,
    pub draft: Settings,
    pub lib: Library,
    pub theme: Theme,
    pub page: Page,
    pub dialog: Option<Dialog>,
    pub busy: bool,
    pub status: String,
    pub error: bool,
    pub checks: BTreeMap<String, Status>,
    pub log: Vec<String>,
    pub selected: BTreeSet<String>,
    pub focus: String,
    pub scope: BTreeSet<String>,
    scope_filter: String,
    skill_status: Option<InstallStatus>,
    pub rule_filter: String,
    pub rule_reader: Agent,
    pub add_git: bool,
    pub add_value: String,
    pub repo_value: String,
    pub check_run: Option<jobs::CheckRun>,
    pub filter: String,
    pub category: String,
    pub kind: usize,
    install_filter: Option<InstallStatus>,
    update_filter: Option<UpdateFilter>,
    rx: Option<Receiver<Event>>,
    search_focus: bool,
    close_after_job: bool,
    reveal_source: Option<PathBuf>,
    logo: TextureHandle,
}

pub fn title(p: &Package) -> String {
    if let Some(name) = &p.recipe.archive_title {
        return name.clone();
    }
    if p.catalog.is_none() && !p.repo.as_os_str().is_empty() {
        p.repo
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| p.id.clone())
    } else {
        p.id.clone()
    }
}

impl App {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        cfg: Settings,
        data: PathBuf,
        rgba: &IconData,
    ) -> Self {
        let ctx = &cc.egui_ctx;
        style::fonts(ctx);
        let theme = Theme::new(cfg.light);
        theme.apply(ctx);
        let logo = ctx.load_texture(
            "brand",
            ColorImage::from_rgba_unmultiplied(
                [rgba.width as usize, rgba.height as usize],
                &rgba.rgba,
            ),
            TextureOptions::LINEAR,
        );
        let mut app = Self {
            draft: cfg.clone(),
            cfg,
            data,
            lib: Library::default(),
            theme,
            page: Page::Library,
            dialog: None,
            busy: false,
            status: String::new(),
            error: false,
            checks: BTreeMap::new(),
            log: vec![],
            selected: BTreeSet::new(),
            focus: String::new(),
            scope: BTreeSet::new(),
            scope_filter: String::new(),
            skill_status: None,
            rule_filter: String::new(),
            rule_reader: Agent::Codex,
            add_git: false,
            add_value: String::new(),
            repo_value: String::new(),
            check_run: None,
            filter: String::new(),
            category: String::new(),
            kind: 0,
            install_filter: None,
            update_filter: None,
            rx: None,
            search_focus: false,
            close_after_job: false,
            reveal_source: None,
            logo,
        };
        app.start(ctx, "Reading skill catalogs", Task::Scan);
        app
    }

    pub fn start(&mut self, ctx: &Context, label: &str, job: Task) {
        if self.busy {
            return;
        }
        if matches!(job, Task::Update(..)) {
            self.check_run = None;
        }
        self.rx = Some(jobs::start(ctx, self.cfg.clone(), self.data.clone(), job));
        self.busy = true;
        self.error = false;
        self.status = label.into();
    }
    fn events(&mut self) {
        if let Some(run) = &mut self.check_run {
            loop {
                match run.rx.try_recv() {
                    Ok((source, status)) => {
                        run.done += 1;
                        if let Status::Failed(e) = &status {
                            run.failed += 1;
                            self.log.push(format!("{} — {e}", source.slug));
                        }
                        for p in self.lib.packages.iter().filter(|p| {
                            p.git
                                .as_ref()
                                .is_some_and(|g| g.root == source.root && g.slug == source.slug)
                        }) {
                            self.checks.insert(p.id.clone(), status.clone());
                        }
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        let result = format!(
                            "Checked {} GitHub sources · {} updates · {} errors",
                            run.done,
                            self.checks
                                .values()
                                .filter(|s| matches!(s, Status::Behind(_)))
                                .count(),
                            run.failed
                        );
                        if !self.busy {
                            self.status = result.clone();
                            self.error = run.failed != 0;
                        }
                        self.log.push(result);
                        self.check_run = None;
                        break;
                    }
                }
            }
        }
        while let Some(rx) = &self.rx {
            match rx.try_recv() {
                Ok(Event::Library(lib)) => {
                    self.checks.retain(|id, _| {
                        let path = |lib: &Library| {
                            lib.packages
                                .iter()
                                .find(|p| &p.id == id)
                                .and_then(|p| p.git.as_ref().map(|g| g.root.clone()))
                        };
                        path(&lib) == path(&self.lib)
                    });
                    if let Some(previous) = self.lib.packages.iter().find(|p| p.id == self.focus)
                        && let Some(fresh) = lib.packages.iter().find(|p| p.id == self.focus)
                    {
                        refresh_selection(&mut self.scope, previous, fresh);
                        if fresh.skills.len() <= 10 {
                            self.scope_filter.clear();
                        }
                        if fresh.skills.len() <= 1 || fresh.other_profile {
                            self.skill_status = None;
                        }
                    }
                    self.lib = lib;
                    if let Some(path) = self.reveal_source.take()
                        && let Some(p) = self.lib.packages.iter().find(|p| p.repo == path)
                    {
                        let (id, name) = (p.id.clone(), title(p));
                        self.open_page(Page::Library);
                        self.filter = name;
                        self.set_focus(&id);
                    }
                    self.selected
                        .retain(|id| self.lib.packages.iter().any(|p| &p.id == id));
                    self.checks.retain(|id, _| {
                        self.lib
                            .packages
                            .iter()
                            .any(|p| &p.id == id && p.git.is_some())
                    });
                    if !self.lib.packages.iter().any(|p| p.id == self.focus) {
                        let id = self
                            .lib
                            .packages
                            .first()
                            .map(|p| p.id.clone())
                            .unwrap_or_default();
                        self.set_focus(&id);
                    }
                }
                Ok(Event::Settings(settings)) => {
                    self.reveal_source = settings
                        .sources
                        .iter()
                        .find(|s| !self.cfg.sources.contains(s))
                        .map(|s| s.path.clone());
                    self.cfg = *settings;
                    self.draft = self.cfg.clone();
                }
                Ok(Event::Reveal(path)) => {
                    self.reveal_source = Some(path);
                }
                Ok(Event::ZipPreview(preview)) => {
                    self.dialog = Some(Dialog::Transfer(Box::new(
                        crate::transfer_ui::TransferDialog::import(preview, &self.data),
                    )));
                }
                Ok(Event::UpdatePreview(items)) => self.dialog = Some(Dialog::Update(items, true)),
                Ok(Event::TransferReport(report)) => {
                    self.dialog = Some(Dialog::Transfer(Box::new(
                        crate::transfer_ui::TransferDialog::Result(report),
                    )));
                }
                Ok(Event::Check(id, s)) => {
                    self.checks.insert(id, s);
                }
                Ok(Event::Log(s)) => self.log.push(s),
                Ok(Event::Progress(s)) => self.status = s,
                Ok(Event::Finished(result)) => {
                    self.busy = false;
                    self.rx = None;
                    self.error = result.is_err();
                    self.status = result.unwrap_or_else(|e| e);
                    self.log.push(self.status.clone());
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.busy = false;
                    self.rx = None;
                    self.error = true;
                    self.status =
                        "The background operation stopped. Refresh to read its current state."
                            .into();
                }
            }
        }
    }
    fn set_focus(&mut self, id: &str) {
        if self.focus == id {
            return;
        }
        self.focus = id.into();
        self.scope_filter.clear();
        self.skill_status = None;
        self.scope = self
            .lib
            .packages
            .iter()
            .find(|p| p.id == id)
            .map(|p| p.skills.iter().map(|s| s.name.clone()).collect())
            .unwrap_or_default();
    }
    fn clear_filters(&mut self) {
        self.filter.clear();
        self.category.clear();
        self.kind = 0;
        self.install_filter = None;
        self.update_filter = None;
    }
    pub fn open_page(&mut self, page: Page) {
        self.page = page;
        self.selected.clear();
        self.clear_filters();
        if matches!(page, Page::Settings | Page::Categories) {
            self.draft = self.cfg.clone();
            if page == Page::Categories {
                self.draft.categories.items = self.cfg.categories.list(&self.lib);
            }
        }
    }
    fn filtered(&self) -> Vec<usize> {
        let q = self.filter.trim().to_lowercase();
        let mut rows: Vec<_> = self
            .lib
            .packages
            .iter()
            .enumerate()
            .filter(|(_, p)| {
                (self.page != Page::Installed || p.has_installation())
                    && (self.page != Page::Updates || p.git.is_some())
                    && self
                        .install_filter
                        .is_none_or(|filter| p.install_status() == filter)
                    && self.update_filter.is_none_or(|filter| {
                        UpdateFilter::from_check(self.checks.get(&p.id)) == filter
                    })
                    && (self.category.is_empty()
                        || self.cfg.categories.package(p) == self.category
                        || p.skills
                            .iter()
                            .any(|s| self.cfg.categories.skill(p, &s.name) == self.category))
                    && (self.kind == 0 || (self.kind == 1) == p.git.is_some())
                    && (q.is_empty()
                        || p.id.contains(&q)
                        || title(p).to_lowercase().contains(&q)
                        || self
                            .cfg
                            .categories
                            .definition(self.cfg.categories.package(p))
                            .name
                            .to_lowercase()
                            .contains(&q)
                        || p.git
                            .as_ref()
                            .is_some_and(|g| g.slug.to_lowercase().contains(&q))
                        || p.skills.iter().any(|s| s.name.contains(&q)))
            })
            .map(|(i, _)| i)
            .collect();
        if self.page == Page::Updates {
            rows.sort_by_key(|i| {
                !matches!(
                    self.checks.get(&self.lib.packages[*i].id),
                    Some(Status::Behind(_))
                )
            });
        }
        rows
    }
    fn sidebar(&mut self, ctx: &Context, compact: bool) {
        let t = self.theme;
        SidePanel::left("navigation")
            .exact_width(if compact { 60. } else { 190. })
            .resizable(false)
            .frame(
                Frame::new()
                    .fill(t.rail)
                    .inner_margin(Margin::symmetric(10, 16))
                    .stroke(Stroke::new(1.0_f32, t.line)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.add_space(1.);
                    ui.image((self.logo.id(), Vec2::splat(33.)));
                    if !compact {
                        ui.label(RichText::new("Skills Manager").size(17.).strong());
                    }
                });
                ui.add_space(29.);
                if !compact {
                    t.caption(ui, "WORKSPACE");
                    ui.add_space(3.);
                }
                let installed = self
                    .lib
                    .packages
                    .iter()
                    .filter(|p| p.has_installation())
                    .count();
                let updates = self
                    .checks
                    .values()
                    .filter(|s| matches!(s, Status::Behind(_)))
                    .count();
                for (p, icon, count) in [
                    (Page::Library, Icon::Library, Some(self.lib.packages.len())),
                    (Page::Installed, Icon::Installed, Some(installed)),
                    (Page::Updates, Icon::Updates, Some(updates)),
                    (Page::Sources, Icon::Folder, None),
                ] {
                    if style::nav(ui, t, icon, p.title(), self.page == p, compact, count).clicked()
                    {
                        self.open_page(p);
                    }
                }
                ui.add_space(12.);
                ui.separator();
                ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(19.), Sense::hover());
                        style::icon(ui.painter(), r, Icon::Screen, t.muted);
                        if !compact {
                            t.sub(ui, host());
                        }
                    });
                    ui.add_space(5.);
                    ui.separator();
                    ui.add_space(3.);
                    if style::nav(
                        ui,
                        t,
                        Icon::Settings,
                        "Settings",
                        self.page == Page::Settings,
                        compact,
                        None,
                    )
                    .clicked()
                    {
                        self.open_page(Page::Settings);
                    }
                    if style::nav(
                        ui,
                        t,
                        Icon::History,
                        "Activity",
                        self.page == Page::Activity,
                        compact,
                        None,
                    )
                    .clicked()
                    {
                        self.open_page(Page::Activity);
                    }
                    if compact
                        && style::nav(
                            ui,
                            t,
                            Icon::Layers,
                            "Categories",
                            self.page == Page::Categories,
                            true,
                            None,
                        )
                        .clicked()
                    {
                        self.open_page(Page::Categories);
                    }
                    if !compact {
                        ui.with_layout(Layout::top_down(Align::Min), |ui| {
                            ui.add_space(8.);
                            ui.horizontal(|ui| {
                                t.caption(ui, "CATEGORIES");
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui
                                        .link("Edit")
                                        .on_hover_text("Manage categories and colors")
                                        .clicked()
                                    {
                                        self.open_page(Page::Categories);
                                    }
                                });
                            });
                            ui.add_space(4.);
                            ScrollArea::vertical().id_salt("categories").show(ui, |ui| {
                                for definition in self.cfg.categories.list(&self.lib) {
                                    let cat = definition.id;
                                    let (r, res) = ui.allocate_exact_size(
                                        vec2(ui.available_width(), 25.),
                                        Sense::click(),
                                    );
                                    res.widget_info(|| {
                                        WidgetInfo::selected(
                                            WidgetType::Button,
                                            true,
                                            self.category == cat,
                                            &definition.name,
                                        )
                                    });
                                    if self.category == cat || res.hovered() || res.has_focus() {
                                        ui.painter().rect_filled(r, 4., t.inset);
                                    }
                                    ui.painter().circle_filled(
                                        pos2(r.left() + 16., r.center().y),
                                        3.3,
                                        Color32::from_rgb(
                                            definition.color[0],
                                            definition.color[1],
                                            definition.color[2],
                                        ),
                                    );
                                    ui.painter().with_clip_rect(r).text(
                                        pos2(r.left() + 30., r.center().y),
                                        Align2::LEFT_CENTER,
                                        &definition.name,
                                        FontId::proportional(13.),
                                        t.muted,
                                    );
                                    if res
                                        .on_hover_text(&definition.name)
                                        .on_hover_cursor(CursorIcon::PointingHand)
                                        .clicked()
                                    {
                                        let off = self.category == cat;
                                        if !matches!(
                                            self.page,
                                            Page::Library | Page::Installed | Page::Updates
                                        ) {
                                            self.open_page(Page::Library);
                                        }
                                        self.category.clear();
                                        if !off {
                                            self.category = cat;
                                        }
                                    }
                                }
                            });
                        });
                    }
                });
            });
    }
    fn check_updates(&mut self, ctx: &Context) {
        self.check_run = Some(jobs::check_sources(ctx, &self.lib.packages));
    }
    fn heading(&mut self, ui: &mut Ui) {
        let t = self.theme;
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.heading(RichText::new(self.page.title()).size(29.).strong());
                let text = match self.page {
                    Page::Library => format!(
                        "{} in your workspace",
                        quantity(self.lib.packages.len(), "package")
                    ),
                    Page::Installed => format!(
                        "{} in this profile",
                        quantity(
                            self.lib
                                .packages
                                .iter()
                                .filter(|p| p.has_installation())
                                .count(),
                            "package"
                        )
                    ),
                    Page::Updates => format!(
                        "{} in your library",
                        quantity(
                            self.lib
                                .packages
                                .iter()
                                .filter(|p| !p.duplicate)
                                .filter_map(|p| p.git.as_ref().map(|g| &g.root))
                                .collect::<BTreeSet<_>>()
                                .len(),
                            "GitHub source"
                        )
                    ),
                    Page::Sources => "Collections and registered skill folders".into(),
                    Page::Settings => "Appearance and installation profile".into(),
                    Page::Categories => "Names, colors, and sidebar order".into(),
                    Page::Activity => "Operations in this session".into(),
                };
                t.sub(ui, text);
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_enabled_ui(!self.busy, |ui| {
                    if matches!(self.page, Page::Library | Page::Sources)
                        && t.primary(ui, "+  Add source").clicked()
                    {
                        self.dialog = Some(Dialog::Add);
                    }
                    if matches!(self.page, Page::Library | Page::Sources | Page::Installed) {
                        style::transfer_menu(ui, |ui| {
                            if ui.button("Import ZIP…").clicked() {
                                ui.close();
                                self.open_zip();
                            }
                            if ui
                                .add_enabled(
                                    !self.lib.packages.is_empty(),
                                    Button::new("Export ZIP…"),
                                )
                                .clicked()
                            {
                                ui.close();
                                self.export_zip();
                            }
                        });
                    }
                    if matches!(self.page, Page::Updates | Page::Library)
                        && let Some(run) = &self.check_run
                    {
                        if ui.button("Cancel check").clicked() {
                            self.check_run = None;
                            self.log.push("Update check canceled".into());
                            self.status = "Update check canceled".into();
                            self.error = false;
                        } else {
                            ui.label(format!("Checking {}/{}", run.done, run.total));
                            ui.add(Spinner::new().size(15.));
                        }
                    } else if matches!(self.page, Page::Updates | Page::Library)
                        && ui
                            .add_enabled(
                                self.lib.packages.iter().any(|p| p.git.is_some()),
                                Button::new("Check updates"),
                            )
                            .clicked()
                    {
                        self.check_updates(ui.ctx());
                    }
                    if self.page == Page::Sources && ui.button("Refresh").clicked() {
                        self.start(ui.ctx(), "Reading skill catalogs", Task::Scan);
                    }
                });
            });
        });
    }
    fn package_search(&mut self, ui: &mut Ui, width: f32) {
        let t = self.theme;
        Frame::new()
            .fill(t.inset)
            .stroke(Stroke::new(1.0_f32, t.line))
            .corner_radius(6)
            .inner_margin(Margin::symmetric(9, 0))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(16.), Sense::hover());
                    style::icon(ui.painter(), r, Icon::Search, t.muted);
                    let edit = ui.add(
                        crate::style::text_field(&mut self.filter)
                            .desired_width((width - 48.).max(45.))
                            .margin(Margin::ZERO)
                            .frame(false)
                            .hint_text("Search packages or skills")
                            .id_salt("search"),
                    );
                    if self.search_focus {
                        edit.request_focus();
                        self.search_focus = false;
                    }
                });
            });
    }
    fn filters(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let compact_categories = ui.ctx().content_rect().width() < 1050.;
        let available = ui.available_width();
        let menu_width = 172.
            + if self.page != Page::Updates { 132. } else { 0. }
            + if compact_categories { 144. } else { 0. };
        let stacked = available - menu_width < 225.;
        if stacked {
            self.package_search(ui, available);
        }
        ui.horizontal(|ui| {
            if !stacked {
                self.package_search(ui, available - menu_width);
            }
            if compact_categories {
                let text = if self.category.is_empty() {
                    "Categories".into()
                } else {
                    self.cfg.categories.definition(&self.category).name
                };
                ComboBox::from_id_salt("category-filter")
                    .width(136.)
                    .truncate()
                    .selected_text(text)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.category, String::new(), "All categories");
                        for c in self.cfg.categories.list(&self.lib) {
                            ui.selectable_value(&mut self.category, c.id, c.name);
                        }
                    });
            }
            if self.page != Page::Updates {
                ComboBox::from_id_salt("source-kind")
                    .width(124.)
                    .selected_text(["All sources", "GitHub", "Local"][self.kind])
                    .show_ui(ui, |ui| {
                        for (i, name) in ["All sources", "GitHub", "Local"].iter().enumerate() {
                            ui.selectable_value(&mut self.kind, i, *name);
                        }
                    });
                status_menu(
                    ui,
                    &mut self.install_filter,
                    InstallStatus::ALL.into_iter().filter(|status| {
                        self.page != Page::Installed || *status != InstallStatus::Available
                    }),
                    InstallStatus::label,
                );
            } else {
                status_menu(
                    ui,
                    &mut self.update_filter,
                    [
                        UpdateFilter::Behind,
                        UpdateFilter::Current,
                        UpdateFilter::Ahead,
                        UpdateFilter::Diverged,
                        UpdateFilter::Failed,
                        UpdateFilter::Unchecked,
                    ],
                    UpdateFilter::label,
                );
            }
        });
        if !self.category.is_empty()
            && style::category_pill(ui, t, &self.cfg.categories.definition(&self.category), true)
                .on_hover_text("Clear category filter")
                .clicked()
        {
            self.category.clear();
        }
    }
    fn table(&mut self, ui: &mut Ui, rows: &[usize], inline: bool) {
        let t = self.theme;
        self.filters(ui);
        ui.add_space(7.);
        const LOCATION_WIDTH: f32 = 88.;
        let show_locations = self.page != Page::Updates;
        let (header, _) = ui.allocate_exact_size(
            vec2(ui.available_width(), if show_locations { 45. } else { 31. }),
            Sense::hover(),
        );
        let mut all = !rows.is_empty()
            && rows
                .iter()
                .all(|i| self.selected.contains(&self.lib.packages[*i].id));
        let check = ui
            .place(
                Rect::from_center_size(
                    pos2(header.left() + 16., header.center().y),
                    vec2(23., style::CONTROL_HEIGHT),
                ),
                Checkbox::without_text(&mut all),
            )
            .on_hover_text("Select all visible packages");
        check.widget_info(|| {
            WidgetInfo::selected(
                WidgetType::Checkbox,
                true,
                all,
                "Select all visible packages",
            )
        });
        if check.changed() {
            for &i in rows {
                let id = self.lib.packages[i].id.clone();
                if all {
                    self.selected.insert(id);
                } else {
                    self.selected.remove(&id);
                }
            }
        }
        ui.painter().text(
            header.left_center() + vec2(38., 0.),
            Align2::LEFT_CENTER,
            if show_locations {
                "PACKAGES"
            } else {
                "GITHUB SOURCES"
            },
            FontId::proportional(11.5),
            t.muted,
        );
        if show_locations {
            let width = Location::ALL.len() as f32 * LOCATION_WIDTH;
            let center_x = header.right() - width / 2.;
            ui.painter().text(
                pos2(center_x, header.top() + 10.),
                Align2::CENTER_CENTER,
                "Skill locations",
                FontId::proportional(13.),
                t.ink,
            );
            let labels = Rect::from_min_max(pos2(header.left(), header.top() + 21.), header.max);
            for (i, location) in Location::ALL.into_iter().enumerate() {
                let r = column_cell(labels, LOCATION_WIDTH, i, Location::ALL.len());
                ui.painter().text(
                    r.center(),
                    Align2::CENTER_CENTER,
                    location.label(),
                    FontId::proportional(12.),
                    t.muted,
                );
                let response = ui.interact(
                    r,
                    ui.id().with(("location-heading", i)),
                    Sense::focusable_noninteractive(),
                );
                response.widget_info(|| {
                    WidgetInfo::labeled(
                        WidgetType::Label,
                        true,
                        format!("{} · {}", location.label(), location.help()),
                    )
                });
                response.on_hover_text(location.help());
            }
        } else {
            ui.painter().text(
                header.right_center(),
                Align2::RIGHT_CENTER,
                format!("{} shown", rows.len()),
                FontId::proportional(13.),
                t.muted,
            );
        }
        ui.separator();
        if rows.is_empty() {
            ui.add_space(28.);
            ui.vertical_centered(|ui| {
                if self.busy {
                    ui.spinner();
                    t.sub(ui, "Reading library…");
                } else {
                    ui.heading(if self.lib.packages.is_empty() {
                        "Your library is empty"
                    } else {
                        "No matching packages"
                    });
                    if self.lib.packages.is_empty() {
                        t.sub(
                            ui,
                            "Add a collection in Sources or register a skill folder.",
                        );
                        if ui.button("Add source").clicked() {
                            self.dialog = Some(Dialog::Add);
                        }
                    } else if (!self.filter.is_empty()
                        || !self.category.is_empty()
                        || self.kind != 0
                        || self.install_filter.is_some()
                        || self.update_filter.is_some())
                        && ui.button("Clear filters").clicked()
                    {
                        self.clear_filters();
                    }
                }
            });
            return;
        }
        let bulk = !self.selected.is_empty();
        let height = ui.available_height() - if bulk { 62. } else { 0. };
        ScrollArea::vertical().id_salt(("packages", self.page as usize)).max_height(height.max(80.)).auto_shrink([false, false]).show_rows(ui, 47., rows.len(), |ui, range| {
            for row in range {
                let p = &self.lib.packages[rows[row]];
                let id = p.id.clone();
                let name = title(p);
                let active = self.focus == id;
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 47.), Sense::hover());
                let right_edge = r.right()
                    - if show_locations {
                        LOCATION_WIDTH * Location::ALL.len() as f32
                    } else {
                        0.
                    };
                let target = Rect::from_min_max(r.min + vec2(32., 0.), pos2(right_edge, r.bottom()));
                let res = ui.interact(target, ui.id().with(("package", &id)), Sense::click());
                res.widget_info(|| WidgetInfo::selected(WidgetType::Button, true, active, &name));
                if active || res.hovered() || res.has_focus() {
                    ui.painter().rect_filled(
                        r,
                        6.,
                        if active {
                            t.selected
                        } else {
                            t.inset
                        },
                    );
                }
                if active {
                    ui.painter().rect_filled(Rect::from_min_size(r.min + vec2(0., 9.), vec2(2.5, 29.)), 2., t.accent);
                }
                if res.has_focus() {
                    ui.painter().rect_stroke(target, 6., Stroke::new(1.0_f32, t.accent), StrokeKind::Inside);
                }
                let mut checked = self.selected.contains(&id);
                let check_rect = Rect::from_center_size(pos2(r.left() + 16., r.center().y), vec2(22., style::CONTROL_HEIGHT));
                if ui.place(check_rect, Checkbox::without_text(&mut checked)).on_hover_text(format!("Select {name}")).changed() {
                    if checked {
                        self.selected.insert(id.clone());
                    } else {
                        self.selected.remove(&id);
                    }
                }
                let cat = self.cfg.categories.definition(self.cfg.categories.package(p));
                let [red, green, blue] = cat.color;
                let c = Color32::from_rgb(red, green, blue);
                let tile = Rect::from_min_size(pos2(r.left() + 36., r.center().y - 15.), Vec2::splat(30.));
                ui.painter().rect_filled(tile, 7., t.panel.lerp_to_gamma(c, 0.12));
                style::icon(ui.painter(), tile.shrink(7.), Icon::Layers, c);
                let x = tile.right() + 10.;
                let update = self.checks.get(&id);
                let state = if self.page == Page::Updates {
                    update.map(Status::label).unwrap_or_else(|| "Unchecked".into())
                } else {
                    p.state().into()
                };
                let state_color = match state.as_str() {
                    "Installed" | "Up to date" => t.good,
                    "Available" | "Unchecked" => t.muted,
                    "Needs attention" | "Check failed" => t.danger,
                    _ => t.warn,
                };
                let right = right_edge - 9.;
                let show_state = if show_locations {
                    target.width() >= 300.
                } else {
                    r.width() > 350.
                };
                let end = if show_state {
                    right
                        - if show_locations {
                            104.
                        } else {
                            112.
                        }
                } else {
                    right - 6.
                };
                let paint = ui.painter().with_clip_rect(Rect::from_min_max(pos2(x, r.top()), pos2(end, r.bottom())));
                paint.text(pos2(x, r.center().y - 8.), Align2::LEFT_CENTER, &name, FontId::proportional(14.5), t.ink);
                let detail = format!(
                    "{}  ·  {}  ·  {}",
                    cat.name,
                    p.count_label(),
                    if p.git.is_some() {
                        "GitHub"
                    } else {
                        "Local"
                    }
                );
                let reason = p.problem.as_deref();
                let hint = reason.map_or_else(|| format!("{name} · {state}"), |e| format!("{name}\n{e}"));
                paint.text(pos2(x, r.center().y + 10.), Align2::LEFT_CENTER, reason.unwrap_or(&detail), FontId::proportional(12.), if reason.is_some() { t.warn } else { t.muted });
                if show_state {
                    ui.painter().text(pos2(right, r.center().y), Align2::RIGHT_CENTER, &state, FontId::proportional(12.), state_color);
                }
                if show_locations {
                    for (index, location) in Location::ALL.into_iter().enumerate() {
                        let cell = column_cell(r, LOCATION_WIDTH, index, Location::ALL.len());
                        let column = p.location_column(location);
                        if p.other_profile || column.total == 0 {
                            ui.painter().text(cell.center(), Align2::CENTER_CENTER, "—", FontId::proportional(13.), t.muted);
                            ui.interact(cell, ui.id().with(("unavailable", &id, index)), Sense::hover()).on_hover_text("Location information is unavailable for this profile.");
                            continue;
                        }
                        let value = if column.present == 0 {
                            Some(false)
                        } else if column.present == column.total {
                            Some(true)
                        } else {
                            None
                        };
                        let enabled = !self.busy && !p.duplicate && !column.candidates.is_empty();
                        let root = match location {
                            Location::SharedInstall => &self.cfg.roots.agents,
                            Location::ClaudeLink => &self.cfg.roots.claude,
                        };
                        let mut hint = format!("{name} · {} · {} of {}\n{}\n{}", location.label(), column.present, column.total, location.help(), root.join("skills").display());
                        if location == Location::ClaudeLink && p.locations.values().any(|s| s.has_claude_variant) {
                            hint.push_str("\nThis package supplies Claude-specific instructions in the shared profile’s skill-variants folder.");
                        }
                        if column.candidates.is_empty() {
                            hint.push_str("\nThis location is read-only for this package. Check the owning source or existing folder.");
                        }
                        if style::toggle(ui, t, cell, ui.id().with((&id, location.label())), value, enabled, hint).clicked() && enabled {
                            let request = LocationChange {
                                package: p.clone(),
                                location,
                                enable: column.enable,
                                selected: column.candidates,
                            };
                            if column.total > 1 || location == Location::SharedInstall && !column.enable {
                                self.dialog = Some(Dialog::Locations(vec![request]));
                            } else {
                                self.start(ui.ctx(), "Updating skill locations", Task::Locations(vec![request]));
                            }
                            break;
                        }
                    }
                }
                if res.on_hover_text(hint).on_hover_cursor(CursorIcon::PointingHand).clicked() {
                    self.set_focus(&id);
                    if !inline {
                        self.dialog = Some(Dialog::Detail);
                    }
                }
            }
        });
        if bulk {
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!("{} selected", self.selected.len()))
                        .color(t.accent)
                        .strong(),
                );
                ui.add_enabled_ui(!self.busy, |ui| {
                    if self.page == Page::Updates {
                        let list: Vec<_> = self
                            .lib
                            .packages
                            .iter()
                            .filter(|p| {
                                self.selected.contains(&p.id)
                                    && matches!(self.checks.get(&p.id), Some(Status::Behind(_)))
                            })
                            .cloned()
                            .collect();
                        if ui
                            .add_enabled(!list.is_empty(), Button::new("Update selected"))
                            .clicked()
                        {
                            self.start(
                                ui.ctx(),
                                "Reviewing source checkouts",
                                Task::ReviewUpdates(list),
                            );
                        }
                    } else {
                        for action in [Action::Install, Action::Remove] {
                            let list: Selection = self
                                .lib
                                .packages
                                .iter()
                                .filter(|p| {
                                    self.selected.contains(&p.id)
                                        && match action {
                                            Action::Install => {
                                                p.problem.is_none()
                                                    && !p.other_profile
                                                    && !p.duplicate
                                                    && p.location_column(Location::SharedInstall)
                                                        .enable
                                            }
                                            Action::Remove => p.removable(),
                                        }
                                })
                                .cloned()
                                .map(|p| (p, None))
                                .collect();
                            if ui
                                .add_enabled(!list.is_empty(), Button::new(action.label()))
                                .clicked()
                            {
                                if action == Action::Install {
                                    let changes = list
                                        .into_iter()
                                        .map(|(package, _)| {
                                            let selected = package
                                                .location_column(Location::SharedInstall)
                                                .candidates;
                                            LocationChange {
                                                package,
                                                location: Location::SharedInstall,
                                                enable: true,
                                                selected,
                                            }
                                        })
                                        .collect();
                                    self.dialog = Some(Dialog::Locations(changes));
                                } else {
                                    self.dialog = Some(Dialog::Remove(list));
                                }
                            }
                        }
                    }
                });
                if ui
                    .add_enabled(!self.busy, Button::new("Categorize…"))
                    .clicked()
                {
                    self.dialog = Some(Dialog::Assign(
                        self.lib
                            .packages
                            .iter()
                            .filter(|p| self.selected.contains(&p.id))
                            .cloned()
                            .map(|p| (p, None))
                            .collect(),
                    ));
                }
                if ui.button("Clear").clicked() {
                    self.selected.clear();
                }
            });
        }
    }
    pub fn inspector(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let Some(p) = self
            .lib
            .packages
            .iter()
            .find(|p| p.id == self.focus)
            .cloned()
        else {
            t.sub(ui, "Select a package to see its skills.");
            return;
        };
        let category = self
            .cfg
            .categories
            .definition(self.cfg.categories.package(&p));
        let [r, g, b] = category.color;
        let c = Color32::from_rgb(r, g, b);
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(Vec2::splat(37.), Sense::hover());
            ui.painter()
                .rect_filled(r, 8., t.panel.lerp_to_gamma(c, 0.14));
            style::icon(ui.painter(), r.shrink(8.), Icon::Layers, c);
            t.caption(ui, "PACKAGE DETAILS");
        });
        ui.add_space(5.);
        ui.label(RichText::new(title(&p)).size(21.).strong());
        if style::category_pill(ui, t, &category, false)
            .on_hover_text("Change package category")
            .clicked()
        {
            self.dialog = Some(Dialog::Assign(vec![(p.clone(), None)]));
        }
        let external: Vec<_> = p
            .skills
            .iter()
            .filter(|s| p.skill_status(&s.name) == InstallStatus::External)
            .collect();
        if p.problem.is_none() || self.checks.contains_key(&p.id) {
            ui.horizontal_wrapped(|ui| {
                if p.problem.is_none() {
                    let state = p.install_status();
                    let label = if state == InstallStatus::Partial
                        || state == InstallStatus::Installed && !external.is_empty()
                    {
                        format!("{} of {} installed", p.present_count(), p.skills.len())
                    } else {
                        state.label().into()
                    };
                    let color = match state {
                        InstallStatus::Installed => t.good,
                        InstallStatus::Partial | InstallStatus::Incomplete => t.warn,
                        _ => t.muted,
                    };
                    t.badge(ui, &label, color);
                }
                if let Some(s) = self.checks.get(&p.id) {
                    t.badge(
                        ui,
                        &s.label(),
                        if matches!(s, Status::Behind(_)) {
                            t.warn
                        } else {
                            t.muted
                        },
                    );
                }
            });
        }
        if p.recorded && !external.is_empty() {
            if let [skill] = external.as_slice() {
                t.sub(ui, self.external_description(&skill.name));
            } else {
                t.sub(
                    ui,
                    format!("{} skills are managed elsewhere.", external.len()),
                );
            }
        }
        if let Some(e) = &p.problem {
            Frame::new()
                .fill(t.panel.lerp_to_gamma(t.warn, 0.08))
                .stroke(Stroke::new(1.0_f32, t.panel.lerp_to_gamma(t.warn, 0.4)))
                .corner_radius(6)
                .inner_margin(9)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new(p.state()).color(t.warn).strong());
                    ui.add(Label::new(e).wrap().selectable(true));
                    ui.horizontal_wrapped(|ui| {
                        if ui.add_enabled(!self.busy, Button::new("Rescan")).clicked() {
                            self.start(ui.ctx(), "Rescanning sources", Task::Scan);
                        }
                        if ui.button("Copy details").clicked() {
                            let path = p.catalog.as_deref().unwrap_or(&p.repo);
                            ui.ctx()
                                .copy_text(format!("{}\n{}\n{e}", p.id, path.display()));
                        }
                    });
                });
        } else if p.skills.len() == 1 && !p.skills[0].description.is_empty() {
            ui.add_space(2.);
            let description = &p.skills[0].description;
            let key = Id::new(("full-description", &p.id));
            let full = ui.data(|d| d.get_temp::<bool>(key)).unwrap_or(false);
            let long = description.chars().count() > 155;
            if long && !full {
                let cut: String = description.chars().take(152).collect();
                t.sub(
                    ui,
                    format!("{}…", cut.rsplit_once(' ').map_or(cut.as_str(), |(s, _)| s)),
                );
            } else {
                t.sub(ui, description);
            }
            if long
                && ui
                    .link(if full { "Show less" } else { "Read more" })
                    .clicked()
            {
                ui.data_mut(|d| d.insert_temp(key, !full));
            }
        }
        ui.add_space(5.);
        ui.separator();
        ui.add_space(4.);
        t.caption(ui, "SOURCE");
        if let Some(g) = &p.git {
            ui.hyperlink_to(&g.slug, format!("https://github.com/{}", g.slug));
        } else if let Some(origin) = p
            .recipe
            .archive_origin
            .as_ref()
            .and_then(|s| crate::git::slug(s).ok())
        {
            t.sub(ui, "Imported GitHub snapshot");
            ui.hyperlink_to(&origin, format!("https://github.com/{origin}"));
        } else {
            t.sub(ui, "Local folder");
        }
        if !p.repo.as_os_str().is_empty() {
            let path = p.repo.display().to_string();
            if ui
                .add(
                    Button::new(RichText::new(&path).monospace().size(11.5).color(t.muted))
                        .truncate()
                        .frame(false),
                )
                .on_hover_text(format!("{path}\nClick to copy path"))
                .clicked()
            {
                ui.ctx().copy_text(path);
            }
        }
        if let Some(Status::Failed(e)) = self.checks.get(&p.id) {
            ui.colored_label(t.warn, e);
        }
        if matches!(self.checks.get(&p.id), Some(Status::Behind(_)))
            && ui
                .add_enabled(!self.busy, Button::new("Update source…"))
                .clicked()
        {
            self.start(
                ui.ctx(),
                "Reviewing source checkout",
                Task::ReviewUpdates(vec![p.clone()]),
            );
        }
        ui.add_space(4.);
        ui.separator();
        ui.add_space(4.);
        ui.horizontal(|ui| {
            t.caption(
                ui,
                if p.skills.is_empty() && !p.installed.is_empty() {
                    "RECORDED INSTALLATION"
                } else {
                    "INCLUDED SKILLS"
                },
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                t.sub(ui, p.count_label());
            });
        });
        if p.skills.len() > 10 {
            ui.add(
                crate::style::text_field(&mut self.scope_filter)
                    .hint_text("Find a skill in this package")
                    .desired_width(ui.available_width()),
            );
        }
        if p.skills.len() > 1 && !p.other_profile {
            let label = |status: InstallStatus| match status {
                InstallStatus::Installed => "Managed here",
                InstallStatus::External => "Managed elsewhere",
                InstallStatus::Available => "Not installed",
                _ => status.label(),
            };
            ComboBox::from_id_salt(("skill-status", &p.id))
                .width(ui.available_width())
                .selected_text(self.skill_status.map_or("All skills", label))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.skill_status, None, "All skills");
                    for status in [
                        InstallStatus::Installed,
                        InstallStatus::External,
                        InstallStatus::Available,
                        InstallStatus::Incomplete,
                    ] {
                        let count = p
                            .skills
                            .iter()
                            .filter(|s| p.skill_status(&s.name) == status)
                            .count();
                        if count > 0 {
                            ui.selectable_value(
                                &mut self.skill_status,
                                Some(status),
                                format!("{} ({count})", label(status)),
                            );
                        }
                    }
                });
        }
        let needle = self.scope_filter.trim().to_lowercase();
        let matches: Vec<_> = p
            .skills
            .iter()
            .filter(|skill| {
                skill.name.contains(&needle)
                    && self
                        .skill_status
                        .is_none_or(|status| p.skill_status(&skill.name) == status)
                    && (self.category.is_empty()
                        || self.cfg.categories.skill(&p, &skill.name) == self.category
                        || self.cfg.categories.package(&p) == self.category)
            })
            .collect();
        if p.skills.len() > 1 {
            ui.horizontal_wrapped(|ui| {
                if ui
                    .button(if matches.len() == p.skills.len() {
                        "All"
                    } else {
                        "Shown"
                    })
                    .clicked()
                {
                    self.scope = matches.iter().map(|s| s.name.clone()).collect();
                }
                if ui.button("None").clicked() {
                    self.scope.clear();
                }
                let selected = matches
                    .iter()
                    .filter(|s| self.scope.contains(&s.name))
                    .count();
                t.sub(ui, format!("{selected} selected"));
            });
        }
        ScrollArea::vertical()
            .id_salt(("scope", &p.id, self.skill_status.map(InstallStatus::label)))
            .max_height(142.)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                if matches.is_empty() && !p.skills.is_empty() {
                    t.sub(ui, "No matching skills");
                }
                for s in &matches {
                    let mut on = self.scope.contains(&s.name);
                    let status = p.skill_status(&s.name);
                    let res = ui.checkbox(&mut on, &s.name).on_hover_ui(|ui| {
                        if status == InstallStatus::External {
                            ui.label(self.external_description(&s.name));
                        } else {
                            ui.strong(status.label());
                        }
                        ui.label(&s.description);
                    });
                    if res.changed() {
                        if on {
                            self.scope.insert(s.name.clone());
                        } else {
                            self.scope.remove(&s.name);
                        }
                    }
                    let id = self.cfg.categories.skill(&p, &s.name);
                    if id != self.cfg.categories.package(&p)
                        && style::category_pill(ui, t, &self.cfg.categories.definition(id), false)
                            .on_hover_text("Change this skill’s category")
                            .clicked()
                    {
                        self.dialog = Some(Dialog::Assign(vec![(
                            p.clone(),
                            Some(BTreeSet::from([s.name.clone()])),
                        )]));
                    }
                }
                if p.skills.is_empty() {
                    for s in &p.installed {
                        t.sub(ui, s);
                    }
                }
            });
        let selected: BTreeSet<_> = matches
            .iter()
            .filter(|s| self.scope.contains(&s.name))
            .map(|s| s.name.clone())
            .collect();
        if p.skills.len() > 1 && !selected.is_empty() && ui.link("Tag selected skills…").clicked()
        {
            self.dialog = Some(Dialog::Assign(vec![(p.clone(), Some(selected.clone()))]));
        }
        ui.add_space(4.);
        ui.separator();
        ui.add_space(4.);
        let selected_owned: BTreeSet<_> = selected.intersection(&p.installed).cloned().collect();
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !self.busy
                        && p.removable()
                        && p.problem.is_none()
                        && !selected_owned.is_empty(),
                    Button::new("Sync"),
                )
                .clicked()
            {
                self.start(
                    ui.ctx(),
                    "Syncing installed skills",
                    Task::Sync(Box::new(p.clone()), selected_owned.clone()),
                );
            }
            if ui
                .add_enabled(
                    !self.busy
                        && p.removable()
                        && (!selected_owned.is_empty() || p.skills.is_empty()),
                    Button::new("Uninstall…"),
                )
                .clicked()
            {
                let subset = (!p.skills.is_empty() && selected_owned != p.installed)
                    .then_some(selected_owned);
                self.dialog = Some(Dialog::Remove(vec![(p.clone(), subset)]));
            }
        });
    }
    fn external_description(&self, name: &str) -> String {
        let owner = self
            .lib
            .packages
            .iter()
            .find(|p| !p.other_profile && p.id != self.focus && p.installed.contains(name));
        match owner {
            Some(p) => format!("{name} is managed by {}.", title(p)),
            None => format!("{name} is managed outside this package."),
        }
    }

    fn catalog_view(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let rows = self.filtered();
        if self.install_filter.is_some() || self.update_filter.is_some() {
            self.selected
                .retain(|id| rows.iter().any(|&index| self.lib.packages[index].id == *id));
        }
        if !rows.iter().any(|i| self.lib.packages[*i].id == self.focus)
            && let Some(i) = rows.first()
        {
            self.set_focus(&self.lib.packages[*i].id.clone());
        }
        let inline = ui.available_width() >= 770.;
        if inline && !rows.is_empty() {
            SidePanel::right("inspector")
                .exact_width(264.)
                .resizable(false)
                .frame(t.frame())
                .show_inside(ui, |ui| {
                    ScrollArea::vertical()
                        .id_salt("detail-scroll")
                        .auto_shrink([false, false])
                        .show(ui, |ui| self.inspector(ui));
                });
        }
        CentralPanel::default()
            .frame(Frame::new().inner_margin(Margin {
                left: 0,
                right: if inline { 12 } else { 0 },
                top: 0,
                bottom: 0,
            }))
            .show_inside(ui, |ui| {
                t.frame().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.set_min_height((ui.available_height() - 1.).max(0.));
                    self.table(ui, &rows, inline);
                });
            });
    }
}

pub fn host() -> &'static str {
    if cfg!(windows) {
        "Windows"
    } else if cfg!(target_os = "macos") {
        "macOS"
    } else {
        "Linux"
    }
}

pub(crate) fn quantity(n: usize, item: &str) -> String {
    format!("{n} {item}{}", if n == 1 { "" } else { "s" })
}
impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.events();
        if !self.busy
            && self.dialog.is_none()
            && let Some(path) =
                ctx.input(|i| i.raw.dropped_files.first().and_then(|f| f.path.clone()))
            && path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
        {
            self.start(ctx, "Reading ZIP contents", Task::InspectZip(path));
        }
        if (self.busy || self.check_run.is_some()) && ctx.input(|i| i.viewport().close_requested())
        {
            if let Some(check) = &self.check_run {
                check.cancel();
            }
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.close_after_job = true;
        } else if self.close_after_job && !self.busy && self.check_run.is_none() {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        if self.theme.light != self.cfg.light {
            self.theme = Theme::new(self.cfg.light);
            self.theme.apply(ctx);
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F)) {
            if !matches!(self.page, Page::Library | Page::Installed | Page::Updates) {
                self.open_page(Page::Library);
            }
            self.search_focus = true;
        }
        let t = self.theme;
        let compact = ctx.content_rect().width() < 1050.;
        self.sidebar(ctx, compact);
        TopBottomPanel::bottom("status")
            .exact_height(crate::style::CONTROL_HEIGHT + 8.)
            .frame(
                Frame::new()
                    .fill(t.rail)
                    .inner_margin(Margin::symmetric(16, 3)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let progress = self
                        .check_run
                        .as_ref()
                        .filter(|_| !self.busy)
                        .map(|r| format!("Checking updates · {} of {}", r.done, r.total));
                    let status = progress.as_deref().unwrap_or(&self.status);
                    if self.busy || progress.is_some() {
                        ui.add(Spinner::new().size(13.));
                    } else {
                        let (r, _) = ui.allocate_exact_size(vec2(9., 10.), Sense::hover());
                        ui.painter().circle_filled(
                            r.center(),
                            3.2,
                            if self.error { t.danger } else { t.good },
                        );
                    }
                    let room = (ui.available_width() - 110.).max(90.);
                    ui.allocate_ui_with_layout(
                        vec2(room, 20.),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.add(
                                Label::new(RichText::new(status).size(12.).color(
                                    if self.error && progress.is_none() {
                                        t.danger
                                    } else {
                                        t.muted
                                    },
                                ))
                                .truncate(),
                            )
                            .on_hover_text(status);
                        },
                    );
                    if ui.button("Activity").clicked() {
                        self.open_page(Page::Activity);
                    }
                });
            });
        CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(t.canvas)
                    .inner_margin(Margin::symmetric(if compact { 14 } else { 22 }, 18)),
            )
            .show(ctx, |ui| {
                self.heading(ui);
                ui.add_space(13.);
                if !self.lib.warnings.is_empty() {
                    ui.horizontal(|ui| {
                        ui.colored_label(
                            t.warn,
                            format!("{} library notice(s)", self.lib.warnings.len()),
                        );
                        if ui.button("View").clicked() {
                            self.open_page(Page::Activity);
                        }
                    });
                }
                match self.page {
                    Page::Library | Page::Installed | Page::Updates => self.catalog_view(ui),
                    Page::Sources => self.sources(ui),
                    Page::Settings => self.settings(ui),
                    Page::Activity => self.activity(ui),
                    Page::Categories => self.categories_page(ui),
                }
            });
        self.dialogs(ctx);
    }
}
