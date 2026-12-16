// 观微镜 · 新渲染内核可行性原型（POC）
//
// 正式构建（release）不弹控制台窗口；调试构建保留 stderr 日志。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
// 本 crate 是纯 Win32/COM 的 FFI 胶水，函数签名本身就是 `unsafe fn`；
// edition 2024 的 unsafe_op_in_unsafe_fn 要求再在函数体里逐句套 unsafe 块，
// 那 190 多处只是样板，读起来更糟。这里显式关掉这条风格 lint（不是行为问题）。
#![allow(unsafe_op_in_unsafe_fn)]
//
// 目的：验证「整帧软件 GDI+ 合成」能否被 GPU 合成取代，同时保住三件事：
//   1) 每像素 alpha 的分层外观（背景半透明，桌面能透出来）
//   2) 始终置顶、不抢焦点、鼠标穿透
//   3) 单核 CPU 从 61% 掉到个位数
//
// 做法：D3D11 交换链（DXGI_ALPHA_MODE_PREMULTIPLIED）+ DwmExtendFrameIntoClientArea(-1)
//      交给 DWM 按每像素 alpha 直接合成；Direct2D 画进交换链后缓冲，然后 Present。
//      全程没有「CPU 把整屏像素拷一遍」这一步 —— 旧实现的主要开销就在这。
//
// 用法： xj_render_poc [--full] [--seconds N] [--width W] [--height H]

mod layout;
mod paths;
mod sensors;
mod shell;
mod skin;
mod variant;

use std::time::{Duration, Instant};
use windows::core::{Interface, Result, HSTRING, PCWSTR};
use windows::Win32::Foundation::{FILETIME, FALSE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateFontW, GetTextExtentPoint32W, ScreenToClient, SelectObject,
    FONT_CHARSET, FONT_CLIP_PRECISION, FONT_OUTPUT_PRECISION, FONT_QUALITY,
    HDC, HFONT, HGDIOBJ,
};
use windows::Win32::Foundation::SIZE;

use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::*;

const CLASS: &str = "XjRenderPoc";

// 抓鼠标：windows-rs 0.101 没有导出这两个（它们本属 WindowsAndMessaging），直接声明
#[link(name = "user32")]
unsafe extern "system" {
    fn SetCapture(hwnd: isize) -> isize;
    fn ReleaseCapture() -> i32;
}

// 1ms 定时器精度：我们的帧节奏从"等垂直同步"改成"自己按到期时刻睡"，
// 默认 15.6ms 的 Sleep 粒度会把 50ms 的节拍睡成 62ms，必须提上来。
#[link(name = "winmm")]
unsafe extern "system" {
    fn timeBeginPeriod(period: u32) -> u32;
}

/// 3 点中值：专治"单发尖峰"。我们自己就以 20fps 在画这块画布，nvidia-smi
/// 报的 utilization 里含着我们自己的那份 GPU 开销，于是读数会在 8%↔21%
/// 之间来回蹦——中值把孤立的尖峰直接滤掉，持续的变化仍然照实跟上。
#[derive(Clone, Copy)]
struct Med3 {
    a: [f32; 3],
    n: usize,
}

impl Med3 {
    fn new() -> Med3 { Med3 { a: [0.0; 3], n: 0 } }
    fn push(&mut self, v: f32) -> f32 {
        self.a = [self.a[1], self.a[2], v];
        if self.n < 3 { self.n += 1; }
        if self.n < 3 { return v; }
        let mut s = self.a;
        s.sort_by(|x, y| x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal));
        s[1]
    }
}

/// 显示量化：带不敏感带的取整。低通之后数值仍在边界上来回蹭（33.4↔33.6、
/// 5.95↔6.05），`{:.0}` 就是一个 33/34、5.9/6.0 来回翻——那就是最后残留的
/// "数字抖动"。这里记住上一次显示值，偏差不到 band 就不动，超过了才取整跳档。
#[derive(Clone, Copy)]
struct Hold {
    shown: f32,
    init: bool,
}

impl Hold {
    fn new() -> Hold { Hold { shown: 0.0, init: false } }
    fn q(&mut self, v: f32, band: f32, step: f32) -> f32 {
        if !self.init {
            self.shown = (v / step).round() * step;
            self.init = true;
            return self.shown;
        }
        if (v - self.shown).abs() >= band {
            self.shown = (v / step).round() * step;
        }
        self.shown
    }
}

/// 5 点滑动均值 / 9 点中值 / 9 点均值 / 3 点均值这四个滤波器已经没人用了
/// （上屏走的是 Med3 + Hold，剑阵/虫云走独立的一路快起慢落），
/// 保留下来只会让编译器一直报 unused，2026-12-15 清理掉。
/// 径向渐变刷的键：半径、颜色、顶透明度、衰减幂。全部按 f32 位模式取整，
/// 免得同一组参数因为最后一位抖动而反复建刷子。
type RadialKey = (u32, u32, (u8, u8, u8), u32, u32);

struct Gfx {
    swap: IDXGISwapChain1,
    dcomp: IDCompositionDevice,          // 重建交换链时要重新 Commit
    visual: IDCompositionVisual,         // 交换链内容挂在它上面
    dxgi: IDXGIDevice,
    dc: ID2D1DeviceContext,
    _target: ID2D1Bitmap1,
    br_panel: ID2D1SolidColorBrush,
    br_accent: ID2D1SolidColorBrush,
    br_text: ID2D1SolidColorBrush,
    br_dim: ID2D1SolidColorBrush,
    fmt_title: IDWriteTextFormat,
    fmt_big: IDWriteTextFormat,
    fmt_small: IDWriteTextFormat,
    dwrite: IDWriteFactory,
    w: f32,
    h: f32,
    // ---- 每帧都会用到的 D2D 资源缓存（P1-1）----
    // CreateTextFormat / CreateTextLayout / CreateGradientStopCollection /
    // CreateLinearGradientBrush 全是 COM 分配，30fps 下每帧几十次。同一个设备
    // 生命周期内这些对象完全可以复用；设备丢失时由 clear_res_caches() 一起作废。
    fmts: std::cell::RefCell<std::collections::HashMap<(u32, String, bool), IDWriteTextFormat>>,
    meas: std::cell::RefCell<std::collections::HashMap<(String, usize), f32>>,
    /// 文本布局缓存。`DrawText(&HSTRING::from(t), …)` 每调一次都会在内部
    /// 新建一个 IDWriteTextLayout，还附带一次 UTF-8→UTF-16 转换。
    /// 这个挂件每帧要画十几个字串、每个字串还带 4~8 向阴影，
    /// 30fps 下就是每秒几千次布局创建——比字符串本身贵两个数量级。
    /// 按 (字串, 格式) 缓存布局后改成 DrawTextLayout 复用。
    lays: std::cell::RefCell<std::collections::HashMap<(String, usize), IDWriteTextLayout>>,
    stops: std::cell::RefCell<std::collections::HashMap<u64, ID2D1GradientStopCollection1>>,
    brs: std::cell::RefCell<std::collections::HashMap<u64, ID2D1LinearGradientBrush>>,
    radials: std::cell::RefCell<std::collections::HashMap<RadialKey, ID2D1RadialGradientBrush>>,
}

/// 渐变键：两段颜色各 4 字节，打包成一个 u64
fn grad_key(c0: (u8, u8, u8, u8), c1: (u8, u8, u8, u8)) -> u64 {
    u32::from_le_bytes([c0.0, c0.1, c0.2, c0.3]) as u64
        | ((u32::from_le_bytes([c1.0, c1.1, c1.2, c1.3]) as u64) << 32)
}

impl Gfx {
    /// 文本格式：按 (字号, 字体, 粗体) 缓存
    unsafe fn fmt(&self, size: f32, face: &str, bold: bool) -> Result<IDWriteTextFormat> {
        let key = (size.to_bits(), face.to_string(), bold);
        if let Some(f) = self.fmts.borrow().get(&key) {
            return Ok(f.clone());
        }
        let weight = if bold { DWRITE_FONT_WEIGHT_BOLD } else { DWRITE_FONT_WEIGHT_NORMAL };
        let f = self.dwrite.CreateTextFormat(
            &HSTRING::from(face), None, weight, DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL, size, &HSTRING::from("zh-CN"))?;
        let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
        self.fmts.borrow_mut().insert(key, f.clone());
        Ok(f)
    }

    /// 文本宽度：DirectWrite 自己的布局度量（自己量自己画，居中才不偏）。
    /// 结果按 (字串, 格式指针) 缓存——CreateTextLayout 每帧几十次也是白烧。
    unsafe fn mw(&self, t: &str, f: &IDWriteTextFormat) -> f32 {
        let key = (t.to_string(), f.as_raw() as usize);
        if let Some(w) = self.meas.borrow().get(&key) {
            return *w;
        }
        let w = self.dwrite.CreateTextLayout(&HSTRING::from(t), f, 10000.0, 1000.0)
            .ok()
            .and_then(|l| {
                let mut m = DWRITE_TEXT_METRICS::default();
                l.GetMetrics(&mut m).ok().map(|_| m.widthIncludingTrailingWhitespace)
            })
            .unwrap_or(0.0);
        self.meas.borrow_mut().insert(key, w);
        w
    }

    /// 取（并缓存）一个字串的布局，画的时候用 DrawTextLayout 复用。
    ///
    /// 顺带加一次 OpenType `tnum`（tabular figures）：让 0-9 等宽。读数从
    /// 9 跳到 10、88 跳到 100 时整行数字不会左右挪，视觉上才稳。
    /// 字体不支持这个特性时 DirectWrite 会安静忽略，不报错，所以不必先探测字体。
    unsafe fn lay(&self, t: &str, f: &IDWriteTextFormat) -> Option<IDWriteTextLayout> {
        let key = (t.to_string(), f.as_raw() as usize);
        if let Some(l) = self.lays.borrow().get(&key) {
            return Some(l.clone());
        }
        let l = self.dwrite.CreateTextLayout(&HSTRING::from(t), f, 10000.0, 1000.0).ok()?;
        if let Ok(l1) = l.cast::<IDWriteTextLayout1>()
            && let Ok(typo) = self.dwrite.CreateTypography()
        {
            // DWRITE_MAKE_OPENTYPE_TAG('t','n','u','m')
            const TAG_TNUM: u32 = u32::from_le_bytes(*b"tnum");
            let feat = DWRITE_FONT_FEATURE {
                nameTag: DWRITE_FONT_FEATURE_TAG(TAG_TNUM),
                parameter: 1,
            };
            if typo.AddFontFeature(feat).is_ok() {
                let range = DWRITE_TEXT_RANGE { startPosition: 0, length: u32::MAX };
                let _ = l1.SetTypography(Some(&typo), range);
            }
        }
        self.lays.borrow_mut().insert(key, l.clone());
        Some(l)
    }

    unsafe fn stops_for(&self, c0: (u8, u8, u8, u8), c1: (u8, u8, u8, u8))
                        -> Result<ID2D1GradientStopCollection1> {
        let key = grad_key(c0, c1);
        if let Some(c) = self.stops.borrow().get(&key) {
            return Ok(c.clone());
        }
        let stop = |p: f32, c: (u8, u8, u8, u8)| D2D1_GRADIENT_STOP {
            position: p,
            color: pc(c.0 as f32 / 255.0, c.1 as f32 / 255.0,
                     c.2 as f32 / 255.0, c.3 as f32 / 255.0),
        };
        let arr = [stop(0.0, c0), stop(1.0, c1)];
        let col = self.dc.CreateGradientStopCollection(
            &arr, D2D1_COLOR_SPACE_SRGB, D2D1_COLOR_SPACE_SRGB,
            D2D1_BUFFER_PRECISION_8BPC_UNORM, D2D1_EXTEND_MODE_CLAMP,
            D2D1_COLOR_INTERPOLATION_MODE_PREMULTIPLIED)?;
        self.stops.borrow_mut().insert(key, col.clone());
        Ok(col)
    }

    /// 线性渐变刷：按颜色对缓存一支，画之前只改端点
    unsafe fn grad(&self, c0: (u8, u8, u8, u8), c1: (u8, u8, u8, u8),
                   p0: windows_numerics::Vector2, p1: windows_numerics::Vector2)
                   -> Result<ID2D1LinearGradientBrush> {
        let key = grad_key(c0, c1);
        let cached = self.brs.borrow().get(&key).cloned();
        let br = match cached {
            Some(b) => b,
            None => {
                let col = self.stops_for(c0, c1)?;
                let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: p0, endPoint: p1 };
                let b = self.dc.CreateLinearGradientBrush(&props, None, &col)?;
                self.brs.borrow_mut().insert(key, b.clone());
                b
            }
        };
        br.SetStartPoint(p0);
        br.SetEndPoint(p1);
        Ok(br)
    }

    /// 竖渐变填充矩形（原 grad_fill 的缓存版）
    unsafe fn fill_grad(&self, r: D2D_RECT_F, c0: (u8, u8, u8, u8), c1: (u8, u8, u8, u8))
                        -> Result<()> {
        let br = self.grad(c0, c1,
            windows_numerics::Vector2 { x: r.left, y: r.top },
            windows_numerics::Vector2 { x: r.left, y: r.bottom })?;
        self.dc.FillRectangle(&r, &br.cast::<ID2D1Brush>()?);
        Ok(())
    }

    /// 椭圆径向渐变刷：色标与半径整场不变、每帧只挪圆心，所以按"半径 + 颜色 +
    /// 透明度 + 幂"缓存一支，命中时调用方只 SetCenter。原先每帧 2 次
    /// CreateGradientStopCollection(5 个色标) + CreateRadialGradientBrush 全部现建现扔。
    unsafe fn radial(&self, rx: f32, ry: f32, rgb: (u8, u8, u8), a_top: f32, power: f32,
                     center: windows_numerics::Vector2) -> Result<ID2D1RadialGradientBrush> {
        let key: RadialKey = (rx.to_bits(), ry.to_bits(), rgb, a_top.to_bits(), power.to_bits());
        if let Some(b) = self.radials.borrow().get(&key) {
            let b = b.clone();
            b.SetCenter(center);
            return Ok(b);
        }
        // Python: α = a_top * ((max(0, 1 - 2*t))^power)，t 为归一化半径，4 段近似幂曲线
        let stops: Vec<D2D1_GRADIENT_STOP> = [0.0_f32, 0.25, 0.5, 0.75, 1.0].iter().map(|v| {
            let base_a = (1.0 - 2.0 * v).max(0.0);
            D2D1_GRADIENT_STOP {
                position: *v,
                color: pc(rgb.0 as f32 / 255.0, rgb.1 as f32 / 255.0, rgb.2 as f32 / 255.0,
                          a_top * base_a.powf(power)),
            }
        }).collect();
        let col = self.dc.CreateGradientStopCollection(
            &stops, D2D1_COLOR_SPACE_SRGB, D2D1_COLOR_SPACE_SRGB,
            D2D1_BUFFER_PRECISION_8BPC_UNORM, D2D1_EXTEND_MODE_CLAMP,
            D2D1_COLOR_INTERPOLATION_MODE_PREMULTIPLIED)?;
        let props = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
            center,
            gradientOriginOffset: windows_numerics::Vector2 { x: 0.0, y: 0.0 },
            radiusX: rx,
            radiusY: ry,
        };
        let b = self.dc.CreateRadialGradientBrush(&props, None, &col)?;
        // 键是按位算的，理论上不会涨；真涨到离谱说明有调用方在传抖动的浮点，整表清掉
        if self.radials.borrow().len() > 32 { self.radials.borrow_mut().clear(); }
        self.radials.borrow_mut().insert(key, b.clone());
        Ok(b)
    }

    /// 设备重建 / 设备丢失后，所有 D2D 派生资源都得作废重建
    fn clear_res_caches(&self) {
        self.fmts.borrow_mut().clear();
        self.meas.borrow_mut().clear();
        self.stops.borrow_mut().clear();
        self.brs.borrow_mut().clear();
        self.radials.borrow_mut().clear();
    }
}

impl Gfx {
    /// 改窗口尺寸：整条交换链重建（不能 ResizeBuffers——D2D 目标位图还引用着旧 buffer，
    /// 那条路径一定 E_INVALID_CALL），再把新交换链挂回合成 visual
    unsafe fn resize(&mut self, w: u32, h: u32) -> Result<()> {
        let factory: IDXGIFactory2 = self.dxgi.GetAdapter()?.GetParent()?;
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: w,
            Height: h,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            Stereo: FALSE,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            Flags: 0,
        };
        self.dc.SetTarget(None);
        let new_swap = factory.CreateSwapChainForComposition(&self.dxgi, &desc, None)?;
        self.visual.SetContent(&new_swap.cast::<windows::core::IUnknown>()?)?;
        self.dcomp.Commit()?;
        self.swap = new_swap;
        let surface: IDXGISurface = self.swap.GetBuffer(0)?;
        let bprops = bmp_props(D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW);
        let target = self.dc.CreateBitmapFromDxgiSurface(&surface, Some(&bprops))?;
        let img: ID2D1Image = target.cast()?;
        self.dc.SetTarget(Some(&img));
        self._target = target;
        self.w = w as f32;
        self.h = h as f32;
        Ok(())
    }
}

/// 换屏模式的横条提示（半透明底 + 两行字），画在整帧之上
unsafe fn draw_move_hint(g: &Gfx, left: f32) {
    let l2 = format!("Ctrl+Alt+M 取消 · {:.0} 秒后自动恢复穿透", left.max(0.0));
    draw_banner(g, "换屏模式 · 拖动窗口到目标屏，松手铺满", &l2);
}

/// 布局编辑模式的横条提示
unsafe fn draw_layout_hint(g: &Gfx) {
    draw_banner(g, "布局编辑 · 左键拖动各项元素调整位置",
                "右键菜单 → 保存当前布局 / 恢复默认布局 / 取消（不保存）");
}

/// 顶部两行横幅（半透明底 + 圆角描边），供换屏/布局编辑提示共用
unsafe fn draw_banner(g: &Gfx, l1: &str, l2: &str) {
    let dc = &g.dc;
    // 字号跟着窗口宽度走：设计尺寸下 19px 太小，隔着半透明底看不清
    let fs = (g.w * 0.031).max(18.0);
    let fs2 = (fs * 0.86).max(15.0);
    let mk = |size: f32| -> Option<IDWriteTextFormat> {
        g.dwrite.CreateTextFormat(&HSTRING::from("Microsoft YaHei UI"), None,
                                  DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_NORMAL,
                                  DWRITE_FONT_STRETCH_NORMAL, size,
                                  &HSTRING::from("zh-CN")).ok()
    };
    let (f1, f2) = match (mk(fs), mk(fs2)) { (Some(a), Some(b)) => (a, b), _ => return };
    let bw = (g.w * 0.92).max(240.0);
    let bh = fs * 2.9;
    let x0 = (g.w - bw) * 0.5;
    let y0 = (g.h * 0.02).max(8.0);
    let r = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F { left: x0, top: y0, right: x0 + bw, bottom: y0 + bh },
        radiusX: 12.0,
        radiusY: 12.0,
    };
    g.br_panel.SetColor(&pc(0.05, 0.09, 0.08, 0.86));
    dc.FillRoundedRectangle(&r, &g.br_panel);
    g.br_accent.SetColor(&pc(0.56, 0.91, 0.70, 0.9));
    dc.DrawRoundedRectangle(&r, &g.br_accent, 1.0, None);
    g.br_text.SetColor(&pc(0.91, 0.96, 0.93, 1.0));
    let lay = D2D_RECT_F { left: x0 + 18.0, top: y0 + fs * 0.35,
                           right: x0 + bw - 18.0, bottom: y0 + fs * 1.7 };
    dc.DrawText(&HSTRING::from(l1), Some(&f1), &lay,
                Some(&g.br_text.cast::<ID2D1Brush>().unwrap()),
                D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
    g.br_dim.SetColor(&pc(0.62, 0.78, 0.70, 1.0));
    let lay2 = D2D_RECT_F { left: x0 + 18.0, top: y0 + fs * 1.75,
                            right: x0 + bw - 18.0, bottom: y0 + fs * 2.8 };
    dc.DrawText(&HSTRING::from(l2), Some(&f2), &lay2,
                Some(&g.br_dim.cast::<ID2D1Brush>().unwrap()),
                D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
}

/// 布局编辑时给光标所在/正在拖动的元素画一圈青绿描边 + 淡底
unsafe fn draw_layout_highlight(g: &Gfx, idx: usize) {
    let dc = &g.dc;
    let kx = g.w / CW;
    let ky = g.h / CH;
    let (l, t, r, b) = layout::bounds(idx);
    let rect = D2D_RECT_F { left: l * kx, top: t * ky, right: r * kx, bottom: b * ky };
    let rr = D2D1_ROUNDED_RECT { rect, radiusX: 14.0 * kx, radiusY: 14.0 * kx };
    g.br_accent.SetColor(&pc(0.56, 0.91, 0.70, 0.10));
    dc.FillRoundedRectangle(&rr, &g.br_accent);
    g.br_accent.SetColor(&pc(0.56, 0.91, 0.70, 0.85));
    dc.DrawRoundedRectangle(&rr, &g.br_accent, (2.0 * kx).max(1.0), None);
}

/// 直通 alpha → 预乘 alpha（交换链是 PREMULTIPLIED，D2D 不替你做这步换算）
fn pc(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r: r * a, g: g * a, b: b * a, a }
}

/// 全项目统一的 BGRA 预乘位图属性。交换链目标、设备重建后的目标、素材精灵、
/// 离屏出图四处都要填同一份 pixelFormat/dpi，写在一处既省重复也免得哪天改了一处漏三处。
fn bmp_props(opts: D2D1_BITMAP_OPTIONS) -> D2D1_BITMAP_PROPERTIES1 {
    D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: opts,
        ..Default::default()
    }
}

/// 读开关型环境变量：**空字符串也算没设**（PowerShell 里 `$env:X=`''` 会留下一个空变量，
/// 之前就因为这个把调试钩子当成开启，出图写到空路径上直接把进程带崩）
fn env_on(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

// ============ 界面状态（托盘/右键菜单改的这几项，渲染循环照着摆放） ============
#[derive(Clone, Copy)]
struct UiState {
    fullscreen: bool,     // 全屏：铺满屏高并水平居中
    scale: f32,           // 面板态：高度占屏高的比例
    movable: bool,        // 换屏模式（仅全屏态）：临时解除穿透，可拖动
    move_at: std::time::Instant,
    hint_until: std::time::Instant,
    pos: Option<(i32, i32)>,   // 面板态保存的位置（Shift 拖动后落盘；None = 用九宫格 anchor）
    anchor: u8,                // 横屏九宫格位置（0~8，默认 5 右侧居中）；竖屏时忽略
    dragging: bool,            // 正在手动拖动（Shift+左键 / 全屏换屏 / 布局编辑拖元素）
    drag_off: (i32, i32),      // 拖动起点：光标 - 窗口左上角
    layout_edit: bool,         // 自定义布局编辑模式（窗口可接收鼠标，拖动元素）
    drag_group: Option<usize>, // 当前拖着的布局元素下标（None = 在拖窗口）
    drag_last: (f32, f32),     // 上一次光标的设计坐标
}

impl UiState {
    fn base() -> UiState {
        UiState {
            fullscreen: false,
            scale: shell::DEFAULT_SCALE,
            movable: false,
            move_at: std::time::Instant::now(),
            hint_until: std::time::Instant::now(),
            pos: None,
            anchor: shell::ANCHOR_DEFAULT,
            dragging: false,
            drag_off: (0, 0),
            layout_edit: false,
            drag_group: None,
            drag_last: (0.0, 0.0),
        }
    }
    fn snap(&self) -> (bool, f32, Option<(i32, i32)>, u8) {
        (self.fullscreen, self.scale, self.pos, self.anchor)
    }
}

static UI_LOCK: OnceLock<std::sync::Mutex<UiState>> = OnceLock::new();
static NEED_UI: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static MSG_LOG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// 剑阵的平滑状态。
/// 以前是三个全局原子（BLADES / P_SMOOTH / C_SMOOTH），离线出图、`--sheet`、
/// 改尺寸重建场景全都共享同一份历史，于是"同一组数据两次出图不一样"。
/// 现在收进渲染线程本地的 RingState，出图和重建时显式 reset。
#[derive(Clone, Copy)]
struct RingState {
    p: f32,       // 平滑后的占用（涨快落慢的 EMA）
    target: f32,  // 迟滞后的目标柄数
    c: f32,       // 缓动后的实际柄数
    init: bool,
}

thread_local! {
    static RING: std::cell::RefCell<RingState> =
        const { std::cell::RefCell::new(RingState { p: 0.0, target: 0.0, c: 0.0, init: false }) };
}

/// 回到"还没画过"的初始态：出图前、重建场景后都要调一次
fn ring_reset() {
    RING.with(|r| *r.borrow_mut() = RingState { p: 0.0, target: 0.0, c: 0.0, init: false });
}

fn ui() -> &'static std::sync::Mutex<UiState> {
    UI_LOCK.get_or_init(|| {
        // 上次的尺寸/位置/全屏状态接着用：挂件不能每次开机都跳回默认站位
        let c = shell::cfg_load();
        let mut s = UiState::base();
        s.scale = c.scale;
        s.fullscreen = c.fullscreen;
        s.anchor = c.anchor;
        s.pos = match (c.x, c.y) { (Some(x), Some(y)) => Some((x, y)), _ => None };
        std::sync::Mutex::new(s)
    })
}

/// 把当前界面状态落盘（尺寸/位置/全屏）
fn save_cfg() {
    let (scale, full, pos, anchor) = match ui().lock() {
        Ok(u) => (u.scale, u.fullscreen, u.pos, u.anchor),
        Err(_) => (shell::DEFAULT_SCALE, false, None, shell::ANCHOR_DEFAULT),
    };
    shell::cfg_save(&shell::Cfg {
        x: pos.map(|p| p.0),
        y: pos.map(|p| p.1),
        scale,
        fullscreen: full,
        anchor,
    });
}

fn state() -> UiState {
    ui().lock().map(|u| *u).unwrap_or(UiState::base())
}

/// Shift 是否按下。窗口不抢焦点，只能用全局键状态查
fn shift_down() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_SHIFT};
    unsafe { (GetAsyncKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0 }
}

/// 光标在设计画布（1440×2560）上的坐标；窗口按屏高缩放，按客户区宽高换算
unsafe fn client_design(hwnd: HWND) -> Option<(f32, f32)> {
    let mut r = RECT::default();
    let _ = GetClientRect(hwnd, &mut r);
    if r.right <= r.left || r.bottom <= r.top {
        return None;
    }
    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    let _ = ScreenToClient(hwnd, &mut pt);
    let x = pt.x as f32 * CW / (r.right - r.left) as f32;
    let y = pt.y as f32 * CH / (r.bottom - r.top) as f32;
    Some((x, y))
}

