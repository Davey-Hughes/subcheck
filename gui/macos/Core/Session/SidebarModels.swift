import Foundation
import Observation

/// Sidebar representation of one stored show folder review.
public struct FolderItem: Identifiable, Equatable, Hashable, Sendable {
    public var id: String { path }
    public let path: String
    public let name: String
    public let toReview: UInt64
    public let isOpen: Bool

    public init(path: String, name: String, toReview: UInt64, isOpen: Bool) {
        self.path = path
        self.name = name
        self.toReview = toReview
        self.isOpen = isOpen
    }
}

/// Sidebar representation of one findings list filter row with count and active flag.
public struct FilterItem: Identifiable, Equatable, Hashable, Sendable {
    public var id: Filter { filter }
    public let filter: Filter
    public let label: String
    public let count: UInt64
    public let isCurrent: Bool

    public init(filter: Filter, label: String, count: UInt64, isCurrent: Bool) {
        self.filter = filter
        self.label = label
        self.count = count
        self.isCurrent = isCurrent
    }
}

/// Sidebar representation of one episode file, preserving its original index in review's order.
public struct EpisodeItem: Identifiable, Equatable, Hashable, Sendable {
    public var id: String { path }
    public let sourceIndex: Int
    public let path: String
    public let label: String
    public let stage: String
    public let isCurrent: Bool
    public let hasNoFindings: Bool

    public init(
        sourceIndex: Int,
        path: String,
        label: String,
        stage: String,
        isCurrent: Bool,
        hasNoFindings: Bool
    ) {
        self.sourceIndex = sourceIndex
        self.path = path
        self.label = label
        self.stage = stage
        self.isCurrent = isCurrent
        self.hasNoFindings = hasNoFindings
    }
}

/// Holds the sidebar's Reviews (folders), Show (filters), and Episodes lists.
@MainActor
@Observable
public final class SidebarModels {
    private static let filterOrder: [Filter] = [.all, .pending, .accepted, .rejected]

    public private(set) var folders: [FolderItem] = []
    public private(set) var filters: [FilterItem]
    public private(set) var episodes: [EpisodeItem] = []
    public private(set) var noFindingsLast: Bool = false
    public private(set) var currentFilter: Filter = .all
    public private(set) var markedEpisodePath: String?

    @ObservationIgnored private var rawFiles: [FileView] = []

    /// Index of the currently open folder in `folders`, or `nil` when none is open.
    public var openFolderIndex: Int? {
        folders.firstIndex(where: \.isOpen)
    }

    /// Filter following `currentFilter` in sidebar order, wrapping back to `.all`.
    public var nextFilter: Filter {
        let index = Self.filterOrder.firstIndex(of: currentFilter) ?? 0
        return Self.filterOrder[(index + 1) % Self.filterOrder.count]
    }

    /// Heading for the findings list combining active filter name and count.
    public var listHeading: String {
        let index = Self.filterOrder.firstIndex(of: currentFilter) ?? 0
        let active = filters[index]
        let name = active.filter == .all ? "All Findings" : active.label
        return "\(name) · \(active.count)"
    }

    /// Visual index of the marked current episode in `episodes`, or `nil` when none is marked.
    public var markedVisualIndex: Int? {
        episodes.firstIndex(where: \.isCurrent)
    }

    /// All file paths in review's original order.
    public var allFilePaths: [String] {
        rawFiles.map(\.path)
    }

    public init() {
        self.filters = Self.buildFilters(pending: 0, accepted: 0, rejected: 0, current: .all)
    }

    /// Replaces the Reviews list from `FolderView` items.
    public func applyFolders(_ folderViews: [FolderView]) {
        folders = folderViews.map {
            FolderItem(
                path: $0.path,
                name: $0.name,
                toReview: $0.toReview,
                isOpen: $0.open
            )
        }
    }

    /// Returns the folder path at `index`, or `nil` when out of bounds.
    public func folderPath(at index: Int) -> String? {
        guard folders.indices.contains(index) else {
            return nil
        }
        return folders[index].path
    }

    /// Updates filter counts and active filter from `Summary`.
    public func applySummary(_ summary: Summary) {
        applyFilters(
            pending: summary.pending,
            accepted: summary.accepted,
            rejected: summary.rejected,
            current: summary.filter
        )
    }

    /// Updates filter counts and active filter directly.
    public func applyFilters(pending: UInt64, accepted: UInt64, rejected: UInt64, current: Filter) {
        currentFilter = current
        filters = Self.buildFilters(
            pending: pending,
            accepted: accepted,
            rejected: rejected,
            current: current
        )
    }

    /// Returns the `Filter` at `index`, or `nil` when out of bounds.
    public func filter(at index: Int) -> Filter? {
        guard filters.indices.contains(index) else {
            return nil
        }
        return filters[index].filter
    }

