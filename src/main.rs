// AudioBridge: 两台电脑之间通过局域网互转音频
// 结构：常驻「后台服务」（--service，无窗口，内存约 14MB，负责音频收发）+ 按需打开的「配置窗口」（本文件界面）
// 笔记本：系统声音（回环采集）→ 台式机；台式机麦克风 → 虚拟麦克风渲染端（如 CABLE Input）
// 台式机：麦克风采集 → 笔记本；笔记本声音 → 音箱
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod engine;
mod service;

use eframe::egui::{
    self, Color32, FontData, FontDefinitions, FontFamily, FontId, Frame, Margin, RichText, Rounding, Stroke, TextStyle,
    ViewportCommand,
};
use engine::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE};
use winreg::RegKey;

const BG: Color32 = Color32::from_rgb(243, 245, 249);
const CARD: Color32 = Color32::from_rgb(255, 255, 255);
const INNER: Color32 = Color32::from_rgb(246, 247, 251);
const TRACK: Color32 = Color32::from_rgb(232, 236, 243);
const BORDER: Color32 = Color32::from_rgb(228, 232, 240);
const TEXT: Color32 = Color32::from_rgb(24, 33, 48);
const MUTED: Color32 = Color32::from_rgb(98, 110, 128);
const DIM: Color32 = Color32::from_rgb(142, 152, 167);
const ACCENT: Color32 = Color32::from_rgb(46, 110, 246);
const ACCENT_SOFT: Color32 = Color32::from_rgb(110, 160, 255);
const ACCENT_DIM: Color32 = Color32::from_rgb(233, 240, 255);
const OK: Color32 = Color32::from_rgb(22, 163, 116);
const WARN: Color32 = Color32::from_rgb(214, 142, 34);
const DANGER: Color32 = Color32::from_rgb(224, 78, 70);

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_NAME: &str = "AudioBridge";

fn main() -> eframe::Result {
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("."));
    let exe_dir = exe.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("."));
    let args: Vec<String> = std::env::args().collect();

    // 后台模式：无窗口，只跑音频引擎
    if args.iter().any(|a| a == "--service") {
        service::run(exe_dir);
        return Ok(());
    }

    let local = std::env::var("LOCALAPPDATA")
        .map(|p| PathBuf::from(p).join("AudioBridge"))
        .unwrap_or_else(|_| exe_dir.clone());
    let _ = std::fs::create_dir_all(&local);
    init_log(&local);

    let cfg_path = args
        .iter()
        .skip(1)
        .find(|a| !a.starts_with("--"))
        .map(PathBuf::from)
        .unwrap_or_else(|| config_path(&exe_dir));

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([560.0, 700.0])
            .with_min_inner_size([480.0, 540.0])
            .with_title("声桥 SoundBridge"),
        ..Default::default()
    };
    eframe::run_native(
        "声桥 SoundBridge",
        options,
        Box::new(move |cc| Ok(Box::new(App::new(cc, cfg_path)))),
    )
}

// ───────────────────────────── 服务状态 ─────────────────────────────

#[derive(Clone, Default)]
struct SvcStatus {
    engine: bool,
    connected: bool,
    tx: f32,
    rx: f32,
    tx_pkts: u64,
    rx_pkts: u64,
    fatal: String,
    logs: Vec<String>,
}

fn parse_status(txt: &str) -> SvcStatus {
    let mut s = SvcStatus::default();
    for line in txt.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        match k {
            "engine" => s.engine = v.trim() == "1",
            "connected" => s.connected = v.trim() == "1",
            "tx" => s.tx = v.trim().parse().unwrap_or(0.0),
            "rx" => s.rx = v.trim().parse().unwrap_or(0.0),
            "tx_pkts" => s.tx_pkts = v.trim().parse().unwrap_or(0),
            "rx_pkts" => s.rx_pkts = v.trim().parse().unwrap_or(0),
            "fatal" => s.fatal = v.trim().to_string(),
            "log" => s.logs.push(v.trim_start().to_string()),
            _ => {}
        }
    }
    s
}

fn query_status() -> Option<SvcStatus> {
    service::ctrl_send("status").map(|t| parse_status(&t))
}

// ───────────────────────────── 界面状态 ─────────────────────────────