/// 换屏模式：解除穿透，让窗口能接住鼠标；8 秒内不拖走就自动收回去
const MOVE_TIMEOUT_S: f32 = 8.0;

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if MSG_LOG.swap(false, std::sync::atomic::Ordering::SeqCst) {
        eprintln!("[msg] {} wp={} lp={}", msg, w.0, l.0);
        MSG_LOG.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    match msg {
        // 命中测试：面板态收鼠标（右键菜单 / Shift 拖动 / 滚轮都靠它），
        // 只有全屏态才是穿透的（不挡游戏和桌面），换屏模式再临时解除穿透。
        WM_NCHITTEST => {
            let s = state();
            LRESULT(if s.fullscreen && !s.movable && !s.layout_edit {
                HTTRANSPARENT as isize
            } else {
                HTCLIENT as isize
            })
        }
        // 左键按下：① 布局编辑态点到元素 → 拖元素 ② 全屏换屏模式 → 抓窗拖动
        // ③ 面板态按住 Shift → 抓窗拖动
        WM_LBUTTONDOWN => {
            let s = state();
            if s.layout_edit
                && !s.dragging
                && let Some((mx, my)) = client_design(hwnd)
                && let Some(i) = layout::hit_test(mx, my)
            {
                if let Ok(mut u) = ui().lock() {
                    u.dragging = true;
                    u.drag_group = Some(i);
                    u.drag_last = (mx, my);
                }
                let _ = SetCapture(hwnd.0 as isize);
                return LRESULT(0);
            }
            if s.movable || (!s.fullscreen && shift_down()) {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let mut r = RECT::default();
                let _ = GetWindowRect(hwnd, &mut r);
                if let Ok(mut u) = ui().lock() {
                    u.dragging = true;
                    u.drag_off = (pt.x - r.left, pt.y - r.top);
                }
                let _ = SetCapture(hwnd.0 as isize);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let s = state();
            if s.dragging && s.drag_group.is_some() {
                // 布局编辑：按设计坐标增量平移元素（只改内存里的偏移，确认后才落盘）
                if let Some((mx, my)) = client_design(hwnd)
                    && let Ok(mut u) = ui().lock()
                {
                    let (lx, ly) = u.drag_last;
                    let (dx, dy) = (mx - lx, my - ly);
                    if dx != 0.0 || dy != 0.0 {
                        if let Some(i) = u.drag_group {
                            layout::translate(i, dx, dy);
                        }
                        u.drag_last = (mx, my);
                    }
                }
                return LRESULT(0);
            }
            if s.dragging {
                // 中途松开 Shift 就停手（面板态），避免"粘"在鼠标上
                if !s.movable && !shift_down() {
                    if let Ok(mut u) = ui().lock() { u.dragging = false; }
                    let _ = ReleaseCapture();
                    return LRESULT(0);
                }
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let (ox, oy) = s.drag_off;
                let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), pt.x - ox, pt.y - oy, 0, 0,
                                     SWP_NOSIZE | SWP_NOACTIVATE);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let s = state();
            if s.dragging && s.drag_group.is_some() {
                // 布局编辑：松手只是停住，右键菜单里确认后才保存
                let _ = ReleaseCapture();
                if let Ok(mut u) = ui().lock() {
                    u.dragging = false;
                    u.drag_group = None;
                }
                return LRESULT(0);
            }
            if s.dragging {
                let _ = ReleaseCapture();
                if let Ok(mut u) = ui().lock() { u.dragging = false; }
                let mut r = RECT::default();
                let _ = GetWindowRect(hwnd, &mut r);
                if s.movable {
                    // 全屏换屏：松手就按窗口当前所在屏重新铺满 + 恢复穿透
                    if let Ok(mut u) = ui().lock() {
                        u.movable = false;
                        u.hint_until = std::time::Instant::now();
                    }
                    NEED_UI.store(true, std::sync::atomic::Ordering::SeqCst);
                } else {
                    // 面板态：记住自定义位置（夹回屏内，别让用户把挂件拖丢）
                    let (cx, cy, _, _) = shell::target_rect(hwnd, false, s.scale, Some((r.left, r.top)), s.anchor);
                    if (cx, cy) != (r.left, r.top) {
                        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), cx, cy, 0, 0,
                                             SWP_NOSIZE | SWP_NOACTIVATE);
                    }
                    if let Ok(mut u) = ui().lock() { u.pos = Some((cx, cy)); }
                    save_cfg();
                }
            }
            LRESULT(0)
        }
        // 滚轮改尺寸（5% 一档）。窗口不抢焦点，滚轮靠系统"滚动非活动窗口"送到光标下的窗口
        WM_MOUSEWHEEL => {
            if !state().fullscreen {
                let raw = ((w.0 >> 16) & 0xFFFF) as i16;
                let step = if raw > 0 { 0.05 } else { -0.05 };
                let s = state();
                let ns = shell::clamp_scale(s.scale + step);
                if (ns - s.scale).abs() > 0.001 {
                    if let Ok(mut u) = ui().lock() { u.scale = ns; }
                    save_cfg();
                    NEED_UI.store(true, std::sync::atomic::Ordering::SeqCst);
                }
            }
            LRESULT(0)
        }
        // 右键：出菜单（和托盘图标同一个菜单）
        WM_RBUTTONUP | WM_CONTEXTMENU => {
            show_menu(hwnd);
            LRESULT(0)
        }
        // 托盘图标：右键出菜单，双击直接显/隐
        shell::WM_TRAY => {
            let ev = (l.0 as u32) & 0xFFFF;
            match ev {
                WM_LBUTTONDBLCLK => { toggle_visible(hwnd); }
                WM_RBUTTONUP | WM_CONTEXTMENU => { show_menu(hwnd); }
                _ => {}
            }
            LRESULT(0)
        }
        WM_HOTKEY => {
            match w.0 as i32 {
                shell::HK_TOGGLE => toggle_visible(hwnd),
                // Ctrl+Alt+F11 全屏开关
                shell::HK_FULL => {
                    if let Ok(mut u) = ui().lock() {
                        u.fullscreen = !u.fullscreen;
                        u.movable = false;
                    }
                    save_cfg();
                    NEED_UI.store(true, std::sync::atomic::Ordering::SeqCst);
                }
                // Ctrl+Alt+M 换屏：只有全屏态才需要（面板态本来就能 Shift 拖）
                shell::HK_MOVE => {
                    let s = state();
                    if s.fullscreen {
                        let now = std::time::Instant::now();
                        let was = s.movable;
                        if let Ok(mut u) = ui().lock() {
                            u.movable = !was;
                            u.move_at = now;
                            u.hint_until = if was { now } else {
                                now + std::time::Duration::from_secs_f32(MOVE_TIMEOUT_S)
                            };
                        }
                        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                        NEED_UI.store(true, std::sync::atomic::Ordering::SeqCst);
                    } else {
                        eprintln!("[hk] 换屏只在全屏态可用");
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
}

/// 右键菜单：一处实现，托盘图标和挂件右键共用，行为与 v1.1 完全一致
unsafe fn show_menu(hwnd: HWND) {
    let s = state();
    let vis = IsWindowVisible(hwnd).as_bool();
    let landscape = shell::screen_is_landscape(hwnd);
    let anchor = if s.pos.is_some() { None } else { Some(s.anchor) };
    let m = shell::MenuState {
        autostart_on: shell::autostart_get(),
        visible: vis,
        fullscreen: s.fullscreen,
        movable: s.movable,
        scale: s.scale,
        layout_edit: s.layout_edit,
        landscape,
        anchor,
    };
    let cmd = shell::popup_menu(hwnd, &m);
    match cmd {
        shell::IDM_SHOW => toggle_visible(hwnd),
        shell::IDM_AUTOSTART => {
            let _ = shell::autostart_set(!shell::autostart_get());
        }
        shell::IDM_QUIT => { PostQuitMessage(0); }
        shell::IDM_ABOUT => { shell::about(); }
        shell::IDM_SUPPORT => { shell::support(hwnd); }
        shell::IDM_SKIN_OPEN => {
            shell::open_skin_dir(&paths::asset_root());
        }
        // 自定义布局：进入编辑（解除穿透，左键拖元素；右键出保存/恢复/取消）
        shell::IDM_LAYOUT_EDIT => {
            if let Ok(mut u) = ui().lock() {
                u.layout_edit = true;
                u.dragging = false;
                u.drag_group = None;
                u.movable = false;
                u.hint_until = std::time::Instant::now();
            }
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            eprintln!("[layout] 进入布局编辑");
        }
        // 确认并保存当前布局到 %APPDATA%\观微镜\layout.json
        shell::IDM_LAYOUT_SAVE => {
            layout::save();
            if let Ok(mut u) = ui().lock() {
                u.layout_edit = false;
                u.dragging = false;
                u.drag_group = None;
            }
            let _ = ReleaseCapture();
            eprintln!("[layout] 布局已确认");
        }
        // 恢复默认坐标并删除已保存的 layout.json
        shell::IDM_LAYOUT_RESET => {
            layout::reset_and_clear();
            if let Ok(mut u) = ui().lock() {
                u.layout_edit = false;
                u.dragging = false;
                u.drag_group = None;
            }
            let _ = ReleaseCapture();
        }
        // 取消编辑：丢弃本次改动，退回上次保存的坐标
        shell::IDM_LAYOUT_CANCEL => {
            layout::reload();
            if let Ok(mut u) = ui().lock() {
                u.layout_edit = false;
                u.dragging = false;
                u.drag_group = None;
            }
            let _ = ReleaseCapture();
            eprintln!("[layout] 取消布局编辑");
        }
        // 全屏：铺满屏高并居中，再点一次回到面板态
        shell::IDM_FULL => {
            if let Ok(mut u) = ui().lock() {
                u.fullscreen = !u.fullscreen;
                u.movable = false;
            }
            save_cfg();
            NEED_UI.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        // 横屏屏幕位置（九宫格）：选中后清掉自由拖动坐标，回到面板态并按格子对齐
        c if c >= shell::IDM_POS_BASE
            && ((c - shell::IDM_POS_BASE) as usize) < shell::POS_LABELS.len() => {
            let idx = (c - shell::IDM_POS_BASE) as u8;
            if let Ok(mut u) = ui().lock() {
                u.anchor = idx;
                u.pos = None;
                u.fullscreen = false;
                u.movable = false;
            }
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            save_cfg();
            NEED_UI.store(true, std::sync::atomic::Ordering::SeqCst);
            eprintln!("[ui] 屏幕位置 -> {}", shell::POS_LABELS[idx as usize]);
        }
        // 换屏（仅全屏态）：解除穿透、进入可拖动，同时挂一条横幅提示
        shell::IDM_MOVE => {
            let now = std::time::Instant::now();
            let was = s.movable;
            if let Ok(mut u) = ui().lock() {
                u.movable = !was;
                u.move_at = now;
                u.hint_until = if was { now } else {
                    now + std::time::Duration::from_secs_f32(MOVE_TIMEOUT_S)
                };
            }
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            NEED_UI.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        c if c >= shell::IDM_SCALE_BASE
            && ((c - shell::IDM_SCALE_BASE) as usize) < shell::SCALES.len() => {
            let k = shell::SCALES[(c - shell::IDM_SCALE_BASE) as usize];
            if let Ok(mut u) = ui().lock() { u.scale = k; u.fullscreen = false; }
            save_cfg();
            NEED_UI.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        _ => {}
    }
}

/// 显示/隐藏：用 SW_SHOWNOACTIVATE，别把用户正在打字的焦点抢走
unsafe fn toggle_visible(hwnd: HWND) {
    if IsWindowVisible(hwnd).as_bool() {
        let _ = ShowWindow(hwnd, SW_HIDE);
    } else {
        let (full, scale, pos, anchor) = match ui().lock() {
            Ok(u) => u.snap(),
            Err(_) => (false, shell::DEFAULT_SCALE, None, shell::ANCHOR_DEFAULT),
        };
        let (x, y, ww, hh) = shell::target_rect(hwnd, full, scale, pos, anchor);
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, ww, hh,
                             SWP_NOACTIVATE | SWP_SHOWWINDOW);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
}

use std::sync::OnceLock;

static CLOCK: OnceLock<String> = OnceLock::new();
const SHICHEN: [&str; 12] = ["子", "丑", "寅", "卯", "辰", "巳", "午", "未", "申", "酉", "戌", "亥"];

/// 题时刻：默认读系统本地时间（v1.1 就是每分钟刷新一次），`--clock HH:MM` 只是
/// 出对照图时钉住时间轴的调试开关。之前这里只有 OnceLock，正式挂件模式下永远
/// 拿不到值 → 一直显示兜底的 "16:48"，时钟不走。
fn clock() -> String {
    if let Some(s) = CLOCK.get() {
        return s.clone();
    }
    // 每帧都 GetLocalTime + format 一次没必要：分钟没变就复用上次的串。
    // （文本布局那边也有缓存，但先在这里省掉 format 的分配更直接。）
    thread_local! {
        static LAST: std::cell::RefCell<(i32, String)> = const { std::cell::RefCell::new((-1, String::new())) };
    }
    use windows::Win32::System::SystemInformation::GetLocalTime;
    unsafe {
        let st = GetLocalTime();
        let key = (st.wHour as i32) * 60 + st.wMinute as i32;
        LAST.with(|c| {
            let mut c = c.borrow_mut();
            if c.0 != key {
                *c = (key, format!("{:02}:{:02}", st.wHour, st.wMinute));
            }
            c.1.clone()
        })
    }
}

/// "HH:MM" → 一天中的小时数（带小数），色温插值用
fn hour_f(s: &str) -> f32 {
    let mut it = s.split(':');
    let h: f32 = it.next().and_then(|x| x.trim().parse().ok()).unwrap_or(0.0);
    let m: f32 = it.next().and_then(|x| x.trim().parse().ok()).unwrap_or(0.0);
    (h + m / 60.0).rem_euclid(24.0)
}

/// 时辰色温：一天四个锚点，按小时线性插值，返回（叠色, 强度）。
/// 强度刻意压在 3%~6%：目标是"画面跟着时辰呼吸"，不是让人看出蒙了一层色。
fn tint_of_hour(hour: f32) -> ((u8, u8, u8), f32) {
    // (小时, 颜色, 强度)：子夜冷蓝 → 卯时青白 → 午时暖金 → 酉时橘
    const ANCHOR: [(f32, (u8, u8, u8), f32); 4] = [
        (0.0, (58, 84, 150), 0.055),
        (6.0, (128, 190, 205), 0.032),
        (12.0, (255, 210, 150), 0.028),
        (18.0, (255, 152, 86), 0.050),
    ];
    let h = hour.rem_euclid(24.0);
    let mut i = ANCHOR.len() - 1;
    for (k, a) in ANCHOR.iter().enumerate() {
        if a.0 <= h {
            i = k;
        }
    }
    let (h0, c0, a0) = ANCHOR[i];
    let (h1, c1, a1) = ANCHOR[(i + 1) % ANCHOR.len()];
    let span = (h1 - h0).rem_euclid(24.0);
    let t = if span <= 0.0 { 0.0 } else { (h - h0).rem_euclid(24.0) / span };
    let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    ((mix(c0.0, c1.0), mix(c0.1, c1.1), mix(c0.2, c1.2)), a0 + (a1 - a0) * t)
}

thread_local! {
    /// 每帧要画的数值文本：调用点 id + 量化值 → 文本。
    /// 读数没变就不再 format!（原先 30fps 下每秒几百次小分配）。
    static NUM_TXT: std::cell::RefCell<std::collections::HashMap<(u8, i64), std::rc::Rc<str>>>
        = std::cell::RefCell::new(std::collections::HashMap::new());
}

/// 数值文本按「调用点 + 量化值」缓存；`&*num_txt(…)` 就能当 &str 用。
/// 上限 512 条：读数刷一整天也不会无限长，真溢了就整表清掉重来。
fn num_txt(id: u8, key: i64, mk: impl FnOnce() -> String) -> std::rc::Rc<str> {
    NUM_TXT.with(|c| {
        let mut m = c.borrow_mut();
        if let Some(s) = m.get(&(id, key)) {
            return s.clone();
        }
        let s: std::rc::Rc<str> = std::rc::Rc::from(mk());
        if m.len() > 512 {
            m.clear();
        }
        m.insert((id, key), s.clone());
        s
    })
}

/// 字体回退：华文楷体/华文行楷是 Office/字体包带的，干净 Windows 上不一定有。
/// DirectWrite 找不到家族会静默退回默认字体，版面立刻走样（还容易被看成"字叠了"）。
/// 这里按文件存在与否退到系统自带楷体，再退到雅黑。
///
/// 字体目录不能写死 `C:\Windows\Fonts`：系统盘不一定是 C，而且每用户安装的
/// 字体在 `%LOCALAPPDATA%\Microsoft\Windows\Fonts`，只查前者会误判"没有"。
fn face_of(name: &str) -> String {
    fn font_dirs() -> Vec<std::path::PathBuf> {
        let mut v: Vec<std::path::PathBuf> = Vec::new();
        if let Some(w) = std::env::var_os("WINDIR") {
            v.push(std::path::PathBuf::from(w).join("Fonts"));
        }
        v.push(std::path::PathBuf::from(r"C:\Windows\Fonts"));   // WINDIR 缺失时兜底
        if let Some(l) = std::env::var_os("LOCALAPPDATA") {
            v.push(std::path::PathBuf::from(l).join("Microsoft").join("Windows").join("Fonts"));
        }
        v
    }
    fn has(f: &str) -> bool {
        font_dirs().iter().any(|d| d.join(f).is_file())
    }
    match name {
        "华文楷体" => {
            if has("STKAITI.TTF") { name.to_string() }
            else if has("simkai.ttf") { "楷体".to_string() }
            else { "Microsoft YaHei".to_string() }
        }
        "华文行楷" => {
            if has("STXINGKA.TTF") { name.to_string() }
            else if has("STKAITI.TTF") { "华文楷体".to_string() }
            else if has("simkai.ttf") { "楷体".to_string() }
            else { "Microsoft YaHei".to_string() }
        }
        "楷体" => if has("simkai.ttf") { name.to_string() } else { "Microsoft YaHei".to_string() },
        "Microsoft YaHei" => if has("msyh.ttc") { name.to_string() } else { "SimHei".to_string() },
        _ => name.to_string(),
    }
}

fn clk_hour(s: &str) -> u32 {
    s.split(":").next().and_then(|v| v.trim().parse().ok()).unwrap_or(16)
}

/// GDI 文本度量的缓存：(共享 DC, (字号, 字重, 字体名) → HFONT)
type MeasCache = (Option<HDC>, std::collections::HashMap<(i32, i32, String), HFONT>);

/// 与原稿 measure_text 同口径的文本宽度：原稿用 GDI GetTextExtentPoint32W
/// （不是 GDI+ MeasureString），两侧字号/字重不同会给出一两个像素的差；
/// 居中排版全靠这个宽度，所以这里必须走同一条 API，而不是 DirectWrite 度量。
fn meas_gdi(s: &str, size: i32, bold: bool, face: &str) -> i32 {
    use std::cell::RefCell;
    use std::collections::HashMap;
    thread_local! {
        static CACHE: RefCell<MeasCache> =
            RefCell::new((None, HashMap::new()));
    }
    unsafe {
        CACHE.with(|c| {
            let mut g = c.borrow_mut();
            if g.0.is_none() {
                g.0 = Some(CreateCompatibleDC(None));
            }
            let hdc = g.0.unwrap();
            let key = (size, if bold { 700 } else { 400 }, face.to_string());
            let hf = *g.1.entry(key.clone()).or_insert_with(|| {
                CreateFontW(-size, 0, 0, 0, key.1, 0, 0, 0,
                            FONT_CHARSET(1), FONT_OUTPUT_PRECISION(0),
                            FONT_CLIP_PRECISION(0), FONT_QUALITY(5), 0,
                            &HSTRING::from(face))
            });
            let old = SelectObject(hdc, HGDIOBJ(hf.0));
            let wide: Vec<u16> = s.encode_utf16().collect();
            let mut sz = SIZE::default();
            let ok = GetTextExtentPoint32W(hdc, &wide, &mut sz);
            SelectObject(hdc, old);
            if ok.as_bool() { sz.cx } else { 0 }
        })
    }
}

/// 单实例：拿到互斥体返回 Ok(Some(handle))，已有实例在跑返回 Ok(None)。
/// 名字与 Python 版一致（`Local\GuanWeiJing.HUD.SingleInstance`），
/// 这样老版本在跑时新内核也不会叠出第二套挂件。
///
/// 判定方式改成"先 OpenMutexW 探一眼"：以前用 CreateMutexW 之后再读
/// GetLastError()==183，那要求封装内部没动过 last error，升级 windows crate
/// 就可能静默失效；而且 Err 分支一律当成"已有实例"，权限错误也双击没反应。
const MUTEX_NAME: &str = r"Local\GuanWeiJing.HUD.SingleInstance";

fn single_instance() -> Result<Option<windows::Win32::Foundation::HANDLE>> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        CreateMutexW, OpenMutexW, SYNCHRONIZATION_ACCESS_RIGHTS,
    };
    const SYNCHRONIZE: SYNCHRONIZATION_ACCESS_RIGHTS = SYNCHRONIZATION_ACCESS_RIGHTS(0x0010_0000);
    let name = HSTRING::from(MUTEX_NAME);
    unsafe {
        if let Ok(h) = OpenMutexW(SYNCHRONIZE, false, &name) {
            // 打得开 = 已经有一个实例持有它
            let _ = CloseHandle(h);
            return Ok(None);
        }
        CreateMutexW(None, false, &name).map(Some)
    }
}

/// 最小日志：发布版是 `windows_subsystem = "windows"`，eprintln 无处可去，
/// 出错（重建失败、设备丢失、单实例异常）必须落到文件才看得见
fn log_path() -> Option<std::path::PathBuf> {
    let appdata = std::env::var_os("APPDATA")?;
    Some(std::path::PathBuf::from(appdata).join("观微镜").join("xj.log"))
}

fn logline(msg: &str) {
    use std::io::Write;
    let Some(p) = log_path() else { return };
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    // 只留最近约 256KB，别让日志无限长
    if let Ok(m) = std::fs::metadata(&p)
        && m.len() > 256 * 1024 {
            let _ = std::fs::remove_file(&p);
        }
    let stamp = {
        use windows::Win32::System::SystemInformation::GetLocalTime;
        let t = unsafe { GetLocalTime() };
        format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
                t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds)
    };
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
        let _ = writeln!(f, "{} {}", stamp, msg);
    }
    // 调试构建下同时打 stderr，跑 cargo run 时照样能看见
    eprintln!("{}", msg);
}

/// 场景/设备资源重建时，把跟着旧素材走的缓存一起丢掉
/// （soft_ellipse 的位图、玄冰鼎火焰帧、剑阵的平滑状态都绑着旧场景/旧设备）
fn clear_render_caches() {
    soft_cache_clear();
    xd_wave_clear();
    ring_reset();
}

/// 重建交换链 + 场景素材；失败不往外抛。
/// `resize` 会先 SetTarget(None)，所以失败时必须按原尺寸修回来，否则后面
/// 每一帧都没有绘制目标；修不回来就只留下日志，交给调用方决定要不要退出。
unsafe fn rebuild(gfx: &mut Gfx, sc: &mut Option<Scene>, w: u32, h: u32) -> bool {
    let (ow, oh) = (gfx.w.max(1.0) as u32, gfx.h.max(1.0) as u32);
    // 尺寸无关的素材照旧借过来用：改尺寸时只换交换链 + 重烘背景，
    // 不再把剑阵/器物/元婴那一堆重新解码重烘（那是 1.7 秒的白工）。
    // 设备丢失时调用方会先把 sc 置 None，于是这里会老老实实重建。
    let reuse = sc.as_ref().map(|s| s.a.clone());
    match gfx.resize(w, h).and_then(|_| build_scene(gfx, reuse.as_ref(), w, h)) {
        Ok(s) => {
            *sc = Some(s);
            clear_render_caches();
            true
        }
        Err(e) => {
            logline(&format!("[ui] 重建 {}x{} 失败：{:?}", w, h, e));
            if (w, h) != (ow, oh) {
                match gfx.resize(ow, oh).and_then(|_| build_scene(gfx, reuse.as_ref(), ow, oh)) {
                    Ok(s) => {
                        *sc = Some(s);
                        clear_render_caches();
                        logline(&format!("[ui] 已回退到 {}x{}", ow, oh));
                    }
                    Err(e2) => logline(&format!("[ui] 回退 {}x{} 也失败：{:?}", ow, oh, e2)),
                }
            }
            false
        }
    }
}

fn run() -> Result<()> {
    let mut w: i32 = 1600;
    let mut h: i32 = 900;
    let mut seconds: u64 = 20;
    let mut full = false;
    let mut fps_cap: f32 = 0.0;
    let mut sheet = false;
    let mut scene_mode = false;
    let mut shoot_path: Option<String> = None;
    let mut bench_n: Option<u32> = None;
    let mut resize_bench = false;
    let mut snap = Snap::default();
    let argv: Vec<String> = std::env::args().collect();
    let mut i = 1;
    while i < argv.len() {
        match argv[i].as_str() {
            "--full" => full = true,
            "--sheet" => sheet = true,
            "--scene" => scene_mode = true,
            "--clock" => {
                i += 1;
                if let Some(s) = argv.get(i) {
                    let _ = CLOCK.set(s.clone());
                }
            }
            "--snap" => {
                i += 1;
                if let Some(s) = argv.get(i) {
                    snap = parse_snap(s);
                }
            }
            "--shoot" => {
                i += 1;
                shoot_path = argv.get(i).cloned();
            }
            // 性能基准：把同一帧离屏连画 N 次，只报 draw_scene 的 CPU 提交耗时。
            // 用途是横向比较编译选项（opt-level / lto），不是测真实帧率。
            "--bench" => {
                i += 1;
                bench_n = Some(argv.get(i).and_then(|s| s.parse().ok()).unwrap_or(120));
                scene_mode = true;
            }
            // 改尺寸基准：按面板态那几档比例依次重建，打印每次重建耗时。
            // 冷 = 该尺寸第一次来，温 = 同一个尺寸紧接着再来一次（缓存该命中）。
            "--resize-bench" => {
                resize_bench = true;
                scene_mode = true;
            }
            "--seconds" => {
                i += 1;
                seconds = argv.get(i).and_then(|s| s.parse().ok()).unwrap_or(20);
            }
            "--width" => {
                i += 1;
                w = argv.get(i).and_then(|s| s.parse().ok()).unwrap_or(1600);
            }
            "--fps" => {
                i += 1;
                fps_cap = argv.get(i).and_then(|s| s.parse().ok()).unwrap_or(0.0);
            }
            "--height" => {
                i += 1;
                h = argv.get(i).and_then(|s| s.parse().ok()).unwrap_or(900);
            }
            "--autostart" => {},   // 开机自启启动时带上，行为上不需要额外处理
            "--probe" => {
                let mut s = sensors::Sensors::new();
                let _ = s.poll();
                std::thread::sleep(Duration::from_millis(1500));
                let l = s.poll();
                println!(
                    "cpu_name={:?} cpu={:.1}% {:.1}C {:.0}MHz {:.1}W | gpu={:.0}% {:.1}C {:.0}MHz {:.1}W vram={:.0}/{:.0} fan={:.0} | ram={:.0}/{:.0} | net={:.0}/{:.0}K/s",
                    l.cpu_name, l.cpu_load, l.cpu_temp, l.cpu_clock, l.cpu_power,
                    l.gpu_load, l.gpu_temp, l.gpu_clock, l.gpu_power,
                    l.vram_used, l.vram_total, l.gpu_fan,
                    l.ram_used, l.ram_total, l.net_up, l.net_down
                );
                return Ok(());
            }
            _ => {}
        }
        i += 1;
    }

    // 单实例：命名的内核互斥体（与 Python 版同名，两个版本不会同时站到桌面上）。
    // 已经在跑时第二次双击"什么都不做"——不弹气泡、不抢焦点、直接静默退出。
    // 调试/出图参数（--sheet / --scene / --shoot / --clock / --snap）自己跳过，
    // 挂件正在跑的时候也要能出对照图（以前必须先手动设 XJ_ALLOW_MULTI）。
    let debug_args = sheet || scene_mode || shoot_path.is_some()
        || CLOCK.get().is_some()
        || argv.iter().any(|a| a == "--snap" || a == "--probe");
    let mut _instance: Option<windows::Win32::Foundation::HANDLE> = None;
    if !debug_args && env_on("XJ_ALLOW_MULTI").is_none() {
        match single_instance() {
            // 句柄必须活到进程结束：绑在 run() 的局部变量上，别让它在语句结束就丢
            Ok(Some(h)) => _instance = Some(h),
            Ok(None) => return Ok(()),
            // 创建失败（权限/命名空间等）不能当成"已有实例"——那会变成双击完全
            // 没反应、无日志、无提示。记一笔日志，照常往下跑。
            Err(e) => logline(&format!("[single] 创建互斥体失败：{:?}，按无单实例继续", e)),
        }
    }

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = timeBeginPeriod(1);   // 见上面 winmm 注释：帧节奏要 1ms 粒度

        let screen_w = GetSystemMetrics(SM_CXSCREEN);
        let screen_h = GetSystemMetrics(SM_CYSCREEN);
        // 不带动任何开发参数 = 正式挂件模式：竖幅贴屏、托盘、热键、真读数
        let widget = !scene_mode && !sheet && !full && shoot_path.is_none();
        let mut wx = 0;
        let mut wy = 0;
        if widget {
            if let Ok(u) = ui().lock() {
                let (x, y, ww, hh) = shell::target_rect(HWND(std::ptr::null_mut()), u.fullscreen, u.scale, u.pos, u.anchor);
                wx = x;
                wy = y;
                w = ww;
                h = hh;
            }
            scene_mode = true;
            if fps_cap == 0.0 {
                // v1.1 面板态跑的是 30fps（皮肤 anim_fps=30），这里对齐；
                // 20fps 时慢速呼吸/剑阵一格一格走，看着就是"动画在抖"。
                fps_cap = 30.0;
            }
        }
        if full {
            w = screen_w;
            h = screen_h;
        }
        if sheet {
            // 与 _ref_sheet.py 同尺寸、同位置，保证截屏可逐像素对照
            w = 720;
            h = 1280;
        }
        if scene_mode && !widget {
            // 对照出图时锁死设计尺寸 1440×2560，保证能跟参考帧逐像素比
            w = 1440;
            h = 2560;
        }

        // ---------------- 窗口 ----------------
        let hmod = GetModuleHandleW(None)?;
        let hinst = HINSTANCE(hmod.0);
        let cls = HSTRING::from(CLASS);
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc);

        let title = HSTRING::from("观微镜");
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP,
            PCWSTR(cls.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP,
            if widget { wx } else if sheet || scene_mode { 0 } else { (screen_w - w) / 2 },
            if widget { wy } else if sheet || scene_mode { 0 } else { (screen_h - h) / 2 },
            w,
            h,
            None,
            None,
            Some(hinst),
            None,
        )?;

        eprintln!("[step] window ok");

        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );

        // ---------------- D3D11 ----------------
        let mut dev = None;
        let mut ctx = None;
        let mut level = D3D_FEATURE_LEVEL_11_0;
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            Default::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&[D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1]),
            D3D11_SDK_VERSION,
            Some(&mut dev),
            Some(&mut level),
            Some(&mut ctx),
        )?;
        let dev: ID3D11Device = dev.unwrap();
        let dxgi_dev: IDXGIDevice = dev.cast()?;
        let factory: IDXGIFactory2 = dxgi_dev.GetAdapter()?.GetParent()?;

        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: w as u32,
            Height: h as u32,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            Stereo: FALSE,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            Flags: 0,
        };
        let swap = factory
            .CreateSwapChainForComposition(&dev, &desc, None)
            .map_err(|e| {
                eprintln!("[step] swapchain failed: {:?} desc={}x{}", e, w, h);
                e
            })?;
        eprintln!("[step] swapchain ok {}x{}", w, h);

        // DirectComposition：交换链内容由 DWM 直接合成到窗口上（每像素 alpha，零拷贝）
        let dcomp: IDCompositionDevice = DCompositionCreateDevice(&dxgi_dev)?;
        let comp_target = dcomp.CreateTargetForHwnd(hwnd, true)?;
        let visual = dcomp.CreateVisual()?;
        visual.SetContent(&swap.cast::<windows::core::IUnknown>()?)?;
        comp_target.SetRoot(&visual)?;
        dcomp.Commit()?;
        eprintln!("[step] directcomposition ok");

        // ---------------- Direct2D ----------------
        let d2d: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        let dc = d2d.CreateDevice(&dxgi_dev)?.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;

        let surface: IDXGISurface = swap.GetBuffer(0)?;
        let bprops = bmp_props(D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW);
        let target = dc.CreateBitmapFromDxgiSurface(&surface, Some(&bprops))?;
        let target_img: ID2D1Image = target.cast()?;
        dc.SetTarget(Some(&target_img));
        dc.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        dc.SetDpi(96.0, 96.0);

        // ---------------- DirectWrite ----------------
        let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        let mk = |family: &str, size: f32, weight: DWRITE_FONT_WEIGHT| -> Result<IDWriteTextFormat> {
            dwrite.CreateTextFormat(
                &HSTRING::from(family),
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                &HSTRING::from("zh-CN"),
            )
        };

        let br_panel = dc.CreateSolidColorBrush(&pc(0.05, 0.08, 0.10, 0.90), None)?;
        let br_accent = dc.CreateSolidColorBrush(&pc(0.30, 0.85, 0.78, 1.0), None)?;
        let br_text = dc.CreateSolidColorBrush(&pc(0.90, 0.96, 0.97, 1.0), None)?;
        let br_dim = dc.CreateSolidColorBrush(&pc(0.55, 0.62, 0.66, 1.0), None)?;

        let mut gfx = Gfx {
            swap,
            dcomp,
            visual,
            dxgi: dxgi_dev.clone(),
            dc,
            _target: target,
            br_panel,
            br_accent,
            br_text,
            br_dim,
            fmt_title: mk("Microsoft YaHei UI", 30.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?,
            fmt_big: mk("Bahnschrift", 76.0, DWRITE_FONT_WEIGHT_BOLD)?,
            fmt_small: mk("Microsoft YaHei UI", 19.0, DWRITE_FONT_WEIGHT_NORMAL)?,
            dwrite,
            w: w as f32,
            h: h as f32,
            fmts: Default::default(),
            meas: Default::default(),
            lays: Default::default(),
            stops: Default::default(),
            brs: Default::default(),
            radials: Default::default(),
        };

        // 场景素材：只在 --scene 时才解码（开机时间也要算进去）
        let mut scene_assets: Option<Scene> = if scene_mode {
            Some(build_scene(&gfx, None, w as u32, h as u32)?)
        } else {
            None
        };

        // 改尺寸基准：面板态的几档比例逐个走一遍 rebuild，量"滚轮改尺寸卡多久"
        if resize_bench && scene_assets.is_some() {
            let names = ["100%", "95%", "90%", "85%", "80%", "75%", "70%"];
            let scales = [1.0_f32, 0.95, 0.90, 0.85, 0.80, 0.75, 0.70];
            println!("[resize-bench] 首帧基准 1440x2560 已就绪，开始逐档重建");
            for (name, k) in names.iter().zip(scales.iter()) {
                let hh = (2560.0 * k).round() as u32;
                let ww = ((hh as f32) * CW / CH).round() as u32;
                let t0 = Instant::now();
                let ok_cold = rebuild(&mut gfx, &mut scene_assets, ww, hh);
                let cold = t0.elapsed().as_secs_f32() * 1000.0;
                let t1 = Instant::now();
                let ok_warm = rebuild(&mut gfx, &mut scene_assets, ww, hh);
                let warm = t1.elapsed().as_secs_f32() * 1000.0;
                println!("[resize-bench] {} {}x{}  冷 {:.1}ms  温 {:.1}ms  ok={}/{}",
                         name, ww, hh, cold, warm, ok_cold, ok_warm);
            }
            return Ok(());
        }

        // 离屏出图：不进渲染循环，画一帧存盘就退
        if let (Some(sp), Some(sc)) = (shoot_path.clone(), scene_assets.as_ref()) {
            shoot(&mut gfx, sc, &snap, &sp)?;
            return Ok(());
        }
        // 性能基准：同样离屏，但连画 N 帧只统计耗时
        if let (Some(n), Some(sc)) = (bench_n, scene_assets.as_ref()) {
            bench(&mut gfx, sc, &snap, n.max(1))?;
            return Ok(());
        }

        // 自检用：XJ_HINT_TEST=秒 直接把"换屏模式横幅"挂上，方便出图核对
        if let Some(secs) = env_on("XJ_HINT_TEST").and_then(|v| v.parse::<f32>().ok())
            && let Ok(mut u) = ui().lock() {
                u.hint_until = std::time::Instant::now() + std::time::Duration::from_secs_f32(secs.max(1.0));
            }
        if env_on("XJ_MSG_LOG").is_some() {
            MSG_LOG.store(true, std::sync::atomic::Ordering::SeqCst);
        }

        // ---------------- 外壳：托盘 / 热键 ----------------
        if widget {
            let tray_ok = shell::tray_add(hwnd);
            let hk_ok = shell::hotkey_register(hwnd);
            // 自检：把托盘/热键/自启/显隐的真实结果落一份文件，方便无人值守验证
            if let Some(path) = env_on("XJ_SELFTEST") {
                let mut log: Vec<String> = Vec::new();
                log.push(format!("tray_ok={}", tray_ok));
                log.push(format!("hotkey_ok={}", hk_ok));
                log.push(format!("autostart={}", shell::autostart_get()));
                log.push(format!("visible0={}", IsWindowVisible(hwnd).as_bool()));
                toggle_visible(hwnd);
                std::thread::sleep(Duration::from_millis(300));
                log.push(format!("after_hide={}", IsWindowVisible(hwnd).as_bool()));
                toggle_visible(hwnd);
                std::thread::sleep(Duration::from_millis(300));
                log.push(format!("after_show={}", IsWindowVisible(hwnd).as_bool()));
                let (x, y, ww, hh) = shell::target_rect(hwnd, false, 1.0, None, shell::ANCHOR_DEFAULT);
                log.push(format!("rect={}x{}+{}+{}", ww, hh, x, y));
                log.push(format!("assets={}", paths::asset_root().display()));
                // 开机自启：写 HKCU\...\Run 再读回来，最后恢复原状态
                let before = shell::autostart_get();
                let _ = shell::autostart_set(true);
                log.push(format!("autostart_set_on→{}", shell::autostart_get()));
                let _ = shell::autostart_set(false);
                log.push(format!("autostart_set_off→{}", shell::autostart_get()));
                if before { let _ = shell::autostart_set(true); }
                log.push(format!("autostart_restored→{}", shell::autostart_get()));
                let _ = std::fs::write(path, log.join("\n"));
            }
        }

        // ---------------- 渲染循环（vsync 锁 60fps）----------------
        let start = Instant::now();
        let dur = Duration::from_secs(seconds);
        let mut frames: u64 = 0;
        let mut msg = MSG::default();
        // 采集放到独立线程：nvidia-smi 是起子进程，一次几十毫秒，压在渲染循环里
        // 会每 ~1 秒顶出一帧 100ms 的长间隔——那也是肉眼能看到的"顿一下"。
        let shared = std::sync::Arc::new(std::sync::Mutex::new(None::<sensors::Live>));
        // 采样序号：采集线程每采到一份新数据就 +1。渲染侧只在"换了一份新数据"
        // 时推进一次平滑——否则读取节拍（0.7s）和采样节拍（0.75s）对不齐，
        // 偶尔会把同一份数据混两次，数字就会出现"有时一下蹿两格"的抽动。
        let seq = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let mut sens = sensors::Sensors::new();
        if widget {
            *shared.lock().unwrap() = Some(sens.poll());
            let sh = shared.clone();
            let sq = seq.clone();
            std::thread::spawn(move || {
                let mut s = sens;
                loop {
                    std::thread::sleep(Duration::from_millis(750));
                    let l = s.poll();
                    if let Ok(mut g) = sh.lock() {
                        *g = Some(l);
                    }
                    sq.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
            });
        }
        let mut last_seq: u64 = 0;
        let mut have_snap = false;   // 第一帧直接用采样值，别从 0 慢慢爬上来
        // 每个指标一路"9 点中值/低通 → 带死区的取整"
        let mut med = [Med3::new(); 10];
        let mut hold = [Hold::new(); 12];
        // 占用率直接上屏（不过滑动均值，见下方上屏段）；频率走 3 点中值去 p-state 尖峰
        let mut mdn = [Med3::new(), Med3::new()];
        let mut cont = [0.0f32; 8];     // 连续量：功耗×2、温度×2、显存、内存、上下行
        let mut cont_init = false;
        // 剑阵/虫云手速：直接用原始读数"快起慢落"，跟数字显示解耦（见下方 flow）
        let mut flow = [0.0f32; 2];
        let mut flow_init = false;
        // 读数体检：XJ_SNAP_LOG=1 时每个采样周期往 stderr 打一行上屏值，
        // 用来核对"低通之后数字是几步爬过去、还是仍在抽搐"。
        let snap_log = env_on("XJ_SNAP_LOG").is_some();
        let mut paused = false;
        // 出图用：XJ_LIVE_SHOT=<png> 时，跑满 2 秒真实数据后把"当前这一帧"按设计尺寸导出
        let live_shot = env_on("XJ_LIVE_SHOT");
        let mut shot_done = false;
        // 连续绘制失败计数：失败到一定次数就退出，见下方 draw_err 分支
        let mut fail_streak: u32 = 0;
        // 帧节奏：Present(1) 每轮等一次垂直同步（≈60Hz），只在到期那一轮真正重画。
        // 早期版本是"画完再 sleep 到下一个整点"，sleep 粒度 15.6ms 加上 vsync 阻塞，
        // 会让相邻两帧间隔在 66/100ms 之间来回跳——那就是肉眼看到的"一抖一抖"。
        let budget = if fps_cap > 0.0 {
            Duration::from_secs_f32(1.0 / fps_cap)
        } else {
            Duration::ZERO
        };
        let mut next_due = Instant::now();
        // 帧间隔体检：XJ_FRAME_LOG=<文件> 时把最近 60 帧的间隔落到文件，看抖不抖用
        let frame_log = env_on("XJ_FRAME_LOG");
        let mut iv: Vec<f32> = Vec::with_capacity(60);
        let mut last_draw = start;
        let mut anim_t: f32 = 0.0;          // 动画时间轴（秒，暂停时不计）
        let mut spin_acc: f32 = 0.0;        // 剑阵相位：按 dt 积分，风扇变化只改角速度不跳位
        let mut prev_anim = Instant::now();
        // 出图对照用：XJ_SPIN_TEST=<度> 把剑阵相位钉在这个值上，
        // 用来验证"整度量化之后相邻子像素相位是否逐像素一致"。
        let spin_test: Option<f32> = env_on("XJ_SPIN_TEST").and_then(|v| v.parse::<f32>().ok());
        let dbg_tick = env_on("XJ_MSG_LOG").is_some();
        let mut dbg_last = Instant::now();
        'outer: loop {
            if dbg_tick && dbg_last.elapsed().as_secs() >= 1 {
                dbg_last = Instant::now();
                eprintln!("[loop] frames={} msg_log={}", frames,
                          MSG_LOG.load(std::sync::atomic::Ordering::SeqCst));
            }
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    break 'outer;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if !widget && start.elapsed() >= dur {
                break;
            }
            if widget {
                // 换屏模式超时自动收回（防用户忘了按回去，鼠标一直不穿透）
                if let Ok(mut u) = ui().lock()
                    && u.movable && u.move_at.elapsed().as_secs_f32() > MOVE_TIMEOUT_S {
                        u.movable = false;
                        u.hint_until = std::time::Instant::now();
                    }
                // 菜单/热键改了尺寸或全屏：在这里重排窗口、重建缓冲与素材
                if NEED_UI.swap(false, std::sync::atomic::Ordering::SeqCst) {
                    let (full, scale, pos, anchor) = match ui().lock() {
                        Ok(u) => u.snap(),
                        Err(_) => (false, shell::DEFAULT_SCALE, None, shell::ANCHOR_DEFAULT),
                    };
                    let (x, y, ww, hh) = shell::target_rect(hwnd, full, scale, pos, anchor);
                    logline(&format!("[ui] full={} scale={} rect={}x{}+{}+{}", full, scale, ww, hh, x, y));
                    let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, ww, hh,
                                         SWP_NOACTIVATE | SWP_SHOWWINDOW);
                    // 这里原来用 `?`：resize / 建素材一旦失败就从 main 返回，发布版
                    // 没有控制台，用户看到的就是"挂件突然消失"。改成记日志 + 回退旧尺寸。
                    rebuild(&mut gfx, &mut scene_assets, ww as u32, hh as u32);
                    next_due = Instant::now();
                }
            }
            if widget {
                // 真读数：采集线程 0.75s 一刷（与 v1.1 同频）。
                // 只在序号变化（真来了一份新数据）时推进，避免同一份数据被混两次。
                let cur_seq = seq.load(std::sync::atomic::Ordering::SeqCst);
                if cur_seq != last_seq {
                    if let Ok(g) = shared.try_lock() {
                        if let Some(l) = g.as_ref() {
                            let t = Snap::from_live(l);
                            if !have_snap {
                                snap = t;
                                have_snap = true;
                            } else {
                                let kp = 0.35_f32;     // 功耗 / 温度：约 2 份采样追上（1.5s）
                                let mix = |a: f32, b: f32, f: f32| a + (b - a) * f;

                                // 连续量（0.75s 一推进，不受节拍限制）
                                let f_gload = t.gpu_load;
                                let f_cload = t.cpu_load;
                                let f_gclk = mdn[0].push(t.gpu_clock);
                                let f_cclk = mdn[1].push(t.cpu_clock);
                                if !cont_init {
                                    cont = [t.gpu_power, t.cpu_power, t.gpu_temp, t.cpu_temp,
                                            t.vram_used, t.ram_used, t.net_down, t.net_up];
                                    cont_init = true;
                                } else {
                                    cont[0] = mix(cont[0], med[2].push(t.gpu_power), kp);
                                    cont[1] = mix(cont[1], med[3].push(t.cpu_power), kp);
                                    cont[2] = mix(cont[2], med[4].push(t.gpu_temp), kp);
                                    cont[3] = mix(cont[3], med[5].push(t.cpu_temp), kp);
                                    cont[4] = mix(cont[4], t.vram_used, kp);
                                    cont[5] = mix(cont[5], t.ram_used, kp);
                                    // 网络：涨就跟得快、落得慢——上网是突发式的，平均下来
                                    // 既不会一直贴着 0，也不会随着每个突发大起大落。
                                    cont[6] = if t.net_down > cont[6] {
                                        cont[6] + (t.net_down - cont[6]) * 0.55
                                    } else {
                                        cont[6] + (t.net_down - cont[6]) * 0.12
                                    };
                                    cont[7] = if t.net_up > cont[7] {
                                        cont[7] + (t.net_up - cont[7]) * 0.55
                                    } else {
                                        cont[7] + (t.net_up - cont[7]) * 0.12
                                    };
                                }

                                // 剑阵/虫云：独立的一路"快起慢落"，不受上屏节拍约束。
                                // 起：直接用这一份原始读数（不再过 3 点均值——那又是
                                //     1.5s 的滞后，用户看到的就是"GPU 都 90% 了剑还没长出来"）；
                                //     单份读数偶尔回低一格也只跌 12%，不会闪。
                                // 落：每份采样收 12%，约 2 秒才收完，剑慢慢撤。
                                let a3g = t.gpu_load;
                                let a3c = t.cpu_load;
                                if !flow_init { flow = [a3g, a3c]; flow_init = true; }
                                flow[0] = if a3g > flow[0] { a3g } else { flow[0] + (a3g - flow[0]) * 0.12 };
                                flow[1] = if a3c > flow[1] { a3c } else { flow[1] + (a3c - flow[1]) * 0.12 };
                                snap.gpu_flow = flow[0];
                                snap.cpu_flow = flow[1];

                                // 上屏：每份采样（0.75s，和 v1.1 的 SensorHub 同频）都
                                // 允许改字，但改之前要越过死区。死区只用来挡"±1 格来回翻"，
                                // 不再是之前那种 3%/3W/2° 的大死区——那个太粗，读数会一直
                                // 挂在旧值上，和别的工具一对就是"对不上"。
                                {
                                    // 占用率直接上屏：就是这一份 0.75s 窗口的读数，
                                    // 不再过 3 点均值。均值在"负载猛地上去/下来"的
                                    // 那两秒里会显示 43 / 67 这种中间态，用户拿它跟
                                    // 别的工具对，就是"对不上"。死区只留 0.5 挡 ±1 格。
                                    snap.gpu_load = hold[0].q(f_gload, 0.5, 1.0);
                                    snap.cpu_load = hold[1].q(f_cload, 0.5, 1.0);
                                    snap.gpu_power = hold[2].q(cont[0], 1.5, 1.0);
                                    snap.cpu_power = hold[3].q(cont[1], 1.5, 1.0);
                                    // 温度：死区只留 0.6°，读数跟原始值最多差 1°
                                    snap.gpu_temp = hold[4].q(cont[2], 0.6, 1.0);
                                    snap.cpu_temp = hold[5].q(cont[3], 0.6, 1.0);
                                    // 频率：原始值本身在 ±40MHz 里抖，按 30MHz 一格、
                                    // 60MHz 死区上屏——跟真实值最多差 1.5%
                                    snap.gpu_clock = hold[6].q(f_gclk, 60.0, 30.0);
                                    snap.cpu_clock = hold[7].q(f_cclk, 60.0, 30.0);
                                    snap.net_down = hold[8].q(cont[6], 10.0, 1.0);
                                    snap.net_up = hold[9].q(cont[7], 10.0, 1.0);
                                    snap.vram_used = hold[10].q(cont[4], 51.2, 102.4);
                                    snap.ram_used = hold[11].q(cont[5], 51.2, 102.4);
                                }
                                snap.vram_total = t.vram_total;
                                snap.ram_total = t.ram_total;
                                snap.gpu_fan = t.gpu_fan;
                            }
                        }
                        // 只有真拿到数据才推进序号：以前无条件 `last_seq = cur_seq`，
                        // 只要 try_lock 恰好失败一次，这份采样就永远丢了（序号已前进，
                        // 下一帧不会再进这个分支）——表现就是读数卡住、网络/温度跳变。
                        last_seq = cur_seq;
                    }
                    if snap_log {
                        eprintln!("[snap] gpu={:.1} cpu={:.1} gpw={:.0} cpw={:.0} gt={:.1} ct={:.1} gclk={:.0} cclk={:.0} dn={:.0} up={:.0} gf={:.1} cf={:.1}",
                                  snap.gpu_load, snap.cpu_load, snap.gpu_power, snap.cpu_power,
                                  snap.gpu_temp, snap.cpu_temp, snap.gpu_clock, snap.cpu_clock,
                                  snap.net_down, snap.net_up, snap.gpu_flow, snap.cpu_flow);
                    }
                }
                // 隐藏时停画（DWM 已经不在意这块内容，白烧 GPU 没意义）
                let vis = IsWindowVisible(hwnd).as_bool();
                if !vis {
                    paused = true;
                    std::thread::sleep(Duration::from_millis(60));
                    continue;
                }
                if paused {
                    paused = false;
                    next_due = Instant::now();
                }
            }
            let now = Instant::now();
            if let (Some(shot), false, Some(sc)) = (live_shot.clone(), shot_done, scene_assets.as_ref())
                && start.elapsed().as_secs_f32() > 2.0 {
                    shot_done = true;
                    shoot(&mut gfx, sc, &snap, &shot)?;
                    eprintln!("[live-shot] {}", shot);
                }
            if budget.is_zero() || now >= next_due {
                if scene_assets.is_some() {
                    // 原稿 deg_s = 4 + 8*(fan/100)：风扇 0% 也慢慢转，100% 封顶 12°/s
                    let adt = now.duration_since(prev_anim).as_secs_f32().min(0.25);
                    prev_anim = now;
                    anim_t += adt;
                    let fan = snap.gpu_fan.clamp(0.0, 100.0);
                    spin_acc = (spin_acc + (4.0 + 8.0 * fan / 100.0) * adt).rem_euclid(360.0);
                    // 画错一帧不能把挂件带走：驱动重置 / 目标丢失时 EndDraw 会返回
                    // D2DERR_RECREATE_TARGET。以前只打一行 stderr 就当没事，但**没有**
                    // 任何重建动作，soft_ellipse / Scene 里的位图全绑在旧设备上，
                    // 显卡重置、休眠唤醒、远程桌面切分辨率之后就会一直画黑。
                    let draw_err = {
                        let sc = scene_assets.as_ref().unwrap();
                        draw_scene(&mut gfx, sc, &snap, spin_test.unwrap_or(spin_acc), anim_t).err()
                    };
                    if let Some(e) = draw_err {
                        fail_streak += 1;
                        let recreate = (e.code().0 as u32) == 0x8899_000C;   // D2DERR_RECREATE_TARGET
                        if recreate || fail_streak.is_multiple_of(60) {
                            logline(&format!("[frame] 绘制失败 {:?}（第 {} 次{}），重建资源",
                                             e, fail_streak, if recreate { "，目标丢失" } else { "" }));
                            gfx.clear_res_caches();
                            let (cw, ch) = (gfx.w.max(1.0) as u32, gfx.h.max(1.0) as u32);
                            // 目标丢了 = 所有位图都绑在旧设备上，素材必须重建
                            // （这里先置 None，rebuild 才不会把旧素材借回去）
                            scene_assets = None;
                            rebuild(&mut gfx, &mut scene_assets, cw, ch);
                        } else {
                            eprintln!("[frame] draw error {:?}", e);
                        }
                        // 连续失败太多（比如 D3D 设备本身没了、重建也修不回来）
                        // 就干净退出，别留一个永远画不出东西的进程在托盘里。
                        if fail_streak > 300 {
                            logline("[frame] 连续失败过多，退出渲染循环");
                            break 'outer;
                        }
                    } else {
                        fail_streak = 0;
                    }
                } else if sheet {
                    draw_sheet(&mut gfx)?;
                } else {
                    draw_frame(&mut gfx, frames, start.elapsed().as_secs_f32())?;
                }
                // 换屏模式的引导横幅：窗口是穿透的，不写一行字用户不知道自己在"拖窗"
                if widget
                    && let Ok(u) = ui().lock()
                        && u.hint_until > std::time::Instant::now() && env_on("XJ_NO_HINT").is_none() {
                            let left = (u.hint_until - std::time::Instant::now()).as_secs_f32();
                            // 提示横幅是独立一回合：draw_scene 已经 EndDraw 收笔了，
                            // 这里不重新 BeginDraw 就是"在没开始画画的时候画画"，release 下直接崩
                            gfx.dc.SetTransform(&windows_numerics::Matrix3x2::identity());
                            gfx.dc.BeginDraw();
                            draw_move_hint(&gfx, left);
                            let _ = gfx.dc.EndDraw(None, None);
                        }
                // 布局编辑态：光标/拖动元素的描边高亮 + 顶部引导横幅
                if widget {
                    let (editing, dragging) = match ui().lock() {
                        Ok(u) => (u.layout_edit, u.drag_group),
                        Err(_) => (false, None),
                    };
                    if editing {
                        let hover = dragging.or_else(|| {
                            client_design(hwnd).and_then(|(x, y)| layout::hit_test(x, y))
                        });
                        gfx.dc.SetTransform(&windows_numerics::Matrix3x2::identity());
                        gfx.dc.BeginDraw();
                        if let Some(i) = hover {
                            draw_layout_highlight(&gfx, i);
                        }
                        draw_layout_hint(&gfx);
                        let _ = gfx.dc.EndDraw(None, None);
                    }
                }
                frames += 1;
                if let Some(fl_path) = frame_log.as_ref() {
                    let dt = now.duration_since(last_draw).as_secs_f32() * 1000.0;
                    last_draw = now;
                    if frames > 6 {
                        iv.push(dt);
                        if iv.len() > 60 { iv.remove(0); }
                        if frames.is_multiple_of(20) {
                            let mut s = String::new();
                            for v in &iv { s.push_str(&format!("{:.1} ", v)); }
                            let _ = std::fs::write(fl_path, s);
                        }
                    }
                }
                next_due = if budget.is_zero() {
                    now
                } else {
                    let mut d = next_due + budget;
                    // 落后太多（比如切屏、休眠刚回来）就重新对齐，别追帧
                    if d <= now { d = now + budget; }
                    d
                };
            }
            // Present(1) 会一直等到下一次垂直同步。只要 DWM 暂停合成
            // （全屏独占游戏、显示器休眠/DPMS 关屏、驱动重置），这个等待就会
            // 无限期挂着——表现就是"整个界面忽然卡住，过一会儿才活过来"。
            // 改成 DO_NOT_WAIT + 自己按到期时刻精确睡：卡死风险归零，
            // 节拍仍然是 20fps（timeBeginPeriod(1) 保证睡眠粒度）。
            if budget.is_zero() {
                let _ = gfx.swap.Present(1, DXGI_PRESENT(0));
            } else {
                let _ = gfx.swap.Present(0, DXGI_PRESENT_DO_NOT_WAIT);
                // 睡到到期时刻：先按 1ms 粒度睡，最后那一毫秒**不能省**。
                // 以前这里睡到"还剩 1ms"就退出去了，剩下的 1ms 不补，帧就提前
                // 到来；下一轮为了追回来又空等，间隔于是在 30/36ms 之间来回摆
                // ——实测 33.3/36.5/30.2 就是这么来的，肉眼就是"整个画面在轻微抖"。
                // 现在剩最后 1ms 用让出时间片的忙等补齐，间隔能稳到 ±0.2ms。
                let mut left = next_due.saturating_duration_since(Instant::now());
                while left > Duration::from_millis(1) {
                    std::thread::sleep(left - Duration::from_millis(1));
                    left = next_due.saturating_duration_since(Instant::now());
                }
                while Instant::now() < next_due {
                    std::thread::yield_now();
                }
            }
        }

        let el = start.elapsed().as_secs_f32().max(0.001);
        // 自己算 CPU 占用：内核 + 用户态累计时间 / 墙钟时间
        let (mut ct, mut et, mut kt, mut ut) =
            (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
        let _ = GetProcessTimes(GetCurrentProcess(), &mut ct, &mut et, &mut kt, &mut ut);
        let ft = |f: FILETIME| -> u64 {
            ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64
        };
        let cpu_s = (ft(kt) + ft(ut)) as f64 / 10_000_000.0;
        println!(
            "[poc] {}x{}  运行 {:.1}s  帧数 {}  平均 {:.1} fps  单核 CPU {:.1}%  CPU 秒 {:.2}",
            w,
            h,
            el,
            frames,
            frames as f32 / el,
            cpu_s as f32 / el * 100.0,
            cpu_s
        );
        // 退出清理：托盘图标、全局热键、鼠标捕获都得显式收回，
        // 否则调试/异常退出时托盘里会残留一个"幽灵图标"。
        if widget {
            use windows::Win32::UI::Input::KeyboardAndMouse::UnregisterHotKey;
            shell::tray_remove(hwnd);
            for id in [shell::HK_TOGGLE, shell::HK_FULL, shell::HK_MOVE] {
                if let Some(hk) = UnregisterHotKey(Some(hwnd), id).err() {
                logline(&format!("[exit] 注销热键 {} 失败：{:?}", id, hk));
            }
            }
            let _ = ReleaseCapture();
        }
        let _ = DestroyWindow(hwnd);
    }
    Ok(())
}

