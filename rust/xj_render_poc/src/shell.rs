//! 外壳：托盘图标 + 右键菜单 + 全局热键 + 开机自启 + 挂件站位 + 界面配置。
//!
//! 这些是「能不能当软件用」的东西，跟渲染无关，所以单独一层。
//! 行为口径对齐 v1.1（Python 版）：右键出菜单、Shift+左键拖动、滚轮改尺寸、
//! 全屏态才有的「换屏」、设置落盘到 %APPDATA%\观微镜\config.json。
use std::path::PathBuf;

use windows::core::{Result, HSTRING, w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    CreateFontW, CreatePen, CreateSolidBrush, DEFAULT_CHARSET, DEFAULT_PITCH, DeleteObject,
    DIB_RGB_COLORS, DT_CENTER, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DrawTextW, EndPaint,
    FF_SWISS, FW_NORMAL, FW_SEMIBOLD, FONT_WEIGHT, FillRect, GetMonitorInfoW, HDC, HFONT, HGDIOBJ,
    MonitorFromPoint, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST, OUT_DEFAULT_PRECIS,
    PAINTSTRUCT, PS_SOLID, RoundRect, SRCCOPY, SelectObject, SetBkMode, SetTextColor,
    StretchDIBits, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, ShellExecuteW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::*;

pub const WM_TRAY: u32 = WM_APP + 1;          // 托盘图标消息

// 菜单 id 沿用 v1.1 的编号，方便对照旧版行为
pub const IDM_SHOW: u32 = 1;                  // 显示 / 隐藏
pub const IDM_AUTOSTART: u32 = 2;
pub const IDM_QUIT: u32 = 3;
pub const IDM_FULL: u32 = 405;                // 全屏
pub const IDM_MOVE: u32 = 408;                // 换屏（全屏态解除穿透、可拖动）
pub const IDM_ABOUT: u32 = 402;
pub const IDM_SUPPORT: u32 = 403;             // 支持作者（微信赞赏码弹窗）
pub const IDM_SCALE_BASE: u32 = 300;          // 尺寸子菜单，第 i 项 = IDM_SCALE_BASE + i
pub const IDM_SKIN_OPEN: u32 = 411;           // 打开皮肤目录
pub const IDM_LAYOUT_EDIT: u32 = 412;         // 自定义布局：进入编辑
pub const IDM_LAYOUT_SAVE: u32 = 413;         // 自定义布局：确认并保存
pub const IDM_LAYOUT_RESET: u32 = 414;        // 自定义布局：恢复默认并清除保存
pub const IDM_LAYOUT_CANCEL: u32 = 415;       // 自定义布局：取消（不保存）
pub const IDM_POS_BASE: u32 = 500;            // 屏幕九宫格位置，第 i 项 = IDM_POS_BASE + i

/// 尺寸档：高度占屏高的比例。
/// 挂件是铺整条屏高的竖幅，比 100% 再大的档位只会把上下裁掉，所以只留
/// 「铺满 / 85% / 70%」三档；中间值可以用滚轮 5% 一档微调（0.5~1.0）。
pub const SCALES: [f32; 3] = [1.0, 0.85, 0.70];
pub const SCALE_LABELS: [&str; 3] = ["100% 铺满", "85% 小", "70% 迷你"];
pub const SCALE_MIN: f32 = 0.50;
pub const SCALE_MAX: f32 = 1.00;
/// 首次打开（还没有 config.json）时的默认尺寸：85% 高，避免一上来就顶满屏高
pub const DEFAULT_SCALE: f32 = 0.85;

/// 横屏九宫格位置：0~8 按行优先（左上、上中、右上、左中、正中、右中、左下、下中、右下）。
/// 5 = 右侧居中，是首次打开和竖屏的唯一默认落点。
pub const POS_LABELS: [&str; 9] = [
    "左上角", "顶部居中", "右上角",
    "左侧居中", "屏幕居中", "右侧居中",
    "左下角", "底部居中", "右下角",
];
pub const ANCHOR_DEFAULT: u8 = 5;

/// 按长宽比区分横屏/竖屏（宽度大于高度才算横屏，正方屏按竖屏处理不分格）
pub fn is_landscape(w: i32, h: i32) -> bool {
    w > h
}

/// 水平/垂直对齐到九宫格的对应位置，返回相对显示器左上角的 (x, y)
pub fn anchor_xy(sw: i32, sh: i32, w: i32, h: i32, anchor: u8) -> (i32, i32) {
    let a = (anchor as usize).min(8);
    let (col, row) = ((a % 3) as i32, (a / 3) as i32);
    let x = match col {
        0 => 0,
        1 => (sw - w) / 2,
        _ => sw - w,
    };
    let y = match row {
        0 => 0,
        1 => (sh - h) / 2,
        _ => sh - h,
    };
    (x, y)
}

/// 竖屏不拆九宫格：无论存了什么位置都退回右侧居中
pub fn effective_anchor(sw: i32, sh: i32, anchor: u8) -> u8 {
    if is_landscape(sw, sh) { anchor.min(8) } else { ANCHOR_DEFAULT }
}

pub const HK_TOGGLE: i32 = 1;                 // Ctrl+Alt+H 显/隐
pub const HK_FULL: i32 = 2;                   // Ctrl+Alt+F11 全屏
pub const HK_MOVE: i32 = 3;                   // Ctrl+Alt+M 换屏

/// 首选组合 / 备用组合（首选被别的软件占了就退到 Shift 版）。
/// 这机器上 Ctrl+Alt+M 就被别的程序注册走了，注册会返回 1409。
const HK_DEFAULT: [&str; 3] = ["Ctrl+Alt+H", "Ctrl+Alt+F11", "Ctrl+Alt+M"];
const HK_ALT: [&str; 3] = ["Ctrl+Alt+Shift+H", "Ctrl+Alt+Shift+F11", "Ctrl+Alt+Shift+M"];
static HK_LABELS: std::sync::OnceLock<[String; 3]> = std::sync::OnceLock::new();

/// 菜单/关于里显示的是**实际注册成功**的组合，不是想当然的那组
pub fn hk_label(i: usize) -> String {
    HK_LABELS.get()
        .map(|l| l[i].clone())
        .unwrap_or_else(|| HK_DEFAULT[i].to_string())
}

const TIP: &str = "观微镜";
const VK_F11: u32 = 0x7A;

pub fn clamp_scale(s: f32) -> f32 {
    (s.clamp(SCALE_MIN, SCALE_MAX) * 100.0).round() / 100.0
}

fn nid(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut n = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        ..Default::default()
    };
    let w: Vec<u16> = TIP.encode_utf16().collect();
    let n2 = w.len().min(127);
    n.szTip[..n2].copy_from_slice(&w[..n2]);
    n
}

