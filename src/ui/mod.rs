mod dialogs;
#[cfg(windows)]
mod drag;
mod files;
mod theme;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Instant;

use eframe::egui::{self, Align2, Button, Color32, Key, Modifiers, RichText, Sense, Ui, vec2};
use zeroize::Zeroizing;

use crate::archive::{Inventory, ZipEdit};
use crate::operations::{Output, Request};
use crate::settings::Settings;
use crate::tasks::{Message, Task, Update};

use dialogs::{Create, Dialog, ExtractForm};
use files::{ArchiveFolders, DiskListing, Sort, ViewRow};

/// С чем запущена программа.
pub enum Launch {
    Open(PathBuf),
    Add(Vec<PathBuf>),
    Extract(PathBuf),
    Test(PathBuf),
    Sfx(PathBuf),
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Mode {
    /// Содержимое открытого архива.
    Archive,
    /// Обычный список файлов на диске, как в WinRAR без открытого архива.
    Browse,
}

enum Pending {
    Extract,
    Test,
}

pub(super) enum Cmd {
    Open,
    OpenPath(PathBuf),
    OpenSel,
    OpenAsArchive,
    Close,
    SaveCopy,
    Add,
    AddFolder,
    QuickZip,
    Extract,
    Test,
    View,
    Delete,
    Rename,
    Find,
    Wizard,
    Info,
    Comment,
    SelectAll,
    Invert,
    CopyPath,
    Settings,
    About,
    Up,
    Refresh,
    Computer,
    AddFavorite,
    ClearFavorites,
    ToggleToolbar,
    ToggleStatus,
    Exit,
    #[cfg(windows)]
    Drag {
        path: String,
        folder: bool,
    },
}

struct Opened {
    path: PathBuf,
    inventory: Inventory,
    folders: ArchiveFolders,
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
    editing: bool,
}

#[cfg(windows)]
struct PendingDrag {
    path: String,
    folder: bool,
    selection_painted: bool,
}

pub struct App {
    settings: Settings,
    open: Option<Opened>,
    password: Zeroizing<String>,
    created_password: Zeroizing<String>,
    folder: String,
    dir: PathBuf,
    path_edit: String,
    search: String,
    show_find: bool,
    focus_find: bool,
    selected: BTreeSet<String>,
    sort: Sort,
    view: Vec<ViewRow>,
    view_dirty: bool,
    disk_listing: Option<DiskListing>,
    anchor: Option<usize>,
    scroll_to: Option<usize>,
    dialog: Dialog,
    active: Option<Active>,
    pending: Option<Pending>,
    notice: String,
    failed: bool,
    #[cfg(windows)]
    last_drag: Option<PathBuf>,
    #[cfg(windows)]
    pending_drag: Option<PendingDrag>,
    #[cfg(windows)]
    drag_messages: (
        std::sync::mpsc::Sender<String>,
        std::sync::mpsc::Receiver<String>,
    ),
}

impl App {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        settings: Settings,
        launch: Option<Launch>,
    ) -> Self {
        theme::configure(&cc.egui_ctx, settings.theme, settings.zoom);
        let dir = settings
            .last_dir
            .clone()
            .filter(|dir| dir.is_dir())
            .unwrap_or_else(home_dir);
        let mut app = Self {
            settings,
            open: None,
            password: Zeroizing::new(String::new()),
            created_password: Zeroizing::new(String::new()),
            folder: String::new(),
            path_edit: dir.display().to_string(),
            dir,
            search: String::new(),
            show_find: false,
            focus_find: false,
            selected: BTreeSet::new(),
            sort: Sort::default(),
            view: Vec::new(),
            view_dirty: true,
            disk_listing: None,
            anchor: None,
            scroll_to: None,
            dialog: Dialog::None,
            active: None,
            pending: None,
            notice: String::new(),
            failed: false,
            #[cfg(windows)]
            last_drag: None,
            #[cfg(windows)]
            pending_drag: None,
            #[cfg(windows)]
            drag_messages: std::sync::mpsc::channel(),
        };
        let ctx = cc.egui_ctx.clone();
        match launch {
            Some(Launch::Open(path)) => app.open_file(&ctx, path),
            Some(Launch::Add(paths)) if !paths.is_empty() => {
                app.dialog = Dialog::Create(Create::new(&app.settings, paths));
            }
            Some(Launch::Extract(path) | Launch::Sfx(path)) => {
                app.pending = Some(Pending::Extract);
                app.open_file(&ctx, path);
            }
            Some(Launch::Test(path)) => {
                app.pending = Some(Pending::Test);
                app.open_file(&ctx, path);
            }
            _ => (),
        }
        app
    }

    fn mode(&self) -> Mode {
        if self.open.is_some() {
            Mode::Archive
        } else {
            Mode::Browse
        }
    }

