use std::path::{Path, PathBuf};

use eframe::egui::{self, Align, Context, Layout, Ui};
use zeroize::Zeroizing;

use crate::archive::{CreateOptions, Format, ZipEdit};
use crate::operations::{Conflict, Request};
use crate::settings::{Settings, Theme};

use super::{App, format_size, primary, theme};

const LEVELS: [(u8, &str); 6] = [
    (0, "Без сжатия"),
    (1, "Скоростной"),
    (3, "Быстрый"),
    (5, "Обычный"),
    (7, "Хороший"),
    (9, "Максимальный"),
];

const VOLUMES: [(u64, &str); 5] = [
    (0, "Не разбивать"),
    (100, "100 МБ"),
    (650, "650 МБ (CD)"),
    (700, "700 МБ (CD)"),
    (4095, "4095 МБ (FAT32)"),
];

#[derive(Default)]
pub(super) enum Dialog {
    #[default]
    None,
    Create(Create),
    Unlock(PathBuf),
    TestPassword,
    TransferPassword {
        edit: Option<ZipEdit>,
        input: Zeroizing<String>,
    },
    ConfirmDrop(Option<ZipEdit>),
    Remove(Vec<String>),
    Rename {
        from: String,
        name: String,
    },
    Extract(ExtractForm),
    Settings(usize),
    Properties,
    Preview(Preview),
    Hash {
        sha256: String,
        sha512: String,
        expected: String,
        status: Option<Result<String, String>>,
    },
    Comment(String),
    Wizard,
    About,
    ConfirmRun(PathBuf),
}

pub(super) struct ExtractForm {
    destination: String,
    conflict: Conflict,
    flatten: bool,
    open_after: bool,
}

impl ExtractForm {
    pub(super) fn new(destination: PathBuf, settings: &Settings) -> Self {
        Self {
            destination: destination.display().to_string(),
            conflict: Conflict::Replace,
            flatten: false,
            open_after: settings.open_destination,
        }
    }
}

pub(super) struct Create {
    format: Format,
    rar_available: bool,
    level: u8,
    sources: Vec<PathBuf>,
    name: String,
    tab: usize,
    password: Zeroizing<String>,
    confirm: Zeroizing<String>,
    show_password: bool,
    hide_names: bool,
    volume: u64,
    sfx: bool,
    delete_after: bool,
    comment: String,
    error: String,
}

/// Имя архива по умолчанию: имя единственного объекта или имя общей папки.
pub(super) fn base_name(sources: &[PathBuf]) -> String {
    let first = sources
        .first()
        .map(|p| p.canonicalize().unwrap_or_else(|_| p.clone()));
    let name = match (&first, sources.len()) {
        (Some(path), 1) => path.file_stem().or_else(|| path.file_name()),
        (Some(path), _) => path.parent().and_then(Path::file_name),
        _ => None,
    };
    name.map(|v| v.to_string_lossy().into_owned())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "Архив".to_owned())
}

fn retarget(name: &str, format: Format, sfx: bool) -> String {
    let mut stem = name;
    for suffix in [
        ".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst", ".zip", ".7z", ".rar", ".tar", ".exe",
    ] {
        if name.to_lowercase().ends_with(suffix) {
            stem = &name[..name.len() - suffix.len()];
            break;
        }
    }
    let extension = if sfx && format == Format::Zip {
        "exe"
    } else {
        format.extension()
    };
    format!("{stem}.{extension}")
}

impl Create {
    pub(super) fn new(settings: &Settings, sources: Vec<PathBuf>) -> Self {
        let rar_available = crate::archive::rar_tool().is_some();
        let parent = sources
            .first()
            .and_then(|p| p.canonicalize().ok())
            .and_then(|p| p.parent().map(Path::to_path_buf));
        let base = base_name(&sources);
        let name = match parent {
            Some(parent) => parent.join(&base).display().to_string(),
            None => base,
        };
        Self {
            format: settings.default_format,
            rar_available,
            level: settings.default_level,
            name: retarget(&name, settings.default_format, false),
            sources,
            tab: 0,
            password: Zeroizing::new(String::new()),
            confirm: Zeroizing::new(String::new()),
            show_password: false,
            hide_names: false,
            volume: 0,
            sfx: false,
            delete_after: false,
            comment: String::new(),
            error: String::new(),
        }
    }
}

pub(super) struct Preview {
    name: String,
    body: PreviewBody,
}

enum PreviewBody {
    Text(String),
    Image(egui::TextureHandle, egui::Vec2),
    Unsupported,
}

