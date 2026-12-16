//! 采集层：把四个来源合成一份读数，供渲染层直接用。
//!
//! - CPU 温度/频率/功耗：本机自研服务 `XuanJianSensor`（显示名「观微镜传感器」，127.0.0.1:8099，只返 JSON）
//!   —— 它是 session 0 的 Windows 服务，用 LHM 的**库**读寄存器，不需要管理员权限，
//!   也不会把 LibreHardwareMonitor 那个图形程序拉起来。
//! - GPU：nvidia-smi 的机器可读输出（utilization / temp / sm clock / power / vram / fan）。
//!   比绑 NVML 稳：驱动升级不用重编，也不引入外部 DLL。
//! - 内存：GlobalMemoryStatusEx。
//! - CPU 占用率：GetSystemTimes 两次差分（不依赖任何服务）。
//! - 网络：GetIfTable2 汇总收发字节，按秒差分。
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Instant;

/// GPU「占用率」的第二来源：Windows 的 GPU Engine 性能计数器
/// （走 PDH，和任务管理器那一个数同源）。
///
/// 为什么要它：`nvidia-smi utilization.gpu` 在这台机器上会**明明在满载还报 0**
/// （实测 ffmpeg 的 CUDA 处理：pstate P1、2647MHz、72W，它照样回 0%，同一时刻
/// PDH 的 3D 引擎是 16%）。显卡自带小屏、任务管理器看见的都不是这个数，
/// 用户拿它们一对就是"对不上"。所以占用率改用 PDH：按引擎类型（3d / copy /
/// compute / video…）把各进程的占比加总，取最大的那一路——这正是任务管理器
/// "GPU 使用率"的口径。
struct PdhLoad {
    q: windows::Win32::System::Performance::PDH_HQUERY,
    c: windows::Win32::System::Performance::PDH_HCOUNTER,
    /// 要从总量里扣掉的进程：自己 + dwm。
    /// 自己那块是 30fps 在画挂件（实测空闲就有 17% 的 3D 引擎）；
    /// dwm 那块主要是把我们这张分层窗口合成到屏幕上（约 6%）。
    /// 这两份都是"看自己"，显卡小屏/别的工具里没有，扣掉才对得上。
    skip: Vec<u32>,
}

fn pid_of_name(exe: &str) -> Option<u32> {
    use windows::Win32::System::Diagnostics::ToolHelp::*;
    use windows::Win32::Foundation::CloseHandle;
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut found = None;
        if Process32FirstW(snap, &mut e).is_ok() {
            loop {
                let n = String::from_utf16_lossy(&e.szExeFile)
                    .trim_end_matches('\0')
                    .to_ascii_lowercase();
                if n == exe {
                    found = Some(e.th32ProcessID);
                    break;
                }
                if Process32NextW(snap, &mut e).is_err() { break; }
            }
        }
        let _ = CloseHandle(snap);
        found
    }
}

impl PdhLoad {
    fn new() -> Option<PdhLoad> {
        use windows::core::w;
        use windows::Win32::System::Performance::*;
        let dbg = std::env::var_os("XJ_PDH_LOG").is_some();
        let t0 = Instant::now();
        unsafe {
            let mut q = PDH_HQUERY::default();
            if PdhOpenQueryW(None, 0, &mut q) != 0 { return None; }
            let mut c = PDH_HCOUNTER::default();
            let rc = PdhAddCounterW(q, w!(r"\GPU Engine(*)\Utilization Percentage"), 0, &mut c);
            if dbg { eprintln!("[pdh] open+add rc={rc:#x} {}ms", t0.elapsed().as_millis()); }
            if rc != 0 {
                let _ = PdhCloseQuery(q);
                return None;
            }
            // 打底采一次：PDH 的百分比是"两次采集之间"的差值，第一次没有基准
            let _ = PdhCollectQueryData(q);
            if dbg { eprintln!("[pdh] prime {}ms", t0.elapsed().as_millis()); }
            let mut skip = vec![std::process::id()];
            if let Some(d) = pid_of_name("dwm.exe") { skip.push(d); }
            Some(PdhLoad { q, c, skip })
        }
    }

