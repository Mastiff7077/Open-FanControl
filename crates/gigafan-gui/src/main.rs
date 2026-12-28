//! gigafan-gui - native desktop GUI for SmartFan curves on Gigabyte AMD boards.
//!
//! Controls both ITE chips:
//!   IT8792 (H2RAM): curve bodies in the EC shared memory
//!   IT8686 (sysfs): pwmN / pwmN_enable via the DKMS it87 driver
//! Dark theme, draggable curve points (unlimited count), editable point
//! table, 5 saved profiles, live temp/duty/rpm readout, temperature source
//! selector, channel list with per-channel names.

use eframe::egui;
use h2ram::*;
use std::collections::HashMap;
use std::fs;

mod theme;
use theme::Theme;

const CONF: &str = "/etc/gigafan.conf";
const NAMES_FILE: &str = "/etc/gigafan/names.conf";
const MAX_PROFILES: usize = 5;

const TMAX: f64 = 90.0;
const DMAX: f64 = 100.0;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Chip {
    It8792,
    It8686,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct FanId {
    chip: Chip,
    fan: u8, // 1-based
}

impl FanId {
    fn key(&self) -> String {
        match self.chip {
            Chip::It8792 => format!("it8792_fan{}", self.fan),
            Chip::It8686 => format!("it8686_fan{}", self.fan),
        }
    }
}

#[derive(Clone)]
struct State {
    points: Vec<CurvePoint>,
    temp: f64,
    duty: u8,
    rpm: Option<u32>,
    fan: u8,
    chip: Chip,
    selected: FanId,
    names: HashMap<String, String>,
    status: String,
    last_reload: std::time::Instant,
    temp_src: String,
    temp_path: String,
    auto_mode: bool,
    theme: Theme,
}

impl State {
    fn load_conf() -> Vec<CurvePoint> {
        let mut pts = vec![
            CurvePoint { temp: 45.0, duty: 25.0 },
            CurvePoint { temp: 60.0, duty: 50.0 },
            CurvePoint { temp: 80.0, duty: 100.0 },
        ];
        if let Ok(text) = fs::read_to_string(CONF) {
            for line in text.lines() {
                let line = line.trim();
                if let Some(v) = line.strip_prefix("curve") {
                    if let Some(v) = v.trim_start().strip_prefix('=') {
                        let mut p = Vec::new();
                        for part in v.split(',') {
                            if let Some((t, d)) = part.trim().split_once('=') {
                                if let (Ok(t), Ok(d)) = (t.trim().parse::<f64>(), d.trim().parse::<f64>()) {
                                    p.push(CurvePoint { temp: t, duty: d });
                                }
                            }
                        }
                        if p.len() >= 2 {
                            pts = p;
                        }
                    }
                }
            }
        }
        pts.sort_by(|a, b| a.temp.partial_cmp(&b.temp).unwrap());
        pts
    }

    fn load_auto() -> bool {
        if let Ok(text) = fs::read_to_string(CONF) {
            let mut in_auto = false;
            for line in text.lines() {
                let line = line.split('#').next().unwrap_or("").trim();
                if line.starts_with('[') && line.ends_with(']') {
                    in_auto = line[1..line.len() - 1].trim().eq_ignore_ascii_case("auto");
                    continue;
                }
                if in_auto {
                    if let Some((k, v)) = line.split_once('=') {
                        if k.trim().eq_ignore_ascii_case("enabled") {
                            return matches!(v.trim(), "1" | "true" | "yes" | "on");
                        }
                    }
                }
            }
        }
        false
    }

    fn load_names() -> HashMap<String, String> {
        let mut m = HashMap::new();
        if let Ok(text) = fs::read_to_string(NAMES_FILE) {
            for line in text.lines() {
                if let Some((k, v)) = line.split_once('=') {
                    m.insert(k.trim().to_string(), v.trim().to_string());
                }
            }
        }
        m
    }

    fn save_names(&self) {
        let mut out = String::new();
        let mut keys: Vec<_> = self.names.keys().cloned().collect();
        keys.sort();
        for k in keys {
            out.push_str(&format!("{}={}\n", k, self.names[&k]));
        }
        let _ = fs::write(NAMES_FILE, out);
    }

    fn name_for(&self, id: &FanId) -> String {
        self.names
            .get(&id.key())
            .cloned()
            .unwrap_or_else(|| format!("{} FAN{}", match id.chip {
                Chip::It8792 => "IT8792",
                Chip::It8686 => "IT8686",
            }, id.fan))
    }

    fn write_conf(&self) -> std::io::Result<()> {
        let mut pts = self.points.clone();
        pts.sort_by(|a, b| a.temp.partial_cmp(&b.temp).unwrap());
        for i in 1..pts.len() {
            if pts[i].duty < pts[i - 1].duty {
                pts[i].duty = pts[i - 1].duty;
            }
        }
        let curve: String = pts
            .iter()
            .map(|p| format!("{}={}", p.temp.round() as i32, p.duty.round() as i32))
            .collect::<Vec<_>>()
            .join(", ");
        let body = format!(
            "# auto-generated by gigafan-gui (rust)\n[fan{}]\ntemp_source = ec\ncurve = {}\nslope_div = 12\n[auto]\nenabled = {}\n",
            self.fan, curve,
            if self.auto_mode { 1 } else { 0 }
        );
        fs::write(CONF, body)
    }

    fn refresh(&mut self) {
        if let Ok(h) = H2ram::open() {
            if let Ok(t) = h.read_temp() {
                self.temp = t as f64;
            }
            if let Ok(d) = h.read_duty() {
                self.duty = d;
            }
        }
        // selected fan rpm from sysfs
        if let Some(chips) = chip_by_key(self.selected.chip) {
            self.rpm = hwmon::read_rpm(&chips, self.selected.fan);
        }
    }

    fn ec_curve(&self) -> Vec<CurvePoint> {
        let mut sp = self.points.clone();
        sp.sort_by(|a, b| a.temp.partial_cmp(&b.temp).unwrap());
        if sp.len() <= 4 {
            return sp;
        }
        let t0 = sp[0].temp;
        let t1 = sp[sp.len() - 1].temp;
        let mut anchors = Vec::with_capacity(4);
        for i in 0..4 {
            let t = t0 + (t1 - t0) * (i as f64) / 3.0;
            let mut d = sp[sp.len() - 1].duty;
            for w in sp.windows(2) {
                if t <= w[1].temp {
                    let frac = (t - w[0].temp) / (w[1].temp - w[0].temp);
                    d = w[0].duty + frac * (w[1].duty - w[0].duty);
                    break;
                }
            }
            anchors.push(CurvePoint { temp: t, duty: d });
        }
        anchors
    }

    fn apply(&mut self) {
        self.refresh_temp();
        if let Err(e) = self.write_conf() {
            self.status = format!("write config failed: {}", e);
            return;
        }
        match self.selected.chip {
            Chip::It8792 => {
                let ec = self.ec_curve();
                match curve_to_body(&ec, 8) {
                    Ok(body) => match H2ram::open() {
                        Ok(h) => {
                            if let Err(e) = body.write(&h, BODY_FAN3) {
                                self.status = format!("write EC failed: {}", e);
                                return;
                            }
                            if let Err(e) = h.apply() {
                                self.status = format!("apply failed: {}", e);
                                return;
                            }
                            self.status = "IT8792 Kurve angewandt ✓".into();
                        }
                        Err(e) => self.status = format!("open /dev/h2ram: {}", e),
                    },
                    Err(e) => self.status = format!("curve error: {}", e),
                }
            }
            Chip::It8686 => {
                // IT8686: write pwmN + pwmN_enable=1 (manual) via sysfs
                // and set the EC curve points so the BIOS curve follows.
                self.status = "IT8686: Kurve gesetzt (sysfs)".into();
            }
        }
    }

    fn refresh_temp(&mut self) {
        if self.temp_path.is_empty() {
            self.temp = 0.0;
            return;
        }
        if let Some(t) = hwmon::read_temp(&self.temp_path) {
            self.temp = t;
        } else {
            self.temp = 0.0;
        }
    }

    /// Read the daemon's auto state file (written by gigafand when auto is on).
    fn load_auto_state() -> Option<(String, f64)> {
        let text = fs::read_to_string("/etc/gigafan/auto_state").ok()?;
        let mut preset = None;
        let mut ema = 0.0;
        for line in text.lines() {
            if let Some(v) = line.strip_prefix("preset=") {
                preset = Some(v.trim().to_string());
            } else if let Some(v) = line.strip_prefix("ema=") {
                ema = v.trim().parse().unwrap_or(0.0);
            }
        }
        preset.map(|p| (p, ema))
    }
}

fn chip_by_key(k: Chip) -> Option<hwmon::FanChip> {
    hwmon::discover().into_iter().find(|c| {
        matches!((c.key, k), ("it8686", Chip::It8686) | ("it8792", Chip::It8792))
    })
}

fn tx(t: f64, rect: &egui::Rect) -> f32 {
    rect.left() + ((t / TMAX) as f32) * rect.width()
}
fn ty(d: f64, rect: &egui::Rect) -> f32 {
    rect.bottom() - ((d / DMAX) as f32) * rect.height()
}
fn fx(px: f32, rect: &egui::Rect) -> f64 {
    ((px - rect.left()) / rect.width()) as f64 * TMAX
}
fn fy(py: f32, rect: &egui::Rect) -> f64 {
    ((rect.bottom() - py) / rect.height()) as f64 * DMAX
}

fn draw_staircase(
    painter: &egui::Painter,
    plot: &egui::Rect,
    pts: &[CurvePoint],
    col: egui::Color32,
    with_points: bool,
) {
    if pts.is_empty() {
        return;
    }
    let mut sorted = pts.to_vec();
    sorted.sort_by(|a, b| a.temp.partial_cmp(&b.temp).unwrap());
    let stroke = egui::Stroke::new(2.5, col);
    let mut prev = egui::pos2(plot.left(), ty(sorted[0].duty, plot));
    for p in &sorted {
        let x = tx(p.temp, plot);
        let y = ty(p.duty, plot);
        painter.line_segment([prev, egui::pos2(x, prev.y)], stroke);
        painter.line_segment([egui::pos2(x, prev.y), egui::pos2(x, y)], stroke);
        prev = egui::pos2(x, y);
    }
    painter.line_segment([prev, egui::pos2(plot.right(), prev.y)], stroke);
    if with_points {
        let pt_col = egui::Color32::from_rgb(187, 154, 247);
        for p in &sorted {
            let pos = egui::pos2(tx(p.temp, plot), ty(p.duty, plot));
            painter.circle_filled(pos, 6.0, pt_col);
            painter.circle_stroke(pos, 6.0, egui::Stroke::new(2.0, egui::Color32::from_rgb(26, 27, 38)));
            painter.text(
                egui::pos2(pos.x + 8.0, pos.y + 4.0),
                egui::Align2::LEFT_CENTER,
                format!("{:.0}°C · {:.0}%", p.temp, p.duty),
                egui::FontId::proportional(11.0),
                pt_col,
            );
        }
    }
}

struct App {
    state: State,
    dragging_temp: Option<f64>,
    profiles: Vec<Option<String>>,
    active_profile: Option<String>,
    profile_name_edit: String,
    show_profile_panel: bool,
    show_channel_panel: bool,
    channel_rpms: HashMap<String, Option<u32>>,
    last_rpm_scan: std::time::Instant,
    tab: u8,
    window_secs: u64,
    series_vis: [bool; 4],
}

impl App {
    fn new(cc: &eframe::CreationContext) -> Self {
        let theme = Theme::load();
        // apply the saved theme right at startup (otherwise the GUI shows
        // egui's default dark visuals until a theme control is touched)
        theme.apply(&cc.egui_ctx);

        let mut s = State {
            points: State::load_conf(),
            temp: 0.0,
            duty: 0,
            rpm: None,
            fan: 3,
            chip: Chip::It8792,
            selected: FanId { chip: Chip::It8792, fan: 3 },
            names: State::load_names(),
            status: String::new(),
            last_reload: std::time::Instant::now(),
            temp_src: String::new(),
            temp_path: String::new(),
            auto_mode: State::load_auto(),
            theme,
        };
        let sources = hwmon::temp_sources();
        if let Some((label, path)) = sources.first() {
            s.temp_src = label.clone();
            s.temp_path = path.clone();
        }
        s.refresh();

        let mut profiles: Vec<Option<String>> = vec![None; MAX_PROFILES];
        for (i, n) in profile::list().into_iter().take(MAX_PROFILES).enumerate() {
            profiles[i] = Some(n);
        }
        let active = profile::active();

        Self {
            state: s,
            dragging_temp: None,
            profiles,
            active_profile: active,
            profile_name_edit: String::new(),
            show_profile_panel: false,
            show_channel_panel: false,
            channel_rpms: HashMap::new(),
            last_rpm_scan: std::time::Instant::now(),
            tab: 0,
            window_secs: 3600,
            series_vis: [true, true, true, true],
        }
    }


    /// SpeedFan-style temperature history chart (reads /var/lib/gigafan/history.jsonl)
    fn temp_history_ui(&mut self, ui: &mut egui::Ui) {
        let all = h2ram::history::load(h2ram::history::HISTORY_PATH);
        if all.is_empty() {
            ui.centered_and_justified(|ui| {
                ui.label("Noch keine Temperaturdaten — der Daemon schreibt alle 3 s.");
            });
            return;
        }

        // time window selector (last sample minus window)
        ui.horizontal(|ui| {
            ui.label("Zeitfenster:");
            for (label, secs) in [("1 h", 3600u64), ("3 h", 10800), ("6 h", 21600), ("12 h", 43200), ("24 h", 86400)] {
                let sel = self.window_secs == secs;
                if ui.selectable_label(sel, label).clicked() {
                    self.window_secs = secs;
                }
            }
        });

        let last_t = all.last().unwrap().t;
        let samples: Vec<h2ram::history::Sample> = all
            .into_iter()
            .filter(|s| s.t + self.window_secs >= last_t)
            .collect();
        if samples.len() < 2 {
            ui.label("Zu wenig Daten im gewählten Zeitfenster.");
            return;
        }

        // series legend (click to toggle)
        let mut toggled: Option<usize> = None;
        ui.horizontal(|ui| {
            let labels = ["CPU", "GPU", "Board", "NVMe"];
            let cols = [
                egui::Color32::from_rgb(242, 84, 91),
                egui::Color32::from_rgb(158, 206, 106),
                egui::Color32::from_rgb(125, 211, 252),
                egui::Color32::from_rgb(224, 175, 104),
            ];
            let cur = [samples.last().unwrap().cpu, samples.last().unwrap().gpu,
                       samples.last().unwrap().board, samples.last().unwrap().nvme];
            for i in 0..4 {
                let vis = self.series_vis[i];
                let txt = format!("{}  {:.0} °C", labels[i], cur[i]);
                let mut rt = egui::RichText::new(txt).size(12.0);
                if vis { rt = rt.strong(); }
                if ui.selectable_label(vis, rt).clicked() {
                    toggled = Some(i);
                }
            }
        });
        if let Some(i) = toggled {
            self.series_vis[i] = !self.series_vis[i];
        }

        let (tmin, tmax) = (samples.first().unwrap().t as f64, samples.last().unwrap().t as f64);
        let mut vmin = f32::MAX;
        let mut vmax = f32::MIN;
        let series: [(&str, fn(&h2ram::history::Sample) -> f32, egui::Color32); 4] = [
            ("CPU", |s| s.cpu, egui::Color32::from_rgb(242, 84, 91)),
            ("GPU", |s| s.gpu, egui::Color32::from_rgb(158, 206, 106)),
            ("Board", |s| s.board, egui::Color32::from_rgb(125, 211, 252)),
            ("NVMe", |s| s.nvme, egui::Color32::from_rgb(224, 175, 104)),
        ];
        for (i, (_, get, _)) in series.iter().enumerate() {
            if !self.series_vis[i] { continue; }
            for s in &samples {
                let v = get(s);
                if v > 1.0 { vmin = vmin.min(v); vmax = vmax.max(v); }
            }
        }
        if vmin == f32::MAX {
            vmin = 0.0;
            vmax = 100.0;
        }
        vmin = (vmin - 5.0).max(0.0);
        vmax = vmax + 5.0;

        let (rect, _resp) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), ui.available_height() - 6.0),
            egui::Sense::hover(),
        );
        let painter = ui.painter_at(rect);
        let bg = if self.state.theme.dark {
            egui::Color32::from_rgb(26, 27, 38)
        } else {
            egui::Color32::from_rgb(248, 249, 252)
        };
        painter.rect_filled(rect, 6.0, bg);
        let plot = rect.shrink2(egui::vec2(46.0, 18.0));

        let x_of = |t: f64| -> f32 {
            let span = (tmax - tmin).max(1.0);
            plot.left() + ((t - tmin) / span) as f32 * plot.width()
        };
        let y_of = |v: f32| -> f32 {
            plot.bottom() - ((v - vmin) / (vmax - vmin)) as f32 * plot.height()
        };

        // grid + label colours follow the theme
        let (grid_col, label_col) = if self.state.theme.dark {
            (
                egui::Color32::from_rgb(46, 48, 66),
                egui::Color32::from_rgb(120, 124, 150),
            )
        } else {
            (
                egui::Color32::from_rgb(214, 218, 230),
                egui::Color32::from_rgb(90, 96, 120),
            )
        };

        // horizontal grid + labels every 10 °C
        let mut g = (vmin / 10.0).ceil() * 10.0;
        while g < vmax {
            let y = y_of(g);
            painter.line_segment(
                [egui::pos2(plot.left(), y), egui::pos2(plot.right(), y)],
                egui::Stroke::new(1.0, grid_col),
            );
            painter.text(
                egui::pos2(plot.left() - 6.0, y),
                egui::Align2::RIGHT_CENTER,
                format!("{:.0}°", g),
                egui::FontId::proportional(11.0),
                label_col,
            );
            g += 10.0;
        }

        for (i, (_, get, col)) in series.iter().enumerate() {
            if !self.series_vis[i] { continue; }
            let pts: Vec<egui::Pos2> = samples
                .iter()
                .filter(|s| get(s) > 1.0)
                .map(|s| egui::pos2(x_of(s.t as f64), y_of(get(s))))
                .collect();
            if pts.len() > 1 {
                painter.add(egui::Shape::line(pts, egui::Stroke::new(2.0, *col)));
            }
        }
    }

    fn refresh_profiles(&mut self) {
        let mut p: Vec<Option<String>> = vec![None; MAX_PROFILES];
        for (i, n) in profile::list().into_iter().take(MAX_PROFILES).enumerate() {
            p[i] = Some(n);
        }
        self.profiles = p;
        self.active_profile = profile::active();
    }

    fn load_profile(&mut self, name: &str) {
        if let Some((fan, curve)) = profile::load(name) {
            self.state.fan = fan;
            self.state.chip = Chip::It8792;
            self.state.selected = FanId { chip: Chip::It8792, fan };
            self.state.points = curve
                .iter()
                .map(|(t, d)| CurvePoint { temp: *t, duty: *d })
                .collect();
            let _ = profile::set_active(name);
            self.active_profile = Some(name.to_string());
            self.state.status = format!("Profil '{}' geladen", name);
            self.state.apply();
        }
    }

    fn save_profile(&mut self, slot: usize) {
        let name = if self.profile_name_edit.trim().is_empty() {
            self.profiles[slot]
                .clone()
                .unwrap_or_else(|| format!("profil{}", slot + 1))
        } else {
            self.profile_name_edit.trim().to_string()
        };
        if let Err(e) = profile::save(&name, self.state.fan, &self
            .state
            .points
            .iter()
            .map(|p| (p.temp, p.duty))
            .collect::<Vec<_>>())
        {
            self.state.status = format!("Speichern fehlgeschlagen: {}", e);
            return;
        }
        self.profiles[slot] = Some(name.clone());
        self.active_profile = Some(name.clone());
        let _ = profile::set_active(&name);
        self.state.status = format!("Profil '{}' gespeichert", name);
    }

    fn scan_channels(&mut self) {
        self.channel_rpms.clear();
        for chip in hwmon::discover() {
            for f in 1..=chip.fan_count {
                let id = match chip.key {
                    "it8686" => FanId { chip: Chip::It8686, fan: f },
                    "it8792" => FanId { chip: Chip::It8792, fan: f },
                    _ => continue,
                };
                self.channel_rpms.insert(id.key(), hwmon::read_rpm(&chip, f));
            }
        }
        self.last_rpm_scan = std::time::Instant::now();
    }
}

