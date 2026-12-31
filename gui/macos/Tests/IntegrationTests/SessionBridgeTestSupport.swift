import AppKit
import XCTest
@testable import SubcheckCore

@MainActor
enum TestAccessibility {
    static func setEnhancedUI(_ enabled: Bool) {
        // SwiftUI builds its tree on request. No newer method sets this attribute by name.
        _ = NSApplication.shared.perform(
            NSSelectorFromString("accessibilitySetValue:forAttribute:"),
            with: NSNumber(value: enabled),
            with: "AXEnhancedUserInterface"
        )
    }

    static func elements(in root: NSObject, matching matches: (NSObject) -> Bool) -> [NSObject] {
        var found = matches(root) ? [root] : []
        for child in object("accessibilityChildren", of: root) as? [NSObject] ?? [] {
            found += elements(in: child, matching: matches)
        }
        return found
    }

    static func text(_ name: String, of element: NSObject) -> String? {
        object(name, of: element) as? String
    }

    // SwiftUI's elements answer these selectors without declaring NSAccessibilityProtocol.
    private static func object(_ name: String, of element: NSObject) -> Any? {
        let selector = NSSelectorFromString(name)
        guard element.responds(to: selector) else {
            return nil
        }
        return element.perform(selector)?.takeUnretainedValue()
    }
}

@MainActor
final class TestMpvBackend: MpvBackend {
    enum RequestKind: Equatable {
        case getProperty(String)
        case setProperty(String, MpvValue)
        case command([String])
    }

    struct Request: Equatable {
        let replyID: UInt64
        let kind: RequestKind

        var text: String {
            switch kind {
            case let .getProperty(name):
                "get \(name)"
            case let .setProperty(name, value):
                "set \(name) \(Self.formatValue(value))"
            case let .command(args):
                args.joined(separator: " ")
            }
        }

        private static func formatValue(_ value: MpvValue) -> String {
            switch value {
            case let .bool(flag): flag ? "yes" : "no"
            case let .int(number): "\(number)"
            case let .double(number): "\(number)"
            case let .string(text): text
            }
        }
    }

    static let unavailableError = "property unavailable"

    var isReady = false
    weak var delegate: (any MpvBackendDelegate)?

    private(set) var requests: [Request] = []
    private(set) var stopCount = 0

    var last: String {
        requests.last?.text ?? ""
    }

    func getProperty(_ name: String, replyID: UInt64) {
        requests.append(Request(replyID: replyID, kind: .getProperty(name)))
    }

    func setProperty(_ name: String, value: MpvValue, replyID: UInt64) {
        requests.append(Request(replyID: replyID, kind: .setProperty(name, value)))
    }

    func command(_ args: [String], replyID: UInt64) {
        requests.append(Request(replyID: replyID, kind: .command(args)))
    }

    func refreshPauseObserve() {}

    func stop() {
        stopCount += 1
    }

    func simulateReady() {
        isReady = true
        delegate?.mpvReady()
    }

    func answerLast(value: MpvValue? = nil, error: String? = nil) {
        guard let request = requests.last else { return }
        delegate?.mpvAnswered(replyID: request.replyID, error: error, value: value)
    }
}

@MainActor
class IsolatedBridgeTestCase: XCTestCase {
    var tempDir: URL!
    var defaultsSuiteName: String!
    var settings: AppSettings!
    private var savedEnv: [String: String?] = [:]

    static var repoRoot: URL {
        // Tests/IntegrationTests/<file>.swift -> IntegrationTests -> Tests -> macos -> gui -> repoRoot
        URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .deletingLastPathComponent()
    }

    static var typosFixture: URL {
        repoRoot.appendingPathComponent("core/tests/fixtures/typos.mkv")
    }

    static var assLineBreakFixture: URL {
        repoRoot.appendingPathComponent("core/tests/fixtures/ass-line-break.mkv")
    }

    static var fakeLlmScript: URL {
        repoRoot.appendingPathComponent("core/tests/fake-llm.sh")
    }

