use anyhow::{Context, Result, bail, ensure};
use std::ffi::OsStr;
use std::fs;
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::settings::regular_chain;

pub fn quiet_command(program: &str) -> Command {
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    cmd.stdin(Stdio::null());
    cmd
}

fn git_command(dir: &Path) -> Command {
    let mut cmd = quiet_command("git");
    cmd.current_dir(dir)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "http.lowSpeedLimit=256",
            "-c",
            "http.lowSpeedTime=30",
            "-c",
            "submodule.recurse=false",
        ])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "Never");
    cmd
}
pub fn run<I, S>(dir: &Path, args: I) -> Result<Vec<u8>>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let output = git_command(dir)
        .args(args)
        .output()
        .context("Could not start Git. Install Git to use GitHub sources.")?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        bail!(
            "{}",
            if err.trim().is_empty() {
                format!("Git exited with {}", output.status)
            } else {
                err.trim().to_owned()
            }
        );
    }
    Ok(output.stdout)
}

fn network(dir: &Path, args: &[&str], cancel: Option<&AtomicBool>) -> Result<String> {
    let Some(cancel) = cancel else {
        return text(dir, args);
    };
    ensure!(!cancel.load(Ordering::Acquire), "Update check canceled");
    let mut stdout = tempfile::tempfile()?;
    let mut stderr = tempfile::tempfile()?;
    let mut child = git_command(dir)
        .args(args)
        .stdout(stdout.try_clone()?)
        .stderr(stderr.try_clone()?)
        .spawn()?;
    let start = Instant::now();
    loop {
        if let Some(exit) = child.try_wait()? {
            let mut out = String::new();
            if !exit.success() {
                stderr.rewind()?;
                stderr.read_to_string(&mut out)?;
                bail!("Git request failed: {}", out.trim());
            }
            stdout.rewind()?;
            stdout.read_to_string(&mut out)?;
            return Ok(out.trim().into());
        }
        if cancel.load(Ordering::Acquire) || start.elapsed() > Duration::from_secs(90) {
            let _ = child.kill();
            let _ = child.wait();
            bail!(
                "{}",
                if cancel.load(Ordering::Acquire) {
                    "Update check canceled"
                } else {
                    "GitHub check timed out"
                }
            );
        }
        std::thread::sleep(Duration::from_millis(80));
    }
}

pub fn text(dir: &Path, args: &[&str]) -> Result<String> {
    Ok(String::from_utf8(run(dir, args)?)?.trim().to_owned())
}

pub fn slug(input: &str) -> Result<String> {
    let raw = input.trim().trim_end_matches('/');
    let raw = [
        "https://github.com/",
        "git@github.com:",
        "ssh://git@github.com/",
    ]
    .iter()
    .find_map(|prefix| raw.strip_prefix(prefix))
    .unwrap_or(raw);
    let raw = raw.strip_suffix(".git").unwrap_or(raw);
    let (owner, repo) = raw
        .split_once('/')
        .context("Enter a GitHub repository as owner/repository or its HTTPS URL.")?;
    let allowed = |s: &str| {
        !s.is_empty()
            && s.len() <= 100
            && s != "."
            && s != ".."
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
    };
    ensure!(
        allowed(owner)
            && allowed(repo)
            && owner.starts_with(|c: char| c.is_ascii_alphanumeric())
            && !repo.starts_with('-')
            && !repo.ends_with('.'),
        "Enter a GitHub repository as owner/repository or its HTTPS URL."
    );
    Ok(format!("{owner}/{repo}"))
}

#[derive(Debug, Clone)]
pub struct GitSource {
    pub root: PathBuf,
    pub slug: String,
}

impl GitSource {
    pub fn detect(path: &Path, boundary: &Path) -> Option<Self> {
        let root = path
            .ancestors()
            .take_while(|p| p.starts_with(boundary))
            .find(|p| p.join(".git").exists())?;
        let remote = text(root, &["remote", "get-url", "origin"]).ok()?;
        // A bare owner/name is accepted in the Add dialog only. A Git remote
        // with that spelling is a local relative path, not a GitHub checkout.
        if !remote.starts_with("https://github.com/")
            && !remote.starts_with("git@github.com:")
            && !remote.starts_with("ssh://git@github.com/")
        {
            return None;
        }
        Some(Self {
            root: root.into(),
            slug: slug(&remote).ok()?,
        })
    }
}

