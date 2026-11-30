use std::fs::{self, File};
use std::io::{BufRead, Read, Seek, SeekFrom};
use std::path::Path;

use anyhow::{Context, Result, ensure};
use sevenz_rust2::{ArchiveEntry, ArchiveReader, Password};
use zip::ZipArchive;

use super::embedded::{self, Trimmed};
use super::external;
use super::tar_reader::{self, Filter};
use super::volumes::{Source, VolumeReader};
#[cfg(windows)]
use super::windows_archive::ReadArchive;
use super::{Check, Entry, Inventory, Selection, Visit};
use crate::security::{Limits, archive_path, is_redirect};

#[derive(Clone, Copy)]
enum Engine {
    Zip,
    SevenZip,
    Tar(Filter),
    /// Всё остальное: встроенный движок Windows, затем установленный 7-Zip.
    Generic,
}

fn engine(source: &Source) -> Result<Engine> {
    let mut input = source.reader();
    let signature = input.fill_buf()?;
    let sniffed = match signature {
        [0x37, 0x7a, 0xbc, 0xaf, 0x27, 0x1c, ..] => Some(Engine::SevenZip),
        [b'P', b'K', 3, 4, ..] | [b'P', b'K', 5, 6, ..] => Some(Engine::Zip),
        _ => Filter::sniff(signature).map(Engine::Tar),
    };
    if let Some(engine) = sniffed {
        return Ok(engine);
    }
    // ZIP с «хвостом»: самораспаковывающийся EXE, JAR с заглушкой и т. п.
    Ok(if zip_tail(source) {
        Engine::Zip
    } else {
        Engine::Generic
    })
}

/// Ищет конец центрального каталога ZIP в последних 64 КиБ файла.
fn zip_tail(source: &Source) -> bool {
    let len = source.len();
    if len < 22 {
        return false;
    }
    let mut reader = source.reader();
    if reader
        .seek(SeekFrom::Start(len.saturating_sub(65_557)))
        .is_err()
    {
        return false;
    }
    let mut tail = Vec::new();
    if reader.read_to_end(&mut tail).is_err() {
        return false;
    }
    tail.windows(4).any(|window| window == b"PK\x05\x06")
        && ZipArchive::new(source.reader()).is_ok_and(|archive| !archive.is_empty())
}

/// Есть ли в файле (например, в EXE) присоединённый ZIP-архив.
pub fn has_zip_tail(path: &Path) -> bool {
    Source::find(path).is_ok_and(|source| zip_tail(&source))
}