impl Preview {
    pub(super) fn new(ctx: &Context, name: String, bytes: Vec<u8>) -> Self {
        let extension = name
            .rsplit_once('.')
            .map(|(_, value)| value.to_ascii_lowercase())
            .unwrap_or_default();
        let body = if matches!(extension.as_str(), "jpg" | "jpeg" | "png" | "webp" | "gif") {
            let mut reader = image::ImageReader::new(std::io::Cursor::new(&bytes));
            reader = match reader.with_guessed_format() {
                Ok(reader) => reader,
                Err(_) => {
                    return Self {
                        name,
                        body: PreviewBody::Unsupported,
                    };
                }
            };
            let mut limits = image::Limits::default();
            limits.max_image_width = Some(4096);
            limits.max_image_height = Some(4096);
            limits.max_alloc = Some(80 * 1024 * 1024);
            reader.limits(limits);
            match reader.decode() {
                Ok(image) => {
                    let image = image.to_rgba8();
                    let size = [image.width() as usize, image.height() as usize];
                    let data = egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw());
                    PreviewBody::Image(
                        ctx.load_texture(&name, data, egui::TextureOptions::LINEAR),
                        egui::vec2(image.width() as f32, image.height() as f32),
                    )
                }
                Err(_) => PreviewBody::Unsupported,
            }
        } else if bytes.len() <= 1024 * 1024 && !bytes.contains(&0) {
            String::from_utf8(bytes)
                .map(PreviewBody::Text)
                .unwrap_or(PreviewBody::Unsupported)
        } else {
            PreviewBody::Unsupported
        };
        Self { name, body }
    }
}

fn footer(ui: &mut Ui, ok: &str, enabled: bool) -> Option<bool> {
    ui.add_space(4.0);
    ui.separator();
    let mut out = None;
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        if ui.button("Отмена").clicked() {
            out = Some(false);
        }
        if ui.add_enabled(enabled, primary(ok)).clicked() {
            out = Some(true);
        }
    });
    out
}

impl App {
    fn save_settings(&self, apply_integration: bool) -> anyhow::Result<()> {
        self.settings.save()?;
        #[cfg(windows)]
        if apply_integration {
            crate::windows_integration::apply_menu_preferences(&self.settings)?;
        }
        #[cfg(not(windows))]
        let _ = apply_integration;
        Ok(())
    }

