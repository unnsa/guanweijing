import AppKit
import QuartzCore

/// 观微镜专属菜单栏图标：圆镜 + 镜中飞剑，单色模板图标
func makeGuanWeiJingMenuIcon() -> NSImage {
    let img = NSImage(size: NSSize(width: 18, height: 18), flipped: false) { _ in
        guard let ctx = NSGraphicsContext.current?.cgContext else { return false }
        ctx.saveGState()
        ctx.translateBy(x: 0, y: 18)
        ctx.scaleBy(x: 1, y: -1)
        ctx.setStrokeColor(NSColor.black.cgColor)
        ctx.setFillColor(NSColor.black.cgColor)
        ctx.setLineCap(.round)
        ctx.setLineJoin(.round)

        // 镜框
        ctx.setLineWidth(1.55)
        ctx.addEllipse(in: CGRect(x: 1.6, y: 1.8, width: 14.8, height: 14.8))
        ctx.strokePath()

        // 剑身
        ctx.move(to: CGPoint(x: 9, y: 3.1))
        ctx.addLine(to: CGPoint(x: 10.65, y: 7.2))
        ctx.addLine(to: CGPoint(x: 9, y: 12.3))
        ctx.addLine(to: CGPoint(x: 7.35, y: 7.2))
        ctx.closePath()
        ctx.fillPath()

        // 剑格
        ctx.setLineWidth(1.3)
        ctx.move(to: CGPoint(x: 6.6, y: 10.7))
        ctx.addLine(to: CGPoint(x: 11.4, y: 10.7))
        ctx.strokePath()

        // 剑柄
        ctx.setLineWidth(1.35)
        ctx.move(to: CGPoint(x: 9, y: 11))
        ctx.addLine(to: CGPoint(x: 9, y: 14.2))
        ctx.strokePath()

        ctx.restoreGState()
        return true
    }
    img.isTemplate = true
    return img
}

final class HudWindow: NSWindow {
    override var canBecomeKey: Bool { true }
    override var canBecomeMain: Bool { false }
    override var acceptsFirstResponder: Bool { true }
}

/// 多显示器下系统状态栏图标可能只出现在另一块屏幕；在 HUD 所在屏幕菜单栏右上角补一个同款图标
final class MenuBarIconPanel: NSWindow {
    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }
    override func constrainFrameRect(_ frameRect: NSRect, to screen: NSScreen?) -> NSRect { frameRect }
}

final class MenuBarIconView: NSView {
    var leftClick: (() -> Void)?
    var rightClick: (() -> Void)?
    private let imageView = NSImageView()
    var active = false {
        didSet { if oldValue != active { needsDisplay = true } }
    }
    private var pressed = false {
        didSet { if oldValue != pressed { needsDisplay = true } }
    }

    override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        imageView.frame = NSRect(x: (bounds.width - 18) / 2, y: (bounds.height - 18) / 2, width: 18, height: 18)
        imageView.imageScaling = .scaleNone
        imageView.imageAlignment = .alignCenter
        imageView.contentTintColor = NSColor.white.withAlphaComponent(0.92)
        imageView.isEditable = false
        addSubview(imageView)
        updateIcon()
    }

    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func hitTest(_ point: NSPoint) -> NSView? { self }
    override var mouseDownCanMoveWindow: Bool { false }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    private func updateIcon() {
        imageView.image = makeGuanWeiJingMenuIcon()
    }

    override func draw(_ dirtyRect: NSRect) {
        guard pressed || active else { return }
        guard let ctx = NSGraphicsContext.current?.cgContext else { return }
        let rect = bounds.insetBy(dx: 2, dy: 4)
        let path = CGPath(roundedRect: rect, cornerWidth: 7, cornerHeight: 7, transform: nil)
        ctx.addPath(path)
        ctx.setFillColor(CGColor(colorSpace: CGColorSpaceCreateDeviceRGB(),
                                 components: [1, 1, 1, pressed ? 0.28 : 0.16])!)
        ctx.fillPath()
    }

    override func mouseDown(with event: NSEvent) {
        if event.modifierFlags.contains(.control) {
            rightClick?()
        } else {
            pressed = true
        }
    }

    override func mouseUp(with event: NSEvent) {
        guard pressed else { return }
        let inside = bounds.contains(convert(event.locationInWindow, from: nil))
        pressed = false
        if inside {
            leftClick?()
        }
    }

    override func rightMouseDown(with event: NSEvent) {
        pressed = true
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.15) { [weak self] in self?.pressed = false }
        rightClick?()
    }
}

