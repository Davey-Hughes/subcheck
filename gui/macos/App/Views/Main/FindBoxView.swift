import AppKit
import Observation
import SubcheckCore
import SwiftUI

/// Coordinates focus, text selection, and click-away resignation for `FindBoxView`.
@MainActor
@Observable
final class FindBoxCoordinator {
    @ObservationIgnored weak var containerView: NSView?
    @ObservationIgnored weak var textField: FindNSTextField?
    @ObservationIgnored private var mouseMonitor: Any?

    private(set) var isFocused: Bool = false
    @ObservationIgnored var onClearMissed: () -> Void = {}

    isolated deinit {
        uninstallMouseMonitor()
    }

    /// Focuses the Find text field, selects all text, and clears any prior "No match" indicator.
    func focus() {
        onClearMissed()
        guard let textField, let window = textField.window, textField.isEnabled else {
            return
        }
        if !window.isKeyWindow {
            window.makeKeyAndOrderFront(nil)
        }
        window.makeFirstResponder(textField)
        textField.currentEditor()?.selectAll(nil)
    }

    /// Returns keyboard focus to the main window while preserving the search text.
    func releaseFocus() {
        guard let textField, let window = textField.window else {
            return
        }
        if window.firstResponder === textField || window.firstResponder === textField.currentEditor() {
            window.makeFirstResponder(nil)
        }
        setFocused(false)
    }

    func setFocused(_ focused: Bool) {
        guard focused != isFocused else {
            return
        }
        isFocused = focused
        if focused {
            installMouseMonitor()
        } else {
            uninstallMouseMonitor()
        }
    }

    private func installMouseMonitor() {
        guard mouseMonitor == nil else {
            return
        }
        mouseMonitor = NSEvent.addLocalMonitorForEvents(matching: .leftMouseDown) { [weak self] event in
            MainActor.assumeIsolated {
                self?.handlePointerDown(event)
            }
            return event
        }
    }

    private func uninstallMouseMonitor() {
        if let mouseMonitor {
            NSEvent.removeMonitor(mouseMonitor)
            self.mouseMonitor = nil
        }
    }

    private func handlePointerDown(_ event: NSEvent) {
        guard isFocused, let textField, let mainWindow = textField.window else {
            return
        }
        if event.window === mainWindow {
            if let containerView {
                let point = containerView.convert(event.locationInWindow, from: nil)
                if containerView.bounds.contains(point) {
                    return
                }
            }
            let hitView = mainWindow.contentView?.hitTest(event.locationInWindow)
            if hitView is NSText || hitView is NSTextField {
                return
            }
            releaseFocus()
        } else if event.window != nil {
            releaseFocus()
        }
    }
}

/// AppKit text field that notifies when it gains or loses field-editor focus.
final class FindNSTextField: NSTextField {
    var onFocusChange: ((Bool) -> Void)?
    var onGainFocusFromInput: (() -> Void)?

    override func becomeFirstResponder() -> Bool {
        let accepted = super.becomeFirstResponder()
        if accepted {
            if let eventType = NSApp.currentEvent?.type,
               eventType == .leftMouseDown || eventType == .keyDown {
                onGainFocusFromInput?()
            }
            onFocusChange?(true)
        }
        return accepted
    }

    override func textDidEndEditing(_ notification: Notification) {
        super.textDidEndEditing(notification)
        onFocusChange?(false)
    }
}

/// Toolbar Find control with `⌘F` focus, `Return`/`Shift+Return` stepping, `‹`/`›` buttons, and `"No match"` pill.
struct FindBoxView: View {
    let bridge: SessionBridge
    let coordinator: FindBoxCoordinator
    let windowTextSize: Double?

    @SwiftUI.State private var query: String = ""

    private var isEnabled: Bool {
        bridge.hasReview && !bridge.editing
    }

