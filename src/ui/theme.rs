use std::path::Path;
use std::sync::Arc;

use eframe::egui::{self, Color32, Stroke};

use crate::settings::Theme;

pub fn configure(ctx: &egui::Context, theme: Theme, zoom: f32) {
    let windows_fonts = std::env::var_os("WINDIR").map(|root| Path::new(&root).join("Fonts"));
    if let Some(data) = windows_fonts.and_then(|folder| {
        ["SegUIVar.ttf", "segoeui.ttf"]
            .iter()
            .find_map(|name| std::fs::read(folder.join(name)).ok())
    }) {
        let mut fonts = egui::FontDefinitions::default();
        fonts.font_data.insert(
            "Segoe UI".to_owned(),
            Arc::new(egui::FontData::from_owned(data)),
        );
        fonts
            .families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .insert(0, "Segoe UI".to_owned());
        ctx.set_fonts(fonts);
    }
    ctx.set_zoom_factor(zoom.clamp(0.8, 1.5));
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
                (Body, 14.0),
                (Button, 14.0),
                (Heading, 26.0),
                (Small, 12.0),
                (Monospace, 13.0),
            ] {
                if let Some(font) = style.text_styles.get_mut(&key) {
                    font.size = size;
                }
            }
            style.spacing.item_spacing = egui::vec2(8.0, 8.0);
            style.spacing.button_padding = egui::vec2(12.0, 5.0);
            let visual = &mut style.visuals;
            let color =
                |light, night| Color32::from_hex(if dark { night } else { light }).expect("цвет");
            let main = color("#FFFFFF", "#1C1D20");
            let panel = color("#F7F8FA", "#25262A");
            let line = color("#E8E9ED", "#303136");
            let text = color("#24262B", "#ECEDF0");
            let selected = color("#EAF1FF", "#29384F");
            let accent = color("#3676E8", "#81AAFF");
            visual.panel_fill = main;
            visual.window_fill = main;
            visual.extreme_bg_color = panel;
            visual.faint_bg_color = color("#F7F8FA", "#202125");
            visual.window_stroke = Stroke::new(1.0_f32, line);
            visual.selection.bg_fill = selected;
            visual.selection.stroke = Stroke::new(1.0_f32, accent);
            visual.hyperlink_color = accent;
            visual.override_text_color = Some(text);
            for widget in [
                &mut visual.widgets.inactive,
                &mut visual.widgets.hovered,
                &mut visual.widgets.active,
            ] {
                widget.corner_radius = egui::CornerRadius::same(8);
                widget.bg_stroke = Stroke::new(1.0_f32, line);
            }
            visual.widgets.inactive.bg_fill = panel;
            visual.widgets.inactive.weak_bg_fill = panel;
            visual.widgets.hovered.bg_fill = selected;
            visual.widgets.hovered.weak_bg_fill = selected;
            visual.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, accent);
        });
    }
}