/// 进程入口：把 run() 的错误兜住。
/// 发布版是 `windows_subsystem = "windows"` + `panic="abort"`，没有控制台，
/// 出错时如果只是 `?` 返回，用户眼里就是"双击了没反应 / 挂件忽然没了"。
fn main() -> Result<()> {
    let r = run();
    if let Err(e) = &r {
        logline(&format!("[fatal] {:?}", e));
        // 开机自启（--autostart）时不弹框：登录瞬间弹一个模态框会挡住桌面，
        // 用户还以为系统出问题了。这种场景只留日志。
        let autostart = std::env::args().any(|a| a == "--autostart");
        if !autostart {
            let msg = format!(
                "观微镜启动或运行失败：\n{:?}\n\n日志：{}\n",
                e,
                log_path().map(|p| p.display().to_string()).unwrap_or_else(|| "(不可用)".into())
            );
            unsafe {
                let _ = MessageBoxW(None, &HSTRING::from(msg.as_str()),
                                    &HSTRING::from("观微镜"),
                                    MB_OK | MB_ICONERROR);
            }
        }
    }
    r
}

fn draw_frame(g: &mut Gfx, frame: u64, t: f32) -> Result<()> {
    unsafe {
        let dc = &g.dc;
        let gfx: ID2D1Brush = g.br_accent.cast()?;
        let text_brush: ID2D1Brush = g.br_text.cast()?;
        let dim_brush: ID2D1Brush = g.br_dim.cast()?;

        dc.BeginDraw();
        // 全透明底 → 桌面透出来
        dc.Clear(Some(&pc(0.0, 0.0, 0.0, 0.0)));

        let (w, h) = (g.w, g.h);
        let pw = w * 0.56;
        let ph = h * 0.42;
        let px = (w - pw) * 0.5;
        let py = (h - ph) * 0.5;

        // 外发光：递减透明度的叠层圆角矩形（POC 用叠层代替高斯模糊）
        g.br_accent.SetColor(&pc(0.25, 0.80, 0.74, 0.055));
        for i in 0..8 {
            let pad = 30.0 + i as f32 * 9.0;
            let r = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: px - pad,
                    top: py - pad,
                    right: px + pw + pad,
                    bottom: py + ph + pad,
                },
                radiusX: 18.0 + pad * 0.5,
                radiusY: 18.0 + pad * 0.5,
            };
            dc.FillRoundedRectangle(&r, Some(&gfx));
        }

        let panel = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F { left: px, top: py, right: px + pw, bottom: py + ph },
            radiusX: 16.0,
            radiusY: 16.0,
        };
        let panel_brush: ID2D1Brush = g.br_panel.cast()?;
        dc.FillRoundedRectangle(&panel, Some(&panel_brush));

        g.br_accent.SetColor(&pc(0.30, 0.85, 0.78, 0.75));
        dc.DrawRoundedRectangle(&panel, Some(&gfx), 1.2, None);

        // 标题
        g.br_text.SetColor(&pc(0.55, 0.95, 0.88, 1.0));
        dc.DrawText(
            &HSTRING::from("观微镜 · 渲染内核 POC"),
            Some(&g.fmt_title),
            &D2D_RECT_F {
                left: px + 34.0,
                top: py + 22.0,
                right: px + pw - 34.0,
                bottom: py + 78.0,
            },
            Some(&text_brush),
            D2D1_DRAW_TEXT_OPTIONS_NONE,
            DWRITE_MEASURING_MODE_NATURAL,
        );

        // 大数字（每帧都在变，模拟温度读数）
        g.br_text.SetColor(&pc(0.90, 0.96, 0.97, 1.0));
        dc.DrawText(
            &HSTRING::from(format!("{:.1}°C", 62.0 + (t * 2.0).sin() * 3.0)),
            Some(&g.fmt_big),
            &D2D_RECT_F {
                left: px + 34.0,
                top: py + 86.0,
                right: px + pw - 34.0,
                bottom: py + 200.0,
            },
            Some(&text_brush),
            D2D1_DRAW_TEXT_OPTIONS_NONE,
            DWRITE_MEASURING_MODE_NATURAL,
        );

        // 动画条：每帧变化的元素，用来压测
        let bar_w = pw * (0.5 + 0.5 * (t * 1.6).sin());
        g.br_accent.SetColor(&pc(0.30, 0.85, 0.78, 0.85));
        let bar = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: px + 34.0,
                top: py + ph - 118.0,
                right: px + 34.0 + bar_w,
                bottom: py + ph - 108.0,
            },
            radiusX: 5.0,
            radiusY: 5.0,
        };
        dc.FillRoundedRectangle(&bar, Some(&gfx));

        dc.DrawText(
            &HSTRING::from(format!("GPU 合成 · 第 {} 帧 · {:.0} fps", frame, frame as f32 / t.max(0.016))),
            Some(&g.fmt_small),
            &D2D_RECT_F {
                left: px + 34.0,
                top: py + ph - 62.0,
                right: px + pw - 34.0,
                bottom: py + ph - 26.0,
            },
            Some(&dim_brush),
            D2D1_DRAW_TEXT_OPTIONS_NONE,
            DWRITE_MEASURING_MODE_NATURAL,
        );

        dc.EndDraw(None, None)?;
    }
    Ok(())
}


