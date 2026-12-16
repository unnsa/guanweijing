//! 找素材：发布版不能写死开发机的 E:\ 路径。
//!
//! 顺序（先命中先用）：
//!   1. 环境变量 XJ_ASSETS（调试/自定义安装可按需覆盖）
//!   2. exe 同级 assets\                     （安装包常规形态：程序 + assets）
//!   3. exe 上级 assets\                     （绿色版：bin\xj.exe + assets）
//!   4. %LOCALAPPDATA%\GuanWeiJing\assets  （按用户装、素材放用户目录）
//!   5. 开发机 E:\project\HWMonitor\assets   （本机调试兜底）
//!
//! 判定标准：目录里得有 `_dreamina\gen`，光有 assets 目录可能是空壳。

use std::path::{Path, PathBuf};

pub fn asset_root() -> PathBuf {
    let mut cands: Vec<PathBuf> = Vec::new();
    if let Ok(v) = std::env::var("XJ_ASSETS") {
        cands.push(PathBuf::from(v));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent() {
            cands.push(dir.join("assets"));
            if let Some(up) = dir.parent() {
                cands.push(up.join("assets"));
            }
        }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        cands.push(PathBuf::from(local).join("GuanWeiJing").join("assets"));
    }
    // 开发机兜底路径只在调试构建里存在：发布版里保留 `E:\project\HWMonitor\assets`
    // 既暴露开发环境，也可能在目标机恰好有同名目录时误用别人的素材。
    #[cfg(debug_assertions)]
    cands.push(PathBuf::from(r"E:\project\HWMonitor\assets"));
    for c in &cands {
        if c.join("_dreamina").join("gen").is_dir() {
            return c.clone();
        }
    }
    // 都没有就返回第一个候选，让后续报错信息指向一个明确的路径
    cands.into_iter().next().unwrap_or_else(|| PathBuf::from("assets"))
}

pub fn gen_dir(root: &Path) -> String {
    root.join("_dreamina").join("gen").to_string_lossy().to_string()
}

pub fn skin_json(root: &Path, name: &str) -> Option<PathBuf> {
    let p = root.join("skins").join(format!("{}.json", name));
    if p.is_file() { Some(p) } else { None }
}
