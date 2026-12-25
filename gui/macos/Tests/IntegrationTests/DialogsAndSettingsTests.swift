import AppKit
import os
import SwiftUI
import UniformTypeIdentifiers
import XCTest
@testable import SubcheckCore

@MainActor
final class DialogsAndSettingsTests: IsolatedBridgeTestCase {
    private var createdWindows: [NSWindow] = []

    override func setUp() async throws {
        try await super.setUp()
        _ = NSApplication.shared
    }

    override func tearDown() async throws {
        for window in createdWindows {
            if let sheet = window.attachedSheet {
                window.endSheet(sheet, returnCode: .cancel)
            }
            window.orderOut(nil)
            window.close()
        }
        createdWindows.removeAll()
        try await super.tearDown()
    }

    func testCheckFolderFormModelLoadValidationAndRequestBuilding() async throws {
        let form = CheckFolderFormModel()
        let config = ScanConfig(
            entries: ["claude", "claude", "ollama:qwen2.5:14b"],
            defaultLlm: "ollama:qwen2.5:14b",
            presets: ["claude", "codex", "gemini"],
            configError: "warning in config",
            asrConfigured: true,
            asrEnabled: true
        )

        form.load(from: config, settings: settings)
        XCTAssertEqual(
            form.llmOptions.map(\.value),
            ["claude", "ollama:qwen2.5:14b", "codex", "gemini", CheckFolderFormModel.ollamaSentinel]
        )
        XCTAssertEqual(form.llmOptions[1].label, "ollama:qwen2.5:14b (default)")
        XCTAssertEqual(form.selectedLlmValue, CheckFolderFormModel.ollamaSentinel)
        XCTAssertEqual(form.ollamaModel, "qwen2.5:14b")
        XCTAssertEqual(form.configError, "warning in config")
        XCTAssertTrue(form.asrConfigured)
        XCTAssertTrue(form.userAsrChecked)
        XCTAssertTrue(form.effectiveAsrEnabled)
        XCTAssertFalse(form.effectiveAsrOnly)
        XCTAssertFalse(form.canStart)

        // Adding, deduplicating, and removing paths
        form.addPaths(["", "/tmp/show-a", "/tmp/show-a", "/tmp/show-b"])
        XCTAssertEqual(form.paths, ["/tmp/show-a", "/tmp/show-b"])
        form.addPaths(["/tmp/show-b", "", "/tmp/show-a"])
        XCTAssertEqual(form.paths, ["/tmp/show-a", "/tmp/show-b"])
        XCTAssertTrue(form.canStart)

        // Empty ollama model disables start unless asrOnly is checked
        form.ollamaModel = "   "
        XCTAssertFalse(form.canStart)
        form.asrOnly = true
        XCTAssertTrue(form.effectiveAsrOnly)
        XCTAssertTrue(form.effectiveAsrEnabled)
        XCTAssertTrue(form.canStart)

        let asrOnlyReq = form.buildRequest()
        XCTAssertNil(asrOnlyReq.llm)
        XCTAssertTrue(asrOnlyReq.asrOnly)
        XCTAssertTrue(asrOnlyReq.asrEnabled)

        // Unchecking asrOnly restores userAsrChecked and respects selected LLM
        form.asrOnly = false
        XCTAssertFalse(form.effectiveAsrOnly)
        XCTAssertTrue(form.effectiveAsrEnabled)
        form.selectedLlmValue = "codex"
        form.langsText = "eng, und  jpn"
        form.force = true
        XCTAssertTrue(form.canStart)

        let llmReq = form.buildRequest()
        XCTAssertEqual(llmReq.paths, ["/tmp/show-a", "/tmp/show-b"])
        XCTAssertEqual(llmReq.llm, "codex")
        XCTAssertEqual(llmReq.langs, ["eng", "und", "jpn"])
        XCTAssertTrue(llmReq.force)
        XCTAssertTrue(llmReq.asrEnabled)
        XCTAssertFalse(llmReq.asrOnly)

        form.removePath(at: 0)
        form.removePath(at: 99)
        XCTAssertEqual(form.paths, ["/tmp/show-b"])

        // Default non-ollama fallback selects entry 0 if defaultLlm is unrecognized
        let simpleConfig = ScanConfig(
            entries: ["fake"],
            defaultLlm: "unknown",
            presets: [],
            configError: nil,
            asrConfigured: false,
            asrEnabled: false
        )
        form.load(from: simpleConfig, settings: settings)
        XCTAssertEqual(form.selectedLlmValue, "fake")
        XCTAssertFalse(form.asrConfigured)
    }

