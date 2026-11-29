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
const BACKGROUND: &str = r"Directory\Background\shell\ThodZIP.NewZip";
const OWNER: &str = "ThodZIP.Owner";
const FORMATS: &[&str] = &[
    ".zip", ".7z", ".rar", ".tar", ".gz", ".tgz", ".bz2", ".tbz2", ".xz", ".txz", ".zst", ".iso",
    ".cab", ".cpio", ".deb", ".rpm", ".lha", ".lzh", ".lz", ".lz4",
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
    notify();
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
    fallback.set_value("MUIVerb", &"Создать ZIP-архив ThodZIP")?;
    fallback.set_value("Icon", &format!("\"{exe}\",0"))?;
    fallback
        .create_subkey("command")?
        .0
        .set_value("", &format!("\"{exe}\" --new-zip \"%V\""))?;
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
    let explorer =
        PathBuf::from(std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into()))
            .join("explorer.exe");
    std::process::Command::new(explorer)
        .arg("ms-settings:defaultapps?registeredAppUser=ThodZIP")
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
