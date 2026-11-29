use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Result, ensure};
use winreg::{RegKey, RegValue, enums::*};

const CLASSES: &str = r"Software\Classes";
const APPLICATIONS: &str = r"Software\RegisteredApplications";
const CAPABILITIES: &str = r"Software\ThodZIP\Capabilities";
const PROG_ID: &str = "ThodZIP.Archive";
const APP_KEY: &str = r"Applications\ThodZIP.exe";
const NEW_KEY: &str = r".zip\ThodZIP.Archive";
const EXTENSION_NEW: &str = r".zip\ShellNew";
const BACKGROUND: &str = r"Directory\Background\shell\ThodHUB.ThodZIP.NewZip";
const OLD_BACKGROUND: &str = r"Directory\Background\shell\ThodZIP.NewZip";
const OWNER: &str = "ThodZIP.Owner";
const EXT_OWNER: &str = "ThodZIP.ExtensionOwner";
const GROUP_MARKER: &str = "ThodHubGroup";
const OLD_GROUP: &str = "ThodHUB";
const MENU_MARKER: &str = "explorer-menu.disabled";
const PACK_VERB: &str = "ThodHUB.ThodZIP.Pack";
const PACK_PASSWORD_VERB: &str = "ThodHUB.ThodZIP.PackPassword";
const EXTRACT_VERB: &str = "ThodHUB.ThodZIP.Extract";
const OLD_PACK_VERB: &str = "ThodZIP.Pack";
const OLD_PACK_PASSWORD_VERB: &str = "ThodZIP.PackPassword";
const OLD_EXTRACT_VERB: &str = "ThodZIP.Extract";
const FORMATS: &[&str] = &[
    ".zip", ".zipx", ".7z", ".rar", ".tar", ".gz", ".tgz", ".bz2", ".tbz2", ".xz", ".txz", ".zst",
    ".iso", ".cab", ".cpio", ".deb", ".rpm", ".lha", ".lzh", ".lz", ".lz4", ".jar", ".apk", ".cbz",
    ".cbr", ".cb7", ".epub", ".xpi",
];

pub fn register() -> Result<()> {
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let exe = std::env::current_exe()?;
    let exe = exe
        .to_str()
        .ok_or_else(|| io::Error::other("Не удалось прочитать путь ThodZIP"))?;
    let (classes, _) = user.create_subkey(CLASSES)?;

    let prog = owned(&classes, PROG_ID)?;
    prog.set_value("", &"ZIP-архив ThodZIP")?;
    prog.set_value("AllowSilentDefaultTakeOver", &"")?;
    prog.create_subkey("DefaultIcon")?
        .0
        .set_value("", &format!("\"{exe}\",0"))?;
    command(&prog, "open", &format!("\"{exe}\" \"%1\""))?;

    let app = owned(&classes, APP_KEY)?;
    app.set_value("FriendlyAppName", &"ThodZIP")?;
    command(&app, "open", &format!("\"{exe}\" \"%1\""))?;
    let supported = app.create_subkey("SupportedTypes")?.0;

    let capabilities = owned(&user, CAPABILITIES)?;
    capabilities.set_value("ApplicationName", &"ThodZIP")?;
    capabilities.set_value(
        "ApplicationDescription",
        &"Просмотр, создание и распаковка архивов.",
    )?;
    capabilities.set_value("ApplicationIcon", &format!("\"{exe}\",0"))?;
    let associations = capabilities.create_subkey("FileAssociations")?.0;
    for extension in FORMATS {
        let open_with = classes
            .create_subkey(format!(r"{extension}\OpenWithProgids"))?
            .0;
        open_with.set_raw_value(
            PROG_ID,
            &RegValue {
                vtype: REG_NONE,
                bytes: Vec::new(),
            },
        )?;
        associations.set_value(extension, &PROG_ID)?;
        supported.set_value(extension, &"")?;
    }
    let registered = user.create_subkey(APPLICATIONS)?.0;
    set_registration(&registered, CAPABILITIES)?;
    set_shell_new(&classes, exe)?;
    remove_context_menu(&classes)?;
    if !menu_disabled() {
        set_context_menu(&classes, exe, menu_cascade())?;
    }
    notify();
    Ok(())
}

