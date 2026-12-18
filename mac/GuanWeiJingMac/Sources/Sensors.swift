import Foundation
import Darwin
import IOKit
import IOKit.ps
import QuartzCore

struct SensorSnapshot {
    var cpu: Double = 0
    var ramUsedGB: Double = 0
    var ramTotalGB: Double = 0
    var gpu: Double? = nil
    var gpuMemUsedGB: Double? = nil
    var netDownKB: Double = 0
    var netUpKB: Double = 0
    var battery: Int? = nil
    var batteryCharging: Bool = false
}

final class Sensors {
    private var prevCPU: (busy: UInt64, total: UInt64)?
    private var prevNet: (down: UInt64, up: UInt64, ts: CFTimeInterval)?

    private let excludedPrefixes = ["lo", "utun", "awdl", "llw", "bridge"]

    func sample() -> SensorSnapshot {
        var s = SensorSnapshot()
        s.cpu = sampleCPU()
        let (used, total) = sampleRAM()
        s.ramUsedGB = used
        s.ramTotalGB = total
        s.gpu = sampleGPU()
        s.gpuMemUsedGB = sampleGPUMemory()
        let (dn, up) = sampleNetwork()
        s.netDownKB = dn
        s.netUpKB = up
        if let b = sampleBattery() {
            s.battery = b.level
            s.batteryCharging = b.charging
        }
        return s
    }

    // MARK: - CPU

    private func sampleCPU() -> Double {
        var info = host_cpu_load_info_data_t()
        var count = mach_msg_type_number_t(MemoryLayout<host_cpu_load_info_data_t>.size / MemoryLayout<integer_t>.size)
        let kr = withUnsafeMutablePointer(to: &info) {
            $0.withMemoryRebound(to: integer_t.self, capacity: Int(count)) {
                host_statistics(mach_host_self(), HOST_CPU_LOAD_INFO, $0, &count)
            }
        }
        guard kr == KERN_SUCCESS else { return 0 }
        let ticks = info.cpu_ticks
        let user = UInt64(ticks.0)
        let sys = UInt64(ticks.1)
        let idle = UInt64(ticks.2)
        let nice = UInt64(ticks.3)
        let busy = user + sys + nice
        let total = busy + idle
        defer { prevCPU = (busy, total) }
        guard let prev = prevCPU, total > prev.total else { return 0 }
        let db = Double(busy &- prev.busy)
        let dt = Double(total &- prev.total)
        guard dt > 0 else { return 0 }
        return max(0, min(100, db / dt * 100))
    }

    // MARK: - RAM

    private func sampleRAM() -> (Double, Double) {
        let total = Double(ProcessInfo.processInfo.physicalMemory) / 1_073_741_824.0
        var stats = vm_statistics64_data_t()
        var count = mach_msg_type_number_t(MemoryLayout<vm_statistics64_data_t>.size / MemoryLayout<integer_t>.size)
        let kr = withUnsafeMutablePointer(to: &stats) {
            $0.withMemoryRebound(to: integer_t.self, capacity: Int(count)) {
                host_statistics64(mach_host_self(), HOST_VM_INFO64, $0, &count)
            }
        }
        guard kr == KERN_SUCCESS else { return (0, total) }
        var pageSize: vm_size_t = 0
        host_page_size(mach_host_self(), &pageSize)
        let pages = UInt64(stats.internal_page_count) + UInt64(stats.wire_count) + UInt64(stats.compressor_page_count)
        let used = Double(pages) * Double(pageSize) / 1_073_741_824.0
        return (max(0, min(used, total)), total)
    }

    // MARK: - GPU

    private func sampleGPU() -> Double? {
        guard let perf = samplePerformanceStats() else { return nil }
        for key in ["Device Utilization %", "GPU Activity(%)", "GPU Busy", "Renderer Utilization %"] {
            if let v = perf[key] as? NSNumber { return v.doubleValue }
            if let v = perf[key] as? Double { return v }
            if let v = perf[key] as? Int { return Double(v) }
        }
        return nil
    }

    private func sampleGPUMemory() -> Double? {
        guard let perf = samplePerformanceStats() else { return nil }
        for key in ["In use system memory", "vramUsedBytes", "VRAM Used"] {
            if let v = perf[key] as? NSNumber {
                let d = v.doubleValue
                return d > 1_000_000 ? d / 1_073_741_824.0 : d / 1_048_576.0
            }
            if let v = perf[key] as? Int {
                let d = Double(v)
                return d > 1_000_000 ? d / 1_073_741_824.0 : d / 1_048_576.0
            }
        }
        return nil
    }