    fn read(&self) -> Option<f32> {
        use windows::Win32::System::Performance::*;
        let dbg = std::env::var_os("XJ_PDH_LOG").is_some();
        let t0 = Instant::now();
        unsafe {
            if PdhCollectQueryData(self.q) != 0 { return None; }
            if dbg { eprintln!("[pdh] collect {}ms", t0.elapsed().as_millis()); }
            let mut size: u32 = 0;
            let mut count: u32 = 0;
            let _ = PdhGetFormattedCounterArrayW(self.c, PDH_FMT_DOUBLE, &mut size, &mut count, None);
            if size == 0 || count == 0 { return None; }
            let mut buf = vec![0u64; (size as usize).div_ceil(8)];
            let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
            if PdhGetFormattedCounterArrayW(self.c, PDH_FMT_DOUBLE, &mut size, &mut count, Some(items)) != 0 {
                if dbg { eprintln!("[pdh] array failed {}ms", t0.elapsed().as_millis()); }
                return None;
            }
            let mut sum: std::collections::HashMap<String, f32> = std::collections::HashMap::new();
            for i in 0..count as usize {
                let it = &*items.add(i);
                let name = it.szName.to_string().unwrap_or_default();
                // 实例名形如 pid_1234_luid_0x…_phys_0_eng_0_engtype_3d
                let pid = name
                    .split('_')
                    .nth(1)
                    .and_then(|s| s.parse::<u32>().ok())
                    .unwrap_or(0);
                if self.skip.contains(&pid) { continue; }
                let ty = name.rsplit("engtype_").next().unwrap_or("").to_lowercase();
                let v = it.FmtValue.Anonymous.doubleValue as f32;
                if v.is_finite() && v > 0.0 {
                    *sum.entry(ty).or_insert(0.0) += v;
                }
            }
            let m = sum.values().cloned().fold(0.0f32, f32::max).min(100.0);
            if dbg { eprintln!("[pdh] read={m:.1} n={count} {}ms", t0.elapsed().as_millis()); }
            Some(m)
        }
    }
}

impl Drop for PdhLoad {
    fn drop(&mut self) {
        unsafe { let _ = windows::Win32::System::Performance::PdhCloseQuery(self.q); }
    }
}

// PDH 的查询句柄本身就是个不透明指针，在哪个线程采集都可以；
// 采集线程要搬着 Sensors 走，这里显式放开 Send/Sync
unsafe impl Send for PdhLoad {}
unsafe impl Sync for PdhLoad {}

#[derive(Default, Clone)]
pub struct Live {
    pub gpu_load: f32,
    pub gpu_power: f32,
    pub gpu_temp: f32,
    pub gpu_clock: f32,
    pub gpu_fan: f32,
    pub vram_used: f32,
    pub vram_total: f32,
    pub ram_used: f32,
    pub ram_total: f32,
    pub cpu_load: f32,
    pub cpu_power: f32,
    pub cpu_temp: f32,
    pub cpu_clock: f32,
    pub net_up: f32,
    pub net_down: f32,
    pub cpu_name: String,
}

pub struct Sensors {
    prev_idle: u64,
    prev_kernel: u64,
    prev_user: u64,
    prev_net_rx: u64,
    prev_net_tx: u64,
    last: Instant,
    last_net: Instant,
    /// 上一次真正拉起 nvidia-smi 的时刻（它比 PDH 贵得多，按 2.5s 一档跑）
    last_gpu: Instant,
    have_prev: bool,
    cpu_power: f32,
    cpu_temp: f32,
    cpu_clock: f32,
    cpu_name: String,
    gpu_load: f32,
    gpu_temp: f32,
    gpu_clock: f32,
    gpu_power: f32,
    gpu_fan: f32,
    vram_used: f32,
    vram_total: f32,
    pdh: Option<PdhLoad>,
}

impl Sensors {
    pub fn new() -> Sensors {
        Sensors {
            prev_idle: 0,
            prev_kernel: 0,
            prev_user: 0,
            prev_net_rx: 0,
            prev_net_tx: 0,
            last: Instant::now(),
            last_net: Instant::now(),
            last_gpu: Instant::now(),
            have_prev: false,
            cpu_power: 0.0,
            cpu_temp: 0.0,
            cpu_clock: 0.0,
            cpu_name: String::new(),
            gpu_load: 0.0,
            gpu_temp: 0.0,
            gpu_clock: 0.0,
            gpu_power: 0.0,
            gpu_fan: 0.0,
            vram_used: 0.0,
            vram_total: 0.0,
            pdh: PdhLoad::new(),
        }
    }

