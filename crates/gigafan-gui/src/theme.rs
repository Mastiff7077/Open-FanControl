//! User-selected theme (Material 3 inspired, dark only): accent colour,
//! high-contrast ("Barrierefrei") mode. Persisted in /etc/gigafan/theme.conf.

use std::fs;

const THEME_FILE: &str = "/etc/gigafan/theme.conf";

/// Accent presets (Material 3 tonal palette style).
pub const ACCENTS: [(&str, (u8, u8, u8)); 6] = [
    ("Blau", (125, 211, 252)),
    ("Violett", (187, 154, 247)),
    ("Grün", (158, 206, 106)),
    ("Orange", (224, 175, 104)),
    ("Pink", (247, 143, 179)),
    ("Rot", (242, 84, 91)),
];

#[derive(Clone, Debug)]
pub struct Theme {
    /// kept for config compatibility; the GUI is dark-only for now
    pub dark: bool,
    /// index into ACCENTS
    pub accent: usize,
    /// high contrast / accessibility mode: bigger text, strong borders
    pub a11y: bool,
    /// size of the chart axis units and point labels (default 14)
    pub label_size: f32,
}

impl Default for Theme {
    fn default() -> Self {
        Theme { dark: true, accent: 0, a11y: false, label_size: 14.0 }
    }
}

impl Theme {
    pub fn load() -> Theme {
        let mut t = Theme::default();
        if let Ok(text) = fs::read_to_string(THEME_FILE) {
            for line in text.lines() {
                let line = line.split('#').next().unwrap_or("").trim();
                let Some((k, v)) = line.split_once('=') else { continue };
                match k.trim() {
                    "dark" => t.dark = matches!(v.trim(), "1" | "true" | "yes" | "on"),
                    "a11y" => t.a11y = matches!(v.trim(), "1" | "true" | "yes" | "on"),
                    "accent" => t.accent = v.trim().parse().unwrap_or(0).min(ACCENTS.len() - 1),
                    "label_size" => t.label_size = v.trim().parse::<f32>().unwrap_or(14.0).clamp(8.0, 32.0),
                    _ => {}
                }
            }
        }
        // dark only for now
        t.dark = true;
        t
    }

    pub fn save(&self) {
        let _ = fs::write(
            THEME_FILE,
            format!(
                "dark = 1\naccent = {}\na11y = {}\nlabel_size = {:.0}\n",
                self.accent,
                if self.a11y { 1 } else { 0 },
                self.label_size
            ),
        );
    }

    pub fn accent_rgb(&self) -> (u8, u8, u8) {
        ACCENTS[self.accent.min(ACCENTS.len() - 1)].1
    }

    /// Colour used for the AUTO preset curve — always distinct from the
    /// accent so both curves stay recognisable.
    pub fn auto_curve_rgb(&self) -> (u8, u8, u8) {
        let (ar, ag, ab) = self.accent_rgb();
        let accent_is_greenish = ag > 150 && ag > ar + 20 && ag > ab + 20;
        if accent_is_greenish {
            (250, 204, 80) // yellow as contrast to green
        } else {
            (158, 206, 106) // green
        }
    }

    /// Blend two colours (t = 0 → a, 1 → b).
    fn mix(a: (u8, u8, u8), b: (u8, u8, u8), t: f32) -> egui::Color32 {
        let f = |x: u8, y: u8| ((x as f32) * (1.0 - t) + (y as f32) * t).round() as u8;
        egui::Color32::from_rgb(f(a.0, b.0), f(a.1, b.1), f(a.2, b.2))
    }

    /// Apply this theme to the egui context (Material 3 dark: surface tones,
    /// tonal accent containers, rounded corners, clear type).
    pub fn apply(&self, ctx: &egui::Context) {
        let (ar, ag, ab) = self.accent_rgb();
        let accent = egui::Color32::from_rgb(ar, ag, ab);
        let accent_t = (ar, ag, ab);

        // Material 3 dark surface tones
        let surface = egui::Color32::from_rgb(17, 19, 24);
        let on_surface = egui::Color32::from_rgb(230, 234, 245);
        let surface_container = egui::Color32::from_rgb(27, 30, 38);
        let on_container = egui::Color32::from_rgb(210, 218, 235);
        let outline = egui::Color32::from_rgb(70, 76, 96);

        let mut v = egui::Visuals::dark();

        // Window / panel surfaces
        v.panel_fill = surface;
        v.window_fill = surface_container;
        v.faint_bg_color = egui::Color32::from_rgba_unmultiplied(ar, ag, ab, 24);
        v.extreme_bg_color = egui::Color32::from_rgb(11, 12, 16);

        // Text: non-interactive labels are light on dark
        v.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0, on_surface);
        v.widgets.noninteractive.bg_fill = surface;
        v.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, outline);

        // Inactive widgets: container background, LIGHT text (this is the
        // colour used by unselected tabs/labels — must be readable on dark).
        v.widgets.inactive.bg_fill = surface_container;
        v.widgets.inactive.weak_bg_fill = surface_container;
        v.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, outline);
        v.widgets.inactive.fg_stroke = egui::Stroke::new(1.0, on_container);

        // Hovered: accent mix, light text
        v.widgets.hovered.bg_fill =
            Self::mix((surface_container.r(), surface_container.g(), surface_container.b()), accent_t, 0.18);
        v.widgets.hovered.weak_bg_fill = v.widgets.hovered.bg_fill;
        v.widgets.hovered.bg_stroke = egui::Stroke::new(1.5, accent);
        v.widgets.hovered.fg_stroke = egui::Stroke::new(1.5, on_surface);

        // Active: pressed look with accent, text must contrast with it
        let accent_lum = 0.299 * ar as f32 + 0.587 * ag as f32 + 0.114 * ab as f32;
        let on_accent = if accent_lum > 140.0 {
            egui::Color32::from_rgb(16, 18, 22) // dark text on light accent
        } else {
            egui::Color32::from_rgb(245, 247, 252) // light text on dark accent
        };
        v.widgets.active.bg_fill = Self::mix(accent_t, (0, 0, 0), 0.15);
        v.widgets.active.weak_bg_fill = v.widgets.active.bg_fill;
        v.widgets.active.bg_stroke = egui::Stroke::new(1.5, accent);
        v.widgets.active.fg_stroke = egui::Stroke::new(1.5, on_accent);

        // Selection (selected tab / selectable_label): accent background,
        // text colour = selection.stroke → contrast-aware
        v.selection.bg_fill = accent;
        v.selection.stroke = egui::Stroke::new(1.5, on_accent);

        if self.a11y {
            v.widgets.noninteractive.fg_stroke.width = 2.0;
            v.widgets.noninteractive.bg_stroke.width = 2.0;
            v.widgets.inactive.bg_stroke.width = 2.0;
        }
        ctx.set_visuals(v);

        // Material 3: rounded corners + type scale
        ctx.all_styles_mut(|s| {
            let mut ts = egui::Style::default().text_styles;
            if self.a11y {
                for f in ts.values_mut() {
                    f.size *= 1.25;
                }
            }
            s.text_styles = ts;
            s.spacing.button_padding = egui::vec2(12.0, 6.0);
            s.spacing.item_spacing = egui::vec2(10.0, 8.0);
            s.visuals.window_rounding = egui::Rounding::same(14.0);
            s.visuals.menu_rounding = egui::Rounding::same(10.0);
            s.visuals.widgets.inactive.rounding = egui::Rounding::same(8.0);
            s.visuals.widgets.hovered.rounding = egui::Rounding::same(8.0);
            s.visuals.widgets.active.rounding = egui::Rounding::same(8.0);
        });
    }
}
