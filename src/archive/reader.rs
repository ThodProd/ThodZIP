use std::io::{BufRead, Read};
use std::path::Path;

use anyhow::{Context, Result, ensure};
use sevenz_rust2::{ArchiveEntry, ArchiveReader, Password};
use zip::ZipArchive;

use super::embedded::{self, Trimmed};
use super::tar_reader::{self, Filter};
use super::volumes::{Source, VolumeReader};
#[cfg(windows)]
use super::windows_archive::ReadArchive;
use super::{Check, Entry, Inventory, Visit, is_selected};
use crate::security::{Limits, archive_path};

#[derive(Clone, Copy)]
enum Engine {
    Zip,
    SevenZip,
    Tar(Filter),
    Libarchive,
}

fn engine(source: &Source) -> Result<Engine> {
    let mut input = source.reader();
    let signature = input.fill_buf()?;
    Ok(match signature {
        [0x37, 0x7a, 0xbc, 0xaf, 0x27, 0x1c, ..] => Engine::SevenZip,
        [b'P', b'K', 3, 4, ..] | [b'P', b'K', 5, 6, ..] => Engine::Zip,
        _ => Filter::sniff(signature).map_or(Engine::Libarchive, Engine::Tar),
    })
}

/// Opens a file, digging out an archive hidden behind a self-extracting stub
/// when the outer file is not a format the built-in engines recognise.
fn open(path: &Path) -> Result<(Source, Option<Trimmed>)> {
    let source = Source::find(path)?;
    if source.split() || !matches!(engine(&source)?, Engine::Libarchive) {
        return Ok((source, None));
    }
    let mut head = Vec::new();
    source
        .reader()
        .take(64 * 1024)
        .read_to_end(&mut head)
        .context("Не удалось прочитать начало файла")?;
    if embedded::starts_with_archive(&head) {
        return Ok((source, None));
    }
    let Some(trimmed) = embedded::find(source.path())? else {
        return Ok((source, None));
    };
    let source = Source::find(trimmed.path())?;
    Ok((source, Some(trimmed)))
}

pub fn inventory(
    path: &Path,
    password: &str,
    limits: Limits,
    check: &mut Check<'_>,
) -> Result<Inventory> {
    let (source, trimmed) = open(path)?;
    let mut output = Inventory {
        entries: Vec::new(),
        packed: source.len(),
        total: 0,
        engine: String::new(),
        comment: String::new(),
    };
    let add = |output: &mut Inventory, mut entry: Entry| -> Result<()> {
        ensure!(
            output.entries.len() < limits.files,
            "Слишком много элементов в архиве"
        );
        entry.name = entry
            .name
            .replace('\\', "/")
            .trim_end_matches('/')
            .to_owned();
        output.total = output
            .total
            .checked_add(entry.size)
            .context("Недопустимый размер архива")?;
        output.entries.push(entry);
        Ok(())
    };
    match engine(&source)? {
        Engine::Zip => {
            output.engine = "ZIP".to_owned();
            let mut archive = ZipArchive::new(source.reader())?;
            output.comment = String::from_utf8_lossy(archive.comment()).into_owned();
            for index in 0..archive.len() {
                check()?;
                let entry = archive.by_index_raw(index)?;
                add(&mut output, zip_entry(&entry)?)?;
            }
        }
        Engine::SevenZip => {
            output.engine = "7Z".to_owned();
            let archive = sevenz(&source, password)?;
            for entry in &archive.archive().files {
                check()?;
                add(&mut output, sevenz_entry(entry))?;
            }
        }
        Engine::Tar(filter) => {
            output.engine = filter.name().to_owned();
            tar_reader::walk(&source, filter, limits, check, &mut |entry, _| {
                add(&mut output, entry.clone())
            })?;
        }
        Engine::Libarchive => {
            #[cfg(not(windows))]
            anyhow::bail!("Для этого формата нужен движок Windows");
            #[cfg(windows)]
            {
                output.engine = trimmed
                    .as_ref()
                    .map_or_else(|| "libarchive".to_owned(), |value| format!("libarchive · {}", value.kind()));
                ensure!(
                    !source.split(),
                    "Для этого формата разбиение на части .001 пока не поддерживается"
                );
                let mut archive = ReadArchive::open(source.path(), password)?;
                while let Some(entry) = archive
                    .next_entry()
                    .context("Не удалось прочитать заголовок архива")?
                {
                    check()?;
                    if !entry.name.is_empty() {
                        add(&mut output, entry)?;
                    }
                    archive.skip_data()?;
                }
            }
        }
    }
    Ok(output)
}

