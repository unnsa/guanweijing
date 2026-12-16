//! 构建脚本：把图标与版本信息编进 exe。
//!
//! Windows 的 ICON / VERSIONINFO 资源得先由 `rc.exe` 编成 `.res`，再交给链接器。
//! 这里不引入 `winres` / `embed-resource` 之类的依赖，直接调用本机 Windows SDK 的
//! `rc.exe`。
//!
//! 找 `rc.exe` 的顺序：环境变量 `XJ_RC` → 下面列的常见 SDK 根（取最大版本号的 x64）
//! → PATH。找不到只发 warning，不阻断构建，只是产物没有图标和版本信息。

use std::path::{Path, PathBuf};
use std::process::Command;

/// SDK 根目录候选，按优先级排列。
const KITS_ROOTS: [&str; 2] = [
    r"C:\Program Files (x86)\Windows Kits\10",
    r"C:\Program Files\Windows Kits\10",
];

fn find_rc() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("XJ_RC") {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    for root in KITS_ROOTS {
        let bin = Path::new(root).join("bin");
        let Ok(entries) = std::fs::read_dir(&bin) else {
            continue;
        };
        // 目录名就是 SDK 版本号（如 10.0.26100.0），字典序排一下取最新的
        let mut vers: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        vers.sort();
        for v in vers.iter().rev() {
            let rc = v.join("x64").join("rc.exe");
            if rc.is_file() {
                return Some(rc);
            }
        }
    }
    None
}

fn main() {
    let sale = std::env::var_os("CARGO_FEATURE_SALE").is_some();
    let rc_rel = if sale { "sale/app.rc" } else { "res/app.rc" };
    println!("cargo:rerun-if-changed={rc_rel}");
    println!("cargo:rerun-if-changed=res/app.rc");
    println!("cargo:rerun-if-changed=sale/app.rc");
    println!("cargo:rerun-if-changed=../../app_icon.ico");
    println!("cargo:rerun-if-env-changed=XJ_RC");

    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let rc_src = manifest.join(rc_rel);
    if !rc_src.is_file() {
        return;
    }

    let Some(rc) = find_rc() else {
        println!(
            "cargo:warning=没找到 rc.exe，本次产物不含图标和版本信息（可用 XJ_RC 指定路径）"
        );
        return;
    };

    let res = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR")).join("app.res");
    let status = Command::new(&rc)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res)
        .arg(&rc_src)
        .current_dir(&manifest)
        .status();

    match status {
        Ok(s) if s.success() => println!("cargo:rustc-link-arg-bins={}", res.display()),
        Ok(s) => println!("cargo:warning=rc.exe 失败（{s}），本次产物不含图标和版本信息"),
        Err(e) => println!("cargo:warning=调用 rc.exe 失败（{e}）"),
    }
}