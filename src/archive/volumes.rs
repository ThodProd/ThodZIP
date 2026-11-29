use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};

pub(super) struct Source {
    parts: Vec<PathBuf>,
    offsets: Vec<u64>,
}

impl Source {
    pub(super) fn find(path: &Path) -> Result<Self> {
        let filename = path
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or_default();
        let parent = path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let parts = if let Some((base, index)) = number(filename) {
            let mut paths = BTreeMap::new();
            for file in fs::read_dir(parent)? {
                let file = file?;
                let name = file.file_name();
                if let Some((prefix, part)) = name.to_str().and_then(number) {
                    if base.eq_ignore_ascii_case(prefix) {
                        ensure!(
                            paths.insert(part, file.path()).is_none(),
                            "Повторяющийся том: {part:03}"
                        );
                    }
                }
            }
            let last = paths
                .last_key_value()
                .map(|(part, _)| *part)
                .unwrap_or(index);
            for part in 1..=last {
                ensure!(
                    paths.contains_key(&part),
                    "Отсутствует том {base}.{part:03}"
                );
            }
            paths.into_values().collect()
        } else {
            vec![path.to_owned()]
        };
        let mut offsets = vec![0_u64];
        for part in &parts {
            let meta = fs::symlink_metadata(part)?;
            ensure!(
                meta.is_file() && !crate::security::is_redirect(&meta),
                "Недоступен том: {}",
                part.display()
            );
            offsets.push(
                offsets
                    .last()
                    .unwrap_or(&0)
                    .checked_add(meta.len())
                    .context("Архив слишком велик")?,
            );
        }
        Ok(Self { parts, offsets })
    }

    pub(super) fn path(&self) -> &Path {
        &self.parts[0]
    }

    pub(super) fn len(&self) -> u64 {
        self.offsets[self.parts.len()]
    }

    pub(super) fn split(&self) -> bool {
        self.parts.len() != 1
    }

    pub(super) fn reader(&self) -> BufReader<VolumeReader<'_>> {
        BufReader::with_capacity(
            256 * 1024,
            VolumeReader {
                set: self,
                position: 0,
                current: None,
            },
        )
    }
}

fn number(name: &str) -> Option<(&str, u16)> {
    let (base, suffix) = name.rsplit_once('.')?;
    if suffix.len() != 3 || !suffix.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let index = suffix.parse().ok()?;
    (index > 0).then_some((base, index))
}

pub(super) struct VolumeReader<'a> {
    set: &'a Source,
    position: u64,
    current: Option<(usize, File)>,
}

impl Read for VolumeReader<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.position >= self.set.len() || buffer.is_empty() {
            return Ok(0);
        }
        let index = self
            .set
            .offsets
            .partition_point(|offset| *offset <= self.position)
            - 1;
        if self.current.as_ref().is_none_or(|(open, _)| *open != index) {
            self.current = Some((index, File::open(&self.set.parts[index])?));
        }
        let (_, file) = self
            .current
            .as_mut()
            .ok_or_else(|| io::Error::other("Не удалось открыть том"))?;
        file.seek(SeekFrom::Start(self.position - self.set.offsets[index]))?;
        let available = self.set.offsets[index + 1] - self.position;
        let amount = buffer
            .len()
            .min(usize::try_from(available).unwrap_or(usize::MAX));
        let count = file.read(&mut buffer[..amount])?;
        if count == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Том обрывается раньше ожидаемого",
            ));
        }
        self.position += count as u64;
        Ok(count)
    }
}

impl Seek for VolumeReader<'_> {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.position = match position {
            SeekFrom::Start(offset) => Some(offset),
            SeekFrom::End(offset) => self.set.len().checked_add_signed(offset),
            SeekFrom::Current(offset) => self.position.checked_add_signed(offset),
        }
        .ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "Недопустимая позиция в архиве")
        })?;
        Ok(self.position)
    }
}
