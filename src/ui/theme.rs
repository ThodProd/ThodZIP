use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use eframe::egui::{self, Color32, CornerRadius, FontFamily, Shadow, Stroke};

use crate::settings::Theme;

static ICON_FONT: AtomicBool = AtomicBool::new(false);

/// Есть ли в системе шрифт значков Windows (Segoe Fluent Icons / MDL2).
pub fn icons_available() -> bool {
    ICON_FONT.load(Ordering::Relaxed)
}

pub fn icon_font(size: f32) -> egui::FontId {
    egui::FontId::new(size, FontFamily::Name("icons".into()))
}

pub fn configure(ctx: &egui::Context, theme: Theme, zoom: f32) {
    let mut fonts = egui::FontDefinitions::default();
    let mut changed = false;
    if let Some(folder) = std::env::var_os("WINDIR").map(|root| Path::new(&root).join("Fonts")) {
        let read = |names: &[&str]| {
            names
                .iter()
                .find_map(|name| std::fs::read(folder.join(name)).ok())
        };
        if let Some(data) = read(&["SegUIVar.ttf", "segoeui.ttf"]) {
            fonts.font_data.insert(
                "Segoe UI".to_owned(),
                Arc::new(egui::FontData::from_owned(data)),
            );
            fonts
                .families
                .entry(FontFamily::Proportional)
                .or_default()
                .insert(0, "Segoe UI".to_owned());
            changed = true;
        }
        if let Some(data) = read(&["SegoeIcons.ttf", "segmdl2.ttf"]) {
            fonts.font_data.insert(
                "Icons".to_owned(),
                Arc::new(egui::FontData::from_owned(data)),
            );
            fonts
                .families
                .insert(FontFamily::Name("icons".into()), vec!["Icons".to_owned()]);
            ICON_FONT.store(true, Ordering::Relaxed);
            changed = true;
        }
    }
    if changed {
        ctx.set_fonts(fonts);
    }
    ctx.set_zoom_factor(zoom.clamp(0.8, 1.6));
    apply(ctx, theme);
}

pub fn apply(ctx: &egui::Context, theme: Theme) {
    ctx.set_theme(match theme {
        Theme::System => egui::ThemePreference::System,
        Theme::Light => egui::ThemePreference::Light,
        Theme::Dark => egui::ThemePreference::Dark,
    });
    for target in [egui::Theme::Light, egui::Theme::Dark] {
        let dark = target == egui::Theme::Dark;
        ctx.style_mut_of(target, |style| {
            use egui::TextStyle::{Body, Button, Heading, Monospace, Small};
            for (key, size) in [
                (Body, 13.0),
                (Button, 13.0),
                (Heading, 18.0),
                (Small, 11.5),
                (Monospace, 12.5),
            ] {
                if let Some(font) = style.text_styles.get_mut(&key) {
                    font.size = size;
                }
            }
            style.spacing.item_spacing = egui::vec2(6.0, 4.0);
            style.spacing.button_padding = egui::vec2(10.0, 3.0);
            style.spacing.interact_size.y = 22.0;
            style.spacing.menu_margin = egui::Margin::same(2);
            style.spacing.window_margin = egui::Margin::same(10);
            let pick = |light: &str, night: &str| {
                Color32::from_hex(if dark { night } else { light }).expect("цвет")
            };
            let window = pick("#F0F0F0", "#2B2B2B");
            let field = pick("#FFFFFF", "#1E1E1E");
            let button = pick("#E1E1E1", "#3A3A3A");
            let border = pick("#ADADAD", "#5A5A5A");
            let soft = pick("#D9D9D9", "#3F3F3F");
            let text = pick("#1A1A1A", "#E8E8E8");
            let hover = pick("#E5F1FB", "#454545");
            let press = pick("#CCE4F7", "#505050");
            let accent = pick("#0078D7", "#4CA3F0");
            let selected = pick("#CCE8FF", "#1F4C78");

            let visual = &mut style.visuals;
            visual.override_text_color = None;
            visual.panel_fill = window;
            visual.window_fill = window;
            visual.extreme_bg_color = field;
            visual.faint_bg_color = pick("#F5F7FA", "#252525");
            visual.code_bg_color = field;
            visual.window_stroke = Stroke::new(1.0_f32, border);
            visual.window_corner_radius = CornerRadius::same(3);
            visual.menu_corner_radius = CornerRadius::same(2);
            visual.window_shadow = Shadow::NONE;
            visual.popup_shadow = Shadow::NONE;
            visual.selection.bg_fill = selected;
            visual.selection.stroke = Stroke::new(1.0_f32, accent);
            visual.hyperlink_color = accent;
            visual.striped = true;

            let radius = CornerRadius::same(2);
            visual.widgets.noninteractive.bg_fill = window;
            visual.widgets.noninteractive.weak_bg_fill = window;
            visual.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, soft);
            visual.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, text);
            visual.widgets.noninteractive.corner_radius = radius;
            for (widget, fill, stroke_color, fg) in [
                (&mut visual.widgets.inactive, button, border, text),
                (&mut visual.widgets.hovered, hover, accent, text),
                (&mut visual.widgets.active, press, accent, text),
                (&mut visual.widgets.open, press, accent, text),
            ] {
                widget.bg_fill = fill;
                widget.weak_bg_fill = fill;
                widget.bg_stroke = Stroke::new(1.0_f32, stroke_color);
                widget.fg_stroke = Stroke::new(1.0_f32, fg);
                widget.corner_radius = radius;
                widget.expansion = 0.0;
            }
        });
    }
}
