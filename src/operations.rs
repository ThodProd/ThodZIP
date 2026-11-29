use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256, Sha512};
use tempfile::NamedTempFile;

use crate::archive::{self, CreateOptions, Entry, Inventory, ZipEdit};
use crate::security::{Limits, ensure_directory, is_redirect};

#[derive(Clone, Copy, Deserialize, PartialEq, Serialize)]
pub enum Conflict {
    Keep,
    Replace,
    Rename,
    Newer,
}

#[derive(Serialize, Deserialize)]
pub enum Request {
    Open {
        path: PathBuf,
        password: String,
    },
    Extract {
        path: PathBuf,
        password: String,
        selected: Vec<String>,
        destination: PathBuf,
        conflict: Conflict,
        flatten: bool,
    },
    /// Достаёт один файл во временную папку, чтобы открыть его программой по умолчанию.
    Run {
        path: PathBuf,
        password: String,
        name: String,
    },
    Test {
        path: PathBuf,
        password: String,
    },
    Preview {
        path: PathBuf,
        password: String,
        name: String,
    },
    Create(CreateOptions),
    Edit {
        path: PathBuf,
        password: String,
        action: ZipEdit,
    },
    Hash {
        path: PathBuf,
    },
}

#[derive(Serialize, Deserialize)]
pub enum Output {
    Open {
        path: PathBuf,
        inventory: Inventory,
    },
    Extracted {
        saved: usize,
        skipped: usize,
        destination: PathBuf,
    },
    Created(Vec<PathBuf>),
    Verified,
    Run {
        file: PathBuf,
    },
    Preview {
        name: String,
        bytes: Vec<u8>,
    },
    Hash {
        sha256: String,
        sha512: String,
    },
}

pub trait Reporter {
    fn check(&mut self) -> Result<()>;
    fn progress(
        &mut self,
        current: &str,
        bytes: u64,
        files: usize,
        total: Option<u64>,
    ) -> Result<()>;
}

