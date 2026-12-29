// AudioBridge 音频引擎：配置读写、采集/发送/接收/播放线程、状态与日志
use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::net::{SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wasapi::*;

pub const RATE: usize = 48_000;
pub const CH: usize = 2;
pub const FRAMES_PER_PACKET: usize = 480; // 10 ms
const MAGIC: &[u8; 4] = b"ABRG";

static LOG_FILE: OnceLock<Mutex<std::fs::File>> = OnceLock::new();
static LOG_RING: OnceLock<Mutex<VecDeque<String>>> = OnceLock::new();
static RING: OnceLock<Mutex<VecDeque<f32>>> = OnceLock::new();

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn ring() -> &'static Mutex<VecDeque<String>> {
    LOG_RING.get_or_init(|| Mutex::new(VecDeque::with_capacity(256)))
}

fn audio_ring() -> &'static Mutex<VecDeque<f32>> {
    RING.get_or_init(|| Mutex::new(VecDeque::with_capacity(RATE * CH / 2 + 1024)))
}

pub fn init_log(dir: &Path) {
    let path = dir.join("bridge.log");
    if let Ok(md) = fs::metadata(&path) {
        if md.len() > 2 * 1024 * 1024 {
            let _ = fs::remove_file(&path);
        }
    }
    if let Ok(f) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = LOG_FILE.set(Mutex::new(f));
    }
}

/// 写一行日志：同时进文件、内存环形缓冲（给界面显示）
pub fn log_line(msg: &str) {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let hh = (secs / 3600) % 24;
    let mm = (secs / 60) % 60;
    let ss = secs % 60;
    let line = format!("{hh:02}:{mm:02}:{ss:02} {msg}");
    if let Some(m) = LOG_FILE.get() {
        if let Ok(mut f) = m.lock() {
            let _ = writeln!(f, "{}", line);
            let _ = f.flush();
        }
    }
    if let Ok(mut r) = ring().lock() {
        if r.len() >= 200 {
            r.pop_front();
        }
        r.push_back(line);
    }
}

pub fn recent_logs() -> Vec<String> {
    ring().lock().map(|r| r.iter().cloned().collect()).unwrap_or_default()
}

// ───────────────────────────── 配置 ─────────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub role: String, // "laptop" | "desktop"
    pub peer: String,
    pub port: u16,
    pub loopback_device: String,
    pub mic_render_device: String,
    pub mic_capture_device: String,
    pub speaker_device: String,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            role: "laptop".into(),
            peer: String::new(),
            port: 6980,
            loopback_device: String::new(),
            mic_render_device: String::new(),
            mic_capture_device: String::new(),
            speaker_device: String::new(),
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Config, String> {
        let text = fs::read_to_string(path).map_err(|e| format!("读取配置失败: {e}"))?;
        let mut cfg = Config::default();
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else { continue };
            let k = k.trim();
            let v = v.trim().trim_matches('"').to_string();
            match k {
                "role" => cfg.role = v,
                "peer" => cfg.peer = v,
                "port" => cfg.port = v.parse().map_err(|_| format!("端口无效: {v}"))?,
                "loopback_device" => cfg.loopback_device = v,
                "mic_render_device" => cfg.mic_render_device = v,
                "mic_capture_device" => cfg.mic_capture_device = v,
                "speaker_device" => cfg.speaker_device = v,
                _ => {}
            }
        }
        if cfg.role != "laptop" && cfg.role != "desktop" {
            return Err(format!("role 必须是 laptop 或 desktop，当前: {}", cfg.role));
        }
        Ok(cfg)
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let text = format!(
            "role = {}\npeer = {}\nport = {}\nloopback_device = {}\nmic_render_device = {}\nmic_capture_device = {}\nspeaker_device = {}\n",
            self.role,
            self.peer.trim(),
            self.port,
            self.loopback_device.trim(),
            self.mic_render_device.trim(),
            self.mic_capture_device.trim(),
            self.speaker_device.trim()
        );
        fs::write(path, text).map_err(|e| format!("写入配置失败: {e}"))
    }

    /// 校验当前角色需要的字段是否填全
    pub fn validate(&self) -> Result<(), String> {
        if self.peer.trim().is_empty() {
            return Err("请填写对端电脑的 IP 地址".into());
        }
        if self.peer.trim().parse::<std::net::Ipv4Addr>().is_err() {
            return Err("对端 IP 格式不对，应类似 192.168.1.100".into());
        }
        if self.port == 0 {
            return Err("端口不能为 0".into());
        }
        if self.role == "laptop" {
            if self.loopback_device.trim().is_empty() {
                return Err("请选择“系统声音来源”设备".into());
            }
            if self.mic_render_device.trim().is_empty() {
                return Err("请选择“麦克风输出通道”设备".into());
            }
        } else {
            if self.mic_capture_device.trim().is_empty() {
                return Err("请选择“物理麦克风”设备".into());
            }
            if self.speaker_device.trim().is_empty() {
                return Err("请选择“扬声器”设备".into());
            }
        }
        Ok(())
    }
}

