use std::path::PathBuf;

use eframe::egui::{self, Context, Ui};
use zeroize::Zeroizing;

use crate::archive::{CreateOptions, Format, ZipEdit};
use crate::operations::{Conflict, Request};
use crate::settings::Theme;

use super::{App, format_size, primary, theme};

#[derive(Default)]
pub(super) enum Dialog {
    #[default]
    None,
    Create(Create),
    Unlock(PathBuf),
    TestPassword,
    Add,
    Remove(Vec<String>),
    Rename {
        from: String,
        name: String,
    },
    Extract {
        destination: PathBuf,
        conflict: Conflict,
    },
    Settings,
    Properties,
    Preview(Preview),
    Hash {
        sha256: String,
        sha512: String,
        expected: String,
        status: Option<Result<String, String>>,
    },
}

pub(super) struct Create {
    format: Format,
    level: u8,
    sources: Vec<PathBuf>,
    password: Zeroizing<String>,
    confirm: Zeroizing<String>,
    show_password: bool,
    hide_names: bool,
    volume: u64,
}

impl Default for Create {
    fn default() -> Self {
        Self {
            format: Format::Zip,
            level: 5,
            sources: Vec::new(),
            password: Zeroizing::new(String::new()),
            confirm: Zeroizing::new(String::new()),
            show_password: false,
            hide_names: false,
            volume: 0,
        }
    }
}

