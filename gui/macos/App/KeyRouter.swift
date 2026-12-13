import AppKit
import Darwin
import Foundation

/// Resolves the bundled MoltenVK ICD manifest path inside `bundleResourceURL`, or `nil` when absent.
func resolveBundledVulkanICD(bundleResourceURL: URL?) -> String? {
    guard let bundleResourceURL else {
        return nil
    }
    let icdURL = bundleResourceURL
        .appendingPathComponent("vulkan", isDirectory: true)
        .appendingPathComponent("icd.d", isDirectory: true)
        .appendingPathComponent("MoltenVK_icd.json", isDirectory: false)
    var isDirectory: ObjCBool = false
    guard FileManager.default.fileExists(atPath: icdURL.path, isDirectory: &isDirectory),
          !isDirectory.boolValue
    else {
        return nil
    }
    return icdURL.path
}

/// Overrides `VK_DRIVER_FILES` and `VK_ICD_FILENAMES` when a bundled MoltenVK ICD manifest is present.
@discardableResult
func applyBundledVulkanICD(bundleResourceURL: URL?) -> String? {
    guard let icdPath = resolveBundledVulkanICD(bundleResourceURL: bundleResourceURL) else {
        return nil
    }
    setenv("VK_DRIVER_FILES", icdPath, 1)
    setenv("VK_ICD_FILENAMES", icdPath, 1)
    return icdPath
}

/// Review and playback keyboard actions handled outside text fields and modal sheets.
enum KeyAction: Equatable, Sendable {
    // Navigation
    case nextFinding
    case previousFinding
    case firstFinding
    case lastFinding
    case pageUp
    case pageDown
    case nextEpisode
    case previousEpisode
    case toggleExpand
    case cycleFilter

    // Decisions & Editing
    case accept
    case reject
    case edit
    case previewLineBreak
    case clear
    case undo

    // Video
    case play
    case playPause
    case seekBack5
    case seekForward5
    case seekBack1
    case seekForward1
    case previousFrame
    case nextFrame
    case closeVideo
    case popInVideo

    // Reviews, View & Jobs
    case switchView
    case recheckCurrent
    case openApply
    case previewFixes
    case quit
    case showShortcuts
}

/// Global AppKit `.keyDown` monitor routing single-letter, punctuation, navigation, and pop-out keys.
@MainActor
final class KeyRouter {
    struct Environment {
        var mainWindow: () -> NSWindow? = { nil }
        var popOutWindow: () -> NSWindow? = { nil }
        var isPopOutActive: () -> Bool = { false }
        var isEditingText: () -> Bool = { false }
        var hasOpenSheet: () -> Bool = { false }
        var onAction: (KeyAction) -> Bool = { _ in false }
    }

    private var environment: Environment
    private var monitor: Any?
    private var observers: [any NSObjectProtocol] = []
    private var openMenuIDs: Set<ObjectIdentifier> = []

    var isMenuOpen: Bool {
        !openMenuIDs.isEmpty
    }

    init(environment: Environment = Environment()) {
        self.environment = environment
    }

    isolated deinit {
        uninstall()
    }

    func updateEnvironment(_ environment: Environment) {
        self.environment = environment
    }