// ───────────────────────────── 设备枚举 ─────────────────────────────

fn list_devices(dir: Direction) -> Vec<String> {
    let mut out = Vec::new();
    if initialize_mta().is_err() {
        return out;
    }
    if let Ok(en) = DeviceEnumerator::new() {
        if let Ok(coll) = en.get_device_collection(dir) {
            if let Ok(n) = coll.get_nbr_devices() {
                for i in 0..n {
                    if let Ok(d) = coll.get_device_at_index(i) {
                        if let Ok(name) = d.get_friendlyname() {
                            out.push(name);
                        }
                    }
                }
            }
        }
    }
    out
}

/// 列出当前可见的播放设备（在独立线程里做 COM 初始化，避免影响界面线程）
pub fn render_devices() -> Vec<String> {
    thread::spawn(|| list_devices(Direction::Render)).join().unwrap_or_default()
}

/// 列出当前可见的录音设备
pub fn capture_devices() -> Vec<String> {
    thread::spawn(|| list_devices(Direction::Capture)).join().unwrap_or_default()
}

fn pick_device(
    en: &DeviceEnumerator,
    dir: Direction,
    needle: &str,
) -> Result<Device, Box<dyn std::error::Error>> {
    let coll = en.get_device_collection(dir)?;
    let n = coll.get_nbr_devices()?;
    let mut names: Vec<String> = Vec::new();
    let low = needle.to_lowercase();
    for i in 0..n {
        let d = coll.get_device_at_index(i)?;
        let name = d.get_friendlyname().unwrap_or_default();
        if name.to_lowercase().contains(&low) {
            return Ok(d);
        }
        names.push(name);
    }
    Err(format!("找不到设备 '{needle}'，当前可用: {names:?}").into())
}

// ───────────────────────────── 运行状态 ─────────────────────────────

pub struct Shared {
    pub tx_rms: AtomicU32,   // 本机发出的音频（采集端）
    pub rx_rms: AtomicU32,   // 本机收到的音频（收包端）
    pub last_tx_ms: AtomicU64,
    pub last_rx_ms: AtomicU64,
    pub tx_pkts: AtomicU64,  // 累计发包数
    pub rx_pkts: AtomicU64,  // 累计收包数
    pub fatal: Mutex<Option<String>>,
}

impl Shared {
    fn new() -> Self {
        Shared {
            tx_rms: AtomicU32::new(0f32.to_bits()),
            rx_rms: AtomicU32::new(0f32.to_bits()),
            last_tx_ms: AtomicU64::new(0),
            last_rx_ms: AtomicU64::new(0),
            tx_pkts: AtomicU64::new(0),
            rx_pkts: AtomicU64::new(0),
            fatal: Mutex::new(None),
        }
    }
    pub fn tx_level(&self) -> f32 {
        f32::from_bits(self.tx_rms.load(Ordering::Relaxed))
    }
    pub fn rx_level(&self) -> f32 {
        f32::from_bits(self.rx_rms.load(Ordering::Relaxed))
    }
    fn set_fatal(&self, msg: String) {
        *self.fatal.lock().unwrap() = Some(msg);
    }
    pub fn fatal_msg(&self) -> Option<String> {
        self.fatal.lock().unwrap().clone()
    }
}

