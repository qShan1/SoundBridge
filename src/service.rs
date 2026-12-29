// AudioBridge 后台服务：无窗口常驻进程，负责音频引擎 + 本地控制端口（给配置窗口查询/重载用）
use crate::engine::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

pub const CTRL_PORT: u16 = 6981;

struct SvcState {
    engine: Option<Engine>,
    last_err: Option<String>,
}

/// 给配置窗口发命令并取回回复（本地 127.0.0.1 控制端口）
pub fn ctrl_send(cmd: &str) -> Option<String> {
    let addr = ([127, 0, 0, 1], CTRL_PORT).into();
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(400)).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(2000)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
    stream.write_all(cmd.as_bytes()).ok()?;
    stream.write_all(b"\n").ok()?;
    let mut out = String::new();
    let _ = stream.read_to_string(&mut out);
    Some(out)
}

/// 从界面的 exe 启动一个后台服务进程（无控制台窗口）
pub fn spawn_service(exe: &Path) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let _ = std::process::Command::new(exe)
        .arg("--service")
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}

pub fn run(exe_dir: PathBuf) {
    let local = std::env::var("LOCALAPPDATA")
        .map(|p| PathBuf::from(p).join("AudioBridge"))
        .unwrap_or_else(|_| exe_dir.clone());
    let _ = std::fs::create_dir_all(&local);
    init_log(&local);

    // 控制端口只能被一个服务实例绑定；已有实例在跑时直接退出
    let listener = match TcpListener::bind(("0.0.0.0", CTRL_PORT)) {
        Ok(l) => l,
        Err(_) => return,
    };
    let cfg_path = config_path(&exe_dir);
    let state = Arc::new(Mutex::new(SvcState { engine: None, last_err: None }));
    spawn_tray();
    spawn_trim();
    log_line("=== 后台服务启动 ===");
    reload(&state, &cfg_path);
    log_line("=== 后台服务就绪 ===");
    trim_working_set();

    for stream in listener.incoming() {
        let Ok(mut s) = stream else { continue };
        let st = state.clone();
        let cp = cfg_path.clone();
        thread::spawn(move || {
            let remote_ok = s.peer_addr().map(|a| a.ip().is_loopback()).unwrap_or(false);
            let _ = s.set_read_timeout(Some(Duration::from_millis(800)));
            let _ = s.set_write_timeout(Some(Duration::from_millis(800)));
            let mut line = String::new();
            {
                let mut r = BufReader::new(&s);
                if r.read_line(&mut line).is_err() {
                    return;
                }
            }
            match line.trim() {
                // 局域网内只回答发现探测，不接受任何控制命令
                "ping" => {
                    let _ = s.write_all(b"pong\n");
                    let _ = s.flush();
                    return;
                }
                _ if !remote_ok => {
                    let _ = s.write_all(b"denied\n");
                    let _ = s.flush();
                    return;
                }
                "status" => {
                    let txt = status_text(&st);
                    let _ = s.write_all(txt.as_bytes());
                }
                "logs" => {
                    let mut out = String::new();
                    for l in recent_logs() {
                        out.push_str("log=");
                        out.push_str(&l.replace('\n', " "));
                        out.push('\n');
                    }
                    let _ = s.write_all(out.as_bytes());
                }
                "reload" => {
                    let msg = reload(&st, &cp);
                    let _ = s.write_all(format!("ok\n{msg}\n").as_bytes());
                }
                "shutdown" => {
                    if let Ok(mut g) = st.lock() {
                        if let Some(mut e) = g.engine.take() {
                            e.stop();
                        }
                    }
                    log_line("=== 后台服务已退出（界面操作） ===");
                    let _ = s.write_all(b"bye\n");
                    let _ = s.flush();
                    std::process::exit(0);
                }
                _ => {
                    let _ = s.write_all("err\n未知命令\n".as_bytes());
                }
            }
            let _ = s.flush();
        });
    }
}

/// 重新读取配置并重启引擎；返回给界面的提示文本（"已应用" 表示成功）
fn reload(state: &Arc<Mutex<SvcState>>, cfg_path: &PathBuf) -> String {
    let mut g = state.lock().unwrap();
    if let Some(mut e) = g.engine.take() {
        e.stop();
    }
    g.last_err = None;
    let cfg = match Config::load(cfg_path) {
        Ok(c) => c,
        Err(e) => {
            g.last_err = Some(e.clone());
            return e;
        }
    };
    if let Err(e) = cfg.validate() {
        g.last_err = Some(e.clone());
        return e;
    }
    let e = Engine::start(cfg);
    let fatal = e.shared.fatal_msg();
    g.engine = Some(e);
    if let Some(m) = fatal {
        g.last_err = Some(m.clone());
        log_line(&format!("引擎启动失败: {m}"));
        m
    } else {
        "已应用".into()
    }
}

