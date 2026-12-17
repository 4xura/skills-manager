use super::*;
use crate::install::{Action, change, receipts};
use crate::library::{Package, local_package};
use crate::locations::{Entry, Location};
use crate::settings::{Client, Roots, Settings};
use anyhow::Result;
use std::collections::BTreeSet;
use std::path::Path;

struct Fixture {
    _temp: tempfile::TempDir,
    dir: PathBuf,
    cfg: Settings,
}

#[test]
fn single_line_controls_center_text_at_native_and_scaled_sizes() {
    use eframe::egui::{CentralPanel, Context, RawInput};
    for scale in [1., 1.5] {
        let ctx = Context::default();
        ctx.set_pixels_per_point(scale);
        crate::style::Theme::new(false).apply(&ctx);
        let _ = ctx.run(RawInput::default(), |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                for value in ["", "A folder with spaces"] {
                    let mut text = value.to_owned();
                    let field = crate::style::text_field(&mut text)
                        .hint_text("Choose a path")
                        .show(ui);
                    let center = field.galley_pos.y + field.galley.size().y / 2.;
                    let rect = field.response.rect;
                    assert!(rect.height() >= crate::style::CONTROL_HEIGHT);
                    assert!((center - rect.center().y).abs() <= 1.);
                }
                assert!(ui.button("Select shown").rect.height() >= crate::style::CONTROL_HEIGHT);
            });
        });
    }
}

fn zip_request(f: &Fixture, packages: Vec<Package>) -> transfer::Export {
    transfer::Export {
        file: f.dir.join("library.zip"),
        packages,
        replace: false,
        skipped: vec![],
    }
}
fn load_request(file: &Path, destination: PathBuf, restore: bool) -> Result<transfer::Import> {
    let preview = transfer::preview(file)?;
    let ids = preview.packages.iter().map(|p| p.id.clone()).collect();
    Ok(transfer::Import {
        preview,
        ids,
        destination,
        restore,
    })
}
fn simple_zip(path: &Path, files: &[(&str, &[u8])]) -> Result<()> {
    use std::io::Write;
    let mut zip = zip::ZipWriter::new(fs::File::create(path)?);
    for &(name, bytes) in files {
        zip.start_file(
            name,
            zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored),
        )?;
        zip.write_all(bytes)?;
    }
    zip.finish()?;
    Ok(())
}

#[test]
fn damaged_payload_is_reported_without_leaving_a_partial_collection() -> Result<()> {
    let mut f = Fixture::new()?;
    let file = f.dir.join("damaged.zip");
    let content = b"unique payload to be verified";
    simple_zip(
        &file,
        &[
            ("writer/SKILL.md", b"---\nname: writer\n---\n"),
            ("writer/template", content),
        ],
    )?;
    let mut data = fs::read(&file)?;
    let offset = data
        .windows(content.len())
        .position(|s| s == content)
        .unwrap();
    data[offset] = b'X';
    fs::write(&file, data)?;
    let req = load_request(&file, f.dir.join("collection"), false)?;
    assert!(transfer::import(&mut f.cfg, &f.dir.join("data"), &req, |_| {}).is_err());
    assert!(!req.destination.exists() && f.cfg.collections.is_empty());
    Ok(())
}

#[test]
fn restore_conflict_is_a_partial_success_and_preserves_external_files() -> Result<()> {
    let mut a = Fixture::new()?;
    let src = a.source("source", "writer")?;
    library::add_local(&mut a.cfg, &src)?;
    let p = library::scan(&a.cfg).packages.remove(0);
    let names = BTreeSet::from(["writer".into()]);
    install::set_location(&a.cfg, &p, Location::SharedInstall, true, &names)?;
    let out = zip_request(&a, library::scan(&a.cfg).packages);
    transfer::export(&a.cfg, &out, |_| {})?;
    let mut b = Fixture::new()?;
    let occupied = b.path("skills/writer/SKILL.md");
    fs::create_dir_all(occupied.parent().unwrap())?;
    fs::write(&occupied, "Existing external file")?;
    let req = load_request(&out.file, b.dir.join("library"), true)?;
    let r = transfer::import(&mut b.cfg, &b.dir.join("state"), &req, |_| {})?;
    assert_eq!(r.completed.len(), 1);
    assert_eq!(r.failed.len(), 1);
    assert!(r.summary().contains("with errors"));
    assert_eq!(fs::read_to_string(occupied)?, "Existing external file");
    assert!(
        Settings::load(&b.dir.join("state"))?
            .collections
            .contains(&req.destination)
    );
    Ok(())
}

#[test]
fn adapter_sources_travel_without_transferring_or_running_the_host_helper() -> Result<()> {
    let mut a = Fixture::new()?;
    let root = a.dir.join("collection");
    let wrapper = root.join("Design/art");
    fs::create_dir_all(wrapper.join("art"))?;
    fs::write(wrapper.join("art/art.txt"), "drawing resources")?;
    fs::write(
        wrapper.join("install-catalog.json"),
        r#"{"entries":[{"id":"art","repo":"art","adapter":true}]}"#,
    )?;
    fs::create_dir_all(root.join(".installer"))?;
    fs::write(root.join(".installer/manage.py"), "fixture only")?;
    a.cfg.collections.push(root);
    let req = zip_request(&a, library::scan(&a.cfg).packages);
    transfer::export(&a.cfg, &req, |_| {})?;
    let mut b = Fixture::new()?;
    let input = load_request(&req.file, b.dir.join("new-library"), false)?;
    let r = transfer::import(&mut b.cfg, &b.dir.join("state"), &input, |_| {})?;
    assert_eq!(r.completed.len(), 1);
    assert!(r.notes.iter().any(|s| s.contains("adapter")));
    let p = library::scan(&b.cfg).packages.remove(0);
    assert_eq!(fs::read(p.repo.join("art.txt"))?, b"drawing resources");
    assert!(p.problem.unwrap().contains(".installer"));
    assert!(!input.destination.join(".installer").exists());
    Ok(())
}