    fn open_file(&mut self, ctx: &egui::Context, path: PathBuf) {
        self.password = Zeroizing::new(String::new());
        if let Some(parent) = path.parent().filter(|parent| parent.is_dir()) {
            self.dir = parent.to_owned();
            self.disk_listing = None;
            self.view_dirty |= self.open.is_none();
        }
        self.start(
            ctx,
            "Чтение архива",
            Request::Open {
                path,
                password: String::new(),
            },
        );
    }

    /// Двойной щелчок по файлу на диске: архив открывается, остальное запускается системой.
    fn open_disk_file(&mut self, ctx: &egui::Context, path: PathBuf) {
        if files::looks_like_archive(&path) {
            self.open_file(ctx, path);
        } else {
            launch_system(&path);
        }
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
        let editing = matches!(request, Request::Edit { .. });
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
                    editing,
                });
            }
            Err(error) => self.error(format!("{error:#}")),
        }
    }

    fn pick_archive(&mut self, ctx: &egui::Context) {
        if let Some(path) = rfd::FileDialog::new()
            .set_title("Открыть архив")
            .set_directory(&self.dir)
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
                    let Some(job) = self.active.take() else {
                        return;
                    };
                    job.task.finish();
                    match *result {
                        Ok(output) => self.completed(ctx, output, job.editing),
                        Err(error) => {
                            self.created_password = Zeroizing::new(String::new());
                            self.pending = None;
                            let reason = error.to_lowercase();
                            if let Some(path) = job.opening.filter(|_| {
                                reason.contains("password")
                                    || reason.contains("passphrase")
                                    || reason.contains("парол")
                            }) {
                                self.pending = None;
                                self.dialog = Dialog::Unlock(path);
                            }
                            self.error(error);
                        }
                    }
                }
            }
        }
    }

    fn completed(&mut self, ctx: &egui::Context, output: Output, editing: bool) {
        match output {
            Output::Open { path, inventory } => {
                if !editing {
                    self.folder.clear();
                    self.search.clear();
                    self.show_find = false;
                    self.scroll_to = Some(0);
                } else {
                    self.notice = "Архив обновлён".to_owned();
                }
                self.selected.clear();
                self.anchor = None;
                self.view_dirty = true;
                self.settings.remember(path.clone());
                let folders = ArchiveFolders::new(&inventory.entries);
                self.open = Some(Opened {
                    path,
                    inventory,
                    folders,
                });
                match self.pending.take() {
                    Some(Pending::Extract) => self.begin_extract(ctx),
                    Some(Pending::Test) => self.test(ctx),
                    None => (),
                }
            }
            Output::Created(paths) => {
                self.notice = format!("Архив сохранён. Файлов: {}", paths.len());
                self.view_dirty = true;
                self.disk_listing = None;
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
                self.view_dirty = true;
                self.disk_listing = None;
                if self.settings.open_destination {
                    launch_system(&destination);
                }
            }
            Output::Verified => self.notice = "Проверка завершена. Ошибок нет.".to_owned(),
            Output::Run { file } => {
                if is_dangerous(&file) {
                    self.dialog = Dialog::ConfirmRun(file);
                } else {
                    launch_system(&file);
                }
            }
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

    /// Открывает файл из архива во внешней программе.
    fn run_entry(&mut self, ctx: &egui::Context, name: String) {
        if let Some(open) = &self.open {
            self.start(
                ctx,
                "Извлечение файла",
                Request::Run {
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
        self.anchor = None;
        self.scroll_to = Some(0);
        self.view_dirty = true;
    }

    fn go_dir(&mut self, dir: PathBuf) {
        self.path_edit = dir.display().to_string();
        if !dir.as_os_str().is_empty() {
            self.settings.last_dir = Some(dir.clone());
        }
        self.dir = dir;
        self.disk_listing = None;
        self.search.clear();
        self.selected.clear();
        self.anchor = None;
        self.scroll_to = Some(0);
        self.view_dirty = true;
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

    fn edit(&mut self, ctx: &egui::Context, action: ZipEdit) {
        if let Some(open) = &self.open {
            if matches!(action, ZipEdit::Add { .. })
                && self.password.is_empty()
                && open.inventory.entries.iter().any(|entry| entry.encrypted)
            {
                self.dialog = Dialog::TransferPassword {
                    edit: Some(action),
                    input: Zeroizing::default(),
                };
                return;
            }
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

    /// Выбранные на диске файлы (для упаковки) в режиме обзора.
    fn disk_selection(&self) -> Vec<PathBuf> {
        self.selected_rows()
            .iter()
            .filter(|row| !row.up)
            .map(|row| PathBuf::from(&row.path))
            .collect()
    }

    fn begin_extract(&mut self, ctx: &egui::Context) {
        match self.mode() {
            Mode::Archive => {
                let Some(open) = &self.open else { return };
                let parent = open.path.parent().unwrap_or(Path::new(".")).to_owned();
                let destination = if self.selected.is_empty() {
                    let name = open
                        .path
                        .file_stem()
                        .map(|stem| stem.to_string_lossy().into_owned())
                        .filter(|stem| !stem.is_empty())
                        .unwrap_or_else(|| "Архив".to_owned());
                    parent.join(name)
                } else {
                    parent
                };
                self.dialog = Dialog::Extract(ExtractForm::new(destination, &self.settings));
            }
            Mode::Browse => {
                if let [path] = self.disk_selection().as_slice() {
                    self.pending = Some(Pending::Extract);
                    self.open_file(ctx, path.clone());
                } else {
                    self.error("Выберите один архив".to_owned());
                }
            }
        }
    }

    fn add_to_zip(&mut self, ctx: &egui::Context, folders: bool) {
        let dialog = rfd::FileDialog::new().set_title("Добавить в архив");
        let sources = if folders {
            dialog.pick_folders().unwrap_or_default()
        } else {
            dialog.pick_files().unwrap_or_default()
        };
        if !sources.is_empty() {
            self.edit(
                ctx,
                ZipEdit::Add {
                    sources,
                    folder: self.folder.clone(),
                },
            );
        }
    }

    fn quick_zip(&mut self, ctx: &egui::Context) {
        let sources = self.disk_selection();
        let Some(first) = sources.first().and_then(|path| path.canonicalize().ok()) else {
            self.error("Выберите файлы или папки".to_owned());
            return;
        };
        let parent = first.parent().unwrap_or(Path::new(".")).to_owned();
        let name = dialogs::base_name(&sources);
        let destination = crate::shell_actions::free_name(&parent, &name, "zip");
        let options = crate::archive::CreateOptions {
            destination,
            sources,
            format: crate::archive::Format::Zip,
            level: self.settings.default_level,
            password: String::new(),
            hide_names: false,
            volume_bytes: None,
            comment: String::new(),
            delete_after: false,
            sfx: false,
        };
        self.start(ctx, "Создание архива", Request::Create(options));
    }

    fn run_cmd(&mut self, ctx: &egui::Context, cmd: Cmd) {
        match cmd {
            Cmd::Open => self.pick_archive(ctx),
            Cmd::OpenPath(path) => {
                if path.is_dir() {
                    self.open = None;
                    self.go_dir(path);
                } else {
                    self.open_file(ctx, path);
                }
            }
            Cmd::OpenSel => {
                if let Some(index) = self
                    .view
                    .iter()
                    .position(|row| self.selected.contains(&row.path))
                {
                    self.open_row(ctx, index);
                }
            }
            Cmd::OpenAsArchive => {
                if let [path] = self.disk_selection().as_slice() {
                    self.open_file(ctx, path.clone());
                }
            }
            Cmd::Close => {
                self.open = None;
                self.folder.clear();
                self.selected.clear();
                self.anchor = None;
                self.scroll_to = Some(0);
                self.view_dirty = true;
            }
            Cmd::SaveCopy => {
                if let Some(open) = &self.open
                    && let Some(target) = rfd::FileDialog::new()
                        .set_file_name(
                            open.path
                                .file_name()
                                .map(|name| name.to_string_lossy().into_owned())
                                .unwrap_or_default(),
                        )
                        .save_file()
                {
                    match std::fs::copy(&open.path, target) {
                        Ok(_) => self.notice = "Копия архива сохранена".to_owned(),
                        Err(error) => self.error(error.to_string()),
                    }
                }
            }
            Cmd::Add => {
                if self.mode() == Mode::Archive && self.editable() {
                    self.add_to_zip(ctx, false);
                } else {
                    let sources = if self.mode() == Mode::Browse {
                        self.disk_selection()
                    } else {
                        Vec::new()
                    };
                    self.dialog = Dialog::Create(Create::new(&self.settings, sources));
                }
            }
            Cmd::AddFolder => {
                if self.mode() == Mode::Archive && self.editable() {
                    self.add_to_zip(ctx, true);
                }
            }
            Cmd::QuickZip => self.quick_zip(ctx),
            Cmd::Extract => self.begin_extract(ctx),
            Cmd::Test => self.test(ctx),
            Cmd::View => {
                if let [row] = self.selected_rows().as_slice().to_vec().as_slice()
                    && !row.folder
                    && self.mode() == Mode::Archive
                {
                    self.preview(ctx, row.path.clone());
                } else {
                    self.error("Выберите один файл".to_owned());
                }
            }
            Cmd::Delete => {
                if self.editable() && !self.selected.is_empty() {
                    self.dialog = Dialog::Remove(self.selected.iter().cloned().collect());
                }
            }
            Cmd::Rename => {
                if self.editable()
                    && let [path] = self.selected.iter().cloned().collect::<Vec<_>>().as_slice()
                {
                    let name = path.rsplit('/').next().unwrap_or(path).to_owned();
                    self.dialog = Dialog::Rename {
                        from: path.clone(),
                        name,
                    };
                }
            }
            Cmd::Find => {
                self.show_find = true;
                self.focus_find = true;
            }
            Cmd::Wizard => self.dialog = Dialog::Wizard,
            Cmd::Info => {
                if self.open.is_some() {
                    self.dialog = Dialog::Properties;
                }
            }
            Cmd::Comment => {
                if let Some(open) = &self.open {
                    self.dialog = Dialog::Comment(open.inventory.comment.clone());
                }
            }
            Cmd::SelectAll => {
                self.selected = self
                    .view
                    .iter()
                    .filter(|row| !row.up)
                    .map(|row| row.path.clone())
                    .collect();
            }
            Cmd::Invert => {
                let all: BTreeSet<String> = self
                    .view
                    .iter()
                    .filter(|row| !row.up)
                    .map(|row| row.path.clone())
                    .collect();
                self.selected = all.difference(&self.selected).cloned().collect();
            }
            Cmd::CopyPath => {
                let text = self.selected.iter().cloned().collect::<Vec<_>>().join("\n");
                ctx.copy_text(text);
            }
            Cmd::Settings => self.dialog = Dialog::Settings(0),
            Cmd::About => self.dialog = Dialog::About,
            Cmd::Up => match self.mode() {
                Mode::Archive => {
                    if self.folder.is_empty() {
                        self.run_cmd(ctx, Cmd::Close);
                    } else {
                        let parent = self
                            .folder
                            .rsplit_once('/')
                            .map(|(path, _)| path.to_owned())
                            .unwrap_or_default();
                        self.folder(parent);
                    }
                }
                Mode::Browse => match self.dir.parent().map(Path::to_path_buf) {
                    Some(parent) => self.go_dir(parent),
                    None => self.go_dir(PathBuf::new()),
                },
            },
            Cmd::Refresh => {
                self.disk_listing = None;
                self.view_dirty = true;
            }
            Cmd::Computer => {
                self.open = None;
                self.go_dir(PathBuf::new());
            }
            Cmd::AddFavorite => {
                let path = match &self.open {
                    Some(open) => open.path.clone(),
                    None => self.dir.clone(),
                };
                if !path.as_os_str().is_empty() && !self.settings.favorites.contains(&path) {
                    self.settings.favorites.push(path);
                }
            }
            Cmd::ClearFavorites => self.settings.favorites.clear(),
            Cmd::ToggleToolbar => self.settings.show_toolbar = !self.settings.show_toolbar,
            Cmd::ToggleStatus => self.settings.show_status = !self.settings.show_status,
            Cmd::Exit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            #[cfg(windows)]
            Cmd::Drag { path, folder } => {
                if !self.selected.contains(&path) {
                    self.selected.clear();
                    self.selected.insert(path.clone());
                }
                self.anchor = self.view.iter().position(|row| row.path == path);
                self.pending_drag = Some(PendingDrag {
                    path,
                    folder,
                    selection_painted: false,
                });
                ctx.request_repaint();
            }
        }
    }

    #[cfg(windows)]
    fn drive_drag(&mut self, ctx: &egui::Context) {
        while let Ok(message) = self.drag_messages.1.try_recv() {
            self.error(message);
        }
        let Some(pending) = self.pending_drag.as_mut() else {
            return;
        };
        if !ctx.input(|input| input.pointer.primary_down()) || self.active.is_some() {
            self.pending_drag = None;
            return;
        }
        if !pending.selection_painted {
            pending.selection_painted = true;
            ctx.request_repaint();
            return;
        }
        let Some(pending) = self.pending_drag.take() else {
            return;
        };
        ctx.stop_dragging();
        self.drag_entries(ctx, pending.path, pending.folder);
        ctx.request_repaint();
    }

    #[cfg(windows)]
    fn drag_entries(&mut self, ctx: &egui::Context, path: String, folder: bool) {
        let Some(open) = &self.open else { return };
        let selected: Vec<_> = self.selected.iter().cloned().collect();
        let selection = crate::archive::Selection::new(&selected);
        if self.password.is_empty()
            && open
                .inventory
                .entries
                .iter()
                .any(|entry| entry.encrypted && selection.contains(&entry.name))
        {
            self.dialog = Dialog::TransferPassword {
                edit: None,
                input: Zeroizing::default(),
            };
            return;
        }
        let sender = self.drag_messages.0.clone();
        let ctx = ctx.clone();
        let transfer = drag::Drag::prepare(
            open.path.clone(),
            self.password.to_string(),
            selected,
            self.settings.limits,
            Some(Box::new(move |message| {
                if sender.send(message).is_ok() {
                    ctx.request_repaint();
                }
            })),
        );
        let result = transfer.and_then(|transfer| {
            self.last_drag = Some(transfer.root().to_owned());
            transfer.start(path.rsplit('/').next().unwrap_or(&path), folder)
        });
        if let Err(error) = result {
            self.error(format!("{error:#}"));
        }
    }

    fn handle_drop(&mut self, ctx: &egui::Context) {
        let paths: Vec<PathBuf> = ctx.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .filter_map(|file| file.path.clone())
                .filter(|path| {
                    #[cfg(windows)]
                    if self
                        .last_drag
                        .as_ref()
                        .is_some_and(|root| path.starts_with(root))
                    {
                        return false;
                    }
                    !path.as_os_str().is_empty()
                })
                .collect()
        });
        if paths.is_empty() {
            return;
        }
        if self.editable() {
            let names: BTreeSet<String> = paths
                .iter()
                .filter_map(|path| path.file_name())
                .map(|name| name.to_string_lossy().to_lowercase())
                .collect();
            let matches_existing = self
                .open
                .as_ref()
                .is_some_and(|open| open.folders.has_matching_child(&self.folder, &names));
            let action = ZipEdit::Add {
                sources: paths,
                folder: self.folder.clone(),
            };
            if matches_existing {
                self.dialog = Dialog::ConfirmDrop(Some(action));
            } else {
                self.edit(ctx, action);
            }
        } else if self.open.is_some() {
            self.error("Добавлять файлы можно в открытый ZIP-архив".to_owned());
        } else if let [path] = paths.as_slice()
            && path.is_file()
            && files::looks_like_archive(path)
        {
            self.open_file(ctx, path.clone());
        } else {
            self.dialog = Dialog::Create(Create::new(&self.settings, paths));
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context, cmds: &mut Vec<Cmd>) {
        let key = |modifiers: Modifiers, key: Key| ctx.input_mut(|i| i.consume_key(modifiers, key));
        for (modifiers, k, cmd) in [
            (Modifiers::CTRL, Key::O, Cmd::Open),
            (Modifiers::CTRL, Key::W, Cmd::Close),
            (Modifiers::CTRL, Key::F, Cmd::Find),
            (Modifiers::CTRL, Key::A, Cmd::SelectAll),
            (Modifiers::ALT, Key::A, Cmd::Add),
            (Modifiers::ALT, Key::E, Cmd::Extract),
            (Modifiers::ALT, Key::T, Cmd::Test),
            (Modifiers::ALT, Key::V, Cmd::View),
            (Modifiers::ALT, Key::W, Cmd::Wizard),
            (Modifiers::ALT, Key::I, Cmd::Info),
            (Modifiers::ALT, Key::M, Cmd::Comment),
            (Modifiers::NONE, Key::F2, Cmd::Rename),
            (Modifiers::NONE, Key::F5, Cmd::Refresh),
        ] {
            if key(modifiers, k) {
                cmds.push(cmd);
            }
        }
        if ctx.wants_keyboard_input() {
            return;
        }
        for (k, cmd) in [
            (Key::Enter, Cmd::OpenSel),
            (Key::Backspace, Cmd::Up),
            (Key::Delete, Cmd::Delete),
        ] {
            if key(Modifiers::NONE, k) {
                cmds.push(cmd);
            }
        }
        if key(Modifiers::NONE, Key::ArrowDown) {
            self.move_selection(1);
        }
        if key(Modifiers::NONE, Key::ArrowUp) {
            self.move_selection(-1);
        }
    }

    /// Подсказка при перетаскивании файлов в окно.
    fn drop_overlay(&self, ctx: &egui::Context) {
        if ctx.input(|i| i.raw.hovered_files.is_empty()) {
            return;
        }
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::new("drop-overlay"),
        ));
        let rect = ctx.content_rect();
        let visuals = ctx.style().visuals.clone();
        let accent = visuals.selection.stroke.color;
        painter.rect_filled(rect, 0.0, visuals.selection.bg_fill.gamma_multiply(0.2));
        painter.rect_stroke(
            rect.shrink(6.0),
            4.0,
            egui::Stroke::new(2.0_f32, accent),
            egui::StrokeKind::Inside,
        );
        let archive_only = ctx.input(|i| {
            matches!(i.raw.hovered_files.as_slice(), [file]
                if file.path.as_deref().is_some_and(files::looks_like_archive))
        });
        let text = if self.editable() {
            "Отпустите, чтобы добавить в архив"
        } else if self.open.is_some() {
            "Добавление доступно в ZIP-архивах"
        } else if archive_only {
            "Отпустите, чтобы открыть архив"
        } else {
            "Отпустите файлы, чтобы открыть или упаковать"
        };
        let galley = painter.layout_no_wrap(
            text.to_owned(),
            egui::FontId::proportional(18.0),
            visuals.text_color(),
        );
        let label = egui::Rect::from_center_size(rect.center(), galley.size());
        painter.rect_filled(
            label.expand2(egui::vec2(16.0, 10.0)),
            8.0,
            visuals.panel_fill,
        );
        painter.galley(label.min, galley, visuals.text_color());
    }

    fn menu_bar(&mut self, ui: &mut Ui, can: bool, cmds: &mut Vec<Cmd>) {
        let loaded = can && self.open.is_some();
        let editable = can && self.editable();
        let selected = can && !self.selected.is_empty();
        let recent: Vec<PathBuf> = self.settings.recent.iter().take(10).cloned().collect();
        let favorites = self.settings.favorites.clone();
        let (toolbar, status) = (self.settings.show_toolbar, self.settings.show_status);
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("Файл", |ui| {
                item(ui, can, "Открыть архив…", "Ctrl+O", Cmd::Open, cmds);
                ui.menu_button("Недавние архивы", |ui| {
                    if recent.is_empty() {
                        ui.weak("Список пуст");
                    }
                    for path in &recent {
                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                        if ui
                            .button(name)
                            .on_hover_text(path.display().to_string())
                            .clicked()
                        {
                            cmds.push(Cmd::OpenPath(path.clone()));
                            ui.close();
                        }
                    }
                });
                item(ui, loaded, "Закрыть архив", "Ctrl+W", Cmd::Close, cmds);
                item(
                    ui,
                    loaded,
                    "Сохранить копию архива как…",
                    "",
                    Cmd::SaveCopy,
                    cmds,
                );
                ui.separator();
                item(ui, true, "Выход", "Alt+F4", Cmd::Exit, cmds);
            });
            ui.menu_button("Команды", |ui| {
                item(ui, can, "Добавить файлы в архив…", "Alt+A", Cmd::Add, cmds);
                item(
                    ui,
                    editable,
                    "Добавить папку в архив…",
                    "",
                    Cmd::AddFolder,
                    cmds,
                );
                ui.separator();
                item(
                    ui,
                    can,
                    "Извлечь в указанную папку…",
                    "Alt+E",
                    Cmd::Extract,
                    cmds,
                );
                item(ui, loaded, "Проверить архив", "Alt+T", Cmd::Test, cmds);
                item(ui, loaded, "Просмотреть файл", "Alt+V", Cmd::View, cmds);
                item(
                    ui,
                    editable && selected,
                    "Удалить файлы",
                    "Del",
                    Cmd::Delete,
                    cmds,
                );
                item(
                    ui,
                    editable && selected,
                    "Переименовать",
                    "F2",
                    Cmd::Rename,
                    cmds,
                );
                ui.separator();
                item(ui, can, "Найти…", "Ctrl+F", Cmd::Find, cmds);
                item(ui, can, "Мастер…", "Alt+W", Cmd::Wizard, cmds);
                item(ui, loaded, "Информация об архиве", "Alt+I", Cmd::Info, cmds);
                item(
                    ui,
                    loaded,
                    "Комментарий к архиву…",
                    "Alt+M",
                    Cmd::Comment,
                    cmds,
                );
                ui.separator();
                item(ui, can, "Выделить всё", "Ctrl+A", Cmd::SelectAll, cmds);
                item(ui, can, "Инвертировать выделение", "", Cmd::Invert, cmds);
                item(ui, selected, "Копировать путь", "", Cmd::CopyPath, cmds);
            });
            ui.menu_button("Операции", |ui| {
                item(ui, can, "Обновить список", "F5", Cmd::Refresh, cmds);
                item(ui, can, "На уровень выше", "Backspace", Cmd::Up, cmds);
                item(ui, can, "Список дисков", "", Cmd::Computer, cmds);
                ui.separator();
                item(
                    ui,
                    can && !loaded,
                    "Добавить выбранное в ZIP",
                    "",
                    Cmd::QuickZip,
                    cmds,
                );
                item(
                    ui,
                    can && !loaded && selected,
                    "Открыть как архив",
                    "",
                    Cmd::OpenAsArchive,
                    cmds,
                );
            });
            ui.menu_button("Избранное", |ui| {
                item(ui, can, "Добавить в избранное", "", Cmd::AddFavorite, cmds);
                item(
                    ui,
                    !favorites.is_empty(),
                    "Очистить избранное",
                    "",
                    Cmd::ClearFavorites,
                    cmds,
                );
                ui.separator();
                if favorites.is_empty() {
                    ui.weak("Список пуст");
                }
                for path in &favorites {
                    let name = path.file_name().map_or_else(
                        || path.display().to_string(),
                        |n| n.to_string_lossy().into_owned(),
                    );
                    if ui
                        .add_enabled(can, Button::new(name))
                        .on_hover_text(path.display().to_string())
                        .clicked()
                    {
                        cmds.push(Cmd::OpenPath(path.clone()));
                        ui.close();
                    }
                }
            });
            ui.menu_button("Параметры", |ui| {
                item(ui, can, "Настройки…", "", Cmd::Settings, cmds);
                ui.separator();
                let mut value = toolbar;
                if ui.checkbox(&mut value, "Панель инструментов").clicked() {
                    cmds.push(Cmd::ToggleToolbar);
                }
                let mut value = status;
                if ui.checkbox(&mut value, "Строка состояния").clicked() {
                    cmds.push(Cmd::ToggleStatus);
                }
            });
            ui.menu_button("Справка", |ui| {
                item(ui, can, "О программе", "", Cmd::About, cmds);
            });
        });
    }

    fn toolbar(&mut self, ui: &mut Ui, can: bool, cmds: &mut Vec<Cmd>) {
        let loaded = can && self.open.is_some();
        let selected = can && !self.selected.is_empty();
        let archive_selected = can
            && match self.mode() {
                Mode::Archive => true,
                Mode::Browse => self.selected.len() == 1,
            };
        let blue = Color32::from_rgb(0, 120, 215);
        let green = Color32::from_rgb(40, 150, 70);
        let red = Color32::from_rgb(200, 50, 50);
        let buttons: [(&str, &str, bool, Color32, Cmd, &str); 8] = [
            (
                "\u{E710}",
                "Добавить",
                can,
                green,
                Cmd::Add,
                "Добавить файлы в архив (Alt+A)",
            ),
            (
                "\u{E896}",
                "Извлечь",
                archive_selected,
                blue,
                Cmd::Extract,
                "Извлечь в указанную папку (Alt+E)",
            ),
            (
                "\u{E73E}",
                "Тест",
                loaded,
                green,
                Cmd::Test,
                "Проверить архив (Alt+T)",
            ),
            (
                "\u{E890}",
                "Просмотр",
                loaded && self.selected.len() == 1,
                blue,
                Cmd::View,
                "Просмотреть файл (Alt+V)",
            ),
            (
                "\u{E74D}",
                "Удалить",
                self.editable() && selected,
                red,
                Cmd::Delete,
                "Удалить файлы из архива (Del)",
            ),
            (
                "\u{E721}",
                "Найти",
                can,
                blue,
                Cmd::Find,
                "Найти файлы (Ctrl+F)",
            ),
            (
                "\u{E713}",
                "Мастер",
                can,
                blue,
                Cmd::Wizard,
                "Мастер (Alt+W)",
            ),
            (
                "\u{E946}",
                "Инфо",
                loaded,
                blue,
                Cmd::Info,
                "Информация об архиве (Alt+I)",
            ),
        ];
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for (glyph, label, enabled, color, cmd, hint) in buttons {
                if tool_button(ui, glyph, label, enabled, color)
                    .on_hover_text(hint)
                    .clicked()
                {
                    cmds.push(cmd);
                }
            }
        });
    }

    fn address_bar(&mut self, ui: &mut Ui, can: bool, cmds: &mut Vec<Cmd>) {
        ui.horizontal(|ui| {
            let up_label = if theme::icons_available() {
                "\u{E74A}"
            } else {
                "↑"
            };
            let up = Button::new(RichText::new(up_label).font(if theme::icons_available() {
                theme::icon_font(14.0)
            } else {
                egui::FontId::proportional(14.0)
            }))
            .min_size(vec2(32.0, 24.0));
            if ui
                .add_enabled(can, up)
                .on_hover_text("На уровень выше (Backspace)")
                .clicked()
            {
                cmds.push(Cmd::Up);
            }
            match self.mode() {
                Mode::Archive => {
                    let text = self.open.as_ref().map_or_else(String::new, |open| {
                        let mut text = open.path.display().to_string();
                        if !self.folder.is_empty() {
                            text.push('\\');
                            text.push_str(&self.folder.replace('/', "\\"));
                        }
                        text
                    });
                    let width = (ui.available_width() - if self.show_find { 230.0 } else { 0.0 })
                        .max(120.0);
                    ui.add_sized(
                        [width, 22.0],
                        egui::TextEdit::singleline(&mut text.as_str()),
                    );
                }
                Mode::Browse => {
                    let width = (ui.available_width() - if self.show_find { 230.0 } else { 0.0 })
                        .max(120.0);
                    let response = ui.add_enabled(
                        can,
                        egui::TextEdit::singleline(&mut self.path_edit).desired_width(width),
                    );
                    if response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        let target = PathBuf::from(self.path_edit.trim());
                        if target.is_dir() {
                            self.go_dir(target);
                        } else if target.is_file() {
                            cmds.push(Cmd::OpenPath(target));
                        } else {
                            self.path_edit = self.dir.display().to_string();
                        }
                    }
                }
            }
            if self.show_find {
                let before = self.search.clone();
                let response = ui.add(
                    egui::TextEdit::singleline(&mut self.search)
                        .hint_text("Найти…")
                        .desired_width(170.0),
                );
                if self.focus_find {
                    response.request_focus();
                    self.focus_find = false;
                }
                if before != self.search {
                    self.selected.clear();
                    self.view_dirty = true;
                }
                if ui
                    .small_button("✕")
                    .on_hover_text("Закрыть поиск")
                    .clicked()
                    || (response.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)))
                {
                    self.show_find = false;
                    self.search.clear();
                    self.view_dirty = true;
                }
            }
        });
    }

    fn status_bar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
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
            } else {
                ui.label(self.status_text());
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(open) = &self.open {
                    ui.label(format!(
                        "{} · {}",
                        open.inventory.engine,
                        ratio_text(open.inventory.total, open.inventory.packed)
                    ));
                }
            });
        });
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll(ctx);
        self.poll_disk_listing();
        #[cfg(windows)]
        self.drive_drag(ctx);
        if let Some(rect) = ctx.input(|input| input.viewport().inner_rect) {
            self.settings.size = [
                rect.width() * ctx.zoom_factor(),
                rect.height() * ctx.zoom_factor(),
            ];
        }
        if self.active.is_none() && matches!(self.dialog, Dialog::None) {
            self.handle_drop(ctx);
        }
        let can = self.active.is_none() && matches!(self.dialog, Dialog::None);
        let mut cmds = Vec::new();
        if can {
            self.shortcuts(ctx, &mut cmds);
            self.drop_overlay(ctx);
        }
        if self.view_dirty {
            self.rebuild_view(ctx);
        }

        egui::TopBottomPanel::top("menu").show(ctx, |ui| {
            self.menu_bar(ui, can, &mut cmds);
        });
        if self.settings.show_toolbar {
            egui::TopBottomPanel::top("toolbar").show(ctx, |ui| {
                ui.add_space(2.0);
                self.toolbar(ui, can, &mut cmds);
                ui.add_space(2.0);
            });
        }
        egui::TopBottomPanel::top("address").show(ctx, |ui| {
            ui.add_space(3.0);
            self.address_bar(ui, can, &mut cmds);
            ui.add_space(3.0);
        });
        if self.settings.show_status {
            egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
                ui.add_space(1.0);
                self.status_bar(ui);
                ui.add_space(1.0);
            });
        }
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .inner_margin(egui::Margin::same(4))
                    .fill(ctx.style().visuals.panel_fill),
            )
            .show(ctx, |ui| {
                ui.add_enabled_ui(can, |ui| {
                    self.list(ui, ctx, &mut cmds);
                });
            });
        for cmd in cmds {
            self.run_cmd(ctx, cmd);
        }
        if self.view_dirty {
            ctx.request_repaint();
        }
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

