use eframe::egui::*;
use std::path::PathBuf;

use crate::app::{App, Dialog, Page, title};
use crate::jobs::Task;
use crate::style::{self, Icon};

fn folder_field(ui: &mut Ui, label: &str, value: &mut PathBuf) {
    ui.label(RichText::new(label).strong());
    ui.horizontal(|ui| {
        let mut text = value.to_string_lossy().into_owned();
        if ui
            .add_sized(
                [
                    (ui.available_width() - 92. - ui.spacing().item_spacing.x).max(40.),
                    style::CONTROL_HEIGHT,
                ],
                style::text_field(&mut text),
            )
            .changed()
        {
            *value = PathBuf::from(text.trim());
        }
        if ui
            .add_sized([92., style::CONTROL_HEIGHT], Button::new("Browse…"))
            .clicked()
        {
            let mut dialog = rfd::FileDialog::new().set_title(label);
            if value.is_dir() {
                dialog = dialog.set_directory(&*value);
            }
            if let Some(p) = dialog.pick_folder() {
                *value = p;
            }
        }
    });
}

impl App {
    fn add_dialog(&mut self, ui: &mut Ui) -> bool {
        let t = self.theme;
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 236.), Sense::hover());
        let mut close = false;
        // The parent measures only this rectangle. Neither tab can change the modal bounds.
        let mut contents = ui.new_child(
            UiBuilder::new()
                .max_rect(rect)
                .layout(Layout::top_down(Align::Min)),
        );
        contents.set_clip_rect(rect);
        let ui = &mut contents;
        ui.heading("Add a skill source");
        ui.add_space(4.);
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.add_git, false, "Local folder");
            ui.selectable_value(&mut self.add_git, true, "GitHub repository");
        });
        ui.add_space(4.);
        let git = self.add_git;
        ui.label(if git {
            "Repository"
        } else {
            "Skill or bundle folder"
        });
        let value = if git {
            &mut self.repo_value
        } else {
            &mut self.add_value
        };
        let (row, _) = ui.allocate_exact_size(
            vec2(rect.width(), crate::style::CONTROL_HEIGHT),
            Sense::hover(),
        );
        let mut field = row;
        if !git {
            field.max.x -= 100.;
        }
        ui.place(
            field,
            crate::style::text_field(value)
                .desired_width(0.)
                .hint_text(if git {
                    "owner/repository"
                } else {
                    "Folder containing SKILL.md"
                }),
        );
        if !git
            && ui
                .place(
                    Rect::from_min_max(pos2(row.right() - 92., row.top()), row.max),
                    Button::new("Browse…"),
                )
                .clicked()
            && let Some(path) = rfd::FileDialog::new().pick_folder()
        {
            *value = path.display().to_string();
        }
        t.sub(
            ui,
            if git {
                "Clones the repository to your local source cache."
            } else {
                "Uses the skill files in their current folder."
            },
        );
        let value = value.trim().to_owned();
        let footer = Rect::from_min_max(
            pos2(rect.left(), rect.bottom() - crate::style::CONTROL_HEIGHT),
            rect.max,
        );
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(footer)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.add_enabled_ui(!self.busy && !value.is_empty(), |ui| {
                    if t.primary(ui, "Add source").clicked() {
                        let task = if git {
                            Task::AddGit(value)
                        } else {
                            Task::AddLocal(value.into())
                        };
                        self.start(ui.ctx(), "Adding source", task);
                        close = true;
                    }
                });
                if ui.button("Cancel").clicked() {
                    close = true;
                }
            },
        );
        close
    }
    pub fn categories_page(&mut self, ui: &mut Ui) {
        let t = self.theme;
        ui.set_max_width(ui.available_width().min(800.));
        ScrollArea::vertical()
            .id_salt("edit-categories")
            .show(ui, |ui| {
                let mut shift = None;
                let mut remove = None;
                let count = self.draft.categories.items.len();
                t.frame().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    for (index, cat) in self.draft.categories.items.iter_mut().enumerate() {
                        ui.push_id(&cat.id, |ui| {
                            ui.horizontal(|ui| {
                                ui.color_edit_button_srgb(&mut cat.color)
                                    .on_hover_text("Change tag color");
                                let width = (ui.available_width() - 180.).clamp(90., 340.);
                                ui.add_sized(
                                    [width, crate::style::CONTROL_HEIGHT],
                                    crate::style::text_field(&mut cat.name).char_limit(48),
                                );
                                if ui
                                    .add_enabled(index > 0, Button::new("↑"))
                                    .on_hover_text("Move up")
                                    .clicked()
                                {
                                    shift = Some((index, index - 1));
                                }
                                if ui
                                    .add_enabled(index + 1 < count, Button::new("↓"))
                                    .on_hover_text("Move down")
                                    .clicked()
                                {
                                    shift = Some((index, index + 1));
                                }
                                if ui
                                    .add_enabled(
                                        cat.id != crate::categories::UNASSIGNED,
                                        Button::new("Remove"),
                                    )
                                    .clicked()
                                {
                                    remove = Some(cat.id.clone());
                                }
                            });
                        });
                    }
                    if ui.button("+  New category").clicked() {
                        self.draft.categories.create();
                    }
                });
                if let Some((a, b)) = shift {
                    self.draft.categories.items.swap(a, b);
                }
                if let Some(id) = remove {
                    self.draft.categories.delete(&id);
                }
                ui.horizontal(|ui| {
                    ui.add_enabled_ui(!self.busy, |ui| {
                        if t.primary(ui, "Save categories").clicked() {
                            let mut cfg = self.cfg.clone();
                            cfg.categories = self.draft.categories.clone();
                            for c in &mut cfg.categories.items {
                                c.name = c.name.trim().to_owned();
                            }
                            match cfg.categories.validate() {
                                Ok(()) => {
                                    self.start(ui.ctx(), "Saving categories", Task::save(cfg))
                                }
                                Err(e) => {
                                    self.error = true;
                                    self.status = e.to_string();
                                }
                            }
                        }
                    });
                    if ui.button("Discard edits").clicked() {
                        self.open_page(Page::Categories);
                    }
                });
                if self.error {
                    ui.colored_label(t.warn, &self.status);
                }
            });
    }
    pub fn sources(&mut self, ui: &mut Ui) {
        let t = self.theme;
        ScrollArea::vertical().id_salt("sources-list").show(ui, |ui| {
            t.frame().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    t.caption(ui, "SKILL COLLECTIONS");
                    if ui.add_enabled(!self.busy, Button::new("Add collection…")).clicked() {
                        self.dialog = Some(Dialog::Collection(String::new()));
                    }
                });
                if self.cfg.collections.is_empty() {
                    t.sub(ui, "Add a folder of skills or package catalogs.");
                }
                for root in self.cfg.collections.clone() {
                    ui.separator();
                    ui.label(RichText::new(root.display().to_string()).monospace());
                    let count = self.lib.packages.iter().filter(|p| p.collection.as_ref() == Some(&root)).count();
                    ui.horizontal(|ui| {
                        t.sub(
                            ui,
                            format!(
                                "{count} package{}",
                                if count == 1 {
                                    ""
                                } else {
                                    "s"
                                }
                            ),
                        );
                        if ui.add_enabled(!self.busy, Button::new("Remove")).on_hover_text("Remove this collection from the library").clicked() {
                            let mut next = self.cfg.clone();
                            next.collections.retain(|r| r != &root);
                            self.start(ui.ctx(), "Removing collection", Task::save(next));
                        }
                    });
                }
            });
            ui.add_space(8.);
            t.caption(ui, "REGISTERED SOURCES");
            if self.cfg.sources.is_empty() {
                t.frame().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.strong("No additional sources");
                    t.sub(ui, "Add a GitHub repository or a local folder containing SKILL.md.");
                });
            }
            for source in self.cfg.sources.clone() {
                t.frame().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let p = self.lib.packages.iter().find(|p| p.repo == source.path);
                    let name = p.map(title).unwrap_or_else(|| source.path.file_name().unwrap_or_default().to_string_lossy().into_owned());
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(17.), Sense::hover());
                        style::icon(ui.painter(), r, Icon::Folder, t.accent);
                        ui.strong(name);
                    });
                    if let Some(g) = p.and_then(|p| p.git.as_ref()) {
                        ui.hyperlink_to(&g.slug, format!("https://github.com/{}", g.slug));
                    }
                    t.sub(ui, source.path.display().to_string());
                    if ui.add_enabled(!self.busy, Button::new("Forget source")).on_hover_text("Remove this entry from the library. Its checkout and installation stay on disk.").clicked() {
                        let mut next = self.cfg.clone();
                        next.sources.retain(|s| s != &source);
                        self.start(ui.ctx(), "Removing source entry", Task::save(next));
                    }
                });
            }
        });
    }
    pub fn settings(&mut self, ui: &mut Ui) {
        let t = self.theme;
        ScrollArea::vertical().id_salt("settings").show(ui, |ui| {
            ui.set_max_width(ui.available_width().min(780.));
            t.frame().show(ui, |ui| {
                ui.set_width(ui.available_width());
                t.caption(ui, "INSTALLATION PROFILE");
                folder_field(ui, "Shared agents root", &mut self.draft.roots.agents);
                folder_field(
                    ui,
                    "Claude configuration root",
                    &mut self.draft.roots.claude,
                );
                folder_field(ui, "Codex configuration root", &mut self.draft.roots.codex);
                ui.strong("OpenCode configuration file");
                let mut open = self.draft.opencode_config.display().to_string();
                if ui
                    .add(crate::style::text_field(&mut open).desired_width(ui.available_width()))
                    .changed()
                {
                    self.draft.opencode_config = PathBuf::from(open);
                }
            });
            ui.add_space(4.);
            t.frame().show(ui, |ui| {
                ui.set_width(ui.available_width());
                t.caption(ui, "APPEARANCE");
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.draft.light, false, "Dark");
                    ui.selectable_value(&mut self.draft.light, true, "Light");
                });
            });
            ui.add_space(6.);
            ui.add_enabled_ui(!self.busy, |ui| {
                if t.primary(ui, "Save settings").clicked() {
                    self.start(ui.ctx(), "Saving settings", Task::save(self.draft.clone()));
                }
            });
            ui.add_space(8.);
            ui.separator();
            ui.collapsing("Shared-skill permissions", |ui| self.reader_permissions(ui));
            ui.collapsing("Software license", |ui| {
                ui.add(
                    Label::new(include_str!("../LICENSE").trim_end())
                        .wrap()
                        .selectable(true),
                );
            });
        });
    }
    fn reader_permissions(&mut self, ui: &mut Ui) {
        let t = self.theme;
        t.sub(
            ui,
            "Choose which installed shared skills this reader can use.",
        );
        if self.draft.roots != self.cfg.roots
            || self.draft.opencode_config != self.cfg.opencode_config
        {
            t.sub(ui, "Save the installation profile to edit its permissions.");
            return;
        }
        if let Some(problem) = &self.lib.agent_error {
            ui.colored_label(t.warn, problem);
            return;
        }
        ui.horizontal(|ui| {
            for agent in crate::providers::Agent::ALL {
                ui.selectable_value(&mut self.rule_reader, agent, agent.label());
            }
        });
        ui.add(
            style::text_field(&mut self.rule_filter)
                .hint_text("Find an installed skill")
                .desired_width(ui.available_width()),
        );
        let filter = self.rule_filter.trim().to_lowercase();
        let mut change = None;
        ScrollArea::vertical()
            .id_salt("shared-reader-rules")
            .max_height(210.)
            .show(ui, |ui| {
                let mut found = false;
                for p in self.lib.packages.iter().filter(|p| p.removable()) {
                    for (name, targets) in &p.coverage {
                        if !name.to_lowercase().contains(&filter)
                            || !p
                                .locations
                                .get(name)
                                .is_some_and(|slot| slot.shared == crate::locations::Entry::Managed)
                        {
                            continue;
                        }
                        found = true;
                        let external = p
                            .external
                            .get(name)
                            .is_some_and(|v| v.get(self.rule_reader));
                        let mut allow = external || targets.get(self.rule_reader);
                        if ui
                            .add_enabled(!self.busy && !external, Checkbox::new(&mut allow, name))
                            .on_hover_text(if external {
                                "Access provided by a separate installation"
                            } else {
                                &p.id
                            })
                            .changed()
                        {
                            change = Some(Task::ReaderPermission {
                                owner: p.id.clone(),
                                name: name.clone(),
                                reader: self.rule_reader,
                                allow,
                            });
                        }
                    }
                }
                if !found {
                    t.sub(
                        ui,
                        if filter.is_empty() {
                            "No managed shared skills in this profile."
                        } else {
                            "No matching skills."
                        },
                    );
                }
            });
        if let Some(task) = change {
            self.start(ui.ctx(), "Updating shared-skill permission", task);
        }
    }

    pub fn activity(&mut self, ui: &mut Ui) {
        let t = self.theme;
        ScrollArea::vertical().id_salt("activity").show(ui, |ui| {
            t.frame().show(ui, |ui| {
                ui.set_width(ui.available_width());
                for s in &self.lib.warnings {
                    ui.colored_label(t.warn, s);
                    ui.separator();
                }
                for p in &self.lib.packages {
                    if let Some(reason) = &p.problem {
                        ui.strong(title(p));
                        ui.add(Label::new(reason).wrap().selectable(true));
                        ui.separator();
                    }
                }
                if self.log.is_empty()
                    && self.lib.warnings.is_empty()
                    && self.lib.packages.iter().all(|p| p.problem.is_none())
                {
                    t.sub(ui, "Activity will appear here as operations finish.");
                }
                for (i, s) in self.log.iter().rev().enumerate() {
                    if i > 0 {
                        ui.separator();
                    }
                    ui.add(
                        Label::new(RichText::new(s).size(13.))
                            .selectable(true)
                            .wrap(),
                    );
                }
            });
        });
    }

    pub fn dialogs(&mut self, ctx: &Context) {
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        let t = self.theme;
        let mut close = false;
        let response = Modal::new(Id::new("operation-dialog")).frame(t.frame().inner_margin(21)).show(ctx, |ui| {
            let wide = matches!(dialog, Dialog::Transfer(_));
            ui.set_width((ctx.content_rect().width() - 80.).min(if wide {
                710.
            } else {
                475.
            }));
            match &mut dialog {
                Dialog::Transfer(form) => {
                    close = self.transfer_dialog(ui, form);
                }
                Dialog::Add => {
                    close = self.add_dialog(ui);
                }
                Dialog::Collection(path) => {
                    ui.heading("Add a collection");
                    ui.label("Collection folder");
                    ui.horizontal(|ui| {
                        ui.add_sized([ui.available_width() - 100., crate::style::CONTROL_HEIGHT], crate::style::text_field(path).hint_text("Folder containing skills or catalogs"));
                        if ui.button("Browse…").clicked()
                            && let Some(p) = rfd::FileDialog::new().pick_folder()
                        {
                            *path = p.display().to_string();
                        }
                    });
                    ui.horizontal(|ui| {
                        if ui.add_enabled(!self.busy && !path.trim().is_empty(), Button::new("Add collection")).clicked() {
                            let mut cfg = self.cfg.clone();
                            let input = PathBuf::from(path.trim());
                            if !input.is_absolute() || !input.is_dir() {
                                self.status = "Choose an existing absolute collection folder".into();
                                self.error = true;
                            } else if cfg.collections.contains(&crate::settings::anchor(input.clone())) {
                                self.status = "This collection is already in your library".into();
                                self.error = true;
                            } else {
                                cfg.collections.push(input);
                                self.start(ctx, "Adding collection", Task::save(cfg));
                                close = true;
                            }
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                    if self.error {
                        ui.colored_label(t.warn, &self.status);
                    }
                }
                Dialog::Locations(changes) => {
                    let location = changes[0].location;
                    let enable = changes[0].enable;
                    ui.heading(location.action(enable));
                    let description = match (location, enable) {
                        (crate::locations::Location::SharedInstall, true) => "Install one shared copy of each selected skill.",
                        (crate::locations::Location::SharedInstall, false) => "Uninstall the selected shared files and their managed discovery links. Modified files are preserved.",
                        (crate::locations::Location::ClaudeLink, true) => "Create Claude discovery links. Missing shared copies will be installed first.",
                        (crate::locations::Location::ClaudeLink, false) => "Remove the selected Claude links. The skills stay in the shared folder.",
                    };
                    ui.label(description);
                    ScrollArea::vertical().id_salt("review-locations").max_height(230.).show(ui, |ui| {
                        for change in changes.iter_mut() {
                            ui.push_id(&change.package.id, |ui| {
                                ui.strong(title(&change.package));
                                for name in change.package.location_column(location).candidates {
                                    let mut selected = change.selected.contains(&name);
                                    if ui.checkbox(&mut selected, &name).changed() {
                                        if selected {
                                            change.selected.insert(name);
                                        } else {
                                            change.selected.remove(&name);
                                        }
                                    }
                                }
                            });
                        }
                    });
                    ui.separator();
                    let root = match location {
                        crate::locations::Location::SharedInstall => &self.cfg.roots.agents,
                        crate::locations::Location::ClaudeLink => &self.cfg.roots.claude,
                    };
                    t.sub(ui, root.join("skills").display().to_string());
                    ui.horizontal(|ui| {
                        ui.add_enabled_ui(!self.busy && changes.iter().any(|c| !c.selected.is_empty()), |ui| {
                            if t.primary(ui, location.action(enable)).clicked() {
                                let requests = std::mem::take(changes).into_iter()
                                    .filter(|change| !change.selected.is_empty())
                                    .collect();
                                self.start(ctx, "Updating skill locations", Task::Locations(requests));
                                close = true;
                            }
                        });
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                }
                Dialog::Assign(selection) => {
                    ui.heading("Assign category");
                    let mut choices = self.cfg.categories.list(&self.lib);
                    if !choices.iter().any(|c| c.id == crate::categories::UNASSIGNED) {
                        choices.push(self.cfg.categories.definition(crate::categories::UNASSIGNED));
                    }
                    ui.horizontal_wrapped(|ui| {
                        for c in choices {
                            if style::category_pill(ui, t, &c, false).clicked() {
                                let mut cfg = self.cfg.clone();
                                for (p, names) in selection.iter() {
                                    cfg.categories.assign(&p.id, names.as_ref(), &c.id);
                                }
                                self.start(ctx, "Saving category", Task::save(cfg));
                                close = true;
                            }
                        }
                    });
                    let inherited = if selection.iter().any(|(_, s)| s.is_some()) {
                        "Use package category"
                    } else {
                        "Use source category"
                    };
                    if ui.link(inherited).clicked() {
                        let mut cfg = self.cfg.clone();
                        for (p, names) in selection.iter() {
                            cfg.categories.inherit(&p.id, names.as_ref());
                        }
                        self.start(ctx, "Restoring category", Task::save(cfg));
                        close = true;
                    }
                    if ui.button("Manage categories…").clicked() {
                        self.open_page(Page::Categories);
                        close = true;
                    }
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                }
                Dialog::Detail => {
                    ScrollArea::vertical().max_height(ctx.content_rect().height() - 120.).show(ui, |ui| self.inspector(ui));
                    if ui.button("Close").clicked() {
                        close = true;
                    }
                }
                Dialog::Remove(selection) => {
                    ui.heading("Uninstall selection");
                    t.sub(ui, "Remove the selected installation records and their unchanged files across agents. Modified files and shared assets are preserved.");
                    ui.add_space(6.);
                    ScrollArea::vertical().id_salt("review-selection").max_height(190.).show(ui, |ui| {
                        for (p, names) in selection.iter() {
                            ui.strong(title(p));
                            if let Some(n) = names {
                                t.sub(ui, n.iter().cloned().collect::<Vec<_>>().join(", "));
                            } else {
                                t.sub(ui, format!("Entire package · {}", p.count_label()));
                            }
                        }
                    });
                    ui.separator();
                    t.caption(ui, "SHARED INSTALLATION");
                    ui.label(RichText::new(self.cfg.roots.agents.join("skills").display().to_string()).monospace());
                    ui.add_space(8.);
                    ui.horizontal(|ui| {
                        if t.primary(ui, "Uninstall").clicked() {
                            self.start(ctx, "Applying selection", Task::Uninstall(std::mem::take(selection)));
                            close = true;
                            self.selected.clear();
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                }
                Dialog::Update(items, sync) => {
                    ui.heading("Update GitHub sources");
                    t.sub(ui, "Fast-forward the selected sources to their tracked branches.");
                    ScrollArea::vertical().id_salt("update-checkouts").max_height((ctx.content_rect().height() - 280.).clamp(100., 325.)).show(ui, |ui| {
                        for item in items.iter_mut() {
                            let p = &item.package;
                            ui.push_id(&p.id, |ui| {
                                ui.strong(title(p));
                                match &item.review {
                                    Ok(review) if review.changes.is_empty() => {}
                                    Ok(review) => {
                                        if let Some(source) = &p.git {
                                            ui.add(Label::new(source.root.display().to_string()).wrap().selectable(true));
                                        }
                                        if review.missing_only {
                                            let files = crate::app::quantity(review.changes.len(), "missing file");
                                            ui.checkbox(&mut item.restore, format!("Restore {files} before updating"));
                                            t.sub(ui, "Restore these tracked paths from the current commit, then apply the upstream update.");
                                        } else {
                                            ui.colored_label(t.warn, "Local changes need review. Commit, stash, or move them, then reopen this update.");
                                        }
                                        ui.collapsing(format!("Changed paths ({})",review.changes.len()), |ui| {
                                            for row in &review.changes {
                                                ui.add(Label::new(RichText::new(String::from_utf8_lossy(row)).monospace()).wrap().selectable(true));
                                            }
                                        });
                                    }
                                    Err(error) => { ui.colored_label(t.warn, error); }
                                }
                            });
                        }
                    });
                    if items.iter().any(|item| item.package.removable()) {
                        ui.checkbox(sync, "Sync skills installed in this profile");
                        if *sync {
                            t.sub(ui, "Keeps each skill’s current agent selections.");
                        }
                    }
                    let ready = items.iter().filter(|item| item.ready()).count();
                    if ready < items.len() {
                        t.sub(ui, format!("{ready} ready to update · {} skipped", items.len() - ready));
                    }
                    ui.add_space(8.);
                    ui.horizontal(|ui| {
                        if ui.add_enabled_ui(ready > 0, |ui| t.primary(ui, "Update")).inner.clicked() {
                            let selected = std::mem::take(items).into_iter().filter(|item| item.ready()).collect();
                            self.start(ctx, "Updating sources", Task::Update(selected, *sync));
                            close = true;
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                }
            }
        });
        if !close && !response.should_close() && self.dialog.is_none() {
            self.dialog = Some(dialog);
        }
    }
}