/// 托盘图标：优先用 exe 同级的 app_icon.ico（安装包里就有），没有就退回系统图标
pub unsafe fn tray_icon() -> HICON {
    let mut cands: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(d) = exe.parent() {
            cands.push(d.join("app_icon.ico"));
            cands.push(d.join("assets").join("app_icon.ico"));
        }
    for c in cands {
        if !c.is_file() { continue; }
        let p = HSTRING::from(c.to_string_lossy().to_string());
        if let Ok(h) = LoadImageW(
            None,
            PCWSTR(p.as_ptr()),
            IMAGE_ICON,
            0,
            0,
            LR_LOADFROMFILE | LR_DEFAULTSIZE,
        ) {
            return HICON(h.0);
        }
    }
    LoadIconW(None, IDI_APPLICATION).unwrap_or_default()
}

pub unsafe fn tray_add(hwnd: HWND) -> bool {
    let mut n = nid(hwnd);
    n.hIcon = tray_icon();
    let ok = Shell_NotifyIconW(NIM_ADD, &n).as_bool();
    let _ = Shell_NotifyIconW(NIM_MODIFY, &n);
    ok
}

pub unsafe fn tray_remove(hwnd: HWND) {
    let n = nid(hwnd);
    let _ = Shell_NotifyIconW(NIM_DELETE, &n);
}

/// 右键菜单需要的界面状态（参数太多，收成一个结构）
pub struct MenuState {
    pub autostart_on: bool,
    pub visible: bool,
    pub fullscreen: bool,
    pub movable: bool,
    pub scale: f32,
    pub layout_edit: bool,
    pub landscape: bool,
    pub anchor: Option<u8>,
}