struct App {
    cfg_path: PathBuf,
    exe_path: PathBuf,
    draft: Config,
    status: Option<SvcStatus>,
    render_devs: Vec<String>,
    capture_devs: Vec<String>,
    autostart: bool,
    toast: Option<(String, bool, Instant)>,
    disp_tx: f32,
    disp_rx: f32,
    last_poll: Instant,
    last_spawn: Instant,
    log_open: bool,
    tray: Option<tray_icon::TrayIcon>,
    tray_show: tray_icon::menu::MenuItem,
    tray_quit: tray_icon::menu::MenuItem,
    tray_click_show: Arc<AtomicBool>,
    hidden: bool,
    settings_open: bool,
    confirm_uninstall: bool,
    sponsor_open: bool,
    icon_tex: Option<egui::TextureHandle>,
    wx_tex: Option<egui::TextureHandle>,
    zfb_tex: Option<egui::TextureHandle>,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, cfg_path: PathBuf) -> Self {
        setup_theme(&cc.egui_ctx);
        let exe_path = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("AudioBridge.exe"));
        let mut app = App {
            cfg_path,
            exe_path,
            draft: Config::default(),
            status: None,
            render_devs: Vec::new(),
            capture_devs: Vec::new(),
            autostart: read_autostart(),
            toast: None,
            disp_tx: 0.0,
            disp_rx: 0.0,
            last_poll: Instant::now() - Duration::from_secs(10),
            last_spawn: Instant::now() - Duration::from_secs(10),
            log_open: false,
            tray: None,
            tray_show: tray_icon::menu::MenuItem::new("打开设置", true, None),
            tray_quit: tray_icon::menu::MenuItem::new("退出（停止声音互通）", true, None),
            tray_click_show: Arc::new(AtomicBool::new(false)),
            hidden: false,
            settings_open: false,
            confirm_uninstall: false,
            sponsor_open: false,
            icon_tex: load_tex(&cc.egui_ctx, "icon", include_bytes!("../assets/icon256.png"), 96, 96),
            wx_tex: load_tex(&cc.egui_ctx, "wx", include_bytes!("../assets/wx.jpg"), 240, 360),
            zfb_tex: load_tex(&cc.egui_ctx, "zfb", include_bytes!("../assets/zfb.jpg"), 240, 360),
        };
        // 首次打开：如果后台服务没在跑，拉起它
        if query_status().is_none() {
            service::spawn_service(&app.exe_path);
            app.last_spawn = Instant::now();
            std::thread::sleep(Duration::from_millis(350));
        }
        app.status = query_status();
        app.render_devs = render_devices();
        app.capture_devs = capture_devices();
        if let Ok(cfg) = Config::load(&app.cfg_path) {
            app.draft = cfg;
        }
        app
    }

    fn set_toast(&mut self, msg: impl Into<String>, error: bool) {
        self.toast = Some((msg.into(), error, Instant::now()));
    }

    fn apply(&mut self) {
        if let Err(e) = self.draft.validate() {
            self.set_toast(e, true);
            return;
        }
        if let Err(e) = self.draft.save(&self.cfg_path) {
            self.set_toast(e, true);
            return;
        }
        // 服务没在跑就拉起，再让它重载配置
        if query_status().is_none() {
            service::spawn_service(&self.exe_path);
            self.last_spawn = Instant::now();
            std::thread::sleep(Duration::from_millis(400));
        }
        match service::ctrl_send("reload") {
            Some(rep) => {
                let msg = rep.lines().nth(1).unwrap_or("").trim().to_string();
                if msg == "已应用" || msg.is_empty() {
                    self.set_toast("已保存并应用，配置已生效", false);
                } else {
                    self.set_toast(msg, true);
                }
            }
            None => self.set_toast("后台服务未响应，请再试一次", true),
        }
        self.last_poll = Instant::now() - Duration::from_secs(10);
    }

    fn stop_service(&mut self, ctx: &egui::Context) {
        let _ = service::ctrl_send("shutdown");
        ctx.send_viewport_cmd(ViewportCommand::Close);
    }

    fn do_uninstall(&mut self, ctx: &egui::Context) {
        // 1. 停后台服务（会同时关掉托盘）
        let _ = service::ctrl_send("shutdown");
        // 2. 删开机自启
        let _ = write_autostart(&self.exe_path, false);
        // 3. 等本进程退出后删除整个安装目录（exe、配置、日志）
        let dir = self.exe_path.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("."));
        let ps = format!(
            "Start-Sleep -Milliseconds 1500; Remove-Item -LiteralPath '{}' -Recurse -Force -ErrorAction SilentlyContinue",
            dir.display()
        );
        let ps_exe = format!(
            "{}\\System32\\WindowsPowerShell\\v1.0\\powershell.exe",
            std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into())
        );
        let _ = std::process::Command::new(ps_exe)
            .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &ps])
            .spawn();
        if let Ok(appdata) = std::env::var("APPDATA") {
            let _ = std::fs::remove_dir_all(PathBuf::from(appdata).join("AudioBridge"));
        }
        ctx.send_viewport_cmd(ViewportCommand::Close);
    }

    fn refresh_devices(&mut self) {
        self.render_devs = render_devices();
        self.capture_devs = capture_devices();
        self.set_toast("已重新检测音频设备", false);
    }
}

struct Snap {
    status_txt: &'static str,
    status_col: Color32,
    fatal: Option<String>,
    tx: f32,
    rx: f32,
    tx_pkts: u64,
    rx_pkts: u64,
    logs: Vec<String>,
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // 轮询后台服务状态（约 4 次/秒）
        if self.last_poll.elapsed() >= Duration::from_millis(220) {
            self.last_poll = Instant::now();
            self.status = query_status();
            // 服务意外退出时自动拉起
            if self.status.is_none() && self.last_spawn.elapsed() > Duration::from_secs(3) {
                service::spawn_service(&self.exe_path);
                self.last_spawn = Instant::now();
            }
        }

        let snap = match &self.status {
            None => Snap {
                status_txt: "服务未运行",
                status_col: DANGER,
                fatal: Some("后台服务没有运行，稍等会自动拉起；也可以点“保存并应用”".into()),
                tx: 0.0,
                rx: 0.0,
                tx_pkts: 0,
                rx_pkts: 0,
                logs: Vec::new(),
            },
            Some(s) => {
                let st = if s.engine && s.connected {
                    ("已连接", OK)
                } else if s.engine {
                    ("等待对端…", WARN)
                } else {
                    ("未启动", MUTED)
                };
                Snap {
                    status_txt: st.0,
                    status_col: st.1,
                    fatal: if s.fatal.is_empty() { None } else { Some(s.fatal.clone()) },
                    tx: s.tx,
                    rx: s.rx,
                    tx_pkts: s.tx_pkts,
                    rx_pkts: s.rx_pkts,
                    logs: s.logs.clone(),
                }
            }
        };

        self.disp_tx = self.disp_tx * 0.72 + rms_to_level(snap.tx) * 0.28;
        self.disp_rx = self.disp_rx * 0.72 + rms_to_level(snap.rx) * 0.28;

        let is_laptop = self.draft.role == "laptop";

