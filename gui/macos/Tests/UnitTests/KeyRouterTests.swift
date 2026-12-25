import AppKit
import Foundation
import XCTest

final class KeyRouterTests: XCTestCase {
    private var tempDir: URL!
    private var savedDriverFiles: String?
    private var savedIcdFilenames: String?

    override func setUpWithError() throws {
        try super.setUpWithError()
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("subcheck-keyrouter-test-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        tempDir = dir

        savedDriverFiles = Self.envValue("VK_DRIVER_FILES")
        savedIcdFilenames = Self.envValue("VK_ICD_FILENAMES")
    }

    override func tearDownWithError() throws {
        Self.restoreEnv("VK_DRIVER_FILES", to: savedDriverFiles)
        Self.restoreEnv("VK_ICD_FILENAMES", to: savedIcdFilenames)
        if let tempDir {
            try? FileManager.default.removeItem(at: tempDir)
            self.tempDir = nil
        }
        try super.tearDownWithError()
    }

    @MainActor
    func testSingleLetterKeysSuppressedWhenTextFieldOrSheetOrMenuActive() throws {
        let suppressedSamples: [(NSEvent, KeyAction, Bool)] = [
            (try makeKeyEvent("a", keyCode: 0), .accept, false),
            (try makeKeyEvent("r", keyCode: 15), .reject, false),
            (try makeKeyEvent("e", keyCode: 14), .edit, false),
            (try makeKeyEvent("o", keyCode: 31), .play, false),
            (try makeKeyEvent("j", keyCode: 38), .nextFinding, false),
            (try makeKeyEvent("k", keyCode: 40), .previousFinding, false),
            (try makeKeyEvent("q", keyCode: 12), .quit, false),
            (try makeKeyEvent(" ", keyCode: 49), .playPause, false),
            (try makeKeyEvent("\r", keyCode: 36), .toggleExpand, false),
            (try makeKeyEvent("O", ignoring: "O", modifiers: [.shift], keyCode: 31), .closeVideo, false),
            (try makeKeyEvent("w", ignoring: "w", modifiers: [.command], keyCode: 13), .popInVideo, true),
            // Hebrew has an apostrophe on this key.
            (try makeKeyEvent("w", ignoring: "'", modifiers: [.command], keyCode: 13), .popInVideo, true),
        ]

        for (event, expectedAction, popOutKey) in suppressedSamples {
            XCTAssertEqual(
                KeyRouter.shouldRouteKey(
                    event: event,
                    isEditingText: false,
                    hasOpenSheet: false,
                    isMenuOpen: false,
                    isMainOrPopOutKey: true,
                    isPopOutKey: popOutKey
                ),
                expectedAction
            )
            XCTAssertNil(
                KeyRouter.shouldRouteKey(
                    event: event,
                    isEditingText: true,
                    hasOpenSheet: false,
                    isMenuOpen: false,
                    isMainOrPopOutKey: true,
                    isPopOutKey: popOutKey
                )
            )
            XCTAssertNil(
                KeyRouter.shouldRouteKey(
                    event: event,
                    isEditingText: false,
                    hasOpenSheet: true,
                    isMenuOpen: false,
                    isMainOrPopOutKey: true,
                    isPopOutKey: popOutKey
                )
            )
            XCTAssertNil(
                KeyRouter.shouldRouteKey(
                    event: event,
                    isEditingText: false,
                    hasOpenSheet: false,
                    isMenuOpen: true,
                    isMainOrPopOutKey: true,
                    isPopOutKey: popOutKey
                )
            )
            XCTAssertNil(
                KeyRouter.shouldRouteKey(
                    event: event,
                    isEditingText: false,
                    hasOpenSheet: false,
                    isMenuOpen: false,
                    isMainOrPopOutKey: false,
                    isPopOutKey: popOutKey
                )
            )
        }

        // Default 5-argument call also suppresses when inactive and routes single-letter keys when active.
        let acceptEvent = try makeKeyEvent("a", keyCode: 0)
        XCTAssertEqual(
            KeyRouter.shouldRouteKey(
                event: acceptEvent,
                isEditingText: false,
                hasOpenSheet: false,
                isMenuOpen: false,
                isMainOrPopOutKey: true
            ),
            .accept
        )
        XCTAssertNil(
            KeyRouter.shouldRouteKey(
                event: acceptEvent,
                isEditingText: true,
                hasOpenSheet: false,
                isMenuOpen: false,
                isMainOrPopOutKey: true
            )
        )

        // Modified non-shortcut keys must not trigger single-letter actions.
        let disallowedModified = [
            try makeKeyEvent("a", modifiers: [.command], keyCode: 0),
            try makeKeyEvent("a", modifiers: [.control], keyCode: 0),
            try makeKeyEvent("a", modifiers: [.option], keyCode: 0),
            try makeKeyEvent("q", modifiers: [.command], keyCode: 12),
            try makeKeyEvent(" ", modifiers: [.command], keyCode: 49),
            try makeKeyEvent(" ", modifiers: [.shift], keyCode: 49),
            try makeKeyEvent("\r", modifiers: [.shift], keyCode: 36),
            try makeKeyEvent("j", modifiers: [.shift], keyCode: 38),
            try makeKeyEvent("z", keyCode: 6),
        ]
        for event in disallowedModified {
            XCTAssertNil(
                KeyRouter.shouldRouteKey(
                    event: event,
                    isEditingText: false,
                    hasOpenSheet: false,
                    isMenuOpen: false,
                    isMainOrPopOutKey: true
                )
            )
        }
    }

    @MainActor
    func testAllReviewAndPlaybackShortcutsMappedWhenActive() throws {
        let upChar = scalarString(NSUpArrowFunctionKey)
        let downChar = scalarString(NSDownArrowFunctionKey)
        let leftChar = scalarString(NSLeftArrowFunctionKey)
        let rightChar = scalarString(NSRightArrowFunctionKey)
        let homeChar = scalarString(NSHomeFunctionKey)
        let endChar = scalarString(NSEndFunctionKey)
        let pgUpChar = scalarString(NSPageUpFunctionKey)
        let pgDownChar = scalarString(NSPageDownFunctionKey)

        let cases: [(NSEvent, KeyAction)] = [
            // Decisions & Editing
            (try makeKeyEvent("a", keyCode: 0), .accept),
            (try makeKeyEvent("A", ignoring: "A", modifiers: [.capsLock], keyCode: 0), .accept),
            (try makeKeyEvent("r", keyCode: 15), .reject),
            (try makeKeyEvent("x", keyCode: 7), .clear),
            (try makeKeyEvent("e", keyCode: 14), .edit),
            (try makeKeyEvent("l", keyCode: 37), .previewLineBreak),
            (try makeKeyEvent("u", keyCode: 32), .undo),

            // Navigation
            (try makeKeyEvent("j", keyCode: 38), .nextFinding),
            (try makeKeyEvent(downChar, modifiers: [.numericPad, .function], keyCode: 125), .nextFinding),
            (try makeKeyEvent("k", keyCode: 40), .previousFinding),
            (try makeKeyEvent(upChar, modifiers: [.numericPad, .function], keyCode: 126), .previousFinding),
            (try makeKeyEvent(homeChar, modifiers: [.function], keyCode: 115), .firstFinding),
            (try makeKeyEvent("g", keyCode: 5), .firstFinding),
            (try makeKeyEvent(endChar, modifiers: [.function], keyCode: 119), .lastFinding),
            (try makeKeyEvent("G", ignoring: "G", modifiers: [.shift], keyCode: 5), .lastFinding),
            (try makeKeyEvent("G", ignoring: "g", modifiers: [.shift], keyCode: 5), .lastFinding),
            (try makeKeyEvent(pgUpChar, modifiers: [.function], keyCode: 116), .pageUp),
            (try makeKeyEvent(pgDownChar, modifiers: [.function], keyCode: 121), .pageDown),
            (try makeKeyEvent("n", keyCode: 45), .nextEpisode),
            (try makeKeyEvent("p", keyCode: 35), .previousEpisode),
            (try makeKeyEvent("\r", keyCode: 36), .toggleExpand),
            (try makeKeyEvent("\u{03}", modifiers: [.numericPad], keyCode: 76), .toggleExpand),
            (try makeKeyEvent("f", keyCode: 3), .cycleFilter),

            // Video
            (try makeKeyEvent("o", keyCode: 31), .play),
            (try makeKeyEvent("O", ignoring: "O", modifiers: [.shift], keyCode: 31), .closeVideo),
            (try makeKeyEvent(" ", keyCode: 49), .playPause),
            (try makeKeyEvent(leftChar, modifiers: [.numericPad, .function], keyCode: 123), .seekBack5),
            (try makeKeyEvent(rightChar, modifiers: [.numericPad, .function], keyCode: 124), .seekForward5),
            (try makeKeyEvent(",", keyCode: 43), .seekBack1),
            (try makeKeyEvent(".", keyCode: 47), .seekForward1),
            (try makeKeyEvent("[", keyCode: 33), .previousFrame),
            (try makeKeyEvent("]", keyCode: 30), .nextFrame),

            // Reviews, View & Jobs
            (try makeKeyEvent("v", keyCode: 9), .switchView),
            (try makeKeyEvent("c", keyCode: 8), .recheckCurrent),
            (try makeKeyEvent("A", ignoring: "A", modifiers: [.shift], keyCode: 0), .openApply),
            (try makeKeyEvent("D", ignoring: "D", modifiers: [.shift], keyCode: 2), .previewFixes),
            (try makeKeyEvent("q", keyCode: 12), .quit),
            (try makeKeyEvent("?", ignoring: "?", modifiers: [.shift], keyCode: 44), .showShortcuts),
            (try makeKeyEvent("?", ignoring: "/", modifiers: [.shift], keyCode: 44), .showShortcuts),
            (try makeKeyEvent("?", ignoring: "?", modifiers: [], keyCode: 44), .showShortcuts),
        ]

        for (event, expected) in cases {
            XCTAssertEqual(
                KeyRouter.shouldRouteKey(
                    event: event,
                    isEditingText: false,
                    hasOpenSheet: false,
                    isMenuOpen: false,
                    isMainOrPopOutKey: true
                ),
                expected,
                "Expected \(expected) for keyCode=\(event.keyCode) chars=\(String(describing: event.charactersIgnoringModifiers))"
            )
        }

        // Cmd+W maps to .popInVideo ONLY when pop-out is key.
        let cmdW = try makeKeyEvent("w", ignoring: "w", modifiers: [.command], keyCode: 13)
        XCTAssertEqual(
            KeyRouter.shouldRouteKey(
                event: cmdW,
                isEditingText: false,
                hasOpenSheet: false,
                isMenuOpen: false,
                isMainOrPopOutKey: true,
                isPopOutKey: true
            ),
            .popInVideo
        )
        XCTAssertNil(
            KeyRouter.shouldRouteKey(
                event: cmdW,
                isEditingText: false,
                hasOpenSheet: false,
                isMenuOpen: false,
                isMainOrPopOutKey: true,
                isPopOutKey: false
            )
        )
    }

    // Under a layout whose letters are not Latin, a key is matched by its place on the keyboard:
    // the characters here are what the Russian, Greek, Hebrew and Arabic layouts type on the keys
    // the ANSI layout has A, R, X and the rest on. A character of a Latin layout, ASCII or not, is
    // matched as itself, as it always was.
    @MainActor
    func testNonLatinLayoutKeysAreMatchedByTheirPlaceOnTheKeyboard() throws {
        let cases: [(NSEvent, KeyAction)] = [
            // Russian
            (try makeKeyEvent("\u{0444}", keyCode: 0), .accept),
            (try makeKeyEvent("\u{043A}", keyCode: 15), .reject),
            (try makeKeyEvent("\u{0447}", keyCode: 7), .clear),
            (try makeKeyEvent("\u{0443}", keyCode: 14), .edit),
            (try makeKeyEvent("\u{0433}", keyCode: 32), .undo),
            (try makeKeyEvent("\u{043E}", keyCode: 38), .nextFinding),
            (try makeKeyEvent("\u{043B}", keyCode: 40), .previousFinding),
            (try makeKeyEvent("\u{0430}", keyCode: 3), .cycleFilter),
            (try makeKeyEvent("\u{0449}", keyCode: 31), .play),
            (try makeKeyEvent("\u{0439}", keyCode: 12), .quit),
            (try makeKeyEvent("\u{0431}", keyCode: 43), .seekBack1),
            (try makeKeyEvent("\u{044E}", keyCode: 47), .seekForward1),
            (try makeKeyEvent("\u{0445}", keyCode: 33), .previousFrame),
            (try makeKeyEvent("\u{044A}", keyCode: 30), .nextFrame),
            (try makeKeyEvent("\u{0424}", modifiers: [.shift], keyCode: 0), .openApply),
            (try makeKeyEvent("\u{0429}", modifiers: [.shift], keyCode: 31), .closeVideo),
            (try makeKeyEvent("\u{041F}", modifiers: [.shift], keyCode: 5), .lastFinding),
            // Greek, Hebrew, Arabic
            (try makeKeyEvent("\u{03B1}", keyCode: 0), .accept),
            (try makeKeyEvent("\u{05E9}", keyCode: 0), .accept),
            (try makeKeyEvent("\u{0634}", keyCode: 0), .accept),
            // The Russian layout's own full stop, on the ANSI slash key, is still a full stop.
            (try makeKeyEvent(".", keyCode: 44), .seekForward1),
            // AZERTY has Q where ANSI has A: a Latin letter is matched as typed.
            (try makeKeyEvent("q", keyCode: 0), .quit),
        ]
        for (event, expected) in cases {
            XCTAssertEqual(
                KeyRouter.shouldRouteKey(
                    event: event,
                    isEditingText: false,
                    hasOpenSheet: false,
                    isMenuOpen: false,
                    isMainOrPopOutKey: true
                ),
                expected,
                "Expected \(expected) for keyCode=\(event.keyCode)"
            )
        }

        // With Shift, letter keys of Arabic, Arabic - PC and Hebrew type a Latin mark or nothing:
        // what the key types without Shift tells its place counts. AZERTY's Shift+Q stays a Q.
        let shifted: [(typed: String, unshifted: String, keyCode: UInt16, expected: KeyAction?)] = [
            ("\u{00BB}", "\u{0634}", 0, .openApply),
            ("]", "\u{062E}", 31, .closeVideo),
            ("", "\u{0644}", 5, .lastFinding),
            ("]", "\u{064A}", 2, .previewFixes),
            ("", "\u{05DD}", 31, .closeVideo),
            ("", "\u{05E2}", 5, .lastFinding),
            ("Q", "q", 0, nil),
        ]
        for (typed, unshifted, keyCode, expected) in shifted {
            XCTAssertEqual(
                KeyRouter.shouldRouteKey(
                    event: try makeKeyEvent(typed, modifiers: [.shift], keyCode: keyCode),
                    isEditingText: false,
                    hasOpenSheet: false,
                    isMenuOpen: false,
                    isMainOrPopOutKey: true,
                    unshifted: unshifted
                ),
                expected,
                "Shift with keyCode=\(keyCode), unshifted \(unshifted)"
            )
        }

        // Hebrew has the brackets the other way round, and an ASCII mark is matched as typed.
        XCTAssertEqual(
            KeyRouter.shouldRouteKey(
                event: try makeKeyEvent("]", keyCode: 33),
                isEditingText: false,
                hasOpenSheet: false,
                isMenuOpen: false,
                isMainOrPopOutKey: true,
                unshifted: "]"
            ),
            .nextFrame
        )

        // Cmd with the Russian letter on the ANSI W key puts the popped-out video back.
        let cmdW = try makeKeyEvent("w", ignoring: "\u{0446}", modifiers: [.command], keyCode: 13)
        XCTAssertEqual(
            KeyRouter.shouldRouteKey(
                event: cmdW,
                isEditingText: false,
                hasOpenSheet: false,
                isMenuOpen: false,
                isMainOrPopOutKey: true,
                isPopOutKey: true
            ),
            .popInVideo
        )

        // A Latin layout's own letters on these keys (German u-umlaut, Turkish dotless i and
        // o-umlaut), and a letter on a key no shortcut has, do nothing.
        let unrouted = [
            try makeKeyEvent("\u{00FC}", keyCode: 33),
            try makeKeyEvent("\u{0131}", keyCode: 15),
            try makeKeyEvent("\u{00F6}", keyCode: 7),
            try makeKeyEvent("\u{044F}", keyCode: 6),
        ]
        for event in unrouted {
            XCTAssertNil(
                KeyRouter.shouldRouteKey(
                    event: event,
                    isEditingText: false,
                    hasOpenSheet: false,
                    isMenuOpen: false,
                    isMainOrPopOutKey: true
                ),
                "Expected nothing for keyCode=\(event.keyCode)"
            )
        }

        XCTAssertEqual(KeyRouter.shortcutCharacters(typed: "\u{0444}", unshifted: "\u{0444}", keyCode: 0), "a")
        XCTAssertEqual(KeyRouter.shortcutCharacters(typed: "a", unshifted: "a", keyCode: 12), "a")
        XCTAssertEqual(KeyRouter.shortcutCharacters(typed: "", unshifted: "", keyCode: 0), "")
        let upArrow = scalarString(NSUpArrowFunctionKey)
        XCTAssertEqual(KeyRouter.shortcutCharacters(typed: upArrow, unshifted: upArrow, keyCode: 126), upArrow)
    }

    func testBundledVulkanICDEnvHelperOverridesStaleValues() throws {
        XCTAssertNil(resolveBundledVulkanICD(bundleResourceURL: nil))
        XCTAssertNil(resolveBundledVulkanICD(bundleResourceURL: tempDir))

        let icdDir = tempDir
            .appendingPathComponent("vulkan", isDirectory: true)
            .appendingPathComponent("icd.d", isDirectory: true)
        try FileManager.default.createDirectory(at: icdDir, withIntermediateDirectories: true)
        let icdFile = icdDir.appendingPathComponent("MoltenVK_icd.json", isDirectory: false)

        // A directory at the ICD path must not be treated as a valid manifest file.
        try FileManager.default.createDirectory(at: icdFile, withIntermediateDirectories: true)
        XCTAssertNil(resolveBundledVulkanICD(bundleResourceURL: tempDir))
        try FileManager.default.removeItem(at: icdFile)

        // With no bundled ICD, stale shell values remain untouched.
        setenv("VK_DRIVER_FILES", "/opt/homebrew/etc/vulkan/icd.d/MoltenVK_icd.json", 1)
        setenv("VK_ICD_FILENAMES", "/opt/homebrew/etc/vulkan/icd.d/MoltenVK_icd.json", 1)
        XCTAssertNil(applyBundledVulkanICD(bundleResourceURL: tempDir))
        XCTAssertEqual(Self.envValue("VK_DRIVER_FILES"), "/opt/homebrew/etc/vulkan/icd.d/MoltenVK_icd.json")
        XCTAssertEqual(Self.envValue("VK_ICD_FILENAMES"), "/opt/homebrew/etc/vulkan/icd.d/MoltenVK_icd.json")

        // When bundled MoltenVK_icd.json exists, resolver returns it and env helper overrides both vars.
        try Data("{}".utf8).write(to: icdFile)
        let resolved = resolveBundledVulkanICD(bundleResourceURL: tempDir)
        XCTAssertEqual(resolved, icdFile.path)

        let applied = applyBundledVulkanICD(bundleResourceURL: tempDir)
        XCTAssertEqual(applied, icdFile.path)
        XCTAssertEqual(Self.envValue("VK_DRIVER_FILES"), icdFile.path)
        XCTAssertEqual(Self.envValue("VK_ICD_FILENAMES"), icdFile.path)
    }

    @MainActor
    func testMenuTrackingNotificationsUpdateIsMenuOpen() {
        let router = KeyRouter()
        router.install()
        router.install()
        XCTAssertFalse(router.isMenuOpen)

        let menu = NSMenu(title: "Test")
        NotificationCenter.default.post(name: NSMenu.didBeginTrackingNotification, object: menu)
        RunLoop.main.run(until: Date().addingTimeInterval(0.02))
        XCTAssertTrue(router.isMenuOpen)

        NotificationCenter.default.post(name: NSMenu.didEndTrackingNotification, object: menu)
        RunLoop.main.run(until: Date().addingTimeInterval(0.02))
        XCTAssertFalse(router.isMenuOpen)

        NotificationCenter.default.post(name: NSMenu.didBeginTrackingNotification, object: menu)
        RunLoop.main.run(until: Date().addingTimeInterval(0.02))
        XCTAssertTrue(router.isMenuOpen)

        NotificationCenter.default.post(name: NSApplication.didResignActiveNotification, object: nil)
        RunLoop.main.run(until: Date().addingTimeInterval(0.02))
        XCTAssertFalse(router.isMenuOpen)

        router.uninstall()
    }

    // The keys that decide a finding, or take a decision back, act once however long they are
    // held; the keys that move, seek and step repeat.
    @MainActor
    func testHeldDecisionKeysDoNotRepeatWhileMovementKeysDo() {
        let once: [KeyAction] = [.accept, .reject, .clear, .undo]
        for action in once {
            XCTAssertFalse(KeyRouter.repeatsWhileHeld(action), "\(action)")
        }
        let repeating: [KeyAction] = [
            .nextFinding, .previousFinding, .pageUp, .pageDown, .nextEpisode, .previousEpisode,
            .seekBack5, .seekForward5, .seekBack1, .seekForward1, .previousFrame, .nextFrame,
        ]
        for action in repeating {
            XCTAssertTrue(KeyRouter.repeatsWhileHeld(action), "\(action)")
        }
    }

    private func makeKeyEvent(
        _ characters: String,
        ignoring: String? = nil,
        modifiers: NSEvent.ModifierFlags = [],
        keyCode: UInt16
    ) throws -> NSEvent {
        try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown,
                location: .zero,
                modifierFlags: modifiers,
                timestamp: 0,
                windowNumber: 0,
                context: nil,
                characters: characters,
                charactersIgnoringModifiers: ignoring ?? characters,
                isARepeat: false,
                keyCode: keyCode
            )
        )
    }

    private func scalarString(_ key: Int) -> String {
        String(UnicodeScalar(key)!)
    }

    private static func envValue(_ key: String) -> String? {
        guard let ptr = getenv(key) else {
            return nil
        }
        return String(cString: ptr)
    }

    private static func restoreEnv(_ key: String, to value: String?) {
        if let value {
            setenv(key, value, 1)
        } else {
            unsetenv(key)
        }
    }
}
