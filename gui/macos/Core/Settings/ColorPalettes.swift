import AppKit
import SwiftUI

/// Color palettes matching `gui/qt/src/words.cpp`, including colorblind-safe alternatives.
public enum PaletteID: String, CaseIterable, Codable, Sendable {
    case `default`
    case deuteran
    case protan
    case tritan
    case monochrome

    /// Initializes a palette from its persisted key, falling back to `.default` when unrecognized.
    public init(key: String) {
        self = PaletteID(rawValue: key) ?? .default
    }

    /// User-facing label shown in the Settings window.
    public var label: String {
        switch self {
        case .default:
            "Default"
        case .deuteran:
            "Deuteranomaly/deuteranopia"
        case .protan:
            "Protanomaly/protanopia"
        case .tritan:
            "Tritanomaly/tritanopia"
        case .monochrome:
            "Little or no colour vision"
        }
    }
}

/// Exact sRGB hex strings for one palette on either a light or dark background.
public struct PaletteHexTones: Equatable, Sendable {
    public let added: String
    public let removed: String
    public let accepted: String
    public let rejected: String
    public let pending: String
    public let mixed: String
    public let removedTint: String
    public let addedTint: String
    public let typo: String
    public let timing: String
    public let retime: String
    public let warn: String
    public let error: String

    init(
        removed: String,
        added: String,
        removedTint: String,
        addedTint: String,
        pending: String,
        mixed: String,
        typo: String,
        timing: String
    ) {
        self.added = added
        self.removed = removed
        self.accepted = added
        self.rejected = removed
        self.pending = pending
        self.mixed = mixed
        self.removedTint = removedTint
        self.addedTint = addedTint
        self.typo = typo
        self.timing = timing
        self.retime = timing
        self.warn = mixed
        self.error = removed
    }
}

/// Semantic colors for diff highlighting, finding states, badges, warnings, and errors.
public struct PaletteColors: Sendable {
    public let added: Color
    public let removed: Color
    public let accepted: Color
    public let rejected: Color
    public let pending: Color
    public let mixed: Color
    public let removedTint: Color
    public let addedTint: Color
    public let typo: Color
    public let timing: Color
    public let retime: Color
    public let warn: Color
    public let error: Color

    /// Returns the raw hex tones for `id` in either light (`dark: false`) or dark (`dark: true`) mode.
    public static func tones(for id: PaletteID, dark: Bool) -> PaletteHexTones {
        let pair = table[id] ?? table[.default]!
        return dark ? pair.dark : pair.light
    }

    /// Returns fixed colors resolved for either a light or dark surface (used e.g. on dark preview tiles).
    public static func resolved(for id: PaletteID, dark: Bool) -> PaletteColors {
        let hex = tones(for: id, dark: dark)
        return PaletteColors(
            added: color(hex: hex.added),
            removed: color(hex: hex.removed),
            accepted: color(hex: hex.accepted),
            rejected: color(hex: hex.rejected),
            pending: color(hex: hex.pending),
            mixed: color(hex: hex.mixed),
            removedTint: color(hex: hex.removedTint),
            addedTint: color(hex: hex.addedTint),
            typo: color(hex: hex.typo),
            timing: color(hex: hex.timing),
            retime: color(hex: hex.retime),
            warn: color(hex: hex.warn),
            error: color(hex: hex.error)
        )
    }

    /// Returns dynamic colors that automatically adapt to the current macOS light/dark appearance.
    public static func adaptive(for id: PaletteID) -> PaletteColors {
        let light = tones(for: id, dark: false)
        let dark = tones(for: id, dark: true)
        return PaletteColors(
            added: dynamicColor(light: light.added, dark: dark.added),
            removed: dynamicColor(light: light.removed, dark: dark.removed),
            accepted: dynamicColor(light: light.accepted, dark: dark.accepted),
            rejected: dynamicColor(light: light.rejected, dark: dark.rejected),
            pending: dynamicColor(light: light.pending, dark: dark.pending),
            mixed: dynamicColor(light: light.mixed, dark: dark.mixed),
            removedTint: dynamicColor(light: light.removedTint, dark: dark.removedTint),
            addedTint: dynamicColor(light: light.addedTint, dark: dark.addedTint),
            typo: dynamicColor(light: light.typo, dark: dark.typo),
            timing: dynamicColor(light: light.timing, dark: dark.timing),
            retime: dynamicColor(light: light.retime, dark: dark.retime),
            warn: dynamicColor(light: light.warn, dark: dark.warn),
            error: dynamicColor(light: light.error, dark: dark.error)
        )
    }

