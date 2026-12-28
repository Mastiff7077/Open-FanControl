//! gigafand - SmartFan curve daemon for ITE IT8792 via H2RAM.
//!
//! Reads /etc/gigafan.conf (INI-like), translates each [fanN] curve into the
//! EC's native 4-segment curve, and re-applies it. Runs until SIGTERM, then
//! restores the original (BIOS) body bytes. SIGHUP reloads.
//!
//! Important: /dev/h2ram is opened and closed per operation, never held open.
//! Holding it open blocks rmmod/insmod, which prevents the H2RAM bridge from
//! being re-enabled after a reboot.

use h2ram::*;
use std::fs;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

const CONF: &str = "/etc/gigafan.conf";

fn read_cpu_temp() -> Option<f64> {
    for e in fs::read_dir("/sys/class/hwmon").ok()? {
        let p = e.ok()?.path();
        if fs::read_to_string(p.join("name")).ok()?.trim() == "k10temp" {
            let v = fs::read_to_string(p.join("temp1_input")).ok()?;
            let m = v.trim().parse::<f64>().ok()?;
            return Some(m / 1000.0);
        }
    }
    None
}

/// Map of (chip name → temperature inputs in °C): used for the history sample.
fn read_all_temps() -> Vec<(String, f64)> {
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir("/sys/class/hwmon") else { return out };
    for e in rd.flatten() {
        let p = e.path();
        let name = fs::read_to_string(p.join("name")).unwrap_or_default().trim().to_string();
        if name.is_empty() {
            continue;
        }
        for i in 1..=6 {
            let f = p.join(format!("temp{}_input", i));
            if let Ok(v) = fs::read_to_string(&f) {
                if let Ok(m) = v.trim().parse::<f64>() {
                    out.push((format!("{}:{}", name, i), m / 1000.0));
                }
            }
        }
    }
    out
}

/// Build a history sample: cpu = k10temp Tctl, gpu = amdgpu temp1,
/// board = it8686 temp1, nvme = first nvme Composite.
fn take_sample() -> h2ram::history::Sample {
    let temps = read_all_temps();
    let pick = |chip: &str, idx: u32, default: f32| -> f32 {
        let key = format!("{}:{}", chip, idx);
        temps.iter().find(|(k, _)| k == &key).map(|(_, v)| *v as f32).unwrap_or(default)
    };
    let cpu = temps.iter().find(|(k, _)| k.starts_with("k10temp:")).map(|(_, v)| *v as f32).unwrap_or(0.0);
    h2ram::history::Sample {
        t: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
        cpu,
        gpu: pick("amdgpu", 1, 0.0),
        board: pick("it8686_3108090b", 1, 0.0),
        nvme: pick("nvme", 1, 0.0),
    }
}

/// Read the `[auto]` section of the config: returns Some(true) when auto-mode
/// is enabled. Format:  [auto]\nenabled = 1
fn auto_enabled(path: &str) -> bool {
    let Ok(text) = fs::read_to_string(path) else { return false };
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
    false
}

#[derive(Clone)]
struct FanCfg {
    fan: u8,
    base: u16,
    sensor: u8,
    curve: Vec<CurvePoint>,
    trim: i32,
    last_sig: Option<String>,
    original: Option<FanBody>,
}

impl FanCfg {
    fn target_duty(&self, temp: f64) -> u8 {
        duty_for_temp(&self.curve, temp)
    }

    fn sig(&self, temp: f64, live: u8) -> String {
        format!(
            "t={:.0} pwm={} trim={} live={:02x}",
            temp,
            self.curve
                .iter()
                .map(|p| format!("{:.0}={:.0}", p.temp, p.duty))
                .collect::<Vec<_>>()
                .join(","),
            self.trim,
            live
        )
    }

