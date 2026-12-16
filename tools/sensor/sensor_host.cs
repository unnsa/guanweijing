// 观微镜传感器服务（内部服务名沿用 XuanJianSensor，兼容旧版升级）
// 用 LibreHardwareMonitor 的底层库直接读 CPU 传感器，自己不建任何窗口、托盘。
// 以 LocalSystem 身份由服务管理器在开机时拉起，因此：
//   * 不弹 UAC（服务启动不需要授权）
//   * 不出现在桌面（session 0）
//   * 任务管理器里只有"观微镜传感器.exe"，没有 LibreHardwareMonitor
// 对外只暴露 127.0.0.1:8099 一个极简 JSON 接口，供观微镜挂件轮询。
//
// 编译（构建脚本调用）：
//   csc /target:winexe /out:观微镜传感器.exe /win32icon:app_icon.ico
//       /r:LibreHardwareMonitorLib.dll sensor_host.cs

using System;
using System.Globalization;
using System.Net;
using System.Net.Sockets;
using System.ServiceProcess;
using System.Text;
using System.Threading;
using LibreHardwareMonitor.Hardware;

internal static class Sensors
{
    private static readonly object Sync = new object();
    private static Computer _pc;
    private static bool _opened;
    private static string _cpuName = "";

    // 最近一次采样结果；null 表示该项没读到
    private static double? _temp;
    private static double? _clock;
    private static double? _power;

    public static void Open()
    {
        try
        {
            _pc = new Computer();
            _pc.IsCpuEnabled = true;
            _pc.Open();
            _opened = true;
        }
        catch (Exception)
        {
            _opened = false;
            _pc = null;
        }
    }

    public static void Close()
    {
        try { if (_pc != null) _pc.Close(); } catch (Exception) { }
        _pc = null;
        _opened = false;
    }

    public static bool Ready { get { return _opened; } }

    /// <summary>采样一次。返回 false 表示这次没拿到任何值（多半是没有驱动权限）。</summary>
    public static bool Sample()
    {
        if (!_opened || _pc == null) return false;
        double? temp = null, clock = null, power = null;
        string name = _cpuName;
        try
        {
            foreach (IHardware hw in _pc.Hardware)
            {
                if (hw.HardwareType != HardwareType.Cpu) continue;
                if (name.Length == 0) name = hw.Name;
                int bestRank = 99;
                Collect(hw, ref temp, ref clock, ref power, ref bestRank);
            }
        }
        catch (Exception)
        {
            return false;
        }

        lock (Sync)
        {
            if (name.Length > 0) _cpuName = name;
            _temp = temp;
            _clock = clock;
            _power = power;
            return temp != null || clock != null || power != null;
        }
    }

    private static void Collect(IHardware hw, ref double? temp, ref double? clock,
                                ref double? power, ref int bestRank)
    {
        hw.Update();
        foreach (ISensor s in hw.Sensors)
        {
            if (s.Value == null) continue;
            double v = s.Value.Value;
            string n = (s.Name ?? "").ToLowerInvariant();

            if (s.SensorType == SensorType.Temperature && v > 0)
            {
                int rank = TempRank(n);
                if (rank < bestRank)
                {
                    bestRank = rank;
                    temp = v;
                }
            }
            else if (s.SensorType == SensorType.Clock && v > 0 && n.Contains("average"))
            {
                clock = v;          // 全核平均，跟其他监控软件报的数一致
            }
            else if (s.SensorType == SensorType.Power && v > 0 && n.Contains("package"))
            {
                power = v;          // 封装功耗，单核 SMU 值加不齐
            }
        }
        foreach (IHardware sub in hw.SubHardware) Collect(sub, ref temp, ref clock, ref power, ref bestRank);
    }

    // Tctl/Tdie 最贴近封装温度，其次 Package，CCD 最大值只作兜底（它比 Tctl 低几度）
    private static int TempRank(string n)
    {
        if (n.Contains("tctl/tdie")) return 0;
        if (n.Contains("package")) return 1;
        if (n.Contains("tdie")) return 2;
        if (n.Contains("ccd")) return 3;
        return 4;
    }

