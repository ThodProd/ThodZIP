use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};

use eframe::egui::{self, Align, Color32, Pos2, Rect, Sense, Shape, Stroke, Ui, vec2};
use egui_extras::{Column, TableBuilder};

use super::{App, Cmd, Mode};
use crate::archive::Entry;

#[derive(Default)]
pub(super) struct Sort {
    pub column: usize,
    pub descending: bool,
}

/// Одна строка списка: элемент архива или файл на диске.
#[derive(Clone)]
pub(super) struct ViewRow {
    pub path: String,
    pub name: String,
    pub folder: bool,
    pub up: bool,
    pub size: Option<u64>,
    pub packed: Option<u64>,
    pub modified: String,
}

impl ViewRow {
    fn archive(path: &str, name: &str, entry: Option<&Entry>) -> Self {
        let folder = entry.is_none_or(|entry| entry.folder);
        Self {
            path: path.to_owned(),
            name: name.to_owned(),
            folder,
            up: false,
            size: entry.filter(|_| !folder).map(|entry| entry.size),
            packed: entry.filter(|_| !folder).and_then(|entry| entry.packed),
            modified: entry
                .map(|entry| entry.modified.clone())
                .unwrap_or_default(),
        }
    }

    fn up(path: String) -> Self {
        Self {
            path,
            name: "..".to_owned(),
            folder: true,
            up: true,
            size: None,
            packed: None,
            modified: String::new(),
        }
    }
}

pub(super) struct ArchiveFolders(HashMap<String, BTreeMap<String, Option<usize>>>);

impl ArchiveFolders {
    pub(super) fn new(entries: &[Entry]) -> Self {
        let mut folders = HashMap::<String, BTreeMap<String, Option<usize>>>::new();
        for (index, entry) in entries.iter().enumerate() {
            let (mut parent, name) = split_name(&entry.name);
            folders
                .entry(parent.to_owned())
                .or_default()
                .insert(name.to_owned(), Some(index));
            while !parent.is_empty() {
                let (ancestor, name) = split_name(parent);
                let children = folders.entry(ancestor.to_owned()).or_default();
                if children.contains_key(name) {
                    break;
                }
                children.insert(name.to_owned(), None);
                parent = ancestor;
            }
        }
        Self(folders)
    }

    pub(super) fn has_matching_child(
        &self,
        folder: &str,
        names: &std::collections::BTreeSet<String>,
    ) -> bool {
        self.0.get(folder).is_some_and(|children| {
            children
                .keys()
                .any(|name| names.contains(&name.to_lowercase()))
        })
    }
}

fn split_name(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

pub(super) enum DiskListing {
    Loading(Receiver<Vec<ViewRow>>),
    Ready(Vec<ViewRow>),
}

const NUM: usize = 9;
const NAME: usize = 0;
const SIZE: usize = 1;
const PACKED: usize = 2;
const KIND: usize = 3;
const DATE: usize = 4;

fn table_cell(ui: &mut Ui, column: usize, add: impl FnOnce(&mut Ui)) {
    let rect = ui.max_rect().shrink2(vec2(8.0, 0.0));
    let layout = if matches!(column, NUM | SIZE | PACKED) {
        egui::Layout::right_to_left(Align::Center)
    } else {
        egui::Layout::left_to_right(Align::Center)
    };
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect).layout(layout), add);
}

impl App {
    /// Пересобирает список строк (папка, поиск, сортировка).
    pub(super) fn rebuild_view(&mut self, ctx: &egui::Context) {
        self.view_dirty = false;
        let mut rows = match self.mode() {
            Mode::Archive => self.archive_rows(),
            Mode::Browse => self.disk_rows(ctx),
        };
        let column = self.sort.column;
        let descending = self.sort.descending;
        if column == NAME && descending {
            rows.sort_by_cached_key(|row| {
                (
                    std::cmp::Reverse(row.up),
                    std::cmp::Reverse(row.folder),
                    std::cmp::Reverse(row.name.to_lowercase()),
                )
            });
        } else if column == NAME {
            rows.sort_by_cached_key(|row| {
                (
                    std::cmp::Reverse(row.up),
                    std::cmp::Reverse(row.folder),
                    row.name.to_lowercase(),
                )
            });
        } else {
            rows.sort_by(|a, b| {
                b.up.cmp(&a.up).then(b.folder.cmp(&a.folder)).then_with(|| {
                    let order = match column {
                        SIZE => a.size.cmp(&b.size),
                        PACKED => a.packed.cmp(&b.packed),
                        KIND => file_type(a).cmp(&file_type(b)),
                        DATE => a.modified.cmp(&b.modified),
                        _ => a.name.cmp(&b.name),
                    };
                    if descending { order.reverse() } else { order }
                })
            });
        }
        self.anchor = self.anchor.filter(|&index| index < rows.len());
        self.view = rows;
    }