    func testCheckFolderRemembersLlmAndLanguagesAcrossOpensAndRestarts() async throws {
        let seeded = try await seedGroupedMediaAndClean(copies: 1)
        let player = PlayerPort(onReport: { _ in })
        var exitStatus: Int32?
        let bridge = SessionBridge(
            selector: [seeded.mediaDir],
            player: player,
            settings: settings,
            quitWait: .seconds(1),
            onStdout: { _ in },
            onStderr: { _ in },
            onFinished: { exitStatus = $0 }
        )

        var sentScans: [ScanRequest] = []
        bridge.actionInterceptor = { action in
            if case let .startScan(req) = action {
                sentScans.append(req)
                return false
            }
            return true
        }

        bridge.start()
        try await waitUntil("bridge ready for scan") { bridge.hasReview && bridge.canStartScan }

        let fullConfig = ScanConfig(
            entries: ["alt", "fake"],
            defaultLlm: "fake",
            presets: ["claude", "gpt"],
            configError: nil,
            asrConfigured: true,
            asrEnabled: true
        )
        let showPath = seeded.mediaDir

        // 1. Default open via hosted CheckFolderSheet uses config default ("fake") and "eng";
        // dismissing without submitting discards edits.
        let coordinator = MainSheetCoordinator()
        let hostWindow = NSWindow(
            contentRect: NSRect(x: 100, y: 100, width: 640, height: 560),
            styleMask: [.titled, .closable, .resizable],
            backing: .buffered,
            defer: false
        )
        hostWindow.isReleasedWhenClosed = false
        createdWindows.append(hostWindow)

        var closeCount = 0
        let firstForm = CheckFolderFormModel()
        hostWindow.contentViewController = NSHostingController(
            rootView: CheckFolderSheet(
                bridge: bridge,
                settings: settings,
                coordinator: coordinator,
                loadConfig: { fullConfig },
                onClose: { closeCount += 1 },
                form: firstForm
            )
        )
        hostWindow.makeKeyAndOrderFront(nil)
        hostWindow.layoutIfNeeded()

        try await waitUntil("CheckFolderSheet onAppear seeded form") {
            !firstForm.llmOptions.isEmpty
        }
        XCTAssertEqual(firstForm.selectedLlmValue, "fake")
        XCTAssertFalse(firstForm.isOllama)
        XCTAssertEqual(firstForm.ollamaModel, "")
        XCTAssertEqual(firstForm.langsText, "eng")

        firstForm.selectedLlmValue = "gpt"
        firstForm.langsText = "eng, jpn"
        hostWindow.contentViewController = NSViewController()
        hostWindow.layoutIfNeeded()
        XCTAssertEqual(closeCount, 0)
        XCTAssertNil(settings.lastScanLlm)
        XCTAssertNil(settings.lastScanLangs)
        XCTAssertTrue(sentScans.isEmpty)

        // 2. Starting a scan with named entry ("alt") and padded languages persists both,
        // and reopening CheckFolderSheet seeds from the persisted preferences.
        let secondForm = CheckFolderFormModel()
        hostWindow.contentViewController = NSHostingController(
            rootView: CheckFolderSheet(
                bridge: bridge,
                settings: settings,
                coordinator: coordinator,
                loadConfig: { fullConfig },
                onClose: { closeCount += 1 },
                form: secondForm
            )
        )
        hostWindow.layoutIfNeeded()
        try await waitUntil("second CheckFolderSheet seeded form") {
            !secondForm.llmOptions.isEmpty
        }
        XCTAssertEqual(secondForm.selectedLlmValue, "fake")
        XCTAssertEqual(secondForm.langsText, "eng")

        // Submitting without paths fails without mutating saved preferences.
        XCTAssertFalse(secondForm.submit(bridge: bridge, settings: settings))
        XCTAssertNil(settings.lastScanLlm)
        XCTAssertNil(settings.lastScanLangs)

        secondForm.selectedLlmValue = "alt"
        secondForm.langsText = "  eng, und  "
        secondForm.addPaths([showPath])
        XCTAssertTrue(secondForm.submit(bridge: bridge, settings: settings))
        XCTAssertEqual(
            sentScans.last,
            ScanRequest(
                paths: [showPath],
                llm: "alt",
                langs: ["eng", "und"],
                force: false,
                asrEnabled: true,
                asrOnly: false
            )
        )
        XCTAssertEqual(settings.lastScanLlm, "alt")
        XCTAssertEqual(settings.lastScanLangs, "eng, und")

        // Next hosted CheckFolderSheet open restores "alt" and "eng, und", keeping force/asrOnly unchecked.
        let form = CheckFolderFormModel()
        form.force = true
        form.asrOnly = true
        hostWindow.contentViewController = NSHostingController(
            rootView: CheckFolderSheet(
                bridge: bridge,
                settings: settings,
                coordinator: coordinator,
                loadConfig: { fullConfig },
                onClose: { closeCount += 1 },
                form: form
            )
        )
        hostWindow.layoutIfNeeded()
        try await waitUntil("third CheckFolderSheet seeded from saved prefs") {
            !form.llmOptions.isEmpty
        }
        XCTAssertEqual(form.selectedLlmValue, "alt")
        XCTAssertFalse(form.isOllama)
        XCTAssertEqual(form.ollamaModel, "")
        XCTAssertEqual(form.langsText, "eng, und")
        XCTAssertFalse(form.force)
        XCTAssertFalse(form.asrOnly)

        // 3. Preset ("gpt") persists and restores; switching to Ollama persists "ollama:<model>".
        form.selectedLlmValue = "gpt"
        form.addPaths([showPath])
        XCTAssertTrue(form.submit(bridge: bridge, settings: settings))
        XCTAssertEqual(settings.lastScanLlm, "gpt")

        form.load(from: fullConfig, settings: settings)
        XCTAssertEqual(form.selectedLlmValue, "gpt")
        XCTAssertFalse(form.isOllama)

        form.selectedLlmValue = CheckFolderFormModel.ollamaSentinel
        form.ollamaModel = "  qwen2.5:14b  "
        form.langsText = "jpn"
        form.addPaths([showPath])
        XCTAssertTrue(form.submit(bridge: bridge, settings: settings))
        XCTAssertEqual(
            sentScans.last,
            ScanRequest(
                paths: [showPath],
                llm: "ollama:qwen2.5:14b",
                langs: ["jpn"],
                force: false,
                asrEnabled: true,
                asrOnly: false
            )
        )
        XCTAssertEqual(settings.lastScanLlm, "ollama:qwen2.5:14b")
        XCTAssertEqual(settings.lastScanLangs, "jpn")
        settings.keep()

        // 4. Across a restart (new AppSettings reading the same suite), Ollama model and languages restore.
        let suite = try XCTUnwrap(UserDefaults(suiteName: defaultsSuiteName))
        let restartedSettings = AppSettings(defaults: suite)
        let restartedForm = CheckFolderFormModel()
        restartedForm.load(from: fullConfig, settings: restartedSettings)
        XCTAssertEqual(restartedForm.selectedLlmValue, CheckFolderFormModel.ollamaSentinel)
        XCTAssertTrue(restartedForm.isOllama)
        XCTAssertEqual(restartedForm.ollamaModel, "qwen2.5:14b")
        XCTAssertEqual(restartedForm.langsText, "jpn")

        // ASR-only run updates lastScanLangs without overwriting lastScanLlm.
        restartedForm.asrOnly = true
        restartedForm.langsText = "eng, fra"
        restartedForm.addPaths([showPath])
        XCTAssertTrue(restartedForm.submit(bridge: bridge, settings: restartedSettings))
        XCTAssertEqual(
            sentScans.last,
            ScanRequest(
                paths: [showPath],
                llm: nil,
                langs: ["eng", "fra"],
                force: false,
                asrEnabled: true,
                asrOnly: true
            )
        )
        XCTAssertEqual(restartedSettings.lastScanLlm, "ollama:qwen2.5:14b")
        XCTAssertEqual(restartedSettings.lastScanLangs, "eng, fra")

        restartedForm.load(from: fullConfig, settings: restartedSettings)
        XCTAssertEqual(restartedForm.selectedLlmValue, CheckFolderFormModel.ollamaSentinel)
        XCTAssertEqual(restartedForm.ollamaModel, "qwen2.5:14b")
        XCTAssertEqual(restartedForm.langsText, "eng, fra")
        XCTAssertFalse(restartedForm.asrOnly)

        // Clearing languages during an ASR-only check removes lastScanLangs (reopen defaults to "eng")
        // while keeping lastScanLlm intact.
        restartedForm.asrOnly = true
        restartedForm.langsText = "   "
        restartedForm.addPaths([showPath])
        XCTAssertTrue(restartedForm.submit(bridge: bridge, settings: restartedSettings))
        XCTAssertEqual(restartedSettings.lastScanLlm, "ollama:qwen2.5:14b")
        XCTAssertNil(restartedSettings.lastScanLangs)

        restartedForm.load(from: fullConfig, settings: restartedSettings)
        XCTAssertEqual(restartedForm.langsText, "eng")
        XCTAssertEqual(restartedForm.selectedLlmValue, CheckFolderFormModel.ollamaSentinel)
        XCTAssertEqual(restartedForm.ollamaModel, "qwen2.5:14b")

        // 5. Unknown, removed, or invalid lastScanLlm falls back cleanly to defaultLlm ("fake").
        for stale in ["removed-llm", "ollama:", "ollama:   ", CheckFolderFormModel.ollamaSentinel] {
            restartedSettings.lastScanLlm = stale
            restartedForm.load(from: fullConfig, settings: restartedSettings)
            XCTAssertEqual(restartedForm.selectedLlmValue, "fake", "Failed fallback for stale value '\(stale)'")
            XCTAssertFalse(restartedForm.isOllama)
            XCTAssertEqual(restartedForm.ollamaModel, "")
        }

        // Invalid lastScanLlm also falls back cleanly when defaultLlm is an ollama:<model> spec.
        let ollamaDefaultConfig = ScanConfig(
            entries: ["fake"],
            defaultLlm: "ollama:llama3",
            presets: [],
            configError: nil,
            asrConfigured: false,
            asrEnabled: false
        )
        restartedSettings.lastScanLlm = "ollama:   "
        restartedForm.load(from: ollamaDefaultConfig, settings: restartedSettings)
        XCTAssertEqual(restartedForm.selectedLlmValue, CheckFolderFormModel.ollamaSentinel)
        XCTAssertEqual(restartedForm.ollamaModel, "llama3")

        // Removing a previously saved named entry from config falls back to defaultLlm.
        restartedSettings.lastScanLlm = "alt"
        let trimmedConfig = ScanConfig(
            entries: ["fake"],
            defaultLlm: "fake",
            presets: ["claude", "gpt"],
            configError: nil,
            asrConfigured: false,
            asrEnabled: false
        )
        restartedForm.load(from: trimmedConfig, settings: restartedSettings)
        XCTAssertEqual(restartedForm.selectedLlmValue, "fake")
        XCTAssertFalse(restartedForm.isOllama)
        XCTAssertEqual(restartedForm.ollamaModel, "")

        bridge.actionInterceptor = nil
        bridge.quit()
        try await waitUntil("quit") { exitStatus != nil }
        XCTAssertEqual(exitStatus, 0)
    }