    override func setUp() async throws {
        try await super.setUp()
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("subcheck-bridge-test-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        tempDir = dir

        let dbPath = dir.appendingPathComponent("subcheck.db").path
        let stateDir = dir.appendingPathComponent("state", isDirectory: true).path
        let configPath = dir.appendingPathComponent("config.toml").path
        try FileManager.default.createDirectory(atPath: stateDir, withIntermediateDirectories: true)

        setIsolatedEnv("SUBCHECK_DB", to: dbPath)
        setIsolatedEnv("XDG_STATE_HOME", to: stateDir)
        setIsolatedEnv("SUBCHECK_CONFIG", to: configPath)

        defaultsSuiteName = "com.daveyhughes.subcheck.tests.\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: defaultsSuiteName)!
        defaults.removePersistentDomain(forName: defaultsSuiteName)
        settings = AppSettings(defaults: defaults)
    }

    override func tearDown() async throws {
        if let defaultsSuiteName {
            UserDefaults(suiteName: defaultsSuiteName)?.removePersistentDomain(forName: defaultsSuiteName)
            self.defaultsSuiteName = nil
        }
        settings = nil

        for (key, previous) in savedEnv {
            if let previous {
                setenv(key, previous, 1)
            } else {
                unsetenv(key)
            }
        }
        savedEnv.removeAll()

        if let tempDir {
            try? FileManager.default.removeItem(at: tempDir)
            self.tempDir = nil
        }
        try await super.tearDown()
    }

    func setIsolatedEnv(_ key: String, to value: String) {
        if savedEnv.index(forKey: key) == nil {
            savedEnv.updateValue(ProcessInfo.processInfo.environment[key], forKey: key)
        }
        setenv(key, value, 1)
    }

    func writeFakeLlmConfig(reply: String? = nil, wrapperName: String = "fake-wrapper.sh") throws -> String {
        let cfgURL = tempDir.appendingPathComponent("config.toml")
        let cmdPath: String
        if let reply {
            let wrapperURL = tempDir.appendingPathComponent(wrapperName)
            let escapedReply = reply.replacingOccurrences(of: "'", with: "'\\''")
            let script = """
            #!/bin/sh
            FAKE_LLM_REPLY='\(escapedReply)' exec '\(Self.fakeLlmScript.path)'
            """
            try script.write(to: wrapperURL, atomically: true, encoding: .utf8)
            try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: wrapperURL.path)
            cmdPath = wrapperURL.path
        } else {
            cmdPath = Self.fakeLlmScript.path
        }

        let toml = """
        default = "fake"

        [llm.fake]
        command = "'\(cmdPath)'"
        """
        try toml.write(to: cfgURL, atomically: true, encoding: .utf8)
        return cfgURL.path
    }

    func seedGroupedMediaAndClean(
        fixture: URL? = nil,
        copies: Int = 2,
        llmReply: String? = nil
    ) async throws -> (mediaDir: String, cleanDir: String) {
        let sourceFixture = fixture ?? Self.typosFixture
        let baseName = sourceFixture.deletingPathExtension().lastPathComponent
        let mediaURL = tempDir.appendingPathComponent("media", isDirectory: true)
        let cleanURL = tempDir.appendingPathComponent("clean", isDirectory: true)
        try FileManager.default.createDirectory(at: mediaURL, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: cleanURL, withIntermediateDirectories: true)

        if copies <= 1 {
            try FileManager.default.copyItem(
                at: sourceFixture,
                to: mediaURL.appendingPathComponent(sourceFixture.lastPathComponent)
            )
        } else {
            for index in 1...copies {
                let padded = String(format: "%02d", index)
                let dest = mediaURL.appendingPathComponent("\(baseName) - E\(padded).mkv")
                try FileManager.default.copyItem(at: sourceFixture, to: dest)
            }
        }
        try FileManager.default.copyItem(
            at: Self.typosFixture,
            to: cleanURL.appendingPathComponent("typos.mkv")
        )

        // First scan media directory using fake-llm (with optional forced reply).
        _ = try writeFakeLlmConfig(reply: llmReply, wrapperName: "media-llm.sh")
        try await runSeederScan(paths: [mediaURL.path])

        // Second scan clean directory with FAKE_LLM_REPLY=NONE so it has 0 findings and is newest.
        _ = try writeFakeLlmConfig(reply: "NONE", wrapperName: "clean-llm.sh")
        try await runSeederScan(paths: [cleanURL.path])

        // Restore plain fake-llm config for subsequent rechecks.
        _ = try writeFakeLlmConfig(reply: llmReply, wrapperName: "media-llm.sh")

        return (mediaURL.path, cleanURL.path)
    }

    func runSeederScan(paths: [String]) async throws {
        let player = PlayerPort(onReport: { _ in })
        var exitCode: Int32?
        var stderr = ""
        let bridge = SessionBridge(
            selector: [],
            player: player,
            settings: settings,
            quitWait: .seconds(2),
            onStdout: { _ in },
            onStderr: { stderr += $0 },
            onFinished: { exitCode = $0 }
        )
        bridge.start()
        try await waitUntil("seeder canStartScan") { bridge.canStartScan }
        bridge.startScan(
            ScanRequest(
                paths: paths,
                llm: "fake",
                langs: ["eng"],
                force: false,
                asrEnabled: false,
                asrOnly: false
            )
        )
        let targetPaths = Set(paths)
        try await waitUntil("seeder scan finished", timeout: .seconds(15)) {
            bridge.hasReview
                && !bridge.jobRunning
                && bridge.jobText.hasPrefix("Checked ")
                && targetPaths.allSatisfy { path in bridge.sidebar.folders.contains { $0.path == path } }
        }
        XCTAssertEqual(bridge.fatalText, "", "Seeder fatal: \(bridge.fatalText) stderr: \(stderr)")
        bridge.quit()
        try await waitUntil("seeder quit") { exitCode != nil }
        XCTAssertEqual(exitCode, 0, "Seeder stderr: \(stderr)")
    }