    /// 每 200~500ms 调一次即可；内部自己按需拉服务/命令行
    pub fn poll(&mut self) -> Live {
        let mut l = Live::default();
        // ---- CPU：先取占用率（本地便宜），服务数据沿用上一轮（服务 1Hz 刷新足够）
        let (idle, kernel, user) = cpu_times();
        if self.have_prev {
            let d_idle = idle.saturating_sub(self.prev_idle) as f32;
            let d_kernel = kernel.saturating_sub(self.prev_kernel) as f32;
            let d_user = user.saturating_sub(self.prev_user) as f32;
            let total = d_kernel + d_user;
            if total > 0.0 {
                l.cpu_load = ((total - d_idle) / total * 100.0).clamp(0.0, 100.0);
            }
        }
        self.prev_idle = idle;
        self.prev_kernel = kernel;
        self.prev_user = user;

        if self.last.elapsed().as_millis() >= 700 || !self.have_prev {
            if let Some((name, temp, clock, power)) = cpu_service() {
                if !name.is_empty() { self.cpu_name = name; }
                if temp > 0.0 { self.cpu_temp = temp; }
                if clock > 0.0 { self.cpu_clock = clock; }
                if power > 0.0 { self.cpu_power = power; }
            }
            // 占用率先走 PDH（任务管理器口径，和显卡自带小屏那种"真实忙"对得上）
            let mut pdh_ok = false;
            if let Some(p) = self.pdh.as_ref()
                && let Some(v) = p.read() {
                    self.gpu_load = v;
                    pdh_ok = true;
                }
            // nvidia-smi 是起子进程，一次几十毫秒；以前每 0.75s 就起一次，
            // 进程创建/退出本身吃掉一截 CPU，也可能是偶发卡顿的来源。温度/频率/
            // 功耗变化慢，2.5s 一次足够；只有 PDH 这一轮没读到数（对象不存在或
            // 采集失败）时才立刻补一次，给占用率留个备胎。
            let gpu_due = !pdh_ok || !self.have_prev
                || self.last_gpu.elapsed().as_millis() >= 2500;
            if gpu_due
                && let Some(g) = nvidia() {
                    // 显存容量/温度/频率在低功耗态可能报 N/A 或 0，遇到就留上一轮的
                    // 值（否则界面上会突然跳成 0°C / 0MHz，看着像坏了）
                    // 占用率只在 PDH 拿不到时才用 nvidia-smi 的
                    if !pdh_ok && g.0.is_finite() {
                        self.gpu_load = g.0.clamp(0.0, 100.0);
                    }
                    if g.1.is_finite() && g.1 > 0.0 { self.gpu_temp = g.1; }
                    if g.2.is_finite() && g.2 > 0.0 { self.gpu_clock = g.2; }
                    if g.3.is_finite() && g.3 > 0.0 { self.gpu_power = g.3; }
                    if g.4.is_finite() && g.4 > 0.0 { self.vram_used = g.4; }
                    if g.5.is_finite() && g.5 > 0.0 { self.vram_total = g.5; }
                    if g.6.is_finite() && g.6 > 0.0 { self.gpu_fan = g.6; }
                    self.last_gpu = Instant::now();
                }
            self.last = Instant::now();
        }
        l.cpu_load = l.cpu_load.max(0.0);
        l.gpu_load = self.gpu_load.clamp(0.0, 100.0);
        // ---- 占用率不做额外平滑：原稿 sensors.py 的 SensorHub(interval=0.75) 就是
        // 每 0.75 秒给一次窗口均值、直接上屏。之前 Rust 这边是 4Hz 采样 + EMA，
        // 数字又密又抖，手感跟 v1.1 完全不是一回事。现在采样周期已同步到 0.75s，
        // 这里就原样交出去。
        l.gpu_temp = self.gpu_temp;
        l.gpu_clock = self.gpu_clock;
        l.gpu_power = self.gpu_power;
        l.gpu_fan = self.gpu_fan;
        l.vram_used = self.vram_used;
        l.vram_total = self.vram_total;
        l.cpu_temp = self.cpu_temp;
        l.cpu_clock = self.cpu_clock;
        l.cpu_power = self.cpu_power;
        l.cpu_name = self.cpu_name.clone();
        // ---- 内存
        if let Some((used, tot)) = ram() {
            l.ram_used = used;
            l.ram_total = tot;
        }
        // ---- 网络：字节/秒。原稿（sensors.py）就是"两次采样之间的字节差 / 实际间隔秒"，
        // 之前这里漏了除以秒（`let _ = secs`），读出来的 K/s 跟采样间隔成反比，
        // 周期一短就翻几倍、也抖得厉害——玉简上那两行数字越跳越快就是这个。
        if let Some((rx, tx)) = net_bytes() {
            if self.have_prev {
                let drx = rx.saturating_sub(self.prev_net_rx) as f32;
                let dtx = tx.saturating_sub(self.prev_net_tx) as f32;
                let secs = (self.last_net.elapsed().as_secs_f32()).max(0.15);
                l.net_down = drx / secs / 1024.0;   // K/s
                l.net_up = dtx / secs / 1024.0;
            }
            self.prev_net_rx = rx;
            self.prev_net_tx = tx;
            // 基准时间必须跟 prev_net_* 成对更新：以前它在 if 之外无条件刷新，
            // 某次 net_bytes() 返回 None 之后，下一次的秒数只覆盖后半段、字节差
            // 却跨了两段，瞬时速率会虚高一大截。
            self.last_net = Instant::now();
        }
        self.have_prev = true;
        l
    }
}

