use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use sevenz_rust2::{
    ArchiveEntry, ArchiveWriter, EncoderConfiguration, EncoderMethod, Password,
    encoder_options::{AesEncoderOptions, Lzma2Options},
};
use tempfile::NamedTempFile;
use walkdir::WalkDir;
use zip::{AesMode, CompressionMethod, ZipWriter, write::SimpleFileOptions};

use super::{CreateOptions, Format, Progress, Selection, ZipEdit, buffered_file};
use crate::security::{Limits, archive_path, is_redirect};

struct Source {
    path: PathBuf,
    name: String,
    folder: bool,
    size: u64,
}

pub fn create(
    options: &CreateOptions,
    limits: Limits,
    progress: &mut Progress<'_>,
) -> Result<Vec<PathBuf>> {
    ensure!(options.level <= 9, "Неверный уровень сжатия");
    ensure!(
        !options.sfx || (options.format == Format::Zip && options.volume_bytes.is_none()),
        "SFX-архив можно создать только в формате ZIP без разбиения на тома"
    );
    ensure!(
        options.password.is_empty() || options.format.supports_password(),
        "Формат не поддерживает пароль"
    );
    let parent = options
        .destination
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .canonicalize()?;
    let destination = parent.join(
        options
            .destination
            .file_name()
            .context("Нет имени архива")?,
    );
    progress("Список файлов", 0)?;
    let sources = sources(&options.sources, &destination, limits, progress)?;
    ensure!(!sources.is_empty(), "Выберите файлы или папки");
    if options.format == Format::Rar {
        return write_rar(options, &destination, progress);
    }
    let file = NamedTempFile::new_in(parent)?;
    match options.format {
        Format::Zip => write_zip(file.reopen()?, &sources, options, progress)?,
        Format::SevenZip => write_7z(file.reopen()?, &sources, options, progress)?,
        _ => write_tar(file.path(), &sources, options, progress)?,
    }
    file.as_file().sync_all()?;
    progress("Сохранение", 0)?;
    if options.sfx {
        return make_sfx(file.path(), &destination);
    }
    if let Some(size) = options.volume_bytes {
        return split(file.path(), &destination, size, progress);
    }
    file.persist_noclobber(&destination)
        .context("Не удалось сохранить новый архив")?;
    Ok(vec![destination])
}

fn write_rar(
    options: &CreateOptions,
    destination: &Path,
    progress: &mut Progress<'_>,
) -> Result<Vec<PathBuf>> {
    let tool = super::external::rar_tool().context(
        "Создание RAR возможно только при установленном WinRAR (Rar.exe): формат RAR закрытый. Выберите ZIP или 7Z.",
    )?;
    ensure!(
        options.volume_bytes.is_none() && !options.sfx,
        "Для RAR тома и SFX недоступны в ThodZIP"
    );
    ensure!(
        !destination.exists(),
        "Файл уже существует: {}",
        destination.display()
    );
    let parent = destination.parent().context("Нет папки архива")?;
    let stage = tempfile::tempdir_in(parent)?;
    let archive = stage.path().join("archive.rar");
    let comment = stage.path().join("comment.txt");
    if !options.comment.is_empty() {
        let utf16: Vec<u8> = std::iter::once(0xFEFF_u16)
            .chain(options.comment.encode_utf16())
            .flat_map(u16::to_le_bytes)
            .collect();
        fs::write(&comment, utf16)?;
    }
    let sources: Vec<PathBuf> = options
        .sources
        .iter()
        .map(|p| p.canonicalize())
        .collect::<io::Result<_>>()?;
    super::external::rar_create(
        &tool,
        &archive,
        &sources,
        options,
        (!options.comment.is_empty()).then_some(comment.as_path()),
        &mut || progress("Упаковка RAR", 0),
    )?;
    fs::OpenOptions::new()
        .write(true)
        .open(&archive)?
        .sync_all()
        .context("Не удалось записать RAR-архив на диск")?;
    tempfile::TempPath::try_from_path(archive)?
        .persist_noclobber(destination)
        .context("Не удалось сохранить новый RAR-архив")?;
    Ok(vec![destination.to_owned()])
}

