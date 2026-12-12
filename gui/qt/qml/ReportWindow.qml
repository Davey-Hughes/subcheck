// Reusable non-modal Master-Detail tool report window for standalone diagnostic tools. Provides
// target management, an options slot, progress bar, All / Issues only filter, export actions,
// resizable SplitView with J/K/Up/Down selectable-row navigation, and a status/notices footer.
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls
import QtQuick.Dialogs
import QtQuick.Layouts
import Subcheck

ApplicationWindow {
    id: win

    required property SessionBridge sessionBridge
    required property WindowSettings settings
    required property ApplicationWindow parentWindow

    property string toolKey: "timing"
    property string toolTitle: ""
    property string blockedMessage: ""
    property list<string> targets: []
    property bool running: false
    property bool cancelling: false
    property int doneCount: 0
    property int totalCount: 0
    property string statusText: ""
    property string summaryText: ""
    property list<string> warnings: []
    property list<string> errors: []
    property bool issuesOnly: false
    property int totalSelectableCount: 0
    property int issueSelectableCount: 0
    property bool canCopyCommands: false
    property string copyCommandsLabel: qsTr("Copy All --sync")
    property bool hasReportOutput: false
    property var rowsModel: null
    property int selectedRow: -1
    property string defaultReportFilename: "report.txt"
    property Component optionsContent: null
    property Component rowDelegate: null
    property Component inspectorContent: null

    property bool copied: false
    property bool diagnosticsOpen: false

    readonly property bool darkPalette: win.palette.window.hslLightness < 0.5
    readonly property color separator: Qt.alpha(win.palette.windowText, 0.2)
    readonly property int diagnosticCount: win.warnings.length + win.errors.length

    signal addPathsAsked(list<string> paths)
    signal removeTargetAsked(int index)
    signal clearTargetsAsked
    signal runAsked
    signal cancelAsked
    signal issuesOnlyToggled(bool issuesOnly)
    signal selectRowAsked(int row)
    signal stepSelectionAsked(int delta)
    signal copyCommandsAsked
    signal copyTextAsked
    signal saveReportAsked(url fileUrl)
    signal dismissed

    function parentDirectory(filePath: string): string {
        const slash = Math.max(filePath.lastIndexOf("/"), filePath.lastIndexOf("\\"));
        if (slash > 0) {
            return filePath.slice(0, slash);
        }
        return slash === 0 ? "/" : "";
    }

    function showCopied() {
        win.copied = true;
        copiedTimer.restart();
    }

    function focusList() {
        reportList.forceActiveFocus();
    }

    function prepareSaveDialog() {
        const folder = win.settings.lastToolFolderUrl();
        savePicker.currentFolder = folder;
        const filename = win.defaultReportFilename.trim();
        if (filename.length > 0) {
            const base = String(folder);
            const prefix = base.endsWith("/") ? base : (base + "/");
            savePicker.selectedFile = prefix + encodeURIComponent(filename);
        } else {
            savePicker.selectedFile = "";
        }
    }

    function openSaveReportDialog() {
        win.prepareSaveDialog();
        savePicker.open();
    }

    flags: Qt.Window
    modality: Qt.NonModal
    transientParent: null
    visible: false
    minimumWidth: 760
    minimumHeight: 460
    font.pointSize: win.settings.windowTextSize
    title: win.toolTitle

    onClosing: close => {
        copiedTimer.stop();
        win.copied = false;
        win.dismissed();
        win.settings.keepReportWindow(win.toolKey);
    }

    onSelectedRowChanged: {
        const view = inspectorScroll.contentItem as Flickable;
        if (view) {
            view.contentY = view.originY;
        }
        Qt.callLater(() => {
            if (win.selectedRow >= 0 && win.selectedRow < reportList.count) {
                reportList.ensurePolished();
                reportList.positionViewAtIndex(win.selectedRow, ListView.Contain);
            }
        });
    }

    onDiagnosticCountChanged: {
        if (win.diagnosticCount === 0) {
            win.diagnosticsOpen = false;
        }
    }

    Shortcut {
        enabled: win.visible
        sequence: "Ctrl+W"
        onActivated: win.close()
    }
    Shortcut {
        enabled: win.visible && reportList.count > 0
                 && !(win.activeFocusItem as TextInput)
                 && !(win.activeFocusItem as TextEdit)
        sequences: ["J", "Down"]
        onActivated: win.stepSelectionAsked(1)
    }
    Shortcut {
        enabled: win.visible && reportList.count > 0
                 && !(win.activeFocusItem as TextInput)
                 && !(win.activeFocusItem as TextEdit)
        sequences: ["K", "Up"]
        onActivated: win.stepSelectionAsked(-1)
    }

    Timer {
        id: copiedTimer

        interval: 2500
        repeat: false
        onTriggered: win.copied = false
    }

    FolderDialog {
        id: folderPicker

        title: qsTr("Add Folder")
        onAccepted: {
            const local = win.sessionBridge.urlToLocalPath(folderPicker.selectedFolder);
            if (local.length > 0) {
                win.addPathsAsked([local]);
                win.settings.lastToolDir = local;
            }
        }
    }

    FileDialog {
        id: filesPicker

        title: qsTr("Add MKV Files")
        fileMode: FileDialog.OpenFiles
        nameFilters: [qsTr("Matroska video (*.mkv *.MKV)")]
        onAccepted: {
            const localPaths = win.sessionBridge.urlsToLocalPaths(filesPicker.selectedFiles);
            if (localPaths.length > 0) {
                win.addPathsAsked(localPaths);
                const parentDir = win.parentDirectory(localPaths[0]);
                if (parentDir.length > 0) {
                    win.settings.lastToolDir = parentDir;
                }
            }
        }
    }

    FileDialog {
        id: savePicker

        objectName: "reportSavePicker"
        title: qsTr("Save Report")
        fileMode: FileDialog.SaveFile
        nameFilters: [qsTr("Text files (*.txt)"), qsTr("All files (*)")]
        onAccepted: {
            const local = win.sessionBridge.urlToLocalPath(savePicker.selectedFile);
            if (local.length > 0) {
                const parentDir = win.parentDirectory(local);
                if (parentDir.length > 0) {
                    win.settings.lastToolDir = parentDir;
                }
            }
            win.saveReportAsked(savePicker.selectedFile);
        }
    }

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        Control {
            Layout.fillWidth: true
            leftPadding: 10
            rightPadding: 10
            topPadding: 8
            bottomPadding: 8

            contentItem: ColumnLayout {
                spacing: 8

                RowLayout {
                    spacing: 8
                    Layout.fillWidth: true

                    Flow {
                        id: topControlsFlow

                        spacing: 8
                        Layout.fillWidth: true
                        Layout.minimumWidth: 0

                        Button {
                            id: addFolderButton

                            objectName: "reportAddFolder"
                            text: qsTr("Add Folder…")
                            enabled: !win.running
                            onClicked: {
                                folderPicker.currentFolder = win.settings.lastToolFolderUrl();
                                folderPicker.open();
                            }
                        }
                        Button {
                            id: addFilesButton

                            objectName: "reportAddFiles"
                            text: qsTr("Add Files…")
                            enabled: !win.running
                            onClicked: {
                                filesPicker.currentFolder = win.settings.lastToolFolderUrl();
                                filesPicker.open();
                            }
                        }
                        Button {
                            id: clearTargetsButton

                            objectName: "reportClearTargets"
                            text: qsTr("Clear")
                            enabled: !win.running && win.targets.length > 0
                            onClicked: win.clearTargetsAsked()
                        }
                        Loader {
                            id: optionsLoader

                            objectName: "reportOptionsLoader"
                            active: win.optionsContent !== null
                            visible: active
                            sourceComponent: win.optionsContent
                            width: {
                                const loaded = optionsLoader.item as Item;
                                if (!optionsLoader.active || !loaded) {
                                    return 0;
                                }
                                return Math.min(Math.max(Math.ceil(loaded.implicitWidth), 140),
                                                Math.max(140, Math.floor(topControlsFlow.width)));
                            }
                        }
                    }
                    Button {
                        id: runButton

                        objectName: "reportRunButton"
                        text: win.running
                              ? (win.cancelling ? qsTr("Cancelling…") : qsTr("Cancel"))
                              : qsTr("Run")
                        highlighted: !win.running
                        enabled: win.running
                                 ? !win.cancelling
                                 : (win.targets.length > 0 && win.blockedMessage === "")
                        Layout.alignment: Qt.AlignTop
                        onClicked: win.running ? win.cancelAsked() : win.runAsked()
                    }
                }

                ScrollView {
                    id: targetsScroll

                    visible: win.targets.length > 0
                    clip: true
                    contentWidth: availableWidth
                    implicitHeight: Math.min(targetsFlow.implicitHeight, 84)
                    Layout.fillWidth: true

                    Flow {
                        id: targetsFlow

                        width: targetsScroll.availableWidth
                        spacing: 6

                        Repeater {
                            model: win.targets

                            delegate: Rectangle {
                                id: chip

                                required property int index
                                required property string modelData

                                objectName: "reportTargetChip" + chip.index
                                radius: 4
                                color: Qt.alpha(win.palette.windowText, 0.06)
                                border.color: win.separator
                                border.width: 1
                                implicitWidth: Math.min(targetsFlow.width,
                                                        chipRow.implicitWidth + 10)
                                implicitHeight: chipRow.implicitHeight + 4

                                RowLayout {
                                    id: chipRow

                                    anchors.fill: parent
                                    anchors.leftMargin: 6
                                    anchors.rightMargin: 2
                                    spacing: 2

                                    Label {
                                        objectName: "reportTargetLabel" + chip.index
                                        text: chip.modelData
                                        textFormat: Text.PlainText
                                        elide: Text.ElideMiddle
                                        Layout.maximumWidth: Math.max(120, targetsFlow.width - 44)
                                    }
                                    ToolButton {
                                        objectName: "reportTargetRemove" + chip.index
                                        text: "×"
                                        enabled: !win.running
                                        focusPolicy: Qt.NoFocus
                                        Accessible.name: qsTr("Remove %1").arg(chip.modelData)
                                        onClicked: win.removeTargetAsked(chip.index)
                                    }
                                }

                                HoverHandler {
                                    id: chipHover
                                }
                                ToolTip {
                                    id: chipTip

                                    text: chip.modelData
                                    visible: chipHover.hovered && chip.modelData !== ""
                                    delay: 400

                                    contentItem: Text {
                                        text: chipTip.text
                                        textFormat: Text.PlainText
                                        font: chipTip.font
                                        color: chipTip.palette.toolTipText
                                        wrapMode: Text.Wrap
                                    }
                                }
                            }
                        }
                    }
                }

                Label {
                    visible: win.targets.length === 0
                    text: qsTr("Add folders or MKV files to check.")
                    textFormat: Text.PlainText
                    opacity: 0.7
                    wrapMode: Text.Wrap
                    Layout.fillWidth: true
                }

                RowLayout {
                    visible: win.running
                    spacing: 8
                    Layout.fillWidth: true

                    ProgressBar {
                        id: progressBar

                        objectName: "reportProgress"
                        indeterminate: win.totalCount <= 0
                        from: 0
                        to: Math.max(1, win.totalCount)
                        value: win.doneCount
                        Layout.fillWidth: true
                    }
                    Label {
                        text: win.totalCount > 0
                              ? qsTr("%1 / %2 files").arg(win.doneCount).arg(win.totalCount)
                              : qsTr("Discovering…")
                        textFormat: Text.PlainText
                    }
                }
            }
        }

        Rectangle {
            color: win.separator
            implicitHeight: 1
            Layout.fillWidth: true
        }

        Control {
            Layout.fillWidth: true
            leftPadding: 10
            rightPadding: 10
            topPadding: 6
            bottomPadding: 6

            contentItem: Flow {
                id: actionsFlow

                spacing: 8

                RowLayout {
                    id: filterRow

                    spacing: 4

                    Button {
                        id: allFilterButton

                        objectName: "reportFilterAll"
                        text: win.totalSelectableCount > 0
                              ? qsTr("All (%1)").arg(win.totalSelectableCount)
                              : qsTr("All")
                        checkable: true
                        checked: !win.issuesOnly
                        focusPolicy: Qt.NoFocus
                        onClicked: {
                            allFilterButton.checked = Qt.binding(() => !win.issuesOnly);
                            win.issuesOnlyToggled(false);
                        }
                    }
                    Button {
                        id: issuesFilterButton

                        objectName: "reportFilterIssues"
                        text: win.issueSelectableCount > 0
                              ? qsTr("Issues only (%1)").arg(win.issueSelectableCount)
                              : qsTr("Issues only")
                        checkable: true
                        checked: win.issuesOnly
                        focusPolicy: Qt.NoFocus
                        onClicked: {
                            issuesFilterButton.checked = Qt.binding(() => win.issuesOnly);
                            win.issuesOnlyToggled(true);
                        }
                    }
                }

                Label {
                    id: summaryLabel

                    objectName: "reportSummary"
                    text: win.summaryText
                    textFormat: Text.PlainText
                    opacity: 0.8
                    elide: Text.ElideRight
                    height: filterRow.height
                    verticalAlignment: Text.AlignVCenter
                    width: {
                        const used = filterRow.implicitWidth
                                     + (copyCommandsButton.visible
                                        ? copyCommandsButton.implicitWidth + 8 : 0)
                                     + copyTextButton.implicitWidth
                                     + saveReportButton.implicitWidth
                                     + (win.copied ? copiedLabel.implicitWidth + 8 : 0) + 40;
                        const spare = actionsFlow.width - used;
                        return spare >= 120 ? spare : Math.min(implicitWidth, actionsFlow.width);
                    }
                }

                Label {
                    id: copiedLabel

                    objectName: "reportCopiedLabel"
                    visible: win.copied
                    height: filterRow.height
                    verticalAlignment: Text.AlignVCenter
                    text: qsTr("Copied")
                    textFormat: Text.PlainText
                    opacity: 0.85
                }

                Button {
                    id: copyCommandsButton

                    objectName: "reportCopyCommands"
                    visible: win.copyCommandsLabel !== ""
                    text: win.copyCommandsLabel
                    enabled: win.canCopyCommands
                    focusPolicy: Qt.NoFocus
                    onClicked: {
                        win.copyCommandsAsked();
                        win.showCopied();
                    }
                }

                Button {
                    id: copyTextButton

                    objectName: "reportCopyText"
                    text: qsTr("Copy Text")
                    enabled: win.hasReportOutput
                    focusPolicy: Qt.NoFocus
                    onClicked: {
                        win.copyTextAsked();
                        win.showCopied();
                    }
                }

                Button {
                    id: saveReportButton

                    objectName: "reportSaveReport"
                    text: qsTr("Save Report…")
                    enabled: win.hasReportOutput
                    focusPolicy: Qt.NoFocus
                    onClicked: win.openSaveReportDialog()
                }
            }
        }

        Rectangle {
            color: win.separator
            implicitHeight: 1
            Layout.fillWidth: true
        }

        Control {
            id: blockedBanner

            objectName: "reportBlockedBanner"
            visible: win.blockedMessage !== ""
            leftPadding: 10
            rightPadding: 10
            topPadding: 8
            bottomPadding: 8
            Layout.fillWidth: true

            background: Rectangle {
                color: Qt.alpha(win.darkPalette ? "#e3b341" : "#9a6700",
                                win.darkPalette ? 0.16 : 0.12)
            }

            contentItem: Label {
                id: blockedBannerLabel

                objectName: "reportBlockedBannerText"
                text: win.blockedMessage
                textFormat: Text.PlainText
                color: win.palette.windowText
                wrapMode: Text.Wrap
            }
        }

        Rectangle {
            visible: blockedBanner.visible
            color: win.separator
            implicitHeight: 1
            Layout.fillWidth: true
        }

        SplitView {
            id: split

            objectName: "reportSplit"
            orientation: Qt.Horizontal
            Layout.fillWidth: true
            Layout.fillHeight: true

            handle: Rectangle {
                id: splitHandle

                readonly property bool active: splitGrip.hovered || SplitHandle.pressed

                implicitWidth: 1
                color: splitHandle.active ? win.palette.highlight : win.separator
                containmentMask: splitGripArea

                Item {
                    id: splitGripArea

                    x: -6
                    width: splitHandle.width + 12
                    height: splitHandle.height

                    HoverHandler {
                        id: splitGrip

                        cursorShape: Qt.SplitHCursor
                    }
                }
            }

            onResizingChanged: {
                if (!split.resizing) {
                    win.settings.reportListWidth = Math.round(listPane.SplitView.preferredWidth);
                }
            }

            Item {
                id: listPane

                SplitView.preferredWidth: win.settings.reportListWidth
                SplitView.minimumWidth: 260
                SplitView.maximumWidth: Math.max(260, split.width - 361)

                ListView {
                    id: reportList

                    objectName: "reportList"
                    anchors.fill: parent
                    clip: true
                    boundsBehavior: Flickable.StopAtBounds
                    model: win.rowsModel
                    currentIndex: win.selectedRow
                    keyNavigationEnabled: false
                    highlightMoveDuration: 0
                    highlightResizeDuration: 0
                    ScrollBar.vertical: ListScrollBar {
                        id: reportListBar
                    }
                    highlight: Rectangle {
                        width: reportList.width - reportListBar.room
                        color: Qt.alpha(win.palette.highlight, 0.3)
                        border.color: win.palette.highlight
                        border.width: 1
                    }

                    delegate: Item {
                        id: listRow

                        required property int index
                        required property var model
                        required property bool isHeader
                        required property bool isError
                        required property bool isEmptyFile
                        required property string label
                        required property string truncatedWarning
                        required property int trackCount
                        required property int issueCount
                        required property string emptyBadge

                        width: reportList.width - reportListBar.room
                        implicitHeight: listRow.isHeader
                                        ? headerBox.implicitHeight
                                        : Math.max(1, rowLoader.implicitHeight)

                        TapHandler {
                            enabled: !listRow.isHeader
                            longPressThreshold: 0
                            onTapped: {
                                reportList.forceActiveFocus();
                                win.selectRowAsked(listRow.index);
                            }
                        }

                        ColumnLayout {
                            id: headerBox

                            objectName: "reportHeader" + listRow.index
                            visible: listRow.isHeader
                            anchors.left: parent.left
                            anchors.right: parent.right
                            spacing: 0

                            Rectangle {
                                visible: listRow.index > 0
                                color: win.separator
                                implicitHeight: 1
                                Layout.fillWidth: true
                            }

                            Rectangle {
                                color: Qt.alpha(win.palette.windowText, 0.05)
                                implicitHeight: headerRow.implicitHeight + 10
                                Layout.fillWidth: true

                                RowLayout {
                                    id: headerRow

                                    anchors.fill: parent
                                    anchors.leftMargin: 8
                                    anchors.rightMargin: 8
                                    spacing: 6

                                    Label {
                                        text: listRow.label
                                        textFormat: Text.PlainText
                                        font.bold: true
                                        elide: Text.ElideMiddle
                                        Layout.fillWidth: true
                                    }

                                    Rectangle {
                                        id: truncBadge

                                        readonly property color warningTone:
                                            win.darkPalette ? "#e3b341" : "#9a6700"

                                        visible: listRow.truncatedWarning !== ""
                                        radius: 3
                                        color: Qt.alpha(truncBadge.warningTone,
                                                        win.darkPalette ? 0.24 : 0.16)
                                        border.color: Qt.alpha(truncBadge.warningTone, 0.5)
                                        border.width: 1
                                        implicitWidth: truncLabel.implicitWidth + 8
                                        implicitHeight: truncLabel.implicitHeight + 2

                                        Label {
                                            id: truncLabel

                                            anchors.centerIn: parent
                                            text: qsTr("truncated")
                                            textFormat: Text.PlainText
                                            color: truncBadge.warningTone
                                            font.pointSize: Math.max(6, win.font.pointSize - 1)
                                        }
                                    }

                                    Label {
                                        objectName: "reportHeaderBadge"
                                        text: {
                                            if (listRow.isError) {
                                                return qsTr("error");
                                            }
                                            if (listRow.isEmptyFile) {
                                                return listRow.emptyBadge !== ""
                                                       ? listRow.emptyBadge
                                                       : qsTr("0 tracks");
                                            }
                                            if (listRow.issueCount > 0) {
                                                return listRow.issueCount === 1
                                                       ? qsTr("1 issue")
                                                       : qsTr("%1 issues").arg(listRow.issueCount);
                                            }
                                            return listRow.trackCount === 1
                                                   ? qsTr("1 track")
                                                   : qsTr("%1 tracks").arg(listRow.trackCount);
                                        }
                                        textFormat: Text.PlainText
                                        opacity: 0.7
                                    }
                                }
                            }
                        }

                        Loader {
                            id: rowLoader

                            active: !listRow.isHeader
                            visible: active
                            width: listRow.width
                            sourceComponent: win.rowDelegate

                            Binding {
                                target: rowLoader.item
                                property: "rowModel"
                                value: listRow.model
                                when: rowLoader.item !== null
                            }
                            Binding {
                                target: rowLoader.item
                                property: "rowIndex"
                                value: listRow.index
                                when: rowLoader.item !== null
                            }
                            Binding {
                                target: rowLoader.item
                                property: "selected"
                                value: listRow.index === win.selectedRow
                                when: rowLoader.item !== null
                            }
                        }
                    }

                    Label {
                        anchors.centerIn: parent
                        width: Math.max(0, reportList.width - 24)
                        visible: reportList.count === 0
                        text: win.running
                              ? qsTr("Checking files…")
                              : (win.issuesOnly && win.totalSelectableCount > 0
                                 ? qsTr("No issues found.")
                                 : qsTr("Run a check to inspect files."))
                        textFormat: Text.PlainText
                        horizontalAlignment: Text.AlignHCenter
                        opacity: 0.7
                        wrapMode: Text.Wrap
                    }
                }
            }

            ScrollView {
                id: inspectorScroll

                objectName: "reportInspectorScroll"
                SplitView.fillWidth: true
                SplitView.minimumWidth: 360
                clip: true
                contentWidth: availableWidth
                contentHeight: inspectorLoader.implicitHeight
                ScrollBar.vertical: ListScrollBar {
                    id: inspectorBar
                }

                Loader {
                    id: inspectorLoader

                    objectName: "reportInspectorLoader"
                    width: Math.max(0, inspectorScroll.availableWidth - inspectorBar.room)
                    sourceComponent: win.inspectorContent
                }
            }
        }

        ColumnLayout {
            visible: win.diagnosticsOpen && win.diagnosticCount > 0
            spacing: 0
            Layout.fillWidth: true

            Rectangle {
                color: win.separator
                implicitHeight: 1
                Layout.fillWidth: true
            }

            ScrollView {
                clip: true
                contentWidth: availableWidth
                implicitHeight: Math.min(diagBody.implicitHeight + 12, 140)
                Layout.fillWidth: true

                ColumnLayout {
                    id: diagBody

                    x: 10
                    y: 6
                    width: Math.max(0, parent.width - 20)
                    spacing: 4

                    Repeater {
                        model: win.errors

                        Label {
                            required property string modelData

                            text: qsTr("Error: %1").arg(modelData)
                            textFormat: Text.PlainText
                            wrapMode: Text.Wrap
                            Layout.fillWidth: true
                        }
                    }
                    Repeater {
                        model: win.warnings

                        Label {
                            required property string modelData

                            text: qsTr("Warning: %1").arg(modelData)
                            textFormat: Text.PlainText
                            opacity: 0.8
                            wrapMode: Text.Wrap
                            Layout.fillWidth: true
                        }
                    }
                }
            }
        }
    }

    footer: Control {
        leftPadding: 0
        rightPadding: 0
        topPadding: 0
        bottomPadding: 0

        contentItem: ColumnLayout {
            spacing: 0

            Rectangle {
                color: win.separator
                implicitHeight: 1
                Layout.fillWidth: true
            }

            RowLayout {
                spacing: 8
                Layout.fillWidth: true

                Label {
                    id: statusLine

                    objectName: "reportStatusText"
                    padding: 4
                    leftPadding: 10
                    elide: Text.ElideRight
                    text: win.statusText
                    textFormat: Text.PlainText
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                }

                ToolButton {
                    visible: win.diagnosticCount > 0
                    text: (win.diagnosticsOpen ? "▾ " : "▸ ")
                          + (win.diagnosticCount === 1
                             ? qsTr("1 notice")
                             : qsTr("%1 notices").arg(win.diagnosticCount))
                    focusPolicy: Qt.NoFocus
                    Layout.rightMargin: 6
                    onClicked: win.diagnosticsOpen = !win.diagnosticsOpen
                }
            }
        }
    }
}