#[test]
fn portable_zip_moves_resources_categories_and_optional_agent_selections() -> Result<()> {
    use crate::providers::Targets;
    let mut source = Fixture::new()?;
    let wrapper = source.dir.join("collection/Notes/writers");
    let repo = wrapper.join("writers");
    for name in ["outline", "proofread"] {
        source.source(
            &format!("collection/Notes/writers/writers/skills/{name}"),
            name,
        )?;
    }
    let outline = repo.join("skills/outline");
    fs::write(outline.join("run-check"), b"#!/bin/sh\nexit 0\n")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(outline.join("run-check"), fs::Permissions::from_mode(0o755))?;
    }
    fs::write(outline.join("guide.md"), "See RESOURCE_PATH")?;
    fs::write(outline.join(".env"), "private fixture")?;
    fs::create_dir(outline.join(".git"))?;
    fs::write(outline.join(".git/config"), "private fixture")?;
    fs::write(repo.join("LICENSE"), "test license")?;
    fs::write(repo.join("template.txt"), "shared template")?;
    fs::write(
        wrapper.join("install-catalog.json"),
        r#"{"entries":[{"id":"writers","repo":"writers","patterns":["skills/*/SKILL.md"],"extra_resources":[{"source":"template.txt","destination":"skill-resources/writers/template.txt"}],"text_replacements":{"RESOURCE_PATH":"{agents}/skill-resources/writers/template.txt"}}]}"#,
    )?;
    source.cfg.collections.push(source.dir.join("collection"));
    let p = library::scan(&source.cfg).packages.remove(0);
    source.cfg.categories.create();
    let cat = source.cfg.categories.items.last_mut().unwrap();
    cat.name = "Editorial".into();
    cat.color = [25, 162, 172];
    let id = cat.id.clone();
    source
        .cfg
        .categories
        .assign("writers", Some(&BTreeSet::from(["outline".into()])), &id);
    let target = Targets {
        codex: true,
        claude: true,
        opencode: false,
    };
    install::set_targets(
        &source.cfg,
        &p,
        &std::collections::BTreeMap::from([("outline".into(), target)]),
        false,
    )?;
    let request = zip_request(&source, library::scan(&source.cfg).packages);
    let out = transfer::export(&source.cfg, &request, |_| {})?;
    assert_eq!(out.completed.len(), 1);
    let zip = archive::Reader::open(&request.file)?;
    assert!(
        zip.members.iter().all(|m| !m.name.contains(".git")
            && !m.name.contains(".env")
            && !m.name.contains('\\'))
    );
    assert!(
        zip.members
            .iter()
            .any(|m| m.name.ends_with("/run-check") && m.executable)
    );
    // Optional exchange directory lets native Windows and Linux test runs consume each other's product.
    let mut input = request.file.clone();
    if let Some(dir) = std::env::var_os("SKILLS_MANAGER_TEST_EXCHANGE").map(PathBuf::from) {
        fs::copy(
            &request.file,
            dir.join(format!("{}.zip", std::env::consts::OS)),
        )?;
        let peer = dir.join(if cfg!(windows) {
            "linux.zip"
        } else {
            "windows.zip"
        });
        if peer.is_file() {
            input = peer;
        }
    }
    for restore in [false, true] {
        let mut dest = Fixture::new()?;
        let config = dest.dir.join("state");
        let req = load_request(&input, dest.dir.join("My migrated library"), restore)?;
        let report = transfer::import(&mut dest.cfg, &config, &req, |_| {})?;
        assert_eq!(report.completed.len(), 1);
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        let after = Settings::load(&config)?;
        let p = library::scan(&after).packages.remove(0);
        assert_eq!(p.skills.len(), 2);
        assert_eq!(p.id, "writers");
        assert_eq!(
            dest.cfg
                .categories
                .definition(dest.cfg.categories.skill(&p, "outline"))
                .color,
            [25, 162, 172]
        );
        assert_eq!(fs::read(p.repo.join("LICENSE"))?, b"test license");
        assert_eq!(
            fs::read(p.repo.join("skills/outline/guide.md"))?,
            b"See RESOURCE_PATH"
        );
        assert_eq!(p.recorded, restore);
        if restore {
            assert_eq!(p.coverage["outline"], target);
            assert!(!p.installed.contains("proofread"));
            assert_eq!(
                fs::read(dest.path("skill-resources/writers/template.txt"))?,
                b"shared template"
            );
            let guide = fs::read_to_string(dest.path("skills/outline/guide.md"))?;
            assert!(guide.contains(&settings::slash(&dest.cfg.roots.agents)));
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_ne!(
                    fs::metadata(dest.path("skills/outline/run-check"))?
                        .permissions()
                        .mode()
                        & 0o111,
                    0
                );
            }
        }
        let repeat = load_request(&input, dest.dir.join("again"), restore)?;
        assert_eq!(
            transfer::import(&mut dest.cfg, &config, &repeat, |_| {})?
                .skipped
                .len(),
            1
        );
        assert!(!repeat.destination.exists());
    }
    Ok(())
}

#[test]
fn plain_zip_selection_conflicts_and_import_rollback() -> Result<()> {
    let mut f = Fixture::new()?;
    let archive = f.dir.join("more.zip");
    let alpha = b"---\nname: alpha\n---\nA";
    let beta = b"---\nname: beta\n---\nB";
    simple_zip(
        &archive,
        &[
            ("download/skills/one/SKILL.md", alpha),
            ("download/skills/one/docs/demo/SKILL.md", b"example"),
            ("download/skills/two/SKILL.md", beta),
            ("download/skills/two/data.txt", b"beta asset"),
        ],
    )?;
    let mut req = load_request(&archive, f.dir.join("chosen"), false)?;
    assert_eq!(req.ids.len(), 2);
    req.ids = BTreeSet::from(["beta".into()]);
    let broken = f.dir.join("unwritable");
    fs::write(&broken, "a file")?;
    assert!(transfer::import(&mut f.cfg, &broken, &req, |_| {}).is_err());
    assert!(!req.destination.exists() && f.cfg.collections.is_empty());
    fs::create_dir(&req.destination)?;
    fs::write(req.destination.join("mine"), "untouched")?;
    assert!(transfer::import(&mut f.cfg, &f.dir.join("config"), &req, |_| {}).is_err());
    assert_eq!(fs::read(req.destination.join("mine"))?, b"untouched");
    req.destination = f.dir.join("fresh");
    let report = transfer::import(&mut f.cfg, &f.dir.join("config"), &req, |_| {})?;
    assert_eq!(report.completed, ["beta"]);
    let p = library::scan(&f.cfg).packages.remove(0);
    assert_eq!(fs::read(p.repo.join("data.txt"))?, b"beta asset");
    assert!(!req.destination.join("Packages/alpha").exists());
    Ok(())
}

#[test]
fn rejects_invalid_changed_and_nonportable_zips_before_publication() -> Result<()> {
    let mut f = Fixture::new()?;
    let file = f.dir.join("archive.zip");
    fs::write(&file, "incomplete")?;
    assert!(transfer::preview(&file).is_err());
    let manifest = b"---\nname: notes\n---\n";
    simple_zip(&file, &[("SKILL.md", manifest)])?;
    let req = load_request(&file, f.dir.join("new"), false)?;
    simple_zip(&file, &[("SKILL.md", manifest), ("new.txt", b"updated")])?;
    assert!(transfer::import(&mut f.cfg, &f.dir.join("data"), &req, |_| {}).is_err());
    assert!(!req.destination.exists());
    for name in [
        "../bad",
        "/absolute",
        "C:/file",
        "folder\\file",
        "CON.txt",
        "foo?/bar",
        "a./b",
        "x:stream",
    ] {
        assert!(archive::portable(name).is_err(), "{name}");
    }
    simple_zip(
        &file,
        &[
            ("SKILL.md", manifest),
            ("Refs/note", b"a"),
            ("refs/other", b"b"),
        ],
    )?;
    assert!(transfer::preview(&file).is_err());
    simple_zip(
        &file,
        &[(
            "skills-manager.json",
            br#"{"format":"skills-manager-library","version":99,"packages":[]}"#,
        )],
    )?;
    assert!(transfer::preview(&file).is_err());
    Ok(())
}