fn draw_sheet(g: &mut Gfx) -> Result<()> {
    // 与 rust/_ref_sheet.py 完全同参：720×1280，同样的坐标/字号/颜色/字重
    const W: f32 = 720.0;
    const H: f32 = 1280.0;
    let (bg, bg2) = ((40.0 / 255.0, 62.0 / 255.0, 56.0 / 255.0), (26.0 / 255.0, 42.0 / 255.0, 38.0 / 255.0));
    let accent = (79.0 / 255.0, 192.0 / 255.0, 138.0 / 255.0);
    let text = (230.0 / 255.0, 240.0 / 255.0, 224.0 / 255.0);
    let muted = (162.0 / 255.0, 191.0 / 255.0, 176.0 / 255.0);
    let faint = (95.0 / 255.0, 122.0 / 255.0, 112.0 / 255.0);

    unsafe {
        let dc = &g.dc;
        let scratch: ID2D1Brush = g.br_dim.cast()?;

        dc.BeginDraw();
        dc.Clear(Some(&pc(bg.0, bg.1, bg.2, 1.0)));

        // 面板：竖向渐变 + 1px 边框
        let stops = [
            D2D1_GRADIENT_STOP { position: 0.0, color: pc(bg.0, bg.1, bg.2, 1.0) },
            D2D1_GRADIENT_STOP { position: 1.0, color: pc(bg2.0, bg2.1, bg2.2, 1.0) },
        ];
        let gprops = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
            startPoint: windows_numerics::Vector2 { x: 48.0, y: 48.0 },
            endPoint: windows_numerics::Vector2 { x: 48.0, y: 1232.0 },
        };
        let coll = dc.CreateGradientStopCollection(&stops, D2D1_COLOR_SPACE_SRGB, D2D1_COLOR_SPACE_SRGB, D2D1_BUFFER_PRECISION_8BPC_UNORM, D2D1_EXTEND_MODE_CLAMP, D2D1_COLOR_INTERPOLATION_MODE_PREMULTIPLIED)?;
        let grad = dc.CreateLinearGradientBrush(&gprops, None, &coll)?;
        let grad_brush: ID2D1Brush = grad.cast()?;
        let panel = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F { left: 48.0, top: 48.0, right: 672.0, bottom: 1232.0 },
            radiusX: 2.0,
            radiusY: 2.0,
        };
        dc.FillRoundedRectangle(&panel, Some(&grad_brush));
        g.br_dim.SetColor(&pc(42.0 / 255.0, 68.0 / 255.0, 64.0 / 255.0, 150.0 / 255.0));
        dc.DrawRoundedRectangle(&panel, Some(&scratch), 1.0, None);

        let mk = |size: f32, bold: bool| -> Result<IDWriteTextFormat> {
            let w = if bold { DWRITE_FONT_WEIGHT_BOLD } else { DWRITE_FONT_WEIGHT_NORMAL };
            let f = g.dwrite.CreateTextFormat(
                &HSTRING::from("Microsoft YaHei"), None, w, DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL, size, &HSTRING::from("zh-CN"))?;
            let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            Ok(f)
        };
        let put = |x: f32, y: f32, s: &str, c: (f32, f32, f32), size: f32, bold: bool| -> Result<()> {
            g.br_dim.SetColor(&pc(c.0, c.1, c.2, 1.0));
            let f = mk(size, bold)?;
            g.dc.DrawText(
                &HSTRING::from(s), Some(&f),
                &D2D_RECT_F { left: x, top: y, right: x + 600.0, bottom: y + size * 3.0 },
                Some(&g.br_dim.cast::<ID2D1Brush>()?),
                D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            Ok(())
        };

        put(80.0, 100.0, "未时 14:40", accent, 46.0, true)?;
        put(80.0, 168.0, "观微镜 · 桌面硬件监控", muted, 22.0, false)?;

        let rule = |y: f32| -> Result<()> {
            g.br_dim.SetColor(&pc(73.0 / 255.0, 95.0 / 255.0, 88.0 / 255.0, 1.0));
            let r = D2D_RECT_F { left: 80.0, top: y, right: 640.0, bottom: y + 1.0 };
            g.dc.FillRectangle(&r, Some(&scratch));
            Ok(())
        };
        rule(214.0)?;

        put(80.0, 280.0, "14%", text, 120.0, true)?;
        put(80.0, 440.0, "GPU 占用", muted, 26.0, false)?;

        let bar = |y: f32, pct: f32| -> Result<()> {
            // 轨道
            g.br_dim.SetColor(&pc(47.0 / 255.0, 71.0 / 255.0, 64.0 / 255.0, 1.0));
            let r = D2D_RECT_F { left: 80.0, top: y, right: 640.0, bottom: y + 18.0 };
            g.dc.FillRectangle(&r, Some(&scratch));
            // 填充
            g.br_dim.SetColor(&pc(accent.0, accent.1, accent.2, 1.0));
            let f2 = D2D_RECT_F { left: 80.0, top: y, right: 80.0 + 560.0 * pct, bottom: y + 18.0 };
            g.dc.FillRectangle(&f2, Some(&scratch));
            Ok(())
        };
        bar(500.0, 0.62)?;
        put(80.0, 542.0, "77 W", faint, 22.0, false)?;

        put(80.0, 640.0, "11%", text, 120.0, true)?;
        put(80.0, 800.0, "CPU 占用", muted, 26.0, false)?;
        bar(860.0, 0.11)?;
        put(80.0, 902.0, "80 W", faint, 22.0, false)?;

        rule(1000.0)?;
        put(80.0, 1040.0, "观微镜 · 桌面硬件监控", accent, 28.0, false)?;
        put(80.0, 1100.0, "双婴共修", muted, 20.0, false)?;

        let _ = (W, H);
        dc.EndDraw(None, None)?;
    }
    Ok(())
}

// ============ 场景层：真实素材（背景 + 双婴 + 鼎炉 + 储物） ============

struct Sprite {
    bmp: ID2D1Bitmap1,
    w: f32,
    h: f32,
}

fn premul_bgra(im: &image::RgbaImage) -> Vec<u8> {
    let (w, h) = (im.width() as usize, im.height() as usize);
    let mut out = vec![0u8; w * h * 4];
    for (i, px) in im.pixels().enumerate() {
        let a = px[3] as u32;
        let o = i * 4;
        // image 给的是 RGBA；D2D 要 BGRA 且预乘
        out[o] = ((px[2] as u32 * a) / 255) as u8;
        out[o + 1] = ((px[1] as u32 * a) / 255) as u8;
        out[o + 2] = ((px[0] as u32 * a) / 255) as u8;
        out[o + 3] = px[3];
    }
    out
}

/// 一档尺寸烘好的背景：目标键 + 实际像素尺寸 + 预乘 BGRA 字节
struct CoverEntry {
    key: (u32, u32),
    w: u32,
    h: u32,
    data: std::sync::Arc<Vec<u8>>,
}