        // Ctrl+S 快捷保存
        if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::S)) {
            self.apply();
        }

        // ───── 底部固定操作栏（保存按钮始终可见） ─────
        egui::TopBottomPanel::bottom("actions")
            .frame(Frame::none().fill(BG))
            .show(ctx, |ui| {
                ui.add_space(6.0);
                let (line_rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
                ui.painter().rect_filled(line_rect, Rounding::ZERO, BORDER);
                ui.add_space(10.0);
                let avail = ui.available_width();
                let pad = ((avail - 500.0) * 0.5).max(18.0);
                ui.horizontal(|ui| {
                    ui.add_space(pad);
                    ui.vertical(|ui| {
                        ui.set_width((avail - pad * 2.0).max(320.0));
                        // 主操作区：只保留一个主按钮 + 一个次按钮，信息层级更清楚
                        ui.horizontal(|ui| {
                            let save = egui::Button::new(RichText::new("保存并应用").size(15.0).strong().color(Color32::WHITE))
                                .fill(ACCENT)
                                .rounding(Rounding::same(11.0))
                                .min_size(egui::vec2(160.0, 42.0));
                            if ui.add(save).on_hover_text("Ctrl+S").clicked() {
                                self.apply();
                            }
                            ui.add_space(4.0);
                            let refresh = egui::Button::new(RichText::new("重新检测设备").size(13.5).color(TEXT))
                                .fill(INNER)
                                .rounding(Rounding::same(11.0))
                                .min_size(egui::vec2(118.0, 42.0));
                            if ui.add(refresh).clicked() {
                                self.refresh_devices();
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui
                                    .add(
                                        egui::Button::new(RichText::new("  设置  ").size(13.0).color(MUTED))
                                            .fill(Color32::TRANSPARENT)
                                            .rounding(Rounding::same(8.0)),
                                    )
                                    .on_hover_text("开机自启、停止后台服务、卸载")
                                    .clicked()
                                {
                                    self.settings_open = true;
                                }
                            });
                        });
                        ui.add_space(2.0);
                        ui.horizontal(|ui| {
                            let log_lbl = if self.log_open { "收起运行日志" } else { "运行日志" };
                            if ui
                                .add(
                                    egui::Button::new(RichText::new(log_lbl).size(12.5).color(MUTED))
                                        .fill(Color32::TRANSPARENT)
                                        .rounding(Rounding::same(8.0)),
                                )
                                .clicked()
                            {
                                self.log_open = !self.log_open;
                            }
                            ui.add_space(2.0);
                            if ui
                                .add(
                                    egui::Button::new(RichText::new("赞赏作者").size(12.5).color(Color32::from_rgb(214, 126, 44)))
                                        .fill(Color32::TRANSPARENT)
                                        .rounding(Rounding::same(8.0)),
                                )
                                .clicked()
                            {
                                self.sponsor_open = !self.sponsor_open;
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let st = match &self.status {
                                    Some(s) if s.connected => "声音互通运行中",
                                    Some(_) => "后台服务运行中",
                                    None => "后台服务未运行",
                                };
                                ui.label(RichText::new(st).size(11.5).color(DIM));
                            });
                        });
                    });
                });
                ui.add_space(8.0);
            });

        // ───── 可滚动内容区 ─────
        egui::CentralPanel::default().frame(Frame::none().fill(BG)).show(ctx, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                let avail = ui.available_width();
                let pad = ((avail - 500.0) * 0.5).max(18.0);
                ui.horizontal(|ui| {
                    ui.add_space(pad);
                    ui.vertical(|ui| {
                        ui.set_width((avail - pad * 2.0).max(320.0));
                        ui.add_space(16.0);

                        // ───── 头图 ─────
                        hero(ui, snap.status_txt, snap.status_col, self.icon_tex.as_ref());

                        if let Some(msg) = &snap.fatal {
                            ui.add_space(12.0);
                            banner(ui, msg, true);
                        }
                        if let Some((msg, err, t)) = &self.toast {
                            if t.elapsed() < Duration::from_secs(4) {
                                ui.add_space(12.0);
                                banner(ui, msg, *err);
                            }
                        }

                        // ───── 实时状态 ─────
                        ui.add_space(12.0);
                        card(ui, |ui| {
                            section_title(ui, "实时状态");
                            ui.add_space(12.0);
                            let (lbl_a, val_a, disp_a, pkts_a) = if is_laptop {
                                ("笔记本声音 → 台式机音箱", snap.tx, self.disp_tx, snap.tx_pkts)
                            } else {
                                ("笔记本声音 → 本地音箱", snap.rx, self.disp_rx, snap.rx_pkts)
                            };
                            let (lbl_b, val_b, disp_b, pkts_b) = if is_laptop {
                                ("台式机麦克风 → 本机麦克风", snap.rx, self.disp_rx, snap.rx_pkts)
                            } else {
                                ("本地麦克风 → 笔记本", snap.tx, self.disp_tx, snap.tx_pkts)
                            };
                            meter_row(ui, lbl_a, val_a, disp_a, pkts_a);
                            ui.add_space(14.0);
                            meter_row(ui, lbl_b, val_b, disp_b, pkts_b);
                        });

                        // ───── 本机角色 ─────
                        ui.add_space(12.0);
                        card(ui, |ui| {
                            section_title(ui, "本机角色");
                            ui.add_space(12.0);
                            let gap = 12.0;
                            let w = (ui.available_width() - gap) / 2.0;
                            ui.horizontal_top(|ui| {
                                if role_tile(
                                    ui,
                                    w,
                                    self.draft.role == "laptop",
                                    "笔记本",
                                    "声卡不可用，播放和麦克风都走台式机",
                                ) {
                                    self.draft.role = "laptop".into();
                                }
                                ui.add_space(gap - ui.spacing().item_spacing.x);
                                if role_tile(
                                    ui,
                                    w,
                                    self.draft.role == "desktop",
                                    "台式机",
                                    "提供麦克风和音箱，播放笔记本的声音",
                                ) {
                                    self.draft.role = "desktop".into();
                                }
                            });
                            ui.add_space(10.0);
                            ui.label(RichText::new("切换角色后请在下方选好对应设备，再点“保存并应用”。").size(12.0).color(DIM));
                        });

                        // ───── 网络连接 ─────
                        ui.add_space(12.0);
                        card(ui, |ui| {
                            section_title(ui, "网络连接");
                            ui.add_space(10.0);
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("本机 IP").size(13.0).color(MUTED));
                                ui.label(RichText::new(local_ip()).size(13.5).monospace().strong().color(TEXT));
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    let btn = egui::Button::new(RichText::new("自动配对对方").size(12.5).color(ACCENT))
                                        .fill(ACCENT_DIM)
                                        .rounding(Rounding::same(9.0));
                                    if ui.add(btn).on_hover_text("在同一个 WiFi 下搜索另一台开着声桥的电脑").clicked() {
                                        if let Some(ip) = discover_peer() {
                                            self.draft.peer = ip;
                                            self.set_toast("已找到对方电脑，已填入对方 IP，点“保存并应用”生效", false);
                                        } else {
                                            self.set_toast("没找到对方电脑：确认两台电脑连的同一个 WiFi，且对方声桥在运行", true);
                                        }
                                    }
                                });
                            });
                            ui.add_space(10.0);
                            ui.horizontal(|ui| {
                                let total = ui.available_width();
                                let ip_w = total * 0.62;
                                ui.vertical(|ui| {
                                    ui.set_width(ip_w);
                                    field_label(ui, "对端电脑 IP", "两台电脑填对方的 IP");
                                    ui.add_space(6.0);
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.draft.peer)
                                            .hint_text("例如 192.168.1.100")
                                            .desired_width(ip_w)
                                            .font(FontId::new(14.5, FontFamily::Monospace)),
                                    );
                                });
                                ui.add_space(14.0);
                                ui.vertical(|ui| {
                                    field_label(ui, "端口", "保持默认即可");
                                    ui.add_space(6.0);
                                    ui.add(egui::DragValue::new(&mut self.draft.port).range(1024..=65535).speed(1));
                                });
                            });
                        });

                        // ───── 音频设备 ─────
                        ui.add_space(12.0);
                        card(ui, |ui| {
                            section_title(ui, "音频设备");
                            ui.add_space(12.0);
                            if is_laptop {
                                field_label(ui, "系统声音来源", "采集电脑正在播放的声音（选默认播放设备）");
                                ui.add_space(6.0);
                                device_combo(ui, "loopback", &mut self.draft.loopback_device, &self.render_devs);
                                ui.add_space(12.0);
                                field_label(ui, "麦克风输出通道", "把台式机麦克风送进系统的虚拟输入（选 CABLE Input）");
                                ui.add_space(6.0);
                                device_combo(ui, "mic_render", &mut self.draft.mic_render_device, &self.render_devs);
                            } else {
                                field_label(ui, "物理麦克风", "插在台式机上的麦克风");
                                ui.add_space(6.0);
                                device_combo(ui, "mic_capture", &mut self.draft.mic_capture_device, &self.capture_devs);
                                ui.add_space(12.0);
                                field_label(ui, "扬声器", "用来播放笔记本声音的音箱");
                                ui.add_space(6.0);
                                device_combo(ui, "speaker", &mut self.draft.speaker_device, &self.render_devs);
                            }
                        });

                        // ───── 运行日志（展开时） ─────
                        if self.log_open {
                            ui.add_space(12.0);
                            card(ui, |ui| {
                                section_title(ui, "运行日志");
                                ui.add_space(10.0);
                                if snap.logs.is_empty() {
                                    ui.label(RichText::new("暂无日志").size(12.0).color(DIM));
                                }
                                for l in &snap.logs {
                                    ui.label(RichText::new(l).size(11.5).monospace().color(MUTED));
                                }
                            });
                        }
                        ui.add_space(14.0);
                    });
                });
            });
        });

        // ───── 赞赏码（默认折叠，点击后弹出） ─────
        if self.sponsor_open {
            let mut sp_open = true;
            egui::Window::new("请作者喝杯咖啡")
                .open(&mut sp_open)
                .resizable(false)
                .collapsible(false)
                .anchor(egui::Align2::RIGHT_BOTTOM, [-16.0, -112.0])
                .show(ctx, |ui| {
                    ui.label(RichText::new("声桥是免费的小工具，觉得好用可以扫码打赏支持～").size(12.0).color(MUTED));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(RichText::new("微信支付").size(12.5).strong().color(TEXT));
                            if let Some(t) = &self.wx_tex {
                                ui.add(egui::Image::new((t.id(), egui::vec2(170.0, 255.0))));
                            }
                        });
                        ui.add_space(8.0);
                        ui.vertical(|ui| {
                            ui.label(RichText::new("支付宝").size(12.5).strong().color(TEXT));
                            if let Some(t) = &self.zfb_tex {
                                ui.add(egui::Image::new((t.id(), egui::vec2(170.0, 255.0))));
                            }
                        });
                    });
                });
            if !sp_open {
                self.sponsor_open = false;
            }
        }

        // ───── 设置窗口 ─────
        if self.settings_open {
            let mut st_open = true;
            egui::Window::new("设置")
                .open(&mut st_open)
                .resizable(false)
                .collapsible(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.set_width(340.0);
                    ui.label(RichText::new("声桥 SoundBridge").size(16.0).strong().color(TEXT));
                    ui.label(RichText::new("版本 0.3.1 · 两台 Windows 电脑音频互通").size(12.0).color(MUTED));
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("开机自动启动").size(13.0).color(TEXT));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let before = self.autostart;
                            if toggle(ui, &mut self.autostart) {
                                match write_autostart(&self.exe_path, self.autostart) {
                                    Ok(()) => self.set_toast(
                                        if self.autostart { "已开启开机自启" } else { "已关闭开机自启" },
                                        false,
                                    ),
                                    Err(e) => {
                                        self.autostart = before;
                                        self.set_toast(format!("设置开机自启失败：{e}"), true);
                                    }
                                }
                            }
                        });
                    });
                    ui.add_space(6.0);
                    ui.label(RichText::new("关闭窗口只结束界面，后台服务继续传声音；系统托盘图标可随时重新打开或退出。").size(11.5).color(MUTED));
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        let quit = egui::Button::new(RichText::new("停止后台服务").size(12.5).color(DANGER))
                            .fill(Color32::TRANSPARENT)
                            .rounding(Rounding::same(8.0));
                        if ui.add(quit).on_hover_text("完全退出：停止音频互通并移除托盘图标").clicked() {
                            self.stop_service(ctx);
                        }
                    });
                    ui.add_space(14.0);
                    ui.separator();
                    ui.add_space(10.0);
                    ui.label(RichText::new("卸载").size(13.5).strong().color(DANGER));
                    ui.label(RichText::new("停止声音互通、删除开机自启，并清理程序、配置和日志").size(11.5).color(MUTED));
                    ui.add_space(8.0);
                    if !self.confirm_uninstall {
                        let b = egui::Button::new(RichText::new("卸载声桥").size(13.0).color(DANGER))
                            .fill(Color32::from_rgb(253, 235, 233))
                            .rounding(Rounding::same(9.0));
                        if ui.add(b).clicked() {
                            self.confirm_uninstall = true;
                        }
                    } else {
                        ui.label(RichText::new("确定要卸载吗？卸载后需要重新安装才能恢复。").size(12.5).strong().color(TEXT));
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            let yes = egui::Button::new(RichText::new("确认卸载").size(13.0).strong().color(Color32::WHITE))
                                .fill(DANGER)
                                .rounding(Rounding::same(9.0));
                            if ui.add(yes).clicked() {
                                self.do_uninstall(ctx);
                            }
                            let no = egui::Button::new(RichText::new("取消").size(13.0).color(TEXT))
                                .fill(INNER)
                                .rounding(Rounding::same(9.0));
                            if ui.add(no).clicked() {
                                self.confirm_uninstall = false;
                            }
                        });
                    }
                });
            if !st_open {
                self.settings_open = false;
            }
        }

        // 窗口最小化时降低刷新频率，省 CPU / 电
        let minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        if minimized || self.hidden {
            ctx.request_repaint_after(Duration::from_millis(300));
        } else {
            ctx.request_repaint_after(Duration::from_millis(60));
        }
    }
}
// ───────────────────────────── 视觉组件 ─────────────────────────────

