// profile.rs - 5 persistent fan profiles, stored as INI files.
//
// Profiles live in /etc/gigafan/profiles/<name>.conf, same format as
// /etc/gigafan.conf ([fanN] with a curve= line). The active profile name is
// remembered in /etc/gigafan/active.

use std::fs;
use std::path::PathBuf;

pub const PROFILE_DIR: &str = "/etc/gigafan/profiles";
pub const ACTIVE_FILE: &str = "/etc/gigafan/active";

pub fn profiles_dir() -> PathBuf {
    PathBuf::from(PROFILE_DIR)
}

fn path(name: &str) -> PathBuf {
    profiles_dir().join(format!("{}.conf", name))
}

/// Names of all saved profiles, sorted.
pub fn list() -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(rd) = fs::read_dir(PROFILE_DIR) {
        for e in rd.flatten() {
            if let Some(f) = e.file_name().to_str() {
                if let Some(n) = f.strip_suffix(".conf") {
                    out.push(n.to_string());
                }
            }
        }
    }
    out.sort();
    out
}

/// Load a profile: returns (fan, curve points).
pub fn load(name: &str) -> Option<(u8, Vec<(f64, f64)>)> {
    let text = fs::read_to_string(path(name)).ok()?;
    let mut fan = 3u8;
    let mut curve = Vec::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.starts_with('[') && line.ends_with(']') {
            let s = &line[1..line.len() - 1];
            if let Some(n) = s.strip_prefix("fan") {
                fan = n.parse().unwrap_or(3);
            }
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            if k.trim() == "curve" {
                for part in v.split(',') {
                    if let Some((t, d)) = part.trim().split_once('=') {
                        if let (Ok(t), Ok(d)) = (t.trim().parse::<f64>(), d.trim().parse::<f64>()) {
                            curve.push((t, d));
                        }
                    }
                }
            }
        }
    }
    if curve.len() < 2 {
        return None;
    }
    curve.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    Some((fan, curve))
}

pub fn save(name: &str, fan: u8, curve: &[(f64, f64)]) -> std::io::Result<()> {
    fs::create_dir_all(PROFILE_DIR)?;
    let pts: String = curve
        .iter()
        .map(|(t, d)| format!("{}={}", t.round() as i32, d.round() as i32))
        .collect::<Vec<_>>()
        .join(", ");
    let body = format!(
        "# gigafan profile\n[fan{}]\ntemp_source = ec\ncurve = {}\nslope_div = 12\n",
        fan, pts
    );
    fs::write(path(name), body)
}

pub fn remove(name: &str) -> std::io::Result<()> {
    fs::remove_file(path(name))
}

pub fn active() -> Option<String> {
    fs::read_to_string(ACTIVE_FILE)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub fn set_active(name: &str) -> std::io::Result<()> {
    fs::create_dir_all("/etc/gigafan")?;
    fs::write(ACTIVE_FILE, name)
}
