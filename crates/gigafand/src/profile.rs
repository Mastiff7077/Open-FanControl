// profile.rs - 5 persistent fan profiles, stored as INI files.
//
// Profiles live in /etc/gigafan/profiles/<name>.conf and follow the same
// format as /etc/gigafan.conf (sections [fanN] with a curve= line).
// A small index file remembers which profile is active.

use std::fs;
use std::path::PathBuf;

pub const PROFILE_DIR: &str = "/etc/gigafan/profiles";
pub const ACTIVE_FILE: &str = "/etc/gigafan/active";

#[derive(Clone)]
pub struct Profile {
    pub name: String,
    pub curve: Vec<(f64, f64)>,
    pub fan: u8,
}

fn path(name: &str) -> PathBuf {
    PathBuf::from(PROFILE_DIR).join(format!("{}.conf", name))
}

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

pub fn load(name: &str) -> Option<Profile> {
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
    Some(Profile { name: name.to_string(), curve, fan })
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
    fs::read_to_string(ACTIVE_FILE).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

pub fn set_active(name: &str) -> std::io::Result<()> {
    fs::create_dir_all("/etc/gigafan")?;
    fs::write(ACTIVE_FILE, name)
}