fn sources(
    paths: &[PathBuf],
    destination: &Path,
    limits: Limits,
    progress: &mut Progress<'_>,
) -> Result<Vec<Source>> {
    let mut files = Vec::new();
    let mut names = HashSet::new();
    for root in paths {
        let root = root.canonicalize()?;
        ensure!(
            !destination.starts_with(&root),
            "Архив должен находиться вне исходной папки"
        );
        let root_name = root
            .file_name()
            .and_then(|value| value.to_str())
            .context("Нельзя добавить диск как папку")?;
        for item in WalkDir::new(&root)
            .follow_links(false)
            .follow_root_links(false)
            .sort_by_file_name()
        {
            let item = item?;
            progress("Список файлов", 0)?;
            ensure!(
                files.len() < limits.files,
                "Превышен лимит количества файлов"
            );
            let path = item.path();
            let metadata = fs::symlink_metadata(path)?;
            ensure!(
                !is_redirect(&metadata) && (metadata.is_file() || metadata.is_dir()),
                "Ссылка или специальный файл: {}",
                path.display()
            );
            let relative = path.strip_prefix(&root)?;
            let name = if relative.as_os_str().is_empty() {
                root_name.to_owned()
            } else {
                format!(
                    "{root_name}/{}",
                    relative.to_str().context("Недопустимое имя файла")?
                )
            };
            let name = archive_path(&name, limits.depth)?;
            ensure!(
                names.insert(name.to_lowercase()),
                "Повторяющийся путь: {name}"
            );
            files.push(Source {
                path: path.to_owned(),
                name,
                folder: metadata.is_dir(),
                size: if metadata.is_dir() { 0 } else { metadata.len() },
            });
        }
    }
    Ok(files)
}

fn write_zip(
    file: File,
    sources: &[Source],
    options: &CreateOptions,
    progress: &mut Progress<'_>,
) -> Result<()> {
    let mut archive = ZipWriter::new(file);
    add_zip(
        &mut archive,
        sources,
        options.level,
        &options.password,
        progress,
    )?;
    if !options.comment.is_empty() {
        archive.set_raw_comment(options.comment.clone().into_bytes().into_boxed_slice())?;
    }
    archive.finish()?.sync_all()?;
    Ok(())
}

/// Самораспаковывающийся архив: сама программа + ZIP в конце файла. При запуске
/// программа находит архив в собственном EXE и предлагает его распаковать.
fn make_sfx(zip: &Path, destination: &Path) -> Result<Vec<PathBuf>> {
    let exe = std::env::current_exe().context("Не удалось найти файл программы")?;
    ensure!(
        !super::has_zip_tail(&exe),
        "Нельзя создать SFX из программы, которая уже содержит архив"
    );
    let parent = destination.parent().context("Нет папки архива")?;
    let mut output = NamedTempFile::new_in(parent)?;
    io::copy(&mut buffered_file(&exe)?, &mut output)?;
    io::copy(&mut buffered_file(zip)?, &mut output)?;
    output.as_file().sync_all()?;
    output
        .persist_noclobber(destination)
        .context("Не удалось сохранить SFX-архив")?;
    Ok(vec![destination.to_owned()])
}

fn add_zip(
    archive: &mut ZipWriter<File>,
    sources: &[Source],
    level: u8,
    password: &str,
    progress: &mut Progress<'_>,
) -> Result<()> {
    for source in sources {
        progress(&source.name, 0)?;
        if source.folder {
            archive.add_directory(format!("{}/", source.name), SimpleFileOptions::default())?;
            continue;
        }
        let mut settings = SimpleFileOptions::default()
            .large_file(source.size >= u32::MAX as u64 - 128 * 1024 * 1024);
        if level != 0 {
            settings = settings
                .compression_method(CompressionMethod::Deflated)
                .compression_level(Some(i64::from(level)));
        } else {
            settings = settings.compression_method(CompressionMethod::Stored);
        }
        if !password.is_empty() {
            settings = settings.with_aes_encryption(AesMode::Aes256, password);
        }
        archive.start_file(&source.name, settings)?;
        io::copy(&mut source_reader(source, progress)?, archive)?;
    }
    Ok(())
}

