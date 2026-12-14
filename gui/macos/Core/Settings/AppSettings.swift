import Foundation
import Observation

/// Review window layout mode persisted across runs.
public enum LayoutMode: String, CaseIterable, Codable, Sendable {
    case list
    case oneByOne
}

/// Findings list row density persisted across runs.
public enum RowStyle: String, CaseIterable, Codable, Sendable {
    case compact
    case twoLines
    case rich
}

/// User preferences backed by `UserDefaults`, applying and persisting immediately on mutation.
@MainActor
@Observable
public final class AppSettings {
    public static let minTextSize = 6.0
    public static let maxTextSize = 24.0
    public static let textSizeStep = 0.5

    private enum Key {
        static let palette = "look/colours"
        static let windowTextSize = "text/window"
        static let listTextSize = "text/list"
        static let detailTextSize = "text/details"
        static let videoFollows = "video/follows"
        static let layout = "view/layout"
        static let rowStyle = "rows/style"
        static let noFindingsLast = "view/noFindingsLast"
        static let applyKeepBackup = "apply/keepBackup"
        static let applyFullCheck = "apply/fullCheck"
        static let applyKaraoke = "apply/karaoke"
        static let lastScanDir = "scan/lastDir"
        static let lastScanLlm = "scan/lastLlm"
        static let lastScanLangs = "scan/lastLangs"
        static let lastTracksDir = "apply/lastTracksDir"
        static let lastToolDir = "tools/lastDir"
        static let lastExtractDir = "tools/lastExtractDir"
    }

    @ObservationIgnored
    private let defaults: UserDefaults

    public var palette: PaletteID {
        didSet { persistIfChanged(palette.rawValue, old: oldValue.rawValue, key: Key.palette) }
    }

    private var _windowTextSize: Double?
    public var windowTextSize: Double? {
        get { _windowTextSize }
        set { setTextSize(&_windowTextSize, to: newValue, forKey: Key.windowTextSize) }
    }

    private var _listTextSize: Double?
    public var listTextSize: Double? {
        get { _listTextSize }
        set { setTextSize(&_listTextSize, to: newValue, forKey: Key.listTextSize) }
    }

    private var _detailTextSize: Double?
    public var detailTextSize: Double? {
        get { _detailTextSize }
        set { setTextSize(&_detailTextSize, to: newValue, forKey: Key.detailTextSize) }
    }

    public var videoFollows: Bool {
        didSet { persistIfChanged(videoFollows, old: oldValue, key: Key.videoFollows) }
    }

    public var layout: LayoutMode {
        didSet { persistIfChanged(layout.rawValue, old: oldValue.rawValue, key: Key.layout) }
    }

    public var rowStyle: RowStyle {
        didSet { persistIfChanged(rowStyle.rawValue, old: oldValue.rawValue, key: Key.rowStyle) }
    }

    public var noFindingsLast: Bool {
        didSet { persistIfChanged(noFindingsLast, old: oldValue, key: Key.noFindingsLast) }
    }

    public var applyKeepBackup: Bool {
        didSet { persistIfChanged(applyKeepBackup, old: oldValue, key: Key.applyKeepBackup) }
    }

    public var applyFullCheck: Bool {
        didSet { persistIfChanged(applyFullCheck, old: oldValue, key: Key.applyFullCheck) }
    }

    public var applyKaraoke: Bool {
        didSet { persistIfChanged(applyKaraoke, old: oldValue, key: Key.applyKaraoke) }
    }

    private var _lastScanDir: String?
    public var lastScanDir: String? {
        get { _lastScanDir }
        set { setDir(&_lastScanDir, to: newValue, forKey: Key.lastScanDir) }
    }

    private var _lastScanLlm: String?
    public var lastScanLlm: String? {
        get { _lastScanLlm }
        set {
            let normalized = Self.normalizeTrimmedString(newValue)
            guard normalized != _lastScanLlm else { return }
            _lastScanLlm = normalized
            persistOptionalString(normalized, forKey: Key.lastScanLlm)
        }
    }

    private var _lastScanLangs: String?
    public var lastScanLangs: String? {
        get { _lastScanLangs }
        set {
            let normalized = Self.normalizeTrimmedString(newValue)
            guard normalized != _lastScanLangs else { return }
            _lastScanLangs = normalized
            persistOptionalString(normalized, forKey: Key.lastScanLangs)
        }
    }

    private var _lastTracksDir: String?
    public var lastTracksDir: String? {
        get { _lastTracksDir }
        set { setDir(&_lastTracksDir, to: newValue, forKey: Key.lastTracksDir) }
    }

    private var _lastToolDir: String?
    public var lastToolDir: String? {
        get { _lastToolDir }
        set { setDir(&_lastToolDir, to: newValue, forKey: Key.lastToolDir) }
    }

    private var _lastExtractDir: String?
    public var lastExtractDir: String? {
        get { _lastExtractDir }
        set { setDir(&_lastExtractDir, to: newValue, forKey: Key.lastExtractDir) }
    }