#[test]
fn failed_export_preserves_existing_zip_and_reports_invalid_input_in_ui_job() -> Result<()> {
    let mut f = Fixture::new()?;
    let src = f.source("notes", "notes")?;
    library::add_local(&mut f.cfg, &src)?;
    let mut req = zip_request(&f, library::scan(&f.cfg).packages);
    fs::write(&req.file, b"previous export")?;
    assert!(transfer::export(&f.cfg, &req, |_| {}).is_err());
    req.replace = true;
    fs::remove_file(src.join("SKILL.md"))?;
    assert!(transfer::export(&f.cfg, &req, |_| {}).is_err());
    assert_eq!(fs::read(&req.file)?, b"previous export");
    let rx = jobs::start(
        &eframe::egui::Context::default(),
        f.cfg.clone(),
        f.dir.join("state"),
        jobs::Task::InspectZip(req.file),
    );
    assert!(rx.into_iter().any(|e| matches!(e,jobs::Event::TransferReport(r) if r.summary()=="Import failed" && !r.failed.is_empty())));
    Ok(())
}
impl Fixture {
    fn new() -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let dir = dunce::canonicalize(temp.path())?;
        let cfg = Settings {
            collections: vec![],
            categories: Default::default(),
            opencode_config: dir.join("opencode/opencode.jsonc"),
            sources: vec![],
            client: Client::All,
            light: false,
            roots: Roots {
                agents: dir.join("shared agents"),
                claude: dir.join("claude"),
                codex: dir.join("codex"),
                opencode: None,
            },
        };
        Ok(Self {
            _temp: temp,
            dir,
            cfg,
        })
    }
    fn source(&self, at: &str, name: &str) -> Result<PathBuf> {
        let p = self.dir.join(at);
        fs::create_dir_all(&p)?;
        fs::write(
            p.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: A local writing tool\n---\n# Writing\n"),
        )?;
        Ok(p)
    }
    fn path(&self, rel: &str) -> PathBuf {
        self.cfg.roots.agents.join(rel)
    }
    fn change(
        &self,
        p: &Package,
        action: Action,
        only: Option<&BTreeSet<String>>,
    ) -> Result<String> {
        change(&self.cfg, p, action, only)
    }
}

#[test]
fn location_controls_use_one_shared_copy_and_leave_agent_policies_alone() -> Result<()> {
    let mut f = Fixture::new()?;
    let source = f.source("writing-kit", "writer")?;
    library::add_local(&mut f.cfg, &source)?;
    let codex = f.cfg.roots.codex.join("config.toml");
    let open = &f.cfg.opencode_config;
    fs::create_dir_all(codex.parent().unwrap())?;
    fs::create_dir_all(open.parent().unwrap())?;
    let codex_rules = "[[skills.config]]\nname = \"writer\"\nenabled = false\n";
    let open_rules =
        "{\n // keep my settings\n \"permission\":{\"skill\":{\"writer\":\"deny\"}}\n}";
    fs::write(&codex, codex_rules)?;
    fs::write(open, open_rules)?;
    let names = BTreeSet::from(["writer".to_owned()]);
    let p = library::scan(&f.cfg).packages.remove(0);
    install::set_location(&f.cfg, &p, Location::SharedInstall, true, &names)?;
    let shared = f.path("skills/writer/SKILL.md");
    let identity = same_file::Handle::from_path(&shared)?;
    let p = library::scan(&f.cfg).packages.remove(0);
    assert_eq!(p.location_column(Location::SharedInstall).present, 1);
    assert_eq!(p.location_column(Location::ClaudeLink).present, 0);
    assert!(!p.coverage["writer"].any());
    let link = f.cfg.roots.claude.join("skills/writer");
    for _ in 0..2 {
        install::set_location(&f.cfg, &p, Location::ClaudeLink, true, &names)?;
        assert!(same_file::is_same_file(&shared, link.join("SKILL.md"))?);
        assert_eq!(
            library::scan(&f.cfg).packages[0].locations["writer"].claude,
            Entry::Managed
        );
    }
    install::set_location(&f.cfg, &p, Location::ClaudeLink, false, &names)?;
    assert!(!link.exists());
    assert_eq!(identity, same_file::Handle::from_path(&shared)?);
    assert_eq!(fs::read_to_string(&codex)?, codex_rules);
    assert_eq!(fs::read_to_string(open)?, open_rules);
    drop(identity);
    install::set_location(&f.cfg, &p, Location::SharedInstall, false, &names)?;
    assert!(!shared.exists());
    Ok(())
}

#[test]
fn reader_permission_and_sync_preserve_other_readers_and_unselected_skills() -> Result<()> {
    use crate::providers::Agent;
    let mut f = Fixture::new()?;
    let alpha = f.source("kit/skills/alpha", "alpha")?;
    let beta = f.source("kit/skills/beta", "beta")?;
    library::add_local(&mut f.cfg, &f.dir.join("kit"))?;
    let p = library::scan(&f.cfg).packages.remove(0);
    let all = p.unit_names();
    let one = BTreeSet::from(["alpha".into()]);
    install::set_location(&f.cfg, &p, Location::SharedInstall, true, &all)?;
    install::set_location(&f.cfg, &p, Location::ClaudeLink, true, &one)?;
    for reader in [Agent::Codex, Agent::OpenCode] {
        install::set_reader_access(&f.cfg, &p.id, "alpha", reader, true)?;
    }
    install::set_reader_access(&f.cfg, &p.id, "alpha", Agent::Codex, false)?;
    let p = library::scan(&f.cfg).packages.remove(0);
    let before = p.coverage["alpha"];
    assert!(!before.codex && before.opencode && before.claude);
    fs::write(alpha.join("notes.txt"), "new content")?;
    fs::write(beta.join("notes.txt"), "unselected")?;
    install::sync_selection(&f.cfg, &p, &one)?;
    assert_eq!(
        fs::read_to_string(f.cfg.roots.claude.join("skills/alpha/notes.txt"))?,
        "new content"
    );
    assert!(!f.path("skills/beta/notes.txt").exists());
    assert_eq!(library::scan(&f.cfg).packages[0].coverage, p.coverage);
    install::set_location(&f.cfg, &p, Location::SharedInstall, false, &one)?;
    assert!(install::sync_selection(&f.cfg, &p, &one).is_err());
    assert!(install::set_reader_access(&f.cfg, &p.id, "alpha", Agent::Codex, true).is_err());
    assert!(!f.path("skills/alpha/SKILL.md").exists());
    Ok(())
}

