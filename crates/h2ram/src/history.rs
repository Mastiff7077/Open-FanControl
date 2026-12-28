//! Temperature history: a small JSON-lines ring buffer plus a reader for the GUI.
//!
//! File format (one record per line, appended by the daemon every 3 s):
//!   `{"t":<epoch_secs>,"cpu":55.3,"gpu":60.1,"board":41.0,"nvme":39.9}`
//!
//! The file is rotated when it grows past [`MAX_LINES`] (the oldest half is
//! dropped by rewriting the remainder), so it never grows unbounded.

use std::fs;
use std::io::Write;

pub const HISTORY_PATH: &str = "/var/lib/gigafan/history.jsonl";
pub const MAX_LINES: usize = 28800; // 24 h at 3 s

/// One sample: epoch seconds + the four headline temperatures (°C).
#[derive(Clone, Debug)]
pub struct Sample {
    pub t: u64,
    pub cpu: f32,
    pub gpu: f32,
    pub board: f32,
    pub nvme: f32,
}

impl Sample {
    pub fn to_line(&self) -> String {
        format!(
            "{{\"t\":{},\"cpu\":{:.1},\"gpu\":{:.1},\"board\":{:.1},\"nvme\":{:.1}}}",
            self.t, self.cpu, self.gpu, self.board, self.nvme
        )
    }

    pub fn from_line(line: &str) -> Option<Sample> {
        // Tiny hand-rolled parser — the format is fixed, no serde needed.
        let get = |key: &str| -> Option<f32> {
            let pat = format!("\"{}\":", key);
            let i = line.find(&pat)? + pat.len();
            let rest = &line[i..];
            let end = rest.find([',', '}']).unwrap_or(rest.len());
            rest[..end].trim().parse::<f32>().ok()
        };
        let t = get("t")? as u64;
        Some(Sample {
            t,
            cpu: get("cpu")?,
            gpu: get("gpu")?,
            board: get("board")?,
            nvme: get("nvme")?,
        })
    }
}

/// Append one sample. Rotates the file when it exceeds [`MAX_LINES`].
pub fn append(path: &str, s: &Sample) -> std::io::Result<()> {
    if let Some(parent) = std::path::Path::new(path).parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut f = fs::OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(f, "{}", s.to_line())?;

    // cheap rotation check: only count lines occasionally
    if s.t % 60 == 0 {
        if let Ok(text) = fs::read_to_string(path) {
            let n = text.lines().count();
            if n > MAX_LINES {
                let keep: Vec<&str> = text.lines().skip(n - MAX_LINES / 2).collect();
                let tmp = format!("{}.tmp", path);
                fs::write(&tmp, keep.join("\n") + "\n")?;
                fs::rename(&tmp, path)?;
            }
        }
    }
    Ok(())
}

/// Read all samples (oldest first). Missing file → empty vec.
pub fn load(path: &str) -> Vec<Sample> {
    let Ok(text) = fs::read_to_string(path) else { return Vec::new() };
    text.lines().filter_map(Sample::from_line).collect()
}