    pub(super) fn show_dialog(&mut self, ctx: &Context) {
        let mut dialog = std::mem::take(&mut self.dialog);
        let heading = match &dialog {
            Dialog::None => return,
            Dialog::Create(_) => "Имя и параметры архива",
            Dialog::Unlock(_) | Dialog::TestPassword | Dialog::TransferPassword { .. } => {
                "Введите пароль"
            }
            Dialog::ConfirmDrop(_) => "Обновить файлы в архиве?",
            Dialog::Remove(_) => "Удаление файлов",
            Dialog::Rename { .. } => "Переименовать",
            Dialog::Extract(_) => "Путь и параметры извлечения",
            Dialog::Settings(_) => "Настройки",
            Dialog::Properties => "Информация об архиве",
            Dialog::Preview(_) => "Просмотр",
            Dialog::Hash { .. } => "Контрольные суммы",
            Dialog::Comment(_) => "Комментарий к архиву",
            Dialog::Wizard => "Мастер",
            Dialog::About => "О программе ThodZIP",
            Dialog::ConfirmRun(_) => "Запуск файла из архива",
        };
        let mut visible = !ctx.input(|input| input.key_pressed(egui::Key::Escape));
        let mut done = false;
        egui::Window::new(heading)
            .id(egui::Id::new("dialog"))
            .collapsible(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .default_width(480.0)
            .open(&mut visible)
            .show(ctx, |ui| {
                ui.add_space(4.0);
                match &mut dialog {
                    Dialog::None => (),
                    Dialog::Unlock(path) => {
                        ui.label(path.file_name().unwrap_or_default().to_string_lossy());
                        password(ui, &mut self.password, false);
                        match footer(ui, "OK", !self.password.is_empty()) {
                            Some(true) => {
                                self.start(
                                    ctx,
                                    "Чтение архива",
                                    Request::Open {
                                        path: path.clone(),
                                        password: self.password.to_string(),
                                    },
                                );
                                done = true;
                            }
                            Some(false) => done = true,
                            None => (),
                        }
                    }
                    Dialog::TestPassword => {
                        password(ui, &mut self.password, false);
                        match footer(ui, "OK", !self.password.is_empty()) {
                            Some(true) => {
                                done = true;
                                self.test(ctx);
                            }
                            Some(false) => done = true,
                            None => (),
                        }
                    }
                    Dialog::TransferPassword { edit, input } => {
                        if edit.is_none() {
                            ui.label("После ввода пароля перетащите файлы ещё раз.");
                        }
                        password(ui, input, false);
                        match footer(ui, "OK", !input.is_empty()) {
                            Some(true) => {
                                self.password = std::mem::take(input);
                                if let Some(edit) = edit.take() {
                                    self.edit(ctx, edit);
                                }
                                done = true;
                            }
                            Some(false) => done = true,
                            None => (),
                        }
                    }
                    Dialog::ConfirmDrop(edit) => {
                        ui.label("В этой папке уже есть объекты с такими именами. Совпадающие файлы будут заменены.");
                        match footer(ui, "Добавить и заменить", true) {
                            Some(true) => {
                                if let Some(edit) = edit.take() {
                                    self.edit(ctx, edit);
                                }
                                done = true;
                            }
                            Some(false) => done = true,
                            None => (),
                        }
                    }
                    Dialog::Remove(paths) => {
                        ui.label(format!("Удалить из архива выбранные элементы ({})?", paths.len()));
                        match footer(ui, "Удалить", true) {
                            Some(true) => {
                                self.edit(ctx, ZipEdit::Remove(paths.clone()));
                                done = true;
                            }
                            Some(false) => done = true,
                            None => (),
                        }
                    }
                    Dialog::Rename { from, name } => {
                        ui.add(egui::TextEdit::singleline(name).desired_width(f32::INFINITY));
                        match footer(ui, "OK", !name.trim().is_empty()) {
                            Some(true) => {
                                self.edit(
                                    ctx,
                                    ZipEdit::Rename {
                                        from: from.clone(),
                                        name: name.clone(),
                                    },
                                );
                                done = true;
                            }
                            Some(false) => done = true,
                            None => (),
                        }
                    }
                    Dialog::Create(form) => {
                        let dir = self.dir.clone();
                        match create_form(ui, form, &dir) {
                            Some(Ok(options)) => {
                                self.settings.default_format = form.format;
                                self.settings.default_level = form.level;
                                self.created_password = Zeroizing::new(options.password.clone());
                                self.start(ctx, "Создание архива", Request::Create(options));
                                done = true;
                            }
                            Some(Err(true)) => done = true,
                            _ => (),
                        }
                    }
                    Dialog::Extract(form) => {
                        ui.label("Папка назначения");
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut form.destination)
                                    .desired_width(ui.available_width() - 90.0),
                            );
                            if ui.button("Обзор…").clicked()
                                && let Some(dir) = rfd::FileDialog::new().pick_folder()
                            {
                                form.destination = dir.display().to_string();
                            }
                        });
                        ui.label(if self.selected.is_empty() {
                            "Будет извлечён весь архив".to_owned()
                        } else {
                            format!("Выбрано элементов: {}", self.selected.len())
                        });
                        ui.separator();
                        ui.strong("Если файл уже существует");
                        ui.horizontal_wrapped(|ui| {
                            for (value, label) in [
                                (Conflict::Replace, "Заменять"),
                                (Conflict::Keep, "Пропускать"),
                                (Conflict::Rename, "Переименовывать"),
                            ] {
                                ui.selectable_value(&mut form.conflict, value, label);
                            }
                        });
                        ui.checkbox(&mut form.flatten, "Без путей (все файлы в одну папку)");
                        ui.checkbox(&mut form.open_after, "Открыть папку после извлечения");
                        password(ui, &mut self.password, false);
                        match footer(ui, "OK", !form.destination.trim().is_empty()) {
                            Some(true) => {
                                let destination = PathBuf::from(form.destination.trim());
                                match std::fs::create_dir_all(&destination) {
                                    Ok(()) => {
                                        self.settings.open_destination = form.open_after;
                                        if let Some(open) = &self.open {
                                            self.start(
                                                ctx,
                                                "Извлечение",
                                                Request::Extract {
                                                    path: open.path.clone(),
                                                    password: self.password.to_string(),
                                                    selected: self.selected.iter().cloned().collect(),
                                                    destination,
                                                    conflict: form.conflict,
                                                    flatten: form.flatten,
                                                },
                                            );
                                        }
                                    }
                                    Err(error) => self.error(format!("Не удалось создать папку: {error}")),
                                }
                                done = true;
                            }
                            Some(false) => done = true,
                            None => (),
                        }
                    }
                    Dialog::Settings(tab) => {
                        ui.horizontal(|ui| {
                            for (index, name) in ["Общие", "Интеграция", "Ограничения"].iter().enumerate() {
                                ui.selectable_value(tab, index, *name);
                            }
                        });
                        ui.separator();
                        self.settings_dialog(ctx, ui, *tab);
                        if let Some(save) = footer(ui, "Сохранить", true) {
                            if save {
                                match self.save_settings(*tab == 1) {
                                Ok(()) => self.notice = "Настройки сохранены".to_owned(),
                                Err(error) => self.error(error.to_string()),
                                }
                            }
                            done = true;
                        }
                    }
                    Dialog::Properties => {
                        done = self.properties_dialog(ctx, ui);
                    }
                    Dialog::Preview(preview) => show_preview(ui, preview),
                    Dialog::Hash { sha256, sha512, expected, status } => {
                        show_hash(ui, sha256, sha512, expected, status)
                    }
                    Dialog::Comment(text) => {
                        let editable = self.editable();
                        ui.add_enabled(
                            editable,
                            egui::TextEdit::multiline(text).desired_rows(8).desired_width(f32::INFINITY),
                        );
                        if !editable {
                            ui.weak("Комментарий можно изменить только в ZIP-архивах");
                        }
                        match footer(ui, "OK", editable) {
                            Some(true) => {
                                self.edit(ctx, ZipEdit::Comment(text.clone()));
                                done = true;
                            }
                            Some(false) => done = true,
                            None => (),
                        }
                    }
                    Dialog::Wizard => {
                        ui.label("Что вы хотите сделать?");
                        ui.add_space(6.0);
                        if ui.add_sized([300.0, 28.0], egui::Button::new("Создать новый архив")).clicked() {
                            self.dialog = Dialog::Create(Create::new(&self.settings, Vec::new()));
                            done = true;
                        }
                        if ui.add_sized([300.0, 28.0], egui::Button::new("Открыть архив или любой файл как архив")).clicked() {
                            done = true;
                            self.pick_archive(ctx);
                        }
                    }
                    Dialog::About => {
                        ui.heading("ThodZIP");
                        ui.label("Архиватор: ZIP, 7Z, TAR, GZ, BZ2, XZ, ZST — чтение и запись.");
                        ui.label("Любой файл можно открыть как архив: SFX и EXE с вложенным архивом, ISO, CAB и др.");
                        ui.separator();
                        match crate::archive::external_tool() {
                            Some(path) => ui.label(format!("7-Zip для RAR и редких форматов: {}", path.display())),
                            None => ui.label("7-Zip не найден: RAR и редкие форматы недоступны (положите 7z.exe рядом с программой)."),
                        };
                        if footer(ui, "Закрыть", true).is_some() {
                            done = true;
                        }
                    }
                    Dialog::ConfirmRun(path) => {
                        ui.label("Файл из архива может быть опасен:");
                        ui.monospace(path.display().to_string());
                        match footer(ui, "Запустить", true) {
                            Some(true) => {
                                super::launch_system(path);
                                done = true;
                            }
                            Some(false) => done = true,
                            None => (),
                        }
                    }
                }
            });
        if visible && !done && matches!(self.dialog, Dialog::None) {
            self.dialog = dialog;
        }
    }

    fn settings_dialog(&mut self, ctx: &Context, ui: &mut Ui, tab: usize) {
        match tab {
            0 => {
                let mut zoom = self.settings.zoom;
                let mut choice = self.settings.theme;
                ui.strong("Внешний вид");
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut choice, Theme::System, "Системная");
                    ui.selectable_value(&mut choice, Theme::Light, "Светлая");
                    ui.selectable_value(&mut choice, Theme::Dark, "Тёмная");
                });
                ui.add(egui::Slider::new(&mut zoom, 0.8..=1.6).text("Масштаб"));
                if choice != self.settings.theme {
                    self.settings.theme = choice;
                    theme::apply(ctx, choice);
                }
                if self.settings.zoom != zoom {
                    self.settings.zoom = zoom;
                    ctx.set_zoom_factor(zoom);
                }
                ui.separator();
                ui.strong("Архивирование и извлечение");
                ui.checkbox(
                    &mut self.settings.test_after_create,
                    "Проверять созданный архив",
                );
                ui.checkbox(
                    &mut self.settings.open_destination,
                    "Открывать папку после извлечения",
                );
            }
            1 => {
                ui.strong("Форматы для «Открыть с помощью»");
                egui::Grid::new("assoc")
                    .num_columns(4)
                    .spacing([18.0, 4.0])
                    .show(ui, |ui| {
                        for (index, (name, _)) in
                            crate::settings::ASSOCIATION_GROUPS.iter().enumerate()
                        {
                            let mut on = self.settings.associations.iter().any(|item| item == name);
                            if ui.checkbox(&mut on, *name).changed() {
                                self.settings.associations.retain(|item| item != name);
                                if on {
                                    self.settings.associations.push((*name).to_owned());
                                }
                            }
                            if index % 4 == 3 {
                                ui.end_row();
                            }
                        }
                    });
                ui.horizontal(|ui| {
                    if ui.button("Выбрать все").clicked() {
                        self.settings.associations = crate::settings::ASSOCIATION_GROUPS
                            .iter()
                            .map(|(name, _)| (*name).to_owned())
                            .collect();
                    }
                    if ui.button("Снять все").clicked() {
                        self.settings.associations.clear();
                    }
                });
                ui.label("Пользовательские расширения (через пробел или запятую)");
                ui.add(
                    egui::TextEdit::singleline(&mut self.settings.custom_extensions)
                        .desired_width(f32::INFINITY),
                );
                ui.separator();
                ui.strong("Интеграция с оболочкой ОС");
                ui.checkbox(
                    &mut self.settings.shell_menu,
                    "Показывать команды ThodZIP в Проводнике",
                );
                ui.checkbox(
                    &mut self.settings.cascade_menu,
                    "Вложенные контекстные меню",
                );
                ui.checkbox(&mut self.settings.menu_icons, "Значки в контекстных меню");
                #[cfg(windows)]
                {
                    ui.horizontal(|ui| {
                        let mut result = None;
                        if ui.add(primary("Применить в системе")).clicked() {
                            result = Some(self.save_settings(true));
                        }
                        if ui.button("Приложения по умолчанию").clicked() {
                            result =
                                Some(self.save_settings(true).and_then(|()| {
                                    crate::windows_integration::open_default_apps()
                                }));
                        }
                        if ui.button("Удалить интеграцию").clicked() {
                            result = Some(crate::windows_integration::cleanup());
                        }
                        match result {
                            Some(Ok(())) => self.notice = "Интеграция обновлена".to_owned(),
                            Some(Err(error)) => self.error(format!("{error:#}")),
                            None => (),
                        }
                    });
                    ui.weak(
                        "Программу по умолчанию для каждого формата выбирают в настройках Windows.",
                    );
                }
                #[cfg(not(windows))]
                ui.label("Применение в системе доступно только в Windows.");
            }
            _ => {
                let unit = 1024 * 1024 * 1024;
                let mut gib = self.settings.limits.bytes / unit;
                ui.horizontal(|ui| {
                    ui.label("Максимальный объём, ГиБ");
                    if ui
                        .add(egui::DragValue::new(&mut gib).range(1..=8192))
                        .changed()
                    {
                        self.settings.limits.bytes = gib * unit;
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Максимум элементов");
                    ui.add(
                        egui::DragValue::new(&mut self.settings.limits.files).range(1..=1_000_000),
                    );
                });
                ui.horizontal(|ui| {
                    ui.label("Максимальная вложенность");
                    ui.add(egui::DragValue::new(&mut self.settings.limits.depth).range(1..=128));
                });
                ui.horizontal(|ui| {
                    ui.label("Максимальное отношение распаковки");
                    ui.add(
                        egui::DragValue::new(&mut self.settings.limits.ratio).range(1..=100_000),
                    );
                });
            }
        }
    }

    fn properties_dialog(&mut self, ctx: &Context, ui: &mut Ui) -> bool {
        let Some(open) = &self.open else {
            return true;
        };
        let files = open.inventory.entries.iter().filter(|e| !e.folder).count();
        let folders = open.inventory.entries.len() - files;
        egui::Grid::new("info")
            .num_columns(2)
            .spacing([16.0, 4.0])
            .show(ui, |ui| {
                let mut row = |name: &str, value: String| {
                    ui.strong(name);
                    ui.label(value);
                    ui.end_row();
                };
                row("Файл", open.path.display().to_string());
                row("Формат", open.inventory.engine.clone());
                row("Размер архива", format_size(open.inventory.packed));
                row("Объём данных", format_size(open.inventory.total));
                row("Файлов", files.to_string());
                row("Папок", folders.to_string());
                row(
                    "Шифрование",
                    if open.inventory.entries.iter().any(|e| e.encrypted) {
                        "есть"
                    } else {
                        "нет"
                    }
                    .to_owned(),
                );
            });
        if !open.inventory.comment.is_empty() {
            ui.separator();
            ui.label("Комментарий");
            egui::ScrollArea::vertical()
                .max_height(100.0)
                .show(ui, |ui| {
                    ui.label(&open.inventory.comment);
                });
        }
        if let Err(error) = open.inventory.validate(self.settings.limits) {
            ui.colored_label(ui.visuals().warn_fg_color, error.to_string());
        }
        ui.separator();
        let path = open.path.clone();
        password(ui, &mut self.password, false);
        ui.horizontal(|ui| {
            if ui.button("Открыть с паролем").clicked() {
                self.start(
                    ctx,
                    "Чтение архива",
                    Request::Open {
                        path: path.clone(),
                        password: self.password.to_string(),
                    },
                );
                return true;
            }
            if ui.button("SHA-256 / SHA-512").clicked() {
                self.start(
                    ctx,
                    "Вычисление контрольных сумм",
                    Request::Hash { path: path.clone() },
                );
                return true;
            }
            false
        })
        .inner
    }

    pub(super) fn show_progress(&mut self, ctx: &Context) {
        let Some(active) = &mut self.active else {
            return;
        };
        if active.hidden {
            return;
        }
        let mut error = None;
        egui::Window::new(active.title)
            .id(egui::Id::new("progress"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .default_width(425.0)
            .show(ctx, |ui| {
                ui.add(egui::Label::new(&active.progress.file).truncate());
                let elapsed = active.started.elapsed().as_secs_f64().max(0.1);
                let throughput = active.progress.bytes as f64 / elapsed;
                if let Some(total) = active.progress.total.filter(|total| *total != 0) {
                    let mut bar = egui::ProgressBar::new(
                        (active.progress.bytes as f64 / total as f64).clamp(0.0, 1.0) as f32,
                    );
                    bar = bar.show_percentage();
                    ui.add(bar);
                    ui.label(format!(
                        "{} из {}",
                        format_size(active.progress.bytes),
                        format_size(total)
                    ));
                    if throughput > 0.0 {
                        ui.label(format!(
                            "Осталось около {} с",
                            (total.saturating_sub(active.progress.bytes) as f64 / throughput)
                                .ceil()
                        ));
                    }
                } else if active.progress.bytes != 0 {
                    ui.label(format_size(active.progress.bytes));
                } else {
                    ui.label("Подготовка");
                }
                ui.label(format!(
                    "Файлов: {} · {}/с",
                    active.progress.files,
                    format_size(throughput as u64)
                ));
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            !active.cancelling,
                            egui::Button::new(if active.paused {
                                "Продолжить"
                            } else {
                                "Пауза"
                            }),
                        )
                        .clicked()
                    {
                        if let Err(failure) = active.task.command(if active.paused {
                            b"resume\n"
                        } else {
                            b"pause\n"
                        }) {
                            error = Some(failure.to_string());
                        } else {
                            active.paused = !active.paused;
                        }
                    }
                    if ui
                        .add_enabled(
                            !active.cancelling,
                            egui::Button::new(if active.cancelling {
                                "Отмена…"
                            } else {
                                "Отменить"
                            }),
                        )
                        .clicked()
                    {
                        if let Err(failure) = active.task.command(b"cancel\n") {
                            error = Some(failure.to_string());
                        } else {
                            active.cancelling = true;
                        }
                    }
                    if ui.button("Свернуть").clicked() {
                        active.hidden = true;
                    }
                });
            });
        if let Some(error) = error {
            self.error(error);
        }
    }
}