// 背景原图的解码缓存（单槽，路径变了才重解）与按尺寸算好的预乘像素缓存。
// 这两个跟设备无关，所以**不**跟着 clear_res_caches() 一起作废。
thread_local! {
    static COVER_SRC: std::cell::RefCell<Option<(String, std::sync::Arc<image::RgbaImage>)>> =
        const { std::cell::RefCell::new(None) };
    static COVER_PX: std::cell::RefCell<Vec<CoverEntry>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

unsafe fn sprite_from(dc: &ID2D1DeviceContext, im: image::RgbaImage) -> Result<Sprite> {
    let (w, h) = (im.width(), im.height());
    let data = premul_bgra(&im);
    sprite_bgra(dc, &data, w, h)
}

/// 已经算好预乘 BGRA 的像素直接上位图（跳过 premul 那一遍逐像素循环）。
/// 背景图按尺寸缓存的就是这份字节，回到同一个尺寸时只剩一次上传。
unsafe fn sprite_bgra(dc: &ID2D1DeviceContext, data: &[u8], w: u32, h: u32) -> Result<Sprite> {
    let p = bmp_props(D2D1_BITMAP_OPTIONS_NONE);
    let bmp = dc.CreateBitmap(
        D2D_SIZE_U { width: w, height: h },
        Some(data.as_ptr() as *const _),
        w * 4,
        &p,
    )?;
    Ok(Sprite { bmp, w: w as f32, h: h as f32 })
}

/// 已经解码好的素材按目标高度缩放后做精灵。
/// 同一张图要出多个尺寸时用这个：`load_sprite_h` 每次都会重新解码 PNG，
/// 剑阵 16 档就是 16 次解码同一张 3.1MB 的图，启动时白等半秒多。
unsafe fn sprite_h_from(dc: &ID2D1DeviceContext, im: &image::RgbaImage, h: u32) -> Result<Sprite> {
    let ratio = im.width() as f32 / im.height() as f32;
    let w = ((h as f32) * ratio).round().max(1.0) as u32;
    sprite_from(dc, image::imageops::resize(im, w, h, image::imageops::FilterType::Lanczos3))
}

unsafe fn load_sprite_h(dc: &ID2D1DeviceContext, path: &str, h: u32) -> Result<Sprite> {
    let im = image::open(path).map_err(img_err)?.to_rgba8();
    sprite_h_from(dc, &im, h)
}

/// 背景铺法照抄 `_xihu_bg(cover=True)`：按高铺满、横向取中裁
///
/// 这是唯一跟窗口尺寸有关的素材，滚轮改尺寸时只有它需要重算。所以分两级缓存：
///   1. `COVER_SRC`：原图解码（一张 2.3MB 的 PNG，每档都重解一遍纯属浪费）
///   2. `COVER_PX`：按目标尺寸算好的**预乘 BGRA 字节**（回到见过的尺寸时
///      连 Lanczos 都不用跑，只剩一次位图上传）
unsafe fn load_cover(dc: &ID2D1DeviceContext, path: &str, cw: u32, ch: u32) -> Result<Sprite> {
    if let Some(hit) = COVER_PX.with(|c| {
        c.borrow().iter().find(|e| e.key == (cw, ch))
            .map(|e| (e.w, e.h, e.data.clone()))
    }) {
        let (w, h, data) = hit;
        return sprite_bgra(dc, &data, w, h);
    }
    let im = cover_src(path)?;
    let ratio = im.width() as f32 / im.height() as f32;
    let sw = ((ch as f32) * ratio).round().max(1.0) as u32;
    let scaled = image::imageops::resize(&*im, sw, ch, image::imageops::FilterType::Lanczos3);
    let x0 = ((sw.saturating_sub(cw)) / 2).min(sw.saturating_sub(1));
    let (vw, vh) = (cw.min(sw), ch);
    let crop = image::imageops::crop_imm(&scaled, x0, 0, vw, vh).to_image();
    let data = std::sync::Arc::new(premul_bgra(&crop));
    // 留最近 4 档就够（100/95/90/85 是用户最常来回滚的那几档），
    // 100% 一档 1440×2560 约 14MB，四档上限约 60MB
    COVER_PX.with(|c| {
        let mut v = c.borrow_mut();
        if v.len() >= 4 { v.remove(0); }
        v.push(CoverEntry { key: (cw, ch), w: vw, h: vh, data: data.clone() });
    });
    sprite_bgra(dc, &data, vw, vh)
}

/// 背景原图解码缓存：单槽，路径变了才重解
fn cover_src(path: &str) -> Result<std::sync::Arc<image::RgbaImage>> {
    if let Some(hit) = COVER_SRC.with(|c| {
        c.borrow().as_ref().filter(|(p, _)| p == path).map(|(_, im)| im.clone())
    }) {
        return Ok(hit);
    }
    let im = std::sync::Arc::new(image::open(path).map_err(img_err)?.to_rgba8());
    COVER_SRC.with(|c| *c.borrow_mut() = Some((path.to_string(), im.clone())));
    Ok(im)
}

// 原稿的 _fr_sprite_glow（描边扩散柔光）在本版里没有接线，只剩一份没用上的
// 实现（glow_from），已删除——留着既骗不了渲染，还天天顶一条 dead_code 警告。
// 真要补这个效果，直接照 Python 的 _fr_sprite_glow 逐值对齐再上。
/// 炉火素材：黑底当透明。Python 用"逐通道取亮"合成，这里把亮度当 α、
/// 颜色先推饱和 1.22 / 提亮 1.05（对应 ImageEnhance.Color/Brightness），
/// 在暗背景上与取亮的结果肉眼等价。
unsafe fn load_flame_h(dc: &ID2D1DeviceContext, path: &str, h: u32) -> Result<Sprite> {
    let src = image::open(path).map_err(img_err)?.to_rgba8();
    // 素材火形偏瘦高，横向拉宽 1.7 倍才包得住炉腹
    let w = (((src.width() as f32 * h as f32) / src.height() as f32) * 1.7)
        .round().max(1.0) as u32;
    let im = image::imageops::resize(&src, w, h, image::imageops::FilterType::Lanczos3);
    let mut out = image::RgbaImage::new(w, h);
    for (x, y, p) in im.enumerate_pixels() {
        let (r, gg, b) = (p[0] as f32, p[1] as f32, p[2] as f32);
        let lum = 0.2126 * r + 0.7152 * gg + 0.0722 * b;
        let sat = 1.22_f32;
        let nr = (lum + (r - lum) * sat) * 1.05;
        let ng = (lum + (gg - lum) * sat) * 1.05;
        let nb = (lum + (b - lum) * sat) * 1.05;
        out.put_pixel(x, y, image::Rgba([
            nr.clamp(0.0, 255.0) as u8,
            ng.clamp(0.0, 255.0) as u8,
            nb.clamp(0.0, 255.0) as u8,
            // 软掩膜：暗部完全透明（不压暗洞府），亮部完全不透明（等同取亮）
            (((lum - 22.0) / 28.0).clamp(0.0, 1.0) * 255.0) as u8,
        ]));
    }
    sprite_from(dc, out)
}

// ============ 器物装量合成（照抄 Python `_fr_vessel_stage`） ============
//
// 小绿瓶：灵液从瓶底灌到液面，液面带一道亮线；储物袋：袋里透光，
// 越满爬得越高。全部按"逐行常量 × 内缩 alpha"做，只在档位变化时算一次，
// 所以这里预先把 1/16 档全烘出来，运行时只按档位取一张位图。

fn erode3(a: &image::GrayImage, passes: u8) -> image::GrayImage {
    let (w, h) = (a.width() as i32, a.height() as i32);
    let mut cur = a.clone();
    for _ in 0..passes {
        let mut out = image::GrayImage::new(w as u32, h as u32);
        for y in 0..h {
            for x in 0..w {
                let mut m = 255u8;
                for dy in -1i32..=1 {
                    for dx in -1i32..=1 {
                        let xx = (x + dx).clamp(0, w - 1) as u32;
                        let yy = (y + dy).clamp(0, h - 1) as u32;
                        m = m.min(cur.get_pixel(xx, yy)[0]);
                    }
                }
                out.put_pixel(x as u32, y as u32, image::Luma([m]));
            }
        }
        cur = out;
    }
    cur
}

fn vessel_stage(src: &image::RgbaImage, p: f32, kind: &str, rgb: (u8, u8, u8)) -> image::RgbaImage {
    let (w, h) = (src.width() as i32, src.height() as i32);
    let pq = ((p.clamp(0.0, 1.0) * 16.0).round() / 16.0).clamp(0.0, 1.0);
    let mut alpha = image::GrayImage::new(w as u32, h as u32);
    for (x, y, px) in src.enumerate_pixels() {
        alpha.put_pixel(x, y, image::Luma([px[3]]));
    }
    // 内缩一圈：液体要留在器壁以内
    let inner = erode3(&alpha, if h >= 60 { 2 } else { 1 });
    let y0 = (h as f32 * if kind == "liquid" { 0.26 } else { 0.14 }) as i32;
    let y1 = (h as f32 * 0.985) as i32;
    let lvl = y1 - ((y1 - y0) as f32 * pq).round() as i32;
    let feather = ((h as f32 * if kind == "liquid" { 0.03 } else { 0.08 }) as i32).max(1);
    let span = (y1 - lvl).max(1) as f32;
    let mut wgt = if kind == "liquid" { 0.62 } else { 0.54 };
    if kind == "glow" {
        wgt *= 0.45 + 0.55 * pq;
    }
    let mut out = src.clone();
    for y in lvl..=y1 {
        let q = (y - lvl) as f32 / span;
        let k = if kind == "liquid" { 1.0 - 0.42 * q } else { 1.0 - 0.62 * q };
        let mut v = 255.0f32;
        if y < lvl + feather {
            let t = (y - lvl) as f32 / feather as f32;
            v = if kind == "liquid" { 255.0 * t } else { 255.0 * t.powf(0.7) };
        }
        let c = (
            (rgb.0 as f32 * (0.45 + 0.42 * k)).min(255.0),
            (rgb.1 as f32 * (0.45 + 0.42 * k)).min(255.0),
            (rgb.2 as f32 * (0.45 + 0.42 * k)).min(255.0),
        );
        for x in 0..w {
            let a = inner.get_pixel(x as u32, y as u32)[0] as f32;
            let mask = a * v / 255.0 * wgt;
            let mut px = *out.get_pixel(x as u32, y as u32);
            px[0] = (px[0] as f32 + c.0 * mask / 255.0).min(255.0) as u8;
            px[1] = (px[1] as f32 + c.1 * mask / 255.0).min(255.0) as u8;
            px[2] = (px[2] as f32 + c.2 * mask / 255.0).min(255.0) as u8;
            out.put_pixel(x as u32, y as u32, px);
        }
    }
    // 液面亮线：一道贴在液面上的亮痕，一眼看出装到哪
    if kind == "liquid" && pq > 0.02 {
        let rows = ((h as f32 * 0.02) as i32).max(2);
        for dy in 0..rows {
            if lvl + dy > y1 {
                break;
            }
            let fill = (255 - dy * 90).max(0) as f32;
            for x in 0..w {
                let a = inner.get_pixel(x as u32, (lvl + dy) as u32)[0] as f32;
                let hl = a * fill / 255.0 * 0.72;
                let mut px = *out.get_pixel(x as u32, (lvl + dy) as u32);
                px[0] = (px[0] as f32 + 198.0 * hl / 255.0).min(255.0) as u8;
                px[1] = (px[1] as f32 + 255.0 * hl / 255.0).min(255.0) as u8;
                px[2] = (px[2] as f32 + 220.0 * hl / 255.0).min(255.0) as u8;
                out.put_pixel(x as u32, (lvl + dy) as u32, px);
            }
        }
    }
    out
}

// ============ 玄冰鼎：鼎身与冰焰分层 ============
//
// 之前整只鼎（含冰焰）当一张图做摇曳，鼎口和焰根一起被拉扯，看上去像贴纸；
// 背后柔光又是整只鼎剪影，光晕糊成一团。现在按鼎口位置把素材拆成两层：
// 1) split ：鼎口以上（全是冰焰）单独成焰层，以下保留鼎身（含口内底焰）
// 2) stage ：只给焰层调色：低温也要有亮青层次，高温往白青走
// 3) wave  ：只让焰层从鼎口往上摆，底部锚定在鼎沿，不再拽动鼎身
// 4) halo  ：沿冰焰形状扩散的柔光，不再整只鼎发虚

const XD_RIM_FRAC: f32 = 0.535;

fn xuding_split(src: &image::RgbaImage) -> (image::RgbaImage, image::RgbaImage) {
    let (w, h) = (src.width(), src.height());
    let rim = ((h as f32 * XD_RIM_FRAC).round() as u32).min(h);
    let mut flame = src.clone();
    let mut body = src.clone();
    for y in 0..h {
        for x in 0..w {
            if y < rim {
                body.put_pixel(x, y, image::Rgba([0, 0, 0, 0]));
            } else {
                flame.put_pixel(x, y, image::Rgba([0, 0, 0, 0]));
            }
        }
    }
    (flame, body)
}

fn xuding_stage(flame: &image::RgbaImage, lvl: f32, hot: f32) -> image::RgbaImage {
    let lvl = (lvl.clamp(0.0, 1.0) * 10.0).round() / 10.0;
    let hq = if hot > 0.01 { (hot.clamp(0.0, 1.0) * 4.0).round() / 4.0 } else { 0.0 };
    // 冰焰的亮度下限不能太低：低档也要像"暗青焰"，不是黑烟
    let f = 0.84 + 0.20 * lvl;
    let bright = 1.02 + 0.04 * lvl + 0.02 * hq;
    let cyan_w = (0.10 + 0.10 * lvl + 0.04 * hq).min(0.30);
    let white_w = 0.16 * hq;
    let cyan = [142.0_f32, 230.0, 255.0];
    let white = [236.0_f32, 249.0, 255.0];
    let mut out = flame.clone();
    for px in out.pixels_mut() {
        if px[3] == 0 {
            continue;
        }
        let (r, g, b) = (px[0] as f32, px[1] as f32, px[2] as f32);
        let mut c = [r * f, g * f, b * f];
        for i in 0..3 {
            c[i] += (cyan[i] - c[i]) * cyan_w;
            if white_w > 0.0 {
                c[i] += (white[i] - c[i]) * white_w;
            }
            c[i] = (c[i] * bright).min(255.0);
        }
        // 别压成灰：冰焰需要一点青蓝的饱和感
        let lum = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
        for x in c.iter_mut() {
            *x = (lum + (*x - lum) * 1.08).clamp(0.0, 255.0);
        }
        px[0] = c[0] as u8;
        px[1] = c[1] as u8;
        px[2] = c[2] as u8;
    }
    out
}

/// 冰焰层按行摇曳 + 呼吸；只作用于鼎口以上，底部锚定在鼎沿
fn xuding_wave(stage: &image::RgbaImage, t: f32, fire: f32, s: f32) -> image::RgbaImage {
    let (w, h) = (stage.width() as i32, stage.height() as i32);
    let m = (((h as f32) * XD_RIM_FRAC).round() as i32).clamp(2, h);
    let mut out = stage.clone();
    let amp = (1.0 + 2.0 * fire) * s;
    let scale = 1.0 + 0.06 * (t * 1.65 + 0.4).sin();
    for y in 0..m {
        let dist = (m - 1 - y) as f32;
        let fy = dist / m as f32;
        let env = fy.powf(1.35);
        // 两段不同速度的正弦叠起来，焰顶不再像一整块布左右晃
        let dx = (amp * env
            * ((t * 2.2 - fy * 3.0).sin() * 0.65 + (t * 3.7 + fy * 5.0).sin() * 0.35))
            .round() as i32;
        let ysf = ((m - 1) as f32 - dist * scale).clamp(0.0, (m - 1) as f32);
        let y0 = ysf.floor() as i32;
        let y1 = (y0 + 1).min(m - 1);
        let fy = ysf - y0 as f32;
        for x in 0..w {
            let sx = x - dx;
            let px = if sx >= 0 && sx < w {
                if fy <= 0.001 {
                    *stage.get_pixel(sx as u32, y0 as u32)
                } else {
                    let a = *stage.get_pixel(sx as u32, y0 as u32);
                    let b = *stage.get_pixel(sx as u32, y1 as u32);
                    // 按 alpha 预乘后插值，避免亮焰上出现一行行横向断层
                    let aa = a[3] as f32 * (1.0 - fy);
                    let ab = b[3] as f32 * fy;
                    let sa = aa + ab;
                    if sa <= 0.5 {
                        image::Rgba([0, 0, 0, 0])
                    } else {
                        let r = (a[0] as f32 * aa + b[0] as f32 * ab) / sa;
                        let g = (a[1] as f32 * aa + b[1] as f32 * ab) / sa;
                        let bl = (a[2] as f32 * aa + b[2] as f32 * ab) / sa;
                        image::Rgba([r as u8, g as u8, bl as u8, sa.min(255.0) as u8])
                    }
                }
            } else {
                image::Rgba([0, 0, 0, 0])
            };
            out.put_pixel(x as u32, y as u32, px);
        }
    }
    // 明灭：焰层里所有非透明像素都在动，频率带高度相位差
    let flick = 1.0 + 0.11 * (t * 6.2).sin();
    for y in 0..m {
        let local = 1.0 + 0.09 * (t * 8.6 - y as f32 * 0.20).sin();
        let k = flick * local;
        for x in 0..w {
            let px = *out.get_pixel(x as u32, y as u32);
            if px[3] != 0 {
                out.put_pixel(x as u32, y as u32, image::Rgba([
                    ((px[0] as f32) * k).min(255.0) as u8,
                    ((px[1] as f32) * k).min(255.0) as u8,
                    ((px[2] as f32) * k).min(255.0) as u8,
                    px[3],
                ]));
            }
        }
    }
    out
}

/// 沿冰焰形状扩散的青蓝柔光：只取焰层 alpha → 垫空白 → 高斯模糊 → 按焰势给浓度
fn xuding_halo(flame: &image::RgbaImage, lvl: f32, hot: f32) -> image::RgbaImage {
    let lvl = (lvl.clamp(0.0, 1.0) * 10.0).round() / 10.0;
    let hq = if hot > 0.01 { (hot.clamp(0.0, 1.0) * 4.0).round() / 4.0 } else { 0.0 };
    let (w, h) = (flame.width(), flame.height());
    let r = ((h / 10) as f32).max(2.0);
    let pad = (r * 2.5) as u32;
    let cw = w + pad * 2;
    let ch = h + pad * 2;
    let mut canvas = image::GrayImage::new(cw, ch);
    for (x, y, p) in flame.enumerate_pixels() {
        if p[3] > 0 {
            canvas.put_pixel(x + pad, y + pad, image::Luma([p[3]]));
        }
    }
    let alpha = image::imageops::blur(&canvas, r);
    let k = (0.30 + 0.36 * lvl) * (1.0 + 0.25 * hq);
    let col = (
        (60.0 + 72.0 * hq) as u8,
        (148.0 + 56.0 * hq) as u8,
        (238.0 + 14.0 * hq) as u8,
    );
    let mut out = image::RgbaImage::new(cw, ch);
    for (x, y, p) in alpha.enumerate_pixels() {
        let a = ((p[0] as f32) * k).min(255.0) as u8;
        if a > 0 {
            out.put_pixel(x, y, image::Rgba([col.0, col.1, col.2, a]));
        }
    }
    out
}

// ============ 元婴的贴身金边 + 外圈柔光（照抄 `_fr_sprite_glow`） ============
//
// Python 用两次 MaxFilter 膨胀剪影，再相减取环：rim = a1 - sil（贴边细环，
// 金强）、outer = a2 - a1（宽一档的暖光）。这里用方形核最大值滤波复刻，
// 不引入新素材——剪影就用离线切图时已经烤好的 *_sil.png。

fn dilate_alpha(a: &image::GrayImage, k: u32) -> image::GrayImage {
    let (w, h) = (a.width() as i32, a.height() as i32);
    let r = (k / 2) as i32;
    let mut out = image::GrayImage::new(w as u32, h as u32);
    for y in 0..h {
        for x in 0..w {
            let mut m = 0u8;
            for dy in -r..=r {
                let yy = (y + dy).clamp(0, h - 1) as u32;
                for dx in -r..=r {
                    let xx = (x + dx).clamp(0, w - 1) as u32;
                    m = m.max(a.get_pixel(xx, yy)[0]);
                }
            }
            out.put_pixel(x as u32, y as u32, image::Luma([m]));
        }
    }
    out
}

/// 返回 (rim, outer) 两张图（已含 pad 扩边，居中贴图时中心对齐）
fn glow_rim_outer(sil: &image::RgbaImage, color: (u8, u8, u8), strength: f32)
    -> (image::RgbaImage, image::RgbaImage) {
    let (w, h) = (sil.width(), sil.height());
    let k1 = ((h * 2 / 30) as i32).clamp(3, 7) as u32 | 1;      // 贴身边宽，强制奇数
    let k2 = (k1 + ((h / 16).max(2))) | 1;                      // 柔光外扩
    let pad = k2 / 2 + 2;
    let cw = w + pad * 2;
    let ch = h + pad * 2;
    let mut sil_p = image::GrayImage::new(cw, ch);
    for (x, y, p) in sil.enumerate_pixels() {
        sil_p.put_pixel(x + pad, y + pad, image::Luma([p[3]]));
    }
    let a1 = dilate_alpha(&sil_p, k1);
    let a2 = dilate_alpha(&sil_p, k2);
    let mut rim = image::RgbaImage::new(cw, ch);
    let mut outer = image::RgbaImage::new(cw, ch);
    let oc = ((color.0 as f32 * 0.95) as u8, (color.1 as f32 * 0.92) as u8,
              (color.2 as f32 * 0.9) as u8);
    for y in 0..ch {
        for x in 0..cw {
            let s = sil_p.get_pixel(x, y)[0] as i32;
            let r1 = (a1.get_pixel(x, y)[0] as i32 - s).max(0) as f32;
            let r2 = (a2.get_pixel(x, y)[0] as i32 - a1.get_pixel(x, y)[0] as i32).max(0) as f32;
            rim.put_pixel(x, y, image::Rgba([color.0, color.1, color.2,
                ((r1 * 200.0 * strength) / 255.0).min(255.0) as u8]));
            outer.put_pixel(x, y, image::Rgba([oc.0, oc.1, oc.2,
                ((r2 * 110.0 * strength) / 255.0).min(255.0) as u8]));
        }
    }
    (rim, outer)
}

/// 提亮版本体（`_fr_lit`：亮度 1.30、饱和 1.20）
fn lit_px(src: &image::RgbaImage, bright: f32, sat: f32) -> image::RgbaImage {
    let mut out = src.clone();
    for px in out.pixels_mut() {
        let (r, g, b) = (px[0] as f32 * bright, px[1] as f32 * bright, px[2] as f32 * bright);
        let lum = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        px[0] = (lum + (r - lum) * sat).clamp(0.0, 255.0) as u8;
        px[1] = (lum + (g - lum) * sat).clamp(0.0, 255.0) as u8;
        px[2] = (lum + (b - lum) * sat).clamp(0.0, 255.0) as u8;
    }
    out
}

/// 与窗口尺寸**无关**的那一堆素材。
///
/// 设计画布固定 1440×2560，`u()`/`uv()` 是纯常量，所以这些位图的像素尺寸
/// 只取决于素材文件和设计尺寸，跟窗口多大多小一点关系都没有。
/// 以前它们和背景图一起塞在 `Scene` 里，每次滚轮改尺寸都整包重解一遍重烘一遍
/// ——1.85 秒里 1.7 秒是白烧的（实测：100%~70% 七档冷重建 1830~1920ms，
/// 而这七次的素材完全相同）。拆出来之后改尺寸只重建背景那一张。
struct Assets {
    sword: Vec<Sprite>,   // 5 档收缩的剑阵单柄
    flame: Vec<Sprite>,   // 5 档炉火
    out_baby: Sprite,     // 外圈柔光
    rim_baby: Sprite,     // 贴身金边
    out_wood: Sprite,
    rim_wood: Sprite,
    lit_baby: Sprite,     // 提亮版立绘（原稿贴两遍）
    lit_wood: Sprite,
    baby: Sprite,
    wood: Sprite,
    furnace: Sprite,
    xuding: Sprite,
    xd_body: Sprite,                   // 去掉鼎口以上冰焰的鼎身（保持清晰不参与摇曳）
    bottle_v: Vec<Sprite>,   // 1/16 档液位的瓶子（bottle/pouch 本体不再单独存：
                             // 只有 *_v 那 17 张在画，单独那两张是死字段）
    pouch_v: Vec<Sprite>,    // 1/16 档透光的袋子
    slip: Sprite,            // 传音玉简
    xd_stage: Vec<image::RgbaImage>,   // 5 档独立出来的冰焰层（只在鼎口以上）
    xd_halo: Vec<Sprite>,              // 5 档沿冰焰形状扩散的青蓝柔光
    skin: std::sync::Arc<skin::Skin>,  // 颜色 / 字体 / 锚点（读 assets\skins\*.json）
}

/// 一帧要画的东西 = 尺寸无关的素材（共享一份）+ 当前尺寸的背景。
/// `Deref` 到 `Assets`，所以绘制代码里 `s.sword` / `s.skin` 这些写法一处都不用改。
struct Scene {
    a: std::sync::Arc<Assets>,
    /// 唯一跟窗口尺寸有关的素材：画心贴画按设备像素烘，1:1 贴上去才不糊
    bg: Sprite,
}

impl std::ops::Deref for Scene {
    type Target = Assets;
    fn deref(&self) -> &Assets { &self.a }
}

// ============ 场景层 v2：真机画布 1440×2560（S=4.0，元素倍率 1.5） ============
//
// 单位约定（与 hud.py 对齐）：
//   u(v)  = round(v * 6.0)      元素尺寸/横移：S * elem_zoom(1.5)
//   uv(v) = round(v * 5.664)    纵向锚点：S * layout_v(1.416)，与倍率无关
// 画布最外是装裱绫边，画心从 m = u(11) = 66 起。

const CW: f32 = 1440.0;
const CH: f32 = 2560.0;

fn u(v: f32) -> f32 {
    (v * 6.0).round()
}

fn uv(v: f32) -> f32 {
    (v * 5.664).round()
}

// ============ 读数：先接一份可注入的 snapshot ============
//
// 真机最终要接两路：CPU 走本地服务 8099（LHM 库读出来的 temp/clock/power），
// GPU 走 ADLX/NVML。这一版先用可注入的固定读数把"文本层"对齐，
// 保证 Rust 与 Python 在同一组数字下逐像素可比。

struct Snap {
    gpu_load: f32,
    cpu_load: f32,
    gpu_power: f32,
    cpu_power: f32,
    gpu_temp: f32,
    cpu_temp: f32,
    gpu_clock: f32,
    cpu_clock: f32,
    vram_used: f32,   // MB
    vram_total: f32,
    net_up: f32,      // KB/s（<0 表示无数据）
    net_down: f32,
    ram_used: f32,
    ram_total: f32,
    gpu_fan: f32,
    /// 剑阵/虫云专用：涨得快、落得慢的那一路负载（不参与文字显示）
    gpu_flow: f32,
    cpu_flow: f32,
}

impl Snap {
    /// 采集层的读数 → 渲染层口径（原稿 vram/ram 单位是 MB、网络是 KB/s）
    fn from_live(l: &sensors::Live) -> Snap {
        Snap {
            gpu_load: l.gpu_load,
            cpu_load: l.cpu_load,
            gpu_power: l.gpu_power,
            cpu_power: l.cpu_power,
            gpu_temp: l.gpu_temp,
            cpu_temp: l.cpu_temp,
            gpu_clock: l.gpu_clock,
            cpu_clock: l.cpu_clock,
            vram_used: l.vram_used,
            vram_total: l.vram_total,
            net_up: l.net_up,
            net_down: l.net_down,
            ram_used: l.ram_used,
            ram_total: l.ram_total,
            gpu_fan: l.gpu_fan,
            gpu_flow: l.gpu_load,
            cpu_flow: l.cpu_load,
        }
    }
}

impl Default for Snap {
    fn default() -> Self {
        Snap {
            gpu_load: 15.0, cpu_load: 19.0,
            gpu_power: 84.0, cpu_power: 89.0,
            gpu_temp: 33.0, cpu_temp: 74.0,
            gpu_clock: 2077.0, cpu_clock: 880.0,
            vram_used: 6042.0, vram_total: 32768.0,
            ram_used: 23552.0, ram_total: 48128.0,
            net_up: 0.0, net_down: 0.0, gpu_fan: 30.0,
            gpu_flow: 15.0, cpu_flow: 19.0,
        }
    }
}

/// 用法：--snap "15,19,84,89,33,74,2077,880,6042,32768,23552,48128"
fn parse_snap(s: &str) -> Snap {
    let nums: Vec<f32> = s.split(',').filter_map(|v| v.trim().parse().ok()).collect();
    let d = Snap::default();
    let g = |i: usize, dv: f32| nums.get(i).copied().unwrap_or(dv);
    Snap {
        gpu_load: g(0, d.gpu_load), cpu_load: g(1, d.cpu_load),
        gpu_power: g(2, d.gpu_power), cpu_power: g(3, d.cpu_power),
        gpu_temp: g(4, d.gpu_temp), cpu_temp: g(5, d.cpu_temp),
        gpu_clock: g(6, d.gpu_clock), cpu_clock: g(7, d.cpu_clock),
        vram_used: g(8, d.vram_used), vram_total: g(9, d.vram_total),
        ram_used: g(10, d.ram_used), ram_total: g(11, d.ram_total),
        net_up: g(12, d.net_up), net_down: g(13, d.net_down),
        gpu_fan: g(14, d.gpu_fan),
        gpu_flow: g(0, d.gpu_load), cpu_flow: g(1, d.cpu_load),
    }
}

/// 容量显示：整数不带小数点（32G），小容量留一位（5.9G）
fn gb(mb: f32) -> String {
    let v = mb / 1024.0;
    if v >= 10.0 || (v - v.round()).abs() < 0.05 {
        format!("{:.0}G", v)
    } else {
        format!("{:.1}G", v)
    }
}

/// 同色系"沉一档"：色相留着、饱和度压一半、明度钉在中段（Python 侧 dim()）
fn dim_color(c: (u8, u8, u8)) -> (u8, u8, u8, u8) {
    let (r, gg, b) = (c.0 as f32 / 255.0, c.1 as f32 / 255.0, c.2 as f32 / 255.0);
    let mx = r.max(gg).max(b);
    let mn = r.min(gg).min(b);
    let l = (mx + mn) * 0.5;
    let d = mx - mn;
    let s = if d.abs() < 1e-9 {
        0.0
    } else {
        d / (1.0 - (2.0 * l - 1.0).abs())
    };
    let h = if d.abs() < 1e-9 {
        0.0
    } else if mx == r {
        ((gg - b) / d).rem_euclid(6.0) / 6.0
    } else if mx == gg {
        ((b - r) / d + 2.0) / 6.0
    } else {
        ((r - gg) / d + 4.0) / 6.0
    };
    let (l2, s2) = (0.58, s * 0.5);
    let m2 = l2 + s2 - l2 * s2;
    let m1 = 2.0 * l2 - m2;
    let hue = |hh: f32| -> f32 {
        let hh = (hh % 1.0 + 1.0) % 1.0;
        if hh < 1.0 / 6.0 {
            m1 + (m2 - m1) * hh * 6.0
        } else if hh < 0.5 {
            m2
        } else if hh < 2.0 / 3.0 {
            m1 + (m2 - m1) * (2.0 / 3.0 - hh) * 6.0
        } else {
            m1
        }
    };
    (
        (hue(h + 1.0 / 3.0) * 255.0).round() as u8,
        (hue(h) * 255.0).round() as u8,
        (hue(h - 1.0 / 3.0) * 255.0).round() as u8,
        255,
    )
}

unsafe fn draw_scene(g: &mut Gfx, s: &Scene, sn: &Snap, spin_deg: f32, t: f32) -> Result<()> {
    let dc = &g.dc;
    let sk = &s.skin;
    let num_face = face_of(&sk.text("num_face", "Microsoft YaHei"));
    let label_face = face_of(&sk.text("label_face", "华文楷体"));
    let title_face = face_of(&sk.text("title_face", "华文行楷"));
    let muted = sk.hex("muted", (162, 191, 176));
    let lo = layout::snapshot();   // 九组元素的自定义偏移（默认全 0）
    dc.BeginDraw();
    // 清成**全透明**：窗口是 WS_EX_NOREDIRECTIONBITMAP + DirectComposition 预乘
    // alpha 合成，以前这里清成不透明黑，一旦装裱背景没盖满（素材缺失/尺寸不足），
    // 用户看到的就是一块纯黑而不是透出桌面，圆角/透明观感也一起没了。
    dc.Clear(Some(&pc(0.0, 0.0, 0.0, 0.0)));

    // 画布是设计的 1440×2560；实际窗口按屏幕高度缩放（竖幅贴边），
    // 这里一次性把设计坐标映射到设备坐标，之后所有绘制代码不用改一个数。
    let kx = g.w / CW;
    let ky = g.h / CH;
    let scaled = (kx - 1.0).abs() > 0.001 || (ky - 1.0).abs() > 0.001;
    if scaled {
        dc.SetTransform(&windows_numerics::Matrix3x2 { m11: kx, m12: 0.0, m21: 0.0, m22: ky, m31: 0.0, m32: 0.0 });
    }

    let db = |bmp: &ID2D1Bitmap1, l: f32, t: f32, r: f32, b: f32| {
        let rect = D2D_RECT_F { left: l, top: t, right: r, bottom: b };
        dc.DrawBitmap(bmp, Some(&rect as *const _), 1.0,
                      D2D1_INTERPOLATION_MODE_LINEAR, None, None);
    };

    // 1) 装裱：绫边整幅 → 画心暖纸 → 画心贴画
    let m = 44.0;   // Python: m = u(11) 用画心单位 S=4 → 44
    g.fill_grad(D2D_RECT_F { left: 0.0, top: 0.0, right: CW, bottom: CH },
              (sk.rgb("silk_top", (52, 78, 70)).0, sk.rgb("silk_top", (52, 78, 70)).1,
               sk.rgb("silk_top", (52, 78, 70)).2, 255),
              (sk.rgb("silk_bottom", (30, 50, 46)).0, sk.rgb("silk_bottom", (30, 50, 46)).1,
               sk.rgb("silk_bottom", (30, 50, 46)).2, 255))?;
    g.fill_grad(D2D_RECT_F { left: m, top: m, right: CW - m, bottom: CH - m },
              (sk.rgb("paper_top", (36, 54, 48)).0, sk.rgb("paper_top", (36, 54, 48)).1,
               sk.rgb("paper_top", (36, 54, 48)).2, 255),
              (sk.rgb("paper_bottom", (24, 40, 36)).0, sk.rgb("paper_bottom", (24, 40, 36)).1,
               sk.rgb("paper_bottom", (24, 40, 36)).2, 255))?;
    db(&s.bg.bmp, m, m, CW - m, CH - m);

    // 卷尾雾层：真机这层很淡（画心底本来就偏暗），先只留一层极薄的纸气
    let fog_y0 = uv(288.0);
    g.fill_grad(D2D_RECT_F { left: m, top: fog_y0, right: CW - m, bottom: CH - m },
              (238, 245, 241, 0), (238, 245, 241, 26))?;

    // 文本格式统一走 Gfx 的缓存（以前每个调用点都 CreateTextFormat 一次）。
    // 字体名一律用上面已经 face_of 解析好的 num_face / label_face / title_face，
    // 别再散着写 "Microsoft YaHei"，否则 skin.json 里的字体字段不生效，
    // 缺微软雅黑的机器上也绕过了 face_of 的 SimHei 回退。
    let fmt_of = |size: f32, face: &str, bold: bool| -> Result<IDWriteTextFormat> {
        g.fmt(size, face, bold)
    };
    // 用 DirectWrite 自己的布局度量取"这一个字串有多宽"：
    // 以前用 GDI 量、DirectWrite 画，两套度量差 1~2%，居中排版就整体偏左十几像素，
    // 跟旁边的器物/数字叠在一起——就是用户说的"数字重叠"。自己量自己画才对得上。
    let mw = |t: &str, fmt: &IDWriteTextFormat| -> f32 { g.mw(t, fmt) };

    // 文本竖渐变：原稿 text_grad 是「从 y 到 y+size」的一条竖线渐变，
    // 所以这里的渐变端点也用同一口径（不是字框，是 em 框）。
    let txtg = |t: &str, x: f32, y: f32, fmt: &IDWriteTextFormat,
                c0: (u8, u8, u8), c1: (u8, u8, u8), size: f32,
                sh: &[(f32, f32)], sh_col: (u8, u8, u8)| {
        // 布局按 (字串, 格式) 缓存，阴影那几遍和正片共用同一份布局，
        // 只是原点不同——省掉每遍一次的新建布局和 UTF-16 转换
        let Some(lay) = g.lay(t, fmt) else { return };
        if !sh.is_empty() {
            g.br_text.SetColor(&pc(sh_col.0 as f32 / 255.0, sh_col.1 as f32 / 255.0,
                                          sh_col.2 as f32 / 255.0, 1.0));
            for (ox, oy) in sh {
                dc.DrawTextLayout(
                    windows_numerics::Vector2 { x: x + ox, y: y + oy }, &lay,
                    Some(&g.br_text.cast::<ID2D1Brush>().unwrap()),
                    D2D1_DRAW_TEXT_OPTIONS_NONE);
            }
        }
        // 渐变刷按颜色对缓存（见 Gfx::grad），端点每次按字的位置更新
        if let Ok(br) = g.grad((c0.0, c0.1, c0.2, 255), (c1.0, c1.1, c1.2, 255),
                               windows_numerics::Vector2 { x, y },
                               windows_numerics::Vector2 { x, y: y + size })
            && let Ok(b) = br.cast::<ID2D1Brush>() {
                dc.DrawTextLayout(
                    windows_numerics::Vector2 { x, y }, &lay, Some(&b),
                    D2D1_DRAW_TEXT_OPTIONS_NONE);
            }
    };

    // 文本：x 为左边、y 为顶边；shadow>0 时先打八向或四向暗影
    let txt = |t: &str, x: f32, y: f32, fmt: &IDWriteTextFormat,
               col: (u8, u8, u8, u8), shadow: f32, sh_col: (u8, u8, u8, u8)| {
        let Some(lay) = g.lay(t, fmt) else { return };
        if shadow > 0.0 {
            g.br_text.SetColor(&pc(sh_col.0 as f32 / 255.0, sh_col.1 as f32 / 255.0,
                                          sh_col.2 as f32 / 255.0, 1.0));
            for (ox, oy) in [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0),
                             (1.0, 1.0), (-1.0, 1.0), (1.0, -1.0), (-1.0, -1.0)] {
                dc.DrawTextLayout(
                    windows_numerics::Vector2 { x: x + ox * shadow, y: y + oy * shadow },
                    &lay, Some(&g.br_text.cast::<ID2D1Brush>().unwrap()),
                    D2D1_DRAW_TEXT_OPTIONS_NONE);
            }
        }
        g.br_text.SetColor(&pc(col.0 as f32 / 255.0, col.1 as f32 / 255.0,
                                      col.2 as f32 / 255.0, 1.0));
        dc.DrawTextLayout(
            windows_numerics::Vector2 { x, y }, &lay,
            Some(&g.br_text.cast::<ID2D1Brush>().unwrap()),
            D2D1_DRAW_TEXT_OPTIONS_NONE);
    };

    // 2) 题时刻：一行「申时·HH:MM」压在引首纸上
    //    注意：这一处用画心单位（S=4），不是元素倍率（S*z=6），
    //    所以不能用 u()——真机实测 zs=80 / sx0=76 / sy0=56 / y=88 / x0=80。
    let pu = |v: f32| (v * 4.0).round();
    let sx0 = pu(19.0);
    let sy0 = pu(14.0);
    let zs = pu(20.0).max(12.0);
    let ns = pu(19.0).max(11.0);
    let clk = clock();
    let shichen = num_txt(1, ((clk_hour(&clk) + 1) % 24 / 2) as i64, || format!("{}时", SHICHEN[((clk_hour(&clk) + 1) % 24 / 2) as usize]));
    let f_shi = fmt_of(zs, &title_face, true)?;
    let f_num = fmt_of(ns, &num_face, false)?;
    let y = sy0 + pu(8.0) + lo[layout::CLOCK].dy;
    let x0 = sx0 + pu(1.0) + lo[layout::CLOCK].dx;
    let zc = (sk.hex("clock_color", (159, 200, 180)).0,
              sk.hex("clock_color", (159, 200, 180)).1,
              sk.hex("clock_color", (159, 200, 180)).2, 255u8);
    txt(&shichen, x0, y, &f_shi, zc, 0.0, (0, 0, 0, 0));
    let x1 = x0 + meas_gdi(&shichen, zs as i32, true, &title_face) as f32;
    let gap = pu(4.0);
    let dot = pu(2.0);
    let dx = x1 + gap;
    let dy = y + ((zs - ns) * 0.35).round() + (ns * 0.5).round();
    g.br_text.SetColor(&pc(zc.0 as f32 / 255.0, zc.1 as f32 / 255.0, zc.2 as f32 / 255.0, 200.0 / 255.0));
    dc.FillEllipse(&D2D1_ELLIPSE { point: windows_numerics::Vector2 { x: dx, y: dy }, radiusX: dot, radiusY: dot },
                   &g.br_text.cast::<ID2D1Brush>()?);
    let cnum = sk.hex("clock_num_color", (162, 191, 176));
    txt(&clk, dx + dot + gap, y + u(1.0), &f_num, (cnum.0, cnum.1, cnum.2, 255), 0.0, (0, 0, 0, 0));

    // 3) 双婴法相：cy = uv(120)，左右各 ±u(68)，立绘高 u(36)
    let cy = uv(sk.num("duo_y", 120.0));
    let dx = u(68.0);   // 双婴左右站位（原稿写死 u(68)，与 pair_gap 无关）
    let (ox_g, oy_g) = (lo[layout::BABY_GPU].dx, lo[layout::BABY_GPU].dy);
    let (ox_c, oy_c) = (lo[layout::BABY_CPU].dx, lo[layout::BABY_CPU].dy);
    let cx_gpu = CW * 0.5 - dx + ox_g;
    let cy_gpu = cy + oy_g;
    let cx_cpu = CW * 0.5 + dx + ox_c;
    let cy_cpu = cy + oy_c;
    // 剑阵：GPU 那路绕元婴一圈，出阵几柄亮几柄（占用 10% → 3 柄）
    draw_sword_ring(g, s, cx_gpu, cy_gpu, sn.gpu_flow / 100.0, spin_deg);
    // 虫云：CPU 那路绕元婴一圈，雾 + 顺流向的短划
    draw_bugs_ring(g, s, cx_cpu, cy_cpu, sn.cpu_flow / 100.0, t);
    // 元婴的光：金身背光（暖金光盘）+ 金光四射，然后才是立绘本身
    // 悬浮呼吸：原稿 bob = sin(t*1.7 + (1.9 if wood else 0))，dy = -u(lift) + bob*S*1.4
    // 这里不再对 bob 取整：20fps 下取整会把连续的呼吸切成一格一格的台阶，
    // 看着就是"元婴在抖"。DirectComposition 支持亚像素，直接给浮点即可。
    let dy_gpu = -u(2.0) + (t * 1.7).sin() * 6.0 * 1.4;
    let dy_cpu = -u(2.0) + ((t * 1.7 + 1.9).sin()) * 6.0 * 1.4;
    for (sp, cx, cyy, dy) in [(&s.baby, cx_gpu, cy_gpu, dy_gpu), (&s.wood, cx_cpu, cy_cpu, dy_cpu)] {
        let h = sp.h;
        radial_layer(g, cx, cyy + dy, sp.w * 0.9, h * 0.75, (255, 228, 150), 160.0 / 255.0, 0.7)?;
        draw_rays(dc, g, cx, cyy + dy, h, t);
    }
    // 贴身金边 + 外圈柔光：原稿顺序是先 outer 再 rim，然后本体**贴两遍**
    // （第二遍为了"边缘不透金"），最后才是提亮版的立绘。
    for (out_sp, rim_sp, sp, cx, cyy, dy) in
        [(&s.out_baby, &s.rim_baby, &s.baby, cx_gpu, cy_gpu, dy_gpu),
         (&s.out_wood, &s.rim_wood, &s.wood, cx_cpu, cy_cpu, dy_cpu)] {
        db(&out_sp.bmp, cx - out_sp.w * 0.5, cyy + dy - out_sp.h * 0.5,
                        cx + out_sp.w * 0.5, cyy + dy + out_sp.h * 0.5);
        db(&rim_sp.bmp, cx - rim_sp.w * 0.5, cyy + dy - rim_sp.h * 0.5,
                        cx + rim_sp.w * 0.5, cyy + dy + rim_sp.h * 0.5);
        let _ = sp;
    }
    for (sp, cx, cyy, dy) in [(&s.lit_baby, cx_gpu, cy_gpu, dy_gpu), (&s.lit_wood, cx_cpu, cy_cpu, dy_cpu)] {
        for _ in 0..2 {   // 原稿贴两遍：边缘才不透金
            db(&sp.bmp, cx - sp.w * 0.5, cyy + dy - sp.h * 0.5,
                        cx + sp.w * 0.5, cyy + dy + sp.h * 0.5);
        }
    }

    // 4) 双婴读数：占用率 + 功率两行，居中在各自元婴之下
    let lab_y_gpu = cy_gpu + (u(42.0) * 0.9).round() + u(4.0);
    let lab_y_cpu = cy_cpu + (u(42.0) * 0.9).round() + u(4.0);
    let f_load = fmt_of(10.0 * 6.0 * 1.25, &num_face, true)?;
    let f_pow = fmt_of((10.0 * 6.0 * 1.25) * 0.82, &num_face, true)?;
    let centered = |t: &str, cx: f32, y: f32, fmt: &IDWriteTextFormat,
                        col: (u8, u8, u8, u8), shadow: f32, sh_col: (u8, u8, u8, u8)| {
        txt(t, cx - mw(t, fmt) * 0.5, y, fmt, col, shadow, sh_col);
    };
    let sh_o = u(0.6);
    // 阴影：占用行原稿只垫四角；功率行虫环金枝从字后穿过，垫八向
    let sh4: Vec<(f32, f32)> = vec![(sh_o, sh_o), (-sh_o, sh_o), (sh_o, -sh_o), (-sh_o, -sh_o)];
    let sh8: Vec<(f32, f32)> = vec![(sh_o, 0.0), (-sh_o, 0.0), (0.0, sh_o), (0.0, -sh_o),
                                    (sh_o, sh_o), (-sh_o, sh_o), (sh_o, -sh_o), (-sh_o, -sh_o)];
    // 素材取色：剑身青绿→剑脊金电 / 虫云雾金→亮芯；功率行整体压到 0.86
    let dimc = |c: (u8, u8, u8), k: f32| ((c.0 as f32 * k) as u8, (c.1 as f32 * k) as u8,
                                          (c.2 as f32 * k) as u8);
    let gc0 = sk.hex("duo_gpu_c1", (127, 224, 164));   // #7fe0a4 剑身青绿
    let gc1 = sk.hex("duo_gpu_c2", (232, 194, 90));    // #e8c25a 剑脊金电
    let cc0 = sk.hex("duo_cpu_c1", (240, 172, 58));    // #f0ac3a 虫云雾金
    let cc1 = sk.hex("duo_cpu_c2", (255, 226, 150));   // #ffe296 虫云亮芯
    let ink_sh = (22u8, 36u8, 31u8);   // #16241f
    let cgrad = |t: &str, cx: f32, y: f32, fmt: &IDWriteTextFormat,
                     c0: (u8, u8, u8), c1: (u8, u8, u8), size: f32,
                     sh: &[(f32, f32)]| {
        let w_g = mw(t, fmt);
        txtg(t, cx - w_g * 0.5, y, fmt, c0, c1, size, sh, ink_sh);
    };
    cgrad(&num_txt(2, sn.gpu_load.round() as i64, || format!("GPU {:.0}%", sn.gpu_load)), cx_gpu, lab_y_gpu, &f_load, gc0, gc1, 75.0, &sh4);
    cgrad(&num_txt(3, sn.cpu_load.round() as i64, || format!("CPU {:.0}%", sn.cpu_load)), cx_cpu, lab_y_cpu, &f_load, cc0, cc1, 75.0, &sh4);
    let ly2_gpu = lab_y_gpu + (10.0f32 * 6.0 * 1.25 * 1.44).round();
    let ly2_cpu = lab_y_cpu + (10.0f32 * 6.0 * 1.25 * 1.44).round();
    let ps_ = (10.0f32 * 6.0 * 1.25 * 0.82).round();
    cgrad(&num_txt(4, sn.gpu_power.round() as i64, || format!("{:.0}W", sn.gpu_power)), cx_gpu, ly2_gpu, &f_pow,
          dimc(gc0, 0.86), dimc(gc1, 0.86), ps_, &sh8);
    // 传感器服务没起来时 CPU 这三项拿不到数（采集层给 0）。画成"0W/0MHz/0°"
    // 会被当成真读数（用户就报过"CPU 指标怎么都成 0 了"），一律画横杠。
    let cpu_w = num_txt(5, sn.cpu_power.round() as i64, || if sn.cpu_power > 0.0 { format!("{:.0}W", sn.cpu_power) } else { "--".to_string() });
    cgrad(&cpu_w, cx_cpu, ly2_cpu, &f_pow,
          dimc(cc0, 0.86), dimc(cc1, 0.86), ps_, &sh8);

    // 5) 鼎炉一对：底边 base = uv(292)，按素材半宽 + u(95) 缝隙排开再回中
    let base = uv(292.0);
    let gap = u(95.0);
    let hw_f = s.furnace.w * 0.5;
    let hw_x = s.xuding.w * 0.42;
    let shift = (hw_x - hw_f) * 0.5;
    let cx_x0 = CW * 0.5 - hw_x - gap * 0.5 + shift;
    let cx_f0 = CW * 0.5 + hw_f + gap * 0.5 + shift;
    // 自定义布局偏移：鼎/炉各自独立，底边也算进各自元素组
    let cx_x = cx_x0 + lo[layout::XUDING].dx;
    let base_x = base + lo[layout::XUDING].dy;
    let cx_f = cx_f0 + lo[layout::FURNACE].dx;
    let base_f = base + lo[layout::FURNACE].dy;
    // 玄冰鼎：冰焰档位跟 GPU 温度（42→80 分四刀）
    // 先接地阴影 + 冷光 → 焰形柔光 → 独立焰层（摇曳）→ 清晰鼎身压住焰根 → 鼎口冷光 + 冰屑
    let p_fire = ((sn.gpu_temp - 42.0) / 38.0).clamp(0.0, 1.0);
    let lvl_i = ((p_fire * 4.0).floor() as usize).min(4);
    let lvl_f = lvl_i as f32 / 4.0;
    let fire = 0.45 + 0.55 * lvl_f;
    let fcy = base_x - s.xuding.h * 0.5;
    {
        soft_ellipse(g, cx_x, base_x - u(1.2), s.xuding.w * 0.30, u(3.4),
                     (8, 10, 20), 66.0, 1.8)?;
        soft_ellipse(g, cx_x, base_x - u(1.5), s.xuding.w * 0.32, u(5.2),
                     (44, 124, 205), 14.0 + 24.0 * lvl_f, 2.2)?;
        let h = &s.xd_halo[lvl_i];
        db(&h.bmp, cx_x - h.w * 0.5, fcy - h.h * 0.5,
                     cx_x + h.w * 0.5, fcy + h.h * 0.5);
        let waved = xd_wave_sprite(g, &s.xd_stage[lvl_i], lvl_i, t, fire);
        if let Some(ssp) = waved {
            db(&ssp.bmp, cx_x - s.xuding.w * 0.5, base_x - s.xuding.h,
                          cx_x + s.xuding.w * 0.5, base_x);
        }
        db(&s.xd_body.bmp, cx_x - s.xuding.w * 0.5, base_x - s.xuding.h,
                            cx_x + s.xuding.w * 0.5, base_x);
        // 鼎口这一小团冷光是光源：把鼎沿内侧照出来，焰根才像从鼎里冒出来的
        let my = base_x - s.xuding.h * 0.465;
        let mrx = s.xuding.w * 0.165;
        let mry = s.xuding.h * 0.030;
        soft_ellipse(g, cx_x, my, mrx, mry, (140, 232, 255),
                     26.0 + 58.0 * lvl_f, 2.0)?;
        soft_ellipse(g, cx_x, my, mrx * 0.52, mry * 0.52, (218, 248, 255),
                     18.0 + 50.0 * lvl_f, 1.6)?;
        draw_ice_motes(g, cx_x, my, s.xuding.w, lvl_f, t);
    }
    // 炉火：CPU 83° → 火势 0.83，取第 5 档
    // 先接地阴影/地面暖光 → 后层炉火 → 炉体 → 炉身底部受光 → 前层小火舌 → 火星
    let p_heat = {
        let q = ((sn.cpu_temp - 45.0) / 47.0).clamp(0.0, 1.0);
        0.12 + 0.88 * q
    };
    soft_ellipse(g, cx_f, base_f - u(0.5), s.furnace.w * 0.36, u(3.0),
                 (10, 7, 16), 78.0, 1.8)?;
    soft_ellipse(g, cx_f, base_f - u(1.2), s.furnace.w * 0.46, u(9.0),
                 (255, 132, 40), 16.0 + 44.0 * p_heat, 2.1)?;
    draw_flame(g, s, cx_f, base_f, p_heat, t, false);
    db(&s.furnace.bmp, cx_f - s.furnace.w * 0.5, base_f - s.furnace.h,
                        cx_f + s.furnace.w * 0.5, base_f);
    // 炉身受光：火在下方，所以暖色反光压在炉腹下缘和炉脚附近
    soft_ellipse(g, cx_f, base_f - s.furnace.h * 0.08,
                 s.furnace.w * 0.34, s.furnace.h * 0.10,
                 (255, 136, 48), 10.0 + 28.0 * p_heat, 2.2)?;
    soft_ellipse(g, cx_f, base_f - s.furnace.h * 0.02,
                 s.furnace.w * 0.28, s.furnace.h * 0.05,
                 (255, 176, 76), 6.0 + 26.0 * p_heat, 1.8)?;
    draw_flame(g, s, cx_f, base_f, p_heat, t, true);
    draw_embers(g, cx_f, base_f, s.furnace.h, p_heat, t);

    // 6) 足下两道条：bw = u(46)、bh = u(4)，槽底 + 已用段
    let bw = u(46.0);
    let bh = u(4.0);
    for (cx, base_i, q, c0, c1, tr) in [(cx_x, base_x, sn.gpu_load / 100.0, (52, 126, 210), (188, 232, 255), (14, 28, 52)),
                                        (cx_f, base_f, sn.cpu_load / 100.0, (196, 78, 12), (255, 220, 126), (36, 14, 6))] {
        let by = base_i + u(9.0);
        let x0 = cx - bw * 0.5;
        g.br_text.SetColor(&pc(tr.0 as f32 / 255.0, tr.1 as f32 / 255.0, tr.2 as f32 / 255.0, 0.84));
        dc.FillRectangle(&D2D_RECT_F { left: x0, top: by, right: x0 + bw, bottom: by + bh },
                         &g.br_text.cast::<ID2D1Brush>()?);
        let wpx = ((bw - 2.0) * q).round();
        if wpx > 0.0 {
            g.fill_grad(D2D_RECT_F { left: x0 + 1.0, top: by, right: x0 + 1.0 + wpx, bottom: by + bh },
                      (c0.0, c0.1, c0.2, 255), (c1.0, c1.1, c1.2, 255))?;
        }
    }

    // 条下标频率：占用率讲"用得多不多"，频率讲"跑在多少"，两样都得有
    let f_clk = fmt_of(7.0 * 6.0 * 1.25, &num_face, false)?;
    let clk_y0 = base + u(9.0) + bh + u(2.0);
    let clk_sh = u(0.5);
    centered(&num_txt(6, sn.gpu_clock.round() as i64, || format!("{:.0} MHz", sn.gpu_clock)), cx_x, clk_y0 + lo[layout::XUDING].dy, &f_clk, (188, 232, 255, 255), clk_sh, (11, 13, 20, 255));
    let cpu_mhz = num_txt(7, sn.cpu_clock.round() as i64, || if sn.cpu_clock > 0.0 { format!("{:.0} MHz", sn.cpu_clock) } else { "--".to_string() });
    centered(&cpu_mhz, cx_f, clk_y0 + lo[layout::FURNACE].dy, &f_clk, (255, 220, 126, 255), clk_sh, (11, 13, 20, 255));

    // 7) 器物头顶的温度：前缀小一档、读数大一档，两者底边齐平
    let ts_tt = ((9.4_f32 * 6.0 * 1.25).round()).max(7.0);
    let ps_tt = ((7.4_f32 * 6.0 * 1.25).round()).max(7.0);
    let f_tt = fmt_of(ts_tt, &num_face, false)?;
    let f_ps = fmt_of(ps_tt, &num_face, false)?;
    let lift = (240.0_f32 * 0.28).round();
    let ty_x = base_x - (u(40.0) + lift) - u(4.0) - ts_tt;
    let ty_f = base_f - u(42.0) - u(9.0) - ts_tt;
    let gapp = u(1.6);
    for (cx, ty, tag, col, pcol, temp) in [
        (cx_x, ty_x, "GPU", (196u8, 232u8, 255u8), (116u8, 178u8, 226u8), sn.gpu_temp),
        (cx_f, ty_f, "CPU", (255u8, 214u8, 132u8), (198u8, 158u8, 92u8), sn.cpu_temp)] {
        let num = num_txt(8, temp.round() as i64, || if temp > 0.0 { format!("{:.0}°", temp) } else { "--".to_string() });
        let wp = mw(tag, &f_ps);
        let wnum = mw(&num, &f_tt);
        let tx = (cx - (wp + gapp + wnum) * 0.5).round();
        let py = ty + ((ts_tt - ps_tt) * 0.86).round();
        let nx = tx + wp + gapp;
        let sh = u(0.5).max(1.0);
        for (ox, oy) in [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0),
                         (1.0, 1.0), (-1.0, 1.0), (1.0, -1.0), (-1.0, -1.0)] {
            txt(tag, tx + ox * sh, py + oy * sh, &f_ps, (11, 13, 20, 255), 0.0, (0, 0, 0, 0));
            txt(&num, nx + ox * sh, ty + oy * sh, &f_tt, (11, 13, 20, 255), 0.0, (0, 0, 0, 0));
        }
        txt(tag, tx, py, &f_ps, (pcol.0, pcol.1, pcol.2, 255), 0.0, (0, 0, 0, 0));
        txt(&num, nx, ty, &f_tt, (col.0, col.1, col.2, 255), 0.0, (0, 0, 0, 0));
    }

    // 8) 储物：底边 base = uv(394)，显存小绿瓶 / 内存储物袋
    //    装量按 1/16 档取预先烘好的那张（液体到液面、袋子透光）
    let sbase = uv(394.0);
    // 自定义布局偏移：小绿瓶 / 储物袋各自独立成组
    let cx_b = cx_x0 + lo[layout::BOTTLE].dx;
    let sbase_b = sbase + lo[layout::BOTTLE].dy;
    let cx_p = cx_f0 + lo[layout::POUCH].dx;
    let sbase_p = sbase + lo[layout::POUCH].dy;
    let idx_v = ((sn.vram_used / sn.vram_total.max(1.0) * 16.0).round() as usize).min(16);
    let idx_p = ((sn.ram_used / sn.ram_total.max(1.0) * 16.0).round() as usize).min(16);
    let bv = &s.bottle_v[idx_v];
    let pv = &s.pouch_v[idx_p];
    db(&bv.bmp, cx_b - bv.w * 0.5, sbase_b - bv.h, cx_b + bv.w * 0.5, sbase_b);
    db(&pv.bmp, cx_p - pv.w * 0.5, sbase_p - pv.h, cx_p + pv.w * 0.5, sbase_p);

    // 9) 储物小字与容量读数：一行"已用/总量"，已用大一号粗体、总量淡一档
    let s_lab = (7.5_f32 * 6.0 * 1.25).round() as i32;
    let s_val = (11.0_f32 * 6.0 * 1.25).round() as i32;
    let s_tot = (9.6_f32 * 6.0 * 1.25).round() as i32;
    let f_lab = fmt_of(s_lab as f32, &label_face, false)?;
    let f_val = fmt_of(s_val as f32, &num_face, true)?;
    let f_tot = fmt_of(s_tot as f32, &num_face, false)?;
    for (cx, sbase_i, lbl, used, tot, tcol) in
        [(cx_b, sbase_b, "显存·小绿瓶", gb(sn.vram_used), gb(sn.vram_total), (143, 232, 180)),
         (cx_p, sbase_p, "内存·储物袋", gb(sn.ram_used), gb(sn.ram_total), (236, 203, 136))] {
        let lw = mw(lbl, &f_lab);
        txt(lbl, cx - lw * 0.5, sbase_i - u(54.0), &f_lab, (muted.0, muted.1, muted.2, 255), 0.0, (0, 0, 0, 0));
        let t_tot = format!("/{}", tot);   // 容量总量，随内存条变，不到每帧级别，不值当缓存
        let wu = mw(&used, &f_val);
        let wt = mw(&t_tot, &f_tot);
        // 两段是分开量的：粗体"5.9G"的右边界就是墨水边界，紧贴上去的"/"
        // 会跟"G"糊成一个字（用户看到的"数字重叠"）。留 u(0.6)≈4px 的缝，
        // 居中时把缝也一起算进去。
        let gap = u(1.0);
        let x0 = cx - (wu + wt + gap) * 0.5;
        let y2 = sbase_i + u(16.0);
        let y3 = y2 + 8.0;   // (82-72)*0.86，真机实测差 8px
        txt(&used, x0, y2, &f_val, (tcol.0, tcol.1, tcol.2, 255), 0.0, (0, 0, 0, 0));
        let c = dim_color(tcol);
        txt(&t_tot, x0 + wu + gap, y3, &f_tot, c, 0.0, (0, 0, 0, 0));
    }

    // 9.5) 底部注脚：显卡风扇占空比。nvidia-smi 只给百分比、没有 RPM，
    //      所以只写 GPU x%（空闲停转时就是 0%）。位置在容量读数下方到画心
    //      下缘之间的空行，字号比储物小字还小一档。
    {
        let fs = (6.2_f32 * 6.0 * 1.25).round();
        let f_l = fmt_of(fs, &label_face, false)?;
        let f_v = fmt_of(fs, &num_face, false)?;
        let lab = "风扇";
        let val = num_txt(9, sn.gpu_fan.round() as i64,
                          || format!("GPU {:.0}%", sn.gpu_fan.clamp(0.0, 100.0)));
        let gap = u(1.6);
        let wl = mw(lab, &f_l);
        let wv = mw(&val, &f_v);
        let fx = ((CW - (wl + gap + wv)) * 0.5).round() + lo[layout::FOOTNOTE].dx;
        let fy = CH - 44.0 - fs - 18.0 + lo[layout::FOOTNOTE].dy;
        txt(lab, fx, fy, &f_l, (muted.0, muted.1, muted.2, 255), 1.0, (8, 12, 12, 255));
        txt(&val, fx + wl + gap, fy, &f_v, (182, 214, 228, 255), 1.0, (8, 12, 12, 255));
    }

    // 10) 传音玉简：右上角一枚青玉简牍，左侧 ↓↑ 两行读数
    //     几何全部取自真机实测：fh=258、x0=1191、y0=134、x1=1270
    {
        let fh = u(43.0);
        let x1 = CW - 44.0 - u(21.0) + lo[layout::SLIP].dx;
        let x0 = x1 - s.slip.w;
        // 原稿 y0 += round(sin(ts*1.15) * u(0.8))：玉简随呼吸轻浮。
        // 取整在这里同样会把"浮"变成一格一格地跳，改成连续值。
        let y0 = 44.0 + u(15.0) + (t * 1.15).sin() * u(0.8) + lo[layout::SLIP].dy;
        let y1 = y0 + fh;
        db(&s.slip.bmp, x0, y0, x1, y1);
        // 右缘窄光：流量越大越亮（对数刻度），0 流量也留一点"在呼吸"的痕迹
        let tot = sn.net_down.max(0.0) + sn.net_up.max(0.0);
        let k = if tot <= 0.0 { 0.0f32 } else { (1.0f32 + tot).log10() / 3.0 };
        let a_edge = (8.0 + 44.0 * k.min(1.0)) / 255.0;
        g.br_text.SetColor(&pc(224.0 / 255.0, 200.0 / 255.0, 138.0 / 255.0, a_edge));
        dc.FillRectangle(&D2D_RECT_F { left: x1, top: y0 + u(5.0),
                                       right: x1 + 1.0, bottom: y1 - u(4.0) },
                         &g.br_text.cast::<ID2D1Brush>()?);
        // 标题：玉简正上方一行小字
        let f_lab2 = fmt_of((7.0_f32 * 6.0 * 1.25).round(), &label_face, false)?;
        let lab = "传音玉简";
        let lw = mw(lab, &f_lab2);
        // 原稿 y = y0 - u(8.2)；DirectWrite 的行盒比 PIL 的上缘低约 9px，再抬回去，
        // 否则标题会压到玉简顶上（就是用户看到的"标题叠在玉简上"）
        txt(lab, x1 - lw, y0 - u(8.2) - 9.0, &f_lab2, (162, 191, 176, 255), 0.0, (0, 0, 0, 0));
        // 两行读数：箭头单独成一列，数字左缘对齐
        let s_r = (7.6_f32 * 6.0 * 1.25).round() as i32;
        let s_a = ((s_r as f32) * 0.86).round() as i32;
        let f_r = fmt_of(s_r as f32, &num_face, false)?;
        let f_a = fmt_of(s_a as f32, &num_face, false)?;
        let rate = |v: f32| -> String {
            if v < 0.0 { "--".to_string() }
            else if v < 1024.0 { format!("{:.0}K", v) }
            else { format!("{:.1}M", v / 1024.0) }
        };
        let (t1, t2) = (rate(sn.net_down), rate(sn.net_up));
        let wx = mw(&t1, &f_r).max(mw(&t2, &f_r));
        let aw = mw("↓", &f_a).max(mw("↑", &f_a));
        let nx = x0 - u(3.2) - wx;
        let ax = nx - aw - u(2.4);
        let shp = u(0.5).max(1.0);
        for (i, (sym, val, txx, col)) in [("↓", sn.net_down, &t1, (150u8, 204u8, 190u8)),
                                          ("↑", sn.net_up, &t2, (206u8, 172u8, 104u8))]
            .into_iter().enumerate()
        {
            let ty = y0 + (fh * 0.5).round() - u(9.6) + i as f32 * u(10.4);
            for (ox, oy) in [(1.0, 1.0), (-1.0, 1.0), (1.0, -1.0), (-1.0, -1.0)] {
                txt(sym, ax + ox * shp, ty + oy * shp, &f_a, (11, 18, 16, 255), 0.0, (0, 0, 0, 0));
                txt(txx, nx + ox * shp, ty + oy * shp, &f_r, (11, 18, 16, 255), 0.0, (0, 0, 0, 0));
            }
            txt(sym, ax, ty + (((7.6_f32 * 6.0 * 1.25).round()
                                - (7.6_f32 * 6.0 * 1.25).round() * 0.86) * 0.12).round(),
                &f_a, (col.0, col.1, col.2, 255), 0.0, (0, 0, 0, 0));
            let _ = val;
            txt(txx, nx, ty, &f_r, (col.0, col.1, col.2, 255), 0.0, (0, 0, 0, 0));
        }
    }

    if scaled {
        dc.SetTransform(&windows_numerics::Matrix3x2::identity());
    }
    // 时辰色温：整帧盖一层极淡的冷暖，跟着钟点缓慢变化（一个 FillRect 的成本）。
    // 强度封顶 12%，skin 里可以用 "tint" 调倍率；XJ_NO_TINT=1 可整体关掉，
    // 方便做逐像素对照。
    if env_on("XJ_NO_TINT").is_none() {
        let (tc, k0) = tint_of_hour(hour_f(&clk));
        let k = (k0 * sk.num("tint", 1.0)).clamp(0.0, 0.12);
        if k > 0.001 {
            g.br_accent.SetColor(&pc(tc.0 as f32 / 255.0, tc.1 as f32 / 255.0,
                                     tc.2 as f32 / 255.0, k));
            let full = D2D_RECT_F { left: 0.0, top: 0.0, right: g.w, bottom: g.h };
            dc.FillRectangle(&full, &g.br_accent.cast::<ID2D1Brush>()?);
        }
    }
    dc.EndDraw(None, None)?;
    Ok(())
}

