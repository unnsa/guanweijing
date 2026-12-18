# 观微镜

一个修仙风格的桌面硬件监控挂件，提供 Windows 与 macOS 两个版本：Windows 版用 Rust + Direct2D 绘制，macOS 版用 Swift + AppKit 原生绘制。透明置顶、占用低，把硬件读数做成洞府里的器物。

![观微镜预览](docs/preview.jpg)

## 演示视频

[![观微镜 v1.0.0 宣传片](docs/video_cover.jpg)](https://www.bilibili.com/video/BV16XmdzcEqu)

▶ 点击封面在 B 站观看：<https://www.bilibili.com/video/BV16XmdzcEqu>

## 功能

- 时间与网络上下行：左上角时辰，右上角「传音玉简」显示网速
- GPU / CPU：占用率、功耗、温度、频率
- 显存 / 内存：小绿瓶液位、储物袋透光
- GPU 风扇转速
- 炉火与冰焰随温度变化：炼丹炉火、玄冰鼎冰焰
- 元素支持拖动摆放；右键菜单可恢复默认布局，横屏下可选择九宫格位置
- 默认出现在屏幕右侧居中，首次启动不会铺满全屏

![玄冰鼎冰焰](docs/xuding.jpg)
![炼丹炉炉火](docs/furnace.jpg)

## 下载安装

前往 [Releases](https://github.com/unnsa/guanweijing/releases/latest) 下载最新安装包，例如：

```text
GuanWeiJing_Setup_v1.0.0.exe
```

系统要求：Windows 10 / 11 x64。

安装说明：

1. 运行安装包，按向导安装；安装过程会注册本地传感器服务 `XuanJianSensor`。
2. 当前安装包未做数字签名，首次运行 Windows 可能提示「Windows 已保护你的电脑」，点「更多信息 → 仍要运行」即可。
3. 如果 360、腾讯电脑管家、火绒等拦截传感器服务或开机启动，请选择允许；否则 CPU 温度、频率、功耗可能显示为 `--`。
4. 传感器服务只监听本机 `127.0.0.1:8099`，用于把本机硬件读数提供给挂件，不会上传数据。

macOS 版（Apple 芯片 / Apple Silicon，arm64）：从 Releases 下载 `GuanWeiJing_Mac_AppleSilicon_v1.0.0.dmg`，打开后把 `观微镜Mac.app` 拖入「应用程序」即可。首次打开若被系统拦截，右键 App → 打开。

## macOS 版

macOS 原生版源码在 `mac/GuanWeiJingMac/`，使用 Swift + AppKit 实现，透明无边框悬浮在桌面上，不占用 Dock。

- 菜单栏使用专属「圆镜 + 飞剑」图标，点击即可进入 / 退出调整模式
- 调整模式下可拖拽各个指标的位置，并可在顶部控制条调节整体透明度（20%–100%，自动记住设置）
- 显示 CPU、内存、GPU / 显存、网络上下行、电量等 macOS 可获取的指标
- 背景透明，去掉了 macOS 无法获取的指标，也不包含 Windows 的游戏内监控
- 所有设置仅保存在本机，不联网、不上传数据

系统要求：macOS 13+，Apple Silicon（arm64）。

从源码构建（需要 Xcode Command Line Tools）：

```bash
cd mac/GuanWeiJingMac
./build_app.sh
```

产物在 `mac/GuanWeiJingMac/build/观微镜Mac.app`，可直接双击运行。

## 从源码构建

需要：

- Windows 10 / 11 x64
- Rust stable（支持 edition 2024）
- Visual Studio Build Tools（MSVC 链接器）
- Windows SDK（可选，用于给 exe 写入图标和版本信息；找不到 `rc.exe` 也能编过，只是没有图标）
- Inno Setup 6 / 7（只编安装包时需要）

```powershell
cd rust\xj_render_poc
cargo build --release --features sale
```

如果只想编译程序、不生成安装包，可执行上面的 `cargo build`，产物在：

```text
rust\xj_render_poc\sale\target\release\xj_render_poc.exe
```

生成安装包：

```powershell
cd rust\xj_render_poc
powershell -ExecutionPolicy Bypass -File .\sale\build_sale.ps1
```

产物在 `sale\dist\观微镜\` 和 `sale\dist\观微镜_安装版_v1.0.0.exe`。脚本会自动查找 Inno Setup 的 `ISCC.exe`，也可以把 Inno Setup 目录加入 `PATH`。

传感器服务预编译文件和依赖已经放在 `rust\xj_render_poc\sale\tools\sensor\`，直接运行打包脚本即可。需要重新编译传感器宿主时，在仓库根目录执行：

```powershell
python build_sensor.py
```

它会读取 `tools\sensor\sensor_host.cs`，输出到 `rust\xj_render_poc\sale\tools\sensor\`。

## 目录结构

```text
.
├─ app_icon.ico                 应用图标
├─ build_sensor.py              编译传感器服务宿主
├─ docs\                        README 预览图
├─ tools\sensor\sensor_host.cs  传感器服务源码
├─ mac\
│  └─ GuanWeiJingMac\
│     ├─ build_app.sh           编译 macOS 版并生成 .app
│     └─ Sources\               Swift 源码（界面、传感器、菜单栏）
└─ rust\xj_render_poc\
   ├─ Cargo.toml / Cargo.lock
   ├─ build.rs                  Windows 资源编译
   ├─ src\                      Rust 渲染与窗口代码
   ├─ res\                      资源脚本
   └─ sale\
      ├─ build_sale.ps1         构建并打包
      ├─ installer_sale.iss     Inno Setup 安装包脚本
      ├─ assets\                背景、器物、火焰、皮肤
      └─ tools\sensor\          预编译传感器服务及依赖
```

## 常见问题

- **CPU 读数显示 `--`**：传感器服务没有启动或被安全软件拦截，可在「服务」里检查 `XuanJianSensor`。
- **首次启动被 SmartScreen 拦截**：安装包没有代码签名，点「更多信息 → 仍要运行」。
- **想恢复默认布局**：右键菜单里选恢复默认位置。
- **数据会联网吗**：不会。程序只读取本机传感器数据，服务监听回环地址 `127.0.0.1:8099`。

## 开源协议

本仓库代码采用 [MIT License](LICENSE)。第三方组件及各自许可见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。

## 支持作者

如果觉得好用，欢迎点个 Star。如果愿意，也可以用微信扫码请作者喝杯咖啡（自愿支持，不影响任何功能）：

<p align="center">
  <img src="docs/support.png" width="320" alt="微信赞赏码">
</p>