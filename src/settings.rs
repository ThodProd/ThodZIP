use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::archive::Format;
use crate::security::Limits;

#[derive(Clone, Copy, Default, Deserialize, PartialEq, Serialize)]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Deserialize, Serialize)]
#[serde(default)]
pub struct Settings {
    pub theme: Theme,
    pub zoom: f32,
    pub size: [f32; 2],
    pub limits: Limits,
    pub recent: Vec<PathBuf>,
    pub open_destination: bool,
    pub test_after_create: bool,
    pub show_toolbar: bool,
    pub show_status: bool,
    pub favorites: Vec<PathBuf>,
    pub last_dir: Option<PathBuf>,
    pub default_format: Format,
    pub default_level: u8,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: Theme::System,
            zoom: 1.0,
            size: [1032.0, 670.0],
            limits: Limits::default(),
            recent: Vec::new(),
            open_destination: false,
            test_after_create: true,
            show_toolbar: true,
            show_status: true,
            favorites: Vec::new(),
            last_dir: None,
            default_format: Format::Zip,
            default_level: 5,
        }
    }
}

pub fn data_dir() -> Result<PathBuf> {
    std::env::var_os("THODHUB_DATA_DIR")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            std::env::var_os("LOCALAPPDATA")
                .map(|path| PathBuf::from(path).join("ThodHUB/Data/thodzip"))
        })
        .context("Не найдена папка данных ThodZIP")
}

impl Settings {
    fn path() -> Result<PathBuf> {
        Ok(data_dir()?.join("settings.json"))
    }

    pub fn load() -> Self {
        Self::path()
            .ok()
            .and_then(|path| fs::read(path).ok())
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<()> {
        let path = Self::path()?;
        let folder = path.parent().context("Не найдена папка данных ThodZIP")?;
        fs::create_dir_all(folder)?;
        let temp = tempfile::NamedTempFile::new_in(folder)?;
        serde_json::to_writer_pretty(temp.as_file(), self)?;
        temp.as_file().sync_all()?;
        temp.persist(path)?;
        Ok(())
    }

    pub fn remember(&mut self, path: PathBuf) {
        self.recent.retain(|item| item != &path);
        self.recent.insert(0, path);
        self.recent.truncate(12);
    }
}