fn menu_disabled() -> bool {
    crate::settings::data_dir()
        .map(|directory| directory.join(MENU_MARKER).is_file())
        .unwrap_or(false)
}

/// Adds or removes ThodZIP verbs in Explorer.
pub fn set_menu_enabled(enabled: bool) -> Result<()> {
    let marker = crate::settings::data_dir()?.join(MENU_MARKER);
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let (classes, _) = user.create_subkey(CLASSES)?;
    if enabled {
        let exe = std::env::current_exe()?;
        let exe = exe
            .to_str()
            .ok_or_else(|| io::Error::other("Не удалось прочитать путь ThodZIP"))?;
        remove_context_menu(&classes)?;
        set_context_menu(&classes, exe, menu_cascade())?;
        if marker.exists() {
            std::fs::remove_file(marker)?;
        }
    } else {
        if let Some(parent) = marker.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(marker, [])?;
        remove_context_menu(&classes)?;
    }
    notify();
    Ok(())
}

struct Verb {
    id: &'static str,
    label: &'static str,
    flag: &'static str,
    /// Только для архивов (иначе для любых файлов).
    archives: bool,
    /// Показывать и для папок.
    folders: bool,
    multi: &'static str,
    separator: bool,
}

/// Пункты как в WinRAR: открыть, извлечь (3 варианта), проверить, добавить (3 варианта).
const VERBS: &[Verb] = &[
    Verb {
        id: "10Open",
        label: "Открыть как архив ThodZIP",
        flag: "--open",
        archives: false,
        folders: false,
        multi: "Single",
        separator: false,
    },
    Verb {
        id: "20Extract",
        label: "Извлечь файлы…",
        flag: "--extract",
        archives: true,
        folders: false,
        multi: "Single",
        separator: true,
    },
    Verb {
        id: "21ExtractHere",
        label: "Извлечь в текущую папку",
        flag: "--extract-here",
        archives: true,
        folders: false,
        multi: "Player",
        separator: false,
    },
    Verb {
        id: "22ExtractFolder",
        label: "Извлечь в папку с именем архива",
        flag: "--extract-folder",
        archives: true,
        folders: false,
        multi: "Player",
        separator: false,
    },
    Verb {
        id: "23Test",
        label: "Проверить архив",
        flag: "--test",
        archives: true,
        folders: false,
        multi: "Single",
        separator: false,
    },
    Verb {
        id: "30Add",
        label: "Добавить в архив…",
        flag: "--add",
        archives: false,
        folders: true,
        multi: "Player",
        separator: true,
    },
    Verb {
        id: "31AddZip",
        label: "Добавить в ZIP",
        flag: "--pack",
        archives: false,
        folders: true,
        multi: "Player",
        separator: false,
    },
    Verb {
        id: "32Add7z",
        label: "Добавить в 7Z",
        flag: "--pack-7z",
        archives: false,
        folders: true,
        multi: "Player",
        separator: false,
    },
];

const FLAT_PREFIX: &str = "ThodHUB.ThodZIP.";
const MENU_PARENT: &str = "ThodHUB.ThodZIP.Menu";
const CASCADE_MARKER: &str = "explorer-menu.cascade";

fn applies_to() -> String {
    FORMATS
        .iter()
        .map(|extension| format!("System.FileExtension:=\"{extension}\""))
        .collect::<Vec<_>>()
        .join(" OR ")
}

fn menu_cascade() -> bool {
    crate::settings::data_dir()
        .map(|directory| directory.join(CASCADE_MARKER).is_file())
        .unwrap_or(false)
}