    func testApplyFixesFormModelDefaultsValidationPersistenceAndRequests() async throws {
        let seeded = try await seedGroupedMediaAndClean(copies: 1)
        let player = PlayerPort(onReport: { _ in })
        var exitStatus: Int32?
        let bridge = SessionBridge(
            selector: [seeded.mediaDir],
            player: player,
            settings: settings,
            quitWait: .seconds(1),
            onStdout: { _ in },
            onStderr: { _ in },
            onFinished: { exitStatus = $0 }
        )

        var actions: [Action] = []
        bridge.actionInterceptor = { action in
            actions.append(action)
            return true
        }

        bridge.start()
        try await waitUntil("seeded rows ready") { bridge.findings.rows.count == 2 }

        let form = ApplyFixesFormModel()
        form.load(bridge: bridge, settings: settings)
        XCTAssertEqual(form.targetChoice, .current)
        XCTAssertEqual(form.modeChoice, .apply)
        XCTAssertEqual(form.currentSummaryText(bridge: bridge), "No accepted fixes in this review")
        XCTAssertFalse(form.canSubmit(bridge: bridge))

        // Accept one finding so current target becomes valid
        let beforRow = try XCTUnwrap(bridge.findings.rows.firstIndex { $0.entry.original.contains("befor") })
        bridge.select(index: beforRow)
        try await waitUntil("befor selected") { bridge.selected == beforRow }
        bridge.accept()
        try await waitUntil("one fix accepted") { bridge.applyFixesCount == 1 }

        form.load(bridge: bridge, settings: settings)
        XCTAssertEqual(form.currentSummaryText(bridge: bridge), "1 fix in 1 episode")
        XCTAssertTrue(form.canSubmit(bridge: bridge))

        // Turning off backups forces full check visually while preserving userFullCheck
        form.userFullCheck = false
        form.keepBackup = false
        XCTAssertTrue(form.fullCheckForced)
        XCTAssertTrue(form.displayedFullCheck)
        XCTAssertFalse(form.fullCheckEnabled)

        // With backups off the sheet warns that originals are replaced, in apply mode only
        XCTAssertTrue(form.replacesOriginalsWithoutBackup)
        form.modeChoice = .dryRun
        XCTAssertFalse(form.replacesOriginalsWithoutBackup)
        form.modeChoice = .apply

        form.keepBackup = true
        XCTAssertFalse(form.fullCheckForced)
        XCTAssertFalse(form.displayedFullCheck)
        XCTAssertTrue(form.fullCheckEnabled)
        XCTAssertFalse(form.replacesOriginalsWithoutBackup)

        // Exporting tracks requires non-empty tracksDir
        form.modeChoice = .tracksOnly
        form.tracksDir = "   "
        XCTAssertEqual(form.startButtonLabel, "Export Tracks")
        XCTAssertFalse(form.canSubmit(bridge: bridge))

        let exportDir = tempDir.appendingPathComponent("tracks-out", isDirectory: true).path
        form.tracksDir = exportDir
        form.karaoke = true
        XCTAssertTrue(form.canSubmit(bridge: bridge))

        // Intercept RunApply and verify persistence + ApplyRequest
        bridge.actionInterceptor = { action in
            actions.append(action)
            if case .runApply = action { return false }
            return true
        }
        XCTAssertTrue(form.submit(bridge: bridge, settings: settings))
        XCTAssertEqual(settings.lastTracksDir, exportDir)
        XCTAssertTrue(settings.applyKaraoke)

        guard case let .runApply(sentExport)? = actions.last else {
            XCTFail("Expected RunApply action")
            return
        }
        XCTAssertEqual(sentExport, ApplyRequest(target: .current, mode: .tracksOnly(dir: exportDir), karaoke: true))

        // Folder and path targets + check mode
        form.targetChoice = .folder
        form.selectedStoredFolderPath = seeded.mediaDir
        form.modeChoice = .check
        form.userFullCheck = true
        XCTAssertEqual(form.startButtonLabel, "Check Remuxes")
        XCTAssertEqual(
            form.buildRequest(),
            ApplyRequest(target: .folder(path: seeded.mediaDir), mode: .check(full: true), karaoke: true)
        )

        form.targetChoice = .path
        form.targetFolderPath = "/tmp/manual-folder"
        form.modeChoice = .dryRun
        XCTAssertEqual(form.startButtonLabel, "Preview Fixes")
        XCTAssertEqual(
            form.buildRequest(),
            ApplyRequest(target: .paths(paths: ["/tmp/manual-folder"]), mode: .dryRun, karaoke: true)
        )

        bridge.actionInterceptor = nil
        bridge.quit()
        try await waitUntil("quit") { exitStatus != nil }
        XCTAssertEqual(exitStatus, 0)
    }