    public init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
        self.palette = PaletteID(key: defaults.string(forKey: Key.palette) ?? "")
        self._windowTextSize = Self.readTextSize(forKey: Key.windowTextSize, from: defaults)
        self._listTextSize = Self.readTextSize(forKey: Key.listTextSize, from: defaults)
        self._detailTextSize = Self.readTextSize(forKey: Key.detailTextSize, from: defaults)
        self.videoFollows = Self.readBool(forKey: Key.videoFollows, default: true, from: defaults)
        self.layout = LayoutMode(rawValue: defaults.string(forKey: Key.layout) ?? "") ?? .list
        self.rowStyle = RowStyle(rawValue: defaults.string(forKey: Key.rowStyle) ?? "") ?? .twoLines
        self.noFindingsLast = Self.readBool(forKey: Key.noFindingsLast, default: false, from: defaults)
        self.applyKeepBackup = Self.readBool(forKey: Key.applyKeepBackup, default: true, from: defaults)
        self.applyFullCheck = Self.readBool(forKey: Key.applyFullCheck, default: false, from: defaults)
        self.applyKaraoke = Self.readBool(forKey: Key.applyKaraoke, default: false, from: defaults)
        self._lastScanDir = Self.normalizeDir(defaults.string(forKey: Key.lastScanDir))
        self._lastScanLlm = Self.normalizeTrimmedString(defaults.string(forKey: Key.lastScanLlm))
        self._lastScanLangs = Self.normalizeTrimmedString(defaults.string(forKey: Key.lastScanLangs))
        self._lastTracksDir = Self.normalizeDir(defaults.string(forKey: Key.lastTracksDir))
        self._lastToolDir = Self.normalizeDir(defaults.string(forKey: Key.lastToolDir))
        self._lastExtractDir = Self.normalizeDir(defaults.string(forKey: Key.lastExtractDir))
    }

    /// Clears custom text sizes so all UI regions follow the macOS system font size.
    public func resetTextSizes() {
        windowTextSize = nil
        listTextSize = nil
        detailTextSize = nil
    }

    /// Flushes `UserDefaults` to disk ahead of hard process termination.
    public func keep() {
        _ = defaults.synchronize()
    }

    /// Existing `lastScanDir` as a file URL, or `home` when unset/missing.
    public func lastScanFolderURL(
        home: URL = FileManager.default.homeDirectoryForCurrentUser
    ) -> URL {
        Self.existingDirURL(lastScanDir) ?? home
    }

    /// Existing `lastTracksDir` as a file URL, falling back to `lastScanFolderURL`.
    public func lastTracksFolderURL(
        home: URL = FileManager.default.homeDirectoryForCurrentUser
    ) -> URL {
        Self.existingDirURL(lastTracksDir) ?? lastScanFolderURL(home: home)
    }

    /// Existing `lastToolDir` as a file URL, falling back to `lastScanFolderURL`.
    public func lastToolFolderURL(
        home: URL = FileManager.default.homeDirectoryForCurrentUser
    ) -> URL {
        Self.existingDirURL(lastToolDir) ?? lastScanFolderURL(home: home)
    }

    /// Existing `lastExtractDir`, else `fallbackFile`'s parent directory, else `lastToolFolderURL`.
    public func lastExtractFolderURL(
        fallbackFile: String? = nil,
        home: URL = FileManager.default.homeDirectoryForCurrentUser
    ) -> URL {
        if let dir = Self.existingDirURL(lastExtractDir) {
            return dir
        }
        if let fallbackFile, fallbackFile.hasPrefix("/") {
            let parent = URL(fileURLWithPath: fallbackFile).deletingLastPathComponent().path
            if let parentURL = Self.existingDirURL(parent) {
                return parentURL
            }
        }
        return lastToolFolderURL(home: home)
    }

    private func persistIfChanged<T: Equatable>(_ value: T, old: T, key: String) {
        guard value != old else { return }
        defaults.set(value, forKey: key)
    }

    private func setTextSize(_ slot: inout Double?, to newValue: Double?, forKey key: String) {
        let normalized = Self.normalizeTextSize(newValue)
        guard normalized != slot else { return }
        slot = normalized
        if let normalized {
            defaults.set(normalized, forKey: key)
        } else {
            defaults.removeObject(forKey: key)
        }
    }

    private func setDir(_ slot: inout String?, to newValue: String?, forKey key: String) {
        let normalized = Self.normalizeDir(newValue)
        guard normalized != slot else { return }
        slot = normalized
        persistOptionalString(normalized, forKey: key)
    }

    private func persistOptionalString(_ value: String?, forKey key: String) {
        if let value {
            defaults.set(value, forKey: key)
        } else {
            defaults.removeObject(forKey: key)
        }
    }

    private static func readBool(
        forKey key: String,
        default defaultValue: Bool,
        from defaults: UserDefaults
    ) -> Bool {
        guard let raw = defaults.object(forKey: key) else {
            return defaultValue
        }
        return (raw as? Bool) ?? defaultValue
    }

    private static func readTextSize(forKey key: String, from defaults: UserDefaults) -> Double? {
        guard let number = defaults.object(forKey: key) as? NSNumber else {
            return nil
        }
        let value = number.doubleValue
        guard value.isFinite, value >= minTextSize, value <= maxTextSize else {
            return nil
        }
        return roundHalfPoint(value)
    }

    private static func normalizeTextSize(_ value: Double?) -> Double? {
        guard let value, value.isFinite else {
            return nil
        }
        let clamped = min(max(value, minTextSize), maxTextSize)
        return roundHalfPoint(clamped)
    }

    private static func roundHalfPoint(_ value: Double) -> Double {
        (value / textSizeStep).rounded() * textSizeStep
    }

    private static func normalizeDir(_ dir: String?) -> String? {
        guard let dir, !dir.isEmpty else {
            return nil
        }
        return dir
    }

    private static func normalizeTrimmedString(_ value: String?) -> String? {
        guard let value else {
            return nil
        }
        let trimmed = value.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? nil : trimmed
    }

    private static func existingDirURL(_ path: String?) -> URL? {
        guard let path, path.hasPrefix("/") else {
            return nil
        }
        var isDirectory: ObjCBool = false
        guard FileManager.default.fileExists(atPath: path, isDirectory: &isDirectory),
              isDirectory.boolValue
        else {
            return nil
        }
        return URL(fileURLWithPath: path, isDirectory: true)
    }
}