fn hero(ui: &mut egui::Ui, status_txt: &str, status_col: Color32, icon_tex: Option<&egui::TextureHandle>) {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(w, 104.0), egui::Sense::hover());
    let p = ui.painter();
    let r = Rounding::same(18.0);
    // 头图底色：深蓝横向渐变（平滑，不出圈纹）
    {
        let mut mesh = egui::Mesh::default();
        let c_l = Color32::from_rgb(17, 24, 40);
        let c_r = Color32::from_rgb(32, 62, 140);
        let tl = rect.left_top();
        let tr = rect.right_top();
        let bl = rect.left_bottom();
        let br = rect.right_bottom();
        mesh.vertices.push(egui::epaint::Vertex { pos: tl, uv: egui::epaint::WHITE_UV, color: c_l });
        mesh.vertices.push(egui::epaint::Vertex { pos: tr, uv: egui::epaint::WHITE_UV, color: c_r });
        mesh.vertices.push(egui::epaint::Vertex { pos: bl, uv: egui::epaint::WHITE_UV, color: c_l });
        mesh.vertices.push(egui::epaint::Vertex { pos: br, uv: egui::epaint::WHITE_UV, color: c_r });
        mesh.indices.extend_from_slice(&[0, 1, 2, 1, 3, 2]);
        p.add(egui::Shape::mesh(mesh));
    }    mask_round_corners(p, rect, 18.0, BG);
    p.rect_stroke(rect, r, Stroke::new(1.0_f32, Color32::from_rgb(40, 52, 78)));

    // 图标：新设计的渐变声波图标（assets/icon256.png）
    let icon = egui::Rect::from_min_size(rect.min + egui::vec2(20.0, 24.0), egui::vec2(56.0, 56.0));
    if let Some(tex) = icon_tex {
        p.image(
            tex.id(),
            icon,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    } else {
        p.rect_filled(icon, Rounding::same(15.0), ACCENT);
    }
    p.text(
        egui::pos2(rect.min.x + 94.0, rect.min.y + 38.0),
        egui::Align2::LEFT_CENTER,
        "声桥 SoundBridge",
        FontId::new(23.0, FontFamily::Proportional),
        Color32::WHITE,
    );
    p.text(
        egui::pos2(rect.min.x + 95.0, rect.min.y + 68.0),
        egui::Align2::LEFT_CENTER,
        "两台电脑 · 声音互通",
        FontId::new(12.5, FontFamily::Proportional),
        Color32::from_rgb(158, 172, 198),
    );

    // 状态胶囊
    let txt_w = status_txt.chars().count() as f32 * 13.0 + 34.0;
    let pill = egui::Rect::from_min_size(
        egui::pos2(rect.max.x - 20.0 - txt_w, rect.center().y - 15.0),
        egui::vec2(txt_w, 30.0),
    );
    let pill_bg = match status_col {
        OK => Color32::from_rgb(16, 44, 36),
        WARN => Color32::from_rgb(48, 38, 18),
        DANGER => Color32::from_rgb(52, 24, 24),
        _ => Color32::from_rgb(32, 38, 50),
    };
    p.rect_filled(pill, Rounding::same(15.0), pill_bg);
    let pulse = ((ui.ctx().input(|i| i.time) as f32 * 3.0).sin() * 0.5 + 0.5).max(0.0);
    if status_col == OK || status_col == WARN {
        p.circle_stroke(
            egui::pos2(pill.min.x + 15.0, pill.center().y),
            5.0 + pulse * 3.5,
            Stroke::new(1.3_f32, status_col.gamma_multiply(1.0 - pulse * 0.75)),
        );
    }
    p.circle_filled(egui::pos2(pill.min.x + 15.0, pill.center().y), 4.0, status_col);
    p.text(
        egui::pos2(pill.min.x + 26.0, pill.center().y),
        egui::Align2::LEFT_CENTER,
        status_txt,
        FontId::new(13.0, FontFamily::Proportional),
        status_col,
    );
}

