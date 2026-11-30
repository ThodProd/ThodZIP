use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::archive::Format;
use crate::security::Limits;

pub const MENU_DISABLED_MARKER: &str = "explorer-menu.disabled";
pub const CASCADE_MENU_MARKER: &str = "explorer-menu.cascade";

/// Группы ассоциаций как на вкладке «Интеграция» в WinRAR: подпись и расширения.
pub const ASSOCIATION_GROUPS: &[(&str, &[&str])] = &[
    ("RAR", &[".rar"]),
    ("ZIP", &[".zip", ".zipx"]),
    ("7-Zip", &[".7z"]),
    ("ACE", &[".ace"]),
    ("ARJ", &[".arj"]),
    ("BZ2", &[".bz2", ".tbz2", ".tbz"]),
    ("CAB", &[".cab"]),
    ("GZip", &[".gz", ".tgz"]),
    ("ISO", &[".iso"]),
    ("JAR", &[".jar"]),
    ("LZH", &[".lzh", ".lha"]),
    ("TAR", &[".tar"]),
    ("UUE", &[".uue"]),
    ("XZ", &[".xz", ".txz"]),
    ("Z", &[".z"]),
    ("ZST", &[".zst", ".tzst"]),
    ("WIM", &[".wim"]),
    ("CPIO/DEB/RPM", &[".cpio", ".deb", ".rpm"]),
    ("LZ/LZ4", &[".lz", ".lz4"]),
];

/// Дополнительные форматы, с которыми ThodZIP появляется в «Открыть с помощью».
pub const EXTRA_OPEN_WITH: &[&str] = &[
    ".apk", ".cbz", ".cbr", ".cb7", ".epub", ".xpi", ".img", ".vhd", ".dmg",
];

/// Разбирает строку пользовательских расширений: «abc, .def xyz».
pub fn parse_extensions(text: &str) -> Vec<String> {
    text.split(|c: char| c == ',' || c == ';' || c.is_whitespace())
        .map(|part| part.trim().trim_start_matches('.').to_ascii_lowercase())
        .filter(|part| {
            !part.is_empty() && part.len() <= 32 && part.chars().all(|c| c.is_ascii_alphanumeric())
        })
        .map(|part| format!(".{part}"))
        .collect()
}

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
    /// Отмеченные группы ассоциаций (названия из ASSOCIATION_GROUPS).
    pub associations: Vec<String>,
    pub custom_extensions: String,
    #[serde(skip)]
    pub shell_menu: bool,
    #[serde(skip)]
    pub cascade_menu: bool,
    pub menu_icons: bool,
}

impl Settings {
    /// Все расширения, которые нужно сделать «по умолчанию» для ThodZIP.
    pub fn associated_extensions(&self) -> Vec<String> {
        let mut all: Vec<String> = ASSOCIATION_GROUPS
            .iter()
            .filter(|(name, _)| self.associations.iter().any(|item| item == name))
            .flat_map(|(_, exts)| exts.iter().map(|e| (*e).to_owned()))
            .collect();
        all.extend(parse_extensions(&self.custom_extensions));
        all.sort_unstable();
        all.dedup();
        all
    }

    /// Все известные архивные расширения (для пунктов меню и «Открыть с помощью»).
    pub fn known_extensions(&self) -> Vec<String> {
        let mut all: Vec<String> = ASSOCIATION_GROUPS
            .iter()
            .flat_map(|(_, exts)| exts.iter().map(|e| (*e).to_owned()))
            .chain(EXTRA_OPEN_WITH.iter().map(|e| (*e).to_owned()))
            .collect();
        all.extend(parse_extensions(&self.custom_extensions));
        all.sort_unstable();
        all.dedup();
        all
    }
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
            associations: ASSOCIATION_GROUPS
                .iter()
                .map(|(name, _)| (*name).to_owned())
                .collect(),
            custom_extensions: String::new(),
            shell_menu: true,
            cascade_menu: false,
            menu_icons: true,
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
        let Ok(directory) = data_dir() else {
            return Self::default();
        };
        let mut settings: Self = fs::read(directory.join("settings.json"))
            .ok()
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default();
        settings.shell_menu = !directory.join(MENU_DISABLED_MARKER).is_file();
        settings.cascade_menu = directory.join(CASCADE_MENU_MARKER).is_file();
        settings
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