    fn archive_rows(&self) -> Vec<ViewRow> {
        let Some(open) = &self.open else {
            return Vec::new();
        };
        let query = self.search.trim().to_lowercase();
        if !query.is_empty() {
            return open
                .inventory
                .entries
                .iter()
                .filter(|entry| entry.name.to_lowercase().contains(&query))
                .map(|entry| ViewRow::archive(&entry.name, &entry.name, Some(entry)))
                .collect();
        }
        let mut rows: Vec<_> = open
            .folders
            .0
            .get(&self.folder)
            .into_iter()
            .flatten()
            .map(|(name, index)| {
                let entry = index.and_then(|index| open.inventory.entries.get(index));
                if let Some(entry) = entry {
                    ViewRow::archive(&entry.name, name, Some(entry))
                } else {
                    let path = if self.folder.is_empty() {
                        name.clone()
                    } else {
                        format!("{}/{name}", self.folder)
                    };
                    ViewRow::archive(&path, name, None)
                }
            })
            .collect();
        if !self.folder.is_empty() {
            let (parent, _) = split_name(&self.folder);
            rows.insert(0, ViewRow::up(parent.to_owned()));
        }
        rows
    }

    pub(super) fn poll_disk_listing(&mut self) {
        if let Some(DiskListing::Loading(receiver)) = &self.disk_listing {
            match receiver.try_recv() {
                Ok(rows) => {
                    self.disk_listing = Some(DiskListing::Ready(rows));
                    self.view_dirty |= self.open.is_none();
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.disk_listing = Some(DiskListing::Ready(
                        parent_row(&self.dir).into_iter().collect(),
                    ));
                    self.view_dirty |= self.open.is_none();
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
    }

    fn disk_rows(&mut self, ctx: &egui::Context) -> Vec<ViewRow> {
        let listing = self.disk_listing.get_or_insert_with(|| {
            let (sender, receiver) = mpsc::channel();
            let dir = self.dir.clone();
            let ctx = ctx.clone();
            let _ = std::thread::Builder::new()
                .name("thodzip-directory".to_owned())
                .spawn(move || {
                    let rows = read_directory(&dir);
                    if sender.send(rows).is_ok() {
                        ctx.request_repaint();
                    }
                });
            DiskListing::Loading(receiver)
        });
        match listing {
            DiskListing::Ready(rows) => {
                let query = self.search.trim().to_lowercase();
                rows.iter()
                    .filter(|row| {
                        row.up || query.is_empty() || row.name.to_lowercase().contains(&query)
                    })
                    .cloned()
                    .collect()
            }
            DiskListing::Loading(_) => parent_row(&self.dir).into_iter().collect(),
        }
    }
}

fn parent_row(dir: &Path) -> Option<ViewRow> {
    (!dir.as_os_str().is_empty()).then(|| {
        let parent = dir
            .parent()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        ViewRow::up(parent)
    })
}

fn read_directory(dir: &Path) -> Vec<ViewRow> {
    let mut rows = Vec::new();
    if dir.as_os_str().is_empty() {
        for letter in b'A'..=b'Z' {
            let root = format!("{}:\\", letter as char);
            if Path::new(&root).exists() {
                rows.push(ViewRow {
                    path: root.clone(),
                    name: root,
                    folder: true,
                    ..ViewRow::up(String::new())
                });
                rows.last_mut().map(|row| row.up = false);
            }
        }
        if rows.is_empty() {
            rows.push(ViewRow {
                path: "/".to_owned(),
                name: "/".to_owned(),
                up: false,
                ..ViewRow::up(String::new())
            });
        }
        return rows;
    }
    rows.extend(parent_row(dir));
    if let Ok(read) = std::fs::read_dir(dir) {
        for item in read.flatten() {
            let name = item.file_name().to_string_lossy().into_owned();
            let Ok(meta) = item.metadata() else { continue };
            if is_hidden(&meta) {
                continue;
            }
            let modified = meta
                .modified()
                .map(|time| {
                    chrono::DateTime::<chrono::Local>::from(time)
                        .format("%d.%m.%Y %H:%M")
                        .to_string()
                })
                .unwrap_or_default();
            rows.push(ViewRow {
                path: item.path().display().to_string(),
                name,
                folder: meta.is_dir(),
                up: false,
                size: meta.is_file().then(|| meta.len()),
                packed: None,
                modified,
            });
        }
    }
    rows
}

impl App {
    pub(super) fn list(&mut self, ui: &mut Ui, ctx: &egui::Context, cmds: &mut Vec<Cmd>) {
        if self.view_dirty {
            self.rebuild_view(ctx);
        }
        ui.style_mut().interaction.selectable_labels = false;
        let archive_mode = self.mode() == Mode::Archive;
        let editable = self.editable();
        let width = ui.available_width();
        let mut columns = vec![NUM, NAME, SIZE];
        if archive_mode && width >= 460.0 {
            columns.push(PACKED);
        }
        if width >= 540.0 {
            columns.push(DATE);
        }
        if width >= 700.0 {
            columns.push(KIND);
        }
        let title = |column: usize| match column {
            NUM => "№",
            NAME => "Имя",
            SIZE => "Размер",
            PACKED => "Сжат",
            KIND => "Тип",
            _ => "Изменён",
        };
        let mut select: Option<(usize, bool, bool)> = None;
        let mut pressed = None;
        let mut enter: Option<usize> = None;
        let mut context: Option<usize> = None;
        let mut sort_click: Option<usize> = None;
        #[cfg(windows)]
        let mut drag = None;
        let scroll = self.scroll_to.take();
        let frame = egui::Frame::new()
            .fill(ui.visuals().extreme_bg_color)
            .stroke(Stroke::new(
                1.0_f32,
                ui.visuals().widgets.noninteractive.bg_stroke.color,
            ));
        frame.show(ui, |ui| {
            let mut table = TableBuilder::new(ui)
                .id_salt("file-list")
                .striped(true)
                .sense(if cfg!(windows) && archive_mode {
                    Sense::click_and_drag()
                } else {
                    Sense::click()
                })
                .animate_scrolling(false)
                .auto_shrink([false, false]);
            for column in &columns {
                table = match *column {
                    NUM => table.column(Column::exact(38.0).clip(true)),
                    NAME => table.column(Column::remainder().clip(true)),
                    SIZE | PACKED => table.column(Column::exact(90.0).clip(true)),
                    KIND => table.column(Column::exact(106.0).clip(true)),
                    _ => table.column(Column::exact(126.0).clip(true)),
                };
            }
            if scroll == Some(0) {
                table = table.vertical_scroll_offset(0.0);
            } else if let Some(index) = scroll {
                table = table.scroll_to_row(index, Some(Align::Center));
            }
            let rows = &self.view;
            let selected = &self.selected;
            let picking = ctx.input(|input| {
                input.pointer.button_pressed(egui::PointerButton::Primary)
                    && !input.modifiers.command
                    && !input.modifiers.shift
            });
            table
                .header(26.0, |mut header| {
                    for column in &columns {
                        header.col(|ui| {
                            let arrow = if *column == self.sort.column {
                                if self.sort.descending { " ▼" } else { " ▲" }
                            } else {
                                ""
                            };
                            if *column != NUM {
                                let response = ui.interact(
                                    ui.max_rect(),
                                    ui.id().with("sort"),
                                    Sense::click(),
                                );
                                if response.hovered() {
                                    ui.painter().rect_filled(
                                        response.rect,
                                        3.0,
                                        ui.visuals().widgets.hovered.weak_bg_fill,
                                    );
                                }
                                if response.clicked() {
                                    sort_click = Some(*column);
                                }
                            }
                            table_cell(ui, *column, |ui| {
                                if *column == NAME {
                                    ui.add_space(22.0);
                                }
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(format!("{}{arrow}", title(*column)))
                                            .strong(),
                                    )
                                    .truncate(),
                                );
                            });
                        });
                    }
                })
                .body(|body| {
                    body.rows(24.0, rows.len(), |mut row| {
                        let index = row.index();
                        let item = &rows[index];
                        row.set_selected(selected.contains(&item.path));
                        for column in &columns {
                            row.col(|ui| {
                                table_cell(ui, *column, |ui| match *column {
                                    NUM => {
                                        if !item.up {
                                            ui.weak(
                                                (index + 1 - usize::from(rows[0].up)).to_string(),
                                            );
                                        }
                                    }
                                    NAME => {
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 6.0;
                                            row_icon(ui, item);
                                            ui.add(egui::Label::new(&item.name).truncate())
                                                .on_hover_text(&item.name);
                                        });
                                    }
                                    SIZE => {
                                        if let Some(size) = item.size {
                                            ui.label(group_digits(size));
                                        }
                                    }
                                    PACKED => {
                                        if let Some(packed) = item.packed {
                                            ui.label(group_digits(packed));
                                        }
                                    }
                                    KIND => {
                                        ui.add(egui::Label::new(file_type(item)).truncate());
                                    }
                                    _ => {
                                        ui.add(egui::Label::new(&item.modified).truncate());
                                    }
                                })
                            });
                        }
                        let response = row.response();
                        if picking
                            && archive_mode
                            && !item.up
                            && !selected.contains(&item.path)
                            && response.is_pointer_button_down_on()
                        {
                            pressed = Some(index);
                        }
                        #[cfg(windows)]
                        if archive_mode
                            && !item.up
                            && response.drag_started_by(egui::PointerButton::Primary)
                        {
                            drag = Some((item.path.clone(), item.folder));
                        }
                        if response.double_clicked() {
                            enter = Some(index);
                        } else if response.clicked() {
                            let (ctrl, shift) =
                                ctx.input(|i| (i.modifiers.command, i.modifiers.shift));
                            select = Some((index, ctrl, shift));
                        }
                        if response.secondary_clicked() {
                            context = Some(index);
                        }
                        response.context_menu(|ui| {
                            row_menu(ui, item, archive_mode, editable, cmds);
                        });
                    });
                });
        });
        #[cfg(windows)]
        if let Some((path, folder)) = drag {
            cmds.push(Cmd::Drag { path, folder });
            return;
        }
        if let Some(column) = sort_click {
            self.sort.descending = column == self.sort.column && !self.sort.descending;
            self.sort.column = column;
            self.anchor = None;
            self.view_dirty = true;
        }
        if let Some(index) = context {
            let path = self.view[index].path.clone();
            if !self.view[index].up && !self.selected.contains(&path) {
                self.selected.clear();
                self.selected.insert(path);
                self.anchor = Some(index);
            }
        }
        if let Some((index, ctrl, shift)) = select {
            self.select_row(index, ctrl, shift);
        } else if let Some(index) = pressed {
            self.select_row(index, false, false);
            ctx.request_repaint();
        }
        if let Some(index) = enter {
            self.open_row(ctx, index);
        }
    }

    pub(super) fn select_row(&mut self, index: usize, ctrl: bool, shift: bool) {
        let Some(row) = self.view.get(index) else {
            return;
        };
        if row.up {
            self.selected.clear();
            self.anchor = Some(index);
            return;
        }
        if shift && let Some(anchor) = self.anchor {
            let (from, to) = (anchor.min(index), anchor.max(index));
            if !ctrl {
                self.selected.clear();
            }
            for row in &self.view[from..=to] {
                if !row.up {
                    self.selected.insert(row.path.clone());
                }
            }
            return;
        }
        let path = row.path.clone();
        if ctrl {
            if !self.selected.remove(&path) {
                self.selected.insert(path);
            }
        } else {
            self.selected.clear();
            self.selected.insert(path);
        }
        self.anchor = Some(index);
    }

    /// Двойной щелчок или Enter по строке.
    pub(super) fn open_row(&mut self, ctx: &egui::Context, index: usize) {
        let Some(row) = self.view.get(index).cloned() else {
            return;
        };
        match self.mode() {
            Mode::Archive => {
                if row.folder {
                    self.folder(row.path);
                } else {
                    self.run_entry(ctx, row.path);
                }
            }
            Mode::Browse => {
                if row.folder {
                    self.go_dir(PathBuf::from(row.path));
                } else {
                    self.open_disk_file(ctx, PathBuf::from(row.path));
                }
            }
        }
    }

    /// Стрелки вверх/вниз.
    pub(super) fn move_selection(&mut self, delta: isize) {
        if self.view.is_empty() {
            return;
        }
        let current = self.anchor.filter(|index| *index < self.view.len()).map_or(
            if delta > 0 {
                -1
            } else {
                self.view.len() as isize
            },
            |i| i as isize,
        );
        let next = (current + delta).clamp(0, self.view.len() as isize - 1) as usize;
        self.select_row(next, false, false);
        self.scroll_to = Some(next);
    }

    pub(super) fn selected_rows(&self) -> Vec<&ViewRow> {
        self.view
            .iter()
            .filter(|row| self.selected.contains(&row.path))
            .collect()
    }

    pub(super) fn status_text(&self) -> String {
        let selected = self.selected_rows();
        let describe = |rows: &[&ViewRow]| {
            let files = rows.iter().filter(|row| !row.folder).count();
            let folders = rows.iter().filter(|row| row.folder && !row.up).count();
            let size: u64 = rows.iter().filter_map(|row| row.size).sum();
            (files, folders, size)
        };
        if !selected.is_empty() {
            let (files, folders, size) = describe(&selected);
            return format!(
                "Выбрано: {} в {} файлах{}",
                group_digits(size),
                files,
                if folders > 0 {
                    format!(" и {folders} папках")
                } else {
                    String::new()
                }
            );
        }
        let all: Vec<&ViewRow> = self.view.iter().collect();
        let (files, folders, size) = describe(&all);
        format!(
            "Всего: {} папок, {} файлов, {} байт",
            folders,
            files,
            group_digits(size)
        )
    }
}

