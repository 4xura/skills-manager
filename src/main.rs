#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod archive;
mod categories;
mod git;
mod install;
mod jobs;
mod library;
mod locations;
mod panels;
mod providers;
mod settings;
mod style;
#[cfg(test)]
mod tests;
mod transfer;
mod transfer_ui;

use anyhow::{Context, Result, bail, ensure};
use std::fs;
use std::path::PathBuf;

fn launch() -> Result<()> {
    let mut list = false;
    let mut collections = Vec::new();
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--list") => list = true,
            Some("--collection") => collections.push(PathBuf::from(
                args.next().context("--collection needs a folder")?,
            )),
            Some("--version" | "-V") => {
                println!("Skills Manager {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            Some("--help" | "-h") => {
                println!(
                    "skills-manager [--collection FOLDER]... [--list]\nLaunch the desktop library, or print its packages with --list."
                );
                return Ok(());
            }
            _ => bail!("Unknown argument {}", arg.to_string_lossy()),
        }
    }
    let data = settings::data_dir()?;
    let mut cfg = settings::Settings::load(&data)?;
    cfg.roots = cfg.roots.resolved();
    if !collections.is_empty() {
        cfg.collections = collections
            .into_iter()
            .map(|p| dunce::canonicalize(p).context("Cannot open collection folder"))
            .collect::<Result<_>>()?;
        cfg.normalize_collections();
    }
    if list {
        let result = library::scan(&cfg);
        for p in &result.packages {
            println!(
                "{}\t{}\t{}\t{}",
                p.id,
                p.count_label(),
                p.state(),
                p.git.as_ref().map_or("Local", |g| g.slug.as_str())
            );
            if !p.other_profile
                && let Some(e) = &p.problem
            {
                eprintln!("{}: {e}", p.id);
            }
        }
        for warning in &result.warnings {
            eprintln!("{warning}");
        }
        println!("{} packages", result.packages.len());
        ensure!(
            result.warnings.is_empty(),
            "Library scan completed with notices"
        );
        return Ok(());
    }
    settings::regular_chain(&data)?;
    fs::create_dir_all(&data)?;
    let lock_file = data.join("session.lock");
    let _session = settings::Lock::acquire(
        &lock_file,
        "Another Skills Manager window is using this profile",
    )?;
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/skills-manager.png"))?;
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Skills Manager")
            .with_inner_size([1220., 798.])
            .with_min_inner_size([690., 480.])
            .with_icon(icon.clone()),
        centered: true,
        ..Default::default()
    };
    eframe::run_native(
        "Skills Manager",
        options,
        Box::new(move |cc| Ok(Box::new(app::App::new(cc, cfg, data, &icon)))),
    )
    .map_err(|e| anyhow::anyhow!("{e}"))
}

fn main() {
    if let Err(e) = launch() {
        eprintln!("{e:#}");
        if !std::env::args_os().any(|a| a == "--list") {
            rfd::MessageDialog::new()
                .set_level(rfd::MessageLevel::Error)
                .set_title("Skills Manager")
                .set_description(format!("{e:#}"))
                .show();
        }
        std::process::exit(1);
    }
}