/// 右键菜单：同步返回被点的命令 id（TPM_RETURNCMD），省掉 WM_COMMAND 往返。
/// 结构对齐 v1.1：显示/隐藏、全屏、换屏（仅全屏态）、尺寸、屏幕位置、布局、开机自启、皮肤目录、关于、退出。
pub unsafe fn popup_menu(hwnd: HWND, m: &MenuState) -> u32 {
    let menu = CreatePopupMenu().unwrap_or_default();
    let autostart_on = m.autostart_on;
    let visible = m.visible;
    let fullscreen = m.fullscreen;
    let movable = m.movable;
    let scale = m.scale;
    let layout_edit = m.layout_edit;
    let landscape = m.landscape;
    let anchor = m.anchor;
    let show = if visible { format!("隐藏挂件\t{}", hk_label(0)) } else { format!("显示挂件\t{}", hk_label(0)) };
    let _ = AppendMenuW(menu, MF_STRING, IDM_SHOW as usize, &HSTRING::from(show));

    let full = if fullscreen { format!("全屏铺满 ✓\t{}", hk_label(1)) } else { format!("全屏铺满\t{}", hk_label(1)) };
    let _ = AppendMenuW(menu, MF_STRING, IDM_FULL as usize, &HSTRING::from(full));
    // 换屏只对全屏态有意义（面板态默认就能 Shift 拖动）
    if fullscreen {
        let mv = if movable { format!("换屏 · 可拖动 ✓\t{}", hk_label(2)) } else { format!("换屏 · 可拖动\t{}", hk_label(2)) };
        let _ = AppendMenuW(menu, MF_STRING, IDM_MOVE as usize, &HSTRING::from(mv));
    }
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, w!(""));

    // 尺寸子菜单（滚轮也能改，5% 一档）
    let sub = CreatePopupMenu().unwrap_or_default();
    for (i, lab) in SCALE_LABELS.iter().enumerate() {
        let mark = if (SCALES[i] - scale).abs() < 0.02 {
            format!("{} ✓", lab)
        } else {
            lab.to_string()
        };
        let _ = AppendMenuW(sub, MF_STRING, (IDM_SCALE_BASE + i as u32) as usize,
                            &HSTRING::from(mark));
    }
    if !SCALES.iter().any(|s| (s - scale).abs() < 0.02) {
        let _ = AppendMenuW(sub, MF_STRING, 0, &HSTRING::from(format!("当前 {:.0}%", scale * 100.0)));
    }
    let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, &HSTRING::from("尺寸（滚轮调节）"));

    // 屏幕位置：横屏给九宫格 9 个位置；竖屏不拆分，只保留右侧居中
    let sub_pos = CreatePopupMenu().unwrap_or_default();
    if landscape {
        for (i, lab) in POS_LABELS.iter().enumerate() {
            let mark = if anchor == Some(i as u8) {
                format!("{} ✓", lab)
            } else {
                lab.to_string()
            };
            let _ = AppendMenuW(sub_pos, MF_STRING, (IDM_POS_BASE + i as u32) as usize,
                                &HSTRING::from(mark));
        }
        if anchor.is_none() {
            let _ = AppendMenuW(sub_pos, MF_STRING | MF_GRAYED, 0,
                                &HSTRING::from("当前：自由拖动位置"));
        }
    } else {
        let _ = AppendMenuW(sub_pos, MF_STRING | MF_GRAYED, 0,
                            &HSTRING::from("竖屏不分格 · 右侧居中"));
    }
    let _ = AppendMenuW(menu, MF_POPUP, sub_pos.0 as usize, &HSTRING::from("屏幕位置"));

    // 自定义布局：非编辑态给「进入」，编辑态给「保存 / 取消」；恢复默认随时可用
    if layout_edit {
        let _ = AppendMenuW(menu, MF_STRING, IDM_LAYOUT_SAVE as usize, &HSTRING::from("保存当前布局"));
        let _ = AppendMenuW(menu, MF_STRING, IDM_LAYOUT_CANCEL as usize, &HSTRING::from("取消布局编辑（不保存）"));
    } else {
        let _ = AppendMenuW(menu, MF_STRING, IDM_LAYOUT_EDIT as usize, &HSTRING::from("自定义布局…"));
    }
    let _ = AppendMenuW(menu, MF_STRING, IDM_LAYOUT_RESET as usize, &HSTRING::from("恢复默认布局（清除保存坐标）"));

    let auto = if autostart_on { "开机自启 ✓" } else { "开机自启" };
    let _ = AppendMenuW(menu, MF_STRING, IDM_AUTOSTART as usize, &HSTRING::from(auto));
    let _ = AppendMenuW(menu, MF_STRING, IDM_SKIN_OPEN as usize, &HSTRING::from("打开皮肤目录"));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, w!(""));
    let _ = AppendMenuW(menu, MF_STRING, IDM_ABOUT as usize, &HSTRING::from("关于"));
    let _ = AppendMenuW(menu, MF_STRING, IDM_SUPPORT as usize, &HSTRING::from("支持作者"));
    let _ = AppendMenuW(menu, MF_STRING, IDM_QUIT as usize, &HSTRING::from("退出"));

    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    let cmd = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_RIGHTBUTTON,
        pt.x,
        pt.y,
        None,
        hwnd,
        None,
    );
    let _ = DestroyMenu(menu);
    cmd.0 as u32
}

