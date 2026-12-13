import AppKit
import SubcheckCore
import SwiftUI

/// Formatting and sizing helpers for `SettingsView` point-size controls.
@MainActor
enum SettingsTextSizeFormatting {
    private static let posixLocale = Locale(identifier: "en_US_POSIX")

    static var systemFontPointSize: Double {
        clampAndRound(Double(NSFont.systemFontSize))
    }

    static func effectiveSize(_ stored: Double?) -> Double {
        guard let stored else {
            return systemFontPointSize
        }
        return clampAndRound(stored)
    }

    static func clampAndRound(_ value: Double) -> Double {
        let clamped = min(max(value, AppSettings.minTextSize), AppSettings.maxTextSize)
        return (clamped / AppSettings.textSizeStep).rounded() * AppSettings.textSizeStep
    }

    static func format(_ pointSize: Double) -> String {
        let rounded = clampAndRound(pointSize)
        if rounded.truncatingRemainder(dividingBy: 1.0) == 0.0 {
            return "\(Int(rounded)) pt"
        }
        return String(format: "%.1f pt", locale: posixLocale, rounded)
    }

    @MainActor
    static func widestReadoutWidth(windowPointSize: Double) -> CGFloat {
        let font = NSFont.monospacedDigitSystemFont(ofSize: windowPointSize, weight: .regular)
        var maxWidth: CGFloat = 0
        var size = AppSettings.minTextSize
        while size <= AppSettings.maxTextSize + 0.001 {
            let width = ceil((format(size) as NSString).size(withAttributes: [.font: font]).width)
            maxWidth = max(maxWidth, width)
            size += AppSettings.textSizeStep
        }
        return maxWidth + 4
    }
}

/// Native macOS Settings view (`⌘,`) with Colours, Text Size, and Video sections backed by `AppSettings`.
struct SettingsView: View {
    let settings: AppSettings
    let bridge: SessionBridge
    let onClose: () -> Void

    @SwiftUI.State private var measuredContentHeight: CGFloat = 560