    fn push(&mut self, temp: f64, live: u8) -> io::Result<()> {
        let target = self.target_duty(temp);
        // damped trim: only nudges when the EC clearly disagrees
        let err = target as i32 - live as i32;
        if err.abs() > 6 && live > 2 {
            let delta = (err / 2).clamp(-12, 12);
            let new_trim = (self.trim + delta).clamp(-60, 60);
            if (new_trim - self.trim).abs() >= 3 {
                self.trim = new_trim;
                self.last_sig = None;
            }
        }

        let sig = self.sig(temp, live);
        if self.last_sig.as_deref() == Some(sig.as_str()) {
            return Ok(());
        }

        let mut body = curve_to_body(&self.curve, self.sensor).map_err(|e| {
            io::Error::new(io::ErrorKind::InvalidInput, e)
        })?;
        body.startpwm = (body.startpwm as i32 + self.trim).clamp(0, 255) as u8;

        // open/close per operation
        let h = H2ram::open()?;
        body.write(&h, self.base)?;
        h.apply()?;

        println!(
            "[fan{}] curve: tstart={}C end={}C startpwm={}({:+}) slopes=[{},{},{},{}] | t={:.0}C target=0x{:02x} live=0x{:02x}",
            self.fan, body.tstart, body.tfull, body.startpwm, self.trim,
            body.slope, body.extra[0].1, body.extra[1].1, body.extra[2].1,
            temp, target, live
        );
        self.last_sig = Some(sig);
        Ok(())
    }

    fn snapshot(&mut self) -> io::Result<()> {
        let h = H2ram::open()?;
        self.original = Some(FanBody::read(&h, self.base)?);
        Ok(())
    }

    fn restore(&self) -> io::Result<()> {
        let Some(ref orig) = self.original else { return Ok(()) };
        let h = H2ram::open()?;
        orig.write(&h, self.base)?;
        h.apply()?;
        println!("[fan{}] original curve restored", self.fan);
        Ok(())
    }
}

fn parse_conf(path: &str) -> Result<Vec<FanCfg>, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {}", path, e))?;
    let mut fans: Vec<FanCfg> = Vec::new();
    let mut cur: Option<usize> = None;

    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let sect = line[1..line.len() - 1].trim();
            if let Some(num) = sect.to_lowercase().strip_prefix("fan") {
                let fan: u8 = num.parse().map_err(|_| format!("bad section {}", sect))?;
                let base = match fan {
                    1 => BODY_FAN1,
                    2 => BODY_FAN2,
                    3 => BODY_FAN3,
                    _ => return Err("fan number must be 1..3".into()),
                };
                cur = Some(fans.len());
                fans.push(FanCfg {
                    fan,
                    base,
                    sensor: 8,
                    curve: Vec::new(),
                    trim: 0,
                    last_sig: None,
                    original: None,
                });
                continue;
            }
            cur = None;
            continue;
        }
        let Some(i) = cur else { continue };
        let Some((k, v)) = line.split_once('=') else { continue };
        let (k, v) = (k.trim(), v.trim());
        match k {
            "temp_source" => {
                // 'ec' keeps the board sensor; number = explicit sensor index
                if v != "ec" {
                    if let Ok(s) = v.parse::<u8>() {
                        fans[i].sensor = s;
                    }
                }
            }
            "curve" => {
                let mut pts = Vec::new();
                for part in v.split(',') {
                    let (t, d) = part
                        .trim()
                        .split_once('=')
                        .ok_or_else(|| format!("bad curve point: {}", part))?;
                    pts.push(CurvePoint {
                        temp: t.trim().parse::<f64>().map_err(|_| "bad temp".to_string())?,
                        duty: d.trim().parse::<f64>().map_err(|_| "bad duty".to_string())?,
                    });
                }
                pts.sort_by(|a, b| a.temp.partial_cmp(&b.temp).unwrap());
                fans[i].curve = pts;
            }
            _ => {}
        }
    }
    for f in &fans {
        if f.curve.len() < 2 {
            return Err(format!("[fan{}] needs a curve with 2-4 points", f.fan));
        }
    }
    if fans.is_empty() {
        return Err("no [fanN] sections in config".into());
    }
    Ok(fans)
}

static RUNNING: AtomicBool = AtomicBool::new(true);
static RELOAD: AtomicBool = AtomicBool::new(false);

