mod embedded;
mod reader;
mod tar_reader;
mod volumes;
#[cfg(windows)]
mod windows_archive;
mod writer;

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use crate::security::{Limits, archive_path};

pub use reader::{inventory, visit};
pub use writer::{create, edit_zip};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub enum Format {
    #[default]
    Zip,
    SevenZip,
    Tar,
    TarGz,
    TarBz2,
    TarXz,
    TarZst,
}

impl Format {
    pub const ALL: [Self; 7] = [
        Self::Zip,
        Self::SevenZip,
        Self::Tar,
        Self::TarGz,
        Self::TarBz2,
        Self::TarXz,
        Self::TarZst,
    ];

    pub fn extension(self) -> &'static str {
        match self {
            Self::Zip => "zip",
            Self::SevenZip => "7z",
            Self::Tar => "tar",
            Self::TarGz => "tar.gz",
            Self::TarBz2 => "tar.bz2",
            Self::TarXz => "tar.xz",
            Self::TarZst => "tar.zst",
        }
    }

    pub fn supports_password(self) -> bool {
        matches!(self, Self::Zip | Self::SevenZip)
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub struct CreateOptions {
    pub destination: PathBuf,
    pub sources: Vec<PathBuf>,
    pub format: Format,
    pub level: u8,
    pub password: String,
    pub hide_names: bool,
    pub volume_bytes: Option<u64>,
}

#[derive(Deserialize, Serialize)]
pub enum ZipEdit {
    Add {
        sources: Vec<PathBuf>,
        folder: String,
    },
    Remove(Vec<String>),
    Rename {
        from: String,
        name: String,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Entry {
    pub name: String,
    pub size: u64,
    pub packed: Option<u64>,
    pub folder: bool,
    pub encrypted: bool,
    pub modified: String,
    pub attributes: String,
    pub special: bool,
}

impl Entry {
    fn blank(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            size: 0,
            packed: None,
            folder: false,
            encrypted: false,
            modified: String::new(),
            attributes: String::new(),
            special: false,
        }
    }
}

#[derive(Deserialize, Serialize)]
pub struct Inventory {
    pub entries: Vec<Entry>,
    pub packed: u64,
    pub total: u64,
    pub engine: String,
    pub comment: String,
}

impl Inventory {
    pub fn validate(&self, limits: Limits) -> Result<()> {
        ensure!(
            self.entries.len() <= limits.files,
            "Слишком много элементов в архиве"
        );
        ensure!(
            self.total <= limits.bytes,
            "Объём распаковки превышает установленный предел"
        );
        ensure!(
            self.total < 64 * 1024 * 1024 || self.total <= self.packed.saturating_mul(limits.ratio),
            "Подозрительная степень сжатия. Проверьте источник архива и лимит в настройках."
        );
        let mut paths = HashMap::new();
        for entry in &self.entries {
            ensure!(
                !entry.special,
                "Ссылка или специальный файл: {}",
                entry.name
            );
            let path = archive_path(&entry.name, limits.depth)?;
            ensure!(
                paths.insert(path.to_lowercase(), entry.folder).is_none(),
                "Повторяющийся путь: {}",
                entry.name
            );
        }
        for path in paths.keys() {
            let mut current = path.as_str();
            while let Some((parent, _)) = current.rsplit_once('/') {
                ensure!(
                    paths.get(parent) != Some(&false),
                    "Файл находится на месте папки: {parent}"
                );
                current = parent;
            }
        }
        Ok(())
    }
}

type Visit<'a> = dyn FnMut(&Entry, &mut dyn Read) -> Result<()> + 'a;
type Check<'a> = dyn FnMut() -> Result<()> + 'a;
type Progress<'a> = dyn FnMut(&str, u64) -> Result<()> + 'a;

fn is_selected(name: &str, selected: &[String]) -> bool {
    selected.is_empty()
        || selected.iter().any(|item| {
            name == item
                || name
                    .strip_prefix(item)
                    .is_some_and(|suffix| suffix.starts_with('/'))
        })
}

fn buffered_file(path: &Path) -> Result<std::io::BufReader<std::fs::File>> {
    Ok(std::io::BufReader::with_capacity(
        256 * 1024,
        std::fs::File::open(path)?,
    ))
}
