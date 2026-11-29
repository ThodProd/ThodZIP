#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod archive;
mod operations;
mod security;
mod settings;
mod signatures;
mod tasks;
mod ui;
#[cfg(windows)]
mod windows_integration;

use eframe::egui;
use std::path::PathBuf;

fn main() {
    let mut arguments = std::env::args_os().skip(1);
    let first = arguments.next();
    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        let result = match first.as_deref().and_then(OsStr::to_str) {
            Some("--register-integrations") => Some(windows_integration::register()),
            Some("--cleanup-integrations") => Some(windows_integration::cleanup()),
            Some("--default-app") => Some(windows_integration::defaults()),
            Some("--new-zip") => Some(
                arguments
                    .next()
                    .map(PathBuf::from)
                    .ok_or_else(|| anyhow::anyhow!("Укажите папку для нового архива"))
                    .and_then(|folder| windows_integration::new_zip(&folder).map(|_| ())),
            ),
            _ => None,
        };
        if let Some(result) = result {
            if let Err(error) = result {
                eprintln!("{error:#}");
                if first.as_deref() == Some(OsStr::new("--new-zip")) {
                    rfd::MessageDialog::new()
                        .set_title("ThodZIP")
                        .set_description(format!("{error:#}"))
                        .set_level(rfd::MessageLevel::Error)
                        .show();
                }
                std::process::exit(1);
            }
            return;
        }
    }
    if first.as_deref() == Some(std::ffi::OsStr::new("--archive-worker")) {
        if tasks::worker().is_err() {
            std::process::exit(1);
        }
        return;
    }
    let path = if first.as_deref() == Some(std::ffi::OsStr::new("--target")) {
        arguments.next().map(PathBuf::from)
    } else {
        first.map(PathBuf::from)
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
        .with_inner_size([settings.size[0].max(720.0), settings.size[1].max(560.0)])
        .with_min_inner_size([720.0, 560.0]);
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
        Box::new(move |cc| Ok(Box::new(ui::App::new(cc, settings, path)))),
    ) {
        rfd::MessageDialog::new()
            .set_title("ThodZIP")
            .set_description(error.to_string())
            .set_level(rfd::MessageLevel::Error)
            .show();
    }
}