    private func samplePerformanceStats() -> [String: Any]? {
        var iter: io_iterator_t = 0
        let kr = IOServiceGetMatchingServices(kIOMainPortDefault, IOServiceMatching("IOAccelerator"), &iter)
        guard kr == KERN_SUCCESS else { return nil }
        defer { IOObjectRelease(iter) }

        while true {
            let service = IOIteratorNext(iter)
            if service == 0 { break }
            defer { IOObjectRelease(service) }
            var propsRef: Unmanaged<CFMutableDictionary>?
            if IORegistryEntryCreateCFProperties(service, &propsRef, kCFAllocatorDefault, 0) == KERN_SUCCESS,
               let dict = propsRef?.takeRetainedValue() as? [String: Any] {
                if let perf = dict["PerformanceStatistics"] as? [String: Any] {
                    return perf
                }
            }
        }
        return nil
    }

    // MARK: - Network (64-bit counters via NET_RT_IFLIST2)

    private func sampleNetwork() -> (Double, Double) {
        var mib: [Int32] = [CTL_NET, PF_ROUTE, 0, 0, NET_RT_IFLIST2, 0]
        var len: Int = 0
        guard sysctl(&mib, u_int(mib.count), nil, &len, nil, 0) == 0, len > 0 else {
            return (0, 0)
        }
        var buf = [UInt8](repeating: 0, count: len)
        guard sysctl(&mib, u_int(mib.count), &buf, &len, nil, 0) == 0 else {
            return (0, 0)
        }

        var totalDown: UInt64 = 0
        var totalUp: UInt64 = 0
        buf.withUnsafeBytes { rawBuf in
            guard let base = rawBuf.baseAddress else { return }
            var offset = 0
            while offset + MemoryLayout<if_msghdr>.size <= len {
                let ptr = base.advanced(by: offset)
                let ifm = ptr.assumingMemoryBound(to: if_msghdr.self).pointee
                let msgLen = Int(ifm.ifm_msglen)
                if msgLen <= 0 { break }

                if Int32(ifm.ifm_type) == RTM_IFINFO2 && offset + MemoryLayout<if_msghdr2>.size <= len {
                    let if2 = ptr.assumingMemoryBound(to: if_msghdr2.self).pointee
                    let idx = UInt32(if2.ifm_index)
                    var nameBuf = [CChar](repeating: 0, count: Int(IF_NAMESIZE) + 1)
                    if if_indextoname(idx, &nameBuf) != nil {
                        let name = String(cString: nameBuf)
                        let excluded = excludedPrefixes.contains { name.hasPrefix($0) }
                        let included = name.hasPrefix("en") || name.hasPrefix("pdp_ip")
                        if included && !excluded {
                            totalDown &+= if2.ifm_data.ifi_ibytes
                            totalUp &+= if2.ifm_data.ifi_obytes
                        }
                    }
                }
                offset += msgLen
            }
        }

        let now = CACurrentMediaTime()
        defer { prevNet = (totalDown, totalUp, now) }
        guard let prev = prevNet else { return (0, 0) }
        let dt = max(0.05, now - prev.ts)
        let down = totalDown >= prev.down ? Double(totalDown - prev.down) / 1024.0 / dt : 0
        let up = totalUp >= prev.up ? Double(totalUp - prev.up) / 1024.0 / dt : 0
        return (down, up)
    }

    // MARK: - Battery

    private func sampleBattery() -> (level: Int, charging: Bool)? {
        guard let snapshot = IOPSCopyPowerSourcesInfo()?.takeRetainedValue(),
              let list = IOPSCopyPowerSourcesList(snapshot)?.takeRetainedValue() as? [CFTypeRef] else {
            return nil
        }
        for ps in list {
            guard let desc = IOPSGetPowerSourceDescription(snapshot, ps)?.takeUnretainedValue() as? [String: Any] else { continue }
            let type = desc[kIOPSTypeKey] as? String
            if type == kIOPSInternalBatteryType {
                let cur = desc[kIOPSCurrentCapacityKey] as? Int ?? 0
                let maxC = desc[kIOPSMaxCapacityKey] as? Int ?? 100
                let charging = (desc[kIOPSIsChargingKey] as? Bool) ?? false
                let pct = maxC > 0 ? Int((Double(cur) / Double(maxC) * 100.0).rounded()) : cur
                return (max(0, min(100, pct)), charging)
            }
        }
        return nil
    }
}