pub fn run(request: &Request, limits: Limits, report: &mut impl Reporter) -> Result<Output> {
    match request {
        Request::Open { path, password } => Ok(Output::Open {
            path: path.clone(),
            inventory: archive::inventory(path, password, limits, &mut || report.check())?,
        }),
        Request::Extract {
            path,
            password,
            selected,
            destination,
            conflict,
            flatten,
        } => {
            let mut output = Extraction {
                destination,
                conflict: *conflict,
                flatten: *flatten,
                saved: 0,
                skipped: 0,
            };
            transfer(
                path,
                password,
                selected,
                limits,
                report,
                |entry, reader, progress| output.write(entry, reader, progress),
            )?;
            Ok(Output::Extracted {
                saved: output.saved,
                skipped: output.skipped,
                destination: destination.clone(),
            })
        }
        Request::Run {
            path,
            password,
            name,
        } => {
            let folder = tempfile::Builder::new().prefix("thodzip-").tempdir()?;
            let destination = folder.path().to_owned();
            // Папка остаётся на диске: файл ещё должен открыться во внешней программе.
            std::mem::forget(folder);
            let mut output = Extraction {
                destination: &destination,
                conflict: Conflict::Replace,
                flatten: false,
                saved: 0,
                skipped: 0,
            };
            transfer(
                path,
                password,
                std::slice::from_ref(name),
                limits,
                report,
                |entry, reader, progress| output.write(entry, reader, progress),
            )?;
            ensure!(output.saved == 1, "Выберите один файл");
            Ok(Output::Run {
                file: destination.join(name),
            })
        }
        Request::Test { path, password } => {
            transfer(
                path,
                password,
                &[],
                limits,
                report,
                |entry, reader, progress| {
                    if !entry.folder {
                        copy(reader, &mut io::sink(), entry.size, progress)?;
                    }
                    Ok(())
                },
            )?;
            Ok(Output::Verified)
        }
        Request::Preview {
            path,
            password,
            name,
        } => {
            let mut bytes = None;
            transfer(
                path,
                password,
                std::slice::from_ref(name),
                limits,
                report,
                |entry, reader, progress| {
                    ensure!(!entry.folder && entry.name == *name, "Выберите один файл");
                    ensure!(
                        entry.size <= 8 * 1024 * 1024,
                        "Для просмотра доступно до 8 МиБ"
                    );
                    let mut data = Vec::new();
                    copy(reader, &mut data, entry.size, progress)?;
                    bytes = Some(data);
                    Ok(())
                },
            )?;
            Ok(Output::Preview {
                name: name.clone(),
                bytes: bytes.context("Файл не найден в архиве")?,
            })
        }
        Request::Create(options) => {
            let mut bytes = 0_u64;
            let paths = archive::create(options, limits, &mut |current, count| {
                bytes = bytes.saturating_add(count);
                report.progress(current, bytes, 0, None)
            })?;
            if options.delete_after {
                // Исходные файлы удаляются только после успешной проверки готового архива.
                let first = paths.first().context("Архив не создан")?;
                transfer(
                    first,
                    &options.password,
                    &[],
                    limits,
                    report,
                    |entry, reader, progress| {
                        if !entry.folder {
                            copy(reader, &mut io::sink(), entry.size, progress)?;
                        }
                        Ok(())
                    },
                )
                .context("Проверка архива не пройдена, исходные файлы не удалены")?;
                for source in &options.sources {
                    let info = fs::symlink_metadata(source)?;
                    if info.is_dir() {
                        fs::remove_dir_all(source)?;
                    } else {
                        fs::remove_file(source)?;
                    }
                }
            }
            Ok(Output::Created(paths))
        }
        Request::Edit {
            path,
            password,
            action,
        } => {
            let mut bytes = 0_u64;
            archive::edit_zip(path, action, password, limits, &mut |name, count| {
                bytes = bytes.saturating_add(count);
                report.progress(name, bytes, 0, None)
            })?;
            Ok(Output::Open {
                path: path.clone(),
                inventory: archive::inventory(path, password, limits, &mut || report.check())?,
            })
        }
        Request::Hash { path } => digest(path, report),
    }
}

fn transfer(
    path: &Path,
    password: &str,
    selected: &[String],
    limits: Limits,
    report: &mut impl Reporter,
    mut action: impl FnMut(&Entry, &mut dyn Read, &mut dyn FnMut(u64) -> Result<()>) -> Result<()>,
) -> Result<()> {
    let archive = archive::inventory(path, password, limits, &mut || report.check())?;
    archive.validate(limits)?;
    let total = archive
        .entries
        .iter()
        .filter(|entry| {
            selected.is_empty()
                || selected.iter().any(|name| {
                    entry.name == *name
                        || entry
                            .name
                            .strip_prefix(name)
                            .is_some_and(|tail| tail.starts_with('/'))
                })
        })
        .map(|entry| entry.size)
        .sum();
    let by_name: std::collections::HashMap<_, _> = archive
        .entries
        .iter()
        .map(|entry| (entry.name.as_str(), entry))
        .collect();
    let mut processed = std::collections::HashSet::new();
    let mut bytes = 0_u64;
    let mut files = 0;
    let report = std::cell::RefCell::new(report);
    archive::visit(
        path,
        password,
        selected,
        limits,
        &mut || report.borrow_mut().check(),
        &mut |entry, data| {
            ensure!(
                processed.insert(entry.name.clone()),
                "Архив изменился во время операции"
            );
            ensure!(
                by_name
                    .get(entry.name.as_str())
                    .is_some_and(|old| old.size == entry.size && old.folder == entry.folder),
                "Архив изменился во время операции"
            );
            let mut update = |count: u64| {
                bytes = bytes.checked_add(count).context("Превышен лимит объёма")?;
                ensure!(
                    bytes <= limits.bytes && bytes <= total,
                    "Превышен лимит объёма"
                );
                report
                    .borrow_mut()
                    .progress(&entry.name, bytes, files, Some(total))
            };
            update(0)?;
            action(entry, data, &mut update)?;
            files += usize::from(!entry.folder);
            report
                .borrow_mut()
                .progress(&entry.name, bytes, files, Some(total))
        },
    )
}