/// Opens a file, digging out an archive hidden behind a self-extracting stub
/// when the outer file is not a format the built-in engines recognise.
fn open(path: &Path) -> Result<(Source, Option<Trimmed>)> {
    let source = Source::find(path)?;
    if source.split() || !matches!(engine(&source)?, Engine::Generic) {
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
        Engine::Generic => {
            let (kind, entries) = generic_list(source.path(), password, source.split(), check)?;
            output.engine = kind;
            for entry in entries {
                check()?;
                add(&mut output, entry)?;
            }
        }
    }
    if let Some(inner) = &trimmed {
        output.engine = format!("{} · {}", output.engine, inner.kind());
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
    let selection = Selection::new(selected);
    let mut emit = |mut entry: Entry, reader: &mut dyn Read| -> Result<()> {
        entry.name = archive_path(&entry.name, limits.depth)?;
        ensure!(
            !entry.special,
            "Ссылка или специальный файл: {}",
            entry.name
        );
        if selection.contains(&entry.name) {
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
                if !selection.contains(&name) {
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
                emit(metadata, &mut reader)?;
            }
        }
        Engine::SevenZip => {
            let mut archive = sevenz(&source, password)?;
            let mut failure = None;
            archive.for_each_entries(|entry, reader| {
                if let Err(error) = check().and_then(|()| emit(sevenz_entry(entry), reader)) {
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
                emit(entry.clone(), reader)
            })?;
        }
        Engine::Generic => {
            generic_visit(
                source.path(),
                password,
                source.split(),
                selected,
                limits.depth,
                check,
                &mut emit,
            )?;
        }
    }
    Ok(())
}

type Emit<'a> = dyn FnMut(Entry, &mut dyn Read) -> Result<()> + 'a;

const UNKNOWN: &str = "Формат файла не распознан. Для RAR и редких форматов установите 7-Zip или положите 7z.exe рядом с ThodZIP.";

fn is_cancel(error: &anyhow::Error) -> bool {
    error.to_string().contains("отменена")
}

fn needs_password(error: &anyhow::Error) -> bool {
    let text = error.to_string().to_lowercase();
    text.contains("парол") || text.contains("password") || text.contains("passphrase")
}

fn finish(failure: Option<anyhow::Error>) -> anyhow::Error {
    match failure {
        Some(error) if needs_password(&error) => error,
        Some(error) => anyhow::anyhow!("{UNKNOWN} ({error})"),
        None => anyhow::anyhow!(UNKNOWN),
    }
}

#[cfg(windows)]
fn native_list(path: &Path, password: &str, check: &mut Check<'_>) -> Result<Vec<Entry>> {
    let mut archive = ReadArchive::open(path, password)?;
    let mut entries = Vec::new();
    while let Some(entry) = archive
        .next_entry()
        .context("Не удалось прочитать заголовок архива")?
    {
        check()?;
        if !entry.name.is_empty() {
            entries.push(entry);
        }
        archive.skip_data()?;
    }
    Ok(entries)
}

#[cfg(windows)]
fn native_visit(
    path: &Path,
    password: &str,
    check: &mut Check<'_>,
    emit: &mut Emit<'_>,
    started: &mut bool,
) -> Result<()> {
    let mut archive = ReadArchive::open(path, password)?;
    while let Some(entry) = archive
        .next_entry()
        .context("Не удалось прочитать заголовок архива")?
    {
        check()?;
        if !entry.name.is_empty() {
            *started = true;
            emit(entry, &mut archive)?;
        }
        archive.skip_data()?;
    }
    Ok(())
}

/// Перебирает запасные движки по очереди: встроенный Windows, затем 7-Zip.
fn generic_list(
    path: &Path,
    password: &str,
    split: bool,
    check: &mut Check<'_>,
) -> Result<(String, Vec<Entry>)> {
    let mut failure: Option<anyhow::Error> = None;
    #[cfg(windows)]
    if !split {
        match native_list(path, password, check) {
            Ok(entries) => return Ok(("libarchive".to_owned(), entries)),
            Err(error) if is_cancel(&error) => return Err(error),
            Err(error) => failure = Some(error),
        }
    }
    let _ = split;
    if let Some(tool) = external::tool() {
        match external::list(&tool, path, password, check) {
            Ok((kind, entries)) => {
                let label = if kind.is_empty() {
                    "7-Zip".to_owned()
                } else {
                    format!("7-Zip · {kind}")
                };
                return Ok((label, entries));
            }
            Err(error) if is_cancel(&error) => return Err(error),
            Err(error) => failure = Some(error),
        }
    }
    Err(finish(failure))
}

fn generic_visit(
    path: &Path,
    password: &str,
    split: bool,
    selected: &[String],
    depth: usize,
    check: &mut Check<'_>,
    emit: &mut Emit<'_>,
) -> Result<()> {
    let mut failure: Option<anyhow::Error> = None;
    #[cfg(windows)]
    if !split {
        let mut started = false;
        match native_visit(path, password, check, emit, &mut started) {
            Ok(()) => return Ok(()),
            Err(error) if started || is_cancel(&error) => return Err(error),
            Err(error) => failure = Some(error),
        }
    }
    let _ = split;
    if let Some(tool) = external::tool() {
        return external_visit(&tool, path, password, selected, depth, check, emit);
    }
    Err(finish(failure))
}

/// 7-Zip распаковывает во временную папку, откуда файлы читаются как обычный поток.
fn external_visit(
    tool: &Path,
    path: &Path,
    password: &str,
    selected: &[String],
    depth: usize,
    check: &mut Check<'_>,
    emit: &mut Emit<'_>,
) -> Result<()> {
    let (_, entries) = external::list(tool, path, password, check)?;
    let selection = Selection::new(selected);
    let mut wanted = Vec::new();
    for mut entry in entries {
        entry.name = entry
            .name
            .replace('\\', "/")
            .trim_end_matches('/')
            .to_owned();
        let name = archive_path(&entry.name, depth)?;
        ensure!(!entry.special, "Ссылка или специальный файл: {name}");
        if selection.contains(&name) {
            entry.name = name;
            wanted.push(entry);
        }
    }
    if wanted.is_empty() {
        return Ok(());
    }
    let temp = tempfile::tempdir().context("Не удалось создать временную папку")?;
    external::extract(tool, path, password, selected, temp.path(), check)?;
    for entry in wanted {
        check()?;
        if entry.folder {
            emit(entry, &mut std::io::empty())?;
            continue;
        }
        let target = temp.path().join(&entry.name);
        if let Some((parents, _)) = entry.name.rsplit_once('/') {
            let mut parent = temp.path().to_owned();
            for component in parents.split('/') {
                parent.push(component);
                crate::security::plain_directory(&parent)?;
            }
        }
        let info = fs::symlink_metadata(&target)
            .with_context(|| format!("7-Zip не создал файл: {}", entry.name))?;
        ensure!(
            info.is_file() && !is_redirect(&info),
            "Небезопасный файл: {}",
            entry.name
        );
        let mut file = File::open(&target)?;
        emit(entry, &mut file)?;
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