pub fn edit_zip(
    path: &Path,
    edit: &ZipEdit,
    password: &str,
    limits: Limits,
    progress: &mut Progress<'_>,
) -> Result<()> {
    let original = fs::symlink_metadata(path)?;
    ensure!(
        original.is_file() && !is_redirect(&original),
        "Небезопасный путь к архиву"
    );
    ensure!(
        path.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip")),
        "Изменение доступно только для ZIP"
    );
    let before = super::inventory(path, password, limits, &mut || progress("Список файлов", 0))?;
    before.validate(limits)?;
    ensure!(before.engine == "ZIP", "Изменение доступно только для ZIP");
    let mut incoming = Vec::new();
    let mut replaced = HashSet::new();
    if let ZipEdit::Add {
        sources: paths,
        folder,
    } = edit
    {
        incoming = sources(paths, &path.canonicalize()?, limits, progress)?;
        for input in &mut incoming {
            if !folder.is_empty() {
                input.name = archive_path(&format!("{folder}/{}", input.name), limits.depth)?;
            }
            replaced.insert(input.name.to_lowercase());
        }
        if let Some(entry) = before
            .entries
            .iter()
            .filter(|entry| entry.encrypted && !entry.folder)
            .min_by_key(|entry| entry.size)
        {
            ensure!(
                !password.is_empty(),
                "Укажите пароль, чтобы добавить файлы в зашифрованный архив"
            );
            verify_zip_password(path, password, &entry.name, limits, progress)?;
        }
    }
    let rename = if let ZipEdit::Rename { from, name } = edit {
        let base = archive_path(name, 1)?;
        let parent = from.rsplit_once('/').map(|(parent, _)| parent);
        let renamed = parent.map_or(base.clone(), |parent| format!("{parent}/{base}"));
        Some((from, renamed))
    } else {
        None
    };
    let folder = path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file = NamedTempFile::new_in(folder)?;
    let mut input = zip::ZipArchive::new(buffered_file(path)?)?;
    let mut output = ZipWriter::new(file.reopen()?);
    let comment = match edit {
        ZipEdit::Comment(text) => text.clone().into_bytes(),
        _ => input.comment().to_vec(),
    };
    output.set_raw_comment(comment.into_boxed_slice())?;
    let mut seen = std::collections::HashMap::new();
    let remove = match edit {
        ZipEdit::Remove(items) if !items.is_empty() => Some(Selection::new(items)),
        _ => None,
    };
    for index in 0..input.len() {
        let entry = input.by_index_raw(index)?;
        let name = archive_path(&entry.name()?, limits.depth)?;
        if remove
            .as_ref()
            .is_some_and(|selection| selection.contains(&name))
        {
            continue;
        }
        if replaced.contains(&name.to_lowercase()) {
            continue;
        }
        let target = if let Some((from, renamed)) = &rename {
            name.strip_prefix(from.as_str())
                .filter(|tail| tail.is_empty() || tail.starts_with('/'))
                .map_or(name.clone(), |tail| format!("{renamed}{tail}"))
        } else {
            name.clone()
        };
        progress(&name, 0)?;
        ensure!(
            seen.insert(target.to_lowercase(), entry.is_dir()).is_none(),
            "Имя уже используется: {target}"
        );
        if target == name {
            output.raw_copy_file(entry)?;
        } else {
            let renamed = if entry.is_dir() {
                format!("{target}/")
            } else {
                target
            };
            output.raw_copy_file_rename(entry, renamed)?;
        }
    }
    for source in &incoming {
        ensure!(
            seen.insert(source.name.to_lowercase(), source.folder)
                .is_none(),
            "Повторяющийся путь: {}",
            source.name
        );
    }
    ensure!(
        seen.len() <= limits.files,
        "Слишком много элементов в архиве"
    );
    for path in seen.keys() {
        let mut current = path.as_str();
        while let Some((parent, _)) = current.rsplit_once('/') {
            ensure!(
                seen.get(parent) != Some(&false),
                "Файл находится на месте папки: {parent}"
            );
            current = parent;
        }
    }
    add_zip(&mut output, &incoming, 5, password, progress)?;
    output.finish()?.sync_all()?;
    drop(input);
    let now = fs::symlink_metadata(path)?;
    ensure!(
        now.is_file()
            && !is_redirect(&now)
            && now.len() == original.len()
            && now.modified()? == original.modified()?,
        "Архив изменился во время операции"
    );
    progress("Сохранение ZIP", 0)?;
    file.persist(path)
        .context("Не удалось сохранить изменения")?;
    Ok(())
}

fn verify_zip_password(
    path: &Path,
    password: &str,
    name: &str,
    limits: Limits,
    progress: &mut Progress<'_>,
) -> Result<()> {
    let selected = [name.to_owned()];
    super::visit(
        path,
        password,
        &selected,
        limits,
        &mut || progress(name, 0),
        &mut |_, reader| {
            io::copy(reader, &mut io::sink())?;
            Ok(())
        },
    )
    .context("Не удалось проверить пароль ZIP")
}

fn write_7z(
    file: File,
    sources: &[Source],
    options: &CreateOptions,
    progress: &mut Progress<'_>,
) -> Result<()> {
    let mut archive = ArchiveWriter::new(file)?;
    let mut methods: Vec<EncoderConfiguration> = Vec::new();
    if !options.password.is_empty() {
        methods.push(AesEncoderOptions::new(Password::from(options.password.as_str())).into());
        archive.set_encrypt_header(options.hide_names);
    }
    methods.push(if options.level == 0 {
        EncoderConfiguration::new(EncoderMethod::COPY)
    } else {
        Lzma2Options::from_level(u32::from(options.level)).into()
    });
    archive.set_content_methods(methods);
    for source in sources {
        progress(&source.name, 0)?;
        if source.folder {
            archive
                .push_archive_entry(ArchiveEntry::new_directory(&source.name), None::<io::Empty>)?;
        } else {
            archive.push_archive_entry(
                ArchiveEntry::from_path(&source.path, source.name.clone()),
                Some(source_reader(source, progress)?),
            )?;
        }
    }
    archive.finish()?.sync_all()?;
    Ok(())
}