    var body: some View {
        let windowPointSize = SettingsTextSizeFormatting.effectiveSize(settings.windowTextSize)
        let baseFont = FindingRowFormatting.font(size: settings.windowTextSize)
        let sectionFont = FindingRowFormatting.font(size: windowPointSize + 2.0, weight: .bold)
        let detailPointSize = SettingsTextSizeFormatting.effectiveSize(settings.detailTextSize)
        let palette = PaletteColors.adaptive(for: settings.palette)
        let readoutWidth = SettingsTextSizeFormatting.widestReadoutWidth(windowPointSize: windowPointSize)
        let labelColumnWidth = measureLabelColumnWidth(windowPointSize: windowPointSize)
        let maxScreenHeight = (NSScreen.main?.visibleFrame.height ?? 900) * 0.8
        let idealHeight = min(maxScreenHeight, max(420, ceil(measuredContentHeight)))

        ScrollView(.vertical) {
            VStack(alignment: .leading, spacing: 14) {
                Text("Colours")
                    .font(sectionFont)

                HStack(alignment: .top, spacing: 12) {
                    formLabel("Palette:", width: labelColumnWidth, font: baseFont)

                    Picker(
                        "Palette",
                        selection: Binding(
                            get: { settings.palette },
                            set: { settings.palette = $0 }
                        )
                    ) {
                        ForEach(PaletteID.allCases, id: \.self) { id in
                            Text(id.label)
                                .font(baseFont)
                                .tag(id)
                        }
                    }
                    .pickerStyle(.radioGroup)
                    .labelsHidden()
                    .accessibilityLabel("Palette")
                }

                HStack(alignment: .top, spacing: 12) {
                    formLabel("Sample:", width: labelColumnWidth, font: baseFont)

                    VStack(alignment: .leading, spacing: 8) {
                        ChangeBlockView(
                            label: bridge.sample.nowTitle,
                            segments: bridge.sample.nowSegments,
                            plainText: bridge.sample.nowText,
                            tone: palette.removed,
                            palette: palette,
                            isRemoved: true,
                            detailPointSize: detailPointSize,
                            lineStep: 2,
                            minLines: 1
                        )

                        ChangeBlockView(
                            label: bridge.sample.fixedTitle,
                            widestLabel: "+ With your wording",
                            segments: bridge.sample.fixedSegments,
                            plainText: bridge.sample.fixedText,
                            tone: palette.added,
                            palette: palette,
                            isRemoved: false,
                            detailPointSize: detailPointSize,
                            lineStep: 2,
                            minLines: 1
                        )
                    }
                    .frame(minWidth: 320, maxWidth: .infinity, alignment: .leading)
                }

                Divider()
                    .padding(.vertical, 4)

                Text("Text Size")
                    .font(sectionFont)

                textSizeRow(
                    title: "Window:",
                    accessibleName: "Window",
                    size: Binding(
                        get: { SettingsTextSizeFormatting.effectiveSize(settings.windowTextSize) },
                        set: { settings.windowTextSize = $0 }
                    ),
                    labelWidth: labelColumnWidth,
                    readoutWidth: readoutWidth,
                    font: baseFont
                )

                textSizeRow(
                    title: "Findings list:",
                    accessibleName: "Findings list",
                    size: Binding(
                        get: { SettingsTextSizeFormatting.effectiveSize(settings.listTextSize) },
                        set: { settings.listTextSize = $0 }
                    ),
                    labelWidth: labelColumnWidth,
                    readoutWidth: readoutWidth,
                    font: baseFont
                )

                textSizeRow(
                    title: "Details panel:",
                    accessibleName: "Details panel",
                    size: Binding(
                        get: { SettingsTextSizeFormatting.effectiveSize(settings.detailTextSize) },
                        set: { settings.detailTextSize = $0 }
                    ),
                    labelWidth: labelColumnWidth,
                    readoutWidth: readoutWidth,
                    font: baseFont
                )

                HStack(spacing: 12) {
                    Color.clear
                        .frame(width: labelColumnWidth, height: 1)
                        .accessibilityHidden(true)

                    Button("Use the System Size") {
                        settings.resetTextSizes()
                    }
                    .font(baseFont)
                }

                Divider()
                    .padding(.vertical, 4)

                Text("Video")
                    .font(sectionFont)

                HStack(alignment: .top, spacing: 12) {
                    formLabel("Switching rows:", width: labelColumnWidth, font: baseFont)

                    Picker(
                        "Switching rows",
                        selection: Binding(
                            get: { settings.videoFollows },
                            set: { settings.videoFollows = $0 }
                        )
                    ) {
                        Text("Switches the video")
                            .font(baseFont)
                            .tag(true)
                        Text("Leaves it; double-click a row to show it there")
                            .font(baseFont)
                            .tag(false)
                    }
                    .pickerStyle(.radioGroup)
                    .labelsHidden()
                    .accessibilityLabel("Switching rows")
                }
            }
            .padding(20)
            .frame(maxWidth: .infinity, alignment: .leading)
            .onGeometryChange(for: CGFloat.self) { proxy in
                proxy.size.height
            } action: { newHeight in
                if abs(newHeight - measuredContentHeight) > 0.5 {
                    measuredContentHeight = newHeight
                }
            }
        }
        .font(baseFont)
        .frame(minWidth: 520, idealWidth: 560, minHeight: 380, idealHeight: idealHeight)
        .onExitCommand {
            onClose()
        }
    }

    private func formLabel(_ text: String, width: CGFloat, font: Font) -> some View {
        Text(text)
            .font(font)
            .frame(width: width, alignment: .trailing)
    }

    private func textSizeRow(
        title: String,
        accessibleName: String,
        size: Binding<Double>,
        labelWidth: CGFloat,
        readoutWidth: CGFloat,
        font: Font
    ) -> some View {
        let formatted = SettingsTextSizeFormatting.format(size.wrappedValue)

        return HStack(spacing: 12) {
            formLabel(title, width: labelWidth, font: font)

            HStack(spacing: 6) {
                Text(formatted)
                    .font(font.monospacedDigit())
                    .frame(minWidth: readoutWidth, alignment: .trailing)
                    .padding(.horizontal, 8)
                    .padding(.vertical, 3)
                    .background(
                        RoundedRectangle(cornerRadius: 5)
                            .fill(Color(nsColor: .textBackgroundColor))
                    )
                    .overlay(
                        RoundedRectangle(cornerRadius: 5)
                            .stroke(Color(nsColor: .separatorColor), lineWidth: 0.75)
                    )

                Stepper(
                    accessibleName,
                    value: size,
                    in: AppSettings.minTextSize...AppSettings.maxTextSize,
                    step: AppSettings.textSizeStep
                )
                .labelsHidden()
                .accessibilityLabel(accessibleName)
                .accessibilityValue(formatted)
            }
        }
    }

