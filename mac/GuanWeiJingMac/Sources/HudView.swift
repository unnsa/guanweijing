import AppKit
import CoreGraphics
import ImageIO
import QuartzCore

private let UI_SCALE: CGFloat = 0.25 // 1 设计单位 = 0.25 屏幕点（1440 设计宽 ≈ 360 点宽）

private func u(_ v: CGFloat) -> CGFloat { (v * 6.0).rounded() }
private func uv(_ v: CGFloat) -> CGFloat { (v * 5.664).rounded() }

private func rgb(_ r: CGFloat, _ g: CGFloat, _ b: CGFloat, _ a: CGFloat = 1) -> CGColor {
    CGColor(colorSpace: CGColorSpaceCreateDeviceRGB(), components: [r / 255.0, g / 255.0, b / 255.0, a])!
}

private func nsColor(_ r: CGFloat, _ g: CGFloat, _ b: CGFloat, _ a: CGFloat = 1) -> NSColor {
    NSColor(calibratedRed: r / 255.0, green: g / 255.0, blue: b / 255.0, alpha: a)
}

private func loadCGImage(_ url: URL) -> CGImage? {
    guard let src = CGImageSourceCreateWithURL(url as CFURL, nil) else { return nil }
    return CGImageSourceCreateImageAtIndex(src, 0, nil)
}