/// 建"尺寸无关"的那一堆素材。设备生命周期内只建一次：
/// 首帧一次、显卡重置/目标丢失后一次，滚轮改尺寸时一次都不建。
unsafe fn build_assets(g: &Gfx) -> Result<Assets> {
    // 素材根目录不再写死：见 paths::asset_root 的查找顺序
    let root = paths::asset_root();
    let base = root.to_string_lossy().to_string();
    let gen_dir = paths::gen_dir(&root);
    // 皮肤：唯一真源是 skins.py，导出成 JSON 给渲染端读（读不到就用同值默认）
    let sk = skin::Skin::load(paths::skin_json(&root, "guanweijing").as_deref(), "guanweijing");
    let sk = std::sync::Arc::new(sk);
    // 剑阵单柄：ssize = 23u，按占用四档收缩，五档各预缩一份。
    // 位图按 2 倍存：原稿是"先缩到目标高度、再旋转"，Direct2D 旋转 1 倍图
    // 等于二次重采样，剑身会被糊厚一层（绿像素多出两成、电丝连成片）。
    // 存 2 倍再让 GPU 在旋转里降采样，边缘和缝隙才对得上。
    // 解码只做一次，16 档共用同一份像素（原来每档 image::open 一遍，启动多花 0.5s+）
    let sword_px = image::open(format!("{}\\sword_cut.png", gen_dir))
        .map_err(img_err)?
        .to_rgba8();
    let sword: Vec<Sprite> = (0..16).map(|i| {
        let shrink = 1.0 - 0.26 * (i as f32 / 15.0);
        sprite_h_from(&g.dc, &sword_px, (23.0 * 6.0 * shrink * 2.0).round() as u32)
    }).collect::<Result<Vec<_>>>()?;
    // 炉火五档：高度 16/24/33/42/52 画心单位
    let names = ["flame_s", "flame_m", "flame_m2", "flame_b", "flame_x"];
    let flame_h = [16.0_f32, 24.0, 33.0, 42.0, 52.0];
    let mut flame: Vec<Sprite> = Vec::new();
    for (i, nm) in names.iter().enumerate() {
        flame.push(load_flame_h(&g.dc,
                                &format!("{}\\{}\\{}.png", base, "_dreamina\\flame", nm),
                                (flame_h[i] * 6.0).round() as u32)?);
    }
    // 元婴立绘：同一份像素既用来做本体，也用来做贴身金边
    let baby_px = {
        let im = image::open(format!("{}\\baby_cut.png", gen_dir)).map_err(img_err)?;
        let hh = u(36.0) as u32;
        let ww = ((hh as f32) * im.width() as f32 / im.height() as f32).round() as u32;
        image::imageops::resize(&im.to_rgba8(), ww, hh, image::imageops::FilterType::Lanczos3)
    };
    let wood_px = {
        let im = image::open(format!("{}\\wood_baby_cut.png", gen_dir)).map_err(img_err)?;
        let hh = u(36.0) as u32;
        let ww = ((hh as f32) * im.width() as f32 / im.height() as f32).round() as u32;
        image::imageops::resize(&im.to_rgba8(), ww, hh, image::imageops::FilterType::Lanczos3)
    };
    // 器物本体 + 16 档装量：素材只解码/缩放一次，装量按档烘
    let bottle_h = u(37.0) as u32;
    let pouch_h = u(35.0) as u32;
    let bottle_px = load_px_h(&format!("{}\\bottle_cut.png", gen_dir), bottle_h)?;
    let pouch_px = load_px_h(&format!("{}\\pouch_cut.png", gen_dir), pouch_h)?;
    let mut bottle_v = Vec::with_capacity(17);
    let mut pouch_v = Vec::with_capacity(17);
    for i in 0..=16u32 {
        let p = i as f32 / 16.0;
        bottle_v.push(sprite_from(&g.dc, vessel_stage(&bottle_px, p, "liquid", (96, 232, 148)))?);
        pouch_v.push(sprite_from(&g.dc, vessel_stage(&pouch_px, p, "glow", (255, 186, 88)))?);
    }
    // 玄冰鼎：按鼎口拆成「焰层 + 鼎身」两层，焰层按冰焰盛衰出 5 档；
    // 柔光沿焰层形状扩散，鼎身保持原图清晰度（不参与摇曳/调暗）
    let xu_h = (u(40.0) * 2.05).round() as u32;
    let xd_px = load_px_h(&format!("{}\\xuding_open_cut.png", gen_dir), xu_h)?;
    let (xd_flame_px, xd_body_px) = xuding_split(&xd_px);
    let xd_body = sprite_from(&g.dc, xd_body_px)?;
    let mut xd_stage: Vec<image::RgbaImage> = Vec::with_capacity(5);
    let mut xd_halo: Vec<Sprite> = Vec::with_capacity(5);
    for i in 0..5u32 {
        let lvl = i as f32 / 4.0;
        let hot = ((lvl - 0.5) * 2.0).max(0.0);
        xd_stage.push(xuding_stage(&xd_flame_px, lvl, hot));
        xd_halo.push(sprite_from(&g.dc, xuding_halo(&xd_flame_px, lvl, hot))?);
    }
    // 元婴两层轮廓光：用 *_sil 剪影做两次 MaxFilter 膨胀再相减
    let baby_sil = load_px_h(&format!("{}\\baby_cut_sil.png", gen_dir), u(36.0) as u32)?;
    let wood_sil = load_px_h(&format!("{}\\wood_baby_cut_sil.png", gen_dir), u(36.0) as u32)?;
    let (rim_baby_px, out_baby_px) = glow_rim_outer(&baby_sil, (250, 214, 118), 1.0);
    let (rim_wood_px, out_wood_px) = glow_rim_outer(&wood_sil, (250, 214, 118), 1.0);
    Ok(Assets {
        sword,
        flame,
        baby: sprite_from(&g.dc, baby_px.clone())?,
        wood: sprite_from(&g.dc, wood_px.clone())?,
        furnace: load_sprite_h(&g.dc, &format!("{}\\furnace_lid_cut.png", gen_dir), u(42.0) as u32)?,
        xuding: sprite_from(&g.dc, xd_px)?,
        xd_body,
        bottle_v,
        pouch_v,
        slip: load_sprite_h(&g.dc, &format!("{}\\jade_slip_cut.png", gen_dir), u(43.0) as u32)?,
        xd_stage,
        xd_halo,
        out_baby: sprite_from(&g.dc, out_baby_px)?,
        rim_baby: sprite_from(&g.dc, rim_baby_px)?,
        out_wood: sprite_from(&g.dc, out_wood_px)?,
        rim_wood: sprite_from(&g.dc, rim_wood_px)?,
        lit_baby: sprite_from(&g.dc, lit_px(&baby_px, 1.30, 1.20))?,
        lit_wood: sprite_from(&g.dc, lit_px(&wood_px, 1.30, 1.20))?,
        skin: sk.clone(),
    })
}