#[test]
fn updates_count_existing_skills_without_taking_ownership() -> Result<()> {
    use crate::library::InstallStatus;
    let mut f = Fixture::new()?;
    for name in ["outline", "review"] {
        f.source(&format!("kit/skills/{name}"), name)?;
    }
    let other = f.source("other", "notes")?;
    library::add_local(&mut f.cfg, &f.dir.join("kit"))?;
    library::add_local(&mut f.cfg, &other)?;
    for p in library::scan(&f.cfg).packages {
        f.change(&p, Action::Install, None)?;
    }
    let kit = || {
        library::scan(&f.cfg)
            .packages
            .into_iter()
            .find(|p| p.repo.ends_with("kit"))
            .unwrap()
    };
    let before = kit();
    let owned = before.installed.clone();
    let other_content = fs::read(f.path("skills/notes/SKILL.md"))?;
    let added = f.source("kit/skills/notes", "notes")?;
    fs::write(
        added.join("SKILL.md"),
        "---\nname: notes\ndescription: Different source\n---\n",
    )?;
    let current = kit();
    assert_eq!(current.state(), "Installed");
    assert_eq!(current.present_count(), 3);
    assert_eq!(current.installed, owned);
    assert_eq!(current.skill_status("notes"), InstallStatus::External);
    for location in Location::ALL {
        let column = current.location_column(location);
        assert_eq!((column.present, column.total), (3, 3));
        assert!(!column.candidates.contains("notes"));
    }
    let mut all = owned.clone();
    app::refresh_selection(&mut all, &before, &current);
    assert_eq!(all, current.unit_names());
    let mut subset = BTreeSet::from(["review".to_owned()]);
    app::refresh_selection(&mut subset, &before, &current);
    assert_eq!(subset, BTreeSet::from(["review".to_owned()]));
    jobs::sync_installed(&f.cfg, &before, &current)?;
    assert_eq!(kit().installed, owned);
    assert_eq!(fs::read(f.path("skills/notes/SKILL.md"))?, other_content);
    f.source("kit/skills/new", "new")?;
    let partial = kit();
    assert_eq!(partial.install_status(), InstallStatus::Partial);
    assert_eq!(partial.present_count(), 3);
    assert_eq!(partial.skill_status("new"), InstallStatus::Available);
    fs::remove_file(f.path("skills/outline/SKILL.md"))?;
    assert_eq!(kit().install_status(), InstallStatus::Incomplete);
    Ok(())
}

#[test]
fn mixed_bundles_count_disk_locations_and_linking_installs_missing_skills() -> Result<()> {
    let mut f = Fixture::new()?;
    for n in ["alpha", "beta", "gamma"] {
        f.source(&format!("kit/skills/{n}"), n)?;
    }
    library::add_local(&mut f.cfg, &f.dir.join("kit"))?;
    let p = library::scan(&f.cfg).packages.remove(0);
    let one = |name: &str| BTreeSet::from([name.to_owned()]);
    install::set_location(&f.cfg, &p, Location::SharedInstall, true, &one("alpha"))?;
    install::set_location(&f.cfg, &p, Location::ClaudeLink, true, &one("beta"))?;
    let p = library::scan(&f.cfg).packages.remove(0);
    let shared = p.location_column(Location::SharedInstall);
    let claude = p.location_column(Location::ClaudeLink);
    assert_eq!((shared.present, shared.total, shared.enable), (2, 3, true));
    assert_eq!(shared.candidates, one("gamma"));
    assert_eq!((claude.present, claude.total, claude.enable), (1, 3, true));
    assert_eq!(
        claude.candidates,
        BTreeSet::from(["alpha".into(), "gamma".into()])
    );
    install::set_location(&f.cfg, &p, Location::SharedInstall, false, &one("beta"))?;
    assert!(!f.cfg.roots.claude.join("skills/beta").exists());
    assert!(f.path("skills/alpha/SKILL.md").exists());
    Ok(())
}

#[test]
fn recorded_claude_variant_can_be_relinked_without_creating_another_copy() -> Result<()> {
    use sha2::{Digest, Sha256};
    let mut f = Fixture::new()?;
    let source = f.source("source", "writer")?;
    library::add_local(&mut f.cfg, &source)?;
    let p = library::scan(&f.cfg).packages.remove(0);
    let variant = f.path("skill-variants/writer/claude");
    fs::create_dir_all(&variant)?;
    let raw = b"---\nname: writer\ndescription: Claude variant\n---\n";
    fs::write(variant.join("SKILL.md"), raw)?;
    let record = serde_json::json!({"version":1,"owner":p.id,"roots":f.cfg.roots,"dirs":[],"links":[],
        "files":[{"root":"agents","path":"skill-variants/writer/claude/SKILL.md","sha256":format!("{:x}",Sha256::digest(raw))}]});
    settings::save_json(
        &f.path(&format!("install-manifests/{}.json", p.id)),
        &record,
    )?;
    let names = BTreeSet::from(["writer".to_owned()]);
    install::set_location(&f.cfg, &p, Location::ClaudeLink, true, &names)?;
    let now = library::scan(&f.cfg).packages.remove(0);
    assert_eq!(now.locations["writer"].shared, Entry::Missing);
    assert_eq!(now.locations["writer"].claude, Entry::Managed);
    assert!(same_file::is_same_file(
        variant.join("SKILL.md"),
        f.cfg.roots.claude.join("skills/writer/SKILL.md")
    )?);
    install::set_location(&f.cfg, &now, Location::ClaudeLink, false, &names)?;
    assert_eq!(fs::read(variant.join("SKILL.md"))?, raw);
    Ok(())
}

#[test]
fn standalone_claude_folder_and_unowned_shared_files_are_distinguished() -> Result<()> {
    let mut f = Fixture::new()?;
    let src = f.source("source", "writer")?;
    library::add_local(&mut f.cfg, &src)?;
    for root in [&f.cfg.roots.agents, &f.cfg.roots.claude] {
        let dir = root.join("skills/writer");
        fs::create_dir_all(&dir)?;
        fs::copy(src.join("SKILL.md"), dir.join("SKILL.md"))?;
    }
    // Location reporting does not depend on successful parsing of agent policies.
    fs::create_dir_all(&f.cfg.roots.codex)?;
    fs::write(f.cfg.roots.codex.join("config.toml"), "[broken")?;
    let lib = library::scan(&f.cfg);
    assert!(lib.agent_error.is_some());
    let p = &lib.packages[0];
    assert_eq!(p.state(), "External");
    assert_eq!(p.locations["writer"].shared, Entry::External);
    assert_eq!(p.locations["writer"].claude, Entry::Occupied);
    assert_eq!(p.location_column(Location::ClaudeLink).present, 0);
    assert!(
        p.location_column(Location::SharedInstall)
            .candidates
            .is_empty()
    );
    let names = BTreeSet::from(["writer".to_owned()]);
    assert!(install::set_location(&f.cfg, p, Location::ClaudeLink, true, &names).is_err());
    assert!(install::set_location(&f.cfg, p, Location::SharedInstall, false, &names).is_err());
    assert!(f.cfg.roots.claude.join("skills/writer/SKILL.md").is_file());
    Ok(())
}

#[test]
fn a_shared_skill_survives_disabling_every_agent_and_can_still_update() -> Result<()> {
    use crate::providers::Targets;
    let mut f = Fixture::new()?;
    let source = f.source("source", "writer")?;
    library::add_local(&mut f.cfg, &source)?;
    let pkg = library::scan(&f.cfg).packages.remove(0);
    let request = |t| std::collections::BTreeMap::from([("writer".to_owned(), t)]);
    install::set_targets(&f.cfg, &pkg, &request(Targets::ALL), false)?;
    let pkg = library::scan(&f.cfg).packages.remove(0);
    install::set_targets(&f.cfg, &pkg, &request(Targets::default()), false)?;
    let before = library::scan(&f.cfg).packages.remove(0);
    assert_eq!(before.locations["writer"].shared, Entry::Managed);
    assert!(!before.coverage["writer"].any());
    let updated = "---\nname: writer\ndescription: Updated\n---\nNew content.\n";
    fs::write(source.join("SKILL.md"), updated)?;
    let fresh = library::scan(&f.cfg).packages.remove(0);
    jobs::sync_installed(&f.cfg, &before, &fresh)?;
    assert!(fs::read_to_string(f.path("skills/writer/SKILL.md"))?.contains("New content."));
    let after = library::scan(&f.cfg).packages.remove(0);
    assert_eq!(after.locations["writer"].shared, Entry::Managed);
    assert!(!after.coverage["writer"].any());
    Ok(())
}