/// Ok(options) — создать; Err(true) — отмена; Err(false) — продолжать.
fn create_form(ui: &mut Ui, form: &mut Create, dir: &Path) -> Option<Result<CreateOptions, bool>> {
    ui.horizontal(|ui| {
        for (index, name) in ["Общие", "Дополнительно", "Файлы"].iter().enumerate()
        {
            ui.selectable_value(&mut form.tab, index, *name);
        }
    });
    ui.separator();
    match form.tab {
        0 => {
            ui.label("Имя архива");
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut form.name)
                        .desired_width(ui.available_width() - 80.0),
                );
                if ui.button("Обзор…").clicked()
                    && let Some(path) = rfd::FileDialog::new()
                        .set_file_name(
                            Path::new(&form.name)
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default(),
                        )
                        .save_file()
                {
                    form.name = path.display().to_string();
                }
            });
            ui.add_space(4.0);
            ui.strong("Формат архива");
            let before = (form.format, form.sfx);
            ui.horizontal_wrapped(|ui| {
                for format in Format::ALL {
                    ui.selectable_value(
                        &mut form.format,
                        format,
                        format.extension().to_uppercase(),
                    );
                }
            });
            if form.format == Format::Rar {
                form.volume = 0;
                if !form.rar_available {
                    ui.weak("Для создания RAR нужен WinRAR с Rar.exe.");
                }
            }
            if form.format != Format::Zip || form.volume != 0 {
                form.sfx = false;
            }
            ui.horizontal(|ui| {
                ui.label("Метод сжатия");
                egui::ComboBox::from_id_salt("level")
                    .selected_text(
                        LEVELS
                            .iter()
                            .find(|(l, _)| *l == form.level)
                            .map_or("Обычный", |(_, n)| *n),
                    )
                    .show_ui(ui, |ui| {
                        for (level, name) in LEVELS {
                            ui.selectable_value(&mut form.level, level, name);
                        }
                    });
            });
            ui.add_enabled_ui(form.format != Format::Rar, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Разделить на тома, МБ");
                    ui.add(egui::DragValue::new(&mut form.volume).range(0..=1024 * 1024));
                    egui::ComboBox::from_id_salt("volume")
                        .selected_text("Выбрать…")
                        .show_ui(ui, |ui| {
                            for (size, name) in VOLUMES {
                                if ui.selectable_label(form.volume == size, name).clicked() {
                                    form.volume = size;
                                }
                            }
                        });
                })
            });
            ui.separator();
            ui.strong("Параметры архивации");
            ui.add_enabled(
                form.format == Format::Zip && form.volume == 0,
                egui::Checkbox::new(
                    &mut form.sfx,
                    "Создать SFX-архив (самораспаковывающийся .exe)",
                ),
            );
            ui.checkbox(
                &mut form.delete_after,
                "Удалить файлы после упаковки (после успешной проверки)",
            );
            if (form.format, form.sfx) != before {
                form.name = retarget(&form.name, form.format, form.sfx);
            }
        }
        1 => {
            if form.format.supports_password() {
                ui.strong("Пароль (шифрование AES-256)");
                ui.add(
                    egui::TextEdit::singleline(&mut *form.password)
                        .password(!form.show_password)
                        .hint_text("Введите пароль"),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut *form.confirm)
                        .password(!form.show_password)
                        .hint_text("Повторите пароль"),
                );
                ui.checkbox(&mut form.show_password, "Показать пароль");
                if matches!(form.format, Format::SevenZip | Format::Rar) {
                    ui.checkbox(&mut form.hide_names, "Шифровать имена файлов");
                }
            } else {
                ui.weak("Для упаковки с паролем выберите ZIP, 7Z или RAR.");
            }
            ui.separator();
            ui.strong("Комментарий");
            ui.add_enabled(
                matches!(form.format, Format::Zip | Format::Rar),
                egui::TextEdit::multiline(&mut form.comment)
                    .desired_rows(5)
                    .desired_width(f32::INFINITY),
            );
        }
        _ => {
            ui.horizontal(|ui| {
                if ui.button("Добавить файлы").clicked() {
                    form.sources
                        .extend(rfd::FileDialog::new().pick_files().unwrap_or_default());
                }
                if ui.button("Добавить папку").clicked() {
                    form.sources.extend(rfd::FileDialog::new().pick_folder());
                }
            });
            egui::ScrollArea::vertical()
                .max_height(160.0)
                .show(ui, |ui| {
                    let mut remove = None;
                    for (index, path) in form.sources.iter().enumerate() {
                        ui.horizontal(|ui| {
                            if ui.small_button("✕").clicked() {
                                remove = Some(index);
                            }
                            ui.add(egui::Label::new(path.display().to_string()).truncate());
                        });
                    }
                    if let Some(index) = remove {
                        form.sources.remove(index);
                    }
                });
        }
    }
    if !form.error.is_empty() {
        ui.colored_label(ui.visuals().error_fg_color, &form.error);
    }
    let mismatch = form.format.supports_password() && *form.password != *form.confirm;
    if mismatch {
        ui.colored_label(ui.visuals().warn_fg_color, "Пароли не совпадают");
    }
    let valid = !form.sources.is_empty()
        && !form.name.trim().is_empty()
        && !mismatch
        && (form.format != Format::Rar || form.rar_available);
    match footer(ui, "OK", valid) {
        None => None,
        Some(false) => Some(Err(true)),
        Some(true) => {
            let mut destination = PathBuf::from(form.name.trim());
            if destination
                .parent()
                .is_none_or(|p| p.as_os_str().is_empty())
            {
                destination = dir.join(destination);
            }
            if destination.exists() {
                form.error = format!("Файл уже существует: {}", destination.display());
                return Some(Err(false));
            }
            if form.volume != 0 && form.volume < 1 {
                return Some(Err(false));
            }
            form.error.clear();
            Some(Ok(CreateOptions {
                destination,
                sources: std::mem::take(&mut form.sources),
                format: form.format,
                level: form.level,
                password: if form.format.supports_password() {
                    form.password.to_string()
                } else {
                    String::new()
                },
                hide_names: form.hide_names,
                volume_bytes: (form.volume != 0).then_some(form.volume * 1024 * 1024),
                comment: if matches!(form.format, Format::Zip | Format::Rar) {
                    form.comment.clone()
                } else {
                    String::new()
                },
                delete_after: form.delete_after,
                sfx: form.sfx,
            }))
        }
    }
}

