use std::collections::BTreeMap;
use std::path::Path;

use eframe::egui::{self, Color32, Pos2, Shape, Stroke, Ui, vec2};
use egui_extras::{Column, TableBuilder};

use super::{App, Dialog, Entry, format_size, primary, ratio};

#[derive(Default)]
pub(super) struct Sort {
    column: usize,
    descending: bool,
}

struct Row<'a> {
    path: &'a str,
    short: &'a str,
    folder: bool,
    entry: Option<&'a Entry>,
}

enum Action {
    Select(String, bool),
    Enter(String, bool),
    Copy(String),
    Extract(String),
    Rename(String),
}

impl App {
    pub(super) fn empty(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() * 0.21).min(115.0));
            item_icon(ui, true, 58.0);
            ui.add_space(8.0);
            ui.heading("ThodZIP");
            ui.label("Откройте архив или перетащите его сюда");
            ui.add_space(8.0);
            if ui.add(primary("Выбрать архив")).clicked() {
                self.pick_archive(ctx);
            }
        });
        if !self.settings.recent.is_empty() {
            ui.add_space(28.0);
            ui.vertical_centered(|ui| {
                ui.strong("Недавние архивы");
                for path in self.settings.recent.clone().into_iter().take(5) {
                    if ui
                        .link(path.file_name().unwrap_or_default().to_string_lossy())
                        .on_hover_text(path.display().to_string())
                        .clicked()
                    {
                        self.open_file(ctx, path);
                    }
                }
            });
        }
    }

    pub(super) fn address(&mut self, ui: &mut Ui) {
        let mut go = None;
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!self.folder.is_empty(), egui::Button::new("↑"))
                .on_hover_text("На уровень выше")
                .clicked()
            {
                go = Some(
                    self.folder
                        .rsplit_once('/')
                        .map(|(path, _)| path)
                        .unwrap_or_default()
                        .to_owned(),
                );
            }
            let before = self.search.clone();
            ui.add(
                egui::TextEdit::singleline(&mut self.search)
                    .hint_text("Поиск в архиве")
                    .desired_width(170.0),
            );
            if before != self.search {
                self.selected.clear();
            }
            ui.separator();
            if let Some(open) = &self.open {
                if ui
                    .button(open.path.file_name().unwrap_or_default().to_string_lossy())
                    .on_hover_text(open.path.display().to_string())
                    .clicked()
                {
                    go = Some(String::new());
                }
                let mut base = String::new();
                for segment in self.folder.split('/').filter(|segment| !segment.is_empty()) {
                    if !base.is_empty() {
                        base.push('/');
                    }
                    base.push_str(segment);
                    ui.weak("/");
                    if ui.link(segment).clicked() {
                        go = Some(base.clone());
                    }
                }
            }
        });
        ui.add_space(6.0);
        if let Some(path) = go {
            self.folder(path);
        }
    }

    pub(super) fn file_table(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let Some(open) = &self.open else {
            return;
        };
        let query = self.search.trim().to_lowercase();
        let mut indexed = BTreeMap::new();
        let prefix = if self.folder.is_empty() {
            String::new()
        } else {
            format!("{}/", self.folder)
        };
        for entry in &open.inventory.entries {
            if !query.is_empty() {
                if entry.name.to_lowercase().contains(&query) {
                    indexed.insert(
                        entry.name.as_str(),
                        Row {
                            path: &entry.name,
                            short: &entry.name,
                            folder: entry.folder,
                            entry: Some(entry),
                        },
                    );
                }
                continue;
            }
            let Some(suffix) = entry
                .name
                .strip_prefix(&prefix)
                .filter(|suffix| !suffix.is_empty())
            else {
                continue;
            };
            if let Some((child, _)) = suffix.split_once('/') {
                let path = &entry.name[..prefix.len() + child.len()];
                indexed.entry(path).or_insert(Row {
                    path,
                    short: child,
                    folder: true,
                    entry: None,
                });
            } else {
                indexed.insert(
                    entry.name.as_str(),
                    Row {
                        path: &entry.name,
                        short: suffix,
                        folder: entry.folder,
                        entry: Some(entry),
                    },
                );
            }
        }
        let mut rows: Vec<_> = indexed.into_values().collect();
        rows.sort_by(|a, b| {
            b.folder.cmp(&a.folder).then_with(|| {
                let length = |row: &Row<'_>| row.entry.map(|entry| entry.size);
                let packed = |row: &Row<'_>| row.entry.and_then(|entry| entry.packed);
                let order = match self.sort.column {
                    1 => file_type(a).cmp(&file_type(b)),
                    2 => length(a).cmp(&length(b)),
                    3 => packed(a).cmp(&packed(b)),
                    4 => (packed(a).unwrap_or(0) as f64 / length(a).unwrap_or(1).max(1) as f64)
                        .total_cmp(
                            &(packed(b).unwrap_or(0) as f64 / length(b).unwrap_or(1).max(1) as f64),
                        ),
                    5 => a
                        .entry
                        .map(|entry| &entry.modified)
                        .cmp(&b.entry.map(|entry| &entry.modified)),
                    6 => a
                        .entry
                        .map(|entry| &entry.attributes)
                        .cmp(&b.entry.map(|entry| &entry.attributes)),
                    _ => a.short.to_lowercase().cmp(&b.short.to_lowercase()),
                };
                if self.sort.descending {
                    order.reverse()
                } else {
                    order
                }
            })
        });
        let mut action = None;
        let editable = self.editable();
        let mut sort = None;
        let names = [
            "Имя",
            "Тип",
            "Размер",
            "Сжатый",
            "Экономия",
            "Изменён",
            "Атрибуты",
        ];
        let widths = [180.0, 62.0, 74.0, 72.0, 64.0, 128.0, 66.0];
        egui::ScrollArea::horizontal().show(ui, |ui| {
            let mut table = TableBuilder::new(ui)
                .striped(true)
                .sense(egui::Sense::click())
                .resizable(true)
                .column(Column::remainder().at_least(widths[0]).clip(true));
            for width in &widths[1..] {
                table = table.column(Column::initial(*width).clip(true));
            }
            table
                .header(28.0, |mut header| {
                    for (column, name) in names.into_iter().enumerate() {
                        header.col(|ui| {
                            let arrow = if column == self.sort.column {
                                if self.sort.descending { " ↓" } else { " ↑" }
                            } else {
                                ""
                            };
                            if ui
                                .selectable_label(false, format!("{name}{arrow}"))
                                .clicked()
                            {
                                sort = Some(column);
                            }
                        });
                    }
                })
                .body(|body| {
                    body.rows(29.0, rows.len(), |mut row| {
                        let item = &rows[row.index()];
                        row.set_selected(self.selected.contains(item.path));
                        row.col(|ui| {
                            ui.horizontal(|ui| {
                                item_icon(ui, item.folder, 17.0);
                                ui.add(egui::Label::new(item.short).truncate())
                                    .on_hover_text(item.path);
                            });
                        });
                        row.col(|ui| {
                            ui.label(file_type(item));
                        });
                        let entry = item.entry.filter(|_| !item.folder);
                        row.col(|ui| {
                            ui.label(
                                entry
                                    .map(|value| format_size(value.size))
                                    .unwrap_or_default(),
                            );
                        });
                        row.col(|ui| {
                            ui.label(
                                entry
                                    .and_then(|value| value.packed)
                                    .map(format_size)
                                    .unwrap_or_default(),
                            );
                        });
                        row.col(|ui| {
                            ui.label(
                                entry
                                    .map(|value| ratio(value.size, value.packed))
                                    .unwrap_or_default(),
                            );
                        });
                        row.col(|ui| {
                            ui.label(
                                item.entry
                                    .map(|value| value.modified.as_str())
                                    .unwrap_or_default(),
                            );
                        });
                        row.col(|ui| {
                            if item.entry.is_some_and(|value| value.encrypted) {
                                ui.label("Пароль");
                            } else {
                                ui.label(
                                    item.entry
                                        .map(|value| value.attributes.as_str())
                                        .unwrap_or_default(),
                                );
                            }
                        });
                        let response = row.response();
                        if response.double_clicked() {
                            action = Some(Action::Enter(item.path.to_owned(), item.folder));
                        } else if response.clicked() {
                            action = Some(Action::Select(
                                item.path.to_owned(),
                                ctx.input(|input| input.modifiers.command),
                            ));
                        }
                        response.context_menu(|ui| {
                            if editable && ui.button("Переименовать").clicked() {
                                action = Some(Action::Rename(item.path.to_owned()));
                                ui.close();
                            }
                            if ui
                                .button(if item.folder {
                                    "Открыть папку"
                                } else {
                                    "Просмотреть"
                                })
                                .clicked()
                            {
                                action = Some(Action::Enter(item.path.to_owned(), item.folder));
                                ui.close();
                            }
                            if ui.button("Распаковать").clicked() {
                                action = Some(Action::Extract(item.path.to_owned()));
                                ui.close();
                            }
                            if ui.button("Копировать путь").clicked() {
                                action = Some(Action::Copy(item.path.to_owned()));
                                ui.close();
                            }
                        });
                    });
                });
        });
        if let Some(column) = sort {
            self.sort.descending = column == self.sort.column && !self.sort.descending;
            self.sort.column = column;
        }
        match action {
            Some(Action::Select(path, true)) => {
                if !self.selected.remove(&path) {
                    self.selected.insert(path);
                }
            }
            Some(Action::Select(path, false)) => {
                self.selected.clear();
                self.selected.insert(path);
            }
            Some(Action::Enter(path, true)) => self.folder(path),
            Some(Action::Enter(path, false)) => self.preview(ctx, path),
            Some(Action::Copy(path)) => ctx.copy_text(path),
            Some(Action::Rename(path)) => {
                let name = path.rsplit('/').next().unwrap_or(&path).to_owned();
                self.dialog = Dialog::Rename { from: path, name };
            }
            Some(Action::Extract(path)) => {
                self.selected.clear();
                self.selected.insert(path);
                self.choose_extract();
            }
            None => (),
        }
    }

    pub(super) fn preview_selected(&mut self, ctx: &egui::Context) {
        if self.selected.len() == 1 {
            let path = self.selected.first().cloned().unwrap_or_default();
            self.preview(ctx, path);
        } else {
            self.error("Выберите один файл".to_owned());
        }
    }

    pub(super) fn choose_extract(&mut self) {
        if let Some(destination) = rfd::FileDialog::new()
            .set_title("Папка распаковки")
            .pick_folder()
        {
            self.dialog = Dialog::Extract {
                destination,
                conflict: crate::operations::Conflict::Keep,
            };
        }
    }
}