/// 调整模式下的顶部控制条：拖动提示 + 透明度滑杆 + 完成
final class AdjustBarView: NSView {
    let slider = NSSlider()
    let percentLabel = NSTextField(labelWithString: "100%")
    let doneButton = NSButton(title: "完成", target: nil, action: nil)

    override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        wantsLayer = false

        let titleLabel = NSTextField(labelWithString: "调整模式：拖动各模块改位置")
        titleLabel.textColor = NSColor(calibratedRed: 245 / 255.0, green: 216 / 255.0, blue: 132 / 255.0, alpha: 1)
        titleLabel.font = NSFont.systemFont(ofSize: 12.5, weight: .semibold)
        titleLabel.frame = NSRect(x: 16, y: 12, width: 200, height: 20)
        addSubview(titleLabel)

        let opLabel = NSTextField(labelWithString: "透明度")
        opLabel.textColor = NSColor(calibratedRed: 225 / 255.0, green: 230 / 255.0, blue: 225 / 255.0, alpha: 1)
        opLabel.font = NSFont.systemFont(ofSize: 12.5, weight: .medium)
        opLabel.frame = NSRect(x: 225, y: 12, width: 48, height: 20)
        addSubview(opLabel)

        slider.frame = NSRect(x: 278, y: 9, width: 170, height: 24)
        slider.minValue = 0.2
        slider.maxValue = 1.0
        slider.isContinuous = true
        slider.controlSize = .small
        addSubview(slider)

        percentLabel.textColor = NSColor(calibratedRed: 245 / 255.0, green: 216 / 255.0, blue: 132 / 255.0, alpha: 1)
        percentLabel.font = NSFont.monospacedDigitSystemFont(ofSize: 12, weight: .medium)
        percentLabel.alignment = .center
        percentLabel.frame = NSRect(x: 452, y: 12, width: 46, height: 20)
        addSubview(percentLabel)

        doneButton.bezelStyle = .rounded
        doneButton.controlSize = .small
        doneButton.font = NSFont.systemFont(ofSize: 12, weight: .medium)
        doneButton.frame = NSRect(x: 508, y: 8, width: 54, height: 28)
        addSubview(doneButton)
    }

    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func draw(_ dirtyRect: NSRect) {
        guard let ctx = NSGraphicsContext.current?.cgContext else { return }
        let r = bounds.insetBy(dx: 1, dy: 1)
        let path = CGPath(roundedRect: r, cornerWidth: 12, cornerHeight: 12, transform: nil)
        ctx.addPath(path)
        ctx.setFillColor(CGColor(colorSpace: CGColorSpaceCreateDeviceRGB(),
                                 components: [18 / 255.0, 26 / 255.0, 28 / 255.0, 0.92])!)
        ctx.fillPath()
        ctx.addPath(path)
        ctx.setStrokeColor(CGColor(colorSpace: CGColorSpaceCreateDeviceRGB(),
                                   components: [240 / 255.0, 210 / 255.0, 122 / 255.0, 0.65])!)
        ctx.setLineWidth(1)
        ctx.strokePath()
    }
}

final class AppDelegate: NSObject, NSApplicationDelegate, NSMenuDelegate {
    private var window: HudWindow!
    private var view: HudView!
    private var statusItem: NSStatusItem!
    private var menu: NSMenu!
    private var editMenuItem: NSMenuItem!
    private var opacityItems: [NSMenuItem] = []
    private let sensors = Sensors()
    private var sampleTimer: Timer?
    private var animTimer: Timer?