pub fn visit(
    path: &Path,
    password: &str,
    selected: &[String],
    limits: Limits,
    check: &mut Check<'_>,
    visit: &mut Visit<'_>,
) -> Result<()> {
    let actual = |mut entry: Entry, reader: &mut dyn Read, visit: &mut Visit<'_>| -> Result<()> {
        entry.name = archive_path(&entry.name, limits.depth)?;
        ensure!(
            !entry.special,
            "Ссылка или специальный файл: {}",
            entry.name
        );
        if is_selected(&entry.name, selected) {
            visit(&entry, reader)?;
        }
        Ok(())
    };
    let (source, _trimmed) = open(path)?;
    match engine(&source)? {
        Engine::Zip => {
            let mut archive = ZipArchive::new(source.reader())?;
            for index in 0..archive.len() {
                check()?;
                let metadata = zip_entry(&archive.by_index_raw(index)?)?;
                let name = archive_path(&metadata.name, limits.depth)?;
                if !is_selected(&name, selected) {
                    continue;
                }
                let mut reader = if metadata.encrypted {
                    ensure!(!password.is_empty(), "Для архива требуется пароль");
                    archive
                        .by_index_decrypt(index, password.as_bytes())
                        .context("Не удалось расшифровать ZIP")?
                } else {
                    archive.by_index(index)?
                };
                actual(metadata, &mut reader, visit)?;
            }
        }
        Engine::SevenZip => {
            let mut archive = sevenz(&source, password)?;
            let mut failure = None;
            archive.for_each_entries(|entry, reader| {
                if let Err(error) =
                    check().and_then(|()| actual(sevenz_entry(entry), reader, visit))
                {
                    failure = Some(error);
                    return Ok(false);
                }
                Ok(true)
            })?;
            if let Some(error) = failure {
                return Err(error);
            }
        }
        Engine::Tar(filter) => {
            tar_reader::walk(&source, filter, limits, check, &mut |entry, reader| {
                actual(entry.clone(), reader, visit)
            })?;
        }
        Engine::Libarchive => {
            #[cfg(not(windows))]
            anyhow::bail!("Для этого формата нужен движок Windows");
            #[cfg(windows)]
            {
                ensure!(
                    !source.split(),
                    "Для этого формата разбиение на части .001 пока не поддерживается"
                );
                let mut archive = ReadArchive::open(source.path(), password)?;
                while let Some(entry) = archive
                    .next_entry()
                    .context("Не удалось прочитать заголовок архива")?
                {
                    check()?;
                    if !entry.name.is_empty() {
                        actual(entry, &mut archive, visit)?;
                    }
                    archive.skip_data()?;
                }
            }
        }
    }
    Ok(())
}

fn sevenz<'a>(
    source: &'a Source,
    password: &str,
) -> Result<ArchiveReader<std::io::BufReader<VolumeReader<'a>>>> {
    ArchiveReader::new_with_memory_limit(source.reader(), Password::from(password), 256 * 1024)
        .context("Не удалось открыть 7Z")
}

pub(super) fn zip_entry<R: Read>(entry: &zip::read::ZipFile<'_, R>) -> Result<Entry> {
    let mut output = Entry::blank(entry.name()?);
    output.size = entry.size();
    output.packed = Some(entry.compressed_size());
    output.folder = entry.is_dir();
    output.encrypted = entry.encrypted();
    output.modified = entry
        .last_modified()
        .map(|value| value.to_string())
        .unwrap_or_default();
    if let Some(mode) = entry.unix_mode() {
        output.attributes = format!("{:04o}", mode & 0o7777);
        let kind = mode & 0o170000;
        output.special = !matches!(kind, 0 | 0o040000 | 0o100000);
    }
    Ok(output)
}

fn sevenz_entry(entry: &ArchiveEntry) -> Entry {
    let mut output = Entry::blank(&entry.name);
    output.size = entry.size;
    output.packed = (entry.compressed_size > 0).then_some(entry.compressed_size);
    output.folder = entry.is_directory;
    output.special = entry.is_anti_item
        || entry.windows_attributes & 0x400 != 0
        || (entry.windows_attributes >> 16) & 0o170000 == 0o120000;
    if entry.has_windows_attributes {
        output.attributes = format!("0x{:X}", entry.windows_attributes);
    }
    output
}
