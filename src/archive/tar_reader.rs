use std::io::{BufRead, BufReader, Read};
use std::time::{Duration, UNIX_EPOCH};

use anyhow::{Context, Result, ensure};

use super::volumes::Source;
use super::{Check, Entry, Visit};
use crate::security::Limits;

#[derive(Clone, Copy)]
pub(super) enum Filter {
    None,
    Gzip,
    Bzip2,
    Xz,
    Zstd,
}

impl Filter {
    pub(super) fn sniff(header: &[u8]) -> Option<Self> {
        match header {
            [0x1f, 0x8b, ..] => Some(Self::Gzip),
            [b'B', b'Z', b'h', ..] => Some(Self::Bzip2),
            [0xfd, b'7', b'z', b'X', b'Z', 0, ..] => Some(Self::Xz),
            [0x28, 0xb5, 0x2f, 0xfd, ..] => Some(Self::Zstd),
            _ if is_tar(header) => Some(Self::None),
            _ => None,
        }
    }

    fn open(self, source: &Source) -> Result<BufReader<Box<dyn Read + '_>>> {
        let reader = source.reader();
        let decoder: Box<dyn Read> = match self {
            Self::None => Box::new(reader),
            Self::Gzip => Box::new(flate2::read::MultiGzDecoder::new(reader)),
            Self::Bzip2 => Box::new(bzip2::read::MultiBzDecoder::new(reader)),
            Self::Xz => Box::new(lzma_rust2::XzReader::new(reader, true)),
            Self::Zstd => Box::new(zstd::Decoder::with_buffer(reader)?),
        };
        Ok(BufReader::with_capacity(256 * 1024, decoder))
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::None => "TAR",
            Self::Gzip => "GZ",
            Self::Bzip2 => "BZ2",
            Self::Xz => "XZ",
            Self::Zstd => "ZST",
        }
    }
}

pub(super) fn walk(
    source: &Source,
    filter: Filter,
    limits: Limits,
    check: &mut Check<'_>,
    visit: &mut Visit<'_>,
) -> Result<()> {
    let mut input = filter.open(source)?;
    let mut head = vec![0; 512];
    let mut count = 0;
    while count < head.len() {
        let chunk = input.read(&mut head[count..])?;
        if chunk == 0 {
            break;
        }
        count += chunk;
    }
    head.truncate(count);
    if is_tar(&head) {
        let data = head.as_slice().chain(input);
        let mut tar = tar::Archive::new(data);
        for entry in tar.entries()? {
            check()?;
            let mut item = entry?;
            let name = item.path()?;
            let name = name
                .to_str()
                .context("Имя в архиве записано в неизвестной кодировке")?;
            let kind = item.header().entry_type();
            if kind.is_dir() && matches!(name, "." | "./") {
                continue;
            }
            let mut entry = Entry::blank(name.strip_prefix("./").unwrap_or(name));
            entry.size = item.size();
            entry.folder = kind.is_dir();
            entry.special = !kind.is_dir() && !kind.is_file();
            entry.attributes = item
                .header()
                .mode()
                .map(|mode| format!("{mode:04o}"))
                .unwrap_or_default();
            entry.modified = item
                .header()
                .mtime()
                .ok()
                .and_then(|seconds| UNIX_EPOCH.checked_add(Duration::from_secs(seconds)))
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|value| value.as_secs().to_string())
                .unwrap_or_default();
            visit(&entry, &mut item)?;
        }
        let mut data = tar.into_inner();
        let mut trailing = [0; 16384];
        loop {
            check()?;
            let count = data.read(&mut trailing)?;
            if count == 0 {
                break;
            }
            ensure!(
                trailing[..count].iter().all(|&byte| byte == 0),
                "Лишние данные после конца TAR"
            );
        }
        return Ok(());
    }
    let filename = source
        .path()
        .file_name()
        .and_then(|value| value.to_str())
        .context("Не удалось определить имя файла")?;
    let without_volume = filename.strip_suffix(".001").unwrap_or(filename);
    let name = without_volume
        .rsplit_once('.')
        .map(|(base, _)| base)
        .filter(|name| !name.is_empty())
        .unwrap_or("Распакованный файл");
    let mut entry = Entry::blank(name);
    entry.packed = Some(source.len());
    entry.size = head.len() as u64;
    loop {
        check()?;
        let chunk = input.fill_buf()?;
        if chunk.is_empty() {
            break;
        }
        let count = chunk.len();
        entry.size = entry
            .size
            .checked_add(count as u64)
            .context("Недопустимый размер элемента")?;
        ensure!(
            entry.size <= limits.bytes
                && (entry.size < 64 * 1024 * 1024
                    || entry.size <= source.len().saturating_mul(limits.ratio)),
            "Объём распаковки превышает допустимый предел"
        );
        input.consume(count);
    }
    visit(&entry, &mut filter.open(source)?)
}

fn is_tar(header: &[u8]) -> bool {
    if header.len() < 512 {
        return false;
    }
    let header = &header[..512];
    if header.iter().all(|byte| *byte == 0) {
        return true;
    }
    let Ok(checksum) = std::str::from_utf8(&header[148..156]) else {
        return false;
    };
    let Ok(checksum) = u64::from_str_radix(checksum.trim_matches([' ', '\0']), 8) else {
        return false;
    };
    let calculated = header
        .iter()
        .enumerate()
        .map(|(index, &value)| {
            if (148..156).contains(&index) {
                32
            } else {
                u64::from(value)
            }
        })
        .sum::<u64>();
    checksum == calculated
}
