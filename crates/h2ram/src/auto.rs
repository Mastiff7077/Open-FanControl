// auto.rs - smart auto-mode: choose a curve preset from recent load.
//
// The daemon samples the CPU temperature (k10temp Tctl) and the EC sensor,
// smooths them and picks one of three presets:
//
//   Leise         -> 40C=20%, 55C=40%, 70C=65%, 90C=100%
//   Ausgeglichen  -> 35C=25%, 50C=45%, 65C=70%, 80C=100%
//   Kuehl         -> 30C=40%, 45C=60%, 60C=85%, 75C=100%
//
// Selection uses a hysteresis so it doesn't flap: a hot period has to last
// a few samples before we switch up, and cooling down needs a few samples
// of calmer temperatures before we switch back.

pub const PRESETS: [(&str, [(f64, f64); 4]); 3] = [
    ("Leise",        [(40.0, 20.0), (55.0, 40.0), (70.0, 65.0), (90.0, 100.0)]),
    ("Ausgeglichen", [(35.0, 25.0), (50.0, 45.0), (65.0, 70.0), (80.0, 100.0)]),
    ("Kuehl",        [(30.0, 40.0), (45.0, 60.0), (60.0, 85.0), (75.0, 100.0)]),
];

pub const PRESET_NAMES: [&str; 3] = ["Leise", "Ausgeglichen", "Kuehl"];

pub fn preset_curve(idx: usize) -> Vec<(f64, f64)> {
    PRESETS[idx.min(2)].1.to_vec()
}

/// Smoothed auto selector with hysteresis.
pub struct Auto {
    /// exponential moving average of the CPU temperature
    ema: f64,
    /// current preset index (0=Leise, 1=Ausgeglichen, 2=Kuehl)
    pub current: usize,
    /// how many consecutive samples argue for a hotter preset
    hot_streak: u32,
    /// how many consecutive samples argue for a calmer preset
    cool_streak: u32,
    /// how many consecutive samples argue for the middle preset
    mid_streak: u32,
    init: bool,
}

impl Auto {
    pub fn new() -> Self {
        Self { ema: 0.0, current: 1, hot_streak: 0, cool_streak: 0, mid_streak: 0, init: false }
    }

    /// Feed one smoothed CPU temperature sample and get the preset to use.
    ///
    /// Thresholds (on the EMA of the CPU temp):
    ///   > 72C sustained  -> Kuehl
    ///   < 55C sustained  -> Leise
    ///   else              -> Ausgeglichen
    pub fn step(&mut self, cpu_temp: f64) -> usize {
        if !self.init {
            // first sample: pick the preset directly (no hysteresis dance)
            self.ema = cpu_temp;
            self.init = true;
            self.current = if cpu_temp >= 72.0 { 2 } else if cpu_temp <= 55.0 { 0 } else { 1 };
            return self.current;
        }
        self.ema = self.ema * 0.7 + cpu_temp * 0.3;

        if self.ema >= 72.0 {
            self.hot_streak += 1;
            self.cool_streak = 0;
            self.mid_streak = 0;
        } else if self.ema <= 55.0 {
            self.cool_streak += 1;
            self.hot_streak = 0;
            self.mid_streak = 0;
        } else {
            self.mid_streak += 1;
            self.hot_streak = 0;
            self.cool_streak = 0;
        }

        // need 3 consecutive samples before switching (daemon polls every 3s)
        match self.current {
            0 => {
                if self.hot_streak >= 3 { self.current = 2; }            // Leise -> Kuehl
                else if self.mid_streak >= 3 { self.current = 1; }       // Leise -> Mitte
            }
            1 => {
                if self.hot_streak >= 3 { self.current = 2; }            // Mitte -> Kuehl
                else if self.cool_streak >= 3 { self.current = 0; }      // Mitte -> Leise
            }
            _ => {
                if self.cool_streak >= 3 { self.current = 0; }           // Kuehl -> Leise
                else if self.mid_streak >= 3 { self.current = 1; }       // Kuehl -> Mitte
            }
        }
        self.current
    }

    pub fn ema(&self) -> f64 {
        self.ema
    }
}
