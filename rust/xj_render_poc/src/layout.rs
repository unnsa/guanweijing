//! 自定义布局：九组指标元素各自记录一份相对默认位置的偏移量（dx/dy）。
//!
//! 默认位置写死在 `main.rs` 的 `draw_scene` 里，不可修改；用户拖动并确认后，
//! 把当前偏移量写入 `%APPDATA%\观微镜\layout.json`；「恢复默认布局」把偏移量清零
//! 并删除该文件——只保留「当前坐标」和「默认坐标」，不记历史坐标。
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

pub const N: usize = 9;
pub const CLOCK: usize = 0;
pub const BABY_GPU: usize = 1;
pub const BABY_CPU: usize = 2;
pub const XUDING: usize = 3;
pub const FURNACE: usize = 4;
pub const BOTTLE: usize = 5;
pub const POUCH: usize = 6;
pub const SLIP: usize = 7;
pub const FOOTNOTE: usize = 8;

/// JSON 字段名，顺序与上面的下标一致
pub const NAMES: [&str; N] = [
    "clock", "baby_gpu", "baby_cpu", "xuding", "furnace", "bottle", "pouch", "slip", "footnote",
];

/// 每组元素在设计画布（1440×2560）上的默认包围盒：左、上、右、下。
/// 只用于命中测试，画图画的是 `draw_scene` 里的真实几何。
const BOUNDS: [(f32, f32, f32, f32); N] = [
    (60.0, 60.0, 560.0, 200.0),      // 时刻
    (110.0, 450.0, 540.0, 1150.0),   // 双婴·GPU（含剑阵与读数）
    (900.0, 450.0, 1330.0, 1150.0),  // 双婴·CPU（含虫云与读数）
    (110.0, 1170.0, 510.0, 1820.0),  // 玄冰鼎（含温度/进度条/频率）
    (930.0, 1170.0, 1330.0, 1820.0), // 炼丹炉（含温度/进度条/频率）
    (120.0, 1860.0, 500.0, 2340.0),  // 小绿瓶（含标签/容量）
    (940.0, 1860.0, 1320.0, 2340.0), // 储物袋（含标签/容量）
    (1010.0, 60.0, 1290.0, 420.0),   // 传音玉简（含上下行读数）
    (540.0, 2415.0, 900.0, 2530.0),  // 底部风扇注脚
];

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Off {
    pub dx: f32,
    pub dy: f32,
}

impl Off {
    pub const ZERO: Off = Off { dx: 0.0, dy: 0.0 };
}

fn zeros() -> [Off; N] {
    [Off::ZERO; N]
}

static LOCK: OnceLock<Mutex<[Off; N]>> = OnceLock::new();

fn state() -> &'static Mutex<[Off; N]> {
    LOCK.get_or_init(|| Mutex::new(load_from_disk()))
}

pub fn path() -> Option<PathBuf> {
    crate::shell::cfg_path()?
        .parent()
        .map(|d| d.join("layout.json"))
}

/// 从 JSON 文本解析九个元素的偏移量，缺项/坏值按 0 处理
fn parse(s: &str) -> [Off; N] {
    let mut out = zeros();
    // 记事本等编辑器保存 UTF-8 可能带 BOM，serde_json 不认，先剥掉
    let s = s.trim_start_matches('\u{feff}');
    let Ok(v) = serde_json::from_str::<serde_json::Value>(s) else {
        return out;
    };
    for (i, name) in NAMES.iter().enumerate() {
        if let Some(o) = v.get(name) {
            out[i] = Off {
                dx: o
                    .get("dx")
                    .and_then(|x| x.as_f64())
                    .map(|x| x as f32)
                    .unwrap_or(0.0),
                dy: o
                    .get("dy")
                    .and_then(|x| x.as_f64())
                    .map(|x| x as f32)
                    .unwrap_or(0.0),
            };
        }
    }
    out
}

