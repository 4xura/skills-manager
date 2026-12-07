use eframe::egui::*;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::app::quantity;
use crate::app::{App, Dialog, Page, title};
use crate::jobs::Task;
use crate::transfer::{self, Export, Import, Preview, Report};

pub enum TransferDialog {
    Open(String),
    Export {
        ids: BTreeSet<String>,
        search: String,
        subsets: BTreeMap<String, BTreeSet<String>>,
        file: String,
        replace: bool,
    },
    Import {
        preview: Preview,
        ids: BTreeSet<String>,
        parent: String,
        name: String,
        restore: bool,
    },
    Result(Report),
}
impl TransferDialog {
    fn review_height(&self, available: f32, count: usize) -> f32 {
        let ideal = match self {
            Self::Import { preview, .. } => 465. + (preview.packages.len() as f32 * 32.).min(125.),
            Self::Export { .. } => 490. + (count as f32 * 22.).min(115.),
            _ => available,
        };
        ideal.min((available - 80.).max(180.))
    }
    pub fn import(preview: Preview, data: &Path) -> Self {
        let parent = data.join("imports");
        let dest = transfer::suggested_folder(&preview.file, &parent);
        let ids = preview.packages.iter().map(|p| p.id.clone()).collect();
        Self::Import {
            preview,
            ids,
            parent: parent.display().to_string(),
            name: dest
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            restore: false,
        }
    }
}

fn path_field(
    ui: &mut Ui,
    label: &str,
    text: &mut String,
    pick: impl FnOnce() -> Option<PathBuf>,
) -> bool {
    ui.strong(label);
    let before = text.clone();
    ui.horizontal(|ui| {
        ui.add_sized(
            [ui.available_width() - 100., crate::style::CONTROL_HEIGHT],
            crate::style::text_field(text).hint_text("Choose a path…"),
        );
        if ui
            .add_sized([92., crate::style::CONTROL_HEIGHT], Button::new("Browse…"))
            .clicked()
            && let Some(p) = pick()
        {
            *text = p.display().to_string();
        }
    });
    *text != before
}

