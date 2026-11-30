//! Запасной движок: установленный 7-Zip (7z.exe / 7zz). Он понимает RAR, ARJ, WIM,
//! DMG, CHM, NSIS, MSI, VHD и десятки других форматов, которых нет во встроенных движках.

use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};

use super::{Check, CreateOptions, Entry};

/// Ищет 7-Zip: переменная THODZIP_7Z, папка программы, Program Files, PATH.
pub fn tool() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("THODZIP_7Z")
        .map(PathBuf::from)
        .filter(|path| path.is_file())
    {
        return Some(path);
    }
    let names: &[&str] = if cfg!(windows) {
        &["7z.exe", "7zz.exe", "7za.exe"]
    } else {
        &["7zz", "7z", "7zr", "7za"]
    };
    let mut folders: Vec<PathBuf> = Vec::new();
    if let Some(parent) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
    {
        folders.push(parent);
    }
    for variable in ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"] {
        if let Some(root) = std::env::var_os(variable) {
            folders.push(Path::new(&root).join("7-Zip"));
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        folders.extend(std::env::split_paths(&path));
    }
    folders.iter().find_map(|folder| {
        names
            .iter()
            .map(|name| folder.join(name))
            .find(|path| path.is_file())
    })
}

/// Rar.exe из установленного WinRAR (нужен только для СОЗДАНИЯ RAR).
pub fn rar_tool() -> Option<PathBuf> {
    let name = if cfg!(windows) { "Rar.exe" } else { "rar" };
    let mut folders: Vec<PathBuf> = Vec::new();
    if let Some(parent) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(Path::to_path_buf))
    {
        folders.push(parent);
    }
    for variable in ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"] {
        if let Some(root) = std::env::var_os(variable) {
            folders.push(Path::new(&root).join("WinRAR"));
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        folders.extend(std::env::split_paths(&path));
    }
    folders
        .iter()
        .map(|folder| folder.join(name))
        .find(|path| path.is_file())
}

/// Создаёт RAR через Rar.exe. Пароль передаётся в командной строке.
pub fn rar_create(
    tool: &Path,
    destination: &Path,
    sources: &[PathBuf],
    options: &CreateOptions,
    comment_file: Option<&Path>,
    check: &mut Check<'_>,
) -> Result<()> {
    let method = match options.level {
        0 => "-m0",
        1 => "-m1",
        2..=3 => "-m2",
        4..=5 => "-m3",
        6..=7 => "-m4",
        _ => "-m5",
    };
    let mut args: Vec<OsString> = ["a", "-cfg-", "-r", "-ep1", "-y", "-idq", method]
        .map(OsString::from)
        .into();
    if !options.password.is_empty() {
        let switch = if options.hide_names { "-hp" } else { "-p" };
        args.push(format!("{switch}{}", options.password).into());
    }
    if let Some(file) = comment_file {
        args.push("-scuc".into());
        let mut arg = OsString::from("-z");
        arg.push(rar_path(file));
        args.push(arg);
    }
    args.push("--".into());
    args.push(rar_path(destination));
    args.extend(sources.iter().map(|path| rar_path(path)));
    let done = run(tool, args, false, check)?;
    if done.code != Some(0) {
        bail!(
            "Rar.exe не смог создать архив (код завершения: {:?})",
            done.code
        );
    }
    Ok(())
}

fn rar_path(path: &Path) -> OsString {
    // Older WinRAR versions skip nested files when a source uses a verbatim path.
    #[cfg(windows)]
    if let Some(text) = path.to_str() {
        if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{unc}").into();
        }
        if let Some(drive) = text
            .strip_prefix(r"\\?\")
            .filter(|name| name.as_bytes().get(1) == Some(&b':'))
        {
            return drive.into();
        }
    }
    path.as_os_str().to_owned()
}

