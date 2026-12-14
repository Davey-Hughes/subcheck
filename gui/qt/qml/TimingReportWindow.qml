// Standalone Check Timing… tool window instantiating the reusable ReportWindow shell and
// TimingReportBridge: seeds targets from the active review when opened idle and empty, renders
// palette-aware verdict pills, and displays structured cuts, sync command, stretches, notes,
// style offset breakdown, and wide scan peaks in the Master-Detail inspector.
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import Subcheck

ReportWindow {
    id: win

    signal showInVideo(string file, double atMs, bool exactFrame, int sid, int aid, bool play,
                       bool forcePause, string title, var audioChoices)

    function openTool() {
        if (!timingBridge.running && timingBridge.targets.length === 0
                && timingBridge.fileCount === 0) {
            const paths = win.sessionBridge.currentReviewPaths();
            if (paths.length > 0) {
                timingBridge.setTargets(paths);
            }
        }
        win.settings.showReportWindow(win, win.parentWindow, "timing");
        win.raise();
        win.requestActivate();
    }

    function closeTool() {
        timingBridge.closeRun();
        win.settings.keepReportWindow("timing");
        win.close();
    }

    function verdictColor(kind: string, isError: bool, isEmpty: bool): color {
        if (isError) {
            return win.darkPalette ? "#ff7b72" : "#c62828";
        }
        if (isEmpty) {
            return Qt.alpha(win.palette.windowText, 0.65);
        }
        switch (kind) {
        case "inSync":
            return win.darkPalette ? "#56d364" : "#1a7f37";
        case "shifted":
        case "tooFew":
            return win.darkPalette ? "#e3b341" : "#9a6700";
        case "partial":
        case "conflict":
        case "unclear":
        case "readError":
            return win.darkPalette ? "#ff7b72" : "#c62828";
        case "unsupported":
            return Qt.alpha(win.palette.windowText, 0.65);
        default:
            return Qt.alpha(win.palette.windowText, 0.75);
        }
    }

    component VerdictPill: Rectangle {
        id: pill

        property string pillText: ""
        property color pillTone: win.palette.windowText
        property string labelObjectName: ""

        clip: true
        radius: 3
        color: Qt.alpha(pill.pillTone, win.darkPalette ? 0.24 : 0.14)
        border.color: Qt.alpha(pill.pillTone, 0.45)
        border.width: 1
        implicitWidth: Math.ceil(pillLabel.implicitWidth) + 12
        implicitHeight: Math.ceil(pillLabel.implicitHeight) + 4

        Label {
            id: pillLabel

            objectName: pill.labelObjectName
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.verticalCenter: parent.verticalCenter
            anchors.leftMargin: 5
            anchors.rightMargin: 5
            horizontalAlignment: Text.AlignHCenter
            elide: Text.ElideRight
            text: pill.pillText
            textFormat: Text.PlainText
            color: pill.pillTone
        }
    }

    component MonoMetrics: TextMetrics {
        font.family: "monospace"
        font.pointSize: win.font.pointSize
    }

    toolKey: "timing"
    toolTitle: qsTr("Check Timing")
    targets: timingBridge.targets
    running: timingBridge.running
    cancelling: timingBridge.cancelling
    doneCount: timingBridge.doneCount
    totalCount: timingBridge.totalCount
    statusText: timingBridge.statusText
    summaryText: timingBridge.summaryText
    warnings: timingBridge.warnings
    errors: timingBridge.errors
    issuesOnly: timingBridge.issuesOnly
    totalSelectableCount: timingBridge.totalSelectableCount
    issueSelectableCount: timingBridge.issueSelectableCount
    canCopyCommands: timingBridge.syncCommandCount > 0
    copyCommandsLabel: qsTr("Copy All --sync")
    hasReportOutput: timingBridge.fileCount > 0
    rowsModel: timingBridge.rows
    selectedRow: timingBridge.selectedRow
    defaultReportFilename: "timing-report.txt"

    onAddPathsAsked: paths => timingBridge.addPaths(paths)
    onRemoveTargetAsked: index => timingBridge.removeTarget(index)
    onClearTargetsAsked: timingBridge.clearTargets()
    onRunAsked: timingBridge.start()
    onCancelAsked: timingBridge.cancel()
    onIssuesOnlyToggled: on => {
        timingBridge.issuesOnly = on;
    }
    onSelectRowAsked: row => timingBridge.selectRow(row)
    onStepSelectionAsked: delta => timingBridge.stepSelection(delta)
    onCopyCommandsAsked: timingBridge.copyAllSyncCommands()
    onCopyTextAsked: timingBridge.copyFullReport()
    onSaveReportAsked: url => timingBridge.saveReport(url)
    onDismissed: timingBridge.cancel()

    TimingReportBridge {
        id: timingBridge

        objectName: "timingBridge"
    }

    optionsContent: RowLayout {
        spacing: 6

        TextMetrics {
            id: langsMetrics

            font: win.font
            text: langsField.placeholderText
        }

        Label {
            text: qsTr("Languages:")
            textFormat: Text.PlainText
        }

        KeyField {
            id: langsField

            objectName: "timingLangsField"
            text: timingBridge.langsText
            enabled: !timingBridge.running
            placeholderText: qsTr("All (e.g. eng, jpn)")
            Accessible.name: qsTr("Languages")
            Layout.fillWidth: true
            Layout.minimumWidth: 120
            Layout.preferredWidth: Math.max(
                180,
                Math.ceil(langsMetrics.advanceWidth
                          + langsField.leftPadding + langsField.rightPadding + 8))
            onTextChanged: {
                if (langsField.text !== timingBridge.langsText) {
                    timingBridge.langsText = langsField.text;
                }
            }
            onEntered: {
                if (!timingBridge.running && timingBridge.targets.length > 0) {
                    timingBridge.start();
                }
            }
            onEscaped: win.focusList()

            Connections {
                target: timingBridge

                function onLangsTextChanged() {
                    if (langsField.text !== timingBridge.langsText) {
                        langsField.text = timingBridge.langsText;
                    }
                }
            }
        }
    }

    rowDelegate: Item {
        id: rowItem

        property var rowModel: null
        property int rowIndex: -1
        property bool selected: false

        readonly property bool isError: Boolean(rowItem.rowModel?.isError)
        readonly property bool isEmptyFile: Boolean(rowItem.rowModel?.isEmptyFile)
        readonly property int trackId: Number(rowItem.rowModel?.trackId ?? -1)
        readonly property string trackName: String(rowItem.rowModel?.trackName ?? "")
        readonly property string verdictKind: String(rowItem.rowModel?.verdictKind ?? "")
        readonly property string verdictLabel: String(rowItem.rowModel?.verdictLabel ?? "")
        readonly property bool hasSyncCommand: Boolean(rowItem.rowModel?.hasSyncCommand)
        readonly property string errorText: String(rowItem.rowModel?.errorText ?? "")
        readonly property color pillTone: win.verdictColor(rowItem.verdictKind, rowItem.isError,
                                                           rowItem.isEmptyFile)

        objectName: "timingRow" + rowItem.rowIndex
        implicitHeight: rowLayout.implicitHeight + 10

        RowLayout {
            id: rowLayout

            anchors.left: parent.left
            anchors.right: parent.right
            anchors.verticalCenter: parent.verticalCenter
            anchors.leftMargin: 16
            anchors.rightMargin: 8
            spacing: 6

            Label {
                objectName: "timingRowLabel"
                text: {
                    if (rowItem.isError) {
                        return rowItem.errorText !== "" ? rowItem.errorText : qsTr("File error");
                    }
                    if (rowItem.isEmptyFile) {
                        return qsTr("No text subtitle tracks");
                    }
                    return qsTr("Track %1 · %2").arg(rowItem.trackId).arg(rowItem.trackName);
                }
                textFormat: Text.PlainText
                elide: Text.ElideRight
                opacity: rowItem.isEmptyFile ? 0.75 : 1.0
                Layout.fillWidth: true
                Layout.minimumWidth: 0
            }

            Rectangle {
                visible: rowItem.hasSyncCommand
                radius: 3
                color: Qt.alpha(win.palette.windowText, 0.08)
                border.color: win.separator
                border.width: 1
                implicitWidth: syncTag.implicitWidth + 8
                implicitHeight: syncTag.implicitHeight + 2

                Label {
                    id: syncTag

                    anchors.centerIn: parent
                    text: "--sync"
                    textFormat: Text.PlainText
                    font.family: "monospace"
                    font.pointSize: Math.max(6, win.font.pointSize - 1)
                    opacity: 0.85
                }
            }

            VerdictPill {
                objectName: "timingVerdictPill"
                labelObjectName: "timingVerdictText"
                pillText: rowItem.verdictLabel
                pillTone: rowItem.pillTone
                Layout.maximumWidth: Math.max(80, rowLayout.width * 0.45)
            }
        }
    }

    inspectorContent: Item {
        id: insp

        readonly property var detail: timingBridge.selectedDetail
        readonly property bool hasDetail: Boolean(insp.detail?.valid)
        readonly property bool isError: Boolean(insp.detail?.isError)
        readonly property bool isEmptyFile: Boolean(insp.detail?.isEmptyFile)
        readonly property bool isTrack: Boolean(insp.detail?.isTrack)
        readonly property string fileLabel: String(insp.detail?.label ?? "")
        readonly property string filePath: String(insp.detail?.path ?? "")
        readonly property string truncatedWarning: String(insp.detail?.truncatedWarning ?? "")
        readonly property string videoFps: String(insp.detail?.videoFps ?? "")
        readonly property string cutsSummary: String(insp.detail?.cutsSummary ?? "")
        readonly property string errorText: String(insp.detail?.errorText ?? "")
        readonly property int trackId: Number(insp.detail?.trackId ?? -1)
        readonly property string trackName: String(insp.detail?.trackName ?? "")
        readonly property string verdictKind: String(insp.detail?.verdictKind ?? "")
        readonly property string verdictLabel: String(insp.detail?.verdictLabel ?? "")
        readonly property string ownVerdictLabel: String(insp.detail?.ownVerdictLabel ?? "")
        readonly property string detailLine: String(insp.detail?.detail ?? "")
        readonly property string syncCommand: String(insp.detail?.syncCommand ?? "")
        readonly property int sid: Number(insp.detail?.sid ?? 0)
        readonly property real sampleMs: Number(insp.detail?.sampleMs ?? -1)
        readonly property bool sampleExactFrame: Boolean(insp.detail?.sampleExactFrame)
        readonly property var stretches: insp.detail?.stretches ?? []

        function videoTitle(): string {
            return insp.trackName !== ""
                   ? qsTr("%1 · Track %2 (%3)")
                     .arg(insp.fileLabel, String(insp.trackId), insp.trackName)
                   : qsTr("%1 · Track %2").arg(insp.fileLabel, String(insp.trackId));
        }
        readonly property string rivalNote: String(insp.detail?.rivalNote ?? "")
        readonly property string sharedNote: String(insp.detail?.sharedNote ?? "")
        readonly property string mixedNote: String(insp.detail?.mixedNote ?? "")
        readonly property list<string> offsetHeaders: insp.detail?.offsetHeaders ?? []
        readonly property var styleRows: insp.detail?.styleRows ?? []
        readonly property list<string> widePeaks: insp.detail?.widePeaks ?? []

        property bool syncCopied: false

        implicitHeight: inspBody.implicitHeight + 24

        Connections {
            target: timingBridge

            function onSelectionChanged() {
                insp.syncCopied = false;
                syncCopiedTimer.stop();
            }
        }

        Timer {
            id: syncCopiedTimer

            interval: 2500
            repeat: false
            onTriggered: insp.syncCopied = false
        }

        ColumnLayout {
            id: inspBody

            x: 12
            y: 12
            width: Math.max(0, insp.width - 24)
            spacing: 10

            Label {
                objectName: "timingInspectorEmpty"
                visible: !insp.hasDetail
                text: qsTr("Run a check to inspect subtitle timing against video cuts.")
                textFormat: Text.PlainText
                opacity: 0.7
                wrapMode: Text.Wrap
                Layout.fillWidth: true
            }

            ColumnLayout {
                visible: insp.hasDetail && (insp.isError || insp.isEmptyFile)
                spacing: 8
                Layout.fillWidth: true

                RowLayout {
                    spacing: 8
                    Layout.fillWidth: true

                    Label {
                        text: insp.fileLabel
                        textFormat: Text.PlainText
                        font.bold: true
                        font.pointSize: win.font.pointSize + 2
                        elide: Text.ElideRight
                        Layout.fillWidth: true
                        Layout.minimumWidth: 0
                    }

                    VerdictPill {
                        pillText: insp.verdictLabel
                        pillTone: win.verdictColor("", insp.isError, insp.isEmptyFile)
                        Layout.maximumWidth: Math.max(100, inspBody.width * 0.45)
                    }
                }

                Label {
                    text: insp.filePath
                    textFormat: Text.PlainText
                    opacity: 0.7
                    wrapMode: Text.Wrap
                    Layout.fillWidth: true
                }

                Label {
                    objectName: insp.isError ? "timingInspectorError" : "timingInspectorEmptyFile"
                    text: insp.isError ? insp.errorText : insp.detailLine
                    textFormat: Text.PlainText
                    wrapMode: Text.Wrap
                    Layout.fillWidth: true
                }
            }

            ColumnLayout {
                visible: insp.hasDetail && insp.isTrack
                spacing: 10
                Layout.fillWidth: true

                RowLayout {
                    spacing: 8
                    Layout.fillWidth: true

                    Label {
                        objectName: "timingInspectorTitle"
                        text: qsTr("%1 · Track %2 (%3)")
                              .arg(insp.fileLabel)
                              .arg(insp.trackId)
                              .arg(insp.trackName)
                        textFormat: Text.PlainText
                        font.bold: true
                        font.pointSize: win.font.pointSize + 2
                        wrapMode: Text.Wrap
                        Layout.fillWidth: true
                        Layout.minimumWidth: 0
                    }

                    Button {
                        objectName: "timingShowVideoButton"
                        text: qsTr("Show in Video")
                        visible: insp.sampleMs >= 0 && insp.sid > 0
                        focusPolicy: Qt.NoFocus
                        onClicked: win.showInVideo(insp.filePath, insp.sampleMs,
                                                   insp.sampleExactFrame, insp.sid, 0, false, true,
                                                   insp.videoTitle(), [])
                    }

                    VerdictPill {
                        objectName: "timingInspectorPill"
                        labelObjectName: "timingInspectorVerdict"
                        pillText: {
                            if (insp.verdictKind === "unsupported") {
                                return qsTr("unsupported");
                            }
                            if (insp.verdictKind === "readError") {
                                return qsTr("read error");
                            }
                            return insp.verdictLabel;
                        }
                        pillTone: win.verdictColor(insp.verdictKind, false, false)
                        Layout.maximumWidth: Math.max(100, inspBody.width * 0.45)
                    }
                }

                Label {
                    visible: insp.ownVerdictLabel !== ""
                    text: qsTr("Own track verdict: %1").arg(insp.ownVerdictLabel)
                    textFormat: Text.PlainText
                    opacity: 0.75
                    wrapMode: Text.Wrap
                    Layout.fillWidth: true
                }

                Label {
                    objectName: "timingInspectorDetail"
                    visible: text !== ""
                    text: {
                        if (insp.verdictKind === "unsupported"
                                || insp.verdictKind === "readError") {
                            if (insp.detailLine !== ""
                                    && insp.detailLine !== insp.verdictLabel) {
                                return insp.verdictLabel + "\n" + insp.detailLine;
                            }
                            return insp.verdictLabel;
                        }
                        return insp.detailLine;
                    }
                    textFormat: Text.PlainText
                    wrapMode: Text.Wrap
                    Layout.fillWidth: true
                }

                Label {
                    objectName: "timingInspectorVideo"
                    visible: insp.videoFps !== "" || insp.cutsSummary !== ""
                    text: {
                        if (insp.videoFps !== "" && insp.cutsSummary !== "") {
                            return qsTr("%1 · %2").arg(insp.videoFps, insp.cutsSummary);
                        }
                        return insp.videoFps !== "" ? insp.videoFps : insp.cutsSummary;
                    }
                    textFormat: Text.PlainText
                    opacity: 0.75
                    wrapMode: Text.Wrap
                    Layout.fillWidth: true
                }

                Frame {
                    objectName: "timingTruncatedFrame"
                    visible: insp.truncatedWarning !== ""
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0

                    contentItem: Label {
                        objectName: "timingTruncatedLabel"
                        text: insp.truncatedWarning
                        textFormat: Text.PlainText
                        color: win.darkPalette ? "#e3b341" : "#9a6700"
                        wrapMode: Text.Wrap
                    }
                }

                ColumnLayout {
                    objectName: "timingSyncBox"
                    visible: insp.syncCommand !== ""
                    spacing: 4
                    Layout.fillWidth: true

                    Label {
                        text: qsTr("mkvmerge command")
                        textFormat: Text.PlainText
                        font.bold: true
                        opacity: 0.8
                    }

                    RowLayout {
                        spacing: 8
                        Layout.fillWidth: true

                        TextField {
                            id: syncCmdField

                            objectName: "timingSyncCommand"
                            readOnly: true
                            selectByMouse: true
                            text: insp.syncCommand
                            font.family: "monospace"
                            Accessible.name: qsTr("mkvmerge command")
                            Layout.fillWidth: true
                            Layout.minimumWidth: 0
                        }

                        Button {
                            objectName: "timingCopySync"
                            text: insp.syncCopied ? qsTr("Copied") : qsTr("Copy")
                            focusPolicy: Qt.NoFocus
                            onClicked: {
                                timingBridge.copyText(insp.syncCommand);
                                insp.syncCopied = true;
                                syncCopiedTimer.restart();
                            }
                        }
                    }
                }

                ColumnLayout {
                    objectName: "timingStretches"
                    visible: insp.stretches.length > 0
                    spacing: 4
                    Layout.fillWidth: true

                    Label {
                        text: qsTr("Stretches")
                        textFormat: Text.PlainText
                        font.bold: true
                        opacity: 0.8
                    }

                    Repeater {
                        model: insp.stretches

                        RowLayout {
                            id: stretchRow

                            required property int index
                            required property var modelData

                            readonly property real rowSampleMs:
                                Number(stretchRow.modelData?.sampleMs ?? -1)
                            readonly property bool rowExactFrame:
                                Boolean(stretchRow.modelData?.sampleExactFrame)

                            spacing: 8
                            Layout.fillWidth: true

                            Label {
                                text: String(stretchRow.modelData.label ?? "")
                                textFormat: Text.PlainText
                                font.bold: true
                                Layout.preferredWidth: 160
                            }
                            Label {
                                text: qsTr("%1 → %2")
                                      .arg(String(stretchRow.modelData.from ?? ""),
                                           String(stretchRow.modelData.to ?? ""))
                                textFormat: Text.PlainText
                                font.family: "monospace"
                                wrapMode: Text.Wrap
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                            }
                            Button {
                                objectName: "timingStretchVideoButton" + stretchRow.index
                                text: qsTr("Show in Video")
                                visible: stretchRow.rowSampleMs >= 0 && insp.sid > 0
                                focusPolicy: Qt.NoFocus
                                onClicked: win.showInVideo(insp.filePath, stretchRow.rowSampleMs,
                                                           stretchRow.rowExactFrame, insp.sid, 0,
                                                           false, true, insp.videoTitle(), [])
                            }
                        }
                    }
                }

                ColumnLayout {
                    visible: insp.sharedNote !== "" || insp.mixedNote !== ""
                             || insp.rivalNote !== ""
                    spacing: 4
                    Layout.fillWidth: true

                    Label {
                        text: qsTr("Notes")
                        textFormat: Text.PlainText
                        font.bold: true
                        opacity: 0.8
                    }

                    Label {
                        visible: insp.sharedNote !== ""
                        text: insp.sharedNote
                        textFormat: Text.PlainText
                        wrapMode: Text.Wrap
                        Layout.fillWidth: true
                    }
                    Label {
                        visible: insp.mixedNote !== ""
                        text: insp.mixedNote
                        textFormat: Text.PlainText
                        wrapMode: Text.Wrap
                        Layout.fillWidth: true
                    }
                    Label {
                        visible: insp.rivalNote !== ""
                        text: insp.rivalNote
                        textFormat: Text.PlainText
                        wrapMode: Text.Wrap
                        Layout.fillWidth: true
                    }
                }

                Flickable {
                    id: styleTableFlick

                    objectName: "timingStyleFlick"
                    visible: insp.styleRows.length > 0
                    clip: true
                    flickableDirection: Flickable.HorizontalFlick
                    boundsBehavior: Flickable.StopAtBounds
                    contentWidth: styleTable.implicitWidth
                    contentHeight: styleTable.implicitHeight
                    implicitHeight: styleTable.implicitHeight
                                    + (styleTableScroll.visible ? styleTableScroll.implicitHeight : 0)
                    Layout.fillWidth: true
                    ScrollBar.horizontal: ScrollBar {
                        id: styleTableScroll

                        objectName: "timingStyleScroll"
                        policy: ScrollBar.AsNeeded
                    }

                    ColumnLayout {
                        id: styleTable

                        objectName: "timingStyleTable"
                        width: Math.max(styleTableFlick.width, styleTable.implicitWidth)
                        spacing: 4

                        readonly property real countColWidth:
                            Math.max(36, Math.ceil(countColMetrics.advanceWidth))
                        readonly property real statusColWidth:
                            Math.ceil(statusColMetrics.advanceWidth) + 8

                        MonoMetrics {
                            id: countColMetrics

                            text: "00000"
                        }
                        MonoMetrics {
                            id: statusColMetrics

                            text: qsTr("ignored")
                        }

                        Label {
                            text: qsTr("Style offsets")
                            textFormat: Text.PlainText
                            font.bold: true
                            opacity: 0.8
                        }

                        RowLayout {
                            spacing: 6
                            Layout.fillWidth: true

                            Label {
                                text: qsTr("Style")
                                textFormat: Text.PlainText
                                font.bold: true
                                opacity: 0.75
                                Layout.fillWidth: true
                                Layout.minimumWidth: 80
                            }

                            Repeater {
                                model: insp.offsetHeaders

                                Label {
                                    required property string modelData

                                    text: modelData
                                    textFormat: Text.PlainText
                                    font.family: "monospace"
                                    font.bold: true
                                    horizontalAlignment: Text.AlignRight
                                    opacity: 0.75
                                    Layout.preferredWidth: styleTable.countColWidth
                                }
                            }

                            Item {
                                Layout.preferredWidth: styleTable.statusColWidth
                            }
                        }

                        Rectangle {
                            color: win.separator
                            implicitHeight: 1
                            Layout.fillWidth: true
                        }

                        Repeater {
                            model: insp.styleRows

                            RowLayout {
                                id: styleRowItem

                                required property var modelData

                                readonly property bool used: Boolean(styleRowItem.modelData?.used)
                                readonly property var counts: styleRowItem.modelData?.counts ?? []

                                spacing: 6
                                opacity: styleRowItem.used ? 1.0 : 0.65
                                Layout.fillWidth: true

                                Label {
                                    text: String(styleRowItem.modelData?.style ?? "")
                                    textFormat: Text.PlainText
                                    font.family: "monospace"
                                    elide: Text.ElideRight
                                    Layout.fillWidth: true
                                    Layout.minimumWidth: 80
                                }

                                Repeater {
                                    model: styleRowItem.counts

                                    Label {
                                        required property var modelData

                                        text: String(modelData)
                                        textFormat: Text.PlainText
                                        font.family: "monospace"
                                        horizontalAlignment: Text.AlignRight
                                        Layout.preferredWidth: styleTable.countColWidth
                                    }
                                }

                                Label {
                                    text: styleRowItem.used ? qsTr("used") : qsTr("ignored")
                                    textFormat: Text.PlainText
                                    font.family: "monospace"
                                    Layout.preferredWidth: styleTable.statusColWidth
                                }
                            }
                        }
                    }
                }

                Label {
                    objectName: "timingWidePeaks"
                    visible: insp.widePeaks.length > 0
                    text: qsTr("Wide scan peaks: %1").arg(insp.widePeaks.join(", "))
                    textFormat: Text.PlainText
                    font.family: "monospace"
                    opacity: 0.8
                    wrapMode: Text.Wrap
                    Layout.fillWidth: true
                }
            }
        }
    }
}