pub unsafe fn hotkey_register(hwnd: HWND) -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::MOD_SHIFT;
    let base = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT;
    let alt = base | MOD_SHIFT;
    let mut labels: [String; 3] = HK_DEFAULT.map(|s| s.to_string());
    let mut all = true;
    for i in 0..3 {
        let (id, vk) = match i {
            0 => (HK_TOGGLE, 'H' as u32),
            1 => (HK_FULL, VK_F11),
            _ => (HK_MOVE, 'M' as u32),
        };
        if RegisterHotKey(Some(hwnd), id, base, vk).is_err() {
            // 首选组合被占用（ERROR_HOTKEY_ALREADY_REGISTERED 1409）：退到 Shift 版
            if RegisterHotKey(Some(hwnd), id, alt, vk).is_ok() {
                labels[i] = HK_ALT[i].to_string();
            } else {
                all = false;
            }
        }
    }
    eprintln!("[hk] {} / {} / {}", labels[0], labels[1], labels[2]);
    let _ = HK_LABELS.set(labels);
    all
}

/// 关于：说清这软件是什么、怎么用（穿透窗口没有可见的说明书，这条最要紧）
pub const VERSION: &str = "1.0.0";

pub unsafe fn about() {
    let body = format!(
        "观微镜 · {}  v{}\n\n\
               桌面硬件监控挂件：双婴看显卡/处理器，鼎炉看温度，\
               小绿瓶/储物袋看显存内存，传音玉简看网络。\n\n\
               操作（挂件上右键，或托盘图标右键）：\n\
               · 按住 Shift + 左键拖动  挪位置\n\
               · 滚轮  改尺寸（70%~100%，5% 一档）\n\
               · 屏幕位置  横屏九宫格选位；竖屏不拆格，固定右侧居中\n\
               · 自定义布局  拖动各项元素，确认后记住位置\n\
               · {}  显示 / 隐藏\n\
               · {}  全屏铺满（再按回到贴右缘）\n\
               · {}  换屏（全屏态解除穿透，拖到目标屏后松手）\n\n\
               皮肤是 assets\\skins\\guanweijing.json，改颜色不用重装。\n\
               布局坐标保存在 %APPDATA%\\观微镜\\layout.json，可「恢复默认布局」清除。\n\
               数据本机读取，不联网、不注入游戏、不改系统设置。",
        crate::variant::EDITION, VERSION, hk_label(0), hk_label(1), hk_label(2)
    );
    let _ = MessageBoxW(None, &HSTRING::from(body.as_str()), &HSTRING::from("关于 观微镜"),
                        MB_OK | MB_ICONINFORMATION);
}

// ============ 支持作者：内嵌微信赞赏码弹窗 ============
// 赞赏码 PNG 编译进 exe，不依赖资源目录，也不影响安装包脚本。

const SUPPORT_PNG: &[u8] = include_bytes!("../res/support.png");
const SUPPORT_CLASS: &str = "XjSupportAuthorWnd";

struct SupportDlg {
    px: i32,
    bgra: Vec<u8>,
    dpi: f32,
}

static SUPPORT_DATA: std::sync::Mutex<Option<SupportDlg>> = std::sync::Mutex::new(None);

fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF(r as u32 | ((g as u32) << 8) | ((b as u32) << 16))
}

fn support_client_size(dpi: f32) -> (i32, i32) {
    ((460.0 * dpi).round() as i32, (540.0 * dpi).round() as i32)
}

fn support_close_rect(dpi: f32) -> RECT {
    let s = |v: f32| (v * dpi).round() as i32;
    RECT { left: s(170.0), top: s(466.0), right: s(290.0), bottom: s(504.0) }
}

