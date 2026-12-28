use h2ram::*;

fn main() {
    let h = H2ram::open().expect("open /dev/h2ram");
    let t = h.read_temp().expect("temp");
    let d = h.read_duty().expect("duty");
    println!("EC temp={}C live_duty=0x{:02x}", t, d);
    for (i, base) in [BODY_FAN1, BODY_FAN2, BODY_FAN3].iter().enumerate() {
        let b = FanBody::read(&h, *base).expect("body");
        println!(
            "FAN{}: sensor={} fanoff={} tstart={} tfull={} startpwm={} slope={} extra={:?}",
            i + 1, b.sensor, b.fanoff, b.tstart, b.tfull, b.startpwm, b.slope, b.extra
        );
    }
    let pts = [
        CurvePoint { temp: 45.0, duty: 25.0 },
        CurvePoint { temp: 60.0, duty: 50.0 },
        CurvePoint { temp: 80.0, duty: 100.0 },
    ];
    println!("duty@55C on curve = {}", duty_for_temp(&pts, 55.0));
    let body = curve_to_body(&pts, 8).unwrap();
    println!("body from curve: {:?}", body);
}
