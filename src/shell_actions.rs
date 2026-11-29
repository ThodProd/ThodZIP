use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};

use crate::archive::{CreateOptions, Format};
use crate::operations::{self, Conflict, Reporter, Request};
use crate::settings::Settings;

/// Headless operations started from the Explorer context menu. They use the
/// same archive engine as the window, only without progress reporting.
struct Quiet;

impl Reporter for Quiet {
    fn check(&mut self) -> Result<()> {
        Ok(())
    }

    fn progress(&mut self, _: &str, _: u64, _: usize, _: Option<u64>) -> Result<()> {
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub enum Destination {
    /// Everything into the folder that holds the archive.
    Here,
    /// Everything into a new folder named after the archive.
    Folder,
}

/// Packs the selected items into a new ZIP next to them and returns its path.
pub fn pack(paths: &[PathBuf], password: &str) -> Result<PathBuf> {
    pack_as(paths, password, Format::Zip)
}

/// То же, но в выбранном формате (ZIP или 7Z).
pub fn pack_as(paths: &[PathBuf], password: &str, format: Format) -> Result<PathBuf> {
    ensure!(!paths.is_empty(), "Выберите файлы или папки для архива");
    let first = paths[0]
        .canonicalize()
        .with_context(|| format!("Не удалось прочитать {}", paths[0].display()))?;
    let parent = first
        .parent()
        .context("Не удалось определить папку для нового архива")?
        .to_owned();
    let base = if paths.len() == 1 {
        first
            .file_stem()
            .or_else(|| first.file_name())
            .map(|value| value.to_string_lossy().into_owned())
    } else {
        parent
            .file_name()
            .map(|value| value.to_string_lossy().into_owned())
    }
    .filter(|value| !value.is_empty())
    .unwrap_or_else(|| "Архив".to_owned());
    let destination = free_name(&parent, &base, format.extension());
    let settings = Settings::load();
    let options = CreateOptions {
        destination: destination.clone(),
        sources: paths.to_vec(),
        format,
        level: 5,
        password: password.to_owned(),
        hide_names: false,
        volume_bytes: None,
        comment: String::new(),
        delete_after: false,
        sfx: false,
    };
    operations::run(&Request::Create(options), settings.limits, &mut Quiet)?;
    Ok(destination)
}

/// Unpacks a whole archive. Existing files are kept, so nothing is overwritten.
pub fn extract(path: &Path, destination: Destination) -> Result<PathBuf> {
    let archive = path
        .canonicalize()
        .with_context(|| format!("Не удалось прочитать {}", path.display()))?;
    let parent = archive
        .parent()
        .context("Не удалось определить папку для распаковки")?
        .to_owned();
    let folder = match destination {
        Destination::Here => parent,
        Destination::Folder => {
            let name = archive
                .file_name()
                .map(|value| value.to_string_lossy().into_owned())
                .unwrap_or_default();
            let stem = archive_stem(&name);
            ensure!(!stem.is_empty(), "Не удалось определить имя папки архива");
            let folder = parent.join(stem);
            fs::create_dir_all(&folder)
                .with_context(|| format!("Не удалось создать {}", folder.display()))?;
            folder
        }
    };
    let settings = Settings::load();
    operations::run(
        &Request::Extract {
            path: archive,
            password: String::new(),
            selected: Vec::new(),
            destination: folder.clone(),
            conflict: Conflict::Keep,
            flatten: false,
        },
        settings.limits,
        &mut Quiet,
    )?;
    Ok(folder)
}

/// «a.tar.gz» becomes «a», «photo.zip» becomes «photo».
fn archive_stem(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    for suffix in [
        ".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst", ".tgz", ".tbz2", ".txz",
    ] {
        if lower.ends_with(suffix) {
            return name[..name.len() - suffix.len()].to_owned();
        }
    }
    match name.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem.to_owned(),
        _ => name.to_owned(),
    }
}

/// Picks «Имя.zip», «Имя (2).zip», … without touching existing archives.
pub(crate) fn free_name(folder: &Path, base: &str, extension: &str) -> PathBuf {
    let mut candidate = folder.join(format!("{base}.{extension}"));
    let mut index = 1_u32;
    while candidate.exists() {
        index += 1;
        candidate = folder.join(format!("{base} ({index}).{extension}"));
    }
    candidate
}

#[cfg(test)]
mod tests {
    use super::archive_stem;

    #[test]
    fn strips_archive_extensions() {
        assert_eq!(archive_stem("photo.zip"), "photo");
        assert_eq!(archive_stem("source.tar.gz"), "source");
        assert_eq!(archive_stem("backup.tgz"), "backup");
        assert_eq!(archive_stem("no-extension"), "no-extension");
        assert_eq!(archive_stem(".hidden"), ".hidden");
    }
}