fn item(ui: &mut Ui, enabled: bool, text: &str, shortcut: &str, cmd: Cmd, cmds: &mut Vec<Cmd>) {
    let mut button = Button::new(text);
    if !shortcut.is_empty() {
        button = button.shortcut_text(shortcut);
    }
    if ui.add_enabled(enabled, button).clicked() {
        cmds.push(cmd);
        ui.close();
    }
}

/// Кнопка панели инструментов: значок над подписью, как в WinRAR.
fn tool_button(
    ui: &mut Ui,
    glyph: &str,
    label: &str,
    enabled: bool,
    color: Color32,
) -> egui::Response {
    let size = vec2(64.0, 52.0);
    let (rect, response) = ui.allocate_exact_size(
        size,
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        if enabled && (response.hovered() || response.is_pointer_button_down_on()) {
            let visuals = if response.is_pointer_button_down_on() {
                ui.visuals().widgets.active
            } else {
                ui.visuals().widgets.hovered
            };
            painter.rect_filled(rect, 2.0, visuals.bg_fill);
            painter.rect_stroke(rect, 2.0, visuals.bg_stroke, egui::StrokeKind::Inside);
        }
        let text_color = if enabled {
            ui.visuals().text_color()
        } else {
            ui.visuals().weak_text_color()
        };
        let icon_color = if enabled {
            color
        } else {
            ui.visuals().weak_text_color()
        };
        if theme::icons_available() {
            painter.text(
                rect.center_top() + vec2(0.0, 19.0),
                Align2::CENTER_CENTER,
                glyph,
                theme::icon_font(22.0),
                icon_color,
            );
            painter.text(
                rect.center_bottom() - vec2(0.0, 9.0),
                Align2::CENTER_CENTER,
                label,
                egui::FontId::proportional(12.0),
                text_color,
            );
        } else {
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                label,
                egui::FontId::proportional(13.0),
                text_color,
            );
        }
    }
    response
}