fn write_tar(
    file: &Path,
    sources: &[Source],
    options: &CreateOptions,
    progress: &mut Progress<'_>,
) -> Result<()> {
    let file = io::BufWriter::new(File::create(file)?);
    let level = u32::from(options.level);
    match options.format {
        Format::TarGz => append_tar(
            flate2::write::GzEncoder::new(file, flate2::Compression::new(level)),
            sources,
            progress,
        )?
        .finish()?
        .flush()?,
        Format::TarBz2 => append_tar(
            bzip2::write::BzEncoder::new(file, bzip2::Compression::new(level.max(1))),
            sources,
            progress,
        )?
        .finish()?
        .flush()?,
        Format::TarXz => append_tar(
            lzma_rust2::XzWriter::new(file, lzma_rust2::XzOptions::with_preset(level))?,
            sources,
            progress,
        )?
        .finish()?
        .flush()?,
        Format::TarZst => append_tar(
            zstd::Encoder::new(file, level.max(1) as i32)?,
            sources,
            progress,
        )?
        .finish()?
        .flush()?,
        _ => append_tar(file, sources, progress)?.flush()?,
    }
    Ok(())
}

fn append_tar<W: Write>(file: W, sources: &[Source], progress: &mut Progress<'_>) -> Result<W> {
    let mut output = tar::Builder::new(file);
    for source in sources {
        progress(&source.name, 0)?;
        let mut entry = tar::Header::new_gnu();
        entry.set_entry_type(if source.folder {
            tar::EntryType::Directory
        } else {
            tar::EntryType::Regular
        });
        entry.set_mode(if source.folder { 0o755 } else { 0o644 });
        entry.set_size(source.size);
        if let Ok(modified) = source
            .path
            .metadata()?
            .modified()?
            .duration_since(std::time::UNIX_EPOCH)
        {
            entry.set_mtime(modified.as_secs());
        }
        if source.folder {
            output.append_data(&mut entry, &source.name, io::empty())?;
        } else {
            output.append_data(&mut entry, &source.name, source_reader(source, progress)?)?;
        }
    }
    Ok(output.into_inner()?)
}

fn split(
    path: &Path,
    destination: &Path,
    size: u64,
    progress: &mut Progress<'_>,
) -> Result<Vec<PathBuf>> {
    ensure!(
        size >= 1024 * 1024,
        "Размер тома должен быть не менее 1 МиБ"
    );
    let count = path.metadata()?.len().div_ceil(size);
    ensure!((1..=999).contains(&count), "Допускается не более 999 томов");
    let name = destination
        .file_name()
        .context("Нет имени архива")?
        .to_string_lossy();
    let mut input = buffered_file(path)?;
    let mut temporary = Vec::new();
    let parent = destination.parent().context("Нет папки архива")?;
    let mut buffer = vec![0; 256 * 1024];
    for index in 1..=count {
        let target = destination.with_file_name(format!("{name}.{index:03}"));
        ensure!(
            !target.try_exists()?,
            "Том уже существует: {}",
            target.display()
        );
        let mut file = NamedTempFile::new_in(parent)?;
        let mut part = input.by_ref().take(size);
        loop {
            progress("Запись томов", 0)?;
            let count = part.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            file.write_all(&buffer[..count])?;
        }
        file.as_file().sync_all()?;
        temporary.push((file, target));
    }
    let mut saved = Vec::new();
    for (file, target) in temporary {
        match file.persist_noclobber(&target) {
            Ok(_) => saved.push(target),
            Err(error) => {
                for path in &saved {
                    let _ = fs::remove_file(path);
                }
                return Err(error).context("Не удалось сохранить все тома");
            }
        }
    }
    Ok(saved)
}

fn source_reader<'a>(source: &'a Source, progress: &'a mut Progress<'_>) -> Result<impl Read + 'a> {
    let info = fs::symlink_metadata(&source.path)?;
    ensure!(
        info.is_file() && !is_redirect(&info) && info.len() == source.size,
        "Исходный файл изменился: {}",
        source.path.display()
    );
    let reader = buffered_file(&source.path)?;
    Ok(ReportingReader {
        inner: reader,
        name: &source.name,
        remaining: source.size,
        progress,
    })
}

struct ReportingReader<'a, 'b, R> {
    inner: R,
    name: &'a str,
    remaining: u64,
    progress: &'a mut Progress<'b>,
}

impl<R: Read> Read for ReportingReader<'_, '_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.inner.read(buffer)?;
        if count as u64 > self.remaining
            || (count == 0 && self.remaining != 0 && !buffer.is_empty())
        {
            return Err(io::Error::other("Размер исходного файла изменился"));
        }
        self.remaining -= count as u64;
        (self.progress)(self.name, count as u64).map_err(io::Error::other)?;
        Ok(count)
    }
}