fn row_menu(ui: &mut Ui, item: &ViewRow, archive_mode: bool, editable: bool, cmds: &mut Vec<Cmd>) {
    let mut add = |ui: &mut Ui, label: &str, enabled: bool, cmd: Cmd| {
        if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
            cmds.push(cmd);
            ui.close();
        }
    };
    if item.up {
        add(ui, "На уровень выше", true, Cmd::Up);
        return;
    }
    if archive_mode {
        add(
            ui,
            if item.folder {
                "Открыть папку"
            } else {
                "Открыть"
            },
            true,
            Cmd::OpenSel,
        );
        add(ui, "Просмотреть файл", !item.folder, Cmd::View);
        ui.separator();
        add(ui, "Извлечь в указанную папку…", true, Cmd::Extract);
        add(ui, "Удалить файлы", editable, Cmd::Delete);
        add(ui, "Переименовать", editable, Cmd::Rename);
        ui.separator();
        add(ui, "Копировать путь", true, Cmd::CopyPath);
    } else {
        add(ui, "Открыть", true, Cmd::OpenSel);
        add(ui, "Открыть как архив", !item.folder, Cmd::OpenAsArchive);
        ui.separator();
        add(ui, "Добавить в архив…", true, Cmd::Add);
        add(ui, "Добавить в ZIP", true, Cmd::QuickZip);
        add(ui, "Извлечь в указанную папку…", !item.folder, Cmd::Extract);
        ui.separator();
        add(ui, "Копировать путь", true, Cmd::CopyPath);
    }
}

