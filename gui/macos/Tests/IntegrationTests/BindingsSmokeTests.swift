import Foundation
import XCTest
@testable import SubcheckCore

final class BindingsSmokeTests: XCTestCase {
    private var tempDir: URL!
    private var savedEnv: [String: String?] = [:]

    override func setUpWithError() throws {
        try super.setUpWithError()
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("subcheck-bindings-smoke-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        tempDir = dir

        let dbPath = dir.appendingPathComponent("subcheck.db").path
        let stateDir = dir.appendingPathComponent("state", isDirectory: true).path
        let configPath = dir.appendingPathComponent("config.toml").path
        try FileManager.default.createDirectory(atPath: stateDir, withIntermediateDirectories: true)

        setIsolatedEnv("SUBCHECK_DB", to: dbPath)
        setIsolatedEnv("XDG_STATE_HOME", to: stateDir)
        setIsolatedEnv("SUBCHECK_CONFIG", to: configPath)
    }

    override func tearDownWithError() throws {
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
        try super.tearDownWithError()
    }

    private func setIsolatedEnv(_ key: String, to value: String) {
        if savedEnv.index(forKey: key) == nil {
            savedEnv.updateValue(ProcessInfo.processInfo.environment[key], forKey: key)
        }
        setenv(key, value, 1)
    }

    func testOpenMissingRunProducesEndedFatal() {
        let session = Session.open(selector: ["no-such-run"], karaoke: false)
        defer { session.close() }

        let event = session.nextEvent()
        guard case let .ended(fatal: .some(message), outro: _) = event else {
            XCTFail("Expected .ended(fatal: .some(...)), got \(String(describing: event))")
            return
        }
        XCTAssertTrue(
            message.contains("no run named no-such-run"),
            "Unexpected fatal message: \(message)"
        )
    }

    func testScanConfigAndRetimePreflightRoundTrip() {
        let config = scanConfig()
        XCTAssertNil(config.configError)
        XCTAssertFalse(config.asrConfigured)

        let preflight = retimePreflight()
        XCTAssertFalse(preflight.ready)
        XCTAssertNil(preflight.backendLabel)
        XCTAssertNotNil(preflight.error)
    }
}