pub fn checkout(data: &Path, input: &str) -> Result<PathBuf> {
    let slug = slug(input)?;
    let root = data.join("checkouts");
    let dest = root.join(&slug);
    let parent = dest.parent().context("Invalid checkout location")?;
    regular_chain(&dest)?;
    fs::create_dir_all(parent)?;
    if dest.exists() {
        let git = GitSource::detect(&dest, &dest)
            .context("There is already a different folder at this checkout location")?;
        ensure!(
            git.slug.eq_ignore_ascii_case(&slug),
            "The cached checkout belongs to a different repository"
        );
        return Ok(dest);
    }
    let tmp = tempfile::Builder::new()
        .prefix(".clone-")
        .tempdir_in(parent)?;
    let url = format!("https://github.com/{slug}.git");
    run(
        tmp.path(),
        ["clone", "--no-recurse-submodules", "--", &url, "source"],
    )?;
    fs::rename(tmp.path().join("source"), &dest)?;
    Ok(dest)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Current,
    Behind(u32),
    Ahead(u32),
    Diverged,
    Failed(String),
}
impl Status {
    pub fn label(&self) -> String {
        match self {
            Self::Current => "Up to date".into(),
            Self::Behind(n) => format!("{n} {} behind", if *n == 1 { "commit" } else { "commits" }),
            Self::Ahead(n) => format!("{n} ahead"),
            Self::Diverged => "Branches diverged".into(),
            Self::Failed(_) => "Check failed".into(),
        }
    }
}

fn tracking(source: &GitSource) -> Result<(String, String)> {
    let branch = text(&source.root, &["symbolic-ref", "--short", "HEAD"])
        .context("This checkout needs a named branch to check for updates")?;
    let remote = text(
        &source.root,
        &["config", "--get", &format!("branch.{branch}.remote")],
    )
    .unwrap_or_else(|_| "origin".into());
    ensure!(
        remote == "origin",
        "The current branch tracks {remote}. Select a branch that tracks origin."
    );
    let reference = text(
        &source.root,
        &["config", "--get", &format!("branch.{branch}.merge")],
    )
    .unwrap_or_else(|_| format!("refs/heads/{branch}"));
    ensure!(
        reference.starts_with("refs/heads/"),
        "Expected a tracked branch"
    );
    text(&source.root, &["check-ref-format", &reference])?;
    Ok((branch, reference))
}

#[derive(Debug, PartialEq, Eq)]
pub struct CheckoutReview {
    branch: String,
    head: String,
    // Porcelain v1, NUL-delimited and without renames: XY, a space, and the literal path.
    pub changes: Vec<Vec<u8>>,
    pub missing_only: bool,
}

impl CheckoutReview {
    pub fn read(source: &GitSource) -> Result<Self> {
        let root = &source.root;
        let (branch, _) = tracking(source)?;
        let head = text(root, &["rev-parse", "HEAD"])?;
        let raw = run(
            root,
            [
                "status",
                "--porcelain=v1",
                "-z",
                "--no-renames",
                "--untracked-files=normal",
                "--ignore-submodules=none",
            ],
        )?;
        let changes: Vec<_> = raw
            .split(|b| *b == 0)
            .filter(|row| !row.is_empty())
            .map(<[u8]>::to_vec)
            .collect();
        ensure!(
            changes.iter().all(|row| row.len() > 3 && row[2] == b' '),
            "Unexpected Git status record"
        );
        let mut missing_only =
            !changes.is_empty() && changes.iter().all(|row| row.starts_with(b" D "));
        if missing_only {
            // A missing submodule uses the same status code as a deleted file.
            let entries = run(root, ["ls-files", "--deleted", "--stage", "-z"])?;
            missing_only = entries
                .split(|b| *b == 0)
                .filter(|e| !e.is_empty())
                .all(|e| {
                    e.starts_with(b"100644 ")
                        || e.starts_with(b"100755 ")
                        || e.starts_with(b"120000 ")
                });
        }
        Ok(Self {
            branch,
            head,
            changes,
            missing_only,
        })
    }

