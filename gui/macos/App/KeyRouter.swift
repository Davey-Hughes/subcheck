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
    ///
    /// `unshifted` is what the key types with no modifier held; left out, what `event` typed stands for it.
    static func shouldRouteKey(
        event: NSEvent,
        isEditingText: Bool,
        hasOpenSheet: Bool,
        isMenuOpen: Bool,
        isMainOrPopOutKey: Bool,
        isPopOutKey: Bool = false,
        unshifted: String? = nil
    ) -> KeyAction? {
        guard event.type == .keyDown else {
            return nil
        }
        guard !isEditingText, !hasOpenSheet, !isMenuOpen, isMainOrPopOutKey else {
            return nil
        }

        let mods = event.modifierFlags.intersection([.command, .option, .control, .shift])
        let typed = event.charactersIgnoringModifiers ?? ""
        let chars = shortcutCharacters(typed: typed, unshifted: unshifted ?? typed, keyCode: event.keyCode)
        let actualChars = event.characters ?? ""
        let lower = chars.lowercased()
        let scalar = chars.unicodeScalars.first?.value

        if mods == [.command] {
            // With ⌘ held a non-Latin layout gives the Latin letter in `characters`, and its own mark
            // can be ASCII without it (Hebrew types an apostrophe on W), which has no fallback.
            if isPopOutKey && (lower == "w" || actualChars.lowercased() == "w") {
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

    // The keys the shortcuts above are spelled with, by where the ANSI layout has them (the
    // `kVK_ANSI_*` codes of Carbon's Events.h).
    private static let ansiKeys: [UInt16: String] = [
        0: "a", 2: "d", 3: "f", 5: "g", 7: "x", 8: "c", 9: "v", 12: "q", 13: "w", 14: "e", 15: "r",
        31: "o", 32: "u", 35: "p", 37: "l", 38: "j", 40: "k", 45: "n",
        30: "]", 33: "[", 43: ",", 47: ".",
    ]

    /// The characters a key press is matched by: what it `typed`, or, under a layout whose letters are not Latin, the key's ANSI one.
    ///
    /// A Russian, Greek, Hebrew or Arabic layout types a letter no shortcut is spelled with, so the
    /// key's place on the keyboard stands for it. The key's `unshifted` character tells the layout,
    /// since with Shift an Arabic or Hebrew letter key can type a Latin mark or nothing. Only a
    /// character past the Latin blocks counts: a Latin layout's own letters (ü, ö, ı, some of them
    /// on these keys) stay what they are, and do nothing here.
    static func shortcutCharacters(typed: String, unshifted: String, keyCode: UInt16) -> String {
        guard let first = unshifted.unicodeScalars.first?.value,
              first >= 0x0370,
              !(0x1E00...0x1EFF).contains(first),
              let ansi = ansiKeys[keyCode]
        else {
            return typed
        }
        return ansi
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
            isPopOutKey: isPopOut,
            unshifted: event.characters(byApplyingModifiers: [])
        ) else {
            return false
        }

        // Taken all the same, so that the repeat does not go on to the window as a key no one
        // wanted.
        if event.isARepeat, !Self.repeatsWhileHeld(action) {
            return true
        }

        return environment.onAction(action)
    }

    /// Whether a held key's repeats run `action` again: all but the keys that decide a finding or take a decision back.
    ///
    /// Review moves on to the next finding after each decision, so a held A, R or X would decide
    /// one finding after another down the list, and a held U take a session's decisions back.
    static func repeatsWhileHeld(_ action: KeyAction) -> Bool {
        switch action {
        case .accept, .reject, .clear, .undo:
            return false
        default:
            return true
        }
    }
}