unsafe fn support_font(px: f32, weight: FONT_WEIGHT) -> HFONT {
    let mut face: Vec<u16> = "Microsoft YaHei UI".encode_utf16().collect();
    face.push(0);
    CreateFontW(
        -(px.round().max(1.0) as i32),
        0, 0, 0, weight.0 as i32, 0, 0, 0,
        DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY,
        (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
        PCWSTR(face.as_ptr()),
    )
}

unsafe fn support_draw_text(hdc: HDC, text: &str, rc: &mut RECT, font: HFONT, color: COLORREF) {
    let old = SelectObject(hdc, HGDIOBJ(font.0));
    SetTextColor(hdc, color);
    SetBkMode(hdc, TRANSPARENT);
    let mut w: Vec<u16> = text.encode_utf16().collect();
    let _ = DrawTextW(hdc, &mut w, rc, DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX);
    SelectObject(hdc, old);
}

unsafe fn support_paint(hwnd: HWND, hdc: HDC, d: &SupportDlg) {
    let mut client = RECT::default();
    let _ = GetClientRect(hwnd, &mut client);
    let bg = CreateSolidBrush(rgb(255, 255, 255));
    let _ = FillRect(hdc, &client, bg);
    let _ = DeleteObject(HGDIOBJ(bg.0));

    let dpi = d.dpi;
    let s = |v: f32| (v * dpi).round() as i32;
    let f_title = support_font(26.0 * dpi, FW_SEMIBOLD);
    let f_sub = support_font(15.0 * dpi, FW_NORMAL);
    let f_note = support_font(13.0 * dpi, FW_NORMAL);
    let f_btn = support_font(15.0 * dpi, FW_SEMIBOLD);

    let mut r = RECT { left: s(20.0), top: s(20.0), right: s(440.0), bottom: s(58.0) };
    support_draw_text(hdc, "支持作者", &mut r, f_title, rgb(30, 36, 43));

    let mut r = RECT { left: s(20.0), top: s(60.0), right: s(440.0), bottom: s(86.0) };
    support_draw_text(hdc, "如果观微镜对你有帮助，欢迎扫码请作者喝杯咖啡", &mut r, f_sub, rgb(90, 100, 112));

    // 赞赏码已按当前 DPI 预缩放为 32bpp BGRA，逐像素 1:1 绘制保证二维码清晰
    let qx = (client.right - d.px) / 2;
    let qy = s(96.0);
    let mut bmi = BITMAPINFO::default();
    bmi.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: d.px,
        biHeight: -d.px,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0 as u32,
        ..Default::default()
    };
    let _ = StretchDIBits(
        hdc, qx, qy, d.px, d.px, 0, 0, d.px, d.px,
        Some(d.bgra.as_ptr() as *const std::ffi::c_void),
        &bmi, DIB_RGB_COLORS, SRCCOPY,
    );

    let mut r = RECT { left: s(20.0), top: s(422.0), right: s(440.0), bottom: s(446.0) };
    support_draw_text(hdc, "微信扫码 · 自愿支持，不影响任何功能", &mut r, f_note, rgb(154, 122, 69));

    let br = support_close_rect(dpi);
    let fill = CreateSolidBrush(rgb(238, 194, 104));
    let pen = CreatePen(PS_SOLID, 1, rgb(224, 174, 78));
    let old_br = SelectObject(hdc, HGDIOBJ(fill.0));
    let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));
    let radius = s(19.0);
    let _ = RoundRect(hdc, br.left, br.top, br.right, br.bottom, radius, radius);
    SelectObject(hdc, old_pen);
    SelectObject(hdc, old_br);
    let _ = DeleteObject(HGDIOBJ(pen.0));
    let _ = DeleteObject(HGDIOBJ(fill.0));

    let mut r = br;
    support_draw_text(hdc, "关闭", &mut r, f_btn, rgb(43, 33, 18));

    let _ = DeleteObject(HGDIOBJ(f_title.0));
    let _ = DeleteObject(HGDIOBJ(f_sub.0));
    let _ = DeleteObject(HGDIOBJ(f_note.0));
    let _ = DeleteObject(HGDIOBJ(f_btn.0));
}

