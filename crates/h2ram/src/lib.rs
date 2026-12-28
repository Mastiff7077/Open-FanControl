//! Low-level H2RAM access and SmartFan curve math for ITE chips
//! (IT8790/IT8792) on Gigabyte AMD boards.
//!
//! The kernel module `h2ram` exposes the 4 KiB H2RAM window as /dev/h2ram
//! with two ioctls:
//!   H2RAM_RD (_IOWR('H', 1, struct h2ram_rw))  - read one byte
//!   H2RAM_WR (_IOW ('H', 2, struct h2ram_rw))  - write one byte (whitelisted)
//!
//! Register map (EC space base 0x900 in the window):
//!   0x904        EC temperature (degC, live)
//!   0x913        live duty (0-255, read-only for us - EC writes it)
//!   0x947        SmartFan feature control (toggle 0 -> 1 to reload curves)
//!   0x950/60/70  FAN1/2/3 config bodies:
//!     +0 sensor index        +1 fan stop offset (threshold = tstart+off+1)
//!     +2 tstart (degC)       +3 tfull (degC)
//!     +4 startpwm (0-255)    +5 slope (EC units)
//!     +6..+11 three extra vectors (temp, slope)

use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::io::AsRawFd;

pub mod profile;
pub mod hwmon;
pub mod auto;
pub mod history;

pub const DEV_PATH: &str = "/dev/h2ram";

pub const EC_TEMP: u16 = 0x904;
pub const LIVE_DUTY: u16 = 0x913;
pub const FEATURE: u16 = 0x947;

pub const BODY_FAN1: u16 = 0x950;
pub const BODY_FAN2: u16 = 0x960;
pub const BODY_FAN3: u16 = 0x970;

/// EC slope unit divisor, calibrated on IT8792:
/// duty delta = slope_reg / SLOPE_DIV * delta_temp
pub const SLOPE_DIV: f64 = 12.0;

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct H2ramRw {
    offset: u16,
    value: u8,
    reserved: u8,
}

const IOC_DIR_WRITE: u32 = 1;
const IOC_DIR_READ_WRITE: u32 = 3;
const IOC_SIZE_SHIFT: u32 = 16;
const IOC_TYPE_SHIFT: u32 = 8;

const fn ioc(dir: u32, ty: u8, nr: u8, size: usize) -> u32 {
    (dir << 30) | ((size as u32) << IOC_SIZE_SHIFT) | ((ty as u32) << IOC_TYPE_SHIFT) | (nr as u32)
}

const H2RAM_RD: u32 = ioc(IOC_DIR_READ_WRITE, b'H', 1, std::mem::size_of::<H2ramRw>());
const H2RAM_WR: u32 = ioc(IOC_DIR_WRITE, b'H', 2, std::mem::size_of::<H2ramRw>());

pub struct H2ram {
    file: File,
}

impl H2ram {
    pub fn open() -> io::Result<Self> {
        let file = OpenOptions::new().read(true).write(true).open(DEV_PATH)?;
        Ok(Self { file })
    }

    pub fn read(&self, offset: u16) -> io::Result<u8> {
        let mut rw = H2ramRw { offset, value: 0, reserved: 0 };
        let rc = unsafe {
            libc::ioctl(self.file.as_raw_fd(), H2RAM_RD as libc::c_ulong, &mut rw as *mut H2ramRw)
        };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(rw.value)
    }

    pub fn write(&self, offset: u16, value: u8) -> io::Result<()> {
        let mut rw = H2ramRw { offset, value, reserved: 0 };
        let rc = unsafe {
            libc::ioctl(self.file.as_raw_fd(), H2RAM_WR as libc::c_ulong, &mut rw as *mut H2ramRw)
        };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn read_temp(&self) -> io::Result<u8> {
        self.read(EC_TEMP)
    }

    pub fn read_duty(&self) -> io::Result<u8> {
        self.read(LIVE_DUTY)
    }

    /// Toggle the SmartFan feature control: 0, short delay, 1.
    /// This makes the EC reload its curve from H2RAM.
    pub fn apply(&self) -> io::Result<()> {
        self.write(FEATURE, 0)?;
        std::thread::sleep(std::time::Duration::from_millis(20));
        self.write(FEATURE, 1)
    }
}

/// One fan's SmartGuardian config body (12 bytes at BODY_FANx).
#[derive(Debug, Clone, PartialEq)]
pub struct FanBody {
    pub sensor: u8,
    pub fanoff: u8,
    pub tstart: u8,
    pub tfull: u8,
    pub startpwm: u8,
    pub slope: u8,
    /// three extra (temp, slope) vectors
    pub extra: [(u8, u8); 3],
}

impl FanBody {
    pub fn read(h: &H2ram, base: u16) -> io::Result<Self> {
        let mut b = [0u8; 12];
        for (i, v) in b.iter_mut().enumerate() {
            *v = h.read(base + i as u16)?;
        }
        Ok(Self {
            sensor: b[0],
            fanoff: b[1],
            tstart: b[2],
            tfull: b[3],
            startpwm: b[4],
            slope: b[5],
            extra: [(b[6], b[7]), (b[8], b[9]), (b[10], b[11])],
        })
    }