/// 画心贴画：唯一跟窗口尺寸有关的素材。
/// 画心内缩 m=44，两边一共 88。必须 saturating_sub：面板态最小高度 80 时
/// 窗口宽度只有 45，`45 - 88` 在 u32 上会 debug panic / release 回绕成
/// 42 亿，然后按天文数字去分配位图。
unsafe fn build_bg(g: &Gfx, w: u32, h: u32) -> Result<Sprite> {
    let path = format!("{}\\guanweijing_bg.png", paths::asset_root().to_string_lossy());
    load_cover(&g.dc, &path, w.saturating_sub(88).max(1), h.saturating_sub(88).max(1))
}

/// 组装一份可画的场景：素材按需复用，背景按当前尺寸重烘。
/// `reuse` 为 None = 设备刚起来 / 刚丢过，素材必须重建。
unsafe fn build_scene(g: &Gfx, reuse: Option<&std::sync::Arc<Assets>>, w: u32, h: u32)
                      -> Result<Scene> {
    let a = match reuse {
        Some(a) => a.clone(),
        None => std::sync::Arc::new(build_assets(g)?),
    };
    let bg = build_bg(g, w, h)?;
    Ok(Scene { a, bg })
}

/// 按高度缩放并取回像素（装量合成需要原始像素）
fn load_px_h(path: &str, h: u32) -> Result<image::RgbaImage> {
    let im = image::open(path).map_err(img_err)?.to_rgba8();
    let ratio = im.width() as f32 / im.height() as f32;
    let w = ((h as f32) * ratio).round().max(1.0) as u32;
    Ok(image::imageops::resize(&im, w, h, image::imageops::FilterType::Lanczos3))
}

// ============ 剑阵 / 炉火：从 hud.py 的 _fr_swords_ring / _fr_flame 搬过来 ============

// ============ 元婴的光：暗盘 / 金身背光 / 金光四射 ============

/// 椭圆径向渐变的一层：中心 (cx,cy)、半径 (rx,ry)，颜色 c0 → c1（α 由调用方给），
/// 用 4 段近似 Python 的幂曲线衰减。
// 参数是"一个椭圆的完整描述"，拆 struct 只会让调用处多写一层构造；
// 与 Python 原稿 radial_layer(dc, cx, cy, rx, ry, rgb, a_top, power) 一一对应。
#[allow(clippy::too_many_arguments)]
unsafe fn radial_layer(g: &Gfx, cx: f32, cy: f32,
                       rx: f32, ry: f32, rgb: (u8, u8, u8), a_top: f32, power: f32) -> Result<()> {
    let c = windows_numerics::Vector2 { x: cx, y: cy };
    let br = g.radial(rx, ry, rgb, a_top, power, c)?;
    let ell = D2D1_ELLIPSE { point: c, radiusX: rx, radiusY: ry };
    g.dc.FillEllipse(&ell, &br.cast::<ID2D1Brush>()?);
    Ok(())
}

/// 金光四射：t=0 时 12 道光，按脉冲各自长度/亮度不同，向外衰减
unsafe fn draw_rays(dc: &ID2D1DeviceContext, g: &Gfx, cx: f32, cy: f32, height: f32, t: f32) {
    // 原稿：base = t*0.9（整体缓转）、pulse = 0.5+0.5*sin(t*2.4 + i*1.13)
    let base = t * 0.9;
    let r0 = height * 0.34;
    let r1max = height * 0.95;
    let n = 12;
    for i in 0..n {
        let pulse = 0.5_f32 + 0.5 * (t * 2.4 + (i as f32) * 1.13).sin();
        let ln = r1max * ((if i % 2 == 0 { 0.85_f32 } else { 0.55 }) * (0.55 + 0.45 * pulse));
        let alpha = 90.0 + 145.0 * pulse;
        let ang = base + i as f32 * std::f32::consts::PI * 2.0 / n as f32;
        let (ca, sa) = (ang.cos(), 0.9 * ang.sin());
        // 照 Python 的做法一段段点出来：沿线半径走、亮度线性衰减
        let steps = (ln as i32).max(6);   // 1px 一步，点连成线
        for k in 0..steps {
            let q = k as f32 / steps as f32;
            let rr = r0 + ln * q;
            let a = alpha * (1.0 - 0.6 * q);
            g.br_text.SetColor(&pc(1.0, 232.0 / 255.0, 150.0 / 255.0, a / 255.0));
            let x = cx + (rr * ca).round();
            let y = cy + (rr * sa).round();
            dc.FillRectangle(&D2D_RECT_F { left: x, top: y, right: x + 1.0, bottom: y + 1.0 },
                             &g.br_text.cast::<ID2D1Brush>().unwrap());
        }
    }
}

unsafe fn draw_sword_ring(g: &Gfx, s: &Scene, ccx: f32, cy: f32, p: f32, spin_deg: f32) {
    let dc = &g.dc;
    // 剑身是细长高对比物，降采样插值选不好就会在亮边外侧带出一圈"回声"——
    // 那一圈淡边跟着剑转，看上去就是"重影"。CUBIC 是带振铃的重采样核，
    // 亮线外侧会过冲出暗/亮边；LINEAR 只有双线性，没有振铃。默认用 LINEAR，
    // 需要对照时 XJ_INTERP=1 切回 CUBIC。
    let interp = if env_on("XJ_INTERP").is_some() {
        D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC
    } else {
        D2D1_INTERPOLATION_MODE_LINEAR
    };
    // 界面上这份画布是等比缩放过的（设计 1440×2560 → 实际屏高），
    // 剑身旋转要在这层变换"里面"做：先绕枢轴转（设计坐标），再叠画布缩放。
    // 直接把自己设成纯旋转会把画布缩放顶掉，结果整帧后半截跑到窗口外。
    let mut base = windows_numerics::Matrix3x2::identity();
    dc.GetTransform(&mut base);
    let big_r = u(34.0);
    let ey = 0.9_f32;
    // 相位：和 v1.1 一样量化到**整度**。这不是"护缓存"，是为了治抖：
    // 剑身是细长高对比素材，外面还带一层半透明淡雾。相位每帧连续变一点点，
    // GPU 每帧都得用一个新子像素位置去重采样它，亮边在相邻像素之间来回跳
    // ——画面上就是"抖"；那层淡雾跟着一起跳，就成了剑边上的一圈虚影
    // （用户说的"重影"）。整度相位 + 整像素落点之后，几帧之内像素完全不动，
    // 走起来是一格一格地走，和原稿的手感一致。
    let spin = spin_deg.round().to_radians();
    let kx = g.w / CW;
    let ky = g.h / CH;
    let px_snap = |v: f32, k: f32| (v * k).round() / k;
    let steps = (big_r * 6.0).max(72.0) as i32;

    // 剑轨点线：每 3 点取 1，色 (84,128,104) α 116
    g.br_text.SetColor(&pc(84.0 / 255.0, 128.0 / 255.0, 104.0 / 255.0, 116.0 / 255.0));
    let dot = g.br_text.cast::<ID2D1Brush>().unwrap();
    for k in 0..steps {
        if k % 3 != 0 {
            continue;
        }
        let ang = k as f32 * std::f32::consts::PI * 2.0 / steps as f32 + spin;
        // 点线是 1px 的暗点，按原稿落在整像素上（保持 v1.1 的清脆轨线）。
        let x = px_snap(ccx + big_r * ang.cos(), kx);
        let y = px_snap(cy + big_r * ey * ang.sin(), ky);
        dc.FillRectangle(&D2D_RECT_F { left: x, top: y, right: x + 1.0, bottom: y + 1.0 }, &dot);
    }

    // 出阵剑数：两级，专治"剑一闪一闪"和"涨得太慢"两件互相打架的事
    //  ① 占用这里只留一道不对称的短 EMA：**涨给 0.25/帧（≈0.35s 到 95%）**，
    //     落给 0.06/帧（≈1 秒多慢慢收）。原来 0.07 是双向的，GPU 冲上去也要
    //     抖七八帧才跟上，看着就是"剑长得很费劲"。
    //  ② 亮着的柄数 c 按"涨 0.5 柄/帧、落 0.18 柄/帧"缓动，真换档时只能看到
    //     一柄剑快速浮出/隐去，不会"啪"地多一柄；死区 0.35 柄挡住 ±1 格来回翻。
    let p_raw = p.clamp(0.0, 1.0);
    let (p_in, c) = RING.with(|rs| {
        let mut st = rs.borrow_mut();
        if !st.init {
            st.init = true;
            st.p = p_raw;
            st.target = (p_raw * 33.0 + 1e-6).round();
            st.c = st.target;
        }
        // 噪声带：新读数跟脚下这个值差不到 3% 就当作采样噪声，原地不动。
        // nvidia-smi 一份读数本来就在 ±3% 上下泛，之前"立刻跟"会把这点噪声
        // 全搬进剑数里——剑一会儿多一柄、一会儿少一柄，看着就是"抖 + 半透明
        // 的那柄像重影"。真涨真跌（>3%）还是立刻跟。
        let prev_p = st.p;
        let p_in = if (p_raw - prev_p).abs() > 0.03 { p_raw } else { prev_p };
        let ps = if p_in > prev_p {
            prev_p + (p_in - prev_p) * 0.25
        } else {
            prev_p + (p_in - prev_p) * 0.06
        };
        st.p = ps;
        let nf = ps * 33.0;
        if (nf - st.target).abs() > 0.35 {
            st.target = (nf + 1e-6).round();
        }
        let dd = st.target - st.c;
        st.c += if dd > 0.0 { dd.min(0.5) } else { dd.max(-0.18) };
        (p_in, st.c)
    });

    // 单柄收缩：原稿是"占用按 1/4 档量化"（四档预烘图）。这里保留 1/4 档的
    // 量化——关键是**用 p_in（每份采样才变一次、带 3% 噪声带）去取档**，
    // 不是用逐帧推进的 EMA：以前拿连续值取档，同一档里 ps 晃来晃去会跨档，
    // 一跨档整圈剑就换一张差 7% 的图，看着就是"顿一下"。现在一份采样最多
    // 换一次档。预烘图从 5 张加到 16 张（每张按 2 倍显示尺寸烘，贴回去
    // 永远是精确 0.5 降采样），第一档到最后一档之间的尺寸差摊成 1.7% 一档，
    // 就算换档也看不出来。
    let q = ((p_in * 4.0).round() / 4.0).clamp(0.0, 1.0);
    let idx = ((q * 15.0).round().min(15.0)) as usize;
    let spr = &s.sword[idx.min(s.sword.len() - 1)];
    let shrink = 1.0 - 0.26 * q;
    let h_disp = (23.0 * 6.0 * shrink).max(6.0);
    let w_disp = h_disp * (spr.w / spr.h);

    for i in 0..33 {
        let a = (c - i as f32).clamp(0.0, 1.0);
        if a <= 0.02 {
            break;
        }
        let ang = -std::f32::consts::PI / 2.0
            + i as f32 * std::f32::consts::PI * 2.0 / 33.0 + spin;
        let (ca, sa) = (ang.cos(), ang.sin());
        // 落点按整像素（设备像素，画布有缩放时先换到设备口径再取整）
        let nx = px_snap(ccx + big_r * ca, kx);
        let ny = px_snap(cy + big_r * ey * sa, ky);
        // 素材本身剑尖朝上（-90°），要转到"剑尖沿半径朝外"。
        // 原稿是 PIL 的 rotate(delta, expand)：PIL 正角逆时针，而 Direct2D
        // 正角顺时针（y 向下坐标系），所以这里必须喂 -delta，否则剑会朝反方向倒。
        let phi = (sa * ey).atan2(ca).to_degrees();
        let delta = -90.0 - phi;
        let (cosd, sind) = ((-delta).to_radians().cos(), (-delta).to_radians().sin());
        // 绕 (nx, ny) 旋转：直接拼矩阵（行向量口径 x' = x*m11 + y*m21 + m31）
        let m = windows_numerics::Matrix3x2 {
            m11: cosd,
            m12: sind,
            m21: -sind,
            m22: cosd,
            m31: nx - cosd * nx + sind * ny,
            m32: ny - sind * nx - cosd * ny,
        };
        dc.SetTransform(&(m * base));
        dc.DrawBitmap(&spr.bmp,
            Some(&D2D_RECT_F { left: nx - w_disp * 0.5, top: ny - h_disp * 0.5,
                               right: nx + w_disp * 0.5, bottom: ny + h_disp * 0.5 } as *const _),
            a, interp, None, None);
        dc.SetTransform(&base);
    }
}

/// 炉火：五档素材按 CPU 温度取档，三簇叠在炉底，先画火、炉体后压。
/// 一段与原稿**逐值一致**的随机：CPU 的虫云、炉火相位都是 Python 的
/// random.Random(seed) 流，仅"形态相似"会让整片金云错位、逐像素对照
/// 永远压不下来。所以这里实现 MT19937 + CPython 的 seeding/取数口径
/// （init_by_array、genrand_res53、polar gauss），同 seed 出同一串。
struct Rng {
    mt: [u32; 624],
    idx: usize,
    spare: Option<f64>,
}

impl Rng {
    fn init_genrand(&mut self, s: u32) {
        self.mt[0] = s;
        for i in 1..624 {
            self.mt[i] = 1812433253u32
                .wrapping_mul(self.mt[i - 1] ^ (self.mt[i - 1] >> 30))
                .wrapping_add(i as u32);
        }
        self.idx = 624;
    }

    fn init_by_array(&mut self, key: &[u32]) {
        self.init_genrand(19650218);
        let (mut i, mut j) = (1usize, 0usize);
        let mut k = 624usize.max(key.len());
        while k > 0 {
            let v = self.mt[i] ^ ((self.mt[i - 1] ^ (self.mt[i - 1] >> 30)).wrapping_mul(1664525));
            self.mt[i] = v.wrapping_add(key[j]).wrapping_add(j as u32);
            i += 1;
            j += 1;
            if i >= 624 { self.mt[0] = self.mt[623]; i = 1; }
            if j >= key.len() { j = 0; }
            k -= 1;
        }
        k = 623;
        while k > 0 {
            // 必须 wrapping_mul：CPython 这里是大整数乘完再隐式取低 32 位，
            // 直接用 `*` 相当于"溢出即 panic"——debug 构建下出图直接崩在离屏渲染里
            // （release 因为 overflow-checks 关掉才一直是回绕，所以只有 debug 露出来）。
            let v = self.mt[i]
                ^ ((self.mt[i - 1] ^ (self.mt[i - 1] >> 30)).wrapping_mul(1566083941));
            self.mt[i] = v.wrapping_sub(i as u32);
            i += 1;
            if i >= 624 { self.mt[0] = self.mt[623]; i = 1; }
            k -= 1;
        }
        self.mt[0] = 0x8000_0000;
        self.idx = 624;
    }

    /// CPython random.seed(int)：绝对值拆成 32 位小端字后走 init_by_array
    fn seeded(seed: u64) -> Self {
        let mut r = Rng { mt: [0; 624], idx: 624, spare: None };
        let n = if seed == 0 { 0u64 } else { seed };
        let mut key: Vec<u32> = Vec::new();
        if n == 0 {
            key.push(0);
        } else {
            let mut v = n;
            while v > 0 {
                key.push((v & 0xFFFF_FFFF) as u32);
                v >>= 32;
            }
        }
        r.init_by_array(&key);
        r
    }

    fn gen_u32(&mut self) -> u32 {
        if self.idx >= 624 {
            for i in 0..624 {
                let y = (self.mt[i] & 0x8000_0000) | (self.mt[(i + 1) % 624] & 0x7FFF_FFFF);
                let mut v = self.mt[(i + 397) % 624] ^ (y >> 1);
                if y & 1 != 0 { v ^= 0x9908_B0DF; }
                self.mt[i] = v;
            }
            self.idx = 0;
        }
        let mut y = self.mt[self.idx];
        self.idx += 1;
        y ^= y >> 11;
        y ^= (y << 7) & 0x9D2C_5680;
        y ^= (y << 15) & 0xEFC6_0000;
        y ^= y >> 18;
        y
    }

    fn random(&mut self) -> f64 {
        let a = (self.gen_u32() >> 5) as f64;
        let b = (self.gen_u32() >> 6) as f64;
        (a * 67108864.0 + b) / 9007199254740992.0
    }

    fn uniform(&mut self, lo: f64, hi: f64) -> f64 { lo + (hi - lo) * self.random() }

    fn gauss(&mut self, mu: f64, sigma: f64) -> f64 {
        if let Some(z) = self.spare.take() { return mu + z * sigma; }
        let x2pi = self.random() * 2.0 * std::f64::consts::PI;
        let g2rad = (-2.0 * (1.0 - self.random()).ln()).sqrt();
        let z = x2pi.cos() * g2rad;
        self.spare = Some(x2pi.sin() * g2rad);
        mu + z * sigma
    }
}

/// 柔光标缓存的键：(宽, 高, 半径, 红, 绿, 蓝, 明暗档) —— 同一组参数只烘焙一次
type SoftKey = (i32, i32, i32, u8, u8, u8, i32);

// 一块椭圆柔光：α = alpha0 * (1 - q)^power，q 为归一化椭圆半径。
//
// 不能用 D2D 的径向渐变笔画：实测它的有效半径与 radiusX/radiusY 对不上
// （300px 的椭圆衰减到 70px 就归零，还会把颜色再乘一遍 alpha）。
// 原稿本来就是"整块算完一次贴上去"，这里照办——逐像素烘焙成一张预乘
// RGBA 小图再 DrawBitmap，尺寸/明暗按 1/8 量化做缓存。
//
// 缓存放在模块级：一是容量有上限（长时间运行 / 换分辨率不会无限涨），
// 二是设备丢失 / 场景重建时能一次 clear 掉（里面的位图绑着旧设备）。
thread_local! {
    static SOFT_CACHE: std::cell::RefCell<
        std::collections::HashMap<SoftKey, Sprite>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
    /// 玄冰鼎火焰帧：只留最近一帧，档位或时间桶变了就重算
    static XD_WAVE: std::cell::RefCell<Option<(usize, i64, Sprite)>> =
        const { std::cell::RefCell::new(None) };
}

fn soft_cache_clear() {
    SOFT_CACHE.with(|c| c.borrow_mut().clear());
}

fn xd_wave_clear() {
    XD_WAVE.with(|c| *c.borrow_mut() = None);
}

const SOFT_CACHE_MAX: usize = 192;