impl Create {
    pub(super) fn with_sources(sources: Vec<PathBuf>) -> Self {
        Self {
            sources,
            ..Default::default()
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

impl App {
    pub(super) fn show_dialog(&mut self, ctx: &Context) {
        let mut dialog = std::mem::take(&mut self.dialog);
        let heading = match &dialog {
            Dialog::None => return,
            Dialog::Create(_) => "Создать архив",
            Dialog::Unlock(_) | Dialog::TestPassword => "Пароль архива",
            Dialog::Add => "Добавить в ZIP",
            Dialog::Remove(_) => "Удалить из архива",
            Dialog::Rename { .. } => "Переименовать",
            Dialog::Extract { .. } => "Распаковать",
            Dialog::Settings => "Настройки",
            Dialog::Properties => "Свойства архива",
            Dialog::Preview(_) => "Предпросмотр",
            Dialog::Hash { .. } => "Контрольные суммы",
        };
        let mut visible = !ctx.input(|input| input.key_pressed(egui::Key::Escape));
        let mut done = false;
        egui::Window::new(heading)
            .id(egui::Id::new("dialog"))
            .collapsible(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .default_width(440.0)
            .open(&mut visible)
            .show(ctx, |ui| {
                ui.add_space(6.0);
                match &mut dialog {
                    Dialog::None => (),
                    Dialog::Unlock(path) => {
                        ui.label(path.file_name().unwrap_or_default().to_string_lossy());
                        password(ui, &mut self.password, false);
                        if ui
                            .add_enabled(!self.password.is_empty(), primary("Открыть"))
                            .clicked()
                        {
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
                    }
                    Dialog::TestPassword => {
                        password(ui, &mut self.password, false);
                        if ui
                            .add_enabled(!self.password.is_empty(), primary("Проверить"))
                            .clicked()
                        {
                            self.test(ctx);
                            done = true;
                        }
                    }
                    Dialog::Add => {
                        ui.label("Одноимённые файлы внутри ZIP будут обновлены.");
                        password(ui, &mut self.password, false);
                        let mut sources = Vec::new();
                        ui.horizontal(|ui| {
                            if ui.button("Выбрать файлы").clicked() {
                                sources = rfd::FileDialog::new().pick_files().unwrap_or_default();
                            }
                            if ui.button("Выбрать папку").clicked() {
                                sources.extend(rfd::FileDialog::new().pick_folder());
                            }
                        });
                        if !sources.is_empty() {
                            self.edit(
                                ctx,
                                ZipEdit::Add {
                                    sources,
                                    folder: self.folder.clone(),
                                },
                            );
                            done = true;
                        }
                    }
                    Dialog::Remove(paths) => {
                        ui.label(format!(
                            "Удалить выбранные элементы из ZIP? Выбрано: {}",
                            paths.len()
                        ));
                        let remove = egui::Button::new(
                            egui::RichText::new("Удалить").color(egui::Color32::WHITE),
                        )
                        .fill(egui::Color32::from_rgb(185, 47, 58));
                        if ui.add(remove).clicked() {
                            self.edit(ctx, ZipEdit::Remove(paths.clone()));
                            done = true;
                        }
                    }
                    Dialog::Rename { from, name } => {
                        ui.add(egui::TextEdit::singleline(name));
                        if ui
                            .add_enabled(!name.trim().is_empty(), primary("Сохранить имя"))
                            .clicked()
                        {
                            self.edit(
                                ctx,
                                ZipEdit::Rename {
                                    from: from.clone(),
                                    name: name.clone(),
                                },
                            );
                            done = true;
                        }
                    }
                    Dialog::Create(form) => {
                        if let Some(options) = create_form(ui, form) {
                            self.created_password = Zeroizing::new(options.password.clone());
                            self.start(ctx, "Создание архива", Request::Create(options));
                            done = true;
                        }
                    }
                    Dialog::Extract {
                        destination,
                        conflict,
                    } => {
                        ui.label(destination.display().to_string());
                        ui.label(if self.selected.is_empty() {
                            "Извлечь весь архив".to_owned()
                        } else {
                            format!("Выбрано элементов: {}", self.selected.len())
                        });
                        ui.separator();
                        ui.strong("Если файл уже существует");
                        ui.horizontal_wrapped(|ui| {
                            for (value, label) in Conflict::OPTIONS {
                                ui.selectable_value(conflict, value, label);
                            }
                        });
                        ui.add_space(8.0);
                        password(ui, &mut self.password, false);
                        if ui.add(primary("Распаковать")).clicked() {
                            if let Some(open) = &self.open {
                                self.start(
                                    ctx,
                                    "Распаковка",
                                    Request::Extract {
                                        path: open.path.clone(),
                                        password: self.password.to_string(),
                                        selected: self.selected.iter().cloned().collect(),
                                        destination: destination.clone(),
                                        conflict: *conflict,
                                    },
                                );
                            }
                            done = true;
                        }
                    }
                    Dialog::Settings => self.settings_dialog(ctx, ui),
                    Dialog::Properties => {
                        done = self.properties_dialog(ctx, ui);
                    }
                    Dialog::Preview(preview) => show_preview(ui, preview),
                    Dialog::Hash {
                        sha256,
                        sha512,
                        expected,
                        status,
                    } => show_hash(ui, sha256, sha512, expected, status),
                }
            });
        if visible && !done && matches!(self.dialog, Dialog::None) {
            self.dialog = dialog;
        }
    }

    fn settings_dialog(&mut self, ctx: &Context, ui: &mut Ui) {
        let mut zoom = self.settings.zoom;
        let mut theme_choice = self.settings.theme;
        ui.strong("Внешний вид");
        ui.horizontal(|ui| {
            ui.selectable_value(&mut theme_choice, Theme::System, "Системная");
            ui.selectable_value(&mut theme_choice, Theme::Light, "Светлая");
            ui.selectable_value(&mut theme_choice, Theme::Dark, "Тёмная");
        });
        ui.add(egui::Slider::new(&mut zoom, 0.8..=1.5).text("Масштаб"));
        if theme_choice != self.settings.theme {
            self.settings.theme = theme_choice;
            theme::apply(ctx, theme_choice);
        }
        if self.settings.zoom != zoom {
            self.settings.zoom = zoom;
            ctx.set_zoom_factor(zoom);
        }
        ui.separator();
        ui.strong("Архивирование и распаковка");
        ui.checkbox(
            &mut self.settings.test_after_create,
            "Проверять созданный архив",
        );
        ui.checkbox(
            &mut self.settings.open_destination,
            "Открывать папку после распаковки",
        );
        #[cfg(windows)]
        if ui
            .button("Выбрать ThodZIP приложением по умолчанию")
            .clicked()
        {
            if let Err(error) = crate::windows_integration::defaults() {
                self.error(format!("{error:#}"));
            }
        }
        ui.separator();
        ui.strong("Ограничения распаковки");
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
            ui.add(egui::DragValue::new(&mut self.settings.limits.files).range(1..=1_000_000));
        });
        ui.horizontal(|ui| {
            ui.label("Максимальная вложенность");
            ui.add(egui::DragValue::new(&mut self.settings.limits.depth).range(1..=128));
        });
        ui.horizontal(|ui| {
            ui.label("Максимальное отношение распаковки");
            ui.add(egui::DragValue::new(&mut self.settings.limits.ratio).range(1..=100_000));
        });
        if ui.button("Сохранить").clicked() {
            match self.settings.save() {
                Ok(()) => self.notice = "Настройки сохранены".to_owned(),
                Err(error) => self.error(error.to_string()),
            }
        }
    }

    fn properties_dialog(&mut self, ctx: &Context, ui: &mut Ui) -> bool {
        let Some(open) = &self.open else {
            return true;
        };
        ui.label(open.path.display().to_string());
        ui.label(format!("Движок: {}", open.inventory.engine));
        ui.label(format!(
            "Размер архива: {}",
            format_size(open.inventory.packed)
        ));
        ui.label(format!(
            "После распаковки: {}",
            format_size(open.inventory.total)
        ));
        if !open.inventory.comment.is_empty() {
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
        password(ui, &mut self.password, false);
        if ui.button("Открыть с паролем").clicked() {
            self.start(
                ctx,
                "Чтение архива",
                Request::Open {
                    path: open.path.clone(),
                    password: self.password.to_string(),
                },
            );
            return true;
        }
        if ui.button("Вычислить SHA-256 и SHA-512").clicked() {
            self.start(
                ctx,
                "Вычисление контрольных сумм",
                Request::Hash {
                    path: open.path.clone(),
                },
            );
            return true;
        }
        false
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

fn create_form(ui: &mut Ui, form: &mut Create) -> Option<CreateOptions> {
    ui.horizontal_wrapped(|ui| {
        if ui.button("Добавить файлы").clicked() {
            form.sources
                .extend(rfd::FileDialog::new().pick_files().unwrap_or_default());
        }
        if ui.button("Добавить папку").clicked() {
            form.sources.extend(rfd::FileDialog::new().pick_folder());
        }
    });
    egui::ScrollArea::vertical()
        .max_height(90.0)
        .show(ui, |ui| {
            let mut remove = None;
            for (index, path) in form.sources.iter().enumerate() {
                ui.horizontal(|ui| {
                    if ui
                        .small_button("×")
                        .on_hover_text("Удалить из списка")
                        .clicked()
                    {
                        remove = Some(index);
                    }
                    ui.add(egui::Label::new(path.display().to_string()).truncate());
                });
            }
            if let Some(index) = remove {
                form.sources.remove(index);
            }
        });
    ui.separator();
    egui::ComboBox::from_label("Формат")
        .selected_text(form.format.extension().to_uppercase())
        .show_ui(ui, |ui| {
            for format in Format::ALL {
                ui.selectable_value(&mut form.format, format, format.extension().to_uppercase());
            }
        });
    ui.horizontal_wrapped(|ui| {
        for (level, label) in [
            (0, "Без сжатия"),
            (1, "Быстрое"),
            (5, "Обычное"),
            (9, "Максимальное"),
        ] {
            ui.selectable_value(&mut form.level, level, label);
        }
    });
    if form.format.supports_password() {
        password(ui, &mut form.password, form.show_password);
        if !form.password.is_empty() {
            ui.add(
                egui::TextEdit::singleline(&mut *form.confirm)
                    .password(!form.show_password)
                    .hint_text("Подтвердить пароль"),
            );
            ui.checkbox(&mut form.show_password, "Показать пароль");
            if form.format == Format::SevenZip {
                ui.checkbox(&mut form.hide_names, "Шифровать имена файлов");
            }
            ui.weak("Шифрование AES-256");
        }
    }
    ui.horizontal(|ui| {
        ui.label("Размер тома, МиБ (0 — один архив)");
        ui.add(egui::DragValue::new(&mut form.volume).range(0..=1024 * 1024));
    });
    let valid = !form.sources.is_empty()
        && (!form.format.supports_password() || *form.password == *form.confirm);
    if !ui.add_enabled(valid, primary("Сохранить архив")).clicked() {
        return None;
    }
    let extension = form.format.extension();
    let destination = rfd::FileDialog::new()
        .set_title("Сохранить архив")
        .set_file_name(format!("Архив.{extension}"))
        .save_file()?;
    Some(CreateOptions {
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
    })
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