#[test]
fn local_install_links_reruns_and_preserves_edits_on_uninstall() -> Result<()> {
    let f = Fixture::new()?;
    let source = f.source("my source", "writer")?;
    fs::write(source.join("notes.txt"), "original")?;
    fs::create_dir_all(source.join("empty"))?;
    let p = local_package(&source)?;
    let raw = fs::read(source.join("SKILL.md"))?;
    f.change(&p, Action::Install, None)?;
    let entry = f.cfg.roots.claude.join("skills/writer");
    assert!(settings::is_link(&entry)?);
    assert_eq!(
        dunce::canonicalize(&entry)?,
        dunce::canonicalize(f.path("skills/writer"))?
    );
    f.change(&p, Action::Install, None)?;
    assert_eq!(fs::read(source.join("SKILL.md"))?, raw);
    let notes = f.path("skills/writer/notes.txt");
    fs::write(&notes, "edited by user")?;
    fs::write(f.path("skills/writer/mine.txt"), "untracked")?;
    assert!(f.change(&p, Action::Install, None).is_err());
    assert!(f.change(&p, Action::Remove, None)?.contains("Preserved 1"));
    assert!(!entry.exists());
    assert_eq!(fs::read_to_string(&notes)?, "edited by user");
    assert!(f.path("skills/writer/mine.txt").is_file());
    assert!(!f.path("skills/writer/SKILL.md").exists());
    fs::remove_file(notes)?;
    f.change(&p, Action::Remove, None)?;
    assert!(!f.path(&format!("install-manifests/{}.json", p.id)).exists());
    Ok(())
}

#[test]
fn catalog_follows_a_relocated_skill_bundle_and_preserves_its_installed_selection() -> Result<()> {
    let mut f = Fixture::new()?;
    let collection = f.dir.join("collection");
    let wrapper = collection.join("design/writer");
    let repo = wrapper.join("checkout");
    let source = f.source(
        "collection/design/writer/checkout/skills/outline",
        "outline",
    )?;
    let catalog = wrapper.join("install-catalog.json");
    let recipe = |pattern: &str| {
        serde_json::json!({"entries":[{"id":"writer","repo":"checkout","patterns":[pattern]}]})
            .to_string()
    };
    fs::write(&catalog, recipe("skills/*/SKILL.md"))?;
    f.cfg.collections.push(collection);
    let before = library::scan(&f.cfg).packages.remove(0);
    let one = BTreeSet::from(["outline".to_owned()]);
    install::set_location(&f.cfg, &before, Location::ClaudeLink, true, &one)?;
    let nested = repo.join("plugins/editor/skills");
    fs::create_dir_all(&nested)?;
    fs::rename(source, nested.join("outline"))?;
    f.source(
        "collection/design/writer/checkout/plugins/editor/skills/proofread",
        "proofread",
    )?;
    f.source(
        "collection/design/writer/checkout/examples/sample",
        "sample",
    )?;
    fs::create_dir_all(repo.join(".claude-plugin"))?;
    let market = repo.join(".claude-plugin/marketplace.json");
    let plugins = serde_json::json!({"plugins":[{"source":"./plugins/editor"}]});
    fs::write(&market, plugins.to_string())?;
    let found = library::scan(&f.cfg).packages.remove(0);
    assert!(found.problem.is_none());
    assert_eq!(found.state(), "Partial");
    assert_eq!(found.installed, one);
    assert_eq!(
        found
            .skills
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>(),
        ["outline", "proofread"]
    );
    assert_eq!(
        crate::settings::slash(&found.skills[0].relative),
        "plugins/editor/skills/outline"
    );
    install::sync_selection(&f.cfg, &found, &one)?;
    assert!(f.cfg.roots.claude.join("skills/outline/SKILL.md").is_file());
    assert!(!f.path("skills/proofread").exists());

    fs::write(&catalog, recipe("skills/specific/SKILL.md"))?;
    let broken = library::scan(&f.cfg).packages.remove(0);
    assert!(
        broken
            .problem
            .as_ref()
            .unwrap()
            .contains("skills/specific/SKILL.md")
    );
    assert_eq!(broken.count_label(), "1 recorded");
    assert!(jobs::sync_installed(&f.cfg, &found, &broken).is_err());
    assert!(f.path("skills/outline/SKILL.md").exists());
    let rx = jobs::start(
        &eframe::egui::Context::default(),
        f.cfg.clone(),
        f.dir.join("state"),
        jobs::Task::Scan,
    );
    assert!(
        rx.into_iter()
            .any(|e| matches!(e, jobs::Event::Finished(Ok(m)) if m.contains("1 issue")))
    );

    fs::write(&catalog, recipe("skills/*/SKILL.md"))?;
    for entries in [
        serde_json::json!([{"source":"./plugins/editor"},{"source":"./examples"}]),
        serde_json::json!([{"source":"./../outside"}]),
        serde_json::json!([{"source":{"url":"https://example.invalid/repo"}}]),
    ] {
        fs::write(&market, serde_json::json!({"plugins":entries}).to_string())?;
        let p = library::scan(&f.cfg).packages.remove(0);
        assert!(p.problem.is_some() && p.skills.is_empty());
    }
    Ok(())
}

#[test]
fn catalog_subset_shares_resources_and_removes_stale_owned_files() -> Result<()> {
    let mut f = Fixture::new()?;
    let base = "collection/5-design/design/design";
    let alpha = f.source(&format!("{base}/skills/alpha"), "alpha")?;
    f.source(&format!("{base}/skills/beta"), "beta")?;
    fs::write(alpha.join("old.txt"), "old")?;
    fs::write(f.dir.join(base).join("LICENSE"), "license")?;
    fs::write(
        f.dir
            .join(base)
            .parent()
            .unwrap()
            .join("install-catalog.json"),
        r#"{"entries":[{"id":"design","repo":"design","patterns":["skills/*/SKILL.md"],"extra_resources":[{"source":"LICENSE","destination":"skill-resources/design/LICENSE"}]}]}"#,
    )?;
    f.cfg.collections = vec![f.dir.join("collection")];
    f.cfg.client = Client::OpenCode;
    let lib = library::scan(&f.cfg);
    assert!(lib.warnings.is_empty());
    let p = &lib.packages[0];
    let first = BTreeSet::from(["alpha".into()]);
    f.change(p, Action::Install, Some(&first))?;
    assert!(!f.cfg.roots.claude.exists());
    assert!(f.path("skills/alpha/SKILL.md").exists());
    assert!(!f.path("skills/beta").exists());
    assert_eq!(library::scan(&f.cfg).packages[0].state(), "Partial");
    assert!(f.path("skill-resources/design/LICENSE").is_file());
    fs::remove_file(alpha.join("old.txt"))?;
    f.change(p, Action::Install, None)?;
    assert!(!f.path("skills/alpha/old.txt").exists());
    f.change(p, Action::Remove, Some(&first))?;
    assert!(!f.path("skills/alpha").exists());
    assert!(f.path("skills/beta/SKILL.md").is_file());
    assert!(f.path("skill-resources/design/LICENSE").exists());
    f.change(p, Action::Remove, None)?;
    assert!(!f.path("skill-resources/design").exists());
    Ok(())
}