unsafe extern "system" fn support_wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            if let Ok(data) = SUPPORT_DATA.lock() {
                if let Some(d) = data.as_ref() {
                    support_paint(hwnd, hdc, d);
                }
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let hit = SUPPORT_DATA.lock().ok().and_then(|g| {
                g.as_ref().map(|d| {
                    let r = support_close_rect(d.dpi);
                    x >= r.left && x <= r.right && y >= r.top && y <= r.bottom
                })
            }).unwrap_or(false);
            if hit {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wparam.0 == 0x1B || wparam.0 == 0x0D {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_NCDESTROY => {
            if let Ok(mut g) = SUPPORT_DATA.lock() {
                g.take();
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// 支持作者：弹出内嵌的微信赞赏码弹窗（菜单「退出」上方入口）
pub unsafe fn support(owner: HWND) {
    let dpi_raw = if !owner.is_invalid() { GetDpiForWindow(owner) } else { GetDpiForSystem() };
    let dpi = if dpi_raw == 0 { 1.0 } else { dpi_raw as f32 / 96.0 };
    let rgba = match image::load_from_memory(SUPPORT_PNG) {
        Ok(img) => img.to_rgba8(),
        Err(e) => {
            eprintln!("[support] 赞赏码解码失败：{e}");
            let _ = MessageBoxW(Some(owner), &HSTRING::from("赞赏码图片加载失败。"), &HSTRING::from("支持作者"),
                                MB_OK | MB_ICONWARNING);
            return;
        }
    };
    let px = (320.0 * dpi).round().clamp(160.0, 1280.0) as u32;
    let scaled = image::imageops::resize(&rgba, px, px, image::imageops::FilterType::Lanczos3);
    let mut bgra = Vec::with_capacity((px * px * 4) as usize);
    for p in scaled.pixels() {
        let [r, g, b, a] = p.0;
        let a = a as u32;
        let r = ((r as u32 * a + 255 * (255 - a)) / 255) as u8;
        let g = ((g as u32 * a + 255 * (255 - a)) / 255) as u8;
        let b = ((b as u32 * a + 255 * (255 - a)) / 255) as u8;
        bgra.extend_from_slice(&[b, g, r, 0]);
    }
    if let Ok(mut g) = SUPPORT_DATA.lock() {
        *g = Some(SupportDlg { px: px as i32, bgra, dpi });
    }

    let hmod = GetModuleHandleW(None).unwrap_or_default();
    let hinst = HINSTANCE(hmod.0);
    let cls = HSTRING::from(SUPPORT_CLASS);
    let wc = WNDCLASSW {
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(support_wndproc),
        hInstance: hinst,
        hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
        lpszClassName: PCWSTR(cls.as_ptr()),
        ..Default::default()
    };
    let _ = RegisterClassW(&wc);

    let title = HSTRING::from("支持作者 · 观微镜");
    let (cw, ch) = support_client_size(dpi);
    let dlg = match CreateWindowExW(
        WS_EX_TOPMOST,
        PCWSTR(cls.as_ptr()),
        PCWSTR(title.as_ptr()),
        WS_POPUP | WS_CAPTION | WS_SYSMENU,
        0, 0, cw, ch,
        None,
        None,
        Some(hinst),
        None,
    ) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("[support] 创建赞赏码窗口失败：{e}");
            if let Ok(mut g) = SUPPORT_DATA.lock() {
                g.take();
            }
            return;
        }
    };

    // 按窗口边框修正外框尺寸，并在挂件所在显示器内居中
    let mut wr = RECT::default();
    let mut cr = RECT::default();
    let _ = GetWindowRect(dlg, &mut wr);
    let _ = GetClientRect(dlg, &mut cr);
    let outer_w = cw + ((wr.right - wr.left) - (cr.right - cr.left));
    let outer_h = ch + ((wr.bottom - wr.top) - (cr.bottom - cr.top));
    let mon = monitor_of(owner);
    let x = mon.left + ((mon.right - mon.left) - outer_w) / 2;
    let y = mon.top + ((mon.bottom - mon.top) - outer_h) / 2;
    let _ = SetWindowPos(dlg, Some(HWND_TOPMOST), x, y, outer_w, outer_h, SWP_SHOWWINDOW);
    let _ = ShowWindow(dlg, SW_SHOW);
    let _ = SetForegroundWindow(dlg);

    // 模态消息循环：只阻塞挂件主循环，关闭弹窗后继续运行
    let mut msg = MSG::default();
    while IsWindow(Some(dlg)).as_bool() {
        let r = GetMessageW(&mut msg, None, 0, 0);
        if r.0 <= 0 {
            if r.0 == 0 {
                let _ = DestroyWindow(dlg);
                PostQuitMessage(msg.wParam.0 as i32);
            }
            break;
        }
        let _ = TranslateMessage(&msg);
        let _ = DispatchMessageW(&msg);
    }
    if let Ok(mut g) = SUPPORT_DATA.lock() {
        g.take();
    }
}

/// 打开皮肤目录（资源管理器）
pub unsafe fn open_skin_dir(root: &std::path::Path) {
    let dir = root.join("skins");
    let d = if dir.is_dir() { dir } else { root.to_path_buf() };
    let s = HSTRING::from(d.to_string_lossy().to_string());
    let _ = ShellExecuteW(None, w!("open"), &s, None, None, SW_SHOWNORMAL);
}

// ============ 界面配置：%APPDATA%\观微镜\config.json ============
// 只存这几个数；用 serde_json 读写（手写解析遇换行/转义/字段重排就会读错）。

#[derive(Clone, Copy, Debug)]
pub struct Cfg {
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub scale: f32,
    pub fullscreen: bool,
    pub anchor: u8,
}

impl Default for Cfg {
    fn default() -> Self {
        // 首次打开：面板态、85% 高、右侧居中，不铺满全屏
        Cfg { x: None, y: None, scale: DEFAULT_SCALE, fullscreen: false, anchor: ANCHOR_DEFAULT }
    }
}

pub fn cfg_path() -> Option<PathBuf> {
    let appdata = std::env::var("APPDATA").ok()?;
    Some(PathBuf::from(appdata).join("观微镜").join("config.json"))
}

pub fn cfg_load() -> Cfg {
    let mut c = Cfg::default();
    let Some(p) = cfg_path() else { return c };
    let Ok(s) = std::fs::read_to_string(&p) else { return c };
    // 手写解析（num_of）遇到换行/转义/字段重排就会读错，serde_json 本来
    // 就在依赖里（皮肤用它），没必要自己写一遍。
    let v: serde_json::Value = match serde_json::from_str(&s) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("[cfg] {} 解析失败：{}，用默认值", p.display(), e);
            return c;
        }
    };
    c.x = v.get("x").and_then(|x| x.as_i64()).map(|x| x as i32);
    c.y = v.get("y").and_then(|x| x.as_i64()).map(|x| x as i32);
    if let Some(k) = v.get("scale").and_then(|x| x.as_f64()) {
        c.scale = clamp_scale(k as f32);
    }
    c.fullscreen = v.get("fullscreen")
        .map(|x| x.as_bool().unwrap_or_else(|| x.as_i64().unwrap_or(0) != 0))
        .unwrap_or(false);
    c.anchor = v.get("anchor")
        .and_then(|x| x.as_u64())
        .filter(|&n| n < POS_LABELS.len() as u64)
        .map(|n| n as u8)
        .unwrap_or(ANCHOR_DEFAULT);
    c
}

pub fn cfg_save(c: &Cfg) {
    let Some(p) = cfg_path() else { return };
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let v = serde_json::json!({
        "x": c.x,
        "y": c.y,
        "scale": c.scale,
        "fullscreen": c.fullscreen,
        "anchor": c.anchor,
    });
    if let Err(e) = std::fs::write(&p, v.to_string()) {
        eprintln!("[cfg] 写入 {} 失败：{}", p.display(), e);
    }
}

// ============ 开机自启：HKCU\...\Run ============

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_NAME: &str = "GuanWeiJing";

pub fn autostart_get() -> bool {
    use windows::Win32::System::Registry::*;
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(RUN_KEY), None,
                         KEY_QUERY_VALUE, &mut key).is_err() {
            return false;
        }
        let mut ty = REG_VALUE_TYPE::default();
        let mut cb: u32 = 0;
        let r = RegQueryValueExW(key, &HSTRING::from(RUN_NAME), None, Some(&mut ty), None, Some(&mut cb));
        let _ = RegCloseKey(key);
        r.is_ok() && cb > 0
    }
}

