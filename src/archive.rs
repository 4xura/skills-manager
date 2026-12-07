use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufRead, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use unicode_normalization::UnicodeNormalization;
use zip::{CompressionMethod, ZipArchive};

use crate::settings::relative;

pub const MAX_BYTES: u64 = 8 * 1024 * 1024 * 1024;
pub const MAX_ENTRIES: usize = 100_000;
pub const MAX_MANIFEST: u64 = 8 * 1024 * 1024;
pub const MAX_FILE: u64 = 512 * 1024 * 1024;
pub const MANIFEST: &str = "skills-manager.json";

// Bound the central directory before the ZIP decoder allocates its entry table.
fn check_directory_budget(file: &mut File) -> Result<()> {
    let len = file.metadata()?.len();
    let tail_len = len.min(65535 + 22 + 20) as usize;
    file.seek(SeekFrom::End(-(tail_len as i64)))?;
    let mut tail = vec![0; tail_len];
    file.read_exact(&mut tail)?;
    let e = (0..tail_len.saturating_sub(21))
        .rev()
        .find(|&i| {
            tail[i..].starts_with(b"PK\x05\x06")
                && i + 22 + usize::from(u16::from_le_bytes([tail[i + 20], tail[i + 21]]))
                    == tail_len
        })
        .context("Missing ZIP end record")?;
    let mut entries = u16::from_le_bytes(tail[e + 10..e + 12].try_into()?) as u64;
    let mut size = u32::from_le_bytes(tail[e + 12..e + 16].try_into()?) as u64;
    if e >= 20 && tail[e - 20..].starts_with(b"PK\x06\x07") {
        let offset = u64::from_le_bytes(tail[e - 12..e - 4].try_into()?);
        file.seek(SeekFrom::Start(offset))?;
        let mut record = [0; 56];
        file.read_exact(&mut record)?;
        ensure!(
            record.starts_with(b"PK\x06\x06"),
            "Invalid ZIP64 end record"
        );
        entries = u64::from_le_bytes(record[32..40].try_into()?);
        size = u64::from_le_bytes(record[40..48].try_into()?);
    }
    ensure!(
        entries <= MAX_ENTRIES as u64 && size <= 64 * 1024 * 1024,
        "ZIP directory exceeds migration limits"
    );
    file.rewind()?;
    Ok(())
}

pub fn portable(name: &str) -> Result<PathBuf> {
    let normalized: String = name.nfkc().collect();
    for s in [name, normalized.as_str()] {
        relative(s)?;
        ensure!(
            !s.contains(['?', '*'])
                && s.len() <= 4096
                && s.split('/').all(|part| part.len() <= 255
                    && !matches!(
                        part.split('.')
                            .next()
                            .unwrap_or("")
                            .to_ascii_uppercase()
                            .as_str(),
                        "CONIN$" | "CONOUT$"
                    )),
            "Filename is not portable: {name}"
        );
    }
    Ok(name.into())
}

pub fn omitted(part: &str) -> bool {
    let folded = part.nfkc().collect::<String>().to_lowercase();
    let part = folded.as_str();
    crate::library::excluded(part)
        || matches!(part, ".installer" | "__macosx" | ".env" | ".ds_store")
        || (part.starts_with(".env.")
            && !matches!(part, ".env.example" | ".env.sample" | ".env.template"))
}

#[derive(Default)]
pub struct Paths(BTreeMap<String, (String, bool, bool)>);
impl Paths {
    pub fn add(&mut self, name: &str, dir: bool) -> Result<()> {
        portable(name)?;
        let mut prefix = String::new();
        for part in name.split('/') {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(part);
            let explicit = prefix == name;
            let directory = !explicit || dir;
            let key = prefix.nfkc().collect::<String>().to_lowercase();
            let entry = self
                .0
                .entry(key)
                .or_insert_with(|| (prefix.clone(), directory, false));
            ensure!(
                entry.0 == prefix && entry.1 == directory && !(explicit && entry.2),
                "Duplicate or conflicting ZIP path: {prefix}"
            );
            entry.2 |= explicit;
        }
        ensure!(
            self.0.len() <= MAX_ENTRIES,
            "ZIP has more than {MAX_ENTRIES} paths"
        );
        Ok(())
    }
}

