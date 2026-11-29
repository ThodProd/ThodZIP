use std::fs::{self, Metadata};
use std::path::{Path, PathBuf};

use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Deserialize, Serialize)]
pub struct Limits {
    pub bytes: u64,
    pub files: usize,
    pub depth: usize,
    pub ratio: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            bytes: 128 * 1024 * 1024 * 1024,
            files: 100_000,
            depth: 48,
            ratio: 2_000,
        }
    }
}

pub fn archive_path(name: &str, max_depth: usize) -> Result<String> {
    let normalized = name.replace('\\', "/");
    let normalized = normalized.trim_end_matches('/');
    ensure!(!normalized.is_empty(), "Пустой путь в архиве");
    ensure!(
        normalized.split('/').count() <= max_depth,
        "Превышена допустимая вложенность: {name}"
    );
    for part in normalized.split('/') {
        let device = part
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end()
            .to_ascii_uppercase();
        let device_number = device
            .strip_prefix("COM")
            .or_else(|| device.strip_prefix("LPT"));
        ensure!(
            !part.is_empty()
                && part != "."
                && part != ".."
                && !part.ends_with([' ', '.'])
                && part.encode_utf16().count() <= 255
                && !part
                    .chars()
                    .any(|c| c.is_control() || "<>:\"|?*".contains(c))
                && !matches!(
                    device.as_str(),
                    "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
                )
                && !device_number.is_some_and(|value| matches!(
                    value,
                    "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )),
            "Небезопасный путь в архиве: {name}"
        );
    }
    Ok(normalized.to_owned())
}

pub fn is_redirect(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    metadata.file_type().is_symlink()
}

pub fn plain_directory(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.is_dir() && !is_redirect(&metadata),
        "Небезопасная папка: {}",
        path.display()
    );
    Ok(())
}

pub fn ensure_directory(root: &Path, relative: &str) -> Result<PathBuf> {
    plain_directory(root)?;
    let mut dir = root.to_owned();
    for part in relative.split('/').filter(|part| !part.is_empty()) {
        dir.push(part);
        match fs::create_dir(&dir) {
            Ok(()) => (),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(error) => bail!("Не удалось создать папку {}: {error}", dir.display()),
        }
        plain_directory(&dir)?;
    }
    Ok(dir)
}
