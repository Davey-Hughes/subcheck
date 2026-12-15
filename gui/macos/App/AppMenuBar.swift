import AppKit
import SubcheckCore

/// Builds and dynamically validates the native macOS `NSMenu` hierarchy matching `gui/qt/qml/Main.qml`.
@MainActor
final class AppMenuBar: NSObject, NSMenuDelegate, NSMenuItemValidation {
    struct Hooks {
        var mainWindow: () -> NSWindow? = { nil }
        var popOutWindow: () -> NSWindow? = { nil }
        var isVideoOut: () -> Bool = { false }
        var hasOpenSheet: () -> Bool = { false }
        var isSettingsKey: () -> Bool = { false }
        var isToolWindowKey: () -> Bool = { false }
        var isToolVideoKey: () -> Bool = { false }
        var toolVideoHasFile: () -> Bool = { false }
        var openCheckFolder: () -> Void = {}
        var openReviewPicker: () -> Void = {}
        var openApplyDialog: () -> Void = {}
        var openSettings: () -> Void = {}
        var focusFindBox: () -> Void = {}
        var popOutVideo: () -> Void = {}
        var popInVideo: () -> Void = {}
        var toolVideoPlayPause: () -> Void = {}
        var toolVideoSeek: (Int32) -> Void = { _ in }
        var toolVideoStepFrame: (Int) -> Void = { _ in }
        var toolVideoClose: () -> Void = {}
        var openEditWording: () -> Void = {}
        var acceptEditWording: () -> Void = {}
        var openCheckTiming: () -> Void = {}
        var openCheckAudioSync: () -> Void = {}
        var openPreviewRetime: () -> Void = {}
        var openExtractSubtitle: () -> Void = {}
        var openAsrModels: () -> Void = {}
        var openKeyboardShortcuts: () -> Void = {}
        var openLlmCosts: () -> Void = {}
    }

    let mainMenu = NSMenu(title: "MainMenu")
    let servicesMenu = NSMenu(title: "Services")
    let windowMenu = NSMenu(title: "Window")
    let helpMenu = NSMenu(title: "Help")

    private let bridge: SessionBridge
    private let settings: AppSettings
    private var hooks: Hooks

    private let editMenu = NSMenu(title: "Edit")
    private let viewMenu = NSMenu(title: "View")
    private let showMenu = NSMenu(title: "Show")
    private let rowsMenu = NSMenu(title: "Rows")
    private let findingMenu = NSMenu(title: "Finding")

    private var settingsItem: NSMenuItem!
    private var quitItem: NSMenuItem!

    private var checkFolderItem: NSMenuItem!
    private var openReviewItem: NSMenuItem!
    private var recheckEpisodeItem: NSMenuItem!
    private var applyFixesItem: NSMenuItem!
    private var previewFixesItem: NSMenuItem!
    private var cancelJobItem: NSMenuItem!
    private var closeItem: NSMenuItem!

    private var undoItem: NSMenuItem!
    private var copyItem: NSMenuItem!
    private var findItem: NSMenuItem!

    private var layoutListItem: NSMenuItem!
    private var layoutOneByOneItem: NSMenuItem!
    private var rowsCompactItem: NSMenuItem!
    private var rowsTwoLinesItem: NSMenuItem!
    private var rowsRichItem: NSMenuItem!
    private var noFindingsLastItem: NSMenuItem!
    private var switchViewItem: NSMenuItem!
    private var popOutVideoItem: NSMenuItem!

    private var acceptItem: NSMenuItem!
    private var rejectItem: NSMenuItem!
    private var editWordingItem: NSMenuItem!
    private var keepLineBreakItem: NSMenuItem!
    private var backToUndecidedItem: NSMenuItem!
    private var showInVideoItem: NSMenuItem!
    private var showEachEpisodeItem: NSMenuItem!
    private var nextEpisodeItem: NSMenuItem!
    private var previousEpisodeItem: NSMenuItem!