fn to_json(off: &[Off; N]) -> String {
    let mut map = serde_json::Map::new();
    for (i, name) in NAMES.iter().enumerate() {
        map.insert(
            (*name).to_string(),
            serde_json::json!({
                "dx": (off[i].dx * 100.0).round() / 100.0,
                "dy": (off[i].dy * 100.0).round() / 100.0,
            }),
        );
    }
    serde_json::Value::Object(map).to_string()
}

fn load_from_disk() -> [Off; N] {
    let Some(p) = path() else { return zeros() };
    let Ok(s) = std::fs::read_to_string(&p) else {
        return zeros();
    };
    let off = parse(&s);
    eprintln!("[layout] 载入 {}", p.display());
    off
}

/// 当前偏移量的快照（渲染线程每帧读一次）
pub fn snapshot() -> [Off; N] {
    state().lock().map(|l| *l).unwrap_or_else(|_| zeros())
}

pub fn translate(i: usize, dx: f32, dy: f32) {
    if i >= N {
        return;
    }
    if let Ok(mut l) = state().lock() {
        l[i].dx += dx;
        l[i].dy += dy;
    }
}

/// 命中测试：设计坐标 (x, y) 落在哪组元素上（含当前偏移）。后画的优先。
pub fn hit_test(x: f32, y: f32) -> Option<usize> {
    let off = snapshot();
    for i in 0..N {
        let (l, t, r, b) = BOUNDS[i];
        let (l, r) = (l + off[i].dx, r + off[i].dx);
        let (t, b) = (t + off[i].dy, b + off[i].dy);
        if x >= l && x <= r && y >= t && y <= b {
            return Some(i);
        }
    }
    None
}

/// 第 i 组元素当前的包围盒（设计坐标），供高亮描边用
pub fn bounds(i: usize) -> (f32, f32, f32, f32) {
    let off = snapshot();
    let (l, t, r, b) = BOUNDS[i];
    (l + off[i].dx, t + off[i].dy, r + off[i].dx, b + off[i].dy)
}

/// 确认保存当前布局
pub fn save() {
    let Some(p) = path() else { return };
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let off = snapshot();
    if let Err(e) = std::fs::write(&p, to_json(&off)) {
        eprintln!("[layout] 写入 {} 失败：{}", p.display(), e);
    } else {
        eprintln!("[layout] 已保存 {}", p.display());
    }
}

/// 恢复默认：偏移量清零并删除已保存的 layout.json
pub fn reset_and_clear() {
    if let Ok(mut l) = state().lock() {
        *l = zeros();
    }
    if let Some(p) = path() {
        let _ = std::fs::remove_file(&p);
    }
    eprintln!("[layout] 已恢复默认并清除保存的坐标");
}

/// 取消编辑：丢弃内存里的改动，重新读取磁盘上的已保存坐标
pub fn reload() {
    let disk = load_from_disk();
    if let Ok(mut l) = state().lock() {
        *l = disk;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_missing_or_bad_returns_zero() {
        assert_eq!(parse(""), zeros());
        assert_eq!(parse("{bad"), zeros());
        let bom = parse("\u{feff}{\"clock\":{\"dx\":3,\"dy\":1}}");
        assert_eq!(bom[CLOCK], Off { dx: 3.0, dy: 1.0 });
        let a = parse(r#"{"clock":{"dx":12.5,"dy":-4}}"#);
        assert_eq!(a[CLOCK], Off { dx: 12.5, dy: -4.0 });
        assert_eq!(a[SLIP], Off::ZERO);
    }

    #[test]
    fn json_roundtrip_and_rounds_to_centipixel() {
        let mut off = zeros();
        off[BOTTLE] = Off {
            dx: 10.126,
            dy: -3.444,
        };
        let back = parse(&to_json(&off));
        assert_eq!(
            back[BOTTLE],
            Off {
                dx: 10.13,
                dy: -3.44
            }
        );
        assert_eq!(back[CLOCK], Off::ZERO);
    }
}
