# 穿梭 v2.0（已重构）

## 新架构

- **连接方向**：由 Windows 端主动通过 SSH（端口 22）连接 Fedora，拉起 `shuttle --agent`。
  - Windows 无需安装/开启 `sshd`，无需管理员权限，无需浏览网页下载安装脚本。
  - 首次填写 Fedora 登录密码连接后，自动生成并安装 Ed25519 公钥，后续免密直连。
- **三大功能**：
  1. **键鼠共享**：两端自动写入并启动 Lan Mouse（Windows 端首次自动下载并校验 `lan-mouse.exe`）。
  2. **文件拖动穿梭（复制 / 移动）**：两端均有主窗口拖放区与可置顶边缘悬浮胶囊，流式分块传输；移动模式下收到接收方 SHA-256 校验回执后才删除源文件。
  3. **剪贴板共享**：基于系统剪贴板（Linux 走 `wayland-data-control`，Windows 走原生剪贴板序号检测）实时双向同步纯文本与截图（PNG）。

## 目录结构

- `crates/shuttle-core`：通信协议、流式传输与 SHA-256 校验、剪贴板（文本+PNG）同步与防回声、`lan-mouse` 配置生成。
- `crates/shuttle-win`：Windows 原生 GUI 与悬浮胶囊（`target/release/shuttle.exe`）。
- `crates/shuttle-linux`：Fedora GTK4 + libadwaita 界面及 `--agent` 桥接/无界面守护模式。

## 接下来的联调步骤

1. 在 Fedora 拉取最新代码并执行一次 `./run.sh`（会编译 `shuttle-linux` 并把 `~/.local/share/shuttle/bin/shuttle` 链接到最新版）。
2. 在 Windows 直接运行 `target\release\shuttle.exe`（会自动从 `~/.ssh/config` 预填 `192.168.43.7` 与 `rugers`），首次填一次 Fedora 密码点「连接并启动穿梭」。
3. 若初次弹出 Lan Mouse 授权提示，在两边各点一次 Authorize；指针卡住时同时按 `A S D F`。