    @MainActor
    private func measureLabelColumnWidth(windowPointSize: Double) -> CGFloat {
        let font = NSFont.systemFont(ofSize: windowPointSize)
        let labels = ["Palette:", "Sample:", "Window:", "Findings list:", "Details panel:", "Switching rows:"]
        let widest = labels.reduce(CGFloat(0)) { partial, label in
            max(partial, ceil((label as NSString).size(withAttributes: [.font: font]).width))
        }
        return max(108, widest + 4)
    }
}

private final class SettingsPanelWindow: NSWindow {
    var onEscape: (() -> Void)?

    override func cancelOperation(_ sender: Any?) {
        onEscape?()
    }

    override func keyDown(with event: NSEvent) {
        if event.keyCode == 53,
           event.modifierFlags.intersection([.command, .option, .control, .shift]).isEmpty {
            onEscape?()
            return
        }
        super.keyDown(with: event)
    }
}

/// Hosts `SettingsView` inside a native macOS `NSWindow` closing on `Esc` and `⌘W`.
@MainActor
final class SettingsWindowController: NSWindowController, NSWindowDelegate {
    @MainActor
    private final class CloseBox {
        var action: () -> Void = {}
    }

    private let hostingController: NSHostingController<SettingsView>
    private var hasPositionedOnce = false

    var isKeyWindow: Bool {
        window?.isKeyWindow ?? false
    }

    var isVisible: Bool {
        window?.isVisible ?? false
    }

    init(settings: AppSettings, bridge: SessionBridge) {
        let closeBox = CloseBox()
        let rootView = SettingsView(
            settings: settings,
            bridge: bridge,
            onClose: {
                closeBox.action()
            }
        )
        let hostingController = NSHostingController(rootView: rootView)
        hostingController.sizingOptions = [.minSize, .intrinsicContentSize]
        self.hostingController = hostingController

        let window = SettingsPanelWindow(
            contentRect: NSRect(x: 0, y: 0, width: 540, height: 520),
            styleMask: [.titled, .closable],
            backing: .buffered,
            defer: false
        )
        window.title = "Settings"
        window.isReleasedWhenClosed = false
        window.contentViewController = hostingController

        super.init(window: window)
        window.delegate = self

        closeBox.action = { [weak self] in
            self?.performCloseWindow()
        }
        window.onEscape = { [weak self] in
            self?.performCloseWindow()
        }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        nil
    }

    func showWindow(relativeTo mainWindow: NSWindow?) {
        guard let window else {
            return
        }
        if !window.isVisible {
            fitWindowToContent(relativeTo: mainWindow)
            if !hasPositionedOnce {
                centerWindow(window, relativeTo: mainWindow)
                hasPositionedOnce = true
            }
        }
        window.makeKeyAndOrderFront(nil)
        NSApp.activate()
    }

    func performCloseWindow() {
        window?.performClose(nil)
    }

    func closeWindow() {
        window?.orderOut(nil)
    }

    func windowShouldClose(_ sender: NSWindow) -> Bool {
        sender.orderOut(nil)
        return false
    }

    private func fitWindowToContent(relativeTo mainWindow: NSWindow?) {
        guard let window else {
            return
        }
        let fitting = hostingController.sizeThatFits(
            in: CGSize(width: 560, height: CGFloat.greatestFiniteMagnitude)
        )
        let screen = mainWindow?.screen ?? window.screen ?? NSScreen.main
        let maxScreenHeight = screen.map { floor($0.visibleFrame.height * 0.8) } ?? 760
        let targetWidth = max(520, ceil(fitting.width))
        let targetHeight = min(maxScreenHeight, max(420, ceil(fitting.height)))
        window.setContentSize(CGSize(width: targetWidth, height: targetHeight))
    }

    private func centerWindow(_ window: NSWindow, relativeTo mainWindow: NSWindow?) {
        if let mainWindow {
            let mainFrame = mainWindow.frame
            let size = window.frame.size
            let x = mainFrame.midX - size.width / 2
            let y = mainFrame.midY - size.height / 2
            window.setFrameOrigin(NSPoint(x: x, y: y))
            return
        }
        window.center()
    }
}