    /// Applies an incremental `FilesSplice` in review's order and updates `episodes` ordering.
    @discardableResult
    public func applyFiles(_ splice: FilesSplice, noFindingsLast: Bool) -> Bool {
        let held = UInt64(rawFiles.count)
        guard splice.at <= held, splice.removed <= held - splice.at else {
            return false
        }
        let start = Int(splice.at)
        let removed = Int(splice.removed)
        rawFiles.replaceSubrange(start..<(start + removed), with: splice.inserted)
        self.noFindingsLast = noFindingsLast
        rebuildEpisodes()
        return true
    }

    /// Toggles visual reordering placing zero-finding episodes after episodes with findings.
    public func setNoFindingsLast(_ on: Bool) {
        guard on != noFindingsLast else {
            return
        }
        noFindingsLast = on
        rebuildEpisodes()
    }

    /// Marks the file matching `path` as current in `episodes`; `nil` or empty clears the mark.
    public func follow(_ path: String?) {
        let normalized = path.flatMap { $0.isEmpty ? nil : $0 }
        guard normalized != markedEpisodePath else {
            return
        }
        markedEpisodePath = normalized
        rebuildEpisodes()
    }

    /// Maps a visual index in `episodes` back to its index in review's original file order.
    public func sourceIndex(ofEpisodeAt visualIndex: Int) -> Int? {
        guard episodes.indices.contains(visualIndex) else {
            return nil
        }
        return episodes[visualIndex].sourceIndex
    }

    /// Returns the file path at review's original `index`, or `nil` when out of bounds.
    public func filePath(atSourceIndex index: Int) -> String? {
        guard rawFiles.indices.contains(index) else {
            return nil
        }
        return rawFiles[index].path
    }

    /// Returns the episode label at review's original `index`, or `nil` when out of bounds.
    public func fileLabel(atSourceIndex index: Int) -> String? {
        guard rawFiles.indices.contains(index) else {
            return nil
        }
        return rawFiles[index].label
    }

    /// Returns the episode label for `path`, or `nil` when absent.
    public func fileLabel(of path: String) -> String? {
        rawFiles.first { $0.path == path }?.label
    }

    /// Returns whether the file at review's original `index` is done with zero findings and no active apply.
    public func hasNoFindings(atSourceIndex index: Int) -> Bool {
        guard rawFiles.indices.contains(index) else {
            return false
        }
        return Self.hasNoFindings(rawFiles[index])
    }

    /// Formats the sidebar stage badge for a `FileView`.
    public static func stageLabel(for file: FileView) -> String {
        if let applying = file.applying {
            switch applying {
            case let .queued(kind):
                return applyWords(kind).queued
            case let .at(kind, _):
                return applyWords(kind).at
            case let .done(kind, _, _):
                return applyWords(kind).done
            case let .failed(kind, _):
                return applyWords(kind).failed
            }
        }
        switch file.stage {
        case .queued:
            return "Waiting"
        case .queuedAgain:
            return "Waiting to check again"
        case .reading, .asking:
            return "Checking"
        case let .done(findings):
            return findings == 0 ? "No findings" : "Checked"
        case .failed:
            return "Failed"
        }
    }

    /// Returns `true` only when `file` finished scanning with zero findings and has no apply status.
    public static func hasNoFindings(_ file: FileView) -> Bool {
        guard file.applying == nil, case let .done(findings) = file.stage else {
            return false
        }
        return findings == 0
    }

    private func rebuildEpisodes() {
        let mapped = rawFiles.enumerated().map { index, file in
            EpisodeItem(
                sourceIndex: index,
                path: file.path,
                label: file.label,
                stage: Self.stageLabel(for: file),
                isCurrent: markedEpisodePath != nil && file.path == markedEpisodePath,
                hasNoFindings: Self.hasNoFindings(file)
            )
        }
        if noFindingsLast {
            let withFindings = mapped.filter { !$0.hasNoFindings }
            let withoutFindings = mapped.filter(\.hasNoFindings)
            episodes = withFindings + withoutFindings
        } else {
            episodes = mapped
        }
    }

    private static func buildFilters(
        pending: UInt64,
        accepted: UInt64,
        rejected: UInt64,
        current: Filter
    ) -> [FilterItem] {
        let allCount = pending + accepted + rejected
        return filterOrder.map { filter in
            let count: UInt64 = switch filter {
            case .all:
                allCount
            case .pending:
                pending
            case .accepted:
                accepted
            case .rejected:
                rejected
            }
            return FilterItem(
                filter: filter,
                label: Words.filterLabel(filter),
                count: count,
                isCurrent: filter == current
            )
        }
    }

    private static func applyWords(
        _ kind: ApplyKind
    ) -> (queued: String, at: String, done: String, failed: String) {
        switch kind {
        case .apply:
            ("Waiting to apply", "Applying", "Applied", "Apply failed")
        case .dryRun:
            ("Waiting to preview", "Previewing", "Previewed", "Preview failed")
        case .tracksOnly:
            ("Waiting to export", "Exporting", "Exported", "Export failed")
        case .check:
            ("Waiting to check", "Checking", "Checked OK", "Check failed")
        }
    }
}