// 同上：几何 + 颜色 + 衰减三组参数并列传入，与原稿 soft_ellipse 同形。
#[allow(clippy::too_many_arguments)]
unsafe fn soft_ellipse(g: &Gfx, cx: f32, cy: f32, rx: f32, ry: f32,
                       rgb: (u8, u8, u8), alpha0: f32, power: f32) -> Result<()> {
    let rx = rx.round().max(1.0);
    let ry = ry.round().max(1.0);
    let key = (rx as i32, ry as i32, (power * 10.0).round() as i32,
               rgb.0, rgb.1, rgb.2, (alpha0 / 4.0).round() as i32);
    let sp_opt = SOFT_CACHE.with(|c| {
        let mut m = c.borrow_mut();
        match m.get(&key) {
            Some(s) => Some(Sprite { bmp: s.bmp.clone(), w: s.w, h: s.h }),
            None => {
                let (w, h) = ((2.0 * rx) as u32 + 1, (2.0 * ry) as u32 + 1);
                let mut im = image::RgbaImage::new(w, h);
                for y in 0..h {
                    for x in 0..w {
                        let dx = (x as f32 - rx) / rx;
                        let dy = (y as f32 - ry) / ry;
                        let d2 = dx * dx + dy * dy;
                        let a = if d2 >= 1.0 { 0.0 }
                                else { alpha0 * (1.0 - d2.sqrt()).powf(power) };
                        if a > 2.0 {
                            im.put_pixel(x, y, image::Rgba([rgb.0, rgb.1, rgb.2,
                                                            a.min(255.0) as u8]));
                        }
                    }
                }
                match sprite_from(&g.dc, im) {
                    Ok(s) => {
                        if m.len() >= SOFT_CACHE_MAX {
                            m.clear();
                        }
                        let cp = Sprite { bmp: s.bmp.clone(), w: s.w, h: s.h };
                        m.insert(key, s);
                        Some(cp)
                    }
                    Err(e) => { eprintln!("[soft] sprite err {:?}", e); None }
                }
            }
        }
    });
    if let Some(sp) = sp_opt {
        g.dc.DrawBitmap(&sp.bmp,
            Some(&D2D_RECT_F { left: cx - rx, top: cy - ry,
                               right: cx + rx + 1.0, bottom: cy + ry + 1.0 } as *const _),
            1.0, D2D1_INTERPOLATION_MODE_LINEAR, None, None);
    }
    Ok(())
}

/// 玄冰鼎火焰：按 1/12 秒量化缓存。
/// 原稿是每帧 CPU 逐像素跑两趟 xuding_wave（一张 2 倍尺寸的图），30fps 下
/// 光这一项就是几十万像素运算；这里同一 (档位, 时间桶) 只算一次，
/// 火焰本身是缓慢起伏，12Hz 的刷新肉眼分辨不出来。
unsafe fn xd_wave_sprite(g: &Gfx, stage: &image::RgbaImage, lvl: usize,
                         t: f32, fire: f32) -> Option<Sprite> {
    const BUCKET_S: f32 = 1.0 / 12.0;
    let bucket = (t / BUCKET_S).floor() as i64;
    let hit = XD_WAVE.with(|c| {
        let m = c.borrow();
        match m.as_ref() {
            Some((l, b, s)) if *l == lvl && *b == bucket => {
                Some(Sprite { bmp: s.bmp.clone(), w: s.w, h: s.h })
            }
            _ => None,
        }
    });
    if let Some(s) = hit {
        return Some(s);
    }
    let im = xuding_wave(stage, t, fire, 6.0);
    let s = sprite_from(&g.dc, im).ok()?;
    let cp = Sprite { bmp: s.bmp.clone(), w: s.w, h: s.h };
    XD_WAVE.with(|c| *c.borrow_mut() = Some((lvl, bucket, cp)));
    Some(s)
}

/// 金虫云：CPU 那路的"虫群绕元婴"。雾负责体量、短划负责肌理——
/// 原稿是靠几百颗 1~2px 金点沿流向拉成短划才像飞虫，圆点只像金粉。
/// 全部按原稿取值：int() 是截断、round() 是四舍六入五成双，随机用同 seed 的 MT 流。
unsafe fn draw_bugs_ring(g: &Gfx, s: &Scene, ccx: f32, cy: f32, p: f32, t_in: f32) {
    let dc = &g.dc;
    let r_big = u(28.0) as f64;
    let ey = 0.74_f64;
    // 原稿把时间量化到 20Hz（当年 PIL 双趟合成需要同一时刻）。现在是单趟矢量
    // 绘制，量化反而让 30fps 里隔帧重样——虫云看着"抖"。直接用连续时间。
    let t = t_in as f64;
    let ccx = ccx as f64;
    let cy = cy as f64;
    let p = p as f64;
    let _ = s;

    // ── 云团：3~6 团，团的大小/权重差得开，团间留白
    let ncl = 3.0 + crate::py_round(p * 3.0);
    let ncl = ncl as i32;
    let mut rg = Rng::seeded(71);
    let mut groups: Vec<(f64, f64, f64, f64, f64)> = Vec::new();
    let mut wsum = 0.0_f64;
    for gi in 0..ncl {
        let mut ga = (gi as f64 + rg.uniform(-0.40, 0.40)) * std::f64::consts::PI * 2.0
            / ncl as f64;
        ga += t * 0.10;
        let mut gr = r_big * (0.42 + 0.95 * rg.random());
        gr *= 1.0 + 0.03 * (t * 1.3 + gi as f64).sin();
        let gt = r_big * (0.30 + 0.36 * rg.random()) * (0.88 + 0.32 * p);
        let gn = gt * (0.40 + 0.22 * rg.random());
        let gw = 0.30 + 1.70 * rg.random().powi(2);
        groups.push((ga, gr, gt, gn, gw));
        wsum += gw;
    }

    // ── 云体：每团三堆云絮（主絮 + 两团碎絮），暗影压在下缘
    let mut rf = Rng::seeded(73);
    for (ga, gr, gt, gn, gw) in &groups {
        let k = 0.55 + 0.45 * (*gw / 1.5);
        let a_sh = ((34.0 + 52.0 * p) * k) as i32;
        let a_haze = ((96.0 + 92.0 * p) * k) as i32;
        let a_core = ((66.0 + 98.0 * p) * k) as i32;
        for j in 0..3 {
            let jt = rf.gauss(0.0, *gt * 0.55);
            let jn = rf.gauss(0.0, *gn * 0.55);
            let ja = *ga + jt / (10.0_f64).max(*gr);
            let jr = *gr + jn;
            let jx = ccx + jr * ja.cos();          // 不再截断到整像素：云絮要连续飘
            let jy = cy + jr * ey * ja.sin();
            let sc = [0.62_f64, 0.30, 0.16][j];
            let bw = (gt * 2.15 * sc) as i64 as f64;
            let bh = (gn * 2.10 * sc) as i64 as f64;
            let bw = bw.max(3.0);
            let bh = bh.max(2.0);
            if a_sh > 2 {
                let sh_rx = (bw * 1.1) as i64 as f64;
                let sh_ry = (bh * 1.1) as i64 as f64;
                let dy = ((bh as i64) / 3).max(1) as f64;
                let _ = soft_ellipse(g, jx as f32, (jy + dy) as f32, sh_rx as f32,
                                     sh_ry as f32, (26, 16, 4),
                                     a_sh.min(110) as f32, 1.9);
            }
            if a_haze > 2 {
                let _ = soft_ellipse(g, jx as f32, jy as f32, bw as f32, bh as f32,
                                     (246, 172, 58), a_haze.min(168) as f32, 2.1);
            }
            if a_core > 2 && j == 0 {
                let cx2 = ((bw * 0.55) as i64 as f64).max(2.0);
                let cy2 = ((bh * 0.55) as i64 as f64).max(2.0);
                let _ = soft_ellipse(g, jx as f32, jy as f32, cx2 as f32, cy2 as f32,
                                     (255, 226, 150), a_core.min(190) as f32, 1.5);
            }
        }
    }

    // ── 云里的碎虫：顺流向的短划；离团心越远越小越暗
    let mut rs = Rng::seeded(77);
    let pad = 8.0_f64;
    let x0 = ccx - (r_big * 1.75) as i64 as f64 - pad;
    let y0 = cy - (r_big * ey * 1.75) as i64 as f64 - pad;
    let cw = ((r_big * 3.5) as i64 as f64).max(8.0) + pad * 2.0;
    let ch = ((r_big * ey * 3.5) as i64 as f64).max(8.0) + pad * 2.0;
    let nsp = 1050.0 + crate::py_round(1250.0 * p);
    for (ga, gr, gt, gn, gw) in &groups {
        let ni = (4.0_f64).max(crate::py_round(nsp * gw / wsum)) as i32;
        let sgt = gt.max(6.0);
        let sgn = gn.max(4.0);
        let fw = (ga.cos() * ey).atan2(-ga.sin());
        for _j in 0..ni {
            let u0 = rs.uniform(-1.0, 1.0);
            let u = u0.abs().powf(0.7) * u0.signum();
            let toff = u * sgt * 1.5;
            let noff = rs.gauss(0.0, sgn * 0.45);
            let d = u.abs().max((noff.abs() / sgn * 0.9).min(1.3));
            if d > 1.35 { continue; }
            let ang = *ga + toff / (10.0_f64).max(*gr);
            let rad = *gr + noff;
            let pxs = ccx + (rad * ang.cos()) as i64 as f64 - x0;
            let pys = cy + (rad * ey * ang.sin()) as i64 as f64 - y0;
            if pxs < 6.0 || pys < 6.0 || pxs > cw - 7.0 || pys > ch - 7.0 { continue; }
            let f = 1.0 - 0.55 * d;
            let mut a = ((104.0 + 130.0 * f) * (0.85 + 0.15 * p)).min(238.0) as i32;
            let col = if rs.random() < 0.30 + 0.35 * f {
                let v = 246.0 - (60.0 * d) as i32 as f64;
                (v, (v * 0.82) as i32 as f64, (v * 0.44) as i32 as f64)
            } else {
                let v = 150.0 - (46.0 * d) as i32 as f64;
                a = (a as f64 * 0.72) as i32;
                (v, (v * 0.74) as i32 as f64, (v * 0.34) as i32 as f64)
            };
            let ff = fw + rs.uniform(-0.65, 0.65);
            let gx = x0 + pxs;
            let gy = y0 + pys;
            for (kk, wk) in [(0.0_f64, 1.0_f64), (1.0, 0.66), (2.0, 0.42)] {
                let yy = gy + crate::py_round(ff.sin() * (kk * 1.35));
                let xx = gx + crate::py_round(ff.cos() * (kk * 1.35));
                g.br_text.SetColor(&pc(col.0 as f32 / 255.0, col.1 as f32 / 255.0,
                                              col.2 as f32 / 255.0,
                                              (a as f64 * wk) as f32 / 255.0));
                dc.FillRectangle(&D2D_RECT_F { left: xx as f32, top: yy as f32,
                                                       right: xx as f32 + 1.0,
                                                       bottom: yy as f32 + 1.0 },
                                         &g.br_text.cast::<ID2D1Brush>().unwrap());
            }
        }
    }
}

/// 炉火：分前后两层。后层从炉脚后方窜出、被炉体挡住中段；前层是炉脚前的小火舌，
/// 压在炉脚/炉腹下缘上，让炉子像坐在火里，而不是贴在一张火焰背景板前。
unsafe fn draw_flame(g: &Gfx, s: &Scene, cx: f32, base: f32, p: f32, t: f32, front: bool) {
    let dc = &g.dc;
    let heights = [16.0_f32, 24.0, 33.0, 42.0, 52.0];
    let n = heights.len() as f32;
    let pos = (p * n).clamp(0.0, n - 1.001);
    let li = pos as usize;
    let spr = &s.flame[li.min(s.flame.len() - 1)];
    let gain = 1.0 + 0.07 * (t * 7.1).sin() + 0.04 * (t * 3.3).sin();
    if front {
        // 前层：小火舌只包住炉脚，不挡到炉腹中段的太极图
        let base_y = base + 2.0;
        let hbase = heights[li] * (0.34 + 0.10 * p);
        let spread = 7.6 * 6.0;
        let q = gain.clamp(0.55, 1.0) * 0.96;
        for (offs, hs, ph) in [(-spread, 0.95_f32, 0.4_f32),
                               (0.0, 0.70, 1.9),
                               (spread, 1.0, 3.2)] {
            let h = hbase * hs * (1.0 + 0.05 * (t * 2.3 + ph).sin());
            let hp = (h * 6.0).round();
            let ww = (spr.w * hp / spr.h).round();
            let sway = (t * 2.7 + ph).sin() * 1.8;
            let dx = cx + offs - ww * 0.5 + sway;
            let dy = base_y - hp + 1.0;
            dc.DrawBitmap(&spr.bmp,
                Some(&D2D_RECT_F { left: dx, top: dy, right: dx + ww, bottom: dy + hp } as *const _),
                q, D2D1_INTERPOLATION_MODE_LINEAR, None, None);
        }
        return;
    }
    // 后层：三簇错开相位/高度，根部落在同一地面高度，不再比炉脚低一截
    let breath = 1.0 + 0.035 * (t * 2.1).sin() + 0.018 * (t * 5.3).sin();
    let sway = (t * 2.4).sin() * 2.8;
    let bob = (t * 3.9).sin() * 1.1;
    let base_y = base + 4.0 + bob;
    let spread = (9.0 + 4.0 * p) * 6.0;
    let hbase = heights[li] * 0.78;
    let q = gain.clamp(0.55, 1.0) * 0.97;
    for (offs, hs, ph) in [(0.0_f32, 1.0_f32, 0.0_f32),
                           (-spread, 0.86 + 0.10 * p, 1.5),
                           (spread, 0.86 + 0.10 * p, 2.8)] {
        let h = hbase * hs * breath;
        let hp = (h * 6.0).round();
        let ww = (spr.w * hp / spr.h).round();
        let sway_i = sway + (t * 1.9 + ph).sin() * 1.4;
        let dx = cx + offs - ww * 0.5 + sway_i;
        let dy = base_y - hp;
        dc.DrawBitmap(&spr.bmp,
            Some(&D2D_RECT_F { left: dx, top: dy, right: dx + ww, bottom: dy + hp } as *const _),
            q, D2D1_INTERPOLATION_MODE_LINEAR, None, None);
    }
}

/// 炉火上升的火星：小圆点从炉脚附近浮起、左右微摆、到顶淡出
unsafe fn draw_embers(g: &Gfx, cx: f32, base: f32, fh: f32, p: f32, t: f32) {
    if p <= 0.08 {
        return;
    }
    let dc = &g.dc;
    let n = (5.0 + 8.0 * p).round() as usize;
    let rise = fh * (0.46 + 0.28 * p);
    for i in 0..n {
        let fi = i as f32;
        let speed = 0.24 + 0.10 * (i % 4) as f32 / 3.0 + 0.08 * p;
        let phase = (t * speed + fi * 0.371).fract();
        let bx = cx + ((fi * 0.618_034).fract() * 2.0 - 1.0) * fh * 0.34;
        let wob = (t * 2.4 + fi * 1.7).sin() * 4.0 * phase;
        let x = bx + wob;
        let y = base - 5.0 - phase * rise;
        let fade = (phase * 5.0).min(1.0) * (1.0 - phase).powf(1.15);
        let a = (fade * (0.50 + 0.40 * p) * 255.0).min(255.0) as u8;
        if a < 8 {
            continue;
        }
        let r = 1.5 + 1.3 * ((i % 3) as f32 / 2.0);
        let cg = (205.0 - 70.0 * phase) as u8;
        let cb = (104.0 - 68.0 * phase).max(20.0) as u8;
        g.br_text.SetColor(&pc(1.0, cg as f32 / 255.0, cb as f32 / 255.0, a as f32 / 255.0));
        dc.FillEllipse(
            &D2D1_ELLIPSE {
                point: windows_numerics::Vector2 { x, y },
                radiusX: r,
                radiusY: r,
            },
            &g.br_text.cast::<ID2D1Brush>().unwrap(),
        );
    }
}

/// 冰焰周围缓慢上升的冰屑/冷雾微粒：给冰焰一点"冷气在流动"的体积感
unsafe fn draw_ice_motes(g: &Gfx, cx: f32, mouth_y: f32, w: f32, lvl: f32, t: f32) {
    let dc = &g.dc;
    let n = 6 + (lvl * 5.0).round() as usize;
    for i in 0..n {
        let fi = i as f32;
        let speed = 0.16 + 0.05 * (i % 3) as f32;
        let phase = (t * speed + fi * 0.413).fract();
        let spread = w * (0.10 + 0.15 * ((i * 5 % 7) as f32 / 6.0));
        let bx = cx + ((fi * 0.618_034).fract() * 2.0 - 1.0) * spread;
        let sway = (t * 1.5 + fi * 2.1).sin() * (2.0 + 4.0 * phase);
        let x = bx + sway;
        let y = mouth_y - 3.0 - phase * w * (0.20 + 0.10 * lvl);
        let fade = (phase * 6.0).min(1.0) * (1.0 - phase).powf(1.1);
        let a = (fade * (0.34 + 0.26 * lvl) * 255.0).min(255.0) as u8;
        if a < 8 {
            continue;
        }
        let r = 1.0 + 0.9 * ((i % 3) as f32 / 2.0);
        g.br_text.SetColor(&pc(0.86, 0.97, 1.0, a as f32 / 255.0));
        dc.FillEllipse(
            &D2D1_ELLIPSE {
                point: windows_numerics::Vector2 { x, y },
                radiusX: r,
                radiusY: r,
            },
            &g.br_text.cast::<ID2D1Brush>().unwrap(),
        );
    }
}

/// Python 的 round()：四舍六入、.5 取偶（不是 Rust 的 .5 远离零）
fn py_round(v: f64) -> f64 {
    let f = v.floor();
    let d = v - f;
    if (d - 0.5).abs() < 1e-12 {
        if (f as i64) % 2 == 0 { f } else { f + 1.0 }
    } else {
        v.round()
    }
}

fn img_err(e: image::ImageError) -> windows::core::Error {    windows::core::Error::new(windows::Win32::Foundation::E_FAIL, format!("{}", e))
}

// ============ 离屏出图：把一帧渲染到 CPU 可读位图并存 PNG ============

/// 编译选项的横向基准：同一帧在离屏目标上连画 N 次，只报 draw_scene 的耗时。
///
/// 只计 CPU 提交那一段（BeginDraw…EndDraw），不插 vsync 也不等 GPU 完成，
/// 所以它不能当"真实帧率"看；它的用处是在 opt-level / lto 之间做同口径比较。
/// 跑法：`xj_render_poc --bench 200`（可配 `--snap "..."`
/// 让文本内容与真机一致，字宽缓存才烘得一样）。
unsafe fn bench(g: &mut Gfx, s: &Scene, sn: &Snap, n: u32) -> Result<()> {
    let (w, h) = (g.w as u32, g.h as u32);
    let p = bmp_props(D2D1_BITMAP_OPTIONS_TARGET);
    let target = g.dc.CreateBitmap(D2D_SIZE_U { width: w, height: h }, None, 0, &p)?;
    g.dc.SetTarget(&target);
    // 先空跑几帧：文字格式、渐变刷、柔光标这些一次性缓存烘上再开始计时，
    // 否则前几帧的首次创建会被算进均值（柔光标尤其贵，一次十几毫秒）。
    for k in 0..3u32 {
        ring_reset();
        xd_wave_clear();
        soft_cache_clear();
        draw_scene(g, s, sn, k as f32 * 6.0, k as f32 * 0.1)?;
    }
    let mut best = f64::MAX;
    let mut total = 0.0f64;
    for k in 0..n {
        let t = std::time::Instant::now();
        draw_scene(g, s, sn, (k as f32 * 6.0) % 360.0, k as f32 * 0.033)?;
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        total += ms;
        if ms < best { best = ms; }
    }
    // 目标切回交换链：调用方随后就返回，但留着指向离屏位图的状态早晚要出事
    let back: ID2D1Image = g._target.cast()?;
    g.dc.SetTarget(Some(&back));
    let avg = total / n as f64;
    println!("bench: {} 帧 {}x{} | 平均 {:.3} ms | 最快 {:.3} ms | 折合 {:.1} fps",
             n, w, h, avg, best, 1000.0 / avg);
    Ok(())
}

unsafe fn shoot(g: &mut Gfx, s: &Scene, sn: &Snap, path: &str) -> Result<()> {
    let (w, h) = (g.w as u32, g.h as u32);
    let mut p = bmp_props(D2D1_BITMAP_OPTIONS_TARGET);

    // 1) 把设备上下文的目标改成离屏位图（同一套绘制代码原样复用）
    let target = g.dc.CreateBitmap(D2D_SIZE_U { width: w, height: h }, None, 0, &p)?;
    g.dc.SetTarget(&target);
    let t_env = env_on("XJ_ANIM_T").and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
    // 出图要可复现：剑数的迟滞/缓动是有状态的，先归零，否则同一组数据连着出
    // 两次图，第二次的剑数会接着上一次的历史走。火焰/柔光缓存也一并清掉，
    // 免得带进上一帧的位图。
    ring_reset();
    xd_wave_clear();
    soft_cache_clear();
    draw_scene(g, s, sn, t_env * 6.0, t_env)?;
    // 出图自检：把换屏横幅也画上，好一眼核对它的版式
    if let Some(secs) = env_on("XJ_HINT_TEST").and_then(|v| v.parse::<f32>().ok()) {
        g.dc.SetTransform(&windows_numerics::Matrix3x2::identity());
        g.dc.BeginDraw();
        draw_move_hint(g, secs);
        let _ = g.dc.EndDraw(None, None);
    }
    // 出完图要把目标切回交换链，否则下一帧 BeginDraw 没有目标，整机会直接退出
    let back: ID2D1Image = g._target.cast()?;
    g.dc.SetTarget(Some(&back));

    // 2) 拷到 CPU 可读位图再取指针
    p.bitmapOptions = D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW;
    let cpu = g.dc.CreateBitmap(D2D_SIZE_U { width: w, height: h }, None, 0, &p)?;
    cpu.CopyFromBitmap(None, &target, None)?;
    let mapped = cpu.Map(D2D1_MAP_OPTIONS_READ)?;

    // 3) 预乘 BGRA → 直通 RGBA，写 PNG
    let mut out = image::RgbaImage::new(w, h);
    for y in 0..h {
        let row = (mapped.bits as *const u8).add((y * mapped.pitch) as usize);
        for x in 0..w {
            let o = (x as usize) * 4;
            let b = *row.add(o) as f32;
            let gg = *row.add(o + 1) as f32;
            let r = *row.add(o + 2) as f32;
            let a = *row.add(o + 3);
            let k = if a > 0 { 255.0 / a as f32 } else { 0.0 };
            out.put_pixel(x, y, image::Rgba([
                (r * k).min(255.0) as u8,
                (gg * k).min(255.0) as u8,
                (b * k).min(255.0) as u8,
                a,
            ]));
        }
    }
    cpu.Unmap()?;
    out.save(path).map_err(img_err)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---------------- --snap 解析 ----------------

    #[test]
    fn parse_snap_full_line() {
        let s = parse_snap("15,19,84,89,33,74,2077,880,6042,32768,23552,48128");
        assert_eq!(s.gpu_load, 15.0);
        assert_eq!(s.cpu_load, 19.0);
        assert_eq!(s.gpu_power, 84.0);
        assert_eq!(s.cpu_power, 89.0);
        assert_eq!(s.gpu_temp, 33.0);
        assert_eq!(s.cpu_temp, 74.0);
        assert_eq!(s.gpu_clock, 2077.0);
        assert_eq!(s.cpu_clock, 880.0);
        assert_eq!(s.vram_used, 6042.0);
        assert_eq!(s.vram_total, 32768.0);
        assert_eq!(s.ram_used, 23552.0);
        assert_eq!(s.ram_total, 48128.0);
        // 剑阵/虫云手速跟随占用率，得跟着一起变
        assert_eq!(s.gpu_flow, 15.0);
        assert_eq!(s.cpu_flow, 19.0);
    }

    #[test]
    fn parse_snap_short_line_keeps_defaults() {
        // 只给前两个：其余必须落回默认值，而不是 0（0 会让整幅图空掉）
        let s = parse_snap("3,4");
        let d = Snap::default();
        assert_eq!(s.gpu_load, 3.0);
        assert_eq!(s.cpu_load, 4.0);
        assert_eq!(s.gpu_temp, d.gpu_temp);
        assert_eq!(s.ram_total, d.ram_total);
        assert_eq!(s.gpu_fan, d.gpu_fan);
    }

    #[test]
    fn parse_snap_skips_garbage_tokens() {
        // 空串/非数字被 filter_map 丢掉，后面的值不会错位
        let s = parse_snap("11,,13");
        assert_eq!(s.gpu_load, 11.0);
        assert_eq!(s.cpu_load, 13.0);
    }

    // ---------------- 容量显示 ----------------

    #[test]
    fn gb_formatting_matches_panel() {
        assert_eq!(gb(32768.0), "32G");      // 显存
        assert_eq!(gb(48128.0), "47G");      // 内存
        assert_eq!(gb(6042.0), "5.9G");      // 小容量留一位
        assert_eq!(gb(0.0), "0G");           // 0 也算"整数"，不带小数点
    }

    // ---------------- Python round() ----------------

    #[test]
    fn py_round_is_bankers_rounding() {
        assert_eq!(py_round(0.5), 0.0);
        assert_eq!(py_round(1.5), 2.0);
        assert_eq!(py_round(2.5), 2.0);      // Rust 的 .round() 会给 3
        assert_eq!(py_round(-0.5), 0.0);
        assert_eq!(py_round(-1.5), -2.0);
        assert_eq!(py_round(2.4), 2.0);
        assert_eq!(py_round(2.6), 3.0);
    }

    // ---------------- 随机流必须与 CPython 同源 ----------------
    // 参考值由 CPython 3.10.11 生成：
    //   [repr(random.Random(s).random()) for s in (0, 1, 71, 73, 77)]
    // 一旦哪天为了"看起来更快"改了 seeding/取数口径，这里立刻会红。

    #[test]
    fn rng_matches_cpython_seeds() {
        let cases = [
            (0u64, 0.8444218515250481f64),
            (1, 0.13436424411240122),
            (71, 0.32375334582076565),
            (73, 0.27981547357298786),
            (77, 0.799115369116727),
        ];
        for (seed, want) in cases {
            let got = Rng::seeded(seed).random();
            assert_eq!(got, want, "seed={seed}");
        }
    }

    #[test]
    fn rng_uniform_matches_cpython() {
        // random.Random(71): 前三个 uniform(-0.40, 0.40)
        let want = [-0.1409973233433875f64, 0.09602358817243573, -0.3932160004083458];
        let mut r = Rng::seeded(71);
        for (i, w) in want.iter().enumerate() {
            let got = r.uniform(-0.40, 0.40);
            assert_eq!(got, *w, "第 {i} 个");
        }
    }

    #[test]
    fn rng_gauss_matches_cpython() {
        // random.Random(73): 前三个 gauss(0, 1)，偶数位从 spare 取，能一起验证缓存语义
        let want = [-0.2199611202984344f64, 1.1603842551676757, -1.0226424479417384];
        let mut r = Rng::seeded(73);
        for (i, w) in want.iter().enumerate() {
            let got = r.gauss(0.0, 1.0);
            assert_eq!(got, *w, "第 {i} 个");
        }
    }

    #[test]
    fn rng_gauss_cache_is_consumed_once() {
        // 背面那一半必须只发一次：连续两次 gauss 不能给出同一个值
        let mut r = Rng::seeded(73);
        let a = r.gauss(0.0, 1.0);
        let b = r.gauss(0.0, 1.0);
        assert_ne!(a, b);
    }
}