fn is_hidden(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x6 != 0
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        false
    }
}

pub(super) fn group_digits(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::new();
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push('\u{a0}');
        }
        out.push(ch);
    }
    out
}

fn file_type(row: &ViewRow) -> String {
    if row.up {
        return String::new();
    }
    if row.folder {
        return "Папка с файлами".to_owned();
    }
    match Path::new(&row.name)
        .extension()
        .and_then(|extension| extension.to_str())
    {
        Some(extension) => format!("Файл «{}»", extension.to_uppercase()),
        None => "Файл".to_owned(),
    }
}

pub(super) fn looks_like_archive(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| {
            matches!(
                value.to_ascii_lowercase().as_str(),
                "zip"
                    | "zipx"
                    | "7z"
                    | "rar"
                    | "tar"
                    | "gz"
                    | "tgz"
                    | "xz"
                    | "txz"
                    | "bz2"
                    | "tbz2"
                    | "zst"
                    | "iso"
                    | "cab"
                    | "cpio"
                    | "deb"
                    | "rpm"
                    | "lzh"
                    | "lha"
                    | "lz"
                    | "lz4"
                    | "arj"
                    | "wim"
                    | "jar"
                    | "apk"
                    | "cbz"
                    | "cbr"
                    | "cb7"
                    | "epub"
                    | "xpi"
                    | "z"
                    | "001"
            )
        })
}