fn file_type(row: &Row<'_>) -> String {
    if row.folder {
        return "Папка".to_owned();
    }
    Path::new(row.short)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_uppercase())
        .unwrap_or_else(|| "Файл".to_owned())
}

pub(super) fn looks_like_archive(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| {
            matches!(
                value.to_ascii_lowercase().as_str(),
                "zip"
                    | "7z"
                    | "rar"
                    | "tar"
                    | "gz"
                    | "tgz"
                    | "xz"
                    | "bz2"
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
                    | "001"
            )
        })
}

fn item_icon(ui: &mut Ui, folder: bool, size: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), egui::Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let p = |x, y| Pos2::new(rect.left() + x * size, rect.top() + y * size);
    let (fill, line) = if ui.visuals().dark_mode {
        (
            Color32::from_rgb(57, 77, 104),
            Color32::from_rgb(161, 195, 238),
        )
    } else {
        (
            Color32::from_rgb(222, 235, 250),
            Color32::from_rgb(66, 99, 139),
        )
    };
    let pen = Stroke::new((size / 16.0).max(1.0), line);
    if folder {
        ui.painter().add(Shape::convex_polygon(
            vec![
                p(0.10, 0.28),
                p(0.39, 0.28),
                p(0.50, 0.39),
                p(0.90, 0.39),
                p(0.90, 0.82),
                p(0.10, 0.82),
            ],
            fill,
            pen,
        ));
        ui.painter()
            .line_segment([p(0.10, 0.48), p(0.90, 0.48)], pen);
    } else {
        ui.painter().add(Shape::convex_polygon(
            vec![
                p(0.23, 0.13),
                p(0.58, 0.13),
                p(0.77, 0.33),
                p(0.77, 0.86),
                p(0.23, 0.86),
            ],
            fill,
            pen,
        ));
        ui.painter()
            .line([p(0.58, 0.13), p(0.58, 0.33), p(0.77, 0.33)].to_vec(), pen);
    }
}
