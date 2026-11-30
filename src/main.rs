#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod archive;
mod operations;
mod security;
mod settings;
mod shell_actions;
mod signatures;
mod tasks;
mod ui;
#[cfg(windows)]
mod windows_integration;

use eframe::egui;
use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

use ui::Launch;

fn main() {
    let mut arguments = std::env::args_os().skip(1);
    let first = arguments.next();
    let rest: Vec<OsString> = arguments.collect();
    let paths = || rest.iter().cloned().map(PathBuf::from).collect::<Vec<_>>();
    let flag = first.as_deref().and_then(OsStr::to_str);

    // Команды без окна: регистрация в системе и быстрые действия из меню Проводника.
    let quiet: Option<anyhow::Result<()>> = match flag {
        #[cfg(windows)]
        Some("--register-integrations") => Some(windows_integration::register()),
        #[cfg(windows)]
        Some("--enable-menu") => Some(windows_integration::set_menu_enabled(true)),
        #[cfg(windows)]
        Some("--disable-menu") => Some(windows_integration::set_menu_enabled(false)),
        #[cfg(windows)]
        Some("--menu-style") => Some(windows_integration::set_menu_style(
            rest.first().and_then(|value| value.to_str()) == Some("cascade"),
        )),
        #[cfg(windows)]
        Some("--cleanup-integrations") => Some(windows_integration::cleanup()),
        #[cfg(windows)]
        Some("--default-app") => Some(windows_integration::defaults()),
        #[cfg(windows)]
        Some("--new-zip") => Some(
            rest.first()
                .map(PathBuf::from)
                .ok_or_else(|| anyhow::anyhow!("Укажите папку для нового архива"))
                .and_then(|folder| windows_integration::new_zip(&folder).map(|_| ())),
        ),
        Some("--pack") => Some(shell_actions::pack(&paths(), "").map(|_| ())),
        Some("--pack-7z") => {
            Some(shell_actions::pack_as(&paths(), "", archive::Format::SevenZip).map(|_| ()))
        }
        Some("--pack-rar") => {
            Some(shell_actions::pack_as(&paths(), "", archive::Format::Rar).map(|_| ()))
        }
        Some("--extract-here") => Some(extract_all(&rest, shell_actions::Destination::Here)),
        Some("--extract-folder") => Some(extract_all(&rest, shell_actions::Destination::Folder)),
        _ => None,
    };
    if let Some(result) = quiet {
        if let Err(error) = result {
            eprintln!("{error:#}");
            rfd::MessageDialog::new()
                .set_title("ThodZIP")
                .set_description(format!("{error:#}"))
                .set_level(rfd::MessageLevel::Error)
                .show();
            std::process::exit(1);
        }
        return;
    }
    if flag == Some("--archive-worker") {
        if tasks::worker().is_err() {
            std::process::exit(1);
        }
        return;
    }

    let launch = match flag {
        Some("--add" | "--pack-password") => Some(Launch::Add(paths())),
        Some("--extract") => rest.first().map(|path| Launch::Extract(path.into())),
        Some("--test") => rest.first().map(|path| Launch::Test(path.into())),
        Some("--open" | "--target") => rest.first().map(|path| Launch::Open(path.into())),
        Some(other) if other.starts_with("--") => None,
        _ => match (&first, rest.is_empty()) {
            (Some(path), true) => Some(Launch::Open(path.into())),
            (Some(path), false) => {
                let mut all = vec![PathBuf::from(path)];
                all.extend(paths());
                Some(Launch::Add(all))
            }
            // Запуск без параметров: если в самом EXE лежит архив — это SFX.
            (None, _) => std::env::current_exe()
                .ok()
                .filter(|exe| archive::has_zip_tail(exe))
                .map(Launch::Sfx),
        },
    };

    let settings = settings::Settings::load();
    let icon = ico::IconDir::read(std::io::Cursor::new(include_bytes!(
        "../assets/thodzip.ico"
    )))
    .ok()
    .and_then(|icon| {
        icon.entries()
            .iter()
            .find(|entry| entry.width() == 64)
            .and_then(|entry| entry.decode().ok())
    })
    .map(|icon| egui::IconData {
        rgba: icon.rgba_data().to_vec(),
        width: icon.width(),
        height: icon.height(),
    });
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([settings.size[0].max(760.0), settings.size[1].max(520.0)])
        .with_min_inner_size([640.0, 420.0])
        .with_title("ThodZIP")
        .with_drag_and_drop(true);
    if let Some(icon) = icon {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    if let Err(error) = eframe::run_native(
        "ThodZIP",
        options,
        Box::new(move |cc| Ok(Box::new(ui::App::new(cc, settings, launch)))),
    ) {
        rfd::MessageDialog::new()
            .set_title("ThodZIP")
            .set_description(error.to_string())
            .set_level(rfd::MessageLevel::Error)
            .show();
    }
}

fn extract_all(
    arguments: &[OsString],
    destination: shell_actions::Destination,
) -> anyhow::Result<()> {
    let paths: Vec<PathBuf> = arguments.iter().map(PathBuf::from).collect();
    anyhow::ensure!(!paths.is_empty(), "Выберите архив для распаковки");
    for path in paths {
        shell_actions::extract(&path, destination)?;
    }
    Ok(())
}