pub fn autostart_set(on: bool) -> Result<()> {
    use windows::Win32::System::Registry::*;
    unsafe {
        let mut key = HKEY::default();
        RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(RUN_KEY), None,
                      KEY_SET_VALUE, &mut key).ok()?;
        let res = if on {
            let exe = std::env::current_exe()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default();
            let val = format!("\"{}\" --autostart", exe);
            // REG_SZ 要的是 **UTF-16LE 字节 + 结尾 NUL**。早先直接把 UTF-8 的
            // as_bytes() 写进去，注册表里存的是乱码路径，Windows 启动时找不到
            // 程序——开机自启一直是"看起来勾上了、实际没生效"。
            let mut bytes: Vec<u8> = Vec::with_capacity(val.len() * 2 + 2);
            for cu in val.encode_utf16() {
                bytes.extend_from_slice(&cu.to_le_bytes());
            }
            bytes.extend_from_slice(&[0, 0]);
            RegSetValueExW(key, &HSTRING::from(RUN_NAME), None, REG_SZ, Some(&bytes)).ok()
        } else {
            // 值本来不存在（ERROR_FILE_NOT_FOUND）算成功；其余错误往上透，
            // 别像以前那样两个分支都返回 Ok，把失败全吞掉——
            // 菜单勾选状态于是跟真实注册表对不上。
            // 注意 RegDeleteValueW 返回的是 WIN32_ERROR，不是 Result。
            let e = RegDeleteValueW(key, &HSTRING::from(RUN_NAME));
            if e == windows::Win32::Foundation::ERROR_SUCCESS
                || e == windows::Win32::Foundation::ERROR_FILE_NOT_FOUND
            {
                Ok(())
            } else {
                Err(windows::core::Error::from_hresult(windows::core::HRESULT(
                    (0x8007_0000u32 | (e.0 & 0xFFFF)) as i32)))
            }
        };
        let _ = RegCloseKey(key);
        res
    }
}

// ============ 挂件站位 ============

/// 目标屏：有窗口就按窗口所在屏（换屏时窗口已经被拖过去了），没有就按光标所在屏
pub unsafe fn monitor_of(hwnd: HWND) -> RECT {
    let hmon = if !hwnd.is_invalid() {
        MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)
    } else {
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST)
    };
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if GetMonitorInfoW(hmon, &mut mi).as_bool() {
        mi.rcMonitor
    } else {
        RECT { left: 0, top: 0,
               right: GetSystemMetrics(SM_CXSCREEN),
               bottom: GetSystemMetrics(SM_CYSCREEN) }
    }
}