fn password(ui: &mut Ui, text: &mut String, show: bool) {
    ui.add(
        egui::TextEdit::singleline(text)
            .password(!show)
            .hint_text("Пароль, если требуется"),
    );
}

fn show_hash(
    ui: &mut Ui,
    sha256: &str,
    sha512: &str,
    expected: &mut String,
    status: &mut Option<Result<String, String>>,
) {
    for (label, value) in [("SHA-256", sha256), ("SHA-512", sha512)] {
        ui.horizontal(|ui| {
            ui.strong(label);
            if ui.small_button("Копировать").clicked() {
                ui.ctx().copy_text(value.to_owned());
            }
        });
        ui.monospace(value);
    }
    ui.add(
        egui::TextEdit::singleline(expected)
            .hint_text("Сумма для проверки")
            .desired_width(390.0),
    );
    let expected = expected.trim();
    if !expected.is_empty() {
        ui.label(
            if expected.eq_ignore_ascii_case(sha256) || expected.eq_ignore_ascii_case(sha512) {
                "Совпадает"
            } else {
                "Сумма отличается"
            },
        );
    }
    if ui.button("Сохранить суммы").clicked() {
        if let Some(path) = rfd::FileDialog::new()
            .set_file_name("checksums.txt")
            .save_file()
        {
            match std::fs::write(path, format!("SHA-256 {sha256}\nSHA-512 {sha512}\n")) {
                Ok(()) => {
                    ui.label("Суммы сохранены");
                }
                Err(error) => {
                    ui.colored_label(ui.visuals().error_fg_color, error.to_string());
                }
            }
        }
    }
    ui.separator();
    ui.strong("Подпись Ed25519");
    ui.label("Ключи должны содержать 32 байта в шестнадцатеричной форме.");
    if ui.button("Подписать манифест").clicked() {
        let key = rfd::FileDialog::new()
            .set_title("Выбрать закрытый ключ Ed25519")
            .pick_file();
        if let Some(key) = key {
            if let Some(path) = rfd::FileDialog::new()
                .set_file_name("thodzip-signature.json")
                .save_file()
            {
                *status = Some(
                    crate::signatures::sign(&key, &path, sha256, sha512)
                        .map(|()| "Подпись сохранена".to_owned())
                        .map_err(|error| format!("{error:#}")),
                );
            }
        }
    }
    if ui.button("Проверить подпись").clicked() {
        let source = rfd::FileDialog::new()
            .set_title("Выбрать подписанный манифест")
            .pick_file();
        if let Some(source) = source {
            if let Some(key) = rfd::FileDialog::new()
                .set_title("Выбрать доверенный открытый ключ")
                .pick_file()
            {
                *status = Some(
                    crate::signatures::verify(&key, &source, sha256, sha512)
                        .map(|()| "Подпись соответствует выбранному ключу".to_owned())
                        .map_err(|error| format!("{error:#}")),
                );
            }
        }
    }
    match status {
        Some(Ok(message)) => {
            ui.label(message.as_str());
        }
        Some(Err(message)) => {
            ui.colored_label(ui.visuals().error_fg_color, message.as_str());
        }
        None => (),
    }
}

fn show_preview(ui: &mut Ui, preview: &mut Preview) {
    ui.label(&preview.name);
    match &mut preview.body {
        PreviewBody::Text(text) => {
            egui::ScrollArea::both().max_height(425.0).show(ui, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut text.as_str()).font(egui::TextStyle::Monospace),
                );
            });
        }
        PreviewBody::Image(texture, original) => {
            let factor = (550.0 / original.x).min(420.0 / original.y).min(1.0);
            ui.image((texture.id(), *original * factor));
        }
        PreviewBody::Unsupported => {
            ui.label("Предпросмотр этого файла недоступен");
        }
    }
}