#[derive(Debug)]
pub struct Member {
    pub name: String,
    pub size: u64,
    pub directory: bool,
    pub executable: bool,
    pub index: usize,
}
pub struct Reader {
    pub zip: ZipArchive<File>,
    pub members: Vec<Member>,
    pub digest: String,
}
impl Reader {
    pub fn open(path: &Path) -> Result<Self> {
        let mut file = File::open(path).with_context(|| format!("Opening {}", path.display()))?;
        ensure!(
            file.metadata()?.is_file() && file.metadata()?.len() <= MAX_BYTES + 64 * 1024 * 1024,
            "Choose a ZIP file within the 8 GiB migration limit"
        );
        check_directory_budget(&mut file)?;
        let mut hasher = Sha256::new();
        io::copy(&mut file, &mut hasher)?;
        file.rewind()?;
        let mut zip = ZipArchive::new(file).context("Unreadable ZIP directory")?;
        ensure!(
            !zip.has_duplicate_names(),
            "ZIP contains duplicate filenames"
        );
        ensure!(zip.len() <= MAX_ENTRIES, "Too many ZIP entries");
        zip.validate_header_consistency()
            .context("Inconsistent ZIP headers")?;
        ensure!(
            !zip.has_overlapping_files()?,
            "ZIP contains overlapping members"
        );
        let mut members = Vec::new();
        let mut paths = Paths::default();
        let mut total = 0u64;
        for index in 0..zip.len() {
            let e = zip.by_index_data(index)?;
            // Some Windows ZIP producers use backslashes. Validate the normalized
            // spelling before deriving any path or checking for collisions.
            let full = e.name()?.replace('\\', "/");
            let name = full.strip_suffix('/').unwrap_or(&full);
            let mode = e.unix_mode().unwrap_or(0);
            let kind = mode & 0o170000;
            ensure!(
                !e.encrypted() && !e.is_symlink() && matches!(kind, 0 | 0o100000 | 0o040000),
                "Encrypted, linked, or special ZIP entry: {name}"
            );
            ensure!(
                matches!(
                    e.compression(),
                    CompressionMethod::Stored | CompressionMethod::Deflated
                ),
                "Unsupported ZIP compression for {name}"
            );
            let directory = e.is_dir() || full.ends_with('/');
            ensure!(
                e.size() <= MAX_FILE
                    && (name.rsplit('/').next() != Some("SKILL.md") || e.size() <= MAX_MANIFEST),
                "ZIP member exceeds the file size limit: {name}"
            );
            ensure!(
                !directory || e.size() == 0,
                "Directory contains data: {name}"
            );
            paths.add(name, directory)?;
            total = total.checked_add(e.size()).context("ZIP size overflow")?;
            ensure!(
                total <= MAX_BYTES,
                "ZIP expands beyond the 8 GiB migration limit"
            );
            members.push(Member {
                name: name.into(),
                size: e.size(),
                directory,
                executable: mode & 0o111 != 0,
                index,
            });
        }
        Ok(Self {
            zip,
            members,
            digest: format!("{:x}", hasher.finalize()),
        })
    }
    pub fn text(&mut self, index: usize, limit: u64) -> Result<String> {
        let mut bytes = Vec::new();
        self.zip
            .by_index(index)?
            .take(limit)
            .read_to_end(&mut bytes)?;
        Ok(String::from_utf8(bytes)?)
    }
    pub fn skill_name(&mut self, index: usize) -> Result<String> {
        let mut reader = io::BufReader::new(self.zip.by_index(index)?.take(128 * 1024));
        let mut header = String::new();
        loop {
            let start = header.len();
            if reader.read_line(&mut header)? == 0 {
                break;
            }
            if start > 0 && header[start..].trim_end() == "---" {
                break;
            }
        }
        Ok(crate::library::frontmatter(&header)?.0)
    }
}
