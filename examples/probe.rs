// 诊断工具：从指定设备采集若干秒并每秒打印 RMS 电平
// 用法: abprobe.exe "<设备名子串>" <loopback 0|1> <秒数>
use std::collections::VecDeque;
use std::time::{Duration, Instant};
use wasapi::*;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let name = args.get(1).cloned().unwrap_or_else(|| "CABLE Output".into());
    let loopback = args.get(2).map(|s| s == "1").unwrap_or(false);
    let secs: u64 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(5);

    initialize_mta().ok();
    let en = DeviceEnumerator::new().expect("enumerator");
    let dir = if loopback { Direction::Render } else { Direction::Capture };
    let coll = en.get_device_collection(dir).expect("collection");
    let n = coll.get_nbr_devices().unwrap_or(0);
    let mut device = None;
    let mut names = Vec::new();
    for i in 0..n {
        let d = coll.get_device_at_index(i).unwrap();
        let nm = d.get_friendlyname().unwrap_or_default();
        if nm.to_lowercase().contains(&name.to_lowercase()) && device.is_none() {
            device = Some(d);
        }
        names.push(nm);
    }
    let Some(device) = device else {
        println!("找不到设备 '{name}'，可用: {names:?}");
        std::process::exit(1);
    };
    println!("打开设备: {}", device.get_friendlyname().unwrap_or_default());
    let mut client = device.get_iaudioclient().expect("client");
    let format = WaveFormat::new(32, 32, SampleType::Float, 48000, 2, None);
    let (def_time, _min_time) = client.get_device_period().expect("period");
    let mode = StreamMode::EventsShared { autoconvert: true, buffer_duration_hns: def_time };
    client.initialize_client(&format, Direction::Capture, mode, None).expect("init");
    let h = client.set_get_eventhandle().expect("event");
    let cap = client.get_audiocaptureclient().expect("capture client");
    client.start_stream().expect("start");
    let mut dq: VecDeque<u8> = VecDeque::new();
    let start = Instant::now();
    let mut eg = 0f64;
    let mut cnt = 0u64;
    let mut last = Instant::now();
    let mut sec = 0;
    loop {
        let _ = h.wait_for_event(200);
        let before = dq.len();
        if cap.read_from_device_to_deque(&mut dq).is_err() || dq.len() == before {
            // no data
        }
        while dq.len() >= 4 {
            let mut b = [0u8; 4];
            for k in 0..4 { b[k] = dq.pop_front().unwrap(); }
            let f = f32::from_le_bytes(b);
            eg += (f as f64) * (f as f64);
            cnt += 1;
        }
        if last.elapsed() >= Duration::from_secs(1) {
            let rms = if cnt > 0 { (eg / cnt as f64).sqrt() } else { 0.0 };
            sec += 1;
            println!("第{sec}秒 rms={rms:.4} 采样={cnt}");
            last = Instant::now();
            eg = 0.0;
            cnt = 0;
            if last.duration_since(start) >= Duration::from_secs(secs + 1) {
                break;
            }
        }
        if start.elapsed() >= Duration::from_secs(secs + 1) {
            break;
        }
    }
    let _ = client.stop_stream();
}