#[test]
fn co_owned_files_survive_removal_and_conflicting_replacements() -> Result<()> {
    let f = Fixture::new()?;
    let a = local_package(&f.source("first", "writer")?)?;
    let b = local_package(&f.source("second", "writer")?)?;
    f.change(&a, Action::Install, None)?;
    f.change(&b, Action::Install, None)?;
    fs::write(b.repo.join("SKILL.md"), "---\nname: writer\n---\nnew body")?;
    assert!(f.change(&b, Action::Install, None).is_err());
    f.change(&a, Action::Remove, None)?;
    assert!(f.cfg.roots.claude.join("skills/writer/SKILL.md").is_file());
    f.change(&b, Action::Remove, None)?;
    assert!(!f.path("skills/writer").exists());
    Ok(())
}

#[test]
fn converts_matching_claude_copy_and_preserves_untracked_siblings() -> Result<()> {
    let mut f = Fixture::new()?;
    let p = local_package(&f.source("source", "writer")?)?;
    f.cfg.client = Client::Codex;
    f.change(&p, Action::Install, None)?;
    let claude = f.cfg.roots.claude.join("skills/writer");
    fs::create_dir_all(&claude)?;
    fs::copy(f.path("skills/writer/SKILL.md"), claude.join("SKILL.md"))?;
    fs::write(claude.join("mine"), "untracked")?;
    f.cfg.client = Client::All;
    assert!(f.change(&p, Action::Install, None).is_err());
    assert!(claude.join("mine").is_file());
    fs::remove_file(claude.join("mine"))?;
    f.change(&p, Action::Install, None)?;
    assert!(settings::is_link(&claude)?);
    Ok(())
}

#[test]
fn changed_discovery_link_and_unmanaged_files_are_preserved() -> Result<()> {
    let f = Fixture::new()?;
    let p = local_package(&f.source("source", "writer")?)?;
    fs::create_dir_all(f.path("skills/writer"))?;
    fs::write(f.path("skills/writer/SKILL.md"), "someone else's skill")?;
    assert!(f.change(&p, Action::Install, None).is_err());
    fs::remove_file(f.path("skills/writer/SKILL.md"))?;
    f.change(&p, Action::Install, None)?;
    let other = f.source("other", "untouched")?;
    let link = f.cfg.roots.claude.join("skills/writer");
    #[cfg(windows)]
    {
        fs::remove_dir(&link)?;
        junction::create(&other, &link)?;
    }
    #[cfg(unix)]
    {
        fs::remove_file(&link)?;
        std::os::unix::fs::symlink(&other, &link)?;
    }
    let removed = f.change(&p, Action::Remove, None)?;
    assert!(removed.contains("Preserved"));
    assert!(settings::is_link(&link)?);
    assert!(other.join("SKILL.md").is_file());
    Ok(())
}

#[test]
fn reads_script_receipt_and_rejects_mismatched_roots() -> Result<()> {
    let mut f = Fixture::new()?;
    let p = local_package(&f.source("legacy", "writer")?)?;
    let raw = b"legacy content";
    fs::create_dir_all(f.path("skills/writer"))?;
    fs::write(f.path("skills/writer/SKILL.md"), raw)?;
    use sha2::{Digest, Sha256};
    let manifest = serde_json::json!({"version":1,"owner":p.id,"roots":f.cfg.roots,
        "files":[{"root":"agents","path":"skills/writer/SKILL.md","sha256":format!("{:x}",Sha256::digest(raw))}],
        "links":[],"dirs":[{"root":"agents","path":"skills/writer"}]});
    settings::save_json(
        &f.path(&format!("install-manifests/{}.json", p.id)),
        &manifest,
    )?;
    let original = f.cfg.roots.claude.clone();
    f.cfg.roots.claude = f.dir.join("another profile");
    assert!(f.change(&p, Action::Remove, None).is_err());
    assert!(library::scan(&f.cfg).packages[0].other_profile);
    f.cfg.roots.claude = original;
    f.change(&p, Action::Remove, None)?;
    assert!(!f.path("skills/writer").exists());
    assert!(receipts(&f.cfg.roots)?.is_empty());
    Ok(())
}

#[test]
fn rejects_nested_links_and_source_profile_overlap() -> Result<()> {
    let f = Fixture::new()?;
    let p = local_package(&f.source("source", "writer")?)?;
    let ext = f.source("external", "other")?;
    fs::create_dir_all(&f.cfg.roots.agents)?;
    #[cfg(windows)]
    junction::create(&ext, f.path("skills"))?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(&ext, f.path("skills"))?;
    assert!(f.change(&p, Action::Install, None).is_err());
    assert!(!ext.join("writer").exists());
    let mut cfg = f.cfg.clone();
    cfg.roots.agents = p.repo.join("dest");
    assert!(change(&cfg, &p, Action::Install, None).is_err());
    Ok(())
}