/// Переключает вид меню Проводника: одним каскадом «ThodZIP» или отдельными пунктами.
pub fn set_menu_style(cascade: bool) -> Result<()> {
    let marker = crate::settings::data_dir()?.join(CASCADE_MARKER);
    if cascade {
        if let Some(parent) = marker.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&marker, [])?;
    } else if marker.exists() {
        std::fs::remove_file(&marker)?;
    }
    if !menu_disabled() {
        let user = RegKey::predef(HKEY_CURRENT_USER);
        let (classes, _) = user.create_subkey(CLASSES)?;
        let exe = std::env::current_exe()?;
        let exe = exe
            .to_str()
            .ok_or_else(|| io::Error::other("Не удалось прочитать путь ThodZIP"))?;
        remove_context_menu(&classes)?;
        set_context_menu(&classes, exe, cascade)?;
    }
    notify();
    Ok(())
}

fn write_verb(parent: &RegKey, key: &str, verb: &Verb, exe: &str, icon: &str) -> Result<()> {
    let item = owned(parent, key)?;
    item.set_value(GROUP_MARKER, &1_u32)?;
    item.set_value("MUIVerb", &verb.label)?;
    item.set_value("Icon", &icon)?;
    item.set_value("MultiSelectModel", &verb.multi)?;
    if verb.separator {
        item.set_value("CommandFlags", &0x20_u32)?;
    }
    if verb.archives {
        item.set_value("AppliesTo", &applies_to())?;
    }
    item.create_subkey("command")?
        .0
        .set_value("", &format!("\"{exe}\" {} \"%1\"", verb.flag))?;
    Ok(())
}

/// Добавляет пункты ThodZIP в контекстное меню Проводника.
fn set_context_menu(classes: &RegKey, exe: &str, cascade: bool) -> Result<()> {
    let icon = format!("\"{exe}\",0");
    for class in ["*", "Directory"] {
        let shell = classes.create_subkey(format!(r"{class}\shell"))?.0;
        let verbs = VERBS.iter().filter(|verb| class == "*" || verb.folders);
        if cascade {
            let parent = owned(&shell, MENU_PARENT)?;
            parent.set_value(GROUP_MARKER, &1_u32)?;
            parent.set_value("MUIVerb", &"ThodZIP")?;
            parent.set_value("SubCommands", &"")?;
            parent.set_value("Icon", &icon)?;
            let nested = parent.create_subkey("shell")?.0;
            for verb in verbs {
                write_verb(&nested, verb.id, verb, exe, &icon)?;
            }
        } else {
            for verb in verbs {
                write_verb(
                    &shell,
                    &format!("{FLAT_PREFIX}{}", verb.id),
                    verb,
                    exe,
                    &icon,
                )?;
            }
        }
    }
    Ok(())
}

fn remove_context_menu(classes: &RegKey) -> Result<()> {
    for class in ["*", "Directory"] {
        let shell = optional(
            classes.open_subkey_with_flags(format!(r"{class}\shell"), KEY_READ | KEY_WRITE),
        )?;
        if let Some(shell) = &shell {
            for verb in [PACK_VERB, PACK_PASSWORD_VERB, EXTRACT_VERB, MENU_PARENT] {
                remove_owned(shell, verb)?;
            }
            for verb in VERBS {
                remove_owned(shell, &format!("{FLAT_PREFIX}{}", verb.id))?;
            }
            let old = format!(r"{OLD_GROUP}\shell");
            if let Some(children) =
                optional(shell.open_subkey_with_flags(&old, KEY_READ | KEY_WRITE))?
            {
                for verb in [OLD_PACK_VERB, OLD_PACK_PASSWORD_VERB, OLD_EXTRACT_VERB] {
                    remove_owned(&children, verb)?;
                }
            }
        }
        let old_path = format!(r"{class}\shell\{OLD_GROUP}");
        remove_group_if_empty(classes, &old_path)?;
    }
    Ok(())
}

fn remove_group_if_empty(classes: &RegKey, path: &str) -> Result<()> {
    let Some(group) = optional(classes.open_subkey(path))? else {
        return Ok(());
    };
    let ours = group.get_value::<u32, _>(GROUP_MARKER).ok() == Some(1);
    let empty = group
        .open_subkey("shell")
        .map(|shell| shell.enum_keys().flatten().next().is_none())
        .unwrap_or(true);
    drop(group);
    if ours && empty {
        optional(classes.delete_subkey_all(path))?;
    }
    Ok(())
}