fn choose(ui: &mut Ui, ids: &mut BTreeSet<String>, id: &str, label: &str, available: bool) {
    let mut selected = ids.contains(id);
    if ui
        .add_enabled(available, Checkbox::new(&mut selected, label))
        .changed()
    {
        if selected {
            ids.insert(id.into());
        } else {
            ids.remove(id);
        }
    }
}
fn footer(ui: &mut Ui, theme: crate::style::Theme, label: &str, allowed: bool) -> (bool, bool) {
    let mut submit = false;
    let mut close = false;
    ui.separator();
    ui.horizontal(|ui| {
        ui.add_enabled_ui(allowed, |ui| {
            submit = theme.primary(ui, label).clicked();
        });
        close = ui.button("Cancel").clicked();
    });
    (submit, close)
}
impl App {
    pub fn open_zip(&mut self) {
        self.dialog = Some(Dialog::Transfer(Box::new(TransferDialog::Open(
            String::new(),
        ))));
    }
    pub fn export_zip(&mut self) {
        let ids = if self.selected.is_empty() {
            self.lib.packages.iter().map(|p| p.id.clone()).collect()
        } else {
            self.selected.clone()
        };
        self.dialog = Some(Dialog::Transfer(Box::new(TransferDialog::Export {
            ids,
            search: String::new(),
            subsets: BTreeMap::new(),
            file: String::new(),
            replace: false,
        })));
    }
    pub fn transfer_dialog(&mut self, ui: &mut Ui, form: &mut TransferDialog) -> bool {
        if !matches!(
            form,
            TransferDialog::Import { .. } | TransferDialog::Export { .. }
        ) {
            return self.transfer_contents(ui, form, None, 0.);
        }
        let height = form.review_height(ui.ctx().content_rect().height(), self.lib.packages.len());
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
        let mut footer_rect = rect;
        footer_rect.min.y = rect.bottom() - crate::style::CONTROL_HEIGHT - 14.;
        let mut body_rect = rect;
        body_rect.max.y = footer_rect.top() - ui.spacing().item_spacing.y;
        let mut body = ui.new_child(
            UiBuilder::new()
                .id_salt("transfer-body")
                .max_rect(body_rect),
        );
        body.shrink_clip_rect(body_rect.expand2(vec2(2., 0.)));
        let mut actions = ui.new_child(
            UiBuilder::new()
                .id_salt("transfer-actions")
                .max_rect(footer_rect),
        );
        ScrollArea::vertical()
            .id_salt(std::mem::discriminant(form))
            .max_height(body_rect.height())
            .auto_shrink([false, false])
            .show(&mut body, |ui| {
                self.transfer_contents(ui, form, Some(&mut actions), height)
            })
            .inner
    }
    fn transfer_contents(
        &mut self,
        ui: &mut Ui,
        form: &mut TransferDialog,
        actions: Option<&mut Ui>,
        height: f32,
    ) -> bool {
        let t = self.theme;
        let list_height = (height
            - if matches!(form, TransferDialog::Import { .. }) {
                386.
            } else {
                306.
            })
        .max(70.);
        match form {
            TransferDialog::Open(file) => {
                ui.heading("Import a ZIP");
                t.sub(
                    ui,
                    "Open a Skills Manager export or a ZIP containing SKILL.md folders.",
                );
                path_field(ui, "Archive", file, || {
                    rfd::FileDialog::new()
                        .set_title("Import skills")
                        .add_filter("ZIP archive", &["zip"])
                        .pick_file()
                });
                let (go, cancel) =
                    footer(ui, t, "Preview ZIP", !file.trim().is_empty() && !self.busy);
                if go {
                    self.start(
                        ui.ctx(),
                        "Reading ZIP contents",
                        Task::InspectZip(PathBuf::from(file.trim())),
                    );
                }
                go || cancel
            }
            TransferDialog::Export {
                ids,
                search,
                subsets,
                file,
                replace,
            } => {
                ui.heading("Export skill library");
                t.sub(ui, "Save source files, categories, and recorded install selections for another device.");
                ui.add(
                    crate::style::text_field(search)
                        .hint_text("Find a package")
                        .desired_width(ui.available_width()),
                );
                let q = search.trim().to_lowercase();
                let rows: Vec<_> = self
                    .lib
                    .packages
                    .iter()
                    .filter(|p| {
                        title(p).to_lowercase().contains(&q)
                            || p.id.contains(&q)
                            || p.skills.iter().any(|s| s.name.contains(&q))
                    })
                    .collect();
                ui.horizontal(|ui| {
                    if ui.button("Select shown").clicked() {
                        ids.extend(rows.iter().map(|p| p.id.clone()));
                        for p in &rows {
                            subsets.remove(&p.id);
                        }
                    }
                    if ui.button("Clear shown").clicked() {
                        for p in &rows {
                            ids.remove(&p.id);
                            subsets.remove(&p.id);
                        }
                    }
                });
                ScrollArea::vertical()
                    .id_salt("zip-export-list")
                    .max_height(list_height)
                    .show(ui, |ui| {
                        for p in rows {
                            let problem = transfer::export_problem(p);
                            let scope = subsets
                                .get(&p.id)
                                .filter(|_| ids.contains(&p.id))
                                .map(|set| format!("{} of {} skills", set.len(), p.skills.len()));
                            let label = format!(
                                "{}   ·   {}",
                                title(p),
                                problem.clone().or(scope).unwrap_or_else(|| {
                                    if p.recipe.adapter.is_some() {
                                        "source only · original adapter required".into()
                                    } else {
                                        p.count_label()
                                    }
                                })
                            );
                            let was = ids.contains(&p.id);
                            let mut checked = was;
                            let partial = was
                                && subsets
                                    .get(&p.id)
                                    .is_some_and(|set| set.len() < p.skills.len());
                            if ui
                                .add_enabled(
                                    problem.is_none(),
                                    Checkbox::new(&mut checked, label).indeterminate(partial),
                                )
                                .changed()
                            {
                                subsets.remove(&p.id);
                                if checked {
                                    ids.insert(p.id.clone());
                                } else {
                                    ids.remove(&p.id);
                                }
                            }
                            if p.skills.len() > 1 && problem.is_none() {
                                ui.push_id(&p.id, |ui| {
                                    ui.collapsing("Choose skills", |ui| {
                                        let names =
                                            subsets.entry(p.id.clone()).or_insert_with(|| {
                                                if ids.contains(&p.id) {
                                                    p.skills
                                                        .iter()
                                                        .map(|s| s.name.clone())
                                                        .collect()
                                                } else {
                                                    BTreeSet::new()
                                                }
                                            });
                                        for s in &p.skills {
                                            choose(ui, names, &s.name, &s.name, true);
                                        }
                                        if names.is_empty() {
                                            ids.remove(&p.id);
                                        } else {
                                            ids.insert(p.id.clone());
                                        }
                                    })
                                });
                            }
                        }
                    });
                let picked: Vec<_> = self
                    .lib
                    .packages
                    .iter()
                    .filter(|p| ids.contains(&p.id) && transfer::export_problem(p).is_none())
                    .collect();
                let skipped: Vec<_> = self
                    .lib
                    .packages
                    .iter()
                    .filter(|p| ids.contains(&p.id))
                    .filter_map(|p| {
                        Some(format!("{} · {}", title(p), transfer::export_problem(p)?))
                    })
                    .collect();
                t.sub(
                    ui,
                    format!(
                        "{} · {} selected{}",
                        quantity(picked.len(), "package"),
                        quantity(
                            picked
                                .iter()
                                .map(|p| subsets.get(&p.id).map_or(p.skills.len(), BTreeSet::len))
                                .sum(),
                            "skill"
                        ),
                        if skipped.is_empty() {
                            String::new()
                        } else {
                            format!(" · {} unavailable", skipped.len())
                        }
                    ),
                );
                let changed = path_field(ui, "Save ZIP as", file, || {
                    rfd::FileDialog::new()
                        .set_title("Save skill library ZIP")
                        .set_file_name("skill-library.zip")
                        .add_filter("ZIP archive", &["zip"])
                        .save_file()
                });
                if changed {
                    *replace = false;
                }
                let path = PathBuf::from(file.trim());
                let valid = path.is_absolute()
                    && path
                        .extension()
                        .is_some_and(|x| x.eq_ignore_ascii_case("zip"));
                if !file.trim().is_empty() && !valid {
                    ui.colored_label(t.warn, "Choose an absolute filename ending in .zip.");
                }
                if path.exists() {
                    ui.checkbox(
                        replace,
                        "Replace the existing ZIP after the export succeeds",
                    );
                }
                let (go, cancel) = footer(
                    actions.unwrap_or(ui),
                    t,
                    "Export ZIP",
                    valid && (!path.exists() || *replace) && !picked.is_empty() && !self.busy,
                );
                if go {
                    self.start(
                        ui.ctx(),
                        "Preparing library ZIP",
                        Task::ExportZip(Export {
                            file: path,
                            packages: picked
                                .into_iter()
                                .map(|p| {
                                    let mut p = p.clone();
                                    if let Some(names) = subsets.get(&p.id) {
                                        p.skills.retain(|s| names.contains(&s.name));
                                    }
                                    p
                                })
                                .collect(),
                            replace: *replace,
                            skipped,
                        }),
                    );
                }
                go || cancel
            }
            TransferDialog::Import {
                preview,
                ids,
                parent,
                name,
                restore,
            } => {
                ui.heading("Review ZIP import");
                t.sub(
                    ui,
                    format!(
                        "{} · {} · {} unpacked",
                        preview
                            .file
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy(),
                        quantity(preview.packages.len(), "package"),
                        if preview.bytes < 1024 {
                            format!("{} bytes", preview.bytes)
                        } else if preview.bytes < 1048576 {
                            format!("{:.1} KiB", preview.bytes as f64 / 1024.)
                        } else {
                            format!("{:.1} MiB", preview.bytes as f64 / 1048576.)
                        }
                    ),
                );
                let existing: BTreeSet<_> = self
                    .lib
                    .packages
                    .iter()
                    .filter(|p| !p.repo.as_os_str().is_empty())
                    .map(|p| p.id.as_str())
                    .collect();
                ui.horizontal(|ui| {
                    if ui.button("Select all").clicked() {
                        ids.extend(preview.packages.iter().map(|p| p.id.clone()));
                    }
                    if ui.button("Clear").clicked() {
                        ids.clear();
                    }
                });
                ScrollArea::vertical()
                    .id_salt("zip-import-list")
                    .max_height(list_height)
                    .show(ui, |ui| {
                        for p in &preview.packages {
                            let detail = if existing.contains(p.id.as_str()) {
                                "already in library · skip".into()
                            } else if p.adapter {
                                "source only · original adapter required".into()
                            } else {
                                format!(
                                    "{} · {}",
                                    quantity(p.skills.len(), "skill"),
                                    p.category.name
                                )
                            };
                            choose(ui, ids, &p.id, &format!("{}   ·   {detail}", p.title), true);
                            if p.skills.len() > 1 || p.origin.is_some() {
                                ui.push_id(&p.id, |ui| {
                                    ui.collapsing("Package contents", |ui| {
                                        if let Some(slug) = &p.origin {
                                            t.sub(ui, format!("GitHub snapshot · {slug}"));
                                        }
                                        for skill in &p.skills {
                                            ui.label(&skill.name);
                                        }
                                    })
                                });
                            }
                        }
                    });
                path_field(ui, "Destination parent folder", parent, || {
                    rfd::FileDialog::new()
                        .set_title("Choose where to create the collection")
                        .pick_folder()
                });
                ui.strong("New collection folder name");
                ui.add(crate::style::text_field(name).desired_width(ui.available_width()));
                let dest = Path::new(parent.trim()).join(name.trim());
                let valid = Path::new(parent.trim()).is_absolute()
                    && !name.trim().contains(['/', '\\'])
                    && crate::archive::portable(name.trim()).is_ok();
                let new = ids
                    .iter()
                    .filter(|id| !existing.contains(id.as_str()))
                    .count();
                t.sub(ui, format!("{new} to import · {} to skip", ids.len() - new));
                ui.add(Label::new(RichText::new(dest.display().to_string()).monospace()).wrap());
                if !valid {
                    ui.colored_label(
                        t.warn,
                        "Enter an absolute parent folder and a single folder name.",
                    );
                } else if new > 0 && dest.exists() {
                    ui.colored_label(t.warn, "This folder exists. Choose a new name.");
                }
                let has_install = preview.packages.iter().any(|p| {
                    !p.adapter
                        && ids.contains(&p.id)
                        && !existing.contains(p.id.as_str())
                        && p.skills.iter().any(|s| s.installed.is_some())
                });
                if has_install {
                    ui.checkbox(
                        restore,
                        "Also restore recorded installations and agent access",
                    );
                    if *restore {
                        t.sub(
                            ui,
                            format!(
                                "Shared files go to {}. Agent settings use the current profile.",
                                self.cfg.roots.agents.join("skills").display()
                            ),
                        );
                    }
                }
                if !has_install || !*restore {
                    t.sub(ui, "Adds a library collection. You can install skills from the library afterwards.");
                }
                let (go, cancel) = footer(
                    actions.unwrap_or(ui),
                    t,
                    if new == 0 {
                        "Finish review"
                    } else {
                        "Import collection"
                    },
                    !ids.is_empty() && !self.busy && (new == 0 || valid && !dest.exists()),
                );
                if go {
                    self.start(
                        ui.ctx(),
                        "Importing skill collection",
                        Task::ImportZip(Box::new(Import {
                            preview: preview.clone(),
                            ids: ids.clone(),
                            destination: dest,
                            restore: has_install && *restore,
                        })),
                    );
                }
                go || cancel
            }
            TransferDialog::Result(report) => {
                ui.heading(report.summary());
                if let Some(archive) = &report.archive {
                    t.sub(ui, format!("From {}", archive.display()));
                    ui.strong(if report.completed.is_empty() {
                        "Requested collection folder"
                    } else {
                        "Collection folder"
                    });
                } else {
                    ui.strong("ZIP file");
                }
                ui.add(
                    Label::new(RichText::new(report.path.display().to_string()).monospace())
                        .wrap()
                        .selectable(true),
                );
                t.sub(
                    ui,
                    format!(
                        "{} completed · {} skipped · {}",
                        report.completed.len(),
                        report.skipped.len(),
                        quantity(report.failed.len(), "error")
                    ),
                );
                ScrollArea::vertical()
                    .id_salt("transfer-results")
                    .max_height((ui.ctx().content_rect().height() - 270.).clamp(90., 350.))
                    .show(ui, |ui| {
                        for (label, rows) in [
                            ("Errors", &report.failed),
                            ("Skipped", &report.skipped),
                            ("Completed", &report.completed),
                            ("Details", &report.notes),
                        ] {
                            if !rows.is_empty() {
                                ui.strong(label);
                                for row in rows {
                                    ui.add(Label::new(row).wrap().selectable(true));
                                }
                            }
                        }
                    });
                let mut close = false;
                ui.separator();
                ui.horizontal(|ui| {
                    if t.primary(ui, "Done").clicked() {
                        close = true;
                    }
                    if report.operation == "Import"
                        && !report.completed.is_empty()
                        && ui.button("View sources").clicked()
                    {
                        self.open_page(Page::Sources);
                        close = true;
                    }
                    if ui.button("Copy report").clicked() {
                        ui.ctx().copy_text(report.lines().join("\n"));
                    }
                });
                close
            }
        }
    }
}