    var body: some View {
        let barFont = FindingRowFormatting.font(size: windowTextSize)

        HStack(spacing: 4) {
            HStack(spacing: 5) {
                Image(systemName: "magnifyingglass")
                    .font(.system(size: 11, weight: .medium))
                    .foregroundStyle(.secondary)
                    .accessibilityHidden(true)

                FindTextFieldRepresentable(
                    text: $query,
                    isEnabled: isEnabled,
                    pointSize: windowTextSize ?? Double(NSFont.systemFontSize),
                    coordinator: coordinator,
                    onClearMissed: {
                        bridge.findNoMatch = false
                    },
                    onSubmit: { back in
                        runSearch(back: back)
                    },
                    onEscape: {
                        coordinator.releaseFocus()
                    }
                )
                .frame(maxWidth: .infinity)

                if bridge.findNoMatch {
                    Text("No match")
                        .font(.system(size: max(9.0, (windowTextSize ?? Double(NSFont.systemFontSize)) - 2.0)))
                        .foregroundStyle(.secondary)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 1)
                        .background(.quaternary, in: Capsule())
                        .fixedSize()
                }
            }
            .padding(.horizontal, 7)
            .padding(.vertical, 4)
            .frame(width: 224)
            .background(
                RoundedRectangle(cornerRadius: 6)
                    .fill(Color(nsColor: .textBackgroundColor))
            )
            .overlay(
                RoundedRectangle(cornerRadius: 6)
                    .stroke(
                        coordinator.isFocused
                            ? Color.accentColor.opacity(0.85)
                            : Color(nsColor: .separatorColor),
                        lineWidth: coordinator.isFocused ? 1.5 : 0.75
                    )
            )
            .contentShape(RoundedRectangle(cornerRadius: 6))
            .onTapGesture {
                if isEnabled {
                    coordinator.focus()
                }
            }
            .opacity(isEnabled ? 1.0 : 0.55)

            Button {
                runSearch(back: true)
            } label: {
                Image(systemName: "chevron.left")
                    .font(barFont)
            }
            .buttonStyle(.borderless)
            .controlSize(.small)
            .disabled(!isEnabled)
            .focusable(false)
            .accessibilityLabel("Previous Match")
            .help("Previous Match")

            Button {
                runSearch(back: false)
            } label: {
                Image(systemName: "chevron.right")
                    .font(barFont)
            }
            .buttonStyle(.borderless)
            .controlSize(.small)
            .disabled(!isEnabled)
            .focusable(false)
            .accessibilityLabel("Next Match")
            .help("Next Match")
        }
        .background(FindBoxContainerAnchor(coordinator: coordinator))
        .onAppear {
            coordinator.onClearMissed = {
                bridge.findNoMatch = false
            }
        }
        .onChange(of: isEnabled) { _, enabled in
            if !enabled {
                coordinator.releaseFocus()
            }
        }
    }

    private func runSearch(back: Bool) {
        guard isEnabled else {
            return
        }
        let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            return
        }
        bridge.find(query: trimmed, back: back)
    }
}

private struct FindBoxContainerAnchor: NSViewRepresentable {
    let coordinator: FindBoxCoordinator

    func makeNSView(context _: Context) -> NSView {
        let view = NSView(frame: .zero)
        coordinator.containerView = view
        return view
    }

    func updateNSView(_ nsView: NSView, context _: Context) {
        coordinator.containerView = nsView
    }
}

private struct FindTextFieldRepresentable: NSViewRepresentable {
    @Binding var text: String
    let isEnabled: Bool
    let pointSize: Double
    let coordinator: FindBoxCoordinator
    let onClearMissed: () -> Void
    let onSubmit: (Bool) -> Void
    let onEscape: () -> Void

    func makeCoordinator() -> Delegate {
        Delegate(parent: self)
    }

    func makeNSView(context: Context) -> FindNSTextField {
        let field = FindNSTextField(frame: .zero)
        field.placeholderString = "Find"
        field.setAccessibilityLabel("Find")
        field.isBordered = false
        field.isBezeled = false
        field.drawsBackground = false
        field.focusRingType = .none
        field.usesSingleLineMode = true
        field.lineBreakMode = .byTruncatingTail
        field.cell?.isScrollable = true
        field.cell?.wraps = false
        field.allowsEditingTextAttributes = false
        field.isAutomaticTextCompletionEnabled = false
        field.font = NSFont.systemFont(ofSize: pointSize)
        field.stringValue = text
        field.isEnabled = isEnabled
        field.delegate = context.coordinator
        field.onFocusChange = { [weak coordinator] focused in
            coordinator?.setFocused(focused)
        }
        field.onGainFocusFromInput = {
            onClearMissed()
        }
        coordinator.textField = field
        return field
    }

    func updateNSView(_ nsView: FindNSTextField, context: Context) {
        context.coordinator.parent = self
        coordinator.textField = nsView
        nsView.isEnabled = isEnabled
        let targetFont = NSFont.systemFont(ofSize: pointSize)
        if nsView.font != targetFont {
            nsView.font = targetFont
        }
        if nsView.currentEditor() == nil, nsView.stringValue != text {
            nsView.stringValue = text
        }
        nsView.onFocusChange = { [weak coordinator] focused in
            coordinator?.setFocused(focused)
        }
        nsView.onGainFocusFromInput = {
            onClearMissed()
        }
    }

    @MainActor
    final class Delegate: NSObject, NSTextFieldDelegate {
        var parent: FindTextFieldRepresentable

        init(parent: FindTextFieldRepresentable) {
            self.parent = parent
        }

        func controlTextDidBeginEditing(_ _: Notification) {
            parent.onClearMissed()
            parent.coordinator.setFocused(true)
        }

        func controlTextDidEndEditing(_ _: Notification) {
            parent.coordinator.setFocused(false)
        }

        func controlTextDidChange(_ obj: Notification) {
            guard let field = obj.object as? NSTextField else {
                return
            }
            parent.text = field.stringValue
            parent.onClearMissed()
        }

        func control(
            _ control: NSControl,
            textView _: NSTextView,
            doCommandBy commandSelector: Selector
        ) -> Bool {
            if commandSelector == #selector(NSResponder.insertNewline(_:)) {
                let back = NSApp.currentEvent?.modifierFlags.contains(.shift) ?? false
                parent.onSubmit(back)
                return true
            }
            if commandSelector == #selector(NSResponder.cancelOperation(_:)) {
                parent.onEscape()
                return true
            }
            if commandSelector == #selector(NSResponder.moveUp(_:))
                || commandSelector == #selector(NSResponder.moveDown(_:))
                || commandSelector == #selector(NSResponder.pageUp(_:))
                || commandSelector == #selector(NSResponder.pageDown(_:)) {
                return true
            }
            return false
        }
    }
}
