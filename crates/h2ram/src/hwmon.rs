//! hwmon discovery for the two ITE chips on this board.
//!
//! The DKMS `it87` driver exposes:
//!   it8686_<id>  -> IT8686E: fan1..5, pwm1..5, temp1..6   (CPU/case fans)
//!   it8792_<id>  -> IT8792E: fan1..3, pwm1..3, temp1..3   (H2RAM chip)
//!
//! hwmonN indices change on every boot, so everything here resolves by the
//! chip name instead of a fixed number.

use std::fs;
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct FanChip {
    pub key: &'static str,     // "it8686" | "it8792"
    pub name_prefix: &'static str,
    pub path: PathBuf,
    pub fan_count: u8,
}

/// Which chip is which for the user.
impl FanChip {
    pub fn label(&self) -> &'static str {
        match self.key {
            "it8686" => "IT8686 (CPU / Case)",
            "it8792" => "IT8792 (H2RAM)",
            _ => "ITE",
        }
    }
}

pub fn discover() -> Vec<FanChip> {
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir("/sys/class/hwmon") else {
        return out;
    };
    for e in rd.flatten() {
        let p = e.path();
        let Ok(name) = fs::read_to_string(p.join("name")) else { continue };
        let name = name.trim();
        let (key, prefix, fan_count) = if name.starts_with("it8686") {
            ("it8686", "it8686", 5u8)
        } else if name.starts_with("it8792") {
            ("it8792", "it8792", 3u8)
        } else {
            continue;
        };
        out.push(FanChip { key, name_prefix: prefix, path: p, fan_count });
    }
    out.sort_by_key(|c| c.key);
    out
}

/// Read a fan's rpm (fanN_input). Returns None if the file is missing.
pub fn read_rpm(chip: &FanChip, fan: u8) -> Option<u32> {
    fs::read_to_string(chip.path.join(format!("fan{}_input", fan)))
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// Write pwmN for a chip (0-255). Returns Err when not permitted.
pub fn write_pwm(chip: &FanChip, fan: u8, value: u8) -> std::io::Result<()> {
    fs::write(chip.path.join(format!("pwm{}", fan)), value.to_string())
}

/// Set pwmN_enable (1 = manual, 2 = firmware/auto, 0 = off).
pub fn write_pwm_enable(chip: &FanChip, fan: u8, mode: u8) -> std::io::Result<()> {
    fs::write(chip.path.join(format!("pwm{}_enable", fan)), mode.to_string())
}

/// Read pwmN (0-255).
pub fn read_pwm(chip: &FanChip, fan: u8) -> Option<u8> {
    fs::read_to_string(chip.path.join(format!("pwm{}", fan)))
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// Read a temperature input (millidegrees) as °C.
pub fn read_temp(path: &str) -> Option<f64> {
    fs::read_to_string(path)
        .ok()?
        .trim()
        .parse::<f64>()
        .ok()
        .map(|v| v / 1000.0)
}

/// All temperature sources as (label, path) for the UI selector.
pub fn temp_sources() -> Vec<(String, String)> {
    let mut out = Vec::new();
    for e in fs::read_dir("/sys/class/hwmon").into_iter().flatten().flatten() {
        let p = e.path();
        let Ok(name) = fs::read_to_string(p.join("name")) else { continue };
        let name = name.trim().to_string();
        let chip = if name.starts_with("it8686") {
            "IT8686".to_string()
        } else if name.starts_with("it8792") {
            "IT8792".to_string()
        } else if name == "k10temp" {
            "CPU (k10temp)".to_string()
        } else if name == "amdgpu" {
            "GPU (amdgpu)".to_string()
        } else if name == "nvme" {
            "NVMe".to_string()
        } else {
            name.clone()
        };
        for i in 1..=6 {
            let input = p.join(format!("temp{}_input", i));
            if input.exists() {
                let label = fs::read_to_string(p.join(format!("temp{}_label", i)))
                    .ok()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| format!("temp{}", i));
                out.push((
                    format!("{} {}", chip, label),
                    input.to_string_lossy().to_string(),
                ));
            }
        }
    }
    out
}