struct Extraction<'a> {
    destination: &'a Path,
    conflict: Conflict,
    flatten: bool,
    saved: usize,
    skipped: usize,
}

impl Extraction<'_> {
    fn write(
        &mut self,
        entry: &Entry,
        data: &mut dyn Read,
        progress: &mut dyn FnMut(u64) -> Result<()>,
    ) -> Result<()> {
        if entry.folder {
            if !self.flatten {
                ensure_directory(self.destination, &entry.name)?;
            }
            return Ok(());
        }
        let (parent, name) = if self.flatten {
            ("", entry.name.rsplit('/').next().unwrap_or(&entry.name))
        } else {
            entry.name.rsplit_once('/').unwrap_or(("", &entry.name))
        };
        let folder = ensure_directory(self.destination, parent)?;
        let target = folder.join(name);
        let existing = match fs::symlink_metadata(&target) {
            Ok(info) => {
                ensure!(
                    info.is_file() && !is_redirect(&info),
                    "Небезопасный файл: {}",
                    target.display()
                );
                true
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => return Err(error.into()),
        };
        if existing && self.conflict == Conflict::Keep {
            self.skipped += 1;
            return Ok(());
        }
        let mut temp = NamedTempFile::new_in(&folder)?;
        copy(data, &mut temp, entry.size, progress)?;
        temp.as_file().sync_all()?;
        if existing && self.conflict == Conflict::Replace {
            temp.persist(&target).context("Не удалось заменить файл")?;
        } else if existing && self.conflict == Conflict::Rename {
            persist_with_suffix(temp, &folder, name)?;
        } else {
            temp.persist_noclobber(&target)
                .context("Не удалось сохранить файл")?;
        }
        self.saved += 1;
        Ok(())
    }
}

fn persist_with_suffix(mut file: NamedTempFile, folder: &Path, name: &str) -> Result<()> {
    let path = Path::new(name);
    let stem = path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or(name);
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .map(|ext| format!(".{ext}"))
        .unwrap_or_default();
    for index in 1..=9999 {
        let new_path = folder.join(format!("{stem} ({index}){extension}"));
        match file.persist_noclobber(new_path) {
            Ok(_) => return Ok(()),
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => file = error.file,
            Err(error) => return Err(error.into()),
        }
    }
    bail!("Не найдено свободное имя файла: {name}");
}

fn copy(
    reader: &mut dyn Read,
    writer: &mut dyn Write,
    expected: u64,
    progress: &mut dyn FnMut(u64) -> Result<()>,
) -> Result<()> {
    let mut remaining = expected;
    let mut buffer = vec![0; 256 * 1024];
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        remaining = remaining
            .checked_sub(count as u64)
            .context("Файл больше заявленного размера")?;
        progress(count as u64)?;
        writer.write_all(&buffer[..count])?;
    }
    ensure!(remaining == 0, "Архив оборван или повреждён");
    Ok(())
}

fn digest(path: &Path, report: &mut impl Reporter) -> Result<Output> {
    let mut sha256 = Sha256::new();
    let mut sha512 = Sha512::new();
    let file = File::open(path)?;
    let size = file.metadata()?.len();
    let mut input = io::BufReader::new(file);
    let mut buffer = vec![0; 256 * 1024];
    let mut bytes = 0;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    loop {
        let count = input.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        sha256.update(&buffer[..count]);
        sha512.update(&buffer[..count]);
        bytes += count as u64;
        report.progress(&name, bytes, 0, Some(size))?;
    }
    Ok(Output::Hash {
        sha256: hex::encode(sha256.finalize()),
        sha512: hex::encode(sha512.finalize()),
    })
}