    public static string Json()
    {
        lock (Sync)
        {
            var sb = new StringBuilder(160);
            sb.Append("{\"cpu\":\"").Append(Escape(_cpuName)).Append("\"");
            sb.Append(",\"temp\":").Append(Num(_temp));
            sb.Append(",\"clock\":").Append(Num(_clock));
            sb.Append(",\"power\":").Append(Num(_power));
            sb.Append(",\"ready\":").Append(_opened ? "true" : "false");
            sb.Append(",\"ts\":").Append(DateTime.UtcNow.Ticks / 10000000L);   // 纪元秒：整数、合法 JSON
            sb.Append("}");
            return sb.ToString();
        }
    }

    private static string Num(double? v)
    {
        if (!v.HasValue) return "null";
        return v.Value.ToString("0.0#", CultureInfo.InvariantCulture);
    }

    private static string Escape(string s)
    {
        if (string.IsNullOrEmpty(s)) return "";
        return s.Replace("\\", "\\\\").Replace("\"", "\\\"");
    }
}

internal sealed class SensorService : ServiceBase
{
    private Thread _worker;
    private volatile bool _stop;

    public SensorService()
    {
        ServiceName = "XuanJianSensor";
        CanStop = true;
        CanShutdown = true;
        AutoLog = false;
    }

    protected override void OnStart(string[] args)
    {
        _stop = false;
        HttpServer.Start();
        _worker = new Thread(Loop);
        _worker.IsBackground = true;
        _worker.Start();
    }

    protected override void OnStop()
    {
        _stop = true;
        try { if (_worker != null) _worker.Join(3000); } catch (Exception) { }
        Sensors.Close();
    }

    private void Loop()
    {
        Sensors.Open();
        while (!_stop)
        {
            Sensors.Sample();
            Thread.Sleep(500);
        }
    }
}

internal static class Program
{
    private static void Main(string[] args)
    {
        if (args.Length > 0 && (args[0] == "--console" || args[0] == "--console-json"))
        {
            RunConsole(args[0] == "--console-json");
            return;
        }
        ServiceBase.Run(new SensorService());
    }

    // 开发/联调用：前台跑，不注册服务。--console 打印传感器，--console-json 起同样的 HTTP 口
    private static void RunConsole(bool serve)
    {
        Sensors.Open();
        if (serve)
        {
            HttpServer.Start();
            while (true) { Sensors.Sample(); Thread.Sleep(500); }
        }
        for (int i = 0; i < 3; i++)
        {
            Sensors.Sample();
            Console.WriteLine(Sensors.Json());
            Thread.Sleep(800);
        }
    }
}

internal static class HttpServer
{
    private static TcpListener _listener;

    public const int Port = 8099;

    public static void Start()
    {
        _listener = new TcpListener(IPAddress.Loopback, Port);
        _listener.Start();
        var t = new Thread(AcceptLoop);
        t.IsBackground = true;
        t.Start();
    }

    private static void AcceptLoop()
    {
        while (true)
        {
            try
            {
                TcpClient client = _listener.AcceptTcpClient();
                ThreadPool.QueueUserWorkItem(Handle, client);
            }
            catch (Exception)
            {
                Thread.Sleep(200);
            }
        }
    }

    private static void Handle(object state)
    {
        TcpClient client = (TcpClient)state;
        try
        {
            client.ReceiveTimeout = 1500;
            NetworkStream ns = client.GetStream();
            byte[] buf = new byte[1024];
            try { ns.Read(buf, 0, buf.Length); } catch (Exception) { }

            byte[] body = Encoding.UTF8.GetBytes(Sensors.Json());
            string head = "HTTP/1.1 200 OK\r\n"
                        + "Content-Type: application/json; charset=utf-8\r\n"
                        + "Content-Length: " + body.Length.ToString(CultureInfo.InvariantCulture) + "\r\n"
                        + "Cache-Control: no-store\r\n"
                        + "Connection: close\r\n\r\n";
            byte[] headBytes = Encoding.ASCII.GetBytes(head);
            ns.Write(headBytes, 0, headBytes.Length);
            ns.Write(body, 0, body.Length);
            ns.Flush();
        }
        catch (Exception) { }
        finally
        {
            try { client.Close(); } catch (Exception) { }
        }
    }
}