fn set_shell_new(classes: &RegKey, exe: &str) -> Result<()> {
    let handler = owned(classes, NEW_KEY)?;
    let key = handler.create_subkey("ShellNew")?.0;
    set_empty_zip(&key, exe)?;
    let per_user = optional(classes.open_subkey(EXTENSION_NEW))?;
    if per_user
        .as_ref()
        .is_none_or(|key| key.get_value::<u32, _>(OWNER).ok() == Some(1))
    {
        set_empty_zip(&owned(classes, EXTENSION_NEW)?, exe)?;
    }
    let fallback = owned(classes, BACKGROUND)?;
    fallback.set_value(GROUP_MARKER, &1_u32)?;
    fallback.set_value("MUIVerb", &"Создать ZIP-архив ThodZIP")?;
    fallback.set_value("Icon", &format!("\"{exe}\",0"))?;
    fallback
        .create_subkey("command")?
        .0
        .set_value("", &format!("\"{exe}\" --new-zip \"%V\""))?;
    remove_owned(classes, OLD_BACKGROUND)?;
    Ok(())
}

fn set_empty_zip(key: &RegKey, exe: &str) -> Result<()> {
    let mut bytes = vec![b'P', b'K', 5, 6];
    bytes.resize(22, 0);
    key.set_raw_value(
        "Data",
        &RegValue {
            vtype: REG_BINARY,
            bytes,
        },
    )?;
    key.set_value("ItemName", &"ZIP-архив ThodZIP")?;
    key.set_value("IconPath", &format!("\"{exe}\",0"))?;
    Ok(())
}

fn command(key: &RegKey, name: &str, command: &str) -> Result<()> {
    key.create_subkey(format!(r"shell\{name}\command"))?
        .0
        .set_value("", &command)?;
    Ok(())
}

fn owned(root: &RegKey, path: &str) -> Result<RegKey> {
    if let Some(key) = optional(root.open_subkey(path))? {
        ensure!(
            key.get_value::<u32, _>(OWNER).ok() == Some(1),
            "Раздел реестра уже используется: {path}"
        );
    }
    let (key, _) = root.create_subkey(path)?;
    key.set_value(OWNER, &1_u32)?;
    Ok(key)
}

fn set_registration(key: &RegKey, path: &str) -> Result<()> {
    if let Some(value) = optional(key.get_value::<String, _>("ThodZIP"))? {
        ensure!(
            value.eq_ignore_ascii_case(path),
            "Имя ThodZIP уже зарегистрировано"
        );
    }
    key.set_value("ThodZIP", &path)?;
    Ok(())
}