private func resizedImage(_ image: CGImage, height: Int) -> CGImage? {
    let ratio = CGFloat(image.width) / CGFloat(image.height)
    let w = max(1, Int((CGFloat(height) * ratio).rounded()))
    let h = max(1, height)
    guard let ctx = CGContext(data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: w * 4,
                              space: CGColorSpaceCreateDeviceRGB(),
                              bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { return nil }
    ctx.interpolationQuality = .high
    ctx.draw(image, in: CGRect(x: 0, y: 0, width: w, height: h))
    return ctx.makeImage()
}

private func makeGlowImage() -> CGImage? {
    let size = 160
    guard let ctx = CGContext(data: nil, width: size, height: size, bitsPerComponent: 8, bytesPerRow: size * 4,
                              space: CGColorSpaceCreateDeviceRGB(),
                              bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { return nil }
    let cs = CGColorSpaceCreateDeviceRGB()
    let center = CGPoint(x: CGFloat(size) / 2, y: CGFloat(size) / 2)
    let colors = [rgb(255, 228, 150, 0.60), rgb(255, 224, 140, 0.30), rgb(255, 220, 130, 0.0)] as CFArray
    guard let grad = CGGradient(colorsSpace: cs, colors: colors, locations: [0, 0.55, 1]) else { return nil }
    ctx.drawRadialGradient(grad, startCenter: center, startRadius: 0,
                           endCenter: center, endRadius: CGFloat(size) / 2, options: [])
    return ctx.makeImage()
}

private func makeRadialSprite(size: Int, colors: [(CGFloat, CGFloat, CGFloat, CGFloat)]) -> CGImage? {
    guard let ctx = CGContext(data: nil, width: size, height: size, bitsPerComponent: 8, bytesPerRow: size * 4,
                              space: CGColorSpaceCreateDeviceRGB(),
                              bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { return nil }
    let cs = CGColorSpaceCreateDeviceRGB()
    let mid = CGPoint(x: CGFloat(size) / 2, y: CGFloat(size) / 2)
    let cgColors = colors.map { rgb($0.0, $0.1, $0.2, $0.3) as CFTypeRef } as CFArray
    guard let grad = CGGradient(colorsSpace: cs, colors: cgColors,
                                locations: [0, 0.5, 0.82, 1]) else { return nil }
    ctx.drawRadialGradient(grad, startCenter: mid, startRadius: 0,
                           endCenter: mid, endRadius: CGFloat(size) / 2, options: [])
    return ctx.makeImage()
}

private func makeRayBurstImage() -> CGImage? {
    let size = 320
    guard let ctx = CGContext(data: nil, width: size, height: size, bitsPerComponent: 8, bytesPerRow: size * 4,
                              space: CGColorSpaceCreateDeviceRGB(),
                              bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { return nil }
    let cs = CGPoint(x: 160, y: 160)
    ctx.setLineCap(.round)
    for i in 0..<12 {
        let a = CGFloat(i) * 2 * .pi / 12
        let r0: CGFloat = 55
        let r1: CGFloat = (i % 2 == 0) ? 148 : 110
        let ca = cos(a), sa = 0.9 * sin(a)
        ctx.setStrokeColor(i % 2 == 0 ? rgb(255, 232, 150, 0.34) : rgb(255, 232, 150, 0.24))
        ctx.setLineWidth(i % 2 == 0 ? 2.6 : 1.8)
        ctx.beginPath()
        ctx.move(to: CGPoint(x: cs.x + r0 * ca, y: cs.y + r0 * sa))
        ctx.addLine(to: CGPoint(x: cs.x + r1 * ca, y: cs.y + r1 * sa))
        ctx.strokePath()
    }
    return ctx.makeImage()
}

private func makeBugStreakImage() -> CGImage? {
    let w = 48, h = 16
    guard let ctx = CGContext(data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: w * 4,
                              space: CGColorSpaceCreateDeviceRGB(),
                              bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { return nil }
    let cs = CGColorSpaceCreateDeviceRGB()
    let colors = [rgb(255, 235, 170, 0.0), rgb(255, 228, 150, 0.65), rgb(255, 235, 170, 0.0)] as CFArray
    if let grad = CGGradient(colorsSpace: cs, colors: colors, locations: [0, 0.5, 1]) {
        ctx.drawLinearGradient(grad, start: CGPoint(x: 0, y: 8), end: CGPoint(x: 48, y: 8), options: [])
    }
    return ctx.makeImage()
}

final class HudAssets {
    let baby: CGImage?
    let woodBaby: CGImage?
    let sword: CGImage?
    let slip: CGImage?
    let bottle: CGImage?
    let pouch: CGImage?
    let glow: CGImage?
    let bit: CGImage?
    let bugDot: CGImage?
    let bugStreak: CGImage?
    let rayBurst: CGImage?

    init() {
        let root = Bundle.main.resourceURL?.appendingPathComponent("assets")
        func img(_ rel: String) -> CGImage? {
            guard let root else { return nil }
            return loadCGImage(root.appendingPathComponent(rel))
        }
        baby = img("gen/baby_cut.png").flatMap { resizedImage($0, height: 150) }
        woodBaby = img("gen/wood_baby_cut.png").flatMap { resizedImage($0, height: 150) }
        sword = img("gen/sword_cut.png").flatMap { resizedImage($0, height: 120) }
        slip = img("gen/jade_slip_cut.png").flatMap { resizedImage($0, height: 170) }
        bottle = img("gen/bottle_cut.png").flatMap { resizedImage($0, height: 150) }
        pouch = img("gen/pouch_cut.png").flatMap { resizedImage($0, height: 140) }
        glow = makeGlowImage()
        bit = makeRadialSprite(size: 12, colors: [
            (150, 220, 190, 0.0), (150, 220, 190, 0.9), (150, 220, 190, 0.35), (150, 220, 190, 0.0)
        ])
        bugDot = makeRadialSprite(size: 16, colors: [
            (255, 242, 200, 0.0), (255, 242, 200, 1.0), (255, 205, 110, 0.45), (255, 190, 80, 0.0)
        ])
        bugStreak = makeBugStreakImage()
        rayBurst = makeRayBurstImage()
    }
}

enum HudGroup: String, CaseIterable {
    case clock, net, gpu, cpu, vram, ram

    var title: String {
        switch self {
        case .clock: return "时辰"
        case .net: return "网速"
        case .gpu: return "GPU"
        case .cpu: return "CPU"
        case .vram: return "显存"
        case .ram: return "内存"
        }
    }

    /// 命中/高亮区域（相对组中心的屏幕点偏移）
    var hitRect: CGRect {
        switch self {
        case .clock: return CGRect(x: -84, y: -26, width: 168, height: 52)
        case .net: return CGRect(x: -58, y: -58, width: 116, height: 116)
        case .gpu, .cpu: return CGRect(x: -62, y: -56, width: 124, height: 152)
        case .vram, .ram: return CGRect(x: -56, y: -58, width: 112, height: 152)
        }
    }
}

final class HudView: NSView {
    private let assets = HudAssets()
    private let canvas: HudCanvasView

    var snap: SensorSnapshot {
        get { canvas.snap }
        set { canvas.snap = newValue }
    }
    var time: CFTimeInterval { canvas.time }
    var editMode: Bool {
        get { canvas.editMode }
        set {
            canvas.editMode = newValue
            syncCanvasFrame()
            canvas.needsDisplay = true
        }
    }

    override var isFlipped: Bool { true }
    override var mouseDownCanMoveWindow: Bool { false }

    override init(frame frameRect: NSRect) {
        canvas = HudCanvasView(frame: frameRect, assets: assets)
        super.init(frame: frameRect)
        self.wantsLayer = false

        canvas.onContentChanged = { [weak self] in self?.syncCanvasFrame() }
        canvas.frame = bounds
        addSubview(canvas)
    }

    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func layout() {
        super.layout()
        canvas.configureLayout(for: bounds.size)
        syncCanvasFrame()
    }

    /// 平时画布只包住所有模块的包围盒（很小，省 CPU）；编辑布局时才铺满整屏方便拖动和显示提示。
    private func syncCanvasFrame() {
        guard bounds.width > 10, bounds.height > 10 else { return }
        let target: CGRect
        if canvas.editMode || !canvas.hasLayout {
            target = bounds
        } else {
            let c = canvas.contentBounds.intersection(bounds)
            target = c.isNull ? bounds : c
        }
        if canvas.frame != target {
            canvas.frame = target
            canvas.needsDisplay = true
        }
    }

    func advance(_ now: CFTimeInterval) {
        canvas.advance(now)
    }

    func resetLayout() {
        canvas.resetLayout()
    }

    var debugCanvasFrame: CGRect { canvas.frame }

    /// 生成预览图：实际窗口背景透明；预览图铺一层深色底只为看清透明下的元素。
    func makeSnapshotImage() -> CGImage? {
        guard bounds.width > 10, bounds.height > 10 else { return nil }
        let crop = canvas.previewBounds.insetBy(dx: -24, dy: -24)
        let w = max(120, crop.width), h = max(120, crop.height)
        let scale: CGFloat = 2.0
        let pxW = Int(ceil(w * scale)), pxH = Int(ceil(h * scale))
        guard let ctx = CGContext(data: nil, width: pxW, height: pxH, bitsPerComponent: 8, bytesPerRow: pxW * 4,
                                  space: CGColorSpaceCreateDeviceRGB(),
                                  bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { return nil }
        ctx.interpolationQuality = .high

        ctx.translateBy(x: 0, y: CGFloat(pxH))
        ctx.scaleBy(x: scale, y: -scale)
        ctx.translateBy(x: -crop.minX, y: -crop.minY)

        // 预览底色（仅预览用，不是应用窗口的一部分）
        let colors = [rgb(34, 48, 52), rgb(22, 30, 36)] as CFArray
        if let grad = CGGradient(colorsSpace: CGColorSpaceCreateDeviceRGB(), colors: colors, locations: [0, 1]) {
            ctx.drawLinearGradient(grad, start: CGPoint(x: crop.midX, y: crop.minY),
                                   end: CGPoint(x: crop.midX, y: crop.maxY), options: [])
        }

        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = NSGraphicsContext(cgContext: ctx, flipped: true)
        canvas.drawDynamic(ctx, forSnapshot: true)
        NSGraphicsContext.restoreGraphicsState()
        return ctx.makeImage()
    }
}

final class HudCanvasView: NSView {
    var snap = SensorSnapshot() {
        didSet { rebuildSnapCaches() }
    }
    var time: CFTimeInterval = 0
    var editMode = false {
        didSet { needsDisplay = true }
    }

    var onContentChanged: (() -> Void)?
    private let assets: HudAssets
    private var lastTick: CFTimeInterval?
    private var didInitSmooth = false
    private var gpuSmooth: CGFloat = 0
    private var cpuSmooth: CGFloat = 0
    private var spinDeg: CGFloat = 0
    private var lastClockKey = -1

    // 布局（屏幕点坐标，相对主屏左上角）
    private var positions: [HudGroup: CGPoint] = [:]
    private var layoutSize = CGSize.zero
    private var dragGroup: HudGroup?
    private var dragOffset = CGPoint.zero

    private var clockImage: CGImage?
    private var slipBlock: CGImage?
    private var gpuLoadBlock: CGImage?
    private var cpuLoadBlock: CGImage?
    private var gpuMemBlock: CGImage?
    private var ramBlock: CGImage?
    private var vramLabel: CGImage?
    private var ramLabel: CGImage?

    override var isFlipped: Bool { true }
    override var isOpaque: Bool { false }
    override var mouseDownCanMoveWindow: Bool { false }
    override var acceptsFirstResponder: Bool { true }

    init(frame frameRect: NSRect, assets: HudAssets) {
        self.assets = assets
        super.init(frame: frameRect)
        wantsLayer = true
        layer?.backgroundColor = NSColor.clear.cgColor
        rebuildClockCache()
        rebuildSnapCaches()
    }

    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    var hasLayout: Bool { !positions.isEmpty }

    private var layoutKey: String {
        "hudLayout_\(Int(layoutSize.width))x\(Int(layoutSize.height))"
    }

    private func defaultPositions(for size: CGSize) -> [HudGroup: CGPoint] {
        let panelW: CGFloat = 360, panelH: CGFloat = 640
        let ox = max(12, size.width - panelW - 24)
        let oy = max(12, (size.height - panelH) / 2)
        return [
            .clock: CGPoint(x: ox + 82.5, y: oy + 34),
            .net: CGPoint(x: ox + 283.5, y: oy + 62),
            .gpu: CGPoint(x: ox + 78, y: oy + 170),
            .cpu: CGPoint(x: ox + 282, y: oy + 170),
            .vram: CGPoint(x: ox + 77.4, y: oy + 531),
            .ram: CGPoint(x: ox + 282.6, y: oy + 531),
        ]
    }

    func configureLayout(for size: CGSize) {
        guard size.width > 10, size.height > 10 else { return }
        if layoutSize == size, !positions.isEmpty { return }
        layoutSize = size
        var p = defaultPositions(for: size)
        if let saved = UserDefaults.standard.dictionary(forKey: layoutKey) as? [String: [Double]] {
            for (k, v) in saved where v.count >= 2 {
                if let g = HudGroup(rawValue: k) {
                    p[g] = CGPoint(x: v[0], y: v[1])
                }
            }
        }
        positions = p
        onContentChanged?()
        needsDisplay = true
    }

    private func saveLayout() {
        var dict: [String: [Double]] = [:]
        for (g, p) in positions {
            dict[g.rawValue] = [Double(p.x), Double(p.y)]
        }
        UserDefaults.standard.set(dict, forKey: layoutKey)
    }

    func resetLayout() {
        guard layoutSize.width > 10 else { return }
        positions = defaultPositions(for: layoutSize)
        saveLayout()
        onContentChanged?()
        needsDisplay = true
    }

    private func position(for g: HudGroup) -> CGPoint {
        positions[g] ?? CGPoint(x: bounds.width / 2, y: bounds.height / 2)
    }

    private func rect(for g: HudGroup) -> CGRect {
        let p = position(for: g)
        let r = g.hitRect
        return CGRect(x: p.x + r.minX, y: p.y + r.minY, width: r.width, height: r.height)
    }

    var previewBounds: CGRect {
        var union = CGRect.null
        for g in HudGroup.allCases {
            union = union.union(rect(for: g))
        }
        return union.isNull ? CGRect(x: 0, y: 0, width: 360, height: 640) : union
    }

    var contentBounds: CGRect {
        guard hasLayout else { return .zero }
        return previewBounds.insetBy(dx: -18, dy: -18)
    }

    // MARK: - 布局拖动

    override func hitTest(_ point: NSPoint) -> NSView? {
        editMode ? self : nil
    }

    private func screenPoint(_ event: NSEvent) -> CGPoint {
        (superview?.convert(event.locationInWindow, from: nil)) ?? convert(event.locationInWindow, from: nil)
    }

    override func mouseDown(with event: NSEvent) {
        guard editMode else { return }
        let p = screenPoint(event)
        dragGroup = nil
        for g in HudGroup.allCases where rect(for: g).contains(p) {
            dragGroup = g
            let pos = position(for: g)
            dragOffset = CGPoint(x: p.x - pos.x, y: p.y - pos.y)
            break
        }
    }

    override func mouseDragged(with event: NSEvent) {
        guard editMode, let g = dragGroup else { return }
        let p = screenPoint(event)
        var np = CGPoint(x: p.x - dragOffset.x, y: p.y - dragOffset.y)
        let r = g.hitRect
        let full = superview?.bounds.size ?? bounds.size
        np.x = max(-r.minX, min(full.width - r.maxX, np.x))
        np.y = max(-r.minY, min(full.height - r.maxY, np.y))
        positions[g] = np
        onContentChanged?()
        needsDisplay = true
    }

    override func mouseUp(with event: NSEvent) {
        if dragGroup != nil { saveLayout() }
        dragGroup = nil
    }

    // MARK: - 动画推进

    func advance(_ now: CFTimeInterval) {
        let dt: CGFloat
        if let last = lastTick {
            dt = CGFloat(min(0.05, max(0.0, now - last)))
        } else {
            dt = 0
        }
        lastTick = now
        time += CFTimeInterval(dt)

        let targetGPU = CGFloat(max(0.0, min(100.0, snap.gpu ?? 0.0))) / 100.0
        let targetCPU = CGFloat(max(0.0, min(100.0, snap.cpu))) / 100.0
        if !didInitSmooth {
            didInitSmooth = true
            gpuSmooth = targetGPU
            cpuSmooth = targetCPU
        } else {
            gpuSmooth += (targetGPU - gpuSmooth) * min(1.0, dt * 3.2)
            cpuSmooth += (targetCPU - cpuSmooth) * min(1.0, dt * 3.2)
        }
        let speedDeg = 18.0 + 32.0 * gpuSmooth
        spinDeg = (spinDeg + speedDeg * dt).truncatingRemainder(dividingBy: 360.0)

        let nowDate = Date()
        let cal = Calendar.current
        let key = cal.component(.hour, from: nowDate) * 60 + cal.component(.minute, from: nowDate)
        if key != lastClockKey {
            lastClockKey = key
            rebuildClockCache()
        }
        markDirty()
    }

    // MARK: - 文字缓存

    private func renderCached(width: CGFloat, height: CGFloat, _ body: (CGContext) -> Void) -> CGImage? {
        let pxW = max(1, Int(ceil(width * 0.5)))
        let pxH = max(1, Int(ceil(height * 0.5)))
        guard let ctx = CGContext(data: nil, width: pxW, height: pxH, bitsPerComponent: 8, bytesPerRow: pxW * 4,
                                  space: CGColorSpaceCreateDeviceRGB(),
                                  bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { return nil }
        ctx.interpolationQuality = .high
        ctx.translateBy(x: 0, y: CGFloat(pxH))
        ctx.scaleBy(x: 0.5, y: -0.5)
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = NSGraphicsContext(cgContext: ctx, flipped: true)
        body(ctx)
        NSGraphicsContext.restoreGraphicsState()
        return ctx.makeImage()
    }

    private func rebuildClockCache() {
        let now = Date()
        let cal = Calendar.current
        let hour = cal.component(.hour, from: now)
        let minute = cal.component(.minute, from: now)
        lastClockKey = hour * 60 + minute
        let names = ["子", "丑", "寅", "卯", "辰", "巳", "午", "未", "申", "酉", "戌", "亥"]
        let shichen = names[((hour + 1) % 24) / 2] + "时"
        let timeStr = String(format: "%02d:%02d", hour, minute)
        let ink = nsColor(8, 12, 14, 0.85)

        clockImage = renderCached(width: 640, height: 130) { ctx in
            let zs: CGFloat = 80, ns: CGFloat = 76
            let shiFont = kaiFont(zs, bold: true)
            let numF = numFont(ns, bold: false)
            let zc = nsColor(190, 226, 206)
            drawTextShadowed(ctx, shichen, x: 0, y: 4, font: shiFont, color: zc,
                             shadowColor: ink, shadowOffset: 3)
            let x1 = textWidth(shichen, font: shiFont)
            let gap: CGFloat = 16, dot: CGFloat = 8
            let dx = x1 + gap
            let dy = 4 + ((zs - ns) * 0.35).rounded() + (ns * 0.5).rounded()
            ctx.setFillColor(rgb(190, 226, 206, 220.0 / 255.0))
            ctx.fillEllipse(in: CGRect(x: dx - dot, y: dy - dot, width: dot * 2, height: dot * 2))
            drawTextShadowed(ctx, timeStr, x: dx + dot + gap, y: 10, font: numF,
                             color: nsColor(196, 220, 208), shadowColor: ink, shadowOffset: 3)
        }
    }

    private func rebuildSnapCaches() {
        let ink = nsColor(8, 12, 14, 0.85)

        let fh = u(43)
        let slipW: CGFloat = 79
        let blockW: CGFloat = 440
        let blockH: CGFloat = 110 + fh + 80
        let x1Local = blockW
        let x0Local = blockW - slipW
        let y0Local: CGFloat = 110

        slipBlock = renderCached(width: blockW, height: blockH) { ctx in
            if let slip = assets.slip {
                drawSprite(ctx, slip, x: x0Local, y: y0Local, w: slipW, h: fh)
            }
            let labelFont = kaiFont((7.0 * 6.0 * 1.25).rounded())
            drawTextShadowed(ctx, "传音玉简", x: x1Local, y: y0Local - u(8.2) - 9, font: labelFont,
                             color: nsColor(190, 216, 204), align: .right, shadowColor: ink, shadowOffset: 2)
            let sR: CGFloat = (7.6 * 6.0 * 1.25).rounded()
            let sA: CGFloat = (sR * 0.86).rounded()
            let fR = numFont(sR, bold: false)
            let fA = numFont(sA, bold: false)
            let downStr = fmtRate(snap.netDownKB)
            let upStr = fmtRate(snap.netUpKB)
            let wx = max(textWidth(downStr, font: fR), textWidth(upStr, font: fR))
            let aw = max(textWidth("↓", font: fA), textWidth("↑", font: fA))
            let nx = x0Local - u(3.2) - wx
            let ax = nx - aw - u(2.4)
            let rows: [(String, String, NSColor)] = [
                ("↓", downStr, nsColor(150, 204, 190)),
                ("↑", upStr, nsColor(214, 178, 104)),
            ]
            for (i, row) in rows.enumerated() {
                let ty = y0Local + (fh * 0.5).rounded() - u(9.6) + CGFloat(i) * u(10.4)
                drawTextShadowed(ctx, row.0, x: ax, y: ty, font: fA, color: row.2, shadowColor: ink, shadowOffset: 2)
                drawTextShadowed(ctx, row.1, x: nx, y: ty, font: fR, color: row.2, shadowColor: ink, shadowOffset: 2)
            }
        }

        let loadSize: CGFloat = 75
        let fLoad = numFont(loadSize, bold: true)
        let inkSh = nsColor(18, 28, 24)
        gpuLoadBlock = renderCached(width: 440, height: 120) { ctx in
            drawTextShadowed(ctx, String(format: "GPU %.0f%%", snap.gpu ?? 0),
                             x: 220, y: 6, font: fLoad, color: nsColor(240, 212, 122),
                             align: .center, shadowColor: inkSh, shadowOffset: 4)
        }
        cpuLoadBlock = renderCached(width: 440, height: 120) { ctx in
            drawTextShadowed(ctx, String(format: "CPU %.0f%%", snap.cpu),
                             x: 220, y: 6, font: fLoad, color: nsColor(246, 190, 88),
                             align: .center, shadowColor: inkSh, shadowOffset: 4)
        }

        let fVal = numFont((11.0 * 6.0 * 1.25).rounded(), bold: true)
        let fTot = numFont((9.6 * 6.0 * 1.25).rounded(), bold: false)
        let gap = u(1.0)
        let totalStr = gb(snap.ramTotalGB)

        func renderLabel(_ text: String) -> CGImage? {
            renderCached(width: 400, height: 80) { ctx in
                let f = kaiFont(56)
                drawTextShadowed(ctx, text, x: 200, y: 6, font: f, color: nsColor(206, 222, 212),
                                 align: .center, shadowColor: ink, shadowOffset: 2)
            }
        }
        vramLabel = renderLabel("显存 · 小绿瓶")
        ramLabel = renderLabel("内存 · 储物袋")

        func renderPair(used: String, col: NSColor) -> CGImage? {
            renderCached(width: 400, height: 130) { ctx in
                let partA = used
                let partB = "/" + totalStr
                let wu = textWidth(partA, font: fVal)
                let wt = textWidth(partB, font: fTot)
                let x0 = 200 - (wu + wt + gap) / 2
                drawTextShadowed(ctx, partA, x: x0, y: 8, font: fVal, color: col,
                                 shadowColor: ink, shadowOffset: 3)
                drawTextShadowed(ctx, partB, x: x0 + wu + gap, y: 16, font: fTot,
                                 color: col.withAlphaComponent(0.82), shadowColor: ink, shadowOffset: 3)
            }
        }
        gpuMemBlock = renderPair(used: snap.gpuMemUsedGB.map { gb($0) } ?? "--", col: nsColor(150, 238, 188))
        ramBlock = renderPair(used: gb(snap.ramUsedGB), col: nsColor(240, 208, 140))
        needsDisplay = true
    }

    // MARK: - 绘制

    private func markDirty() {
        needsDisplay = true
    }

    override func draw(_ dirtyRect: NSRect) {
        guard let ctx = NSGraphicsContext.current?.cgContext else { return }
        ctx.clear(dirtyRect)
        drawDynamic(ctx, forSnapshot: false)
    }

    func drawDynamic(_ ctx: CGContext, forSnapshot: Bool) {
        guard !positions.isEmpty else { return }
        let t = CGFloat(time)

        let origin = forSnapshot ? CGPoint.zero : frame.origin
        for g in HudGroup.allCases {
            let p = position(for: g)
            let center = CGPoint(x: p.x - origin.x, y: p.y - origin.y)
            ctx.saveGState()
            ctx.translateBy(x: center.x, y: center.y)
            ctx.scaleBy(x: UI_SCALE, y: UI_SCALE)
            drawGroup(g, in: ctx, t: t)
            ctx.restoreGState()
        }

        if editMode && !forSnapshot {
            drawEditOverlay(ctx)
        }
    }

    private func drawGroup(_ g: HudGroup, in ctx: CGContext, t: CGFloat) {
        switch g {
        case .clock:
            if let clockImage {
                drawSprite(ctx, clockImage, x: -250, y: -50, w: 640, h: 130)
            }
        case .net:
            if let slipBlock {
                let bob = sin(t * 1.15) * u(0.8)
                let blockH = 110 + u(43) + 80
                drawSprite(ctx, slipBlock, x: -304, y: -224 + bob, w: 440, h: blockH)
            }
        case .gpu:
            drawCore(ctx, image: assets.baby, loadBlock: gpuLoadBlock, isCPU: false, p: gpuSmooth, t: t, phase: t)
        case .cpu:
            drawCore(ctx, image: assets.woodBaby, loadBlock: cpuLoadBlock, isCPU: true, p: cpuSmooth, t: t, phase: t + 1.9)
        case .vram:
            drawVessel(ctx, image: assets.bottle, height: u(37), label: vramLabel, values: gpuMemBlock)
        case .ram:
            drawVessel(ctx, image: assets.pouch, height: u(35), label: ramLabel, values: ramBlock)
        }
    }

    private func drawCore(_ ctx: CGContext, image: CGImage?, loadBlock: CGImage?, isCPU: Bool,
                          p: CGFloat, t: CGFloat, phase: CGFloat) {
        if isCPU {
            drawBugsRing(ctx, center: .zero, p: p, t: t)
        } else {
            drawSwordRing(ctx, center: .zero, p: p)
        }
        let dy = -u(2) + sin(phase * 1.7) * 6.0 * 1.4
        drawBaby(ctx, image: image, center: CGPoint(x: 0, y: dy), phase: phase)
        if let loadBlock {
            drawSprite(ctx, loadBlock, x: -220, y: 243, w: 440, h: 120)
        }
    }

    private func drawVessel(_ ctx: CGContext, image: CGImage?, height: CGFloat,
                            label: CGImage?, values: CGImage?) {
        if let image {
            let w = height * CGFloat(image.width) / CGFloat(image.height)
            drawSprite(ctx, image, x: -w / 2, y: -height / 2, w: w, h: height)
        }
        if let label {
            drawSprite(ctx, label, x: -200, y: -216, w: 400, h: 80)
        }
        if let values {
            drawSprite(ctx, values, x: -200, y: 199, w: 400, h: 130)
        }
    }

    private func drawSwordRing(_ ctx: CGContext, center c: CGPoint, p: CGFloat) {
        guard let sword = assets.sword else { return }
        let bigR = u(34)
        let ey: CGFloat = 0.9
        let spin = spinDeg * .pi / 180.0

        let steps = 120
        for k in 0..<steps where k % 2 == 0 {
            let a = CGFloat(k) * 2 * .pi / CGFloat(steps) + spin
            let x = c.x + bigR * cos(a)
            let y = c.y + bigR * ey * sin(a)
            if let bit = assets.bit {
                drawSprite(ctx, bit, x: x - 5, y: y - 5, w: 10, h: 10, alpha: 0.65)
            }
        }

        let pc: CGFloat = max(0.0, min(1.0, p))
        let q: CGFloat = ((pc * 4.0).rounded() / 4.0)
        let qc: CGFloat = max(0.0, min(1.0, q))
        let shrink: CGFloat = 1.0 - 0.26 * qc
        let h: CGFloat = max(6.0, 23.0 * 6.0 * shrink)
        let aspect = CGFloat(sword.width) / CGFloat(sword.height)
        let w: CGFloat = h * aspect
        let visible: CGFloat = pc * 33.0
        let count = min(33, Int(ceil(visible)))

        for i in 0..<count {
            let alpha: CGFloat = max(0.0, min(1.0, visible - CGFloat(i)))
            if alpha <= 0.02 { continue }
            let a = -CGFloat.pi / 2 + CGFloat(i) * 2 * .pi / 33 + spin
            let px = c.x + bigR * cos(a)
            let py = c.y + bigR * ey * sin(a)
            let phi = atan2(ey * sin(a), cos(a))
            let rot = phi + .pi / 2
            ctx.saveGState()
            ctx.translateBy(x: px, y: py)
            ctx.rotate(by: rot)
            ctx.setAlpha(alpha)
            ctx.translateBy(x: -w / 2, y: h / 2)
            ctx.scaleBy(x: 1, y: -1)
            ctx.draw(sword, in: CGRect(x: 0, y: 0, width: w, height: h))
            ctx.restoreGState()
        }
    }

    private func drawBugsRing(_ ctx: CGContext, center c: CGPoint, p: CGFloat, t: CGFloat) {
        let rBig = u(28)
        let ey: CGFloat = 0.73
        let pc: CGFloat = max(0.0, min(1.0, p))

        let clusters = 5
        for gi in 0..<clusters {
            let ga = CGFloat(gi) * 2 * .pi / CGFloat(clusters) + t * 0.16
            let gr = rBig * (0.68 + 0.24 * sin(CGFloat(gi) * 1.7 + t * 0.4))
            let gx = c.x + gr * cos(ga)
            let gy = c.y + gr * ey * sin(ga)
            let pulse = 0.9 + 0.1 * sin(t * 1.8 + CGFloat(gi))
            let baseRx = rBig * 0.42 * (0.82 + 0.3 * pc) * pulse
            let baseRy = baseRx * 0.66
            if let glow = assets.glow {
                let gw = baseRx * 3.0, gh = baseRy * 3.0
                drawSprite(ctx, glow, x: gx - gw / 2, y: gy - gh / 2, w: gw, h: gh,
                           alpha: min(1, 0.58 + 0.25 * pc) * pulse)
                let gw2 = baseRx * 1.35, gh2 = baseRy * 1.35
                drawSprite(ctx, glow, x: gx - gw2 / 2, y: gy - gh2 / 2, w: gw2, h: gh2,
                           alpha: min(1, 0.72 + 0.22 * pc) * pulse)
            }
        }

        let n = 150
        for i in 0..<n {
            let fi = CGFloat(i)
            let u0 = sin(fi * 12.9898) * 43758.5453
            let frac = abs(u0 - u0.rounded())
            let u1 = sin(fi * 78.233 + 1.7) * 12345.678
            let frac2 = abs(u1 - u1.rounded())
            let baseA = fi * 2 * .pi / CGFloat(n) + frac * 0.55
            let radFactor = (0.62 + 0.80 * frac2) * (1.0 + 0.05 * sin(fi * 3.1))
            let speed = 0.45 + 0.55 * pc
            let a = baseA + t * speed * 0.55 + 0.25 * sin(t * 0.9 + fi * 0.7)
            let rr = rBig * radFactor * (0.82 + 0.24 * pc)
            let x = c.x + rr * cos(a)
            let y = c.y + rr * ey * sin(a)
            let size = 3.4 + 4.8 * frac
            let bright = frac > 0.35
            let alpha = (0.62 + 0.38 * frac2) * (0.80 + 0.20 * pc)
            if let dot = assets.bugDot {
                drawSprite(ctx, dot, x: x - size / 2, y: y - size / 2, w: size, h: size,
                           alpha: bright ? alpha : alpha * 0.85)
            }
            if (bright || frac2 > 0.55), let streak = assets.bugStreak {
                let dir = a + .pi / 2
                let len = size * 4.8, wid = max(2.0, size * 0.82)
                ctx.saveGState()
                ctx.translateBy(x: x, y: y)
                ctx.rotate(by: dir)
                ctx.setAlpha(alpha * 0.78)
                ctx.translateBy(x: -len / 2, y: wid / 2)
                ctx.scaleBy(x: 1, y: -1)
                ctx.draw(streak, in: CGRect(x: 0, y: 0, width: len, height: wid))
                ctx.restoreGState()
            }
        }
    }

    private func drawBaby(_ ctx: CGContext, image: CGImage?, center c: CGPoint, phase: CGFloat) {
        let h = u(36)
        let w = h * CGFloat(image?.width ?? 1) / CGFloat(image?.height ?? 1)

        if let glow = assets.glow {
            let gw = w * 2.1, gh = h * 1.7
            drawSprite(ctx, glow, x: c.x - gw / 2, y: c.y - gh / 2, w: gw, h: gh, alpha: 0.85)
        }
        if let burst = assets.rayBurst {
            let bw = h * 2.05, bh = h * 1.85
            ctx.saveGState()
            ctx.translateBy(x: c.x, y: c.y)
            ctx.rotate(by: phase * 0.35)
            ctx.setAlpha(0.85 + 0.15 * sin(phase * 2.0))
            drawSprite(ctx, burst, x: -bw / 2, y: -bh / 2, w: bw, h: bh)
            ctx.restoreGState()
        }
        if let image {
            drawSprite(ctx, image, x: c.x - w / 2, y: c.y - h / 2, w: w, h: h)
        }
    }

    // MARK: - 编辑模式叠加层

    private func drawEditOverlay(_ ctx: CGContext) {
        ctx.saveGState()
        for g in HudGroup.allCases {
            let r = rect(for: g)
            ctx.setStrokeColor(rgb(255, 214, 120, 0.95))
            ctx.setLineWidth(1.5)
            ctx.setLineDash(phase: 0, lengths: [6, 4])
            ctx.addPath(CGPath(roundedRect: r, cornerWidth: 8, cornerHeight: 8, transform: nil))
            ctx.strokePath()
        }
        ctx.setLineDash(phase: 0, lengths: [])

        let tagFont = NSFont.systemFont(ofSize: 11, weight: .medium)
        for g in HudGroup.allCases {
            let r = rect(for: g)
            let text = g.title as NSString
            let attrs: [NSAttributedString.Key: Any] = [.font: tagFont, .foregroundColor: NSColor.white]
            let sz = text.size(withAttributes: attrs)
            let box = CGRect(x: r.minX, y: r.minY - sz.height - 6, width: sz.width + 12, height: sz.height + 4)
            ctx.setFillColor(rgb(30, 40, 42, 0.88))
            ctx.addPath(CGPath(roundedRect: box, cornerWidth: 5, cornerHeight: 5, transform: nil))
            ctx.fillPath()
            text.draw(at: NSPoint(x: box.minX + 6, y: box.minY + 1), withAttributes: attrs)
        }

        ctx.restoreGState()
    }

    // MARK: - 绘制辅助

    private func drawSprite(_ ctx: CGContext, _ img: CGImage, x: CGFloat, y: CGFloat, w: CGFloat, h: CGFloat, alpha: CGFloat = 1) {
        ctx.saveGState()
        ctx.setAlpha(alpha)
        ctx.translateBy(x: x, y: y + h)
        ctx.scaleBy(x: 1, y: -1)
        ctx.draw(img, in: CGRect(x: 0, y: 0, width: w, height: h))
        ctx.restoreGState()
    }

    private func textWidth(_ s: String, font: NSFont) -> CGFloat {
        (s as NSString).size(withAttributes: [.font: font]).width
    }

    private func drawText(_ ctx: CGContext, _ s: String, x: CGFloat, y: CGFloat, font: NSFont, color: NSColor,
                          align: NSTextAlignment = .left) {
        let attrs: [NSAttributedString.Key: Any] = [.font: font, .foregroundColor: color]
        let sz = (s as NSString).size(withAttributes: attrs)
        var px = x
        if align == .center { px = x - sz.width / 2 }
        else if align == .right { px = x - sz.width }
        (s as NSString).draw(at: NSPoint(x: px, y: y), withAttributes: attrs)
    }

    private func drawTextShadowed(_ ctx: CGContext, _ s: String, x: CGFloat, y: CGFloat, font: NSFont, color: NSColor,
                                  align: NSTextAlignment = .left, shadowColor: NSColor? = nil, shadowOffset: CGFloat = 3) {
        let sh = shadowColor ?? nsColor(8, 12, 14, 0.85)
        for (ox, oy) in [(-shadowOffset, -shadowOffset), (shadowOffset, -shadowOffset),
                         (-shadowOffset, shadowOffset), (shadowOffset, shadowOffset)] {
            drawText(ctx, s, x: x + ox, y: y + oy, font: font, color: sh, align: align)
        }
        drawText(ctx, s, x: x, y: y, font: font, color: color, align: align)
    }

    private func fmtRate(_ kb: Double) -> String {
        if kb < 1024 { return String(format: "%.0fK", kb) }
        return String(format: "%.1fM", kb / 1024.0)
    }

    private func gb(_ v: Double) -> String {
        if v >= 10.0 || abs(v - v.rounded()) < 0.05 {
            return String(format: "%.0fG", v)
        }
        return String(format: "%.1fG", v)
    }
}

private func kaiFont(_ size: CGFloat, bold: Bool = false) -> NSFont {
    for n in ["Kaiti SC", "STKaiti", "Kaiti TC"] {
        if let f = NSFont(name: n, size: size) { return f }
    }
    return NSFont.systemFont(ofSize: size, weight: bold ? .semibold : .regular)
}

private func numFont(_ size: CGFloat, bold: Bool) -> NSFont {
    NSFont.monospacedDigitSystemFont(ofSize: size, weight: bold ? .semibold : .regular)
}

private extension CGColor {
    func copy(alpha: CGFloat) -> CGColor? {
        CGColor(colorSpace: CGColorSpaceCreateDeviceRGB(), components: [
            components?[0] ?? 1, components?[1] ?? 1, components?[2] ?? 1, alpha
        ])
    }
}