    private var adjustBarWindow: NSWindow!
    private var adjustBarView: AdjustBarView!
    private var iconPanel: MenuBarIconPanel!
    private var iconView: MenuBarIconView!
    private var iconTimer: Timer?

    private var opacity: CGFloat = 1.0

    func applicationDidFinishLaunching(_ notification: Notification) {
        loadOpacity()
        setupStatusItem()
        setupAdjustBar()
        setupWindow()
        setupFallbackIcon()
        _ = sensors.sample()
        startTimers()
        if let out = ProcessInfo.processInfo.environment["GWJ_SNAPSHOT"] {
            DispatchQueue.main.asyncAfter(deadline: .now() + 1.6) { [weak self] in
                self?.dumpSnapshot(to: out)
            }
        }
    }

    // MARK: - 透明度

    private func loadOpacity() {
        let saved = UserDefaults.standard.object(forKey: "hudOpacity") as? Double ?? 1.0
        opacity = CGFloat(max(0.2, min(1.0, saved)))
        window?.alphaValue = opacity
        syncOpacityUI()
    }

    private func applyOpacity(_ value: CGFloat) {
        opacity = max(0.2, min(1.0, value))
        window?.alphaValue = opacity
        UserDefaults.standard.set(Double(opacity), forKey: "hudOpacity")
        syncOpacityUI()
    }

    private func syncOpacityUI() {
        let pct = Int((opacity * 100).rounded())
        adjustBarView?.slider.doubleValue = Double(opacity)
        adjustBarView?.percentLabel.stringValue = "\(pct)%"
        for item in opacityItems {
            item.state = (item.tag == pct) ? .on : .off
        }
    }

    @objc private func sliderChanged(_ sender: NSSlider) {
        applyOpacity(CGFloat(sender.doubleValue))
    }

    @objc private func setOpacityFromMenu(_ sender: NSMenuItem) {
        applyOpacity(CGFloat(sender.tag) / 100.0)
    }

    // MARK: - 菜单栏图标