    fn restore(&self, root: &Path) -> Result<()> {
        ensure!(
            self.missing_only,
            "Only unstaged missing files can be restored here"
        );
        // Commit the stat cache for each restored file. A single failed batch
        // discards stat updates for earlier files after CRLF conversion.
        for row in &self.changes {
            #[cfg(unix)]
            let path = <OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(&row[3..]);
            #[cfg(not(unix))]
            let path =
                OsStr::new(std::str::from_utf8(&row[3..]).context("Invalid Git path encoding")?);
            // Without --force, a file created after review remains untouched.
            run(
                root,
                [
                    OsStr::new("checkout-index"),
                    OsStr::new("--index"),
                    OsStr::new("--"),
                    path,
                ],
            )
            .with_context(|| {
                format!(
                    "Stopped restoring {}. Review the checkout again.",
                    path.to_string_lossy()
                )
            })?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub enum Operation<'a> {
    Check,
    Update { restore: Option<&'a CheckoutReview> },
}

pub fn check_source(
    source: &GitSource,
    operation: Operation<'_>,
    cancel: Option<&AtomicBool>,
) -> Result<Status> {
    let remote = text(&source.root, &["remote", "get-url", "origin"])?;
    ensure!(
        (remote.starts_with("https://github.com/")
            || remote.starts_with("git@github.com:")
            || remote.starts_with("ssh://git@github.com/"))
            && slug(&remote)?.eq_ignore_ascii_case(&source.slug),
        "The repository origin changed. Refresh the library before checking for updates."
    );
    check_remote(source, &remote, operation, cancel)
}

fn check_remote(
    source: &GitSource,
    url: &str,
    operation: Operation<'_>,
    cancel: Option<&AtomicBool>,
) -> Result<Status> {
    let root = &source.root;
    let (branch, upstream) = tracking(source)?;
    let head = text(root, &["rev-parse", "HEAD"])?;
    let remote = network(
        root,
        &["ls-remote", "--exit-code", "--heads", url, &upstream],
        cancel,
    )
    .context("Cannot read the tracked branch from the remote")?;
    let oid = remote
        .split_whitespace()
        .next()
        .context("Remote branch no longer exists")?;
    ensure!(
        (oid.len() == 40 || oid.len() == 64) && oid.bytes().all(|c| c.is_ascii_hexdigit()),
        "Unexpected remote revision"
    );
    if oid == head {
        ensure!(
            !matches!(operation, Operation::Update { restore: Some(_) }),
            "The branch is already up to date. No files were restored."
        );
        return Ok(Status::Current);
    }
    // Checks leave both the branch and working files alone. Fetch objects only
    // when ancestry cannot already be determined locally.
    let updating = matches!(operation, Operation::Update { .. });
    if updating || text(root, &["cat-file", "-e", &format!("{oid}^{{commit}}")]).is_err() {
        network(
            root,
            &[
                "fetch",
                "--no-tags",
                "--no-write-fetch-head",
                "--no-recurse-submodules",
                if updating { "origin" } else { url },
                &upstream,
            ],
            cancel,
        )?;
    }
    let counts = text(
        root,
        &[
            "rev-list",
            "--left-right",
            "--count",
            &format!("{head}...{oid}"),
        ],
    )?;
    let (ahead, behind) = counts
        .split_once(char::is_whitespace)
        .context("Invalid Git commit counts")?;
    let (ahead, behind) = (ahead.parse::<u32>()?, behind.trim().parse::<u32>()?);
    let state = match (ahead, behind) {
        (0, 0) => Status::Current,
        (0, n) => Status::Behind(n),
        (n, 0) => Status::Ahead(n),
        _ => Status::Diverged,
    };
    if let Operation::Update { restore } = operation {
        ensure!(
            matches!(state, Status::Behind(_)),
            "Fast-forward unavailable: {}",
            state.label()
        );
        let current = CheckoutReview::read(source)?;
        ensure!(
            current.branch == branch && current.head == head,
            "The checked-out branch changed during the update"
        );
        if let Some(reviewed) = restore {
            ensure!(
                current == *reviewed,
                "The checkout changed since the review. Open Update source again to review the current files."
            );
            current.restore(root)?;
            let restored = CheckoutReview::read(source)?;
            ensure!(
                restored.changes.is_empty() && restored.branch == branch && restored.head == head,
                "The checkout changed during restoration. Review it again before updating."
            );
        } else {
            ensure!(
                current.changes.is_empty(),
                "{} local change(s) in {}. Open Update source again to review the affected paths.",
                current.changes.len(),
                root.display()
            );
        }
        run(
            root,
            [
                "merge",
                "--ff-only",
                "--no-autostash",
                "--no-overwrite-ignore",
                "--no-stat",
                oid,
            ],
        )?;
        return Ok(Status::Current);
    }
    Ok(state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_input_accepts_repo_identity_only() {
        for s in [
            "example/writing",
            "https://github.com/example/writing.git",
            "git@github.com:example/writing.git",
        ] {
            assert_eq!(slug(s).unwrap(), "example/writing");
        }
        for s in [
            "https://other.invalid/a/b",
            "../repo",
            "owner/..",
            "owner/repo/sub",
            "owner/repo?ref=one",
            "-o/repo",
        ] {
            assert!(slug(s).is_err());
        }
    }

    #[test]
    fn missing_files_need_matching_consent_and_survive_a_stale_review() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        run(root, ["init", "-b", "main", "upstream"])?;
        let upstream = root.join("upstream");
        run(&upstream, ["config", "user.name", "Test"])?;
        run(&upstream, ["config", "user.email", "test@example.invalid"])?;
        let name = "a skill [draft].md";
        for path in [name, "retired.md", "keep.md"] {
            fs::write(upstream.join(path), "original")?;
        }
        fs::write(upstream.join("line-ends.md"), "first\nsecond\n")?;
        run(&upstream, ["add", "."])?;
        run(&upstream, ["commit", "-m", "original skills"])?;
        run(
            root,
            ["-c", "core.autocrlf=false", "clone", "upstream", "local"],
        )?;
        let local = root.join("local");
        // Older checkouts may have LF sizes in the index and now check out CRLF.
        run(&local, ["config", "core.autocrlf", "true"])?;
        let source = GitSource {
            root: local.clone(),
            slug: "example/writing".into(),
        };
        let update = |review| {
            check_remote(
                &source,
                upstream.to_str().unwrap(),
                Operation::Update { restore: review },
                None,
            )
        };
        fs::write(upstream.join(name), "new version")?;
        fs::remove_file(upstream.join("retired.md"))?;
        run(&upstream, ["commit", "-am", "update skills"])?;
        fs::remove_file(local.join(name))?;
        fs::remove_file(local.join("retired.md"))?;
        fs::remove_file(local.join("line-ends.md"))?;
        let review = CheckoutReview::read(&source)?;
        assert!(review.missing_only);
        assert_eq!(review.changes.len(), 3);
        assert!(update(None).is_err());
        assert!(!local.join(name).exists());

        fs::write(local.join("keep.md"), "my edit")?;
        run(&local, ["add", "keep.md"])?;
        assert!(!CheckoutReview::read(&source)?.missing_only);
        assert!(update(Some(&review)).is_err());
        assert_eq!(fs::read_to_string(local.join("keep.md"))?, "my edit");
        assert!(!local.join(name).exists());
        run(
            &local,
            [
                "restore",
                "--source=HEAD",
                "--staged",
                "--worktree",
                "--",
                "keep.md",
            ],
        )?;
        fs::write(local.join("untracked"), "keep")?;
        assert!(!CheckoutReview::read(&source)?.missing_only);
        fs::remove_file(local.join("untracked"))?;
        fs::write(local.join("retired.md"), "created after review")?;
        assert!(review.restore(&local).is_err());
        assert_eq!(
            fs::read_to_string(local.join("retired.md"))?,
            "created after review"
        );
        fs::remove_file(local.join("retired.md"))?;
        let fresh = CheckoutReview::read(&source)?;
        assert!(fresh.missing_only && fresh.changes.len() == 1);
        assert_eq!(
            check_remote(
                &source,
                upstream.to_str().unwrap(),
                Operation::Update {
                    restore: Some(&fresh)
                },
                None
            )?,
            Status::Current
        );
        assert_eq!(fs::read_to_string(local.join(name))?, "new version");
        assert!(!local.join("retired.md").exists());
        assert!(CheckoutReview::read(&source)?.changes.is_empty());
        Ok(())
    }

    #[test]
    fn distinguishes_history_and_updates_only_clean_fast_forwards() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        run(root, ["init", "-b", "main", "upstream"])?;
        let upstream = root.join("upstream");
        fn commit(dir: &Path, message: &str) -> Result<()> {
            run(dir, ["add", "."])?;
            run(
                dir,
                [
                    "-c",
                    "user.name=Test",
                    "-c",
                    "user.email=test@example.invalid",
                    "commit",
                    "-m",
                    message,
                ],
            )?;
            Ok(())
        }
        fs::write(upstream.join("skill.txt"), "first")?;
        commit(&upstream, "first")?;
        run(root, ["clone", "upstream", "checkout"])?;
        let local = root.join("checkout");
        let source = GitSource {
            root: local.clone(),
            slug: "example/writing".into(),
        };
        let remote = upstream.to_str().unwrap();
        assert_eq!(
            check_remote(&source, remote, Operation::Check, None)?,
            Status::Current
        );
        fs::write(upstream.join("skill.txt"), "second")?;
        commit(&upstream, "second")?;
        assert_eq!(
            check_remote(&source, remote, Operation::Check, None)?,
            Status::Behind(1)
        );
        assert_eq!(fs::read_to_string(local.join("skill.txt"))?, "first");
        fs::write(local.join("mine"), "untracked")?;
        assert!(check_remote(&source, remote, Operation::Update { restore: None }, None).is_err());
        fs::remove_file(local.join("mine"))?;
        assert_eq!(
            check_remote(&source, remote, Operation::Update { restore: None }, None)?,
            Status::Current
        );
        assert_eq!(fs::read_to_string(local.join("skill.txt"))?, "second");
        fs::write(local.join("local.txt"), "local")?;
        commit(&local, "local")?;
        assert_eq!(
            check_remote(&source, remote, Operation::Check, None)?,
            Status::Ahead(1)
        );
        fs::write(upstream.join("new.txt"), "upstream")?;
        commit(&upstream, "upstream")?;
        assert_eq!(
            check_remote(&source, remote, Operation::Check, None)?,
            Status::Diverged
        );
        assert!(check_remote(&source, remote, Operation::Update { restore: None }, None).is_err());
        Ok(())
    }
}