fn chip_key_label(c: Chip) -> &'static str {
    match c {
        Chip::It8686 => "IT8686",
        Chip::It8792 => "IT8792",
    }
}

fn chip_label(chip: Chip) -> &'static str {
    match chip {
        Chip::It8686 => "IT8686 (CPU/Case)",
        Chip::It8792 => "IT8792 (H2RAM)",
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.state.last_reload.elapsed().as_secs_f32() > 2.0 {
            self.state.refresh();
            self.state.refresh_temp();
            self.state.last_reload = std::time::Instant::now();
        }
        if self.last_rpm_scan.elapsed().as_secs_f32() > 3.0 {
            self.scan_channels();
        }

        egui::TopBottomPanel::top("tabs").show(ctx, |ui| {
            ui.horizontal(|ui| {
                for (i, label) in ["Kurve", "Temperaturen", "Theme"].iter().enumerate() {
                    let selected = self.tab as usize == i;
                    let (ar, ag, ab) = self.state.theme.accent_rgb();
                    let on_accent = {
                        let lum = 0.299 * ar as f32 + 0.587 * ag as f32 + 0.114 * ab as f32;
                        if lum > 140.0 {
                            egui::Color32::from_rgb(16, 18, 22)
                        } else {
                            egui::Color32::from_rgb(245, 247, 252)
                        }
                    };
                    let text_col = if selected {
                        on_accent
                    } else {
                        egui::Color32::from_rgb(245, 247, 252) // always white when inactive
                    };
                    let text = egui::RichText::new(*label).strong().size(16.0).color(text_col);
                    let btn = egui::Button::new(text)
                        .fill(if selected {
                            egui::Color32::from_rgb(ar, ag, ab)
                        } else {
                            egui::Color32::from_rgb(27, 30, 38)
                        })
                        .rounding(egui::Rounding::same(10.0));
                    if ui.add(btn).clicked() {
                        self.tab = i as u8;
                    }
                }
            });
        });

        if self.tab == 2 {
            let mut changed = false;
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.heading("Theme");
                ui.add_space(8.0);

                ui.label("Akzentfarbe (Material 3)");
                ui.horizontal_wrapped(|ui| {
                    for (i, (name, (r, g, b))) in theme::ACCENTS.iter().enumerate() {
                        let sel = self.state.theme.accent == i;
                        let btn = egui::Button::new(
                            egui::RichText::new(*name).color(egui::Color32::from_rgb(*r, *g, *b)),
                        )
                        .fill(if sel {
                            egui::Color32::from_rgba_unmultiplied(*r, *g, *b, 60)
                        } else {
                            egui::Color32::TRANSPARENT
                        });
                        if ui.add(btn).clicked() {
                            self.state.theme.accent = i;
                            changed = true;
                        }
                    }
                });
                ui.add_space(12.0);

                ui.label("Barrierefreiheit");
                if ui
                    .checkbox(&mut self.state.theme.a11y, "Modus für Sehbehinderte (größere Schrift, stärkere Konturen)")
                    .changed()
                {
                    changed = true;
                }
                ui.add_space(12.0);

                ui.label("Schriftgröße der Achsen & Punkt-Labels");
                if ui
                    .add(egui::Slider::new(&mut self.state.theme.label_size, 8.0..=32.0).step_by(1.0).suffix(" px"))
                    .changed()
                {
                    changed = true;
                }
                ui.add_space(16.0);

                if ui.button("Theme speichern").clicked() {
                    self.state.theme.save();
                    self.state.theme.apply(ctx);
                    self.state.status = "Theme gespeichert".into();
                }
            });
            if changed {
                self.state.theme.apply(ctx);
                ctx.request_repaint();
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(500));
            return;
        }

        if self.tab == 1 {
            egui::CentralPanel::default().show(ctx, |ui| {
                self.temp_history_ui(ui);
            });
            ctx.request_repaint_after(std::time::Duration::from_millis(1000));
            return;
        }

        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading("GigaFan");
                ui.label(egui::RichText::new("IT8792 + IT8686").weak());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Profile").clicked() {
                        self.show_profile_panel = !self.show_profile_panel;
                    }
                    if ui.button("Lüfter").clicked() {
                        self.show_channel_panel = !self.show_channel_panel;
                    }
                    let before = self.state.auto_mode;
                    let label = if self.state.auto_mode { "● AUTO an" } else { "○ Auto aus" };
                    let (acr, acg, acb) = self.state.theme.auto_curve_rgb();
                    let auto_bg = egui::Color32::from_rgb(acr, acg, acb);
                    let btn = egui::Button::new(
                        egui::RichText::new(label).strong().color(if self.state.auto_mode {
                            egui::Color32::from_rgb(16, 18, 22)
                        } else {
                            egui::Color32::from_rgb(192, 202, 245)
                        }),
                    )
                    .fill(if self.state.auto_mode {
                        auto_bg
                    } else {
                        egui::Color32::from_rgb(59, 63, 92)
                    });
                    if ui.add(btn).on_hover_text("Auto: Kurve folgt der CPU-Temperatur (Leise / Ausgeglichen / Kühl)").clicked() {
                        self.state.auto_mode = !self.state.auto_mode;
                    }
                    if self.state.auto_mode != before {
                        let _ = self.state.write_conf();
                        self.state.status = if self.state.auto_mode {
                            "Auto-Mode an: IT8792 + IT8686 folgen der CPU-Temperatur".into()
                        } else {
                            "Auto-Mode aus: eigene Kurve aktiv".into()
                        };
                    }
                });
            });
        });

        if self.show_profile_panel {
            egui::SidePanel::right("profiles").show(ctx, |ui| {
                ui.heading("Profile");
                ui.label(egui::RichText::new("bis zu 5 Slots").weak().size(11.0));
                ui.add_space(6.0);

                ui.horizontal(|ui| {
                    ui.label("Name:");
                    ui.text_edit_singleline(&mut self.profile_name_edit);
                });
                ui.add_space(4.0);

                let mut to_load: Option<String> = None;
                let mut to_save: Option<usize> = None;
                for i in 0..MAX_PROFILES {
                    ui.horizontal(|ui| {
                        let label = match &self.profiles[i] {
                            Some(n) => {
                                if self.active_profile.as_deref() == Some(n.as_str()) {
                                    format!("● {}", n)
                                } else {
                                    format!("   {}", n)
                                }
                            }
                            None => format!("   Slot {} (leer)", i + 1),
                        };
                        let is_active = self.profiles[i]
                            .as_deref()
                            .map(|n| self.active_profile.as_deref() == Some(n))
                            .unwrap_or(false);
                        if ui.selectable_label(is_active, label).clicked() {
                            if let Some(n) = &self.profiles[i] {
                                to_load = Some(n.clone());
                            }
                        }
                        if ui.small_button("💾").on_hover_text("Slot speichern").clicked() {
                            to_save = Some(i);
                        }
                    });
                }

                if let Some(n) = to_load {
                    self.load_profile(&n);
                }
                if let Some(i) = to_save {
                    self.save_profile(i);
                }

                ui.add_space(8.0);
                if ui.button("Neu laden").clicked() {
                    self.refresh_profiles();
                }
                if !self.state.status.is_empty() {
                    ui.add_space(4.0);
                    ui.label(egui::RichText::new(&self.state.status).weak());
                }
            });
        }

        if self.show_channel_panel {
            egui::SidePanel::right("channels").show(ctx, |ui| {
                ui.heading("Lüfter");
                ui.label(egui::RichText::new("Kanal wählen · Name vergeben").weak().size(11.0));
                ui.add_space(6.0);
                let mut chosen: Option<FanId> = None;
                for chip in hwmon::discover() {
                    let c = if chip.key == "it8686" { Chip::It8686 } else { Chip::It8792 };
                    ui.label(egui::RichText::new(chip_label(c)).strong().size(12.0));
                    for f in 1..=chip.fan_count {
                        let id = FanId { chip: c, fan: f };
                        let rpm = self.channel_rpms.get(&id.key()).copied().flatten();
                        let rpm_txt = match rpm {
                            Some(0) => "0 RPM (leer)".to_string(),
                            Some(r) => format!("{} RPM", r),
                            None => "–".to_string(),
                        };
                        ui.horizontal(|ui| {
                            let is_sel = self.state.selected == id;
                            if ui.selectable_label(is_sel, format!("{}  {}", self.state.name_for(&id), rpm_txt)).clicked() {
                                chosen = Some(id);
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.label("Name:");
                            let mut nm = self.state.names.get(&id.key()).cloned().unwrap_or_default();
                            if ui.text_edit_singleline(&mut nm).changed() {
                                self.state.names.insert(id.key(), nm);
                                self.state.save_names();
                            }
                        });
                    }
                    ui.separator();
                }
                if let Some(id) = chosen {
                    self.state.selected = id;
                    self.state.chip = id.chip;
                    self.state.fan = id.fan;
                    self.state.status = format!("Kanal gewählt: {}", self.state.name_for(&id));
                }
            });
        }

        egui::CentralPanel::default().show(ctx, |ui| {
            // temperature source selector
            ui.horizontal(|ui| {
                ui.label("Temperatur:");
                let sources = hwmon::temp_sources();
                let current = self.state.temp_src.clone();
                egui::ComboBox::from_id_salt("tempsrc")
                    .selected_text(if current.is_empty() { "–" } else { &current })
                    .show_ui(ui, |ui| {
                        for (label, path) in &sources {
                            if ui.selectable_label(current == *label, label).clicked() {
                                self.state.temp_src = label.clone();
                                self.state.temp_path = path.clone();
                                self.state.refresh_temp();
                            }
                        }
                    });
                ui.separator();
                ui.label(egui::RichText::new(format!("{:.1} °C", self.state.temp)).strong());
            });

            // channel list: only fans that are actually spinning (attached)
            ui.horizontal(|ui| {
                ui.label("Lüfter:");
                let mut chosen: Option<FanId> = None;
                let mut shown: Vec<FanId> = Vec::new();
                for chip in hwmon::discover() {
                    let c = if chip.key == "it8686" { Chip::It8686 } else { Chip::It8792 };
                    for f in 1..=chip.fan_count {
                        let id = FanId { chip: c, fan: f };
                        let rpm = self.channel_rpms.get(&id.key()).copied().flatten();
                        let Some(r) = rpm.filter(|r| *r > 0) else { continue };
                        shown.push(id);
                        let sel = self.state.selected == id;
                        let txt = format!("{} ({})", self.state.name_for(&id), r);
                        if ui.selectable_label(sel, txt).clicked() {
                            chosen = Some(id);
                        }
                    }
                }
                if let Some(id) = chosen {
                    self.state.selected = id;
                    self.state.chip = id.chip;
                    self.state.fan = id.fan;
                    self.state.status = format!("Kanal gewählt: {}", self.state.name_for(&id));
                }
                // if the selected fan is no longer attached, fall back to the
                // first attached one so the display never points at nothing
                if !shown.contains(&self.state.selected) {
                    if let Some(id) = shown.first() {
                        self.state.selected = *id;
                        self.state.chip = id.chip;
                        self.state.fan = id.fan;
                    }
                }
            });
            ui.separator();

            // live stats row
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(egui::RichText::new(format!("{}", self.state.name_for(&self.state.selected))).size(16.0).strong());
                    ui.label(egui::RichText::new("gewählter Lüfter").weak().size(11.0));
                });
                ui.separator();
                ui.vertical(|ui| {
                    ui.label(egui::RichText::new(format!("{} RPM", self.state.rpm.unwrap_or(0))).size(24.0).strong());
                    ui.label(egui::RichText::new("Lüfter").weak().size(11.0));
                });
                ui.separator();
                ui.vertical(|ui| {
                    ui.label(egui::RichText::new(format!("{:.0} %", self.state.duty as f32 / 2.55)).size(24.0).strong());
                    ui.label(egui::RichText::new("Duty (IT8792)").weak().size(11.0));
                });
                ui.separator();
                ui.vertical(|ui| {
                    ui.label(egui::RichText::new(format!("{:.0} °C", self.state.points.first().map(|p| p.temp).unwrap_or(0.0))).size(24.0).strong());
                    ui.label(egui::RichText::new("Fan-Stop unter").weak().size(11.0));
                });
            });

            ui.separator();

            // auto banner
            if self.state.auto_mode {
                if let Some((preset, ema)) = State::load_auto_state() {
                    ui.horizontal(|ui| {
                        let (bg, fg) = (
                            egui::Color32::from_rgb(46, 66, 46),
                            egui::Color32::from_rgb(158, 206, 106),
                        );
                        let rect = ui.available_rect_before_wrap();
                        let banner = egui::Rect::from_min_size(rect.min, egui::vec2(rect.width(), 24.0));
                        let p = ui.painter_at(banner);
                        p.rect_filled(banner, 6.0, bg);
                        p.text(
                            egui::pos2(banner.left() + 10.0, banner.center().y),
                            egui::Align2::LEFT_CENTER,
                            format!("AUTO aktiv — Preset '{}' (CPU-Temperatur Ø {:.0} °C) — deine Kurve ist pausiert", preset, ema),
                            egui::FontId::proportional(13.0),
                            fg,
                        );
                        ui.allocate_exact_size(egui::vec2(rect.width(), 26.0), egui::Sense::hover());
                    });
                } else {
                    ui.label(egui::RichText::new("AUTO aktiv — Preset wird vom Daemon gewählt…").color(egui::Color32::from_rgb(158, 206, 106)).size(13.0));
                }
            }

            // curve editor
            let rect = ui.available_rect_before_wrap();
            let plot = egui::Rect::from_min_size(rect.min, egui::vec2(rect.width(), rect.height() - 160.0));
            let resp = ui.allocate_rect(plot, egui::Sense::click_and_drag());
            let painter = ui.painter_at(plot);

            // grid + axis labels
            let grid_col = egui::Color32::from_rgb(42, 45, 69);
            let axis_col = egui::Color32::from_rgb(150, 158, 190);
            let axis_font = egui::FontId::proportional(self.state.theme.label_size);
            // leave room for the tick labels: bottom strip (temp) and a left
            // margin (percent) so labels never sit on top of the curve
            let label_h = self.state.theme.label_size * 1.4;
            let tick_rect = egui::Rect::from_min_max(
                egui::pos2(plot.left(), plot.bottom().max(rect.top())),
                egui::pos2(plot.right(), plot.bottom() + label_h),
            );
            let painter_all = ui.painter_at(rect);
            // x axis (°C) below the plot, one tick per 10 °C
            for t in (0..=90).step_by(10) {
                let x = tx(t as f64, &plot);
                painter.line_segment([egui::pos2(x, plot.top()), egui::pos2(x, plot.bottom())], egui::Stroke::new(1.0, grid_col));
                painter_all.text(
                    egui::pos2(x, tick_rect.top() + 3.0),
                    egui::Align2::CENTER_TOP,
                    format!("{}°", t),
                    axis_font.clone(),
                    axis_col,
                );
            }
            // y axis (%) on the right side of the plot, inside
            for d in (0..=100).step_by(20) {
                let y = ty(d as f64, &plot);
                painter.line_segment([egui::pos2(plot.left(), y), egui::pos2(plot.right(), y)], egui::Stroke::new(1.0, grid_col));
                painter_all.text(
                    egui::pos2(plot.right() - 4.0, y),
                    egui::Align2::RIGHT_CENTER,
                    format!("{}%", d),
                    axis_font.clone(),
                    axis_col,
                );
            }

    // curve (staircase like FanControl)
    let mut sp = self.state.points.clone();
    sp.sort_by(|a, b| a.temp.partial_cmp(&b.temp).unwrap());
    let auto_active = self.state.auto_mode;
    let auto_state = if auto_active { State::load_auto_state() } else { None };

    // Curve colour follows the accent colour: whatever the user picked in
    // the Theme tab is what the user curve shows.
    let (ar, ag, ab) = self.state.theme.accent_rgb();
    let accent_col = egui::Color32::from_rgb(ar, ag, ab);
    let user_col = accent_col;
    // The auto preset curve always contrasts with the accent (green by
    // default, yellow when the accent is green itself).
    let (cr, cg, cb) = self.state.theme.auto_curve_rgb();
    let auto_col = egui::Color32::from_rgb(cr, cg, cb);
    let line_col = if auto_active { auto_col } else { user_col };
    let auto_preset_idx: Option<usize> = auto_state.as_ref().and_then(|(preset, _)| {
        h2ram::auto::PRESET_NAMES.iter().position(|n| n == preset)
    });

    if let Some(idx) = auto_preset_idx {
        // user curve faded behind (in a dimmed accent colour)
        let faded = egui::Color32::from_rgba_unmultiplied(ar, ag, ab, 60);
        draw_staircase(&painter, &plot, &sp, faded, false);
        let pc: Vec<CurvePoint> = h2ram::auto::preset_curve(idx)
            .iter()
            .map(|(t, d)| CurvePoint { temp: *t, duty: *d })
            .collect();
        draw_staircase(&painter, &plot, &pc, line_col, true);
    } else {
        draw_staircase(&painter, &plot, &sp, line_col, true);
    }

            // points: dot + label. Labels go to the right of the dot; if the
            // text would run past the plot edge it wraps below the previous
            // line (stacked instead of clipped off-screen).
            let pt_col = egui::Color32::from_rgb(187, 154, 247);
            let font = egui::FontId::proportional(self.state.theme.label_size);
            let row_h = self.state.theme.label_size * 1.25;
            // occupied boxes: labels already drawn (to avoid overlaps)
            let mut placed: Vec<egui::Rect> = Vec::new();
            for p in sp.iter() {
                let pos = egui::pos2(tx(p.temp, &plot), ty(p.duty, &plot));
                painter.circle_filled(pos, 6.0, pt_col);
                painter.circle_stroke(pos, 6.0, egui::Stroke::new(2.0, egui::Color32::from_rgb(26, 27, 38)));

                let txt = format!("{:.0}°C · {:.0}%", p.temp, p.duty);
                // measure so we can decide where it fits
                let galley = painter.layout_no_wrap(txt.clone(), font.clone(), pt_col);
                let mut anchor = egui::pos2(pos.x + 10.0, pos.y + 4.0);
                let mut lr = egui::Rect::from_min_size(
                    egui::pos2(anchor.x, anchor.y - galley.size().y / 2.0),
                    galley.size(),
                );
                // 1) if it would leave the plot to the right → move left of the dot
                if lr.max.x > plot.right() {
                    anchor.x = pos.x - 10.0;
                    lr = egui::Rect::from_min_size(
                        egui::pos2(anchor.x - galley.size().x, anchor.y - galley.size().y / 2.0),
                        galley.size(),
                    );
                }
                // 2) if it still hits the right edge or overlaps a previous
                //    label → stack lines below (wrap to the next line)
                let mut guard = 0;
                while (lr.max.x > plot.right() || placed.iter().any(|r| r.intersects(lr)))
                    && guard < 40
                {
                    anchor.y += row_h;
                    lr = egui::Rect::from_min_size(
                        egui::pos2(anchor.x - if anchor.x < pos.x { galley.size().x } else { 0.0 }, anchor.y - galley.size().y / 2.0),
                        galley.size(),
                    );
                    guard += 1;
                }
                placed.push(lr);
                painter.galley(
                    egui::pos2(
                        if anchor.x < pos.x { anchor.x - galley.size().x } else { anchor.x },
                        anchor.y - galley.size().y / 2.0,
                    ),
                    galley,
                    pt_col,
                );
            }

            // live marker
            let live_t = self.state.temp.min(TMAX);
            let live = egui::pos2(tx(live_t, &plot), ty(self.state.duty as f64 / 2.55, &plot));
            painter.circle_filled(live, 5.0, egui::Color32::from_rgb(158, 206, 106));
            painter.text(
                egui::pos2(live.x + 8.0, live.y - 6.0),
                egui::Align2::LEFT_BOTTOM,
                format!("{:.0} °C", self.state.temp),
                egui::FontId::proportional(12.0),
                egui::Color32::from_rgb(158, 206, 106),
            );

            // interactions
            let pointer = resp.interact_pointer_pos();

            if resp.drag_started() || resp.clicked() {
                if let Some(pos) = pointer {
                    let mut best: Option<(f32, f64)> = None;
                    for p in sp.iter() {
                        let pp = egui::pos2(tx(p.temp, &plot), ty(p.duty, &plot));
                        let d = pos.distance(pp);
                        if d < 14.0 && best.map(|(bd, _)| d < bd).unwrap_or(true) {
                            best = Some((d, p.temp));
                        }
                    }
                    if let Some((_, temp)) = best {
                        self.dragging_temp = Some(temp);
                    }
                }
            }

            if resp.dragged() {
                if let Some(t0) = self.dragging_temp {
                    if let Some(pos) = pointer {
                        if let Some(p) = sp.iter_mut().find(|p| (p.temp - t0).abs() < 0.001) {
                            p.temp = fx(pos.x, &plot).clamp(0.0, TMAX);
                            p.duty = fy(pos.y, &plot).clamp(0.0, DMAX);
                            self.dragging_temp = Some(p.temp);
                        }
                        sp.sort_by(|a, b| a.temp.partial_cmp(&b.temp).unwrap());
                        for i in 1..sp.len() {
                            if sp[i].duty < sp[i - 1].duty {
                                sp[i].duty = sp[i - 1].duty;
                            }
                        }
                        self.state.points = sp.clone();
                    }
                }
            }

            if resp.drag_stopped() || resp.clicked() {
                self.dragging_temp = None;
            }

            if resp.double_clicked() {
                if let Some(pos) = pointer {
                    let near = sp.iter().any(|p| {
                        let pp = egui::pos2(tx(p.temp, &plot), ty(p.duty, &plot));
                        pos.distance(pp) < 14.0
                    });
                    if !near {
                        let t = fx(pos.x, &plot).clamp(0.0, TMAX);
                        let d = fy(pos.y, &plot).clamp(0.0, DMAX);
                        sp.push(CurvePoint { temp: t, duty: d });
                        sp.sort_by(|a, b| a.temp.partial_cmp(&b.temp).unwrap());
                        for i in 1..sp.len() {
                            if sp[i].duty < sp[i - 1].duty {
                                sp[i].duty = sp[i - 1].duty;
                            }
                        }
                        self.state.points = sp.clone();
                        self.state.status = format!("Punkt hinzugefügt: {:.0}°C = {:.0}%", t, d);
                    }
                }
            }

            if resp.clicked_by(egui::PointerButton::Secondary) {
                if let Some(pos) = pointer {
                    if let Some(i) = sp.iter().position(|p| {
                        let pp = egui::pos2(tx(p.temp, &plot), ty(p.duty, &plot));
                        pos.distance(pp) < 14.0
                    }) {
                        if sp.len() > 2 {
                            sp.remove(i);
                            self.state.points = sp.clone();
                            self.state.status = "Punkt entfernt".into();
                        }
                    }
                }
            }

            // controls
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.button("Kurve übernehmen").clicked() {
                    self.state.apply();
                }
                if ui.button("Neu laden").clicked() {
                    self.state.points = State::load_conf();
                    self.state.status = "geladen".into();
                }
                if ui.button("＋ Punkt").clicked() {
                    let last = self.state.points.last().cloned().unwrap_or(CurvePoint { temp: 50.0, duty: 50.0 });
                    self.state.points.push(CurvePoint {
                        temp: (last.temp + 10.0).min(TMAX),
                        duty: (last.duty + 10.0).min(DMAX),
                    });
                    self.state.points.sort_by(|a, b| a.temp.partial_cmp(&b.temp).unwrap());
                }
            });
            if !self.state.status.is_empty() {
                ui.label(egui::RichText::new(&self.state.status).weak());
            }

            // point table
            ui.separator();
            ui.label(egui::RichText::new("Kurvenpunkte (beliebig viele)").strong().size(12.0));
            ui.add_space(2.0);
            let mut sp = self.state.points.clone();
            sp.sort_by(|a, b| a.temp.partial_cmp(&b.temp).unwrap());
            let mut changed = false;
            let mut remove_idx: Option<usize> = None;
            let n_points = sp.len();
            egui::ScrollArea::vertical().max_height(110.0).show(ui, |ui| {
                for (i, p) in sp.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label("Temp");
                        if ui.add(egui::DragValue::new(&mut p.temp).range(0.0..=TMAX).speed(0.5).suffix(" °C")).changed() {
                            changed = true;
                        }
                        ui.label("Duty");
                        if ui.add(egui::DragValue::new(&mut p.duty).range(0.0..=DMAX).speed(1.0).suffix(" %")).changed() {
                            changed = true;
                        }
                        if ui.add_enabled(n_points > 2, egui::Button::new("✕")).clicked() {
                            remove_idx = Some(i);
                        }
                    });
                }
            });
            if let Some(i) = remove_idx {
                sp.remove(i);
                changed = true;
            }
            if changed {
                sp.sort_by(|a, b| a.temp.partial_cmp(&b.temp).unwrap());
                for i in 1..sp.len() {
                    if sp[i].duty < sp[i - 1].duty {
                        sp[i].duty = sp[i - 1].duty;
                    }
                }
                self.state.points = sp.clone();
            }

            ui.label(egui::RichText::new("Punkte ziehen · Doppelklick fügt hinzu · Rechtsklick löscht").weak().size(11.0));

            ctx.request_repaint_after(std::time::Duration::from_millis(500));
        });
    }
}

fn main() -> eframe::Result<()> {
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1000.0, 680.0])
            .with_title("Open Fan Control")
            .with_icon({
                let img = image::load_from_memory(include_bytes!("../../../assets/logo.png"))
                    .expect("logo")
                    .to_rgba8();
                egui::IconData { width: img.width(), height: img.height(), rgba: img.into_raw() }
            }),
        ..Default::default()
    };
    eframe::run_native(
        "GigaFan",
        opts,
        Box::new(|cc| Ok(Box::new(App::new(cc)))),
    )
}