    private func setupStatusItem() {
        statusItem = NSStatusBar.system.statusItem(withLength: 10)
        if let button = statusItem.button {
            button.target = self
            button.action = #selector(statusItemClicked(_:))
            button.sendAction(on: [.leftMouseUp, .rightMouseUp])
            button.toolTip = "观微镜：点击进入/退出调整模式，右键打开更多设置"
        }
        updateStatusIcon()

        menu = NSMenu()
        menu.delegate = self
        editMenuItem = NSMenuItem(title: "进入调整模式", action: #selector(toggleEditMode), keyEquivalent: "")
        menu.addItem(editMenuItem)

        let opRoot = NSMenuItem(title: "透明度", action: nil, keyEquivalent: "")
        let opMenu = NSMenu()
        for pct in [100, 90, 80, 70, 60, 50, 40, 30, 20] {
            let it = NSMenuItem(title: "\(pct)%", action: #selector(setOpacityFromMenu(_:)), keyEquivalent: "")
            it.tag = pct
            it.target = self
            opMenu.addItem(it)
            opacityItems.append(it)
        }
        opRoot.submenu = opMenu
        menu.addItem(opRoot)

        menu.addItem(.separator())
        let reset = NSMenuItem(title: "恢复默认布局", action: #selector(resetLayout), keyEquivalent: "")
        reset.target = self
        menu.addItem(reset)
        let vis = NSMenuItem(title: "显示 / 隐藏浮层", action: #selector(toggleVisible), keyEquivalent: "")
        vis.target = self
        menu.addItem(vis)
        menu.addItem(.separator())
        let quit = NSMenuItem(title: "退出观微镜", action: #selector(quit), keyEquivalent: "q")
        quit.target = self
        menu.addItem(quit)

        for item in menu.items { item.target = self }
        syncOpacityUI()
    }

    private func updateStatusIcon() {
        statusItem.button?.image = makeGuanWeiJingMenuIcon()
        statusItem.button?.imagePosition = .imageOnly
        statusItem.button?.title = ""
        statusItem.button?.imageScaling = .scaleNone
        statusItem.length = 10
    }

    @objc private func statusItemClicked(_ sender: Any?) {
        let event = NSApp.currentEvent
        if event?.type == .rightMouseUp || (event?.modifierFlags.contains(.control) ?? false) {
            showContextMenu()
        } else {
            toggleEditMode()
        }
    }

    func menuNeedsUpdate(_ menu: NSMenu) {
        editMenuItem.title = view.editMode ? "完成调整" : "进入调整模式"
        editMenuItem.state = view.editMode ? .on : .off
        let pct = Int((opacity * 100).rounded())
        for item in opacityItems {
            item.state = (item.tag == pct) ? .on : .off
        }
    }

    private func showContextMenu() {
        menuNeedsUpdate(menu)
        menu.popUp(positioning: nil, at: NSEvent.mouseLocation, in: nil)
    }

    // MARK: - 调整模式控制条

    private func setupAdjustBar() {
        let w: CGFloat = 576, h: CGFloat = 44
        adjustBarView = AdjustBarView(frame: NSRect(x: 0, y: 0, width: w, height: h))
        adjustBarView.slider.target = self
        adjustBarView.slider.action = #selector(sliderChanged(_:))
        adjustBarView.doneButton.target = self
        adjustBarView.doneButton.action = #selector(finishAdjust)

        adjustBarWindow = NSWindow(contentRect: NSRect(x: 0, y: 0, width: w, height: h),
                                   styleMask: [.borderless], backing: .buffered, defer: false)
        adjustBarWindow.isOpaque = false
        adjustBarWindow.backgroundColor = .clear
        adjustBarWindow.hasShadow = false
        adjustBarWindow.level = NSWindow.Level(rawValue: NSWindow.Level.floating.rawValue + 2)
        adjustBarWindow.isMovableByWindowBackground = false
        adjustBarWindow.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .stationary]
        adjustBarWindow.hidesOnDeactivate = false
        adjustBarWindow.contentView = adjustBarView
        positionAdjustBar()
        syncOpacityUI()
    }

    private func positionAdjustBar() {
        guard let screen = window?.screen ?? NSScreen.screens.first else { return }
        let vf = screen.visibleFrame
        let sz = adjustBarWindow.frame.size
        let origin = NSPoint(x: vf.midX - sz.width / 2, y: vf.maxY - sz.height - 10)
        adjustBarWindow.setFrameOrigin(origin)
    }

    @objc private func finishAdjust() {
        if view.editMode { toggleEditMode() }
    }

    // MARK: - 当前屏幕菜单栏补充图标

    private func setupFallbackIcon() {
        iconView = MenuBarIconView(frame: NSRect(x: 0, y: 0, width: 34, height: 37))
        iconView.leftClick = { [weak self] in self?.toggleEditMode() }
        iconView.rightClick = { [weak self] in self?.showContextMenu() }
        iconPanel = MenuBarIconPanel(contentRect: NSRect(x: 0, y: 0, width: 34, height: 37),
                                     styleMask: [.borderless],
                                     backing: .buffered, defer: false)
        iconPanel.isOpaque = false
        iconPanel.backgroundColor = .clear
        iconPanel.hasShadow = false
        iconPanel.level = NSWindow.Level(rawValue: NSWindow.Level.statusBar.rawValue + 1)
        iconPanel.hidesOnDeactivate = false
        iconPanel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .stationary]
        iconPanel.contentView = iconView
        positionFallbackIcon()
        updateFallbackIcon()
        let t = Timer(timeInterval: 0.35, repeats: true) { [weak self] _ in
            self?.updateFallbackIcon()
        }
        RunLoop.main.add(t, forMode: .common)
        iconTimer = t
    }

    private func positionFallbackIcon() {
        guard let s = window?.screen ?? NSScreen.screens.first, let iconPanel else { return }
        let menuH = max(22, s.frame.maxY - s.visibleFrame.maxY)
        let sz = iconPanel.frame.size
        let leftBoundary: CGFloat
        if let rightArea = s.auxiliaryTopRightArea {
            leftBoundary = rightArea.minX + 4
        } else {
            leftBoundary = s.frame.maxX - 460
        }
        var rightBoundary = s.frame.maxX - 6
        let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? []
        let primaryH = NSScreen.screens.first?.frame.height ?? s.frame.height
        for w in list {
            let layer = w[kCGWindowLayer as String] as? Int ?? 0
            guard layer == Int(CGWindowLevelForKey(.statusWindow)) else { continue }
            let owner = w[kCGWindowOwnerName as String] as? String ?? ""
            if owner.contains("观微镜") || owner.contains("GuanWeiJing") { continue }
            guard let b = w[kCGWindowBounds as String] as? [String: CGFloat] else { continue }
            let cgY = b["Y"] ?? 0
            let cocoaY = primaryH - cgY
            guard abs(cocoaY - s.frame.maxY) < 50 else { continue }
            let x = b["X"] ?? 0
            if x >= leftBoundary - 2 && x - 2 < rightBoundary {
                rightBoundary = x - 2
            }
        }
        let x = min(max(leftBoundary, rightBoundary - sz.width), s.frame.maxX - sz.width - 2)
        iconPanel.setFrameOrigin(NSPoint(x: x, y: s.frame.maxY - menuH))
    }

    private func systemStatusIconOnHudScreen() -> Bool {
        guard let primary = NSScreen.screens.first, let hudScreen = window?.screen else { return true }
        // 先看系统状态栏图标自身的位置：单屏或未被刘海遮挡时直接认为可见
        if let bw = statusItem.button?.window, bw.isVisible {
            let f = bw.frame
            if hudScreen.frame.contains(NSPoint(x: f.midX, y: f.midY)) {
                if let rightArea = hudScreen.auxiliaryTopRightArea {
                    if f.midX >= rightArea.minX && f.maxX <= hudScreen.frame.maxX { return true }
                } else {
                    return true
                }
            }
        }
        let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? []
        for w in list {
            let owner = w[kCGWindowOwnerName as String] as? String ?? ""
            let layer = w[kCGWindowLayer as String] as? Int ?? 0
            guard (owner.contains("观微镜") || owner.contains("GuanWeiJing")),
                  layer == Int(CGWindowLevelForKey(.statusWindow)) else { continue }
            guard let b = w[kCGWindowBounds as String] as? [String: CGFloat] else { continue }
            let centerX = (b["X"] ?? 0) + (b["Width"] ?? 0) / 2
            let cocoaY = primary.frame.height - (b["Y"] ?? 0)
            if hudScreen.frame.contains(NSPoint(x: centerX, y: cocoaY)) { return true }
        }
        return false
    }

    private func updateFallbackIcon() {
        iconView.active = view?.editMode ?? false
        let needFallback = !systemStatusIconOnHudScreen()
        if needFallback {
            positionFallbackIcon()
            if window?.isVisible == true && !iconPanel.isVisible {
                iconPanel.orderFrontRegardless()
            }
        } else if iconPanel.isVisible {
            iconPanel.orderOut(nil)
        }
    }

    // MARK: - 窗口

    private func setupWindow() {
        let screen = NSScreen.screens.first ?? NSScreen.main
        let frame = screen?.frame ?? NSRect(x: 0, y: 0, width: 1440, height: 900)
        window = HudWindow(contentRect: frame,
                           styleMask: [.borderless],
                           backing: .buffered,
                           defer: false)
        window.setFrame(frame, display: false)
        window.isOpaque = false
        window.backgroundColor = .clear
        window.hasShadow = false
        window.level = .floating
        window.isMovableByWindowBackground = false
        window.ignoresMouseEvents = true
        window.alphaValue = opacity
        window.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .stationary]
        window.hidesOnDeactivate = false
        view = HudView(frame: NSRect(origin: .zero, size: frame.size))
        window.contentView = view
        window.orderFrontRegardless()
    }

    private func startTimers() {
        let sTimer = Timer(timeInterval: 0.75, repeats: true) { [weak self] _ in
            guard let self else { return }
            self.view.snap = self.sensors.sample()
        }
        RunLoop.main.add(sTimer, forMode: .common)
        sampleTimer = sTimer

        let aTimer = Timer(timeInterval: 1.0 / 30.0, repeats: true) { [weak self] _ in
            self?.view.advance(CACurrentMediaTime())
        }
        aTimer.tolerance = 0
        RunLoop.main.add(aTimer, forMode: .common)
        animTimer = aTimer
    }

    @objc private func toggleVisible() {
        if window.isVisible {
            window.orderOut(nil)
            adjustBarWindow?.orderOut(nil)
            iconPanel?.orderOut(nil)
        } else {
            window.orderFrontRegardless()
            window.ignoresMouseEvents = !view.editMode
            updateFallbackIcon()
            if view.editMode {
                positionAdjustBar()
                adjustBarWindow?.orderFrontRegardless()
            }
        }
    }

    @objc private func toggleEditMode() {
        view.editMode.toggle()
        editMenuItem.state = view.editMode ? .on : .off
        window.ignoresMouseEvents = !view.editMode
        updateStatusIcon()
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.25) { [weak self] in self?.updateFallbackIcon() }
        if view.editMode {
            window.makeKeyAndOrderFront(nil)
            NSApp.activate(ignoringOtherApps: true)
            positionAdjustBar()
            adjustBarWindow?.orderFrontRegardless()
        } else {
            adjustBarWindow?.orderOut(nil)
            window.orderFrontRegardless()
            window.ignoresMouseEvents = true
        }
    }

    @objc private func resetLayout() {
        view.resetLayout()
    }

    @objc private func quit() {
        sampleTimer?.invalidate()
        animTimer?.invalidate()
        iconTimer?.invalidate()
        NSApp.terminate(nil)
    }

    func applicationWillTerminate(_ notification: Notification) {
        sampleTimer?.invalidate()
        animTimer?.invalidate()
    }

    // MARK: - 调试快照

    private func dumpSnapshot(to path: String) {
        view.layoutSubtreeIfNeeded()
        let snap = view.snap
        view.displayIfNeeded()
        if let img = view.makeSnapshotImage() {
            let rep = NSBitmapImageRep(cgImage: img)
            if let data = rep.representation(using: .png, properties: [:]) {
                try? data.write(to: URL(fileURLWithPath: path))
            }
        }
        let info: [String: Any] = [
            "cpu": snap.cpu,
            "ramUsedGB": snap.ramUsedGB,
            "ramTotalGB": snap.ramTotalGB,
            "gpu": snap.gpu as Any,
            "gpuMemUsedGB": snap.gpuMemUsedGB as Any,
            "netDownKB": snap.netDownKB,
            "netUpKB": snap.netUpKB,
            "battery": snap.battery as Any,
            "opacity": opacity,
            "editMode": view.editMode,
            "windowAlpha": window.alphaValue,
            "adjustBarVisible": adjustBarWindow.isVisible,
            "adjustBarFrame": NSStringFromRect(adjustBarWindow.frame),
            "fallbackIconVisible": iconPanel.isVisible,
            "fallbackIconFrame": NSStringFromRect(iconPanel.frame),
            "systemStatusOnHudScreen": systemStatusIconOnHudScreen(),
            "statusItemFrame": statusItem.button?.window.map { NSStringFromRect($0.frame) } ?? "nil",
            "windowVisible": window.isVisible,
            "windowFrame": NSStringFromRect(window.frame),
            "canvasFrame": NSStringFromRect(view.debugCanvasFrame),
            "ignoresMouseEvents": window.ignoresMouseEvents,
            "screenFrame": window.screen.map { NSStringFromRect($0.frame) } ?? "nil",
        ]
        if let d = try? JSONSerialization.data(withJSONObject: info, options: [.prettyPrinted]),
           let s = String(data: d, encoding: .utf8) {
            print(s)
            fflush(stdout)
        }
        NSApp.terminate(nil)
    }
}