/// 把矩形 4 个圆角外多余的像素用背景色盖回去（用于在圆角卡片内裁剪自绘装饰）
fn mask_round_corners(p: &egui::Painter, rect: egui::Rect, rad: f32, col: Color32) {
    let seg = 6;
    let mut arcs: [(egui::Pos2, egui::Pos2, f32, f32); 4] = [
        (rect.right_top(), egui::pos2(rect.right() - rad, rect.top() + rad), -90.0, 0.0),
        (rect.right_bottom(), egui::pos2(rect.right() - rad, rect.bottom() - rad), 0.0, 90.0),
        (rect.left_bottom(), egui::pos2(rect.left() + rad, rect.bottom() - rad), 90.0, 180.0),
        (rect.left_top(), egui::pos2(rect.left() + rad, rect.top() + rad), 180.0, 270.0),
    ];
    for (corner, center, a0, a1) in arcs.iter_mut() {
        let mut pts = vec![*corner];
        for i in 0..=seg {
            let a = (*a0 + (*a1 - *a0) * i as f32 / seg as f32).to_radians();
            pts.push(egui::pos2(center.x + rad * a.cos(), center.y + rad * a.sin()));
        }
        p.add(egui::Shape::convex_polygon(pts, col, Stroke::NONE));
    }
}

