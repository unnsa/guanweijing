// 素材缩放的等价性测试：PIL 的 LANCZOS 与 Rust `image` 的 Lanczos3，
// 同一张图缩到同一尺寸，看看不同实现到底差多少（这是"素材不变"这句话的
// 唯一硬事实来源 —— 缩放核不同就会有像素差）。
//
// 用法： imgtest <输入> <输出> <宽> <高>

use image::imageops::FilterType;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 5 {
        eprintln!("用法: imgtest <in> <out> <w> <h>");
        return;
    }
    let (src, dst) = (&a[1], &a[2]);
    let w: u32 = a[3].parse().unwrap();
    let h: u32 = a[4].parse().unwrap();

    let t0 = std::time::Instant::now();
    let im = image::open(src).expect("解码失败");
    let out = im.resize_exact(w, h, FilterType::Lanczos3);
    out.to_rgba8().save(dst).expect("保存失败");
    println!("{}x{} -> {}x{}  {:?}", im.width(), im.height(), w, h, t0.elapsed());
}