struct Finished {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Finished {
    fn seven_zip_ok(&self) -> bool {
        matches!(self.code, Some(0 | 1))
    }
}

fn run(tool: &Path, args: Vec<OsString>, capture: bool, check: &mut Check<'_>) -> Result<Finished> {
    let mut command = Command::new(tool);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(if capture {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let mut child = command
        .spawn()
        .with_context(|| format!("Не удалось запустить {}", tool.display()))?;
    let drain = |stream: Option<Box<dyn Read + Send>>| {
        thread::spawn(move || {
            let mut data = Vec::new();
            if let Some(mut stream) = stream {
                let _ = stream.read_to_end(&mut data);
            }
            data
        })
    };
    let out = drain(
        child
            .stdout
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
    );
    let err = drain(
        child
            .stderr
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
    );
    let status = loop {
        if let Err(error) = check() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        match child.try_wait()? {
            Some(status) => break status,
            None => thread::sleep(Duration::from_millis(60)),
        }
    };
    let stdout = out.join().unwrap_or_default();
    let stderr = err.join().unwrap_or_default();
    Ok(Finished {
        code: status.code(),
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    })
}

fn failure(done: &Finished) -> anyhow::Error {
    let text = format!("{}\n{}", done.stdout, done.stderr);
    let lower = text.to_lowercase();
    if lower.contains("password") || lower.contains("encrypted") {
        return anyhow::anyhow!("Для архива требуется пароль или пароль неверный");
    }
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| {
            line.starts_with("ERROR")
                || line.contains("Can not open")
                || line.contains("Cannot open")
        })
        .or_else(|| text.lines().map(str::trim).find(|line| !line.is_empty()))
        .unwrap_or("неизвестная ошибка");
    anyhow::anyhow!("7-Zip не смог прочитать файл: {line}")
}

fn password_arg(password: &str) -> Option<OsString> {
    (!password.is_empty()).then(|| OsString::from(format!("-p{password}")))
}

/// Возвращает тип архива по версии 7-Zip и список элементов.
pub fn list(
    tool: &Path,
    archive: &Path,
    password: &str,
    check: &mut Check<'_>,
) -> Result<(String, Vec<Entry>)> {
    let mut args: Vec<OsString> = ["l", "-slt", "-sccUTF-8", "-bd"].map(OsString::from).into();
    args.extend(password_arg(password));
    args.push("--".into());
    args.push(archive.as_os_str().to_owned());
    let done = run(tool, args, true, check)?;
    let (kind, entries) = parse(&done.stdout);
    if !done.seven_zip_ok() || (entries.is_empty() && kind.is_empty()) {
        return Err(failure(&done));
    }
    Ok((kind, entries))
}

/// Распаковывает выбранные элементы (или всё) во временную папку.
pub fn extract(
    tool: &Path,
    archive: &Path,
    password: &str,
    names: &[String],
    destination: &Path,
    check: &mut Check<'_>,
) -> Result<()> {
    ensure!(
        names.iter().all(|name| !name.starts_with('@')),
        "Имена, начинающиеся с «@», не поддерживаются запасным движком"
    );
    let mut args: Vec<OsString> = ["x", "-y", "-bd", "-aoa", "-spd", "-sccUTF-8"]
        .map(OsString::from)
        .into();
    let mut output = OsString::from("-o");
    output.push(destination);
    args.push(output);
    args.extend(password_arg(password));
    args.push("--".into());
    args.push(archive.as_os_str().to_owned());
    args.extend(names.iter().map(OsString::from));
    let done = run(tool, args, false, check)?;
    if !done.seven_zip_ok() {
        bail!("{}", failure(&done));
    }
    Ok(())
}

fn parse(text: &str) -> (String, Vec<Entry>) {
    let mut kind = String::new();
    let mut entries = Vec::new();
    let mut started = false;
    let mut current: Option<(Entry, bool)> = None;
    let flush = |current: &mut Option<(Entry, bool)>, entries: &mut Vec<Entry>| {
        if let Some((mut entry, folder)) = current.take() {
            entry.folder = entry.folder || folder;
            if entry.folder {
                entry.size = 0;
            }
            entries.push(entry);
        }
    };
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.starts_with("----------") {
            started = true;
            continue;
        }
        if !started {
            if let Some(value) = line.strip_prefix("Type = ") {
                kind = value.trim().to_owned();
            }
            continue;
        }
        if line.is_empty() {
            flush(&mut current, &mut entries);
            continue;
        }
        let Some((key, value)) = line.split_once(" = ") else {
            continue;
        };
        if key == "Path" {
            flush(&mut current, &mut entries);
            current = Some((Entry::blank(value), false));
            continue;
        }
        let Some((entry, folder)) = current.as_mut() else {
            continue;
        };
        match key {
            "Size" => entry.size = value.trim().parse().unwrap_or(0),
            "Packed Size" => entry.packed = value.trim().parse().ok(),
            "Modified" => entry.modified = value.trim().to_owned(),
            "Encrypted" => entry.encrypted = value.trim() == "+",
            "Folder" => *folder = value.trim() == "+",
            "Symbolic Link" | "Hard Link" => entry.special = !value.trim().is_empty(),
            "Attributes" => {
                let attributes = value.trim();
                entry.attributes = attributes.to_owned();
                if attributes.starts_with('D') || attributes.starts_with('d') {
                    *folder = true;
                } else if attributes.starts_with('l') {
                    entry.special = true;
                }
            }
            _ => (),
        }
    }
    flush(&mut current, &mut entries);
    (kind, entries)
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn parses_listing() {
        let text = "7-Zip 23.01\n\nPath = a.rar\nType = Rar5\n\n----------\nPath = dir\nFolder = +\nSize = 0\n\nPath = dir\\file.txt\nSize = 12\nPacked Size = 10\nModified = 2024-01-02 03:04:05\nAttributes = A\nEncrypted = -\n\n";
        let (kind, entries) = parse(text);
        assert_eq!(kind, "Rar5");
        assert_eq!(entries.len(), 2);
        assert!(entries[0].folder);
        assert_eq!(entries[1].size, 12);
        assert_eq!(entries[1].packed, Some(10));
    }
}