/// 柔和径向光晕：用多层半透明同心圆叠出渐变感
fn soft_glow(p: &egui::Painter, center: egui::Pos2, radius: f32, rgb: (u8, u8, u8), max_alpha: f32) {
    let layers = 10;
    let a = 1.0 - (1.0 - max_alpha).powf(1.0 / layers as f32);
    let col = Color32::from_rgba_unmultiplied(rgb.0, rgb.1, rgb.2, (a * 255.0).round().max(1.0) as u8);
    for i in (1..=layers).rev() {
        let r = radius * i as f32 / layers as f32;
        p.circle_filled(center, r, col);
    }
}

fn card(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    Frame::none()
        .fill(CARD)
        .rounding(Rounding::same(16.0))
        .inner_margin(Margin::same(16.0))
        .stroke(Stroke::new(1.0_f32, BORDER))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
}

fn section_title(ui: &mut egui::Ui, text: &str) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(4.0, 14.0), egui::Sense::hover());
        ui.painter().rect_filled(rect, Rounding::same(2.0), ACCENT);
        ui.add_space(2.0);
        ui.label(RichText::new(text).size(13.0).strong().color(Color32::from_rgb(168, 180, 202)));
    });
}

fn banner(ui: &mut egui::Ui, text: &str, error: bool) {
    let (fill, fg) = if error {
        (Color32::from_rgb(253, 235, 233), Color32::from_rgb(184, 52, 44))
    } else {
        (ACCENT_DIM, Color32::from_rgb(34, 84, 190))
    };
    Frame::none()
        .fill(fill)
        .rounding(Rounding::same(11.0))
        .inner_margin(Margin::symmetric(14.0, 10.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(text).size(13.0).color(fg));
        });
}

fn rms_to_level(rms: f32) -> f32 {
    if rms <= 1e-5 {
        0.0
    } else {
        let db = 20.0 * rms.log10();
        ((db + 60.0) / 60.0).clamp(0.0, 1.0)
    }
}

fn meter_row(ui: &mut egui::Ui, label: &str, rms: f32, disp: f32, pkts: u64) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(14.0).strong().color(TEXT));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let db_txt = if rms <= 1e-5 {
                "静音".to_string()
            } else {
                format!("{:.0} dB", 20.0 * rms.log10())
            };
            ui.label(RichText::new(db_txt).size(12.0).color(MUTED));
        });
    });
    ui.add_space(6.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 12.0), egui::Sense::hover());
    let p = ui.painter();
    let r = Rounding::same(6.0);
    p.rect_filled(rect, r, TRACK);
    if disp > 0.015 {
        let w = (rect.width() * disp).max(12.0);
        let fill = egui::Rect::from_min_size(rect.min, egui::vec2(w, rect.height()));
        p.rect_filled(fill, r, ACCENT);
        let head = egui::pos2(fill.max.x - 6.0, fill.center().y);
        p.circle_filled(head, 3.0, ACCENT_SOFT);
    }
    ui.add_space(6.0);
    ui.label(RichText::new(format!("已传输 {} 个音频包", pkts)).size(11.5).color(DIM));
}

fn role_tile(ui: &mut egui::Ui, width: f32, selected: bool, title: &str, desc: &str) -> bool {
    let t = ui.ctx().animate_bool(ui.id().with(("role_anim", title)), selected);
    let mix = |a: Color32, b: Color32| -> Color32 {
        Color32::from_rgb(
            (a.r() as f32 + (b.r() as f32 - a.r() as f32) * t) as u8,
            (a.g() as f32 + (b.g() as f32 - a.g() as f32) * t) as u8,
            (a.b() as f32 + (b.b() as f32 - a.b() as f32) * t) as u8,
        )
    };
    let resp = Frame::none()
        .fill(mix(INNER, ACCENT_DIM))
        .rounding(Rounding::same(13.0))
        .inner_margin(Margin::same(12.0))
        .stroke(Stroke::new(1.0 + 0.6 * t, mix(BORDER, ACCENT)))
        .show(ui, |ui| {
            ui.vertical(|ui| {
                ui.set_width(width - 24.0);
                ui.set_min_height(52.0);
                ui.horizontal(|ui| {
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
                    let c = rect.center();
                    let p = ui.painter();
                    if t > 0.02 {
                        p.circle_filled(c, 7.5, ACCENT.gamma_multiply(t));
                    }
                    if t < 0.98 {
                        p.circle_stroke(c, 7.0, Stroke::new(1.5_f32, Color32::from_rgb(176, 186, 200)));
                    }
                    if t > 0.3 {
                        p.circle_filled(c, 2.8, Color32::WHITE);
                    }
                    ui.add_space(4.0);
                    ui.label(RichText::new(title).size(15.0).strong().color(mix(TEXT, ACCENT)));
                });
                ui.add_space(3.0);
                ui.label(RichText::new(desc).size(11.5).color(mix(MUTED, Color32::from_rgb(66, 102, 180))));
            });
        })
        .response;
    let r = ui.interact(resp.rect, ui.id().with(("role", title)), egui::Sense::click());
    let r = r.on_hover_cursor(egui::CursorIcon::PointingHand);
    if r.hovered() {
        ui.painter().rect_stroke(resp.rect.expand(0.5), Rounding::same(13.0), Stroke::new(1.0_f32, ACCENT.gamma_multiply(0.45)));
    }
    r.clicked()
}
fn field_label(ui: &mut egui::Ui, title: &str, hint: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).size(13.5).color(TEXT));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new(hint).size(11.5).color(DIM));
        });
    });
}