    pub fn write(&self, h: &H2ram, base: u16) -> io::Result<()> {
        h.write(base, self.sensor)?;
        h.write(base + 1, self.fanoff)?;
        h.write(base + 2, self.tstart)?;
        h.write(base + 3, self.tfull)?;
        h.write(base + 4, self.startpwm)?;
        h.write(base + 5, self.slope)?;
        for (i, (t, s)) in self.extra.iter().enumerate() {
            h.write(base + 6 + 2 * i as u16, *t)?;
            h.write(base + 7 + 2 * i as u16, *s)?;
        }
        Ok(())
    }
}

/// A point of a user-visible fan curve: (temperature °C, duty %).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CurvePoint {
    pub temp: f64,
    pub duty: f64,
}

/// Convert a 2-4 point curve into an EC FanBody.
///
/// EC math (empirically verified): duty rises by slope/12 duty units per °C
/// within a segment; the fan stops below tstart+fanoff+1.
pub fn curve_to_body(points: &[CurvePoint], sensor: u8) -> Result<FanBody, String> {
    if points.len() < 2 || points.len() > 4 {
        return Err("curve needs 2 to 4 points".into());
    }
    let mut pts: Vec<CurvePoint> = points.to_vec();
    pts.sort_by(|a, b| a.temp.partial_cmp(&b.temp).unwrap());
    for w in pts.windows(2) {
        if w[1].temp <= w[0].temp {
            return Err("temperatures must be strictly ascending".into());
        }
    }

    let t0 = pts[0].temp;
    let pwm0 = (pts[0].duty / 100.0 * 255.0).round().clamp(0.0, 255.0) as u8;

    let mut slopes: Vec<u8> = Vec::new();
    for w in pts.windows(2) {
        let dpwm = (w[1].duty - w[0].duty) / 100.0 * 255.0;
        let dt = (w[1].temp - w[0].temp).max(0.5);
        let s = (dpwm * SLOPE_DIV / dt).round().clamp(1.0, 255.0) as u8;
        slopes.push(s);
    }
    let tail = (slopes[slopes.len() - 1] as u16 * 2).min(255) as u8;

    let mut starts: Vec<u8> = pts[1..].iter().map(|p| p.temp.round() as u8).collect();
    let last = (pts[pts.len() - 1].temp.round() as i32).min(240) as u8;
    while starts.len() < 3 {
        starts.push(last.saturating_add(5 * (starts.len() as u8 + 1)));
    }
    let mut sl: Vec<u8> = slopes[1..].to_vec();
    while sl.len() < 3 {
        sl.push(tail);
    }

    Ok(FanBody {
        sensor,
        fanoff: 0,
        tstart: t0.round() as u8,
        tfull: last,
        startpwm: pwm0,
        slope: slopes[0],
        extra: [(starts[0], sl[0]), (starts[1], sl[1]), (starts[2], sl[2])],
    })
}

/// Target duty (0-255) for a temperature on the user curve (linear interp).
pub fn duty_for_temp(points: &[CurvePoint], temp: f64) -> u8 {
    let mut pts = points.to_vec();
    pts.sort_by(|a, b| a.temp.partial_cmp(&b.temp).unwrap());
    if temp <= pts[0].temp {
        return (pts[0].duty / 100.0 * 255.0).round() as u8;
    }
    for w in pts.windows(2) {
        if temp <= w[1].temp {
            let frac = (temp - w[0].temp) / (w[1].temp - w[0].temp);
            let d = w[0].duty + frac * (w[1].duty - w[0].duty);
            return (d / 100.0 * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    (pts[pts.len() - 1].duty / 100.0 * 255.0).round().clamp(0.0, 255.0) as u8
}