fn status_text(state: &Arc<Mutex<SvcState>>) -> String {
    let g = state.lock().unwrap();
    let mut out = String::from("running=1\n");
    match &g.engine {
        Some(e) => {
            let sh = &e.shared;
            let last = sh.last_rx_ms.load(Ordering::Relaxed);
            let connected = last > 0 && now_ms().saturating_sub(last) < 3000;
            out.push_str("engine=1\n");
            out.push_str(&format!("connected={}\n", if connected { 1 } else { 0 }));
            out.push_str(&format!("tx={:.6}\nrx={:.6}\n", sh.tx_level(), sh.rx_level()));
            out.push_str(&format!(
                "tx_pkts={}\nrx_pkts={}\n",
                sh.tx_pkts.load(Ordering::Relaxed),
                sh.rx_pkts.load(Ordering::Relaxed)
            ));
            out.push_str(&format!("fatal={}\n", sh.fatal_msg().unwrap_or_default()));
        }
        None => {
            out.push_str("engine=0\nconnected=0\ntx=0\nrx=0\ntx_pkts=0\nrx_pkts=0\n");
            out.push_str(&format!("fatal={}\n", g.last_err.clone().unwrap_or_else(|| "未配置".into())));
        }
    }
    for l in recent_logs().iter().rev().take(8).rev() {
        out.push_str(&format!("log={}\n", l.replace('\n', " ")));
    }
    out
}
// ───────────────────────────── 系统托盘（挂在低内存的后台服务进程里） ─────────────────────────────

fn spawn_ui(exe: &Path) {
    let _ = std::process::Command::new(exe).spawn();
}

fn make_tray_icon() -> tray_icon::Icon {
    let bytes: &[u8] = include_bytes!("../assets/icon256.png");
    let img = image::load_from_memory(bytes).expect("icon");
    let rgba = img
        .resize_exact(32, 32, image::imageops::FilterType::Lanczos3)
        .to_rgba8();
    tray_icon::Icon::from_rgba(rgba.into_raw(), 32, 32).expect("tray icon")
}

fn spawn_tray() {
    thread::spawn(|| {
        use tray_icon::menu::{Menu, MenuEvent, MenuItem};
        use tray_icon::{MouseButton, TrayIconBuilder, TrayIconEvent};
        let menu = Menu::new();
        let show = MenuItem::new("打开声桥设置", true, None);
        let quit = MenuItem::new("退出声桥（停止声音互通）", true, None);
        let _ = menu.append(&show);
        let _ = menu.append(&quit);
        let show_id = show.id().clone();
        let quit_id = quit.id().clone();
        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("AudioBridge.exe"));
        let exe2 = exe.clone();
        TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                ..
            } = e
            {
                spawn_ui(&exe);
            }
        }));
        MenuEvent::set_event_handler(Some(move |ev: MenuEvent| {
            if ev.id == show_id {
                spawn_ui(&exe2);
            } else if ev.id == quit_id {
                let _ = ctrl_send("shutdown");
            }
        }));
        let icon = make_tray_icon();
        let tray = match TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("声桥 SoundBridge · 后台运行中，点击打开设置")
            .with_icon(icon)
            .build()
        {
            Ok(t) => {
                log_line("托盘图标已创建");
                t
            }
            Err(e) => {
                log_line(&format!("托盘图标创建失败: {e}"));
                return;
            }
        };
        let _keep = tray;        // 跑消息循环，托盘图标才能收到左键点击和右键菜单
        unsafe {
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                DispatchMessageW, GetMessageW, TranslateMessage, MSG,
            };
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    });
}
/// 把本进程工作集里暂时用不到的页面还给系统（Windows 的空闲裁剪），
/// 不影响音频线程（热路径页面马上会被再次访问）。只降常驻内存，不改变程序行为。
fn trim_working_set() {
    unsafe {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

/// 音频包 10ms 一个、托盘消息稀疏，隔一段时间做一次空闲裁剪，避免工作集慢慢涨回去
fn spawn_trim() {
    thread::spawn(|| loop {
        thread::sleep(Duration::from_secs(25));
        trim_working_set();
    });
}