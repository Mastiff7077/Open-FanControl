//! gigafan-cli - command line access to the IT8792 SmartFan bodies.
//!
//!   gigafan show                 show all fans and the live state
//!   gigafan set N field=value..  change fields of FAN N's body and apply
//!   gigafan apply                tell the EC to reload its curve
//!
//! Fields: sensor fanoff tstart tfull startpwm slope
//!         e.g. gigafan set 3 startpwm=100 slope=40

use h2ram::*;

fn usage() -> ! {
    eprintln!("usage: gigafan show | set <1-3> <field>=<value>... | apply");
    std::process::exit(2);
}

fn body_for(fan: u8) -> u16 {
    match fan {
        1 => BODY_FAN1,
        2 => BODY_FAN2,
        3 => BODY_FAN3,
        _ => {
            eprintln!("fan must be 1..3");
            std::process::exit(2);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        usage();
    }
    match args[0].as_str() {
        "show" => show(),
        "set" => set(&args[1..]),
        "apply" => apply(),
        _ => usage(),
    }
}

fn show() {
    let h = match H2ram::open() {
        Ok(h) => h,
        Err(e) => {
            eprintln!("cannot open {}: {}", DEV_PATH, e);
            std::process::exit(1);
        }
    };
    let temp = h.read_temp().unwrap_or(255);
    let duty = h.read_duty().unwrap_or(255);
    println!("EC temp = {}C   live duty = 0x{:02x} ({}%)", temp, duty, duty as f32 / 2.55);
    for (fan, base) in [(1u8, BODY_FAN1), (2, BODY_FAN2), (3, BODY_FAN3)] {
        match FanBody::read(&h, base) {
            Ok(b) => println!(
                "FAN{}: sensor={} fanoff={} tstart={}C tfull={}C startpwm={} slope={} extra={:?}",
                fan, b.sensor, b.fanoff, b.tstart, b.tfull, b.startpwm, b.slope, b.extra
            ),
            Err(e) => println!("FAN{}: read error: {}", fan, e),
        }
    }
}

fn set(args: &[String]) {
    if args.len() < 2 {
        usage();
    }
    let fan: u8 = args[0].parse().unwrap_or_else(|_| usage());
    let base = body_for(fan);
    let h = H2ram::open().unwrap_or_else(|e| {
        eprintln!("cannot open {}: {}", DEV_PATH, e);
        std::process::exit(1);
    });
    let mut b = FanBody::read(&h, base).unwrap_or_else(|e| {
        eprintln!("read failed: {}", e);
        std::process::exit(1);
    });

    for kv in &args[1..] {
        let Some((k, v)) = kv.split_once('=') else { usage() };
        let v: u8 = v.parse().unwrap_or_else(|_| {
            eprintln!("{} must be 0..255", k);
            std::process::exit(2);
        });
        match k {
            "sensor" => b.sensor = v,
            "fanoff" => b.fanoff = v,
            "tstart" => b.tstart = v,
            "tfull" => b.tfull = v,
            "startpwm" => b.startpwm = v,
            "slope" => b.slope = v,
            _ => usage(),
        }
    }
    if let Err(e) = b.write(&h, base) {
        eprintln!("write failed: {}", e);
        std::process::exit(1);
    }
    if let Err(e) = h.apply() {
        eprintln!("apply failed: {}", e);
        std::process::exit(1);
    }
    println!("FAN{}: set and applied", fan);
}

fn apply() {
    let h = H2ram::open().unwrap_or_else(|e| {
        eprintln!("cannot open {}: {}", DEV_PATH, e);
        std::process::exit(1);
    });
    if let Err(e) = h.apply() {
        eprintln!("apply failed: {}", e);
        std::process::exit(1);
    }
    println!("EC curve reload triggered");
}
