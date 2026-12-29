<div align="center">
  <img src="assets/icon256.png" width="112" alt="声桥 SoundBridge 图标" />
  <h1>声桥 SoundBridge</h1>
  <p><strong>让两台 Windows 电脑互相使用对方的麦克风和音箱。</strong><br/>局域网直连 · 10ms 低延迟 · 后台常驻只要几 MB</p>

  [![Release](https://img.shields.io/github/v/release/qShan1/SoundBridge?style=flat-square&color=2e6ef6)](https://github.com/qShan1/SoundBridge/releases)
  [![License](https://img.shields.io/github/license/qShan1/SoundBridge?style=flat-square&color=16a374)](LICENSE)
  [![Platform](https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-555?style=flat-square&logo=windows)](https://github.com/qShan1/SoundBridge/releases)
  [![Rust](https://img.shields.io/badge/Rust-2021-orange?style=flat-square&logo=rust)](https://www.rust-lang.org/)
  [![Memory](https://img.shields.io/badge/后台内存-约1~6MB-2e6ef6?style=flat-square)](#为什么这么轻)

  <img src="docs/screenshot.png" width="520" alt="声桥 SoundBridge 界面截图" />
</div>

---

## 这是什么

**声桥 SoundBridge** 是一个用 Rust 写的轻量双机音频互通工具：笔记本可以播放台式机的声音，台式机也能用笔记本的麦克风（反过来也行）。相比 Voicemeeter + VBAN 那套，它只有一个几 MB 的小程序：一个低占用后台服务负责音频收发和托盘图标，一个简洁的配置窗口负责设置。

## 功能亮点

| | |
|---|---|
| 🎧 **两台电脑声音互通** | 一端设为「笔记本」（采集系统声音回环），另一端设为「台式机」（提供麦克风与音箱），通过局域网 UDP 实时传输，10ms 一个音频包 |
| 🪶 **超低后台占用** | `--service` 后台服务只做音频收发与托盘图标，实测常驻工作集约 **1–6MB**、私有内存约 **5MB**；音频线程复用缓冲不抖动，空闲自动归还工作集 |
| 🪟 **关闭即后台** | 点窗口右上角 × 只关闭界面进程（内存全部释放），声音互通继续；托盘图标或桌面快捷方式可随时重新打开设置窗口 |
| 🎨 **浅色现代界面** | 三页结构（主页 / 独立运行日志页 / 独立设置页），渐变头图与新图标（含标题栏和任务栏图标）、呼吸状态胶囊、实时电平条、角色卡片与开关动效，支持界面缩放与 `Ctrl+S` 一键保存并应用 |
| 📡 **自动配对** | 窗口显示本机 IP，点「自动配对对方」自动扫描同一 WiFi 下的另一台声桥并填入对方 IP |
| 🚀 **开机自启** | 设置里一键开启，登录后只启动无窗口后台服务，不弹窗 |
| 🧹 **干净卸载** | 停止服务、移除自启与托盘、清理程序/配置/日志，一步到位 |
| 📝 **克制日志** | 内存只保留最近 200 行（环形缓冲），磁盘日志超过 2MB 自动清理 |

## 工作原理

```mermaid
flowchart LR
    subgraph L[笔记本 · 声卡坏了或想用台式机音箱]
        A[系统声音回环] -->|UDP 10ms 包| B((局域网))
        B -->|台式机麦克风| C[虚拟麦克风通道<br/>CABLE Input]
    end
    subgraph D[台式机 · 有麦克风和音箱]
        B --> E[扬声器播放笔记本声音]
        F[物理麦克风] -->|UDP 10ms 包| B
    end
```

- 音频格式：48kHz / 双声道 / 16-bit PCM，UDP 端口 `6980`。
- 本机控制端口 `6981`（仅回环可控制，局域网内只响应发现探测 `ping`）。
- 任何两台 Windows 电脑都能组成一对，角色只决定谁提供麦克风/音箱、谁走虚拟声卡。

## 快速开始

1. 前往 [Releases](https://github.com/qShan1/SoundBridge/releases/latest) 下载 `AudioBridge.exe`（Windows 10/11 x64），两台电脑都放一份。
2. **台式机**（有麦克风、接音箱的那台）：角色选「台式机」，物理麦克风选你的麦克风，扬声器选你的音箱，点「保存并应用」。
3. **笔记本**（声卡坏了或想用台式机麦克风的那台）：先装虚拟声卡驱动（Voicemeeter 或 VB-Cable，提供回环与虚拟端点）；角色选「笔记本」，「系统声音来源」选回环设备（如 Voicemeeter Input），「麦克风输出通道」选虚拟播放端（如 CABLE Input），点「保存并应用」。
4. 在两台电脑的网络卡片里点「自动配对对方」（或手动互填对方 IP），端口保持 `6980`。
5. 顶部状态胶囊变成「已连接」，说话或放歌时电平条会跳动，就说明通了。

> [!TIP]
> 托盘图标被系统收进了 `^` 折叠区？这是 Windows 11 的默认行为，你把它拖到任务栏上即可，声桥会记住并不会擅自改动你的摆放位置。

## 界面说明

窗口分为三个页面，底栏左侧的「← 返回」随时切回主页：

- **主页**
  - **顶部头图**：新图标（标题栏/任务栏图标也已换成同款），状态胶囊（已连接 / 等待对端 / 未启动，圆点呼吸脉冲）。
  - **实时状态**：两条音量电平条，分别对应「笔记本声音 → 音箱」和「麦克风 → 对方」，附累计包数。
  - **本机角色**：笔记本 / 台式机两张卡片。名字只是分工（谁用虚拟声卡、谁接实体麦克风音箱），任意两台 Windows 电脑都能配对。
  - **网络与设备**：本机 IP + 自动配对、对端 IP/端口、设备下拉框带友好别名。
  - **底部固定栏**：主操作「保存并应用」（`Ctrl+S`）和次操作「重新检测设备」；「设置」进设置页；「运行日志」「赞赏作者」是次级入口，赞赏码默认折叠。
- **运行日志（独立页面）**
  - 点「运行日志」整页展示后台服务最近约 200 行日志，自动滚动到底部、每 0.4 秒刷新；支持「刷新」「复制全部」「打开日志文件夹」。
- **设置（独立页面）**
  - **外观**：界面缩放 90% / 100% / 110% / 125%，记忆到本地 `prefs.txt`。
  - **启动与后台服务**：开机自启开关、后台服务状态、重启后台服务、停止后台服务、打开数据文件夹、查看运行日志。
  - **关于**：图标、版本号、项目主页、赞赏作者。
  - **卸载**：二次确认后停止服务并清理程序、配置、日志与自启项。

## 配置文件

配置保存在 `%LOCALAPPDATA%\AudioBridge\config.txt`：

```ini
role = desktop
peer = 192.168.31.140
port = 6980
mic_capture_device = 麦克风设备名
speaker_device = 扬声器设备名
```

| 键 | 说明 |
|---|---|
| `role` | `laptop` 或 `desktop` |
| `peer` | 对方电脑的局域网 IPv4 |
| `port` | 音频 UDP 端口，默认 `6980` |
| `loopback_device` / `mic_render_device` | 笔记本角色：系统声音回环设备 / 虚拟麦克风输出通道 |
| `mic_capture_device` / `speaker_device` | 台式机角色：物理麦克风 / 扬声器 |

## 为什么这么轻

- 程序拆成 **后台服务**（Rust 无窗口进程，只跑 WASAPI 音频线程 + 托盘）和 **配置窗口**（egui/eframe，关闭即退出）。
- 音频热路径复用缓冲，每秒 200 个包零分配；接收缓冲从 64KB 缩到 4KB。
- 每 25 秒做一次 Windows 空闲工作集裁剪，把暂时不用的页还给系统；实测后台常驻 **1–6MB 工作集 / ~5MB 私有内存**。
- 打开设置窗口时界面进程约 100–150MB（OpenGL/egui 固有），关掉窗口即归零。

## 常见问题

<details>
<summary><strong>为什么托盘图标有时在 ^ 折叠区里？</strong></summary>

Windows 11 默认把新图标折叠进「^」区，这是系统行为，手动拖到任务栏即可。
</details>

<details>
<summary><strong>笔记本没有 Voicemeeter / VB-Cable 能用吗？</strong></summary>

笔记本角色依赖虚拟声卡提供回环与虚拟输入端点；也可以让两台都用「台式机」角色（各自有麦克风和音箱），按需选择。
</details>

<details>
<summary><strong>自动配对搜不到对方？</strong></summary>

确认两台电脑连着同一个 WiFi、对方声桥后台正在运行，并且路由器没有开启 AP 隔离；也可以手动填写对方 IP。
</details>

<details>
<summary><strong>卸载会删掉虚拟声卡驱动吗？</strong></summary>

不会。Voicemeeter / VB-Cable 属于第三方软件，如需移除请到系统「应用和功能」里单独卸载。
</details>

## 从源码构建

需要 Rust 工具链（Windows，MSVC 或 GNU 均可）：

```powershell
cargo build --release
# 产物：target\release\AudioBridge.exe
```

图标与赞赏码原图放在 `assets/`，同时保留 `assets/*.b64` 备份；`build.rs` 会在资源缺失时自动从 `.b64` 还原，并把 `assets/icon.ico` 嵌入 exe 图标。

## 目录结构

```
SoundBridge/
├─ src/
│  ├─ main.rs       配置窗口（egui）：主页 / 日志页 / 设置页、赞赏弹窗、自动配对
│  ├─ service.rs    无窗口后台服务、控制端口 6981、系统托盘与菜单、工作集裁剪
│  └─ engine.rs     WASAPI 采集/回环/渲染与 UDP 音频收发
├─ assets/          图标、赞赏二维码（含 .b64 备份）
├─ docs/            README 截图
├─ examples/        probe.rs 设备/网络探测小工具
├─ build.rs         还原资源并嵌入 Windows 图标
├─ Cargo.toml
└─ README.md
```

## License

[MIT](LICENSE) © qShan1