fn dev_alias(name: &str) -> String {
    let n = name.to_lowercase();
    if n.contains("voicemeeter") {
        "声桥 · 系统声音通道".to_string()
    } else if n.contains("cable input") {
        "声桥 · 虚拟麦克风通道".to_string()
    } else if n.contains("cable output") {
        "声桥 · 虚拟录音通道".to_string()
    } else if n.contains("usb2.0 mic") || n.contains("usb audio") || n.contains("microphone") || n.contains("麦克风") {
        format!("台式机麦克风（{name}）")
    } else if name.contains("智能音箱") || n.contains("speaker") || n.contains("realtek") {
        format!("台式机音箱（{name}）")
    } else {
        name.to_string()
    }
}

fn device_combo(ui: &mut egui::Ui, id: &str, current: &mut String, devices: &[String]) {
    let shown = if current.trim().is_empty() { "请选择设备".to_string() } else { dev_alias(current) };
    egui::ComboBox::from_id_salt(id)
        .width(ui.available_width())
        .selected_text(RichText::new(shown).size(13.5).color(if current.trim().is_empty() { MUTED } else { TEXT }))
        .show_ui(ui, |ui| {
            if devices.is_empty() {
                ui.label(RichText::new("没有检测到设备，点“重新检测设备”试试").size(12.5).color(MUTED));
            }
            for d in devices {
                if ui.selectable_label(current == d, dev_alias(d)).clicked() {
                    *current = d.clone();
                }
            }
        });
}

/// 自绘开关（带滑动动效），返回是否发生了切换
fn toggle(ui: &mut egui::Ui, on: &mut bool) -> bool {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(42.0, 24.0), egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let t = ui.ctx().animate_bool(ui.id().with("toggle_anim"), *on);
    let off = Color32::from_rgb(206, 213, 224);
    let col = Color32::from_rgb(
        (off.r() as f32 + (ACCENT.r() as f32 - off.r() as f32) * t) as u8,
        (off.g() as f32 + (ACCENT.g() as f32 - off.g() as f32) * t) as u8,
        (off.b() as f32 + (ACCENT.b() as f32 - off.b() as f32) * t) as u8,
    );
    let p = ui.painter();
    p.rect_filled(rect, Rounding::same(12.0), col);
    let x = rect.min.x + 12.0 + (rect.width() - 24.0) * t;
    p.circle_filled(egui::pos2(x, rect.center().y), 8.5, Color32::WHITE);
    if resp.clicked() {
        *on = !*on;
        return true;
    }
    false
}
// ───────────────────────────── 主题 ─────────────────────────────

fn setup_theme(ctx: &egui::Context) {
    // 中文字体（系统自带微软雅黑等）
    let mut fonts = FontDefinitions::default();
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
    for name in ["msyh.ttc", "msyh.ttf", "Deng.ttf", "simhei.ttf", "simsun.ttc"] {
        let p = Path::new(&windir).join("Fonts").join(name);
        if let Ok(bytes) = std::fs::read(&p) {
            fonts
                .font_data
                .insert("cn".to_owned(), std::sync::Arc::new(FontData::from_owned(bytes)));
            for fam in [FontFamily::Proportional, FontFamily::Monospace] {
                if let Some(list) = fonts.families.get_mut(&fam) {
                    list.insert(0, "cn".to_owned());
                }
            }
            break;
        }
    }
    ctx.set_fonts(fonts);

    let mut style = (*ctx.style()).clone();
    let mut v = egui::Visuals::light();
    v.panel_fill = BG;
    v.window_fill = CARD;
    v.extreme_bg_color = INNER;
    v.override_text_color = Some(TEXT);
    v.hyperlink_color = ACCENT;
    v.selection.bg_fill = ACCENT.gamma_multiply(0.35);
    v.selection.stroke = Stroke::new(1.0_f32, ACCENT);
    v.widgets.noninteractive.bg_fill = INNER;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT);
    v.widgets.inactive.bg_fill = INNER;
    v.widgets.inactive.weak_bg_fill = INNER;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT);
    v.widgets.hovered.bg_fill = Color32::from_rgb(236, 241, 250);
    v.widgets.hovered.weak_bg_fill = Color32::from_rgb(236, 241, 250);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(168, 190, 232));
    v.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, TEXT);
    v.widgets.active.bg_fill = ACCENT_DIM;
    v.widgets.active.weak_bg_fill = ACCENT_DIM;
    v.widgets.active.bg_stroke = Stroke::new(1.0_f32, ACCENT);
    v.widgets.active.fg_stroke = Stroke::new(1.0_f32, ACCENT);
    v.widgets.open.bg_fill = CARD;
    v.widgets.open.weak_bg_fill = CARD;
    v.widgets.open.bg_stroke = Stroke::new(1.0_f32, ACCENT);
    for w in [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.rounding = Rounding::same(9.0);
        w.expansion = 0.0;
    }
    v.text_cursor.stroke = Stroke::new(1.5_f32, ACCENT);

    style.visuals = v;
    style.animation_time = 0.22;    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(12.0, 7.0);
    style.spacing.interact_size.y = 30.0;
    style.text_styles = [
        (TextStyle::Heading, FontId::new(22.0, FontFamily::Proportional)),
        (TextStyle::Body, FontId::new(14.0, FontFamily::Proportional)),
        (TextStyle::Button, FontId::new(14.0, FontFamily::Proportional)),
        (TextStyle::Small, FontId::new(12.0, FontFamily::Proportional)),
        (TextStyle::Monospace, FontId::new(12.5, FontFamily::Monospace)),
    ]
    .into();

    // 亮/暗两套主题都钉成这一套样式，避免系统浅色时输入框变白
    ctx.set_style_of(egui::Theme::Dark, style.clone());
    ctx.set_style_of(egui::Theme::Light, style);
    ctx.set_theme(egui::ThemePreference::Light);
}

