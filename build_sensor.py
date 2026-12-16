"""编译「观微镜传感器服务」宿主（tools/sensor/sensor_host.cs → 观微镜传感器.exe）。

用 Windows 自带的 .NET Framework 4 编译器，不引入额外构建依赖：
    python build_sensor.py
默认输出到 rust/xj_render_poc/sale/tools/sensor/，供 sale/build_sale.ps1 打包。

依赖的 .NET 程序集（LibreHardwareMonitorLib 等）已经放在
rust/xj_render_poc/sale/tools/sensor/ 下。
"""
from __future__ import annotations

import os
import shutil
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))

# 宿主运行时需要的程序集：库本体 + 它引用的第三方程序集。
# .NET Framework 自带的（mscorlib / System / System.Management 等）不用带。
LIBS = [
    "LibreHardwareMonitorLib.dll",
    "System.Memory.dll",
    "System.Runtime.CompilerServices.Unsafe.dll",
    "RAMSPDToolkit-NDD.dll",
    "HidSharp.dll",
    "DiskInfoToolkit.dll",
    "BlackSharp.Core.dll",
]

EXE_NAME = "观微镜传感器.exe"
SOURCE = os.path.join(HERE, "tools", "sensor", "sensor_host.cs")


def _csc() -> str:
    root = os.environ.get("SystemRoot", r"C:\Windows")
    for arch in ("Framework64", "Framework"):
        p = os.path.join(root, "Microsoft.NET", arch, "v4.0.30319", "csc.exe")
        if os.path.isfile(p):
            return p
    return ""


SALE_TOOLS = os.path.join(HERE, "rust", "xj_render_poc", "sale", "tools", "sensor")


def _lib_source_dir() -> str:
    for d in (SALE_TOOLS,
              os.path.join(HERE, "tools", "sensor")):
        if os.path.isfile(os.path.join(d, "LibreHardwareMonitorLib.dll")):
            return d
    return ""


def build(out_dir: str) -> bool:
    csc = _csc()
    lib_dir = _lib_source_dir()
    if not csc or not lib_dir or not os.path.isfile(SOURCE):
        print("  [警告] 编译传感器服务缺件：",
              {"csc": csc, "lib": lib_dir, "src": SOURCE}, file=sys.stderr)
        return False

    os.makedirs(out_dir, exist_ok=True)
    exe = os.path.join(out_dir, EXE_NAME)
    lib = os.path.join(lib_dir, "LibreHardwareMonitorLib.dll")
    cmd = [csc, "/nologo", "/target:winexe", "/out:" + exe,
           "/r:" + lib, "/r:System.ServiceProcess.dll",
           "/win32icon:" + os.path.join(HERE, "app_icon.ico"), SOURCE]
    subprocess.check_call(cmd)
    for name in LIBS:
        src = os.path.join(lib_dir, name)
        if os.path.isfile(src):
            shutil.copy2(src, os.path.join(out_dir, name))
    print("  传感器服务: %s（%d 个依赖程序集）" % (exe, len(LIBS)))
    return True


if __name__ == "__main__":
    out = sys.argv[1] if len(sys.argv) > 1 else SALE_TOOLS
    ok = build(out)
    sys.exit(0 if ok else 1)