/// 127.0.0.1:8099 的极简 HTTP GET（服务只回一行 JSON，不值得为它加一个 HTTP 客户端）
fn cpu_service() -> Option<(String, f32, f32, f32)> {
    let mut s = TcpStream::connect_timeout(
        &"127.0.0.1:8099".parse().ok()?, std::time::Duration::from_millis(400)).ok()?;
    s.set_read_timeout(Some(std::time::Duration::from_millis(600))).ok()?;
    s.write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").ok()?;
    let mut buf = Vec::new();
    let _ = s.read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf).to_string();
    let body = text.split("\r\n\r\n").nth(1).unwrap_or("");
    let name = json_str(body, "cpu");
    let temp = json_num(body, "temp");
    let clock = json_num(body, "clock");
    let power = json_num(body, "power");
    Some((name, temp, clock, power))
}

/// 从 8099 回来的一行 JSON 里按字段捞数。
///
/// 不能指望服务端的 JSON 一定合法：老版本把 `ts` 写成裸的 HHmmss（`000946`），
/// 严格解析会整条失败，CPU 温度/频率/功耗就全成了 0。这里按字段各自捞数，
/// 遇到前导 0 的裸数也知道那是个整数。
fn json_num(body: &str, key: &str) -> f32 {
    let pat = format!("\"{}\":", key);
    let mut at = 0usize;
    while let Some(i) = body[at..].find(&pat) {
        let start = at + i + pat.len();
        let rest = body[start..].trim_start();
        let mut n = String::new();
        for ch in rest.chars() {
            if ch.is_ascii_digit() || ch == '.' || ch == '-' { n.push(ch); } else { break; }
        }
        // 整数部分的前导 0 要去掉（`000946` → `946`）；带小数点的原样交给 parse
        let t = if n.contains('.') { n.clone() } else { n.trim_start_matches('0').to_string() };
        let t = if t.is_empty() { "0".to_string() } else { t };
        if let Ok(v) = t.parse::<f32>() { return v; }
        at = start;
    }
    0.0
}

/// 同一条 JSON 里取字符串字段（CPU 型号用）
fn json_str(body: &str, key: &str) -> String {
    let pat = format!("\"{}\":\"", key);
    match body.find(&pat) {
        Some(i) => body[i + pat.len()..].split('"').next().unwrap_or("").to_string(),
        None => String::new(),
    }
}

