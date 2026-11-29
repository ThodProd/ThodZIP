mod dialogs;
mod files;
mod theme;

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::Instant;

use eframe::egui::{self, Button, Color32, RichText};
use zeroize::Zeroizing;

use crate::archive::{Entry, Inventory};
use crate::operations::{Output, Request};
use crate::settings::Settings;
use crate::tasks::{Message, Task, Update};

use dialogs::{Create, Dialog};
use files::Sort;

struct Opened {
    path: PathBuf,
    inventory: Inventory,
}

struct Active {
    title: &'static str,
    task: Task,
    progress: Update,
    started: Instant,
    paused: bool,
    cancelling: bool,
    hidden: bool,
    opening: Option<PathBuf>,
}

pub struct App {
    settings: Settings,
    open: Option<Opened>,
    password: Zeroizing<String>,
    created_password: Zeroizing<String>,
    folder: String,
    search: String,
    selected: BTreeSet<String>,
    sort: Sort,
    dialog: Dialog,
    active: Option<Active>,
    notice: String,
    failed: bool,
}

impl App {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        settings: Settings,
        path: Option<PathBuf>,
        create_sources: Option<Vec<PathBuf>>,
    ) -> Self {
        theme::configure(&cc.egui_ctx, settings.theme, settings.zoom);
        let mut app = Self {
            settings,
            open: None,
            password: Zeroizing::new(String::new()),
            created_password: Zeroizing::new(String::new()),
            folder: String::new(),
            search: String::new(),
            selected: BTreeSet::new(),
            sort: Sort::default(),
            dialog: Dialog::None,
            active: None,
            notice: String::new(),
            failed: false,
        };
        if let Some(path) = path {
            app.open_file(&cc.egui_ctx, path);
        }
        if let Some(sources) = create_sources.filter(|sources| !sources.is_empty()) {
            app.dialog = Dialog::Create(Create::with_sources(sources));
        }
        app
    }

    fn open_file(&mut self, ctx: &egui::Context, path: PathBuf) {
        self.password = Zeroizing::new(String::new());
        self.start(
            ctx,
            "Чтение архива",
            Request::Open {
                path,
                password: String::new(),
            },
        );
    }

    fn start(&mut self, ctx: &egui::Context, title: &'static str, request: Request) {
        if self.active.is_some() {
            return;
        }
        self.notice.clear();
        self.failed = false;
        let opening = match &request {
            Request::Open { path, .. } => Some(path.clone()),
            _ => None,
        };
        match Task::start(&request, self.settings.limits, ctx) {
            Ok(task) => {
                self.active = Some(Active {
                    title,
                    task,
                    progress: Update::default(),
                    started: Instant::now(),
                    paused: false,
                    cancelling: false,
                    hidden: false,
                    opening,
                });
            }
            Err(error) => self.error(format!("{error:#}")),
        }
    }

    fn pick_archive(&mut self, ctx: &egui::Context) {
        if let Some(path) = rfd::FileDialog::new()
            .set_title("Открыть архив")
            .pick_file()
        {
            self.open_file(ctx, path);
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        while let Some(message) = self.active.as_ref().and_then(|job| job.task.message()) {
            match message {
                Message::Progress(progress) => {
                    if let Some(job) = &mut self.active {
                        job.progress = progress;
                    }
                }
                Message::Result(result) => {
                    let mut opening = None;
                    if let Some(job) = self.active.take() {
                        opening = job.opening;
                        job.task.finish();
                    }
                    match *result {
                        Ok(output) => self.completed(ctx, output),
                        Err(error) => {
                            self.created_password = Zeroizing::new(String::new());
                            let reason = error.to_lowercase();
                            if let Some(path) = opening.filter(|_| {
                                reason.contains("password")
                                    || reason.contains("passphrase")
                                    || reason.contains("парол")
                            }) {
                                self.dialog = Dialog::Unlock(path);
                            }
                            self.error(error);
                        }
                    }
                }
            }
        }
    }

    fn completed(&mut self, ctx: &egui::Context, output: Output) {
        match output {
            Output::Open { path, inventory } => {
                self.folder.clear();
                self.search.clear();
                self.selected.clear();
                self.settings.remember(path.clone());
                self.open = Some(Opened { path, inventory });
            }
            Output::Created(paths) => {
                self.notice = format!("Архив сохранён. Файлов: {}", paths.len());
                let password = std::mem::take(&mut self.created_password);
                if let Some(path) = paths
                    .first()
                    .filter(|_| paths.len() == 1 && self.settings.test_after_create)
                {
                    self.start(
                        ctx,
                        "Проверка созданного архива",
                        Request::Test {
                            path: path.clone(),
                            password: password.to_string(),
                        },
                    );
                }
            }
            Output::Extracted {
                saved,
                skipped,
                destination,
            } => {
                self.notice = format!("Извлечено: {saved} · Пропущено: {skipped}");
                if self.settings.open_destination {
                    let _ = std::process::Command::new("explorer.exe")
                        .arg(destination)
                        .spawn();
                }
            }
            Output::Verified => self.notice = "Проверка завершена. Ошибок нет.".to_owned(),
            Output::Preview { name, bytes } => {
                self.dialog = Dialog::Preview(dialogs::Preview::new(ctx, name, bytes));
            }
            Output::Hash { sha256, sha512 } => {
                self.dialog = Dialog::Hash {
                    sha256,
                    sha512,
                    expected: String::new(),
                    status: None,
                }
            }
        }
    }

    fn error(&mut self, error: String) {
        self.failed = true;
        self.notice = error;
    }

    fn preview(&mut self, ctx: &egui::Context, name: String) {
        if let Some(open) = &self.open {
            self.start(
                ctx,
                "Подготовка просмотра",
                Request::Preview {
                    path: open.path.clone(),
                    password: self.password.to_string(),
                    name,
                },
            );
        }
    }

    fn test(&mut self, ctx: &egui::Context) {
        if let Some(open) = &self.open {
            if self.password.is_empty()
                && open.inventory.entries.iter().any(|entry| entry.encrypted)
            {
                self.dialog = Dialog::TestPassword;
                return;
            }
            self.start(
                ctx,
                "Проверка архива",
                Request::Test {
                    path: open.path.clone(),
                    password: self.password.to_string(),
                },
            );
        }
    }

    fn folder(&mut self, path: String) {
        self.folder = path;
        self.search.clear();
        self.selected.clear();
    }

    fn editable(&self) -> bool {
        self.open.as_ref().is_some_and(|archive| {
            archive.inventory.engine == "ZIP"
                && archive
                    .path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
        })
    }

    fn edit(&mut self, ctx: &egui::Context, action: crate::archive::ZipEdit) {
        if let Some(open) = &self.open {
            self.start(
                ctx,
                "Изменение ZIP",
                Request::Edit {
                    path: open.path.clone(),
                    password: self.password.to_string(),
                    action,
                },
            );
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll(ctx);
        if let Some(rect) = ctx.input(|input| input.viewport().inner_rect) {
            self.settings.size = [
                rect.width() * ctx.zoom_factor(),
                rect.height() * ctx.zoom_factor(),
            ];
        }
        let ready = self.active.is_none();
        if ready && matches!(self.dialog, Dialog::None) {
            if ctx.input(|input| input.modifiers.ctrl && input.key_pressed(egui::Key::O)) {
                self.pick_archive(ctx);
            }
            let paths: Vec<_> = ctx.input(|input| {
                input
                    .raw
                    .dropped_files
                    .iter()
                    .filter_map(|file| file.path.clone())
                    .collect()
            });
            if let [path] = paths.as_slice() {
                if path.is_file() && files::looks_like_archive(path) {
                    self.open_file(ctx, path.clone());
                } else {
                    self.dialog = Dialog::Create(dialogs::Create::with_sources(paths));
                }
            } else if !paths.is_empty() {
                self.dialog = Dialog::Create(dialogs::Create::with_sources(paths));
            }
        }

        egui::TopBottomPanel::top("commands").show(ctx, |ui| {
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(ready, primary("Открыть"))
                    .on_hover_text("Ctrl+O")
                    .clicked()
                {
                    self.pick_archive(ctx);
                }
                if ui
                    .add_enabled(ready, Button::new("Создать архив"))
                    .clicked()
                {
                    self.dialog = Dialog::Create(dialogs::Create::default());
                }
                ui.separator();
                let loaded = ready && self.open.is_some();
                if ui
                    .add_enabled(ready && self.editable(), Button::new("Добавить"))
                    .clicked()
                {
                    self.dialog = Dialog::Add;
                }
                if ui
                    .add_enabled(
                        ready && self.editable() && !self.selected.is_empty(),
                        Button::new("Удалить"),
                    )
                    .clicked()
                {
                    self.dialog = Dialog::Remove(self.selected.iter().cloned().collect());
                }
                if ui.add_enabled(loaded, Button::new("Распаковать")).clicked() {
                    self.choose_extract();
                }
                if ui.add_enabled(loaded, Button::new("Проверить")).clicked() {
                    self.test(ctx);
                }
                if ui.add_enabled(loaded, Button::new("Просмотреть")).clicked() {
                    self.preview_selected(ctx);
                }
                if ui.add_enabled(loaded, Button::new("Свойства")).clicked() {
                    self.dialog = Dialog::Properties;
                }
                if ui.add_enabled(ready, Button::new("Настройки")).clicked() {
                    self.dialog = Dialog::Settings;
                }
            });
            ui.add_space(6.0);
            if self.open.is_some() {
                self.address(ui);
            }
        });
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                if let Some(job) = &mut self.active {
                    if ui.link(job.title).clicked() {
                        job.hidden = false;
                    }
                } else if !self.notice.is_empty() {
                    let label = RichText::new(&self.notice);
                    ui.label(if self.failed {
                        label.color(ui.visuals().error_fg_color)
                    } else {
                        label
                    });
                } else if let Some(open) = &self.open {
                    ui.label(format!(
                        "Файлов: {} · Размер: {} · Архив: {} · Экономия: {}",
                        open.inventory
                            .entries
                            .iter()
                            .filter(|entry| !entry.folder)
                            .count(),
                        format_size(open.inventory.total),
                        format_size(open.inventory.packed),
                        ratio(open.inventory.total, Some(open.inventory.packed))
                    ));
                }
            });
        });
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_enabled_ui(ready, |ui| {
                if self.open.is_some() {
                    self.file_table(ui, ctx);
                } else {
                    self.empty(ui, ctx);
                }
            });
        });
        self.show_dialog(ctx);
        self.show_progress(ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if let Some(mut job) = self.active.take() {
            let _ = job.task.command(b"cancel\n");
            job.task.finish();
        }
        let _ = self.settings.save();
    }
}

fn primary(text: &str) -> Button<'_> {
    Button::new(RichText::new(text).color(Color32::WHITE)).fill(Color32::from_rgb(37, 98, 200))
}

fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["Б", "КиБ", "МиБ", "ГиБ", "ТиБ"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} Б")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn ratio(size: u64, packed: Option<u64>) -> String {
    packed
        .filter(|_| size > 0)
        .map(|packed| format!("{:.0}%", 100.0 * (1.0 - packed as f64 / size as f64)))
        .unwrap_or_else(|| "—".to_owned())
}