/// 点 (x,y) 所在屏
pub unsafe fn monitor_at(x: i32, y: i32) -> RECT {
    let hm = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    if GetMonitorInfoW(hm, &mut mi).as_bool() { mi.rcMonitor } else { monitor_of(HWND::default()) }
}

/// 当前窗口所在屏是不是横屏（width > height）
pub unsafe fn screen_is_landscape(hwnd: HWND) -> bool {
    let r = monitor_of(hwnd);
    is_landscape(r.right - r.left, r.bottom - r.top)
}

/// 挂件矩形。竖幅按 1440:2560 的比例算：
///    * 面板态：高度 = 屏高 × scale；有保存坐标就按保存坐标摆（并夹回屏内），
///      没有就按「屏幕位置」：横屏用九宫格对齐（默认右侧居中），竖屏不拆格、右侧居中
///    * 全屏态：高度 = 屏高（宽不超过屏宽），水平居中
pub unsafe fn target_rect(hwnd: HWND, fullscreen: bool, scale: f32,
                          pos: Option<(i32, i32)>, anchor: u8) -> (i32, i32, i32, i32) {
    let (r, anchor_pos) = match pos {
        Some((px, py)) if !fullscreen => (monitor_at(px + 40, py + 40), Some((px, py))),
        _ => (monitor_of(hwnd), None),
    };
    let (l, t) = (r.left, r.top);
    let (sw, sh) = (r.right - r.left, r.bottom - r.top);
    let k = if fullscreen { 1.0 } else { clamp_scale(scale) };
    let h = ((sh as f32) * k).round().max(80.0) as i32;
    // 最小宽度：画心内缩是固定的 2×44，窗口窄到 88 以下时 build_scene 里的
    // `w - 2*44` 会 u32 下溢（debug 直接 panic，release 回绕成 42 亿），
    // 所以这里就把宽度夹到 96 以上（屏幕本身更窄时按屏宽）。
    let wmin = 96.min(sw).max(1);
    let w = ((((h as f32) * 1440.0 / 2560.0).round() as i32).min(sw)).max(wmin);
    if fullscreen {
        return (l + (sw - w) / 2, t + (sh - h) / 2, w, h);
    }
    if let Some((px, py)) = anchor_pos {
        // 半个挂件必须留在屏内，否则拖丢了就再也看不见
        let x = px.clamp(l - w / 2, l + sw - w / 2);
        let y = py.clamp(t - h / 4, t + sh - h / 4);
        return (x, y, w, h);
    }
    let (ax, ay) = anchor_xy(sw, sh, w, h, effective_anchor(sw, sh, anchor));
    (l + ax, t + ay, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn landscape_detection_by_aspect() {
        assert!(is_landscape(1920, 1080));
        assert!(!is_landscape(1080, 1920));
        assert!(!is_landscape(1000, 1000));
    }

    #[test]
    fn nine_grid_aligns_to_screen_edges_and_center() {
        let (sw, sh, w, h) = (1920, 1080, 516, 918);
        assert_eq!(anchor_xy(sw, sh, w, h, 0), (0, 0));
        assert_eq!(anchor_xy(sw, sh, w, h, 1), ((sw - w) / 2, 0));
        assert_eq!(anchor_xy(sw, sh, w, h, 2), (sw - w, 0));
        assert_eq!(anchor_xy(sw, sh, w, h, 3), (0, (sh - h) / 2));
        assert_eq!(anchor_xy(sw, sh, w, h, 4), ((sw - w) / 2, (sh - h) / 2));
        assert_eq!(anchor_xy(sw, sh, w, h, 5), (sw - w, (sh - h) / 2));
        assert_eq!(anchor_xy(sw, sh, w, h, 6), (0, sh - h));
        assert_eq!(anchor_xy(sw, sh, w, h, 7), ((sw - w) / 2, sh - h));
        assert_eq!(anchor_xy(sw, sh, w, h, 8), (sw - w, sh - h));
    }

    #[test]
    fn portrait_always_falls_back_to_right_center() {
        assert_eq!(effective_anchor(1080, 1920, 0), ANCHOR_DEFAULT);
        assert_eq!(effective_anchor(1080, 1920, 8), ANCHOR_DEFAULT);
        assert_eq!(effective_anchor(1920, 1080, 0), 0);
    }

    #[test]
    fn first_run_default_is_panel_right_center_not_fullscreen() {
        let c = Cfg::default();
        assert!(!c.fullscreen);
        assert_eq!(c.scale, DEFAULT_SCALE);
        assert_eq!(c.anchor, ANCHOR_DEFAULT);
        assert!(c.x.is_none() && c.y.is_none());
    }
}