/// nvidia-smi → (load%, temp°C, sm clock MHz, power W, vram used MB, vram total MB, fan%)
fn nvidia() -> Option<(f32, f32, f32, f32, f32, f32, f32)> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    let out = Command::new("nvidia-smi")
        .args(["--query-gpu=utilization.gpu,temperature.gpu,clocks.sm,power.draw,memory.used,memory.total,fan.speed",
               "--format=csv,noheader,nounits"])
        .creation_flags(0x0800_0000)   // CREATE_NO_WINDOW：不闪黑框
        .output()
        .ok()?;
    if !out.status.success() { return None; }
    let line = String::from_utf8_lossy(&out.stdout);
    let row: Vec<f32> = line
        .lines()
        .next()?
        .split(',')
        // 低功耗/无负载时 nvidia-smi 会回 "N/A"，以前当成 0.0 —— 于是占用率
        // 时不时"啪"地掉到 0 再弹回来，界面上就是一下一下的抽搐。
        // 这里把解析不了的字段记成 NaN，上层按"未知就沿用上一轮"处理。
        .map(|t| t.trim().parse::<f32>().unwrap_or(f32::NAN))
        .collect();
    if row.len() < 7 { return None; }
    Some((row[0], row[1], row[2], row[3], row[4], row[5], row[6]))
}

fn ram() -> Option<(f32, f32)> {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    unsafe {
        let mut m = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        GlobalMemoryStatusEx(&mut m).ok()?;
        // 返回 MB（原稿 _fr_storage 用 MB 除以 1024 显示成 G）
        Some((((m.ullTotalPhys - m.ullAvailPhys) as f64 / 1048576.0) as f32,
              (m.ullTotalPhys as f64 / 1048576.0) as f32))
    }
}

fn cpu_times() -> (u64, u64, u64) {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::GetSystemTimes;
    let f = |ft: FILETIME| -> u64 { ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64 };
    unsafe {
        let mut idle = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        if GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).is_err() {
            return (0, 0, 0);
        }
        (f(idle), f(kernel), f(user))
    }
}

fn net_bytes() -> Option<(u64, u64)> {
    use windows::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_TABLE2};
    unsafe {
        let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
        if GetIfTable2(&mut table).is_err() || table.is_null() { return None; }
        let n = (*table).NumEntries as usize;
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), n);
        let mut rx: u64 = 0;
        let mut tx: u64 = 0;
        for r in rows {
            // 只算物理以太网/WiFi（IF_TYPE_ETHERNET_CSMACD=6、IEEE80211=71），跳过回环/虚拟
            if r.Type != 6 && r.Type != 71 { continue; }
            if r.OperStatus.0 != 1 { continue; }   // IfOperStatusUp
            rx += r.InOctets;
            tx += r.OutOctets;
        }
        FreeMibTable(table as *const _);
        Some((rx, tx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // 真实响应体（2026-12-15 从本机 8099 抓到的那一条）
    const LIVE: &str = r#"{"cpu":"AMD Ryzen 9 9950X","temp":56.75,"clock":102.0,"power":46.24,"ready":true,"ts":63932928089}"#;
    // 老版本服务：ts 是裸的 HHmmss，严格 JSON 解析会整条崩
    const OLD: &str = r#"{"cpu":"AMD Ryzen 9 9950X","temp":56.75,"clock":102.0,"power":46.24,"ready":true,"ts":000946}"#;

    #[test]
    fn json_num_reads_current_body() {
        assert_eq!(json_num(LIVE, "temp"), 56.75);
        assert_eq!(json_num(LIVE, "clock"), 102.0);
        assert_eq!(json_num(LIVE, "power"), 46.24);
    }

    #[test]
    fn json_num_survives_bare_hhmmss() {
        // 回归：这一条曾经把整行解析带崩，温度/频率/功耗全变 0
        assert_eq!(json_num(OLD, "temp"), 56.75);
        assert_eq!(json_num(OLD, "clock"), 102.0);
    }

    #[test]
    fn json_num_leading_zero_integer() {
        assert_eq!(json_num(OLD, "ts"), 946.0);   // 000946 → 946，不是 0
        assert_eq!(json_num(r#"{"ts":0}"#, "ts"), 0.0);
    }

    #[test]
    fn json_num_missing_key_is_zero() {
        assert_eq!(json_num(LIVE, "nope"), 0.0);
        assert_eq!(json_num("", "temp"), 0.0);
    }

    #[test]
    fn json_num_negative_and_fraction() {
        assert_eq!(json_num(r#"{"v":-12.5}"#, "v"), -12.5);
        assert_eq!(json_num(r#"{"v": 7}"#, "v"), 7.0);       // 冒号后有空格
    }

    #[test]
    fn json_str_reads_cpu_name() {
        assert_eq!(json_str(LIVE, "cpu"), "AMD Ryzen 9 9950X");
        assert_eq!(json_str(LIVE, "missing"), "");
    }
}