// ───────────────────────────── 开机自启 ─────────────────────────────

fn read_autostart() -> bool {
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags(RUN_KEY, KEY_READ)
        .and_then(|k| k.get_value::<String, _>(RUN_NAME))
        .is_ok()
}

fn write_autostart(exe: &Path, on: bool) -> Result<(), String> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let (key, _) = hkcu
        .create_subkey_with_flags(RUN_KEY, KEY_WRITE | KEY_READ)
        .map_err(|e| e.to_string())?;
    if on {
        // 开机只起后台服务（无窗口、低占用）；要配置时再双击程序打开界面
        let cmd = format!("\"{}\" --service", exe.display());
        key.set_value(RUN_NAME, &cmd).map_err(|e| e.to_string())
    } else {
        match key.delete_value(RUN_NAME) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}
// ───────────────────────────── 系统托盘 ─────────────────────────────

fn build_tray(
    ctx: &egui::Context,
) -> (
    Option<tray_icon::TrayIcon>,
    tray_icon::menu::MenuItem,
    tray_icon::menu::MenuItem,
    Arc<AtomicBool>,
) {
    use tray_icon::menu::{Menu, MenuItem};
    use tray_icon::{MouseButton, TrayIconBuilder, TrayIconEvent};
    let menu = Menu::new();
    let show = MenuItem::new("打开设置", true, None);
    let quit = MenuItem::new("退出（停止声音互通）", true, None);
    let _ = menu.append(&show);
    let _ = menu.append(&quit);
    let flag = Arc::new(AtomicBool::new(false));
    let f2 = flag.clone();
    let ctx2 = ctx.clone();
    TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            ..
        } = e
        {
            f2.store(true, Ordering::Relaxed);
            ctx2.request_repaint();
        }
    }));
    // 32x32 图标：蓝色方块 + 白色声波竖条
    let mut rgba = vec![0u8; 32 * 32 * 4];
    for y in 0..32u32 {
        for x in 0..32u32 {
            let mut c = (46u8, 110u8, 246u8, 255u8);
            for (bx, bh) in [(7u32, 10u32), (12, 18), (17, 26), (22, 18), (26, 10)] {
                if x >= bx && x < bx + 3 && y >= 16 - bh / 2 && y < 16 + bh / 2 {
                    c = (255, 255, 255, 255);
                }
            }
            let i = ((y * 32 + x) * 4) as usize;
            rgba[i] = c.0;
            rgba[i + 1] = c.1;
            rgba[i + 2] = c.2;
            rgba[i + 3] = c.3;
        }
    }
    let tray = match tray_icon::Icon::from_rgba(rgba, 32, 32) {
        Ok(icon) => TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("声桥 SoundBridge · 后台运行中，点击打开设置")
            .with_icon(icon)
            .build()
            .ok(),
        Err(_) => None,
    };
    (tray, show, quit, flag)
}
fn local_ip() -> String {
    std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| {
            s.connect("8.8.8.8:80")?;
            s.local_addr()
        })
        .map(|a| a.ip().to_string())
        .unwrap_or_else(|_| "未知".into())
}

/// 扫描同一网段的 6981 端口并发送 ping，找到另一台运行声桥的电脑
fn discover_peer() -> Option<String> {
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpStream};
    let my = local_ip();
    let prefix = match my.rfind('.') {
        Some(i) => my[..i].to_string(),
        None => return None,
    };
    let found = Arc::new(AtomicBool::new(false));
    let mut handles = Vec::new();
    for b in 0..8u32 {
        let prefix = prefix.clone();
        let found = found.clone();
        let my = my.clone();
        handles.push(std::thread::spawn(move || -> Option<String> {
            for k in 0..32u32 {
                if found.load(Ordering::Relaxed) {
                    break;
                }
                let host = b * 32 + k;
                if host == 0 || host >= 255 {
                    continue;
                }
                let ip = format!("{prefix}.{host}");
                if ip == my {
                    continue;
                }
                let addr: SocketAddr = match format!("{ip}:6981").parse() {
                    Ok(a) => a,
                    Err(_) => continue,
                };
                if let Ok(mut st) = TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(180)) {
                    let _ = st.set_read_timeout(Some(std::time::Duration::from_millis(300)));
                    if st.write_all(b"ping\n").is_ok() {
                        let mut buf = [0u8; 16];
                        if let Ok(n) = st.read(&mut buf) {
                            if &buf[..n] == b"pong\n" {
                                found.store(true, Ordering::Relaxed);
                                return Some(ip);
                            }
                        }
                    }
                }
            }
            None
        }));
    }
    let mut out = None;
    for h in handles {
        if let Ok(Some(ip)) = h.join() {
            out = Some(ip);
        }
    }
    out
}
fn load_tex(ctx: &egui::Context, name: &str, bytes: &[u8], w: u32, h: u32) -> Option<egui::TextureHandle> {
    let img = image::load_from_memory(bytes).ok()?;
    let small = img.resize_exact(w, h, image::imageops::FilterType::Lanczos3).to_rgba8();
    let ci = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], small.as_raw());
    Some(ctx.load_texture(name, ci, egui::TextureOptions::LINEAR))
}