#[test]
fn git_plugin_installs_declared_committed_skills_with_missing_working_files() -> Result<()> {
    let mut f = Fixture::new()?;
    let wrapper = f.dir.join("collection/4-writing/published");
    let repo = wrapper.join("repo");
    f.source("collection/4-writing/published/repo/one", "writer")?;
    fs::write(repo.join("plugin.json"), r#"{"skills":["./one"]}"#)?;
    git::run(&repo, ["init", "-b", "main"])?;
    git::run(&repo, ["add", "."])?;
    git::run(
        &repo,
        [
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-m",
            "fixture",
        ],
    )?;
    fs::remove_file(repo.join("one/SKILL.md"))?;
    fs::write(
        wrapper.join("install-catalog.json"),
        r#"{"entries":[{"id":"published","repo":"repo","plugin_manifest":"plugin.json","git_tree":true}]}"#,
    )?;
    f.cfg.collections = vec![f.dir.join("collection")];
    let lib = library::scan(&f.cfg);
    let p = &lib.packages[0];
    assert_eq!(p.skills.len(), 1);
    f.change(p, Action::Install, None)?;
    assert!(f.path("skills/writer/SKILL.md").is_file());
    assert!(!repo.join("one/SKILL.md").exists());
    let export = zip_request(&f, library::scan(&f.cfg).packages);
    transfer::export(&f.cfg, &export, |_| {})?;
    let mut d = Fixture::new()?;
    let req = load_request(&export.file, d.dir.join("offline"), false)?;
    transfer::import(&mut d.cfg, &d.dir.join("data"), &req, |_| {})?;
    let imported = library::scan(&d.cfg).packages.remove(0);
    assert!(imported.repo.join("one/SKILL.md").is_file());
    assert!(!imported.recipe.git_tree);
    Ok(())
}

#[test]
fn ordinary_windows_zip_separators_import_under_the_chosen_folder() -> Result<()> {
    let mut f = Fixture::new()?;
    let file = f.dir.join("windows-paths.zip");
    simple_zip(
        &file,
        &[
            ("writing\\SKILL.md", b"---\nname: writer\n---\n"),
            ("writing\\references\\notes.md", b"notes"),
        ],
    )?;
    let req = load_request(&file, f.dir.join("received"), false)?;
    transfer::import(&mut f.cfg, &f.dir.join("state"), &req, |_| {})?;
    let p = library::scan(&f.cfg).packages.remove(0);
    assert_eq!(fs::read(p.repo.join("references/notes.md"))?, b"notes");
    Ok(())
}

#[test]
fn local_registration_persists_and_invalid_paths_are_rejected() -> Result<()> {
    let mut f = Fixture::new()?;
    let path = f.source("source", "writer")?;
    library::add_local(&mut f.cfg, &path)?;
    assert!(library::add_local(&mut f.cfg, &path).is_err());
    let state = f.dir.join("state");
    f.cfg.save(&state)?;
    let cfg = Settings::load(&state)?;
    assert_eq!(cfg.sources.len(), 1);
    assert_eq!(library::scan(&cfg).packages[0].skills[0].name, "writer");
    for name in ["../escape", "/top", "C:\\outside", ""] {
        assert!(settings::relative(name).is_err());
    }
    assert!(settings::disjoint(Path::new("/a"), Path::new("/a/b")).is_err());
    Ok(())
}

#[test]
#[ignore = "requires access to GitHub"]
fn add_public_repository_check_install_and_remove_one_skill() -> Result<()> {
    let mut f = Fixture::new()?;
    let path = git::checkout(&f.dir.join("cache"), "kepano/obsidian-skills")?;
    library::add_local(&mut f.cfg, &path)?;
    let lib = library::scan(&f.cfg);
    let p = &lib.packages[0];
    assert_eq!(
        git::check_source(p.git.as_ref().unwrap(), git::Operation::Check, None)?,
        git::Status::Current
    );
    let names = BTreeSet::from(["obsidian-markdown".to_owned()]);
    f.change(p, Action::Install, Some(&names))?;
    assert!(f.path("skills/obsidian-markdown/SKILL.md").is_file());
    assert!(!f.path("skills/obsidian-bases").exists());
    f.change(p, Action::Remove, None)?;
    assert!(path.join(".git").is_dir());
    Ok(())
}

#[test]
fn multiple_collections_migrate_and_index_separate_folders() -> Result<()> {
    let f = Fixture::new()?;
    let a = f.source("first/writing/outline", "outline")?;
    let b = f.source("second/drawing/ink", "ink")?;
    let state = f.dir.join("settings");
    fs::create_dir(&state)?;
    let first = f.dir.join("first");
    let second = f.dir.join("second");
    fs::write(
        state.join("settings.json"),
        serde_json::to_vec(
            &serde_json::json!({"collection":first,"roots":f.cfg.roots,"opencode_config":f.cfg.opencode_config}),
        )?,
    )?;
    let mut cfg = Settings::load(&state)?;
    assert_eq!(cfg.collections, vec![first.clone()]);
    cfg.collections.extend([first.clone(), second.clone()]);
    cfg.normalize_collections();
    cfg.save(&state)?;
    let cfg = Settings::load(&state)?;
    assert_eq!(cfg.collections, vec![first.clone(), second.clone()]);
    assert!(!fs::read_to_string(state.join("settings.json"))?.contains("\"collection\":"));
    let lib = library::scan(&cfg);
    assert_eq!(lib.packages.len(), 2);
    assert!(
        lib.packages
            .iter()
            .any(|p| p.repo == a && p.collection.as_ref() == Some(&first))
    );
    assert!(
        lib.packages
            .iter()
            .any(|p| p.repo == b && p.collection.as_ref() == Some(&second))
    );
    fs::write(state.join("settings.json"), r#"{"collection":null}"#)?;
    assert!(Settings::load(&state)?.collections.is_empty());
    Ok(())
}

#[test]
fn category_edits_persist_with_package_and_skill_overrides() -> Result<()> {
    let mut f = Fixture::new()?;
    f.source("bundle/skills/alpha", "alpha")?;
    f.source("bundle/skills/beta", "beta")?;
    library::add_local(&mut f.cfg, &f.dir.join("bundle"))?;
    let lib = library::scan(&f.cfg);
    let p = &lib.packages[0];
    let categories = &mut f.cfg.categories;
    categories.items = categories.list(&lib);
    categories.create();
    let custom = categories.items.last_mut().unwrap();
    custom.name = "Editorial".into();
    custom.color = [10, 120, 180];
    let id = custom.id.clone();
    categories.assign(&p.id, Some(&BTreeSet::from(["alpha".into()])), &id);
    assert_eq!(categories.skill(p, "alpha"), id);
    assert_eq!(categories.skill(p, "beta"), p.category);
    categories.items.swap(0, 1);
    categories.validate()?;
    f.cfg.save(&f.dir)?;
    let mut loaded = Settings::load(&f.dir)?.categories;
    assert_eq!(loaded.list(&lib)[0].color, [10, 120, 180]);
    assert_eq!(loaded.list(&lib)[0].name, "Editorial");
    loaded.assign(&p.id, None, &id);
    assert_eq!(loaded.skill(p, "beta"), id);
    loaded.delete(&id);
    assert_eq!(loaded.package(p), categories::UNASSIGNED);
    assert!(p.repo.is_dir());
    Ok(())
}

#[test]
fn agent_switches_apply_each_combination_and_preserve_local_edits() -> Result<()> {
    use crate::providers::Targets;
    let mut f = Fixture::new()?;
    f.source("bundle/skills/alpha", "alpha")?;
    f.source("bundle/skills/beta", "beta")?;
    library::add_local(&mut f.cfg, &f.dir.join("bundle"))?;
    let mut p = library::scan(&f.cfg).packages.remove(0);
    let enabled = |c, l, o| Targets {
        codex: c,
        claude: l,
        opencode: o,
    };
    let both = std::collections::BTreeMap::from([
        ("alpha".into(), Targets::ALL),
        ("beta".into(), Targets::ALL),
    ]);
    install::set_targets(&f.cfg, &p, &both, false)?;
    let user_file = f.path("skills/alpha/SKILL.md");
    fs::write(
        &user_file,
        "---\nname: alpha\ndescription: edited locally\n---\n",
    )?;
    for target in [
        enabled(true, false, false),
        enabled(false, true, false),
        enabled(false, false, true),
        enabled(true, true, false),
        enabled(false, true, true),
        enabled(true, false, true),
        Targets::ALL,
    ] {
        p = library::scan(&f.cfg).packages.remove(0);
        install::set_targets(
            &f.cfg,
            &p,
            &std::collections::BTreeMap::from([("alpha".into(), target)]),
            false,
        )?;
        p = library::scan(&f.cfg).packages.remove(0);
        assert_eq!(p.coverage.get("alpha"), Some(&target));
        assert_eq!(p.coverage.get("beta"), Some(&Targets::ALL));
        assert_eq!(
            f.cfg.roots.codex.join("skills/alpha/SKILL.md").is_file(),
            target.codex
        );
        assert_eq!(
            f.cfg.roots.claude.join("skills/alpha/SKILL.md").is_file(),
            target.claude
        );
        assert_eq!(
            f.cfg
                .opencode_config
                .parent()
                .unwrap()
                .join("skills/alpha/SKILL.md")
                .is_file(),
            target.opencode
        );
        assert!(fs::read_to_string(&user_file)?.contains("edited locally"));
    }
    // Removing the last provider retains the user's modified file but releases discovery links.
    install::set_targets(
        &f.cfg,
        &p,
        &std::collections::BTreeMap::from([("alpha".into(), Targets::default())]),
        false,
    )?;
    assert!(user_file.exists());
    assert!(f.path("skills/beta/SKILL.md").is_file());
    assert!(!f.cfg.roots.claude.join("skills/alpha").exists());
    Ok(())
}

#[test]
fn policy_edits_preserve_unrelated_toml_jsonc_and_restore_user_rules() -> Result<()> {
    use crate::providers::{Policy, Targets};
    for v2 in [false, true] {
        let f = Fixture::new()?;
        let toml = f.cfg.roots.codex.join("config.toml");
        fs::create_dir_all(&f.cfg.roots.codex)?;
        let original = "# personal setting\n[ui]\ntheme = 'dark'\n";
        fs::write(&toml, original)?;
        let config = &f.cfg.opencode_config;
        fs::create_dir_all(config.parent().unwrap())?;
        let initial = if v2 {
            r#"{// keep me
            "permissions":[{"action":"skill","resource":"other","effect":"ask"}],"theme":"dark"}"#
        } else {
            r#"{// keep me
            "permission":{"skill":{"alpha":"ask","other":"ask"}},"theme":"dark"}"#
        };
        fs::write(config, initial)?;
        let names = ["alpha", "beta"];
        for name in names {
            let mut policy = Policy::load(&f.cfg)?;
            let path = f.path(&format!("skills/{name}/SKILL.md"));
            policy.set(
                name,
                &path,
                Some(Targets {
                    codex: false,
                    claude: true,
                    opencode: false,
                }),
            )?;
            policy.commit()?;
        }
        for name in names {
            let mut policy = Policy::load(&f.cfg)?;
            let path = f.path(&format!("skills/{name}/SKILL.md"));
            assert!(!policy.open_allows(name));
            assert!(!policy.codex_allows(name, &path));
            policy.set(name, &path, None)?;
            policy.commit()?;
        }
        assert_eq!(fs::read_to_string(toml)?, original);
        let final_json = fs::read_to_string(config)?;
        assert!(final_json.contains("// keep me"));
        assert!(!final_json.contains("deny"));
        let parse = |s: &str| jsonc_parser::parse_to_serde_value(s, &Default::default()).unwrap();
        assert_eq!(parse(initial), parse(&final_json));
    }
    Ok(())
}