    private var playPauseItem: NSMenuItem!
    private var back5Item: NSMenuItem!
    private var forward5Item: NSMenuItem!
    private var back1Item: NSMenuItem!
    private var forward1Item: NSMenuItem!
    private var previousFrameItem: NSMenuItem!
    private var nextFrameItem: NSMenuItem!
    private var closeVideoItem: NSMenuItem!

    private var checkTimingItem: NSMenuItem!
    private var checkAudioSyncItem: NSMenuItem!
    private var previewRetimeItem: NSMenuItem!
    private var extractSubtitleItem: NSMenuItem!
    private var downloadAsrModelsItem: NSMenuItem!

    private var keyboardShortcutsItem: NSMenuItem!
    private var llmCostsItem: NSMenuItem!

    init(bridge: SessionBridge, settings: AppSettings, hooks: Hooks = Hooks()) {
        self.bridge = bridge
        self.settings = settings
        self.hooks = hooks
        super.init()
        buildMenuHierarchy()
    }

    func updateHooks(_ hooks: Hooks) {
        self.hooks = hooks
    }

    // MARK: - NSMenuDelegate

    func menuNeedsUpdate(_ menu: NSMenu) {
        if menu === editMenu {
            copyItem.title = textResponderForCopy() != nil ? "Copy" : "Copy Subtitle Line"
        } else if menu === viewMenu {
            layoutListItem.state = settings.layout == .list ? .on : .off
            layoutOneByOneItem.state = settings.layout == .oneByOne ? .on : .off
            noFindingsLastItem.state = settings.noFindingsLast ? .on : .off
            switchViewItem.title = bridge.switchLabel
            popOutVideoItem.state = hooks.isVideoOut() ? .on : .off
        } else if menu === showMenu {
            rebuildShowFilterItems()
        } else if menu === rowsMenu {
            rowsCompactItem.state = settings.rowStyle == .compact ? .on : .off
            rowsTwoLinesItem.state = settings.rowStyle == .twoLines ? .on : .off
            rowsRichItem.state = settings.rowStyle == .rich ? .on : .off
        } else if menu === findingMenu {
            showEachEpisodeItem.state = bridge.expanded ? .on : .off
        }
    }

    // MARK: - NSMenuItemValidation