fn optional<T>(value: io::Result<T>) -> io::Result<Option<T>> {
    match value {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub fn cleanup() -> Result<()> {
    let user = RegKey::predef(HKEY_CURRENT_USER);
    if let Some(classes) = optional(user.open_subkey_with_flags(CLASSES, KEY_READ | KEY_WRITE))? {
        for extension in FORMATS {
            if let Some(key) =
                optional(classes.open_subkey_with_flags(extension, KEY_READ | KEY_SET_VALUE))?
            {
                if key.get_value::<u32, _>(EXT_OWNER).ok() == Some(1) {
                    if key.get_value::<String, _>("").ok().as_deref() == Some(PROG_ID) {
                        optional(key.delete_value(""))?;
                    }
                    optional(key.delete_value(EXT_OWNER))?;
                }
            }
            if let Some(key) = optional(
                classes
                    .open_subkey_with_flags(format!(r"{extension}\OpenWithProgids"), KEY_SET_VALUE),
            )? {
                optional(key.delete_value(PROG_ID))?;
            }
        }
        for key in [NEW_KEY, EXTENSION_NEW, BACKGROUND, APP_KEY, PROG_ID] {
            remove_owned(&classes, key)?;
        }
        remove_context_menu(&classes)?;
    }
    if let Some(registered) =
        optional(user.open_subkey_with_flags(APPLICATIONS, KEY_QUERY_VALUE | KEY_SET_VALUE))?
    {
        if optional(registered.get_value::<String, _>("ThodZIP"))?
            .is_some_and(|value| value.eq_ignore_ascii_case(CAPABILITIES))
        {
            optional(registered.delete_value("ThodZIP"))?;
        }
    }
    remove_owned(&user, CAPABILITIES)?;
    notify();
    Ok(())
}

fn remove_owned(root: &RegKey, path: &str) -> Result<()> {
    if let Some(key) = optional(root.open_subkey(path))? {
        if key.get_value::<u32, _>(OWNER).ok() == Some(1) {
            drop(key);
            optional(root.delete_subkey_all(path))?;
        }
    }
    Ok(())
}

pub fn defaults() -> Result<()> {
    register()?;
    open_default_apps()
}

fn open_default_apps() -> Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    std::process::Command::new("cmd")
        .args([
            "/C",
            "start",
            "",
            "ms-settings:defaultapps?registeredAppUser=ThodZIP",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()?;
    Ok(())
}

pub fn new_zip(folder: &Path) -> Result<PathBuf> {
    crate::security::plain_directory(folder)?;
    let mut file = tempfile::NamedTempFile::new_in(folder)?;
    zip::ZipWriter::new(file.as_file_mut())
        .finish()?
        .sync_all()?;
    for index in 1..=9999 {
        let name = if index == 1 {
            "Новый ZIP-архив ThodZIP.zip".to_owned()
        } else {
            format!("Новый ZIP-архив ThodZIP ({index}).zip")
        };
        let path = folder.join(name);
        match file.persist_noclobber(&path) {
            Ok(_) => return Ok(path),
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => file = error.file,
            Err(error) => return Err(error.into()),
        }
    }
    anyhow::bail!("Не удалось подобрать имя нового архива");
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn SHChangeNotify(
        event: i32,
        flags: u32,
        first: *const std::ffi::c_void,
        second: *const std::ffi::c_void,
    );
}

fn notify() {
    unsafe {
        SHChangeNotify(0x08000000, 0, std::ptr::null(), std::ptr::null());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_explorer_commands_and_preserves_other_entries() -> Result<()> {
        let user = RegKey::predef(HKEY_CURRENT_USER);
        let scratch = tempfile::tempdir()?;
        let path = format!(
            r"Software\ThodZIP.Tests\{}",
            scratch
                .path()
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
        );
        let (classes, _) = user.create_subkey(&path)?;
        let result = (|| -> Result<()> {
            let shell = classes.create_subkey(r"*\shell")?.0;
            owned(&shell, PACK_VERB)?;
            shell.create_subkey(r"ThodHUB\shell\OtherApp")?;

            remove_context_menu(&classes)?;
            set_context_menu(&classes, r"C:\ThodZIP\ThodZIP.exe", false)?;
            ensure!(optional(shell.open_subkey(PACK_VERB))?.is_none());
            let command = shell.open_subkey(r"ThodHUB.ThodZIP.23Test\command")?;
            ensure!(
                command.get_value::<String, _>("")? == r#""C:\ThodZIP\ThodZIP.exe" --test "%1""#
            );

            remove_context_menu(&classes)?;
            set_context_menu(&classes, r"C:\ThodZIP\ThodZIP.exe", true)?;
            ensure!(optional(shell.open_subkey("ThodHUB.ThodZIP.23Test"))?.is_none());
            shell.open_subkey(r"ThodHUB.ThodZIP.Menu\shell\23Test\command")?;

            remove_context_menu(&classes)?;
            ensure!(optional(shell.open_subkey(MENU_PARENT))?.is_none());
            shell.open_subkey(r"ThodHUB\shell\OtherApp")?;
            Ok(())
        })();
        drop(classes);
        let cleanup = user.delete_subkey_all(&path);
        result?;
        Ok(cleanup?)
    }
}
