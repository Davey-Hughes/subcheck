import AppKit
import SubcheckCore
import SwiftUI

/// Formats fatal session error text and optional startup launch notes without duplicating suffixes.
enum FatalErrorAlertContent {
    static let title = "subcheck"

    static func message(fatalText: String, launchNote: String? = nil) -> String {
        let trimmedNote = launchNote?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        guard !trimmedNote.isEmpty else {
            return fatalText
        }
        if fatalText == trimmedNote || fatalText.hasSuffix("\n\n\(trimmedNote)") {
            return fatalText
        }
        if fatalText.isEmpty {
            return trimmedNote
        }
        return "\(fatalText)\n\n\(trimmedNote)"
    }
}

/// Presents a native modal `NSAlert` sheet when `bridge.fatalText` becomes non-empty and exits via `dismissFatal()`.
@MainActor
final class FatalErrorAlertPresenter {
    private weak var activeAlertWindow: NSWindow?
    private var sheetObserver: (any NSObjectProtocol)?
    private var escapeMonitor: Any?
    private var presentedMessage: String?
    private var pendingDismissAction: (@MainActor () -> Void)?

    isolated deinit {
        tearDownObservers()
    }

    func update(
        fatalText: String,
        launchNote: String? = nil,
        hostWindow: NSWindow?,
        onBeforePresent: @escaping @MainActor () -> Void,
        onDismiss: @escaping @MainActor () -> Void
    ) {
        guard !fatalText.isEmpty else {
            dismissIfOpen()
            return
        }
        let message = FatalErrorAlertContent.message(fatalText: fatalText, launchNote: launchNote)
        guard presentedMessage != message || activeAlertWindow == nil else {
            return
        }
        guard let hostWindow else {
            return
        }

        onBeforePresent()
        if let existing = activeAlertWindow, existing.sheetParent === hostWindow {
            return
        }

        pendingDismissAction = onDismiss
        if let attached = hostWindow.attachedSheet, attached !== activeAlertWindow {
            if let panel = attached as? NSSavePanel {
                hostWindow.endSheet(panel, returnCode: .cancel)
            }
            waitForAttachedSheetToClear(on: hostWindow, message: message)
            return
        }

        presentAlert(message: message, on: hostWindow)
    }

    func dismissIfOpen() {
        tearDownObservers()
        if let alertWindow = activeAlertWindow {
            activeAlertWindow = nil
            if let parent = alertWindow.sheetParent {
                parent.endSheet(alertWindow, returnCode: .cancel)
            } else {
                alertWindow.orderOut(nil)
            }
        }
        presentedMessage = nil
        pendingDismissAction = nil
    }

    private func waitForAttachedSheetToClear(
        on hostWindow: NSWindow,
        message: String
    ) {
        if let sheetObserver {
            NotificationCenter.default.removeObserver(sheetObserver)
            self.sheetObserver = nil
        }
        sheetObserver = NotificationCenter.default.addObserver(
            forName: NSWindow.didEndSheetNotification,
            object: hostWindow,
            queue: .main
        ) { [weak self, weak hostWindow] _ in
            MainActor.assumeIsolated {
                guard let self, let hostWindow else {
                    return
                }
                if let observer = self.sheetObserver {
                    NotificationCenter.default.removeObserver(observer)
                    self.sheetObserver = nil
                }
                if hostWindow.attachedSheet == nil {
                    self.presentAlert(message: message, on: hostWindow)
                }
            }
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(350)) { [weak self, weak hostWindow] in
            MainActor.assumeIsolated {
                guard let self, let hostWindow, self.activeAlertWindow == nil, hostWindow.attachedSheet == nil else {
                    return
                }
                if let observer = self.sheetObserver {
                    NotificationCenter.default.removeObserver(observer)
                    self.sheetObserver = nil
                }
                self.presentAlert(message: message, on: hostWindow)
            }
        }
    }

    private func presentAlert(
        message: String,
        on hostWindow: NSWindow
    ) {
        guard hostWindow.attachedSheet == nil else {
            return
        }

        let alert = NSAlert()
        alert.alertStyle = .critical
        alert.messageText = FatalErrorAlertContent.title
        alert.informativeText = message
        let okButton = alert.addButton(withTitle: "OK")
        okButton.keyEquivalent = "\r"

        presentedMessage = message
        activeAlertWindow = alert.window

        installEscapeMonitor(for: alert.window, okButton: okButton)

        if hostWindow.isMiniaturized {
            hostWindow.deminiaturize(nil)
            hostWindow.makeKeyAndOrderFront(nil)
        } else if !hostWindow.isVisible {
            hostWindow.makeKeyAndOrderFront(nil)
        }

        let capturedWindow = alert.window
        alert.beginSheetModal(for: hostWindow) { [weak self] response in
            MainActor.assumeIsolated {
                guard let self else {
                    return
                }
                self.removeEscapeMonitor()
                if self.activeAlertWindow === capturedWindow {
                    self.activeAlertWindow = nil
                    self.presentedMessage = nil
                }
                let dismissAction = self.pendingDismissAction
                self.pendingDismissAction = nil
                if response == .alertFirstButtonReturn {
                    dismissAction?()
                }
            }
        }
    }

    private func installEscapeMonitor(for alertWindow: NSWindow, okButton: NSButton) {
        removeEscapeMonitor()
        escapeMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak alertWindow, weak okButton] event in
            nonisolated(unsafe) let localEvent = event
            let consumed = MainActor.assumeIsolated {
                guard let alertWindow,
                      let okButton,
                      NSApp.keyWindow === alertWindow,
                      localEvent.keyCode == 53,
                      localEvent.modifierFlags.intersection([.command, .option, .control, .shift]).isEmpty
                else {
                    return false
                }
                okButton.performClick(nil)
                return true
            }
            return consumed ? nil : event
        }
    }

    private func removeEscapeMonitor() {
        if let escapeMonitor {
            NSEvent.removeMonitor(escapeMonitor)
            self.escapeMonitor = nil
        }
    }

    private func tearDownObservers() {
        removeEscapeMonitor()
        if let sheetObserver {
            NotificationCenter.default.removeObserver(sheetObserver)
            self.sheetObserver = nil
        }
    }
}

private struct FatalErrorAlertModifier: ViewModifier {
    let fatalText: String
    let launchNote: String?
    let onBeforePresent: @MainActor () -> Void
    let onDismiss: @MainActor () -> Void

    @SwiftUI.State private var presenter = FatalErrorAlertPresenter()
    @SwiftUI.State private var hostWindow: NSWindow?

    func body(content: Content) -> some View {
        content
            .background(
                WindowReader { window in
                    hostWindow = window
                    syncAlert()
                }
            )
            .onAppear {
                syncAlert()
            }
            .onChange(of: fatalText) { _, _ in
                syncAlert()
            }
    }

    private func syncAlert() {
        presenter.update(
            fatalText: fatalText,
            launchNote: launchNote,
            hostWindow: hostWindow,
            onBeforePresent: onBeforePresent,
            onDismiss: onDismiss
        )
    }
}

extension View {
    /// Attaches native modal `FatalErrorAlert` presentation synced to `fatalText`.
    func fatalErrorAlert(
        fatalText: String,
        launchNote: String? = nil,
        onBeforePresent: @escaping @MainActor () -> Void = {},
        onDismiss: @escaping @MainActor () -> Void
    ) -> some View {
        modifier(
            FatalErrorAlertModifier(
                fatalText: fatalText,
                launchNote: launchNote,
                onBeforePresent: onBeforePresent,
                onDismiss: onDismiss
            )
        )
    }
}
