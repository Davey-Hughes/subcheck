import Foundation

/// Modifier flags formatted in canonical macOS display order (`⌃`, `⌥`, `⇧`, `⌘`).
public struct KeyModifiers: OptionSet, Sendable, Equatable {
    public let rawValue: Int

    public init(rawValue: Int) {
        self.rawValue = rawValue
    }

    public static let control = KeyModifiers(rawValue: 1 << 0)
    public static let option = KeyModifiers(rawValue: 1 << 1)
    public static let shift = KeyModifiers(rawValue: 1 << 2)
    public static let command = KeyModifiers(rawValue: 1 << 3)
}

/// One row in the Keyboard Shortcuts reference sheet.
public struct ShortcutEntry: Equatable, Sendable {
    public let shortcut: String
    public let description: String

    public init(shortcut: String, description: String) {
        self.shortcut = shortcut
        self.description = description
    }
}

/// One titled section in the Keyboard Shortcuts reference sheet.
public struct ShortcutGroup: Equatable, Sendable {
    public let title: String
    public let entries: [ShortcutEntry]

    public init(title: String, entries: [ShortcutEntry]) {
        self.title = title
        self.entries = entries
    }
}

/// Formats keyboard shortcuts and shortcut reference groups using native macOS glyphs.
public enum KeyFormatting {
    private static let keySymbols: [String: String] = [
        "return": "↩",
        "enter": "⌤",
        "escape": "⎋",
        "esc": "⎋",
        "home": "↖",
        "end": "↘",
        "pgup": "⇞",
        "pageup": "⇞",
        "pgdown": "⇟",
        "pagedown": "⇟",
        "up": "↑",
        "down": "↓",
        "left": "←",
        "right": "→",
        "backspace": "⌫",
        "delete": "⌫",
        "tab": "⇥",
        "space": "Space",
    ]

    /// Formats `modifiers` and `key` with canonical Apple modifier symbols (`⌃⌥⇧⌘`).
    public static func format(modifiers: KeyModifiers, key: String) -> String {
        var prefix = ""
        if modifiers.contains(.control) { prefix += "⌃" }
        if modifiers.contains(.option) { prefix += "⌥" }
        if modifiers.contains(.shift) { prefix += "⇧" }
        if modifiers.contains(.command) { prefix += "⌘" }
        return prefix + displayKey(key)
    }

    /// Translates a shortcut string such as `"Ctrl+Shift+O"` or `"Return"` into macOS glyphs.
    public static func nativeShortcut(_ sequence: String) -> String {
        let trimmed = sequence.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            return ""
        }
        let parts = trimmed.split(separator: "+", omittingEmptySubsequences: false).map(String.init)
        var modifiers: KeyModifiers = []
        var keyParts: [String] = []
        for (index, part) in parts.enumerated() {
            let isLast = index == parts.count - 1
            if !isLast {
                switch part.lowercased() {
                case "ctrl", "cmd", "command", "meta":
                    modifiers.insert(.command)
                case "control":
                    modifiers.insert(.control)
                case "alt", "opt", "option":
                    modifiers.insert(.option)
                case "shift":
                    modifiers.insert(.shift)
                default:
                    keyParts.append(part)
                }
            } else {
                keyParts.append(part)
            }
        }
        let key = keyParts.joined(separator: "+")
        return format(modifiers: modifiers, key: key)
    }

    /// Grouped keyboard shortcuts matching the application menu bar and `KeyRouter`.
    public static let shortcutGroups: [ShortcutGroup] = [
        ShortcutGroup(
            title: "Navigation",
            entries: [
                ShortcutEntry(shortcut: "J / ↓", description: "Next finding"),
                ShortcutEntry(shortcut: "K / ↑", description: "Previous finding"),
                ShortcutEntry(shortcut: "\(nativeShortcut("Home")) / G", description: "First finding"),
                ShortcutEntry(
                    shortcut: "\(nativeShortcut("End")) / \(nativeShortcut("Shift+G"))",
                    description: "Last finding"
                ),
                ShortcutEntry(
                    shortcut: "\(nativeShortcut("PgUp")) / \(nativeShortcut("PgDown"))",
                    description: "Page up / down"
                ),
                ShortcutEntry(shortcut: "N / P", description: "Next / previous episode"),
                ShortcutEntry(shortcut: nativeShortcut("Return"), description: "Show or hide each episode"),
                ShortcutEntry(shortcut: nativeShortcut("Cmd+F"), description: "Find"),
                ShortcutEntry(shortcut: "F", description: "Cycle filter"),
            ]
        ),
        ShortcutGroup(
            title: "Decisions & Editing",
            entries: [
                ShortcutEntry(shortcut: "A", description: "Accept"),
                ShortcutEntry(shortcut: "R", description: "Reject"),
                ShortcutEntry(shortcut: "E", description: "Edit wording"),
                ShortcutEntry(shortcut: "L", description: "Keep the line break"),
                ShortcutEntry(shortcut: "X", description: "Back to undecided"),
                ShortcutEntry(shortcut: "U / \(nativeShortcut("Cmd+Z"))", description: "Undo"),
                ShortcutEntry(shortcut: nativeShortcut("Cmd+C"), description: "Copy subtitle line"),
            ]
        ),
        ShortcutGroup(
            title: "Video",
            entries: [
                ShortcutEntry(shortcut: "O", description: "Show in video"),
                ShortcutEntry(shortcut: nativeShortcut("Space"), description: "Play/Pause"),
                ShortcutEntry(shortcut: "← / →", description: "Back / forward 5 s"),
                ShortcutEntry(shortcut: ", / .", description: "Back / forward 1 s"),
                ShortcutEntry(shortcut: "[ / ]", description: "Previous / next frame"),
                ShortcutEntry(shortcut: nativeShortcut("Shift+O"), description: "Close video"),
            ]
        ),
        ShortcutGroup(
            title: "Reviews, View & Jobs",
            entries: [
                ShortcutEntry(shortcut: nativeShortcut("Cmd+N"), description: "Check a Folder…"),
                ShortcutEntry(shortcut: nativeShortcut("Cmd+O"), description: "Open review"),
                ShortcutEntry(
                    shortcut: "\(nativeShortcut("Cmd+1")) / \(nativeShortcut("Cmd+2"))",
                    description: "List / One by One"
                ),
                ShortcutEntry(shortcut: "V", description: "Show folders / newest check"),
                ShortcutEntry(shortcut: "C", description: "Check episode again"),
                ShortcutEntry(shortcut: nativeShortcut("Shift+A"), description: "Apply fixes"),
                ShortcutEntry(shortcut: nativeShortcut("Shift+D"), description: "Preview fixes"),
                ShortcutEntry(shortcut: nativeShortcut("Cmd+,"), description: "Settings"),
                ShortcutEntry(shortcut: nativeShortcut("Cmd+W"), description: "Close"),
                ShortcutEntry(shortcut: "Q / \(nativeShortcut("Cmd+Q"))", description: "Quit"),
                ShortcutEntry(shortcut: "?", description: "Keyboard shortcuts"),
            ]
        ),
    ]

    private static func displayKey(_ key: String) -> String {
        if let mapped = keySymbols[key.lowercased()] {
            return mapped
        }
        if key.count == 1 {
            return key.uppercased()
        }
        return key
    }
}