#[test]
fn all_agents_share_one_payload_and_toggles_keep_its_file_identity() -> Result<()> {
    use crate::providers::Targets;
    let mut f = Fixture::new()?;
    let source = f.source("source", "writer")?;
    fs::create_dir(source.join("references"))?;
    let rel = "references/one-copy.dat";
    fs::write(source.join(rel), vec![17_u8; 1024 * 1024])?;
    library::add_local(&mut f.cfg, &source)?;
    let p = library::scan(&f.cfg).packages.remove(0);
    let assign = |t| std::collections::BTreeMap::from([("writer".to_owned(), t)]);
    install::set_targets(&f.cfg, &p, &assign(Targets::ALL), false)?;
    let shared = f.path("skills/writer").join(rel);
    let id = same_file::Handle::from_path(&shared)?;
    let open = f.cfg.opencode_config.parent().unwrap();
    for root in [
        f.cfg.roots.codex.as_path(),
        f.cfg.roots.claude.as_path(),
        open,
    ] {
        let entry = root.join("skills/writer");
        assert!(settings::is_link(&entry)?);
        assert!(same_file::is_same_file(&shared, entry.join(rel))?);
    }
    for enabled in [
        Targets {
            codex: false,
            claude: true,
            opencode: false,
        },
        Targets::ALL,
    ] {
        let p = library::scan(&f.cfg).packages.remove(0);
        install::set_targets(&f.cfg, &p, &assign(enabled), false)?;
        assert_eq!(id, same_file::Handle::from_path(&shared)?);
    }
    assert!(same_file::is_same_file(
        &shared,
        f.cfg.roots.claude.join("skills/writer").join(rel)
    )?);
    Ok(())
}

#[test]
fn restores_scalar_permissions_and_refuses_concurrent_config_edits() -> Result<()> {
    use crate::providers::{Policy, Targets};
    let f = Fixture::new()?;
    let cp = f.cfg.roots.codex.join("config.toml");
    let op = &f.cfg.opencode_config;
    fs::create_dir_all(cp.parent().unwrap())?;
    fs::create_dir_all(op.parent().unwrap())?;
    let original = "{\n // custom profile\n \"permission\":\"ask\",\"theme\":\"dark\"}";
    fs::write(&cp, "skills = { config = [] }\r\n")?;
    fs::write(op, original)?;
    let path = f.path("skills/alpha/SKILL.md");
    let off = Some(Targets {
        codex: false,
        claude: true,
        opencode: false,
    });
    let mut p = Policy::load(&f.cfg)?;
    p.set("alpha", &path, off)?;
    fs::write(op, format!("{original}\n// changed concurrently"))?;
    assert!(p.commit().is_err());
    assert_eq!(fs::read_to_string(&cp)?, "skills = { config = [] }\r\n");
    let mut p = Policy::load(&f.cfg)?;
    p.set("alpha", &path, off)?;
    p.commit()?;
    let mut p = Policy::load(&f.cfg)?;
    assert!(!p.codex_allows("alpha", &path));
    p.set("alpha", &path, None)?;
    p.commit()?;
    let current = fs::read_to_string(op)?;
    assert!(current.contains("// changed concurrently") && current.contains("// custom profile"));
    assert_eq!(
        jsonc_parser::parse_to_serde_value(&current, &Default::default())?,
        jsonc_parser::parse_to_serde_value(original, &Default::default())?
    );
    Ok(())
}

#[test]
fn reports_an_external_agent_copy_without_claiming_ownership() -> Result<()> {
    let mut f = Fixture::new()?;
    let p = f.source("source", "writer")?;
    library::add_local(&mut f.cfg, &p)?;
    let foreign = f.cfg.roots.claude.join("skills/writer");
    fs::create_dir_all(&foreign)?;
    fs::copy(p.join("SKILL.md"), foreign.join("SKILL.md"))?;
    let package = library::scan(&f.cfg).packages.remove(0);
    assert_eq!(package.state(), "External");
    assert!(package.external["writer"].claude);
    assert!(!package.recorded && !package.removable());
    assert!(receipts(&f.cfg.roots)?.is_empty());
    Ok(())
}
