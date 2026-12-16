//! 皮肤：从 `assets\skins\<名>.json`（由 tools/export_skin.py 从 skins.py 导出）读取
//! 颜色 / 字体 / 锚点，取不到就用与 Python 侧一致的默认值。
//!
//! 为什么不在 Rust 里再写一遍常量：发布版要"换皮肤不改程序"，
//! 而皮肤的唯一真源是 skins.py；两边各写一份迟早会飘。

use std::path::Path;

pub struct Skin {
    v: serde_json::Value,
    #[allow(dead_code)]
    pub name: String,
}

impl Skin {
    pub fn load(path: Option<&Path>, name: &str) -> Skin {
        let v = path
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
            .and_then(|mut v| v.get_mut("skin").map(|s| s.take()))
            .unwrap_or(serde_json::Value::Null);
        Skin { v, name: name.to_string() }
    }

    fn get(&self, key: &str) -> Option<&serde_json::Value> {
        self.v.get(key)
    }

    /// "#rrggbb" → (r, g, b)
    pub fn hex(&self, key: &str, def: (u8, u8, u8)) -> (u8, u8, u8) {
        match self.get(key).and_then(|x| x.as_str()) {
            Some(s) => parse_hex(s).unwrap_or(def),
            None => def,
        }
    }

    /// "#rrggbb" 里的颜色 + 独立的 alpha 键（如 mount_line / mount_line_alpha）
    ///
    /// hex_a / flag 目前没有调用点，但它们是皮肤配置的公共读法
    /// （hex/number/rgb 都在用），留着比每次要用时再写一遍更稳——显式标注，
    /// 免得编译期一直报 dead_code。
    #[allow(dead_code)]
    pub fn hex_a(&self, key: &str, def: u8) -> u8 {
        self.get(key).and_then(|x| x.as_u64()).map(|v| v as u8).unwrap_or(def)
    }

    /// [r, g, b] 三元组
    pub fn rgb(&self, key: &str, def: (u8, u8, u8)) -> (u8, u8, u8) {
        let arr = match self.get(key).and_then(|x| x.as_array()) {
            Some(a) if a.len() >= 3 => a,
            _ => return def,
        };
        let f = |i: usize, d: u8| arr[i].as_u64().map(|v| v as u8).unwrap_or(d);
        (f(0, def.0), f(1, def.1), f(2, def.2))
    }

    pub fn num(&self, key: &str, def: f32) -> f32 {
        self.get(key).and_then(|x| x.as_f64()).map(|v| v as f32).unwrap_or(def)
    }

    #[allow(dead_code)]
    pub fn flag(&self, key: &str, def: bool) -> bool {
        self.get(key).and_then(|x| x.as_bool()).unwrap_or(def)
    }

    pub fn text(&self, key: &str, def: &str) -> String {
        self.get(key).and_then(|x| x.as_str()).unwrap_or(def).to_string()
    }
}

fn parse_hex(s: &str) -> Option<(u8, u8, u8)> {
    let t = s.trim().trim_start_matches('#');
    if t.len() < 6 {
        return None;
    }
    let r = u8::from_str_radix(&t[0..2], 16).ok()?;
    let g = u8::from_str_radix(&t[2..4], 16).ok()?;
    let b = u8::from_str_radix(&t[4..6], 16).ok()?;
    Some((r, g, b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_hex_accepts_with_and_without_hash() {
        assert_eq!(parse_hex("#7f3a2b"), Some((0x7f, 0x3a, 0x2b)));
        assert_eq!(parse_hex("7f3a2b"), Some((0x7f, 0x3a, 0x2b)));
        assert_eq!(parse_hex("  #FFFFFF "), Some((255, 255, 255)));
    }

    #[test]
    fn parse_hex_rejects_short_or_garbage() {
        // 少一位就当成非法：返回 None，调用方落回默认色（半截颜色比默认色更难看）
        assert_eq!(parse_hex("#fff"), None);
        assert_eq!(parse_hex("#12345"), None);
        assert_eq!(parse_hex("#gggggg"), None);
    }

    #[test]
    fn skin_reads_values_and_falls_back() {
        let s = Skin::load(None, "test");
        // 没有文件 → 全部走默认值
        assert_eq!(s.hex("bg", (1, 2, 3)), (1, 2, 3));
        assert_eq!(s.num("fps", 30.0), 30.0);
        assert_eq!(s.text("num_face", "微软雅黑"), "微软雅黑");
        assert!(s.flag("glow", true));
        assert_eq!(s.hex_a("alpha", 128), 128);
        assert_eq!(s.rgb("tone", (4, 5, 6)), (4, 5, 6));
    }
}