/// Небольшой значок строки, нарисованный без картинок: жёлтая папка или лист бумаги.
fn row_icon(ui: &mut Ui, row: &ViewRow) {
    let size = 16.0;
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let p = |x: f32, y: f32| Pos2::new(rect.left() + x * size, rect.top() + y * size);
    let painter = ui.painter();
    if row.up {
        let color = ui.visuals().weak_text_color();
        painter.line(vec![p(0.5, 0.8), p(0.5, 0.2)], Stroke::new(1.5_f32, color));
        painter.line(
            vec![p(0.25, 0.45), p(0.5, 0.2), p(0.75, 0.45)],
            Stroke::new(1.5_f32, color),
        );
    } else if row.folder {
        let edge = Color32::from_rgb(214, 160, 40);
        let body = Color32::from_rgb(255, 213, 102);
        painter.rect_filled(Rect::from_min_max(p(0.06, 0.22), p(0.45, 0.4)), 1.0, edge);
        painter.rect_filled(Rect::from_min_max(p(0.06, 0.32), p(0.94, 0.84)), 1.0, body);
        painter.rect_stroke(
            Rect::from_min_max(p(0.06, 0.32), p(0.94, 0.84)),
            1.0,
            Stroke::new(1.0_f32, edge),
            egui::StrokeKind::Inside,
        );
    } else {
        let line = if ui.visuals().dark_mode {
            Color32::from_gray(170)
        } else {
            Color32::from_gray(120)
        };
        let page = if ui.visuals().dark_mode {
            Color32::from_gray(60)
        } else {
            Color32::WHITE
        };
        painter.add(Shape::convex_polygon(
            vec![
                p(0.2, 0.06),
                p(0.62, 0.06),
                p(0.82, 0.26),
                p(0.82, 0.94),
                p(0.2, 0.94),
            ],
            page,
            Stroke::new(1.0_f32, line),
        ));
        painter.line(
            vec![p(0.62, 0.06), p(0.62, 0.26), p(0.82, 0.26)],
            Stroke::new(1.0_f32, line),
        );
        if let Some(color) = category(&row.name) {
            painter.rect_filled(Rect::from_min_max(p(0.28, 0.5), p(0.74, 0.84)), 1.0, color);
        }
    }
}

fn category(name: &str) -> Option<Color32> {
    let extension = Path::new(name).extension()?.to_str()?.to_ascii_lowercase();
    Some(match extension.as_str() {
        "zip" | "7z" | "rar" | "tar" | "gz" | "xz" | "bz2" | "zst" | "iso" | "cab" => {
            Color32::from_rgb(142, 95, 208)
        }
        "exe" | "msi" | "dll" | "bat" | "cmd" => Color32::from_rgb(40, 120, 200),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "svg" => {
            Color32::from_rgb(70, 160, 90)
        }
        "txt" | "md" | "log" | "ini" | "json" | "xml" | "csv" => Color32::from_rgb(150, 150, 150),
        "doc" | "docx" | "odt" | "pdf" | "rtf" => Color32::from_rgb(60, 110, 200),
        "xls" | "xlsx" | "ods" => Color32::from_rgb(40, 140, 80),
        _ => return None,
    })
}