    func testSheetCoordinatorPrioritiesQuestionLiveUpdateLineBreakAndKeyRouterSuppression() async throws {
        let seeded = try await seedGroupedMediaAndClean(
            fixture: Self.assLineBreakFixture,
            copies: 2,
            llmReply: "L1\tGrapefruit\tJoin the word"
        )
        let player = PlayerPort(onReport: { _ in })
        var exitStatus: Int32?
        let bridge = SessionBridge(
            selector: [seeded.mediaDir],
            player: player,
            settings: settings,
            quitWait: .seconds(1),
            onStdout: { _ in },
            onStderr: { _ in },
            onFinished: { exitStatus = $0 }
        )

        var actions: [String] = []
        bridge.actionInterceptor = { action in
            actions.append(formatAction(action))
            if case .interrupt = action { return false }
            return true
        }

        bridge.start()
        try await waitUntil("ass-line-break group loaded") { bridge.findings.rows.count == 1 }
        bridge.toggleRow(index: 0)
        try await waitUntil("expanded") { bridge.findings.rows.count == 3 }
        bridge.select(index: 1)
        try await waitUntil("line break preview available") { bridge.canPreviewLineBreak }

        let coordinator = MainSheetCoordinator()
        let keyA = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown,
                location: .zero,
                modifierFlags: [],
                timestamp: 0,
                windowNumber: 0,
                context: nil,
                characters: "a",
                charactersIgnoringModifiers: "a",
                isARepeat: false,
                keyCode: 0
            )
        )
        XCTAssertEqual(
            KeyRouter.shouldRouteKey(
                event: keyA,
                isEditingText: false,
                hasOpenSheet: coordinator.hasOpenSheet,
                isMenuOpen: false,
                isMainOrPopOutKey: true
            ),
            .accept
        )

        // 1. Local sheet disables KeyRouter and takes precedence over line break preview
        coordinator.openLocalSheet(.shortcuts, bridge: bridge)
        XCTAssertTrue(coordinator.hasOpenSheet)
        XCTAssertEqual(coordinator.presentedSheet, .local(.shortcuts))
        XCTAssertNil(
            KeyRouter.shouldRouteKey(
                event: keyA,
                isEditingText: false,
                hasOpenSheet: coordinator.hasOpenSheet,
                isMenuOpen: false,
                isMainOrPopOutKey: true
            )
        )

        bridge.previewLineBreak()
        try await waitUntil("line break preview arrived") { bridge.lineBreakPreview != nil }
        coordinator.reconcile(with: bridge)
        XCTAssertEqual(coordinator.presentedSheet, .local(.shortcuts))

        // Closing local sheet reveals pending LineBreak preview
        coordinator.dismissLocalSheet(bridge: bridge)
        let previewId = try XCTUnwrap(bridge.lineBreakPreview?.id)
        XCTAssertEqual(coordinator.presentedSheet, .lineBreak(id: previewId))
        XCTAssertTrue(coordinator.hasOpenSheet)

        // Cancel via system Esc sends CancelLineBreak once
        coordinator.handleSheetDismissedBySystem(.lineBreak(id: previewId), bridge: bridge)
        XCTAssertNil(coordinator.presentedSheet)
        XCTAssertTrue(actions.contains("CancelLineBreak \(previewId)"))
        try await waitUntil("preview cleared") { bridge.lineBreakPreview == nil }

        // Re-open preview and confirm with Use this layout (must NOT send CancelLineBreak)
        bridge.previewLineBreak()
        try await waitUntil("second preview arrived") { bridge.lineBreakPreview != nil }
        coordinator.reconcile(with: bridge)
        let secondPreviewId = try XCTUnwrap(bridge.lineBreakPreview?.id)
        XCTAssertEqual(coordinator.presentedSheet, .lineBreak(id: secondPreviewId))

        let beforeUseCount = actions.count
        coordinator.useLineBreak(bridge: bridge)
        XCTAssertNil(coordinator.presentedSheet)
        coordinator.handleLineBreakSheetDismissed(id: secondPreviewId, bridge: bridge)
        XCTAssertTrue(actions.dropFirst(beforeUseCount).contains("UseLineBreak \(secondPreviewId)"))
        XCTAssertFalse(actions.dropFirst(beforeUseCount).contains("CancelLineBreak \(secondPreviewId)"))
        try await waitUntil("preview applied") { bridge.lineBreakPreview == nil }

        // 2. Question live updates keep same sheet identity; withdrawing does not send Answer no
        bridge.actionInterceptor = { action in
            actions.append(formatAction(action))
            return false
        }
        var synth = makeTestSummary(
            hasReview: true,
            title: "media",
            selected: 0,
            pending: 2,
            busy: true,
            question: .quit(stopping: .scan(done: 0, queued: 2, again: 0)),
            fileSelected: 0,
            answered: bridge.asked
        )
        bridge.apply(.changed(rows: nil, summary: synth, detail: nil, files: nil, logs: nil, folders: nil))
        coordinator.reconcile(with: bridge)
        guard case let .question(firstId)? = coordinator.presentedSheet else {
            XCTFail("Expected question sheet")
            return
        }

        synth.question = .quit(stopping: .scan(done: 1, queued: 2, again: 0))
        bridge.apply(.changed(rows: nil, summary: synth, detail: nil, files: nil, logs: nil, folders: nil))
        coordinator.reconcile(with: bridge)
        XCTAssertEqual(coordinator.presentedSheet, .question(id: firstId))
        XCTAssertEqual(bridge.activeQuestion?.heading, "A check is on 1 of 2 episodes. Stop it and quit?")

        // Withdrawal closes cleanly without Answer no
        let beforeWithdrawCount = actions.count
        synth.question = nil
        bridge.apply(.changed(rows: nil, summary: synth, detail: nil, files: nil, logs: nil, folders: nil))
        coordinator.reconcile(with: bridge)
        coordinator.handleQuestionSheetDismissed(id: firstId, bridge: bridge)
        XCTAssertNil(coordinator.presentedSheet)
        XCTAssertFalse(actions.dropFirst(beforeWithdrawCount).contains("Answer no"))

        // Re-present Question.apply and test Preview Only
        synth.question = .apply(fixes: 1, files: 1, applied: 0)
        bridge.apply(.changed(rows: nil, summary: synth, detail: nil, files: nil, logs: nil, folders: nil))
        coordinator.reconcile(with: bridge)
        guard case let .question(applyQId)? = coordinator.presentedSheet else {
            XCTFail("Expected apply question")
            return
        }
        let beforePreviewCount = actions.count
        coordinator.previewQuestion(bridge: bridge)
        coordinator.handleQuestionSheetDismissed(id: applyQId, bridge: bridge)
        XCTAssertEqual(Array(actions.dropFirst(beforePreviewCount)), ["Answer no", "Apply dry"])

        // Cancel Question via Esc calls Answer no
        synth.question = .recheck(label: "E01", backend: "fake")
        bridge.apply(.changed(rows: nil, summary: synth, detail: nil, files: nil, logs: nil, folders: nil))
        coordinator.reconcile(with: bridge)
        guard case let .question(recheckQId)? = coordinator.presentedSheet else {
            XCTFail("Expected recheck question")
            return
        }
        let beforeCancelCount = actions.count
        coordinator.handleSheetDismissedBySystem(.question(id: recheckQId), bridge: bridge)
        XCTAssertEqual(Array(actions.dropFirst(beforeCancelCount)), ["Answer no"])

        // 3. File panel tracking suppresses KeyRouter
        let dummyPanel = NSOpenPanel()
        coordinator.registerFilePanel(dummyPanel)
        XCTAssertTrue(coordinator.hasOpenSheet)
        XCTAssertNil(
            KeyRouter.shouldRouteKey(
                event: keyA,
                isEditingText: false,
                hasOpenSheet: coordinator.hasOpenSheet,
                isMenuOpen: false,
                isMainOrPopOutKey: true
            )
        )
        coordinator.unregisterFilePanel(dummyPanel)
        XCTAssertFalse(coordinator.hasOpenSheet)

        bridge.actionInterceptor = nil
        bridge.quit()
        try await waitUntil("quit") { exitStatus != nil }
        XCTAssertEqual(exitStatus, 0)
    }

    func testSettingsViewAndSettingsWindowControllerEscAndCmdWCloseAndPersistence() async throws {
        XCTAssertEqual(SettingsTextSizeFormatting.format(6.0), "6 pt")
        XCTAssertEqual(SettingsTextSizeFormatting.format(13.0), "13 pt")
        XCTAssertEqual(SettingsTextSizeFormatting.format(13.5), "13.5 pt")
        XCTAssertEqual(SettingsTextSizeFormatting.format(24.0), "24 pt")
        XCTAssertEqual(SettingsTextSizeFormatting.format(30.0), "24 pt")
        XCTAssertGreaterThan(SettingsTextSizeFormatting.widestReadoutWidth(windowPointSize: 13.0), 20)

        let seeded = try await seedGroupedMediaAndClean(copies: 1)
        let player = PlayerPort(onReport: { _ in })
        var exitStatus: Int32?
        let bridge = SessionBridge(
            selector: [seeded.mediaDir],
            player: player,
            settings: settings,
            quitWait: .seconds(1),
            onStdout: { _ in },
            onStderr: { _ in },
            onFinished: { exitStatus = $0 }
        )
        bridge.start()
        try await waitUntil("loaded") { bridge.hasReview }

        let parentWindow = NSWindow(
            contentRect: NSRect(x: 80, y: 80, width: 800, height: 600),
            styleMask: [.titled, .closable, .resizable],
            backing: .buffered,
            defer: false
        )
        parentWindow.isReleasedWhenClosed = false
        createdWindows.append(parentWindow)
        parentWindow.makeKeyAndOrderFront(nil)

        let settingsController = SettingsWindowController(settings: settings, bridge: bridge)
        if let settingsWin = settingsController.window {
            createdWindows.append(settingsWin)
        }

        settingsController.showWindow(relativeTo: parentWindow)
        let settingsWin = try XCTUnwrap(settingsController.window)
        XCTAssertTrue(settingsWin.isVisible)
        XCTAssertEqual(settingsWin.title, "Settings")

        // Esc closes Settings window
        let escEvent = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown,
                location: .zero,
                modifierFlags: [],
                timestamp: 0,
                windowNumber: settingsWin.windowNumber,
                context: nil,
                characters: "\u{1b}",
                charactersIgnoringModifiers: "\u{1b}",
                isARepeat: false,
                keyCode: 53
            )
        )
        settingsWin.sendEvent(escEvent)
        XCTAssertFalse(settingsWin.isVisible)

        // Reopen and verify performCloseWindow (⌘W target) closes it cleanly
        settingsController.showWindow(relativeTo: parentWindow)
        XCTAssertTrue(settingsWin.isVisible)
        settingsController.performCloseWindow()
        XCTAssertFalse(settingsWin.isVisible)

        // Mutate settings and confirm immediate persistence + bridge sync
        settings.palette = .tritan
        settings.windowTextSize = 15.5
        settings.listTextSize = 14.0
        settings.detailTextSize = 16.5
        settings.videoFollows = false
        try await waitUntil("bridge following updated to false") { !bridge.following }
        settings.resetTextSizes()
        XCTAssertNil(settings.windowTextSize)
        XCTAssertNil(settings.listTextSize)
        XCTAssertNil(settings.detailTextSize)
        settings.videoFollows = true
        try await waitUntil("bridge following updated to true") { bridge.following }

        bridge.quit()
        try await waitUntil("quit") { exitStatus != nil }
        XCTAssertEqual(exitStatus, 0)
    }

    func testAllSheetViewsInstantiateAndFatalErrorAlertLifecycle() async throws {
        XCTAssertEqual(
            FatalErrorAlertContent.message(fatalText: "broken pipe", launchNote: "login note"),
            "broken pipe\n\nlogin note"
        )
        XCTAssertEqual(
            FatalErrorAlertContent.message(fatalText: "broken pipe\n\nlogin note", launchNote: "login note"),
            "broken pipe\n\nlogin note"
        )
        XCTAssertEqual(
            FatalErrorAlertContent.message(fatalText: "broken pipe", launchNote: nil),
            "broken pipe"
        )
        XCTAssertFalse(FilePanelPresenter.mkvContentTypes().isEmpty)
        XCTAssertFalse(FilePanelPresenter.subtitleContentTypes(for: "ass").isEmpty)
        XCTAssertFalse(FilePanelPresenter.subtitleContentTypes(for: "srt").isEmpty)

        let seeded = try await seedGroupedMediaAndClean(copies: 1)
        let player = PlayerPort(onReport: { _ in })
        var exitStatus: Int32?
        let bridge = SessionBridge(
            selector: [seeded.mediaDir],
            player: player,
            settings: settings,
            quitWait: .seconds(1),
            onStdout: { _ in },
            onStderr: { _ in },
            onFinished: { exitStatus = $0 }
        )
        bridge.setLaunchNote("shell warning")
        bridge.start()
        try await waitUntil("ready") { bridge.hasReview }

        let coordinator = MainSheetCoordinator()
        let hostWindow = NSWindow(
            contentRect: NSRect(x: 100, y: 100, width: 720, height: 640),
            styleMask: [.titled, .closable, .resizable],
            backing: .buffered,
            defer: false
        )
        hostWindow.isReleasedWhenClosed = false
        createdWindows.append(hostWindow)

        let viewsToHost: [AnyView] = [
            AnyView(CheckFolderSheet(bridge: bridge, settings: settings, coordinator: coordinator, onClose: {})),
            AnyView(OpenReviewSheet(bridge: bridge, settings: settings, onClose: {})),
            AnyView(ApplyFixesSheet(bridge: bridge, settings: settings, coordinator: coordinator, onClose: {})),
            AnyView(ApplyCommandsSheet(bridge: bridge, settings: settings, onClose: {})),
            AnyView(ExtractSubtitleSheet(bridge: bridge, settings: settings, coordinator: coordinator, onClose: {})),
            AnyView(AsrModelsSheet(settings: settings, coordinator: coordinator, onClose: {})),
            AnyView(ShortcutsSheet(settings: settings, onClose: {})),
            AnyView(LlmCostsSheet(bridge: bridge, settings: settings, onClose: {})),
        ]

        for view in viewsToHost {
            hostWindow.contentViewController = NSHostingController(rootView: view)
            hostWindow.makeKeyAndOrderFront(nil)
            hostWindow.layoutIfNeeded()
        }

        // Trigger fatal end and verify FatalErrorAlertPresenter attaches sheet and calls dismissFatal on OK
        bridge.apply(.ended(fatal: "fatal test error", outro: []))
        try await waitUntil("fatalText populated") { !bridge.fatalText.isEmpty }

        var beforePresentCalled = false
        let presenter = FatalErrorAlertPresenter()
        presenter.update(
            fatalText: bridge.fatalText,
            launchNote: "shell warning",
            hostWindow: hostWindow,
            onBeforePresent: {
                beforePresentCalled = true
                coordinator.closeAll(bridge: bridge)
            },
            onDismiss: {
                bridge.dismissFatal()
            }
        )
        XCTAssertTrue(beforePresentCalled)
        try await waitUntil("NSAlert sheet attached") { hostWindow.attachedSheet != nil }

        // Attached AppKit sheet suppresses KeyRouter
        let hasAppKitSheet = NSApp.windows.contains {
            $0.isVisible && ($0.attachedSheet != nil || $0.sheetParent != nil)
        }
        XCTAssertTrue(hasAppKitSheet)

        // Click OK button on the attached NSAlert sheet
        let alertSheet = try XCTUnwrap(hostWindow.attachedSheet)
        let okButton = try XCTUnwrap(findButton(titled: "OK", in: alertSheet.contentView))
        okButton.performClick(nil)

        try await waitUntil("dismissFatal exited with status 1") { exitStatus != nil }
        XCTAssertEqual(exitStatus, 1)
    }

    func testSheetCoordinatorReconcileDoesNotTriggerObservationLoopsAndBringsMainWindowForward() async throws {
        let seeded = try await seedGroupedMediaAndClean(copies: 1)
        let player = PlayerPort(onReport: { _ in })
        var exitStatus: Int32?
        let bridge = SessionBridge(
            selector: [seeded.mediaDir],
            player: player,
            settings: settings,
            quitWait: .seconds(1),
            onStdout: { _ in },
            onStderr: { _ in },
            onFinished: { exitStatus = $0 }
        )
        bridge.start()
        try await waitUntil("ready") { bridge.hasReview }

        let windowState = MainWindowState()
        let coordinator = windowState.sheetCoordinator

        func assertReconcileIsObservationSilent(label: String) {
            let observationFires = OSAllocatedUnfairLock(initialState: 0)
            withObservationTracking {
                _ = windowState.hasOpenSheet
                _ = windowState.keysToReview
                _ = coordinator.activeLocalSheet
                _ = coordinator.activeQuestion
                _ = coordinator.activeLineBreak
                _ = coordinator.presentedSheet
                _ = coordinator.isFatalPresented
            } onChange: {
                observationFires.withLock { $0 += 1 }
            }
            coordinator.reconcile(with: bridge)
            coordinator.reconcile(with: bridge)
            XCTAssertEqual(
                observationFires.withLock { $0 },
                0,
                "Unexpected observation invalidation while \(label)"
            )
        }

        // 1. Idle state: repeated reconcile must not fire observation tracking
        coordinator.reconcile(with: bridge)
        assertReconcileIsObservationSilent(label: "idle")

        // 2. Local sheet open: repeated reconcile must not fire observation tracking
        coordinator.openLocalSheet(.shortcuts, bridge: bridge)
        windowState.keysToReview = !windowState.hasOpenSheet
        assertReconcileIsObservationSilent(label: "local sheet open")
        coordinator.dismissLocalSheet(bridge: bridge)
        windowState.keysToReview = !windowState.hasOpenSheet

        // 3. Question sheet open + live tick: repeated reconcile on same id must not fire
        let synth = makeTestSummary(
            hasReview: true,
            title: "media",
            selected: 0,
            pending: 1,
            busy: true,
            question: .quit(stopping: .scan(done: 0, queued: 2, again: 0)),
            fileSelected: 0,
            answered: bridge.asked
        )
        bridge.apply(.changed(rows: nil, summary: synth, detail: nil, files: nil, logs: nil, folders: nil))
        coordinator.reconcile(with: bridge)
        windowState.keysToReview = !windowState.hasOpenSheet
        assertReconcileIsObservationSilent(label: "question sheet open")

        // 4. Fatal state: repeated reconcile & closeAll must not fire observation tracking
        bridge.apply(.ended(fatal: "fatal loop check", outro: []))
        try await waitUntil("fatalText set") { !bridge.fatalText.isEmpty }
        coordinator.reconcile(with: bridge)
        windowState.keysToReview = !windowState.hasOpenSheet
        assertReconcileIsObservationSilent(label: "fatal state")

        let closeAllFires = OSAllocatedUnfairLock(initialState: 0)
        withObservationTracking {
            _ = windowState.hasOpenSheet
            _ = coordinator.isFatalPresented
        } onChange: {
            closeAllFires.withLock { $0 += 1 }
        }
        coordinator.closeAll(bridge: bridge)
        XCTAssertEqual(
            closeAllFires.withLock { $0 },
            0,
            "closeAll must not fire observation when already closed for fatal"
        )

        bridge.dismissFatal()
        try await waitUntil("dismissFatal finished") { exitStatus != nil }
        XCTAssertEqual(exitStatus, 1)

        // 5. Reactive sheet foregrounding rules while pop-out video is active or main window is inactive
        XCTAssertTrue(
            MainSheetCoordinator.shouldBringMainWindowForward(
                previousSheet: nil,
                currentSheet: .question(id: 1),
                isVideoOut: true,
                isMainWindowKey: true
            )
        )
        XCTAssertTrue(
            MainSheetCoordinator.shouldBringMainWindowForward(
                previousSheet: nil,
                currentSheet: .lineBreak(id: 7),
                isVideoOut: false,
                isMainWindowKey: false
            )
        )
        XCTAssertFalse(
            MainSheetCoordinator.shouldBringMainWindowForward(
                previousSheet: .question(id: 1),
                currentSheet: .question(id: 1),
                isVideoOut: true,
                isMainWindowKey: false
            )
        )
        XCTAssertFalse(
            MainSheetCoordinator.shouldBringMainWindowForward(
                previousSheet: nil,
                currentSheet: .question(id: 2),
                isVideoOut: false,
                isMainWindowKey: true
            )
        )
        XCTAssertFalse(
            MainSheetCoordinator.shouldBringMainWindowForward(
                previousSheet: nil,
                currentSheet: .local(.shortcuts),
                isVideoOut: true,
                isMainWindowKey: false
            )
        )
        XCTAssertFalse(
            MainSheetCoordinator.shouldBringMainWindowForward(
                previousSheet: .question(id: 1),
                currentSheet: nil,
                isVideoOut: true,
                isMainWindowKey: false
            )
        )
    }

    func testExtractOutputSyncPreservesRawTypingAcrossAsyncBridgeUpdates() async throws {
        let multiURL = Self.repoRoot.appendingPathComponent("core/tests/fixtures/multi.mkv")
        let extractBridge = ExtractBridge()
        extractBridge.reset(multiURL.path)
        try await waitUntil("multi tracks loaded") { !extractBridge.inspecting }

        var sync = ExtractOutputSync()
        sync.reset(to: extractBridge.outputPath)
        XCTAssertEqual(sync.text, extractBridge.outputPath)

        // Typing "/tmp/foo/.." normalizes bridge.outputPath to "/tmp", and async applyBridgeOutput("/tmp")
        // must NOT clobber the user's mid-edit raw string.
        sync.applyFieldEdit("/tmp/foo/..", bridge: extractBridge)
        XCTAssertEqual(extractBridge.outputPath, "/tmp")
        sync.applyBridgeOutput(extractBridge.outputPath)
        XCTAssertEqual(sync.text, "/tmp/foo/..")

        // Trailing space / unnormalized segments are preserved after async bridge output callback
        sync.applyFieldEdit("/tmp/foo/../custom.ass ", bridge: extractBridge)
        XCTAssertEqual(extractBridge.outputPath, "/tmp/custom.ass")
        sync.applyBridgeOutput(extractBridge.outputPath)
        XCTAssertEqual(sync.text, "/tmp/foo/../custom.ass ")

        // External update (e.g. Save As or track reset) updates text cleanly once prepared
        sync.prepareForExternalSelection()
        extractBridge.setOutput("/tmp/chosen.ass")
        sync.applyBridgeOutput(extractBridge.outputPath)
        XCTAssertEqual(sync.text, "/tmp/chosen.ass")
    }

    func testAsrModelsDirSyncPreservesTypingAndReflectsExternalChanges() {
        let asrBridge = AsrModelsBridge(
            loadDefaults: {
                AsrModelsDefaults(
                    defaultDir: "/tmp/default-models",
                    configPath: "/tmp/config.toml",
                    hasAsrFeature: true,
                    whisperFilename: "ggml-base.bin",
                    vadFilename: "ggml-silero-v5.1.2.bin"
                )
            },
            startRun: { _ in
                BlockingAsrModelsRunHandle()
            }
        )
        asrBridge.reset()

        var sync = AsrModelsDirSync()
        sync.reset(to: asrBridge.destDir)
        XCTAssertEqual(sync.text, "/tmp/default-models")

        // Typing unnormalized path updates bridge.destDir and preserves raw typing when bridge emits it back
        sync.applyFieldEdit("/tmp//models/", bridge: asrBridge)
        XCTAssertEqual(asrBridge.destDir, "/tmp//models/")
        sync.applyBridgeDestDir(asrBridge.destDir)
        XCTAssertEqual(sync.text, "/tmp//models/")

        // External update (e.g. folder picker or finished normalization) updates sync.text once prepared
        sync.prepareForExternalSelection()
        asrBridge.destDir = "/var/tmp/models"
        sync.applyBridgeDestDir(asrBridge.destDir)
        XCTAssertEqual(sync.text, "/var/tmp/models")
    }

    func testAsrModelsSheetCoordinatorAndHostingLifecycle() async throws {
        let seeded = try await seedGroupedMediaAndClean(copies: 1)
        let player = PlayerPort(onReport: { _ in })
        var exitStatus: Int32?
        let bridge = SessionBridge(
            selector: [seeded.mediaDir],
            player: player,
            settings: settings,
            quitWait: .seconds(1),
            onStdout: { _ in },
            onStderr: { _ in },
            onFinished: { exitStatus = $0 }
        )
        bridge.start()
        try await waitUntil("ready") { bridge.hasReview }

        let coordinator = MainSheetCoordinator()
        coordinator.openLocalSheet(.asrModels, bridge: bridge)
        XCTAssertEqual(coordinator.activeLocalSheet, .asrModels)
        XCTAssertEqual(coordinator.presentedSheet, .local(.asrModels))
        XCTAssertTrue(coordinator.hasOpenSheet)

        // Opening a second sheet while active is blocked
        coordinator.openLocalSheet(.shortcuts, bridge: bridge)
        XCTAssertEqual(coordinator.activeLocalSheet, .asrModels)
        XCTAssertEqual(coordinator.presentedSheet, .local(.asrModels))

        coordinator.dismissLocalSheet(bridge: bridge)
        XCTAssertNil(coordinator.activeLocalSheet)
        XCTAssertNil(coordinator.presentedSheet)
        XCTAssertFalse(coordinator.hasOpenSheet)

        let fakeRun = BlockingAsrModelsRunHandle()
        let modelsDir = tempDir.appendingPathComponent("models").path
        let configFile = tempDir.appendingPathComponent("config.toml").path
        let asrBridge = AsrModelsBridge(
            loadDefaults: {
                AsrModelsDefaults(
                    defaultDir: modelsDir,
                    configPath: configFile,
                    hasAsrFeature: true,
                    whisperFilename: "ggml-base.bin",
                    vadFilename: "ggml-silero-v5.1.2.bin"
                )
            },
            startRun: { _ in fakeRun }
        )

        let hostWindow = NSWindow(
            contentRect: NSRect(x: 100, y: 100, width: 720, height: 640),
            styleMask: [.titled, .closable, .resizable],
            backing: .buffered,
            defer: false
        )
        hostWindow.isReleasedWhenClosed = false
        createdWindows.append(hostWindow)

        var closeCount = 0
        let sheet = AsrModelsSheet(
            settings: settings,
            coordinator: coordinator,
            onClose: { closeCount += 1 },
            asrBridge: asrBridge
        )
        hostWindow.contentViewController = NSHostingController(rootView: sheet)
        hostWindow.makeKeyAndOrderFront(nil)
        hostWindow.layoutIfNeeded()

        try await waitUntil("AsrModelsSheet onAppear initialized bridge") {
            !asrBridge.destDir.isEmpty
        }

        asrBridge.start()
        try await waitUntil("download started") {
            asrBridge.running && fakeRun.nextCallCount >= 1
        }
        XCTAssertEqual(fakeRun.closeCount, 0)

        // Replacing contentViewController triggers SwiftUI onDisappear -> closeRun()
        hostWindow.contentViewController = NSViewController()
        hostWindow.layoutIfNeeded()

        try await waitUntil("closeRun invoked on disappear") {
            fakeRun.closeCount == 1 && !asrBridge.running
        }
        XCTAssertEqual(closeCount, 0)

        hostWindow.orderOut(nil)
        hostWindow.close()

        bridge.quit()
        try await waitUntil("quit") { exitStatus != nil }
        XCTAssertEqual(exitStatus, 0)
    }

    private func findButton(titled title: String, in view: NSView?) -> NSButton? {
        guard let view else {
            return nil
        }
        if let button = view as? NSButton, button.title == title {
            return button
        }
        for subview in view.subviews {
            if let match = findButton(titled: title, in: subview) {
                return match
            }
        }
        return nil
    }
}

private final class BlockingAsrModelsRunHandle: AsrModelsRunHandle, @unchecked Sendable {
    private let condition = NSCondition()
    private var closed = false
    private var _nextCallCount = 0
    private var _closeCount = 0

    var nextCallCount: Int {
        condition.lock()
        defer { condition.unlock() }
        return _nextCallCount
    }

    var closeCount: Int {
        condition.lock()
        defer { condition.unlock() }
        return _closeCount
    }

    func nextEvent() -> AsrModelsEvent? {
        condition.lock()
        defer { condition.unlock() }
        _nextCallCount += 1
        condition.broadcast()
        while !closed {
            condition.wait()
        }
        return nil
    }

    func cancel() {}

    func close() {
        condition.lock()
        closed = true
        _closeCount += 1
        condition.broadcast()
        condition.unlock()
    }
}