    func validateMenuItem(_ menuItem: NSMenuItem) -> Bool {
        if menuItem === settingsItem {
            return !systemHasModal && bridge.fatalText.isEmpty
        }
        if menuItem === quitItem {
            return !systemHasModal
        }

        if menuItem === checkFolderItem {
            return keysToReview && bridge.canStartScan
        }
        if menuItem === openReviewItem {
            return keysToReview && !bridge.editing && !bridge.jobRunning
        }
        if menuItem === recheckEpisodeItem {
            return keysToReview && bridge.canRecheck
        }
        if menuItem === applyFixesItem {
            return keysToReview && bridge.canOpenApply
        }
        if menuItem === previewFixesItem {
            return keysToReview && bridge.canApply
        }
        if menuItem === cancelJobItem {
            return keysToReview && bridge.jobRunning && !bridge.jobCancelling
        }
        if menuItem === closeItem {
            return canHandleClose()
        }

        if menuItem === undoItem {
            if let text = textResponderForUndo() {
                return text.undoManager?.canUndo ?? false
            }
            return keysToReview && bridge.hasReview && !bridge.editing
        }
        if menuItem === copyItem {
            if let text = textResponderForCopy() {
                return text.selectedRange.length > 0
            }
            return keysToReview && bridge.hasReview && !bridge.showingEpisode && bridge.canCopy
        }
        if menuItem === findItem {
            return keysToReview && bridge.hasReview && !bridge.editing
        }

        if menuItem === layoutListItem || menuItem === layoutOneByOneItem
            || menuItem === rowsCompactItem || menuItem === rowsTwoLinesItem
            || menuItem === rowsRichItem || menuItem === switchViewItem {
            return keysToReview && bridge.hasReview
        }
        if menuItem.menu === showMenu {
            return keysToReview && bridge.hasReview
        }
        if menuItem === noFindingsLastItem {
            return !systemHasModal && !hooks.isSettingsKey()
        }
        if menuItem === popOutVideoItem {
            return keysToReview && canPopOut
        }

        if menuItem === acceptItem {
            return keysToReview && bridge.canAccept
        }
        if menuItem === rejectItem || menuItem === backToUndecidedItem {
            return keysToReview && bridge.canDecide
        }
        if menuItem === editWordingItem {
            return keysToReview && bridge.canDecide && bridge.canEdit
        }
        if menuItem === keepLineBreakItem {
            return keysToReview && bridge.canDecide && bridge.canPreviewLineBreak
        }
        if menuItem === showInVideoItem {
            return keysToReview && bridge.hasReview && !bridge.showingEpisode
        }
        if menuItem === showEachEpisodeItem {
            return keysToReview && bridge.hasReview && !bridge.showingEpisode && bridge.canExpand
        }
        if menuItem === nextEpisodeItem || menuItem === previousEpisodeItem {
            return keysToReview && bridge.hasReview
        }

        if menuItem === playPauseItem {
            return videoTargetsTool ? hooks.toolVideoHasFile() : (keysToReview && bridge.canPlayPause)
        }
        if menuItem === back5Item || menuItem === forward5Item
            || menuItem === back1Item || menuItem === forward1Item
            || menuItem === previousFrameItem || menuItem === nextFrameItem {
            return videoTargetsTool ? hooks.toolVideoHasFile() : (keysToReview && bridge.hasReview)
        }
        if menuItem === closeVideoItem {
            return videoTargetsTool ? true : (keysToReview && bridge.hasReview)
        }

        if menuItem === checkTimingItem || menuItem === checkAudioSyncItem || menuItem === previewRetimeItem {
            return !systemHasModal && !hooks.isSettingsKey() && bridge.fatalText.isEmpty
        }
        if menuItem === extractSubtitleItem {
            return keysToReview && !bridge.editing && bridge.fatalText.isEmpty
        }
        if menuItem === downloadAsrModelsItem {
            return keysToReview && bridge.fatalText.isEmpty
        }

        if menuItem === keyboardShortcutsItem || menuItem === llmCostsItem {
            return keysToReview
        }

        return true
    }

    // MARK: - Actions

    @objc private func openSettings(_ sender: Any?) {
        hooks.openSettings()
    }

    @objc private func handleQuit(_ sender: Any?) {
        bridge.quit()
    }

    @objc private func openCheckFolder(_ sender: Any?) {
        hooks.openCheckFolder()
    }

    @objc private func openReviewPicker(_ sender: Any?) {
        hooks.openReviewPicker()
    }

    @objc private func recheckEpisode(_ sender: Any?) {
        bridge.recheckCurrent()
    }

    @objc private func applyFixes(_ sender: Any?) {
        hooks.openApplyDialog()
    }

    @objc private func previewFixes(_ sender: Any?) {
        bridge.previewFixes(karaoke: settings.applyKaraoke)
    }

    @objc private func cancelJob(_ sender: Any?) {
        bridge.cancelJob()
    }

    @objc private func handleClose(_ sender: Any?) {
        guard !systemHasModal else {
            return
        }
        let key = NSApp.keyWindow
        let popOut = hooks.popOutWindow()
        if hooks.isVideoOut(), let popOut, key === popOut {
            hooks.popInVideo()
            return
        }
        if let main = hooks.mainWindow(), key === main {
            bridge.quit()
            return
        }
        key?.performClose(sender)
    }

    @objc private func handleUndo(_ sender: Any?) {
        if let text = textResponderForUndo() {
            text.undoManager?.undo()
            return
        }
        bridge.undo()
    }