fn home_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .filter(|path| path.is_dir())
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_default()
}

/// Открывает файл или папку программой по умолчанию.
fn launch_system(path: &Path) {
    #[cfg(windows)]
    let _ = std::process::Command::new("explorer.exe").arg(path).spawn();
    #[cfg(not(windows))]
    let _ = std::process::Command::new("xdg-open").arg(path).spawn();
}

fn is_dangerous(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| {
            matches!(
                value.to_ascii_lowercase().as_str(),
                "exe"
                    | "com"
                    | "bat"
                    | "cmd"
                    | "scr"
                    | "msi"
                    | "ps1"
                    | "vbs"
                    | "vbe"
                    | "js"
                    | "jse"
                    | "wsf"
                    | "lnk"
                    | "hta"
                    | "jar"
                    | "reg"
                    | "cpl"
                    | "pif"
                    | "sh"
            )
        })
}

fn primary(text: &str) -> Button<'_> {
    Button::new(RichText::new(text).color(Color32::WHITE)).fill(Color32::from_rgb(0, 120, 215))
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

fn ratio_text(size: u64, packed: u64) -> String {
    if size == 0 {
        return "—".to_owned();
    }
    format!("сжатие {:.0}%", 100.0 * (1.0 - packed as f64 / size as f64))
}
