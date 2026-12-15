# 穿梭：停在这里

记录时间：2026-12-10 中午。明早再做 Windows 那一步。

## 已经完成

- 程序是 Rust 的，名字叫「穿梭」。
- 发布版：`/home/rugers/Documents/cursor-produce/target/release/shuttle`
- 启动：应用菜单「穿梭」，或 `run.sh`
- 键鼠用 Lan Mouse v0.11.0，已校验，在 `~/.local/share/shuttle/bin/lan-mouse`
- 文件走 SSH/SFTP。本机对本地 SSH 的上传、下载测试通过。窗口在 Hyprland 上打开过。
- 桌面项：`~/.local/share/applications/shuttle.desktop`

## 还没做

Windows 上还没跑安装脚本，所以两台机器还没连上。

这台 Fedora 当时在 `192.168.43.7`（像手机热点）。旁边 `192.168.43.6` 能看见，但 22 端口超时。先跑脚本放行防火墙；若仍然超时，就是热点把设备隔开了，改接同一个路由器或用网线直连。

## 明早

1. 打开「穿梭」。
2. 「连接」页点「生成 Windows 安装脚本」，用 Windows 浏览器打开页面上的地址并下载。
3. Windows 上以管理员打开终端，执行脚本。看它打印的 SSH 用户名。
4. 回到穿梭，填用户名和 Windows 的 IP，点「连接」。
5. 「键鼠」页选好 Windows 在哪一侧，点「启用键鼠穿梭」。两边 Lan Mouse 里各点一次 Authorize。
6. 「文件」页左右互拖。边缘胶囊：拖过去进 Windows 的 `Shuttle\from-fedora`；Windows 胶囊送回本机 `~/Shuttle/incoming`。也可以「挂载到 Dolphin」。

指针卡住时同时按 A S D F。