    /// Installs the local `.keyDown` monitor and menu-tracking observers. Idempotent.
    func install() {
        guard monitor == nil else {
            return
        }
        let center = NotificationCenter.default
        let beginObserver = center.addObserver(
            forName: NSMenu.didBeginTrackingNotification,
            object: nil,
            queue: .main
        ) { [weak self] notification in
            let id = (notification.object as? NSMenu).map(ObjectIdentifier.init)
            MainActor.assumeIsolated {
                if let id {
                    self?.openMenuIDs.insert(id)
                }
            }
        }
        let endObserver = center.addObserver(
            forName: NSMenu.didEndTrackingNotification,
            object: nil,
            queue: .main
        ) { [weak self] notification in
            let id = (notification.object as? NSMenu).map(ObjectIdentifier.init)
            MainActor.assumeIsolated {
                if let id {
                    self?.openMenuIDs.remove(id)
                } else {
                    self?.openMenuIDs.removeAll()
                }
            }
        }
        let resignObserver = center.addObserver(
            forName: NSApplication.didResignActiveNotification,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated {
                self?.openMenuIDs.removeAll()
            }
        }
        observers = [beginObserver, endObserver, resignObserver]

        monitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self] event in
            nonisolated(unsafe) let localEvent = event
            let consumed = MainActor.assumeIsolated {
                self?.handle(localEvent) ?? false
            }
            return consumed ? nil : event
        }
    }

    /// Removes the local key monitor and menu-tracking observers.
    func uninstall() {
        if let monitor {
            NSEvent.removeMonitor(monitor)
            self.monitor = nil
        }
        let center = NotificationCenter.default
        for observer in observers {
            center.removeObserver(observer)
        }
        observers.removeAll()
        openMenuIDs.removeAll()
    }

    /// Pure shortcut classifier matching `gui/qt/qml/Main.qml`, suppressed in text fields, sheets, menus, and secondary windows.
    static func shouldRouteKey(
        event: NSEvent,
        isEditingText: Bool,
        hasOpenSheet: Bool,
        isMenuOpen: Bool,
        isMainOrPopOutKey: Bool,
        isPopOutKey: Bool = false
    ) -> KeyAction? {
        guard event.type == .keyDown else {
            return nil
        }
        guard !isEditingText, !hasOpenSheet, !isMenuOpen, isMainOrPopOutKey else {
            return nil
        }

        let mods = event.modifierFlags.intersection([.command, .option, .control, .shift])
        let chars = event.charactersIgnoringModifiers ?? ""
        let actualChars = event.characters ?? ""
        let lower = chars.lowercased()
        let scalar = chars.unicodeScalars.first?.value

        if mods == [.command] {
            if isPopOutKey && lower == "w" {
                return .popInVideo
            }
            return nil
        }

        guard mods.isSubset(of: [.shift]) else {
            return nil
        }

        if chars == "?" || actualChars == "?" {
            return .showShortcuts
        }

        if mods == [.shift] {
            switch lower {
            case "o":
                return .closeVideo
            case "a":
                return .openApply
            case "d":
                return .previewFixes
            case "g":
                return .lastFinding
            default:
                return nil
            }
        }

        if event.keyCode == 36 || chars == "\r" || chars == "\n"
            || event.keyCode == 76 || chars == "\u{03}" {
            return .toggleExpand
        }
        if event.keyCode == 49 || chars == " " {
            return .playPause
        }
        if event.keyCode == 126 || scalar == UInt32(NSUpArrowFunctionKey) {
            return .previousFinding
        }
        if event.keyCode == 125 || scalar == UInt32(NSDownArrowFunctionKey) {
            return .nextFinding
        }
        if event.keyCode == 123 || scalar == UInt32(NSLeftArrowFunctionKey) {
            return .seekBack5
        }
        if event.keyCode == 124 || scalar == UInt32(NSRightArrowFunctionKey) {
            return .seekForward5
        }
        if event.keyCode == 115 || scalar == UInt32(NSHomeFunctionKey) {
            return .firstFinding
        }
        if event.keyCode == 119 || scalar == UInt32(NSEndFunctionKey) {
            return .lastFinding
        }
        if event.keyCode == 116 || scalar == UInt32(NSPageUpFunctionKey) {
            return .pageUp
        }
        if event.keyCode == 121 || scalar == UInt32(NSPageDownFunctionKey) {
            return .pageDown
        }

        switch lower {
        case "a":
            return .accept
        case "r":
            return .reject
        case "x":
            return .clear
        case "e":
            return .edit
        case "l":
            return .previewLineBreak
        case "o":
            return .play
        case "c":
            return .recheckCurrent
        case "n":
            return .nextEpisode
        case "p":
            return .previousEpisode
        case "v":
            return .switchView
        case "j":
            return .nextFinding
        case "k":
            return .previousFinding
        case "g":
            return .firstFinding
        case "f":
            return .cycleFilter
        case "u":
            return .undo
        case "q":
            return .quit
        case ",":
            return .seekBack1
        case ".":
            return .seekForward1
        case "[":
            return .previousFrame
        case "]":
            return .nextFrame
        default:
            return nil
        }
    }

    private func handle(_ event: NSEvent) -> Bool {
        let keyWindow = NSApp.keyWindow
        let mainWindow = environment.mainWindow()
        let popOutWindow = environment.popOutWindow()
        let isMain = mainWindow != nil && keyWindow === mainWindow
        let isPopOut = popOutWindow != nil && keyWindow === popOutWindow && environment.isPopOutActive()
        let isMainOrPopOutKey = isMain || isPopOut

        let responder = keyWindow?.firstResponder
        let responderIsText = (responder is NSText) || (responder is NSTextField)
        let isEditingText = responderIsText || environment.isEditingText()

        let systemHasSheet = (mainWindow?.attachedSheet != nil)
            || (keyWindow?.attachedSheet != nil)
            || (keyWindow?.sheetParent != nil)
            || (NSApp.modalWindow != nil)
            || NSApp.windows.contains { $0.isVisible && ($0.attachedSheet != nil || $0.sheetParent != nil) }
        let hasOpenSheet = systemHasSheet || environment.hasOpenSheet()

        guard let action = Self.shouldRouteKey(
            event: event,
            isEditingText: isEditingText,
            hasOpenSheet: hasOpenSheet,
            isMenuOpen: isMenuOpen,
            isMainOrPopOutKey: isMainOrPopOutKey,
            isPopOutKey: isPopOut
        ) else {
            return false
        }

        return environment.onAction(action)
    }
}