pub struct Engine {
    pub cfg: Config,
    pub shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
    handles: Vec<JoinHandle<()>>,
}

impl Engine {
    pub fn start(cfg: Config) -> Engine {
        let shared = Arc::new(Shared::new());
        let stop = Arc::new(AtomicBool::new(false));
        let mut handles: Vec<JoinHandle<()>> = Vec::new();
        let mut engine = Engine { cfg: cfg.clone(), shared: shared.clone(), stop: stop.clone(), handles: Vec::new() };

        let peer: SocketAddr = match format!("{}:{}", cfg.peer.trim(), cfg.port).parse() {
            Ok(a) => a,
            Err(e) => {
                engine.shared.set_fatal(format!("对端地址无效: {e}"));
                return engine;
            }
        };
        let sock = match UdpSocket::bind(format!("0.0.0.0:{}", cfg.port)) {
            Ok(s) => Arc::new(s),
            Err(e) => {
                engine.shared.set_fatal(format!("端口 {} 被占用或无法绑定: {e}", cfg.port));
                return engine;
            }
        };
        let _ = sock.set_read_timeout(Some(Duration::from_millis(200)));
        audio_ring().lock().unwrap().clear();

        log_line(&format!(
            "=== 启动引擎（{}） ===",
            if cfg.role == "laptop" { "笔记本" } else { "台式机" }
        ));

        if cfg.role == "laptop" {
            // 收台式机麦克风（tag 2）→ 播到虚拟麦克风渲染端（如 CABLE Input）
            {
                let (s, st, r) = (sock.clone(), stop.clone(), shared.clone());
                handles.push(thread::spawn(move || {
                    supervise("recv-mic", &st, &r, || recv_worker(&s, 2, &st, &r));
                }));
            }
            // 系统声音回环（tag 1）→ 发台式机
            {
                let (s, st, r) = (sock.clone(), stop.clone(), shared.clone());
                let dev = cfg.loopback_device.clone();
                handles.push(thread::spawn(move || {
                    supervise("cap-sys", &st, &r, || capture_worker(&dev, true, 1, &s, peer, &st, &r));
                }));
            }
            // 播麦克风到虚拟麦克风渲染端
            {
                let (st, r) = (stop.clone(), shared.clone());
                let dev = cfg.mic_render_device.clone();
                handles.push(thread::spawn(move || {
                    supervise("render-mic", &st, &r, || render_worker(&dev, &st, &r));
                }));
            }
        } else {
            // 收笔记本系统声音（tag 1）→ 播到音箱
            {
                let (s, st, r) = (sock.clone(), stop.clone(), shared.clone());
                handles.push(thread::spawn(move || {
                    supervise("recv-sys", &st, &r, || recv_worker(&s, 1, &st, &r));
                }));
            }
            // 物理麦克风（tag 2）→ 发笔记本
            {
                let (s, st, r) = (sock.clone(), stop.clone(), shared.clone());
                let dev = cfg.mic_capture_device.clone();
                handles.push(thread::spawn(move || {
                    supervise("cap-mic", &st, &r, || capture_worker(&dev, false, 2, &s, peer, &st, &r));
                }));
            }
            // 播笔记本声音到音箱
            {
                let (st, r) = (stop.clone(), shared.clone());
                let dev = cfg.speaker_device.clone();
                handles.push(thread::spawn(move || {
                    supervise("render-spk", &st, &r, || render_worker(&dev, &st, &r));
                }));
            }
        }
        engine.handles = handles;
        engine
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        for h in self.handles.drain(..) {
            let _ = h.join();
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop();
    }
}

// ───────────────────────────── 音频线程 ─────────────────────────────

/// 监督线程：worker 出错后 2 秒自动重启，直到 stop 置位
fn supervise<F>(name: &'static str, stop: &Arc<AtomicBool>, shared: &Arc<Shared>, mut f: F)
where
    F: FnMut() -> Result<(), Box<dyn std::error::Error>>,
{
    while !stop.load(Ordering::Relaxed) {
        if let Err(e) = f() {
            if !stop.load(Ordering::Relaxed) {
                log_line(&format!("[{name}] 出错: {e}"));
            }
        }
        for _ in 0..20 {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        if stop.load(Ordering::Relaxed) {
            break;
        }
    }
    let _ = shared;
}

fn capture_worker(
    device_name: &str,
    loopback: bool,
    tag: u8,
    sock: &Arc<UdpSocket>,
    peer: SocketAddr,
    stop: &Arc<AtomicBool>,
    shared: &Shared,
) -> Result<(), Box<dyn std::error::Error>> {
    initialize_mta().ok()?;
    let en = DeviceEnumerator::new()?;
    let dir = if loopback { Direction::Render } else { Direction::Capture };
    let device = pick_device(&en, dir, device_name)?;
    log_line(&format!(
        "[cap tag={tag}] 打开设备: {} (loopback={loopback})",
        device.get_friendlyname().unwrap_or_default()
    ));
    let mut client = device.get_iaudioclient()?;
    let format = WaveFormat::new(32, 32, SampleType::Float, RATE, CH, None);
    let (def_time, _min_time) = client.get_device_period()?;
    let mode = StreamMode::EventsShared {
        autoconvert: true,
        buffer_duration_hns: def_time,
    };
    client.initialize_client(&format, Direction::Capture, mode, None)?;
    let h = client.set_get_eventhandle()?;
    let cap = client.get_audiocaptureclient()?;
    client.start_stream()?;

    let mut dq: VecDeque<u8> = VecDeque::with_capacity(1 << 16);
    // 复用一个包缓冲，避免每秒 100 次堆分配造成内存抖动/工作集膨胀
    let mut pkt: Vec<u8> = Vec::with_capacity(12 + FRAMES_PER_PACKET * CH * 2);
    let mut seq: u32 = 0;
    let mut last_stat = std::time::Instant::now();
    while !stop.load(Ordering::Relaxed) {
        let _ = h.wait_for_event(200);
        loop {
            let before = dq.len();
            if cap.read_from_device_to_deque(&mut dq).is_err() {
                break;
            }
            if dq.len() == before {
                break;
            }
        }
        while dq.len() >= FRAMES_PER_PACKET * CH * 4 {
            pkt.clear();
            pkt.extend_from_slice(MAGIC);
            pkt.push(tag);
            pkt.extend_from_slice(&[0u8, 0, 0]);
            pkt.extend_from_slice(&seq.to_le_bytes());
            let mut energy = 0f64;
            for _ in 0..FRAMES_PER_PACKET * CH {
                let mut b = [0u8; 4];
                for k in 0..4 {
                    b[k] = dq.pop_front().unwrap();
                }
                let f = f32::from_le_bytes(b);
                energy += (f as f64) * (f as f64);
                let s = (f.clamp(-1.0, 1.0) * 32767.0) as i16;
                pkt.extend_from_slice(&s.to_le_bytes());
            }
            let _ = sock.send_to(&pkt, peer);
            seq = seq.wrapping_add(1);
            shared.tx_pkts.fetch_add(1, Ordering::Relaxed);
            let rms = (energy / (FRAMES_PER_PACKET * CH) as f64).sqrt() as f32;
            shared.tx_rms.store(rms.to_bits(), Ordering::Relaxed);
            shared.last_tx_ms.store(now_ms(), Ordering::Relaxed);
        }
        if last_stat.elapsed() >= Duration::from_secs(30) {
            log_line(&format!(
                "[cap tag={tag}] 发送中，累计 {} 包，当前电平 {:.4}",
                shared.tx_pkts.load(Ordering::Relaxed),
                shared.tx_level()
            ));
            last_stat = std::time::Instant::now();
        }
    }
    Ok(())
}

fn render_worker(
    device_name: &str,
    stop: &Arc<AtomicBool>,
    _shared: &Shared,
) -> Result<(), Box<dyn std::error::Error>> {
    initialize_mta().ok()?;
    let en = DeviceEnumerator::new()?;
    let device = pick_device(&en, Direction::Render, device_name)?;
    log_line(&format!(
        "[render] 打开设备: {}",
        device.get_friendlyname().unwrap_or_default()
    ));
    let mut client = device.get_iaudioclient()?;
    let format = WaveFormat::new(32, 32, SampleType::Float, RATE, CH, None);
    let (def_time, _min_time) = client.get_device_period()?;
    let mode = StreamMode::EventsShared {
        autoconvert: true,
        buffer_duration_hns: def_time,
    };
    client.initialize_client(&format, Direction::Render, mode, None)?;
    let h = client.set_get_eventhandle()?;
    let rend = client.get_audiorenderclient()?;
    client.start_stream()?;

    let ring = audio_ring();
    // 复用输出缓冲，避免每次填充都重新分配
    let mut dq: VecDeque<u8> = VecDeque::new();
    while !stop.load(Ordering::Relaxed) {
        if h.wait_for_event(200).is_err() {
            thread::sleep(Duration::from_millis(2));
        }
        let space = client.get_available_space_in_frames()?;
        if space == 0 {
            continue;
        }
        dq.clear();
        {
            let mut r = ring.lock().unwrap();
            for _ in 0..space as usize * CH {
                let f = r.pop_front().unwrap_or(0.0);
                dq.extend(f.to_le_bytes());
            }
        }
        rend.write_to_device_from_deque(space as usize, &mut dq, None)?;
    }
    Ok(())
}

fn recv_worker(
    sock: &Arc<UdpSocket>,
    tag_expect: u8,
    stop: &Arc<AtomicBool>,
    shared: &Shared,
) -> Result<(), Box<dyn std::error::Error>> {
    // 一个 UDP 包约 2KB，4KB 足够，不再白占 64KB
    let mut buf = vec![0u8; 4096];
    let ring = audio_ring();
    while !stop.load(Ordering::Relaxed) {
        match sock.recv_from(&mut buf) {
            Ok((n, _from)) => {
                if n <= 12 || &buf[0..4] != MAGIC || buf[4] != tag_expect {
                    continue;
                }
                // 包大于 4KB 视为脏数据（正常 10ms 包约 1932 字节）
                // 包头: 4 magic + 1 tag + 3 保留 + 4 seq = 12 字节，之后才是采样数据
                let payload = &buf[12..n];
                let cnt = payload.len() / 2;
                let mut r = ring.lock().unwrap();
                let mut energy = 0f64;
                for i in 0..cnt {
                    let s = i16::from_le_bytes([payload[2 * i], payload[2 * i + 1]]);
                    let f = s as f32 / 32768.0;
                    energy += (f as f64) * (f as f64);
                    r.push_back(f);
                }
                let maxq = RATE * CH / 2; // 最多缓存 0.5 秒，超出丢最旧的降低延迟
                while r.len() > maxq {
                    r.pop_front();
                }
                if cnt > 0 {
                    let rms = (energy / cnt as f64).sqrt() as f32;
                    shared.rx_rms.store(rms.to_bits(), Ordering::Relaxed);
                }
                shared.rx_pkts.fetch_add(1, Ordering::Relaxed);
                shared.last_rx_ms.store(now_ms(), Ordering::Relaxed);
            }
            Err(e) => match e.kind() {
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => {}
                _ => {
                    thread::sleep(Duration::from_millis(5));
                }
            },
        }
    }
    Ok(())
}

pub fn config_path(exe_dir: &Path) -> PathBuf {
    exe_dir.join("config.txt")
}