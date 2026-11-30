mod embedded;
mod external;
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

pub use external::{rar_tool, tool as external_tool};
pub use reader::{has_zip_tail, inventory, visit};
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
    /// Создаётся только через установленный WinRAR (Rar.exe): формат RAR закрытый.
    Rar,
}

impl Format {
    pub const ALL: [Self; 8] = [
        Self::Zip,
        Self::SevenZip,
        Self::Tar,
        Self::TarGz,
        Self::TarBz2,
        Self::TarXz,
        Self::TarZst,
        Self::Rar,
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
            Self::Rar => "rar",
        }
    }

    pub fn supports_password(self) -> bool {
        matches!(self, Self::Zip | Self::SevenZip | Self::Rar)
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
    pub comment: String,
    pub delete_after: bool,
    pub sfx: bool,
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
    Comment(String),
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

pub(crate) struct Selection<'a>(std::collections::HashSet<&'a str>);

impl<'a> Selection<'a> {
    pub(crate) fn new(names: &'a [String]) -> Self {
        Self(names.iter().map(String::as_str).collect())
    }

    pub(crate) fn contains(&self, mut name: &str) -> bool {
        if self.0.is_empty() {
            return true;
        }
        loop {
            if self.0.contains(name) {
                return true;
            }
            let Some((parent, _)) = name.rsplit_once('/') else {
                return false;
            };
            name = parent;
        }
    }
}

fn buffered_file(path: &Path) -> Result<std::io::BufReader<std::fs::File>> {
    Ok(std::io::BufReader::with_capacity(
        256 * 1024,
        std::fs::File::open(path)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::Limits;

    fn make_zip(dir: &Path) -> PathBuf {
        let source = dir.join("data");
        std::fs::create_dir_all(source.join("sub")).unwrap();
        std::fs::write(source.join("a.txt"), "hello").unwrap();
        std::fs::write(source.join("sub/b.txt"), "world").unwrap();
        let destination = dir.join("out.zip");
        let options = CreateOptions {
            destination: destination.clone(),
            sources: vec![source],
            format: Format::Zip,
            level: 5,
            password: String::new(),
            hide_names: false,
            volume_bytes: None,
            comment: "c".into(),
            delete_after: false,
            sfx: false,
        };
        create(&options, Limits::default(), &mut |_, _| Ok(())).unwrap();
        destination
    }

    fn names(path: &Path) -> Vec<String> {
        let inv = inventory(path, "", Limits::default(), &mut || Ok(())).unwrap();
        let mut v: Vec<_> = inv.entries.iter().map(|e| e.name.clone()).collect();
        v.sort();
        v
    }

    #[test]
    fn opens_zip_prefixed_by_exe_stub() {
        let dir = tempfile::tempdir().unwrap();
        let zip = make_zip(dir.path());
        let mut bytes = vec![b'M', b'Z'];
        bytes.extend((0..5000u32).map(|i| (i % 251) as u8));
        bytes.extend(std::fs::read(&zip).unwrap());
        let exe = dir.path().join("setup.exe");
        std::fs::write(&exe, bytes).unwrap();
        assert!(has_zip_tail(&exe));
        assert_eq!(
            names(&exe),
            ["data", "data/a.txt", "data/sub", "data/sub/b.txt"]
        );
    }

    #[test]
    fn opens_tar_gz_with_wrong_extension_and_rejects_noise() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("f.txt");
        std::fs::write(&source, "xx").unwrap();
        let destination = dir.path().join("weird.bin");
        let options = CreateOptions {
            destination: destination.clone(),
            sources: vec![source],
            format: Format::TarGz,
            level: 5,
            password: String::new(),
            hide_names: false,
            volume_bytes: None,
            comment: String::new(),
            delete_after: false,
            sfx: false,
        };
        create(&options, Limits::default(), &mut |_, _| Ok(())).unwrap();
        assert_eq!(names(&destination), ["f.txt"]);
        let noise = dir.path().join("noise.dat");
        std::fs::write(&noise, vec![7u8; 4096]).unwrap();
        assert!(inventory(&noise, "", Limits::default(), &mut || Ok(())).is_err());
    }
}

#[cfg(test)]
mod external_tests {
    use super::*;
    use crate::security::Limits;

    #[test]
    fn opens_rare_format_through_7zip() {
        let Some(tool) = external_tool() else { return };
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("d/x")).unwrap();
        std::fs::write(dir.path().join("d/x/f.txt"), "payload").unwrap();
        let wim = dir.path().join("rare.wim");
        let ok = std::process::Command::new(tool)
            .current_dir(dir.path())
            .args(["a", "-twim"])
            .arg(&wim)
            .arg("d")
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok);
        let inv = inventory(&wim, "", Limits::default(), &mut || Ok(())).unwrap();
        assert!(inv.engine.contains("7-Zip"), "{}", inv.engine);
        let mut got = Vec::new();
        visit(
            &wim,
            "",
            &[],
            Limits::default(),
            &mut || Ok(()),
            &mut |e, r| {
                let mut s = String::new();
                r.read_to_string(&mut s)?;
                got.push((e.name.clone(), s));
                Ok(())
            },
        )
        .unwrap();
        assert!(
            got.iter()
                .any(|(n, s)| n.ends_with("f.txt") && s == "payload"),
            "{got:?}"
        );
    }
}
