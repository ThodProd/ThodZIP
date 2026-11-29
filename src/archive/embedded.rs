use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use anyhow::{Context, Result};
use tempfile::NamedTempFile;

/// How far into a file we look for an embedded archive. Self-extracting
/// installers keep their payload close to the start, so 32 MiB is plenty and
/// still fast for huge executables.
const SCAN_LIMIT: u64 = 32 * 1024 * 1024;

const SIGNATURES: &[(&[u8], &str)] = &[
    (b"PK\x03\x04", "ZIP"),
    (b"7z\xBC\xAF\x27\x1C", "7Z"),
    (b"Rar!\x1A\x07", "RAR"),
    (b"\x1F\x8B\x08", "GZIP"),
    (b"BZh", "BZIP2"),
    (b"\xFD7zXZ\x00", "XZ"),
    (b"MSCF", "CAB"),
    (b"!<arch>\n", "AR"),
];

/// A copy of the file that starts at the embedded archive signature.
pub(super) struct Trimmed {
    file: NamedTempFile,
    kind: &'static str,
}

impl Trimmed {
    pub(super) fn path(&self) -> &Path {
        self.file.path()
    }

    pub(super) fn kind(&self) -> &'static str {
        self.kind
    }
}

/// Looks for an archive hidden inside another file (self-extracting EXE,
/// installer, disk image) and copies it into a temporary file.
pub(super) fn find(path: &Path) -> Result<Option<Trimmed>> {
    let mut source = File::open(path)?;
    let len = source.metadata()?.len();
    let window = len.min(SCAN_LIMIT);
    let mut buffer = vec![0_u8; usize::try_from(window).context("Файл слишком велик")?];
    source
        .read_exact(&mut buffer)
        .context("Не удалось прочитать начало файла")?;
    let Some((offset, kind)) = locate(&buffer) else {
        return Ok(None);
    };
    if offset == 0 {
        return Ok(None);
    }
    source.seek(SeekFrom::Start(offset as u64))?;
    let mut file = NamedTempFile::new().context("Не удалось создать временный файл")?;
    std::io::copy(&mut source.take(len - offset as u64), file.as_file_mut())?;
    file.as_file_mut().sync_all()?;
    Ok(Some(Trimmed { file, kind }))
}

/// Returns true when the buffer already starts with a known archive header.
pub(super) fn starts_with_archive(buffer: &[u8]) -> bool {
    SIGNATURES
        .iter()
        .any(|(signature, _)| buffer.starts_with(signature))
}

fn locate(buffer: &[u8]) -> Option<(usize, &'static str)> {
    SIGNATURES
        .iter()
        .filter_map(|(signature, kind)| position(buffer, signature).map(|offset| (offset, *kind)))
        .min_by_key(|(offset, _)| *offset)
}

fn position(buffer: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || buffer.len() < needle.len() {
        return None;
    }
    buffer
        .windows(needle.len())
        .position(|window| window == needle)
}

#[cfg(test)]
mod tests {
    use super::{locate, position, starts_with_archive};

    #[test]
    fn finds_signatures() {
        assert_eq!(position(b"xxPK\x03\x04yy", b"PK\x03\x04"), Some(2));
        assert_eq!(position(b"abc", b"PK\x03\x04"), None);
        assert_eq!(locate(b"MZ....PK\x03\x04...."), Some((6, "ZIP")));
        assert!(starts_with_archive(b"PK\x03\x04"));
        assert!(!starts_with_archive(b"MZ\x90\x00"));
    }
}