    func waitUntil(
        _ description: String,
        timeout: Duration = .seconds(5),
        file: StaticString = #filePath,
        line: UInt = #line,
        condition: @escaping @MainActor () -> Bool
    ) async throws {
        let deadline = ContinuousClock.now.advanced(by: timeout)
        while !condition() {
            if ContinuousClock.now >= deadline {
                XCTFail("Timed out waiting for: \(description)", file: file, line: line)
                return
            }
            try await Task.sleep(for: .milliseconds(20))
        }
    }
}

func makeTestSummary(
    hasReview: Bool = false,
    title: String = "",
    selected: UInt64? = nil,
    status: Status? = nil,
    pending: UInt64 = 0,
    accepted: UInt64 = 0,
    rejected: UInt64 = 0,
    applyFiles: UInt64 = 0,
    applyAlready: UInt64 = 0,
    busy: Bool = false,
    stamping: Bool = false,
    saving: Bool = false,
    videoOpen: Bool = false,
    videoRow: UInt64? = nil,
    held: Bool = false,
    wakeMs: Int64? = nil,
    edit: Editing? = nil,
    question: Question? = nil,
    job: Job? = nil,
    waiting: Wait? = nil,
    fileSelected: UInt64? = nil,
    spent: Spent = Spent(calls: 0, unreported: 0, inputTokens: 0, outputTokens: 0, priced: 0, costUsd: 0),
    ofPaths: Bool = false,
    viewPaths: [String] = [],
    answered: UInt64 = 0,
    finding: UInt64 = 0
) -> Summary {
    Summary(
        hasReview: hasReview,
        title: title,
        selected: selected,
        status: status,
        pending: pending,
        accepted: accepted,
        rejected: rejected,
        applyFiles: applyFiles,
        applyAlready: applyAlready,
        busy: busy,
        stamping: stamping,
        openFollows: false,
        saving: saving,
        videoOpen: videoOpen,
        videoRow: videoRow,
        held: held,
        wakeMs: wakeMs,
        filter: .all,
        pane: .findings,
        edit: edit,
        canPreviewLineBreak: false,
        lineBreakPreview: nil,
        question: question,
        job: job,
        waiting: waiting,
        fileSelected: fileSelected,
        spent: spent,
        ofPaths: ofPaths,
        viewPaths: viewPaths,
        lastFind: nil,
        answered: answered,
        finding: finding
    )
}

func formatAction(_ action: Action) -> String {
    switch action {
    case .quit: return "Quit"
    case .interrupt: return "Interrupt"
    case .select: return "Select"
    case let .move(by): return "Move \(by)"
    case .toggle: return "Toggle"
    case .toggleEntry: return "ToggleEntry"
    case let .find(query, back): return back ? "Find back \(query)" : "Find \(query)"
    case let .setFilter(filter): return "SetFilter \(filter)"
    case .nextFile: return "NextFile"
    case .previousFile: return "PreviousFile"
    case .accept: return "Accept"
    case .reject: return "Reject"
    case .clear: return "Clear"
    case .undo: return "Undo"
    case .edit: return "Edit"
    case let .reword(wording): return "Reword \(wording)"
    case .cancelEdit: return "CancelEdit"
    case .previewLineBreak: return "PreviewLineBreak"
    case let .useLineBreak(preview): return "UseLineBreak \(preview)"
    case let .cancelLineBreak(preview): return "CancelLineBreak \(preview)"
    case .showPane: return "ShowPane"
    case .switchView: return "SwitchView"
    case let .openView(selector): return "OpenView \(selector.joined(separator: " "))"
    case let .openFolder(folder): return "OpenFolder \(folder)"
    case let .apply(dryRun): return dryRun ? "Apply dry" : "Apply"
    case .runApply: return "RunApply"
    case .startScan: return "StartScan"
    case .cancelJob: return "CancelJob"
    case .play: return "Play"
    case let .playRetimeCue(cueIndex): return "PlayRetimeCue \(cueIndex)"
    case let .toggleRetimeSkip(cueIndex): return "ToggleRetimeSkip \(cueIndex)"
    case let .setFollowing(on): return on ? "SetFollowing on" : "SetFollowing off"
    case .toggleFollowing: return "ToggleFollowing"
    case .wake: return "Wake"
    case .closePlayer: return "ClosePlayer"
    case let .playPause(showsPlay, mayOpen):
        let word = showsPlay.map { $0 ? " Play" : " Pause" } ?? ""
        let openPart = mayOpen ? "" : ", may not open"
        return "PlayPause\(word)\(openPart)"
    case let .playback(playback):
        switch playback {
        case .pause: return "Playback Pause"
        case let .seek(seconds): return "Playback Seek \(seconds)"
        case .nextFrame: return "Playback NextFrame"
        case .previousFrame: return "Playback PreviousFrame"
        case let .setAudio(aid): return "Playback SetAudio \(aid)"
        }
    case let .answer(yes): return yes ? "Answer yes" : "Answer no"
    case let .selectFile(path): return "SelectFile \(path)"
    case .showFileFindings: return "ShowFileFindings"
    case .recheck: return "Recheck"
    case let .recheckFile(path): return "RecheckFile \(path)"
    case .dismiss: return "Dismiss"
    }
}