    private static let table: [PaletteID: (light: PaletteHexTones, dark: PaletteHexTones)] = [
        .default: (
            PaletteHexTones(
                removed: "#c62828",
                added: "#1a7f37",
                removedTint: "#f19d9d",
                addedTint: "#4ce678",
                pending: "#1f5fbf",
                mixed: "#9a6700",
                typo: "#dbe7fb",
                timing: "#f1e5c6"
            ),
            PaletteHexTones(
                removed: "#ff7b72",
                added: "#56d364",
                removedTint: "#943841",
                addedTint: "#1d633a",
                pending: "#8ab4f8",
                mixed: "#e3b341",
                typo: "#1e3557",
                timing: "#4a3b12"
            )
        ),
        .deuteran: (
            PaletteHexTones(
                removed: "#c73800",
                added: "#0073ad",
                removedTint: "#ed9d7e",
                addedTint: "#c9e8f7",
                pending: "#57606a",
                mixed: "#80680a",
                typo: "#dbe7fb",
                timing: "#f1e5c6"
            ),
            PaletteHexTones(
                removed: "#ff9166",
                added: "#5cc8ff",
                removedTint: "#70301a",
                addedTint: "#0e4d73",
                pending: "#d0d7de",
                mixed: "#f2d45c",
                typo: "#1e3557",
                timing: "#4a3b12"
            )
        ),
        .protan: (
            PaletteHexTones(
                removed: "#8f6300",
                added: "#0069d1",
                removedTint: "#e6b64c",
                addedTint: "#7eb5ed",
                pending: "#57606a",
                mixed: "#d02536",
                typo: "#dbe7fb",
                timing: "#f1e5c6"
            ),
            PaletteHexTones(
                removed: "#ffb000",
                added: "#6cb6ff",
                removedTint: "#6e4600",
                addedTint: "#114a80",
                pending: "#d0d7de",
                mixed: "#e87d88",
                typo: "#1e3557",
                timing: "#4a3b12"
            )
        ),
        .tritan: (
            PaletteHexTones(
                removed: "#d61100",
                added: "#00757f",
                removedTint: "#f09b94",
                addedTint: "#4cd9e6",
                pending: "#57606a",
                mixed: "#3367cc",
                typo: "#dbe7fb",
                timing: "#f1c6f1"
            ),
            PaletteHexTones(
                removed: "#ff6052",
                added: "#1aecff",
                removedTint: "#a12217",
                addedTint: "#0b4b50",
                pending: "#d0d7de",
                mixed: "#648bd8",
                typo: "#1e3557",
                timing: "#8b188b"
            )
        ),
        .monochrome: (
            PaletteHexTones(
                removed: "#646a73",
                added: "#111315",
                removedTint: "#e3e5e7",
                addedTint: "#b4b9c0",
                pending: "#57606a",
                mixed: "#6a7079",
                typo: "#e3e5e7",
                timing: "#c9cdd1"
            ),
            PaletteHexTones(
                removed: "#a9afb7",
                added: "#ffffff",
                removedTint: "#33373c",
                addedTint: "#6a7079",
                pending: "#c8cdd3",
                mixed: "#8f959d",
                typo: "#2e3238",
                timing: "#565b63"
            )
        ),
    ]

    private static func dynamicColor(light: String, dark: String) -> Color {
        let lightColor = nsColor(hex: light)
        let darkColor = nsColor(hex: dark)
        let dynamic = NSColor(name: nil) { appearance in
            let match = appearance.bestMatch(from: [.darkAqua, .aqua])
            return match == .darkAqua ? darkColor : lightColor
        }
        return Color(nsColor: dynamic)
    }

    private static func color(hex: String) -> Color {
        Color(nsColor: nsColor(hex: hex))
    }

    private static func nsColor(hex: String) -> NSColor {
        let value = UInt32(hex.dropFirst(), radix: 16) ?? 0
        let red = CGFloat((value >> 16) & 0xFF) / 255.0
        let green = CGFloat((value >> 8) & 0xFF) / 255.0
        let blue = CGFloat(value & 0xFF) / 255.0
        return NSColor(srgbRed: red, green: green, blue: blue, alpha: 1.0)
    }
}