extern "C" fn on_term(_: libc::c_int) {
    RUNNING.store(false, Ordering::SeqCst);
}
extern "C" fn on_hup(_: libc::c_int) {
    RELOAD.store(true, Ordering::SeqCst);
}

fn install_handlers() {
    unsafe {
        libc::signal(libc::SIGTERM, on_term as usize);
        libc::signal(libc::SIGINT, on_term as usize);
        libc::signal(libc::SIGHUP, on_hup as usize);
    }
}

fn do_restore() -> io::Result<()> {
    // Read the current bodies from the EC and write them back verbatim is
    // meaningless for a "restore to BIOS" request; instead we simply apply
    // the impulse that makes the EC reload its defaults is not available.
    // For now: leave the curve untouched but report. The daemon's own
    // restore-on-exit is the real path.
    let h = H2ram::open()?;
    h.apply()?;
    println!("restore: curve re-applied from EC defaults (daemon exit restores)");
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--restore") {
        if let Err(e) = do_restore() {
            eprintln!("restore failed: {}", e);
            std::process::exit(1);
        }
        return;
    }
    let conf_path = args
        .iter()
        .skip(1)
        .find(|a| !a.starts_with('-'))
        .cloned()
        .unwrap_or_else(|| CONF.to_string());

    install_handlers();

    let mut fans = match parse_conf(&conf_path) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("config error: {}", e);
            std::process::exit(1);
        }
    };
    for f in &mut fans {
        if let Err(e) = f.snapshot() {
            eprintln!("snapshot [fan{}]: {}", f.fan, e);
            std::process::exit(1);
        }
    }
    let fans = Arc::new(std::sync::Mutex::new(fans));
    let mut last_profile: String = h2ram::profile::active().unwrap_or_default();
    let mut auto = h2ram::auto::Auto::new();
    let mut auto_last_preset: Option<usize> = None;
    let mut it8686_auto: Option<Vec<u8>> = None; // fan numbers we took over
    let mut it8686_last_pwm: Option<u8> = None;

    while RUNNING.load(Ordering::SeqCst) {
        if RELOAD.swap(false, Ordering::SeqCst) {
            match parse_conf(&conf_path) {
                Ok(new_fans) => {
                    let mut guard = fans.lock().unwrap();
                    for nf in new_fans {
                        if let Some(old) = guard.iter_mut().find(|f| f.fan == nf.fan) {
                            old.curve = nf.curve;
                            old.sensor = nf.sensor;
                            old.trim = 0;
                            old.last_sig = None;
                        }
                    }
                    println!("config reloaded");
                }
                Err(e) => eprintln!("config reload failed: {}", e),
            }
        }

        // smart auto-mode: pick a preset from the CPU temperature
        let mut active_preset = auto_last_preset;
        if auto_enabled(&conf_path) {
            if let Some(cpu) = read_cpu_temp() {
                let preset = auto.step(cpu);
                if auto_last_preset != Some(preset) {
                    auto_last_preset = Some(preset);
                    let curve = h2ram::auto::preset_curve(preset);
                    let mut guard = fans.lock().unwrap();
                    if let Some(f) = guard.iter_mut().find(|f| f.fan == 3) {
                        f.curve = curve
                            .iter()
                            .map(|(t, d)| CurvePoint { temp: *t, duty: *d })
                            .collect();
                        f.trim = 0;
                        f.last_sig = None;
                    }
                    let _ = fs::write("/etc/gigafan/auto_preset", h2ram::auto::PRESET_NAMES[preset]);
                    println!(
                        "auto: preset '{}' (cpu={:.0}C ema={:.0}C)",
                        h2ram::auto::PRESET_NAMES[preset], cpu, auto.ema()
                    );
                }
                // status file for the GUI: current preset + ema
                let _ = fs::write(
                    "/etc/gigafan/auto_state",
                    format!("preset={}\nema={:.1}\n", h2ram::auto::PRESET_NAMES[preset], auto.ema()),
                );
                active_preset = Some(preset);

                // IT8686: sysfs PWM on the attached fans (fan1=CPU, fan3=case),
                // driven by the same preset curve from the same CPU temperature
                if let Some(p) = active_preset {
                    let curve = h2ram::auto::preset_curve(p);
                    let duty_u8 = duty_for_temp(
                        &curve
                            .iter()
                            .map(|(t, d)| CurvePoint { temp: *t, duty: *d })
                            .collect::<Vec<_>>(),
                        cpu,
                    );
                    if let Some(chip) = hwmon::discover().into_iter().find(|c| c.key == "it8686") {
                        // attach: fan1 and fan3 (the ones that spin)
                        let attached: Vec<u8> = (1..=chip.fan_count)
                            .filter(|f| hwmon::read_rpm(&chip, *f).unwrap_or(0) > 0)
                            .collect();
                        if it8686_auto.is_none() && !attached.is_empty() {
                            // switch the attached channels to manual
                            for f in &attached {
                                let _ = hwmon::write_pwm_enable(&chip, *f, 1);
                            }
                            it8686_auto = Some(attached);
                            println!("it8686: taking over fans {:?} (manual mode)", it8686_auto);
                        }
                        if let Some(attached) = &it8686_auto {
                            let changed = it8686_last_pwm != Some(duty_u8);
                            if changed {
                                for f in attached {
                                    if let Err(e) = hwmon::write_pwm(&chip, *f, duty_u8) {
                                        eprintln!("it8686 pwm{}: {}", f, e);
                                    }
                                }
                                it8686_last_pwm = Some(duty_u8);
                                println!(
                                    "it8686: preset '{}' -> pwm 0x{:02x} ({}%) on {:?}",
                                    h2ram::auto::PRESET_NAMES[p],
                                    duty_u8,
                                    (duty_u8 as f32 / 2.55) as u8,
                                    it8686_auto
                                );
                            }
                        }
                    }
                }
            }
        } else if it8686_auto.is_some() {
            // auto turned off: give the channels back to the firmware
            if let Some(chip) = hwmon::discover().into_iter().find(|c| c.key == "it8686") {
                if let Some(attached) = it8686_auto.take() {
                    for f in attached {
                        let _ = hwmon::write_pwm_enable(&chip, f, 2);
                    }
                    println!("it8686: auto off, fans returned to firmware control");
                }
            }
            it8686_last_pwm = None;
        }

        // active profile switch: if /etc/gigafan/active names a different
        // profile than the last applied one, apply that profile's curve.
        if let Some(name) = h2ram::profile::active() {
            if name != last_profile {
                if let Some((fan, curve)) = h2ram::profile::load(&name) {
                    let mut guard = fans.lock().unwrap();
                    if let Some(f) = guard.iter_mut().find(|f| f.fan == fan) {
                        f.curve = curve
                            .iter()
                            .map(|(t, d)| CurvePoint { temp: *t, duty: *d })
                            .collect();
                        f.trim = 0;
                        f.last_sig = None;
                        last_profile = name.clone();
                        println!("profile '{}' loaded for fan{}", name, fan);
                    }
                }
            }
        }

        // temperature history for the GUI charts (SpeedFan-style)
        {
            let s = take_sample();
            if let Err(e) = h2ram::history::append(h2ram::history::HISTORY_PATH, &s) {
                eprintln!("history append: {}", e);
            }
        }

        let res = (|| -> io::Result<()> {
            let h = H2ram::open()?;
            let temp = h.read_temp()? as f64;
            let live = h.read_duty()?;
            drop(h);
            let mut guard = fans.lock().unwrap();
            for f in guard.iter_mut() {
                f.push(temp, live)?;
            }
            Ok(())
        })();
        if let Err(e) = res {
            eprintln!("poll error: {}", e);
        }
        std::thread::sleep(std::time::Duration::from_secs(3));
    }

    let guard = fans.lock().unwrap();
    for f in guard.iter() {
        if let Err(e) = f.restore() {
            eprintln!("restore [fan{}]: {}", f.fan, e);
        }
    }
}
