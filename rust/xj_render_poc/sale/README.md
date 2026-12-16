# 观微镜 · 打包说明

本目录放程序打包所需的素材、预编译传感器组件和 Inno Setup 脚本。

## 目录

- `build_sale.ps1`：编译 release 并生成安装包
- `installer_sale.iss`：Inno Setup 安装包脚本
- `app.rc` / `app_icon.ico`：Windows 图标和版本资源
- `assets/`：背景、器物、火焰、皮肤 JSON
- `tools/sensor/`：预编译的传感器服务宿主及其依赖程序集
- `dist/`：构建产物（运行时生成，已忽略）

## 构建

在 `rust/xj_render_poc` 目录执行：

```powershell
.\sale\build_sale.ps1
```

产物：

- `sale\dist\观微镜\观微镜.exe`
- `sale\dist\观微镜_安装版_v2.1.5.exe`

只编译不打包：

```powershell
cargo build --release --features sale --target-dir sale\target
```