    @objc private func handleCopy(_ sender: Any?) {
        if let text = textResponderForCopy() {
            NSApp.sendAction(#selector(NSText.copy(_:)), to: text, from: sender)
            return
        }
        guard let row = bridge.selected,
              bridge.canCopyAt(row),
              let entry = bridge.findings.entry(at: row)
        else {
            return
        }
        let pasteboard = NSPasteboard.general
        pasteboard.clearContents()
        pasteboard.setString(entry.original, forType: .string)
    }

    @objc private func focusFindBox(_ sender: Any?) {
        hooks.focusFindBox()
        if hooks.isVideoOut() {
            hooks.mainWindow()?.makeKeyAndOrderFront(nil)
        }
    }

    @objc private func selectListLayout(_ sender: Any?) {
        settings.layout = .list
    }

    @objc private func selectOneByOneLayout(_ sender: Any?) {
        settings.layout = .oneByOne
    }

    @objc private func selectFilter(_ sender: NSMenuItem) {
        if let filter = bridge.sidebar.filter(at: sender.tag) {
            bridge.setFilter(filter)
        }
    }

    @objc private func selectCompactRows(_ sender: Any?) {
        settings.rowStyle = .compact
    }

    @objc private func selectTwoLinesRows(_ sender: Any?) {
        settings.rowStyle = .twoLines
    }

    @objc private func selectRichRows(_ sender: Any?) {
        settings.rowStyle = .rich
    }

    @objc private func toggleNoFindingsLast(_ sender: Any?) {
        settings.noFindingsLast.toggle()
    }

    @objc private func switchView(_ sender: Any?) {
        bridge.switchView()
    }

    @objc private func togglePopOutVideo(_ sender: Any?) {
        if hooks.isVideoOut() {
            hooks.popInVideo()
        } else {
            hooks.popOutVideo()
        }
    }

    @objc private func acceptFinding(_ sender: Any?) {
        if bridge.editing {
            hooks.acceptEditWording()
        } else {
            bridge.accept()
        }
    }

    @objc private func rejectFinding(_ sender: Any?) {
        bridge.reject()
    }

    @objc private func editWording(_ sender: Any?) {
        hooks.openEditWording()
    }

    @objc private func keepLineBreak(_ sender: Any?) {
        bridge.previewLineBreak()
    }

    @objc private func backToUndecided(_ sender: Any?) {
        bridge.clear()
    }

    @objc private func showInVideo(_ sender: Any?) {
        bridge.play()
    }

    @objc private func showEachEpisode(_ sender: Any?) {
        bridge.toggle()
    }

    @objc private func nextEpisode(_ sender: Any?) {
        bridge.nextEpisode()
    }

    @objc private func previousEpisode(_ sender: Any?) {
        bridge.previousEpisode()
    }

    @objc private func playPause(_ sender: Any?) {
        if videoTargetsTool {
            hooks.toolVideoPlayPause()
        } else {
            bridge.playPause()
        }
    }

    @objc private func back5Seconds(_ sender: Any?) {
        if videoTargetsTool {
            hooks.toolVideoSeek(-5)
        } else {
            bridge.seek(seconds: -5)
        }
    }

    @objc private func forward5Seconds(_ sender: Any?) {
        if videoTargetsTool {
            hooks.toolVideoSeek(5)
        } else {
            bridge.seek(seconds: 5)
        }
    }

    @objc private func back1Second(_ sender: Any?) {
        if videoTargetsTool {
            hooks.toolVideoSeek(-1)
        } else {
            bridge.seek(seconds: -1)
        }
    }

    @objc private func forward1Second(_ sender: Any?) {
        if videoTargetsTool {
            hooks.toolVideoSeek(1)
        } else {
            bridge.seek(seconds: 1)
        }
    }

    @objc private func previousFrame(_ sender: Any?) {
        if videoTargetsTool {
            hooks.toolVideoStepFrame(-1)
        } else {
            bridge.previousFrame()
        }
    }

    @objc private func nextFrame(_ sender: Any?) {
        if videoTargetsTool {
            hooks.toolVideoStepFrame(1)
        } else {
            bridge.nextFrame()
        }
    }

    @objc private func closeVideo(_ sender: Any?) {
        if videoTargetsTool {
            hooks.toolVideoClose()
        } else {
            bridge.closePlayer()
        }
    }

    @objc private func openCheckTiming(_ sender: Any?) {
        hooks.openCheckTiming()
    }

    @objc private func openCheckAudioSync(_ sender: Any?) {
        hooks.openCheckAudioSync()
    }

    @objc private func openPreviewRetime(_ sender: Any?) {
        hooks.openPreviewRetime()
    }

    @objc private func openExtractSubtitle(_ sender: Any?) {
        hooks.openExtractSubtitle()
    }

    @objc private func openAsrModels(_ sender: Any?) {
        hooks.openAsrModels()
    }

    @objc private func openKeyboardShortcuts(_ sender: Any?) {
        hooks.openKeyboardShortcuts()
    }

    @objc private func openLlmCosts(_ sender: Any?) {
        hooks.openLlmCosts()
    }

    // MARK: - Validation Context

    private var systemHasModal: Bool {
        let main = hooks.mainWindow()
        let key = NSApp.keyWindow
        return (main?.attachedSheet != nil)
            || (key?.attachedSheet != nil)
            || (key?.sheetParent != nil)
            || (NSApp.modalWindow != nil)
            || NSApp.windows.contains { $0.isVisible && ($0.attachedSheet != nil || $0.sheetParent != nil) }
            || hooks.hasOpenSheet()
    }

    private var keysToReview: Bool {
        !systemHasModal && !hooks.isSettingsKey() && !hooks.isToolWindowKey() && !hooks.isToolVideoKey() && bridge.fatalText.isEmpty
    }

    private var videoTargetsTool: Bool {
        !systemHasModal && !hooks.isSettingsKey() && bridge.fatalText.isEmpty && hooks.isToolVideoKey()
    }

    private var canPopOut: Bool {
        bridge.hasReview && bridge.fatalText.isEmpty
    }

    private func canHandleClose() -> Bool {
        guard !systemHasModal else {
            return false
        }
        let key = NSApp.keyWindow
        if hooks.isSettingsKey() || hooks.isToolWindowKey() || hooks.isToolVideoKey() {
            return key?.styleMask.contains(.closable) ?? false
        }
        return keysToReview || !bridge.fatalText.isEmpty
    }

    private func textResponderForUndo() -> NSTextView? {
        guard let text = NSApp.keyWindow?.firstResponder as? NSTextView, text.isEditable else {
            return nil
        }
        return text
    }

    private func textResponderForCopy() -> NSText? {
        guard let text = NSApp.keyWindow?.firstResponder as? NSText else {
            return nil
        }
        if text.isEditable || text.selectedRange.length > 0 {
            return text
        }
        return nil
    }

    // MARK: - Menu Construction

    private func buildMenuHierarchy() {
        mainMenu.removeAllItems()
        mainMenu.addItem(buildAppMenu())
        mainMenu.addItem(buildFileMenu())
        mainMenu.addItem(buildEditMenu())
        mainMenu.addItem(buildViewMenu())
        mainMenu.addItem(buildFindingMenu())
        mainMenu.addItem(buildVideoMenu())
        mainMenu.addItem(buildToolsMenu())
        mainMenu.addItem(buildWindowMenu())
        mainMenu.addItem(buildHelpMenu())
    }

    private func buildAppMenu() -> NSMenuItem {
        let root = NSMenuItem(title: "Subcheck", action: nil, keyEquivalent: "")
        let menu = NSMenu(title: "Subcheck")

        let aboutItem = NSMenuItem(
            title: "About Subcheck",
            action: #selector(NSApplication.orderFrontStandardAboutPanel(_:)),
            keyEquivalent: ""
        )
        aboutItem.target = NSApp
        menu.addItem(aboutItem)

        menu.addItem(.separator())

        settingsItem = makeItem("Settings…", action: #selector(openSettings(_:)), key: ",", modifiers: [.command])
        menu.addItem(settingsItem)

        menu.addItem(.separator())

        let servicesItem = NSMenuItem(title: "Services", action: nil, keyEquivalent: "")
        servicesItem.submenu = servicesMenu
        menu.addItem(servicesItem)

        menu.addItem(.separator())

        let hideItem = NSMenuItem(
            title: "Hide Subcheck",
            action: #selector(NSApplication.hide(_:)),
            keyEquivalent: "h"
        )
        hideItem.keyEquivalentModifierMask = [.command]
        hideItem.target = NSApp
        menu.addItem(hideItem)

        let hideOthersItem = NSMenuItem(
            title: "Hide Others",
            action: #selector(NSApplication.hideOtherApplications(_:)),
            keyEquivalent: "h"
        )
        hideOthersItem.keyEquivalentModifierMask = [.command, .option]
        hideOthersItem.target = NSApp
        menu.addItem(hideOthersItem)

        let showAllItem = NSMenuItem(
            title: "Show All",
            action: #selector(NSApplication.unhideAllApplications(_:)),
            keyEquivalent: ""
        )
        showAllItem.target = NSApp
        menu.addItem(showAllItem)

        menu.addItem(.separator())

        quitItem = makeItem("Quit Subcheck", action: #selector(handleQuit(_:)), key: "q", modifiers: [.command])
        menu.addItem(quitItem)

        root.submenu = menu
        return root
    }

    private func buildFileMenu() -> NSMenuItem {
        let root = NSMenuItem(title: "File", action: nil, keyEquivalent: "")
        let menu = NSMenu(title: "File")

        checkFolderItem = makeItem("Check a Folder…", action: #selector(openCheckFolder(_:)), key: "n", modifiers: [.command])
        openReviewItem = makeItem("Open Review…", action: #selector(openReviewPicker(_:)), key: "o", modifiers: [.command])
        recheckEpisodeItem = makeItem("Check Episode Again…", action: #selector(recheckEpisode(_:)))
        applyFixesItem = makeItem("Apply Fixes…", action: #selector(applyFixes(_:)))
        previewFixesItem = makeItem("Preview Fixes", action: #selector(previewFixes(_:)))
        cancelJobItem = makeItem("Cancel Job", action: #selector(cancelJob(_:)))
        closeItem = makeItem("Close", action: #selector(handleClose(_:)), key: "w", modifiers: [.command])

        menu.addItem(checkFolderItem)
        menu.addItem(openReviewItem)
        menu.addItem(.separator())
        menu.addItem(recheckEpisodeItem)
        menu.addItem(applyFixesItem)
        menu.addItem(previewFixesItem)
        menu.addItem(cancelJobItem)
        menu.addItem(.separator())
        menu.addItem(closeItem)

        root.submenu = menu
        return root
    }

    private func buildEditMenu() -> NSMenuItem {
        let root = NSMenuItem(title: "Edit", action: nil, keyEquivalent: "")
        editMenu.delegate = self

        undoItem = makeItem("Undo", action: #selector(handleUndo(_:)), key: "z", modifiers: [.command])

        let cutItem = NSMenuItem(title: "Cut", action: #selector(NSText.cut(_:)), keyEquivalent: "x")
        cutItem.keyEquivalentModifierMask = [.command]

        copyItem = makeItem("Copy Subtitle Line", action: #selector(handleCopy(_:)), key: "c", modifiers: [.command])

        let pasteItem = NSMenuItem(title: "Paste", action: #selector(NSText.paste(_:)), keyEquivalent: "v")
        pasteItem.keyEquivalentModifierMask = [.command]

        let selectAllItem = NSMenuItem(title: "Select All", action: #selector(NSText.selectAll(_:)), keyEquivalent: "a")
        selectAllItem.keyEquivalentModifierMask = [.command]

        findItem = makeItem("Find…", action: #selector(focusFindBox(_:)), key: "f", modifiers: [.command])

        editMenu.addItem(undoItem)
        editMenu.addItem(.separator())
        editMenu.addItem(cutItem)
        editMenu.addItem(copyItem)
        editMenu.addItem(pasteItem)
        editMenu.addItem(selectAllItem)
        editMenu.addItem(.separator())
        editMenu.addItem(findItem)

        root.submenu = editMenu
        return root
    }

    private func buildViewMenu() -> NSMenuItem {
        let root = NSMenuItem(title: "View", action: nil, keyEquivalent: "")
        viewMenu.delegate = self
        showMenu.delegate = self
        rowsMenu.delegate = self

        layoutListItem = makeItem("List", action: #selector(selectListLayout(_:)), key: "1", modifiers: [.command])
        layoutOneByOneItem = makeItem("One by One", action: #selector(selectOneByOneLayout(_:)), key: "2", modifiers: [.command])

        let showRoot = NSMenuItem(title: "Show", action: nil, keyEquivalent: "")
        showRoot.submenu = showMenu
        rebuildShowFilterItems()

        let rowsRoot = NSMenuItem(title: "Rows", action: nil, keyEquivalent: "")
        rowsCompactItem = makeItem("Compact", action: #selector(selectCompactRows(_:)))
        rowsTwoLinesItem = makeItem("Two Lines", action: #selector(selectTwoLinesRows(_:)))
        rowsRichItem = makeItem("Rich", action: #selector(selectRichRows(_:)))
        rowsMenu.addItem(rowsCompactItem)
        rowsMenu.addItem(rowsTwoLinesItem)
        rowsMenu.addItem(rowsRichItem)
        rowsRoot.submenu = rowsMenu

        noFindingsLastItem = makeItem("Episodes Without Findings Last", action: #selector(toggleNoFindingsLast(_:)))
        switchViewItem = makeItem(bridge.switchLabel, action: #selector(switchView(_:)))
        popOutVideoItem = makeItem("Pop Out Video", action: #selector(togglePopOutVideo(_:)))

        viewMenu.addItem(layoutListItem)
        viewMenu.addItem(layoutOneByOneItem)
        viewMenu.addItem(.separator())
        viewMenu.addItem(showRoot)
        viewMenu.addItem(rowsRoot)
        viewMenu.addItem(noFindingsLastItem)
        viewMenu.addItem(switchViewItem)
        viewMenu.addItem(popOutVideoItem)

        root.submenu = viewMenu
        return root
    }

    private func buildFindingMenu() -> NSMenuItem {
        let root = NSMenuItem(title: "Finding", action: nil, keyEquivalent: "")
        findingMenu.delegate = self

        acceptItem = makeItem("Accept", action: #selector(acceptFinding(_:)))
        rejectItem = makeItem("Reject", action: #selector(rejectFinding(_:)))
        editWordingItem = makeItem("Edit Wording…", action: #selector(editWording(_:)))
        keepLineBreakItem = makeItem("Keep the line break…", action: #selector(keepLineBreak(_:)))
        backToUndecidedItem = makeItem("Back to Undecided", action: #selector(backToUndecided(_:)))

        showInVideoItem = makeItem("Show in Video", action: #selector(showInVideo(_:)))
        showEachEpisodeItem = makeItem("Show Each Episode", action: #selector(showEachEpisode(_:)))

        nextEpisodeItem = makeItem("Next Episode", action: #selector(nextEpisode(_:)))
        previousEpisodeItem = makeItem("Previous Episode", action: #selector(previousEpisode(_:)))

        findingMenu.addItem(acceptItem)
        findingMenu.addItem(rejectItem)
        findingMenu.addItem(editWordingItem)
        findingMenu.addItem(keepLineBreakItem)
        findingMenu.addItem(backToUndecidedItem)
        findingMenu.addItem(.separator())
        findingMenu.addItem(showInVideoItem)
        findingMenu.addItem(showEachEpisodeItem)
        findingMenu.addItem(.separator())
        findingMenu.addItem(nextEpisodeItem)
        findingMenu.addItem(previousEpisodeItem)

        root.submenu = findingMenu
        return root
    }

    private func buildVideoMenu() -> NSMenuItem {
        let root = NSMenuItem(title: "Video", action: nil, keyEquivalent: "")
        let menu = NSMenu(title: "Video")

        playPauseItem = makeItem("Play/Pause", action: #selector(playPause(_:)))
        back5Item = makeItem("Back 5 s", action: #selector(back5Seconds(_:)))
        forward5Item = makeItem("Forward 5 s", action: #selector(forward5Seconds(_:)))
        back1Item = makeItem("Back 1 s", action: #selector(back1Second(_:)))
        forward1Item = makeItem("Forward 1 s", action: #selector(forward1Second(_:)))
        previousFrameItem = makeItem("Previous Frame", action: #selector(previousFrame(_:)))
        nextFrameItem = makeItem("Next Frame", action: #selector(nextFrame(_:)))
        closeVideoItem = makeItem("Close Video", action: #selector(closeVideo(_:)))

        menu.addItem(playPauseItem)
        menu.addItem(back5Item)
        menu.addItem(forward5Item)
        menu.addItem(back1Item)
        menu.addItem(forward1Item)
        menu.addItem(previousFrameItem)
        menu.addItem(nextFrameItem)
        menu.addItem(.separator())
        menu.addItem(closeVideoItem)

        root.submenu = menu
        return root
    }

    private func buildToolsMenu() -> NSMenuItem {
        let root = NSMenuItem(title: "Tools", action: nil, keyEquivalent: "")
        let menu = NSMenu(title: "Tools")

        checkTimingItem = makeItem("Check Timing…", action: #selector(openCheckTiming(_:)))
        checkAudioSyncItem = makeItem("Check Audio Sync…", action: #selector(openCheckAudioSync(_:)))
        previewRetimeItem = makeItem("Preview ASR Retime…", action: #selector(openPreviewRetime(_:)))
        extractSubtitleItem = makeItem("Extract Subtitle Track…", action: #selector(openExtractSubtitle(_:)))
        downloadAsrModelsItem = makeItem("Download ASR Models…", action: #selector(openAsrModels(_:)))

        menu.addItem(checkTimingItem)
        menu.addItem(checkAudioSyncItem)
        menu.addItem(previewRetimeItem)
        menu.addItem(.separator())
        menu.addItem(extractSubtitleItem)
        menu.addItem(.separator())
        menu.addItem(downloadAsrModelsItem)

        root.submenu = menu
        return root
    }

    private func buildWindowMenu() -> NSMenuItem {
        let root = NSMenuItem(title: "Window", action: nil, keyEquivalent: "")

        let minimizeItem = NSMenuItem(title: "Minimize", action: #selector(NSWindow.performMiniaturize(_:)), keyEquivalent: "m")
        minimizeItem.keyEquivalentModifierMask = [.command]

        let zoomItem = NSMenuItem(title: "Zoom", action: #selector(NSWindow.performZoom(_:)), keyEquivalent: "")

        let frontItem = NSMenuItem(title: "Bring All to Front", action: #selector(NSApplication.arrangeInFront(_:)), keyEquivalent: "")
        frontItem.target = NSApp

        windowMenu.addItem(minimizeItem)
        windowMenu.addItem(zoomItem)
        windowMenu.addItem(.separator())
        windowMenu.addItem(frontItem)

        root.submenu = windowMenu
        return root
    }

    private func buildHelpMenu() -> NSMenuItem {
        let root = NSMenuItem(title: "Help", action: nil, keyEquivalent: "")

        keyboardShortcutsItem = makeItem("Keyboard Shortcuts", action: #selector(openKeyboardShortcuts(_:)))
        llmCostsItem = makeItem("LLM Costs", action: #selector(openLlmCosts(_:)))

        helpMenu.addItem(keyboardShortcutsItem)
        helpMenu.addItem(llmCostsItem)

        root.submenu = helpMenu
        return root
    }

    private func rebuildShowFilterItems() {
        showMenu.removeAllItems()
        for (index, item) in bridge.sidebar.filters.enumerated() {
            let menuItem = makeItem(item.label, action: #selector(selectFilter(_:)))
            menuItem.tag = index
            menuItem.state = item.isCurrent ? .on : .off
            showMenu.addItem(menuItem)
        }
    }

    private func makeItem(
        _ title: String,
        action: Selector,
        key: String = "",
        modifiers: NSEvent.ModifierFlags = []
    ) -> NSMenuItem {
        let item = NSMenuItem(title: title, action: action, keyEquivalent: key)
        item.keyEquivalentModifierMask = modifiers
        item.target = self
        return item
    }
}
