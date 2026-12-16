# 第三方组件与许可说明

本仓库包含或分发了以下第三方组件。各组件的版权与许可归其原作者所有，使用前请阅读对应上游仓库的完整许可文本。

## 随程序分发的组件

这些文件位于 `rust/xj_render_poc/sale/tools/sensor/`：

| 组件 | 许可 | 上游 |
| --- | --- | --- |
| LibreHardwareMonitorLib.dll | MPL-2.0 | https://github.com/LibreHardwareMonitor/LibreHardwareMonitor |
| BlackSharp.Core.dll | MPL-2.0 | https://github.com/Blacktempel/BlackSharp |
| DiskInfoToolkit.dll | MPL-2.0 | https://github.com/Blacktempel/BlackSharp |
| RAMSPDToolkit-NDD.dll | MPL-2.0 | https://github.com/Blacktempel/RAMSPDToolkit |
| HidSharp.dll | Apache-2.0 | https://github.com/HidSharp/HidSharp |
| System.Memory.dll | MIT | https://github.com/dotnet/runtime |
| System.Runtime.CompilerServices.Unsafe.dll | MIT | https://github.com/dotnet/runtime |

说明：

- LibreHardwareMonitor 内部可能包含 PawnIO 相关模块，相关许可见 LibreHardwareMonitor 上游仓库（PawnIO 为 GPL-2.0 / LGPL-2.1）。
- MPL-2.0 组件的源码可从上述上游仓库获取；本仓库未修改这些 DLL。
- 安装包由 Inno Setup 生成；本仓库不包含 Inno Setup 本身的源码。

## Rust 依赖

`rust/xj_render_poc` 使用的 Rust crate 在 `Cargo.lock` 中列出，主要为 MIT / Apache-2.0 / BSD 类宽松许可。构建时可使用 `cargo metadata` 或 `cargo deny` 查看完整依赖清单及许可。

## 字体

界面按名称调用系统自带或已安装字体（如微软雅黑、华文楷体、华文行楷等），本仓库不包含字体文件。如需分发字体文件，请自行确认对应字体授权。