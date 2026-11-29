use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use anyhow::{Context, Result};
use tempfile::NamedTempFile;

/// Как далеко от начала файла ищем встроенный архив (SFX, установщики, образы).
const SCAN_LIMIT: u64 = 64 * 1024 * 1024;
const MAX_CANDIDATES: usize = 256;

const SIGNATURES: &[(&[u8], &str)] = &[
    (b"PK\x03\x04", "ZIP"),
    (b"7z\xBC\xAF\x27\x1C", "7Z"),
    (b"Rar!\x1A\x07", "RAR"),
    (b"\x1F\x8B\x08", "GZIP"),
    (b"BZh", "BZIP2"),
    (b"\xFD7zXZ\x00", "XZ"),
    (b"\x28\xB5\x2F\xFD", "ZSTD"),
    (b"MSCF", "CAB"),
    (b"!<arch>\n", "AR"),
    (b"ISc(", "InstallShield CAB"),
    (b"\x5D\x00\x00", "LZMA"),
];

/// Копия файла, начинающаяся с сигнатуры встроенного архива.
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

/// Ищет архив внутри другого файла и копирует его во временный файл.
pub(super) fn find(path: &Path) -> Result<Option<Trimmed>> {
    let mut source = File::open(path)?;
    let len = source.metadata()?.len();
    let window = len.min(SCAN_LIMIT);
    let mut buffer =
        vec![0_u8; usize::try_from(window).context("Файл слишком велик")?];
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

/// Верно, если буфер уже начинается с известного заголовка архива.
pub(super) fn starts_with_archive(buffer: &[u8]) -> bool {
    SIGNATURES
        .iter()
        .any(|(signature, kind)| buffer.starts_with(signature) && plausible(buffer, 0, kind))
}

fn locate(buffer: &[u8]) -> Option<(usize, &'static str)> {
    SIGNATURES
        .iter()
        .filter_map(|(signature, kind)| {
            let mut start = 0;
            let mut tried = 0;
            while let Some(offset) = position(&buffer[start..], signature) {
                let offset = start + offset;
                if plausible(buffer, offset, kind) {
                    return Some((offset, *kind));
                }
                tried += 1;
                if tried >= MAX_CANDIDATES {
                    return None;
                }
                start = offset + 1;
            }
            None
        })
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

fn le16(buffer: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(buffer.get(at..at + 2)?.try_into().ok()?))
}

fn le32(buffer: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(buffer.get(at..at + 4)?.try_into().ok()?))
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFF_u32;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// Отсеивает случайные совпадения сигнатур внутри машинного кода.
fn plausible(buffer: &[u8], at: usize, kind: &str) -> bool {
    let rest = &buffer[at.min(buffer.len())..];
    match kind {
        "ZIP" => {
            let name_len = le16(rest, 26).map_or(0, usize::from);
            le16(rest, 4).is_some_and(|version| version <= 100)
                && le16(rest, 8)
                    .is_some_and(|method| matches!(method, 0 | 8 | 9 | 12 | 14 | 93 | 95 | 98 | 99))
                && (1..=1024).contains(&name_len)
                && rest
                    .get(30..30 + name_len)
                    .is_some_and(|name| name.iter().all(|byte| *byte >= 0x20 && *byte != 0x7F))
        }
        "7Z" => {
            rest.len() >= 32
                && rest[6] == 0
                && rest[7] <= 4
                && le32(rest, 8) == Some(crc32(&rest[12..32]))
        }
        "RAR" => matches!(rest.get(6), Some(0)) || rest.get(6..8) == Some(&[1, 0]),
        "GZIP" => rest.len() >= 10 && rest[3] & 0xE0 == 0 && matches!(rest[8], 0 | 2 | 4),
        "BZIP2" => {
            rest.len() >= 10
                && (b'1'..=b'9').contains(&rest[3])
                && rest[4..10] == [0x31, 0x41, 0x59, 0x26, 0x53, 0x59]
        }
        "XZ" => rest.len() >= 8 && rest[6] == 0 && rest[7] <= 0x0F,
        "ZSTD" => rest.len() >= 6 && rest[4] & 0x18 == 0,
        "CAB" => rest.len() >= 26 && rest[4..8] == [0; 4] && rest[24] == 3 && rest[25] == 1,
        "LZMA" => rest.len() >= 13 && rest[0] < 225 && rest[5..13] != [0; 8],
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::{locate, plausible, position, starts_with_archive};

    #[test]
    fn finds_signatures() {
        assert_eq!(position(b"xxPK\x03\x04yy", b"PK\x03\x04"), Some(2));
        assert_eq!(position(b"abc", b"PK\x03\x04"), None);
        let mut header = b"PK\x03\x04".to_vec();
        header.resize(30, 0);
        header[4] = 20;
        header[8] = 8;
        header[26] = 5;
        header.extend(b"a.txt");
        let mut data = b"MZ....".to_vec();
        data.extend(&header);
        assert_eq!(locate(&data), Some((6, "ZIP")));
        assert!(plausible(&data, 6, "ZIP"));
        assert!(starts_with_archive(&header));
        assert!(!starts_with_archive(b"MZ\x90\x00"));
    }

    #[test]
    fn rejects_noise() {
        assert_eq!(locate(b"PK\x03\x04 random machine code"), None);
    }
}
