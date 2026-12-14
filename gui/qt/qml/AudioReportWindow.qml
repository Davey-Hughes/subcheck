// Standalone Check Audio Sync… tool window instantiating the reusable ReportWindow shell and
// AudioReportBridge: seeds targets from the active review when opened idle and empty, renders
// palette-aware verdict pills, and displays primary/alternative mkvmerge --sync commands, notes,
// and horizontally scrollable per-window lag/score tables in the Master-Detail inspector.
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
        if (!audioBridge.running && audioBridge.targets.length === 0
                && audioBridge.fileCount === 0) {
            const paths = win.sessionBridge.currentReviewPaths();
            if (paths.length > 0) {
                audioBridge.setTargets(paths);
            }
        }
        win.settings.showReportWindow(win, win.parentWindow, "audio");
        win.raise();
        win.requestActivate();
    }

    function closeTool() {
        audioBridge.closeRun();
        win.settings.keepReportWindow("audio");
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
        case "off":
        case "followsOff":
        case "tooQuiet":
            return win.darkPalette ? "#e3b341" : "#9a6700";
        case "drifts":
            return win.darkPalette ? "#ff7b72" : "#c62828";
        case "reference":
        case "matched":
        case "alone":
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

    component SyncCommandBox: ColumnLayout {
        id: box

        property string headingText: ""
        property string commandText: ""
        property string fieldObjectName: ""
        property string buttonObjectName: ""
        property int resetTick: 0
        property bool copied: false

        signal copyRequested(string command)

        onResetTickChanged: {
            box.copied = false;
            copyTimer.stop();
        }

        visible: box.commandText !== ""
        spacing: 4

        Timer {
            id: copyTimer

            interval: 2500
            repeat: false
            onTriggered: box.copied = false
        }

        Label {
            text: box.headingText
            textFormat: Text.PlainText
            font.bold: true
            opacity: 0.8
        }

        RowLayout {
            spacing: 8
            Layout.fillWidth: true

            TextField {
                objectName: box.fieldObjectName
                readOnly: true
                selectByMouse: true
                text: box.commandText
                font.family: "monospace"
                Accessible.name: box.headingText
                Layout.fillWidth: true
                Layout.minimumWidth: 0
            }

            Button {
                objectName: box.buttonObjectName
                text: box.copied ? qsTr("Copied") : qsTr("Copy")
                focusPolicy: Qt.NoFocus
                onClicked: {
                    box.copyRequested(box.commandText);
                    box.copied = true;
                    copyTimer.restart();
                }
            }
        }
    }

    component MonoMetrics: TextMetrics {
        font.family: "monospace"
        font.pointSize: win.font.pointSize
    }

    toolKey: "audio"
    toolTitle: qsTr("Check Audio Sync")
    targets: audioBridge.targets
    running: audioBridge.running
    cancelling: audioBridge.cancelling
    doneCount: audioBridge.doneCount
    totalCount: audioBridge.totalCount
    statusText: audioBridge.statusText
    summaryText: audioBridge.summaryText
    warnings: audioBridge.warnings
    errors: audioBridge.errors
    issuesOnly: audioBridge.issuesOnly
    totalSelectableCount: audioBridge.totalSelectableCount
    issueSelectableCount: audioBridge.issueSelectableCount
    canCopyCommands: audioBridge.syncCommandCount > 0
    copyCommandsLabel: qsTr("Copy All --sync")
    hasReportOutput: audioBridge.fileCount > 0
    rowsModel: audioBridge.rows
    selectedRow: audioBridge.selectedRow
    defaultReportFilename: "audio-report.txt"

    onAddPathsAsked: paths => audioBridge.addPaths(paths)
    onRemoveTargetAsked: index => audioBridge.removeTarget(index)
    onClearTargetsAsked: audioBridge.clearTargets()
    onRunAsked: audioBridge.start()
    onCancelAsked: audioBridge.cancel()
    onIssuesOnlyToggled: on => {
        audioBridge.issuesOnly = on;
    }
    onSelectRowAsked: row => audioBridge.selectRow(row)
    onStepSelectionAsked: delta => audioBridge.stepSelection(delta)
    onCopyCommandsAsked: audioBridge.copyAllSyncCommands()
    onCopyTextAsked: audioBridge.copyFullReport()
    onSaveReportAsked: url => audioBridge.saveReport(url)
    onDismissed: audioBridge.cancel()

    AudioReportBridge {
        id: audioBridge

        objectName: "audioBridge"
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
        readonly property string emptyLabel: String(rowItem.rowModel?.emptyLabel ?? "")
        readonly property string detailText: String(rowItem.rowModel?.detail ?? "")
        readonly property color pillTone: win.verdictColor(rowItem.verdictKind, rowItem.isError,
                                                           rowItem.isEmptyFile)

        objectName: "audioRow" + rowItem.rowIndex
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
                objectName: "audioRowLabel"
                text: {
                    if (rowItem.isError) {
                        return rowItem.errorText !== "" ? rowItem.errorText : qsTr("File error");
                    }
                    if (rowItem.isEmptyFile) {
                        if (rowItem.detailText !== "") {
                            return rowItem.detailText;
                        }
                        return rowItem.emptyLabel !== ""
                               ? rowItem.emptyLabel
                               : qsTr("No audio tracks");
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
                objectName: "audioVerdictPill"
                labelObjectName: "audioVerdictText"
                pillText: rowItem.verdictLabel
                pillTone: rowItem.pillTone
                Layout.maximumWidth: Math.max(80, rowLayout.width * 0.45)
            }
        }
    }

    inspectorContent: Item {
        id: insp

        readonly property var detail: audioBridge.selectedDetail
        readonly property bool hasDetail: Boolean(insp.detail?.valid)
        readonly property bool isError: Boolean(insp.detail?.isError)
        readonly property bool isEmptyFile: Boolean(insp.detail?.isEmptyFile)
        readonly property bool isTrack: Boolean(insp.detail?.isTrack)
        readonly property string fileLabel: String(insp.detail?.label ?? "")
        readonly property string filePath: String(insp.detail?.path ?? "")
        readonly property string truncatedWarning: String(insp.detail?.truncatedWarning ?? "")
        readonly property string errorText: String(insp.detail?.errorText ?? "")
        readonly property int trackId: Number(insp.detail?.trackId ?? -1)
        readonly property string trackName: String(insp.detail?.trackName ?? "")
        readonly property string verdictKind: String(insp.detail?.verdictKind ?? "")
        readonly property string verdictLabel: String(insp.detail?.verdictLabel ?? "")
        readonly property string detailLine: String(insp.detail?.detail ?? "")
        readonly property int referenceTrackId: Number(insp.detail?.referenceTrackId ?? -1)
        readonly property string syncCommand: String(insp.detail?.syncCommand ?? "")
        readonly property string altSyncCommand: String(insp.detail?.altSyncCommand ?? "")
        readonly property string adviceNote: String(insp.detail?.adviceNote ?? "")
        readonly property string languageNote: String(insp.detail?.languageNote ?? "")
        readonly property list<string> unclearWindows: insp.detail?.unclearWindows ?? []
        readonly property var pairWindows: insp.detail?.pairWindows ?? []
        readonly property int aid: Number(insp.detail?.aid ?? 0)
        readonly property var firstJump: {
            for (let i = 0; i < insp.pairWindows.length; ++i) {
                const pair = insp.pairWindows[i];
                const wins = pair?.windows ?? [];
                if (wins.length > 0) {
                    return {
                        startMs: Number(wins[0]?.startMs ?? -1),
                        choices: insp.audioChoicesFor(pair)
                    };
                }
            }
            return null;
        }
        readonly property real firstWindowMs:
            insp.firstJump ? Number(insp.firstJump.startMs ?? -1) : -1

        function videoTitle(): string {
            return insp.trackName !== ""
                   ? qsTr("%1 · Track %2 (%3)")
                     .arg(insp.fileLabel, String(insp.trackId), insp.trackName)
                   : qsTr("%1 · Track %2").arg(insp.fileLabel, String(insp.trackId));
        }

        function audioChoicesFor(pair: var): var {
            if (!pair) {
                return [];
            }
            return [
                {
                    aid: Number(pair.aidA ?? 0),
                    label: String(pair.labelA ?? "")
                },
                {
                    aid: Number(pair.aidB ?? 0),
                    label: String(pair.labelB ?? "")
                }
            ];
        }

        readonly property real timeColWidth:
            Math.max(52, Math.ceil(timeColMetrics.advanceWidth) + 8)
        readonly property real lagColWidth:
            Math.max(96, Math.ceil(lagColMetrics.advanceWidth) + 8)
        readonly property real scoreColWidth:
            Math.max(52, Math.ceil(scoreColMetrics.advanceWidth) + 8)
        readonly property real statusColWidth:
            Math.max(64, Math.ceil(statusColMetrics.advanceWidth) + 8)

        property int selectionTick: 0

        function windowStatusColor(status: string): color {
            switch (status) {
            case "match":
                return win.darkPalette ? "#56d364" : "#1a7f37";
            case "unclear":
                return win.darkPalette ? "#e3b341" : "#9a6700";
            default:
                return Qt.alpha(win.palette.windowText, 0.65);
            }
        }

        implicitHeight: inspBody.implicitHeight + 24

        Connections {
            target: audioBridge

            function onSelectionChanged() {
                insp.selectionTick += 1;
            }
        }

        MonoMetrics {
            id: timeColMetrics

            text: "00:00:00"
        }
        MonoMetrics {
            id: lagColMetrics

            text: "+9999.99 ms"
        }
        MonoMetrics {
            id: scoreColMetrics

            text: qsTr("Score")
        }
        MonoMetrics {
            id: statusColMetrics

            text: "unclear"
        }

        Button {
            id: playColMeasure

            text: qsTr("Play")
            visible: false
            Accessible.ignored: true
        }

        ColumnLayout {
            id: inspBody

            x: 12
            y: 12
            width: Math.max(0, insp.width - 24)
            spacing: 10

            Label {
                objectName: "audioInspectorEmpty"
                visible: !insp.hasDetail
                text: qsTr("Run a check to inspect audio track sync.")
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
                    visible: insp.truncatedWarning !== ""
                    text: insp.truncatedWarning
                    textFormat: Text.PlainText
                    color: win.darkPalette ? "#e3b341" : "#9a6700"
                    wrapMode: Text.Wrap
                    Layout.fillWidth: true
                }

                Label {
                    objectName: insp.isError ? "audioInspectorError" : "audioInspectorEmptyFile"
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
                        objectName: "audioInspectorTitle"
                        text: qsTr("%1 · Track %2 (%3)")
                              .arg(insp.fileLabel, String(insp.trackId), insp.trackName)
                        textFormat: Text.PlainText
                        font.bold: true
                        font.pointSize: win.font.pointSize + 2
                        wrapMode: Text.Wrap
                        Layout.fillWidth: true
                        Layout.minimumWidth: 0
                    }

                    Button {
                        objectName: "audioShowVideoButton"
                        text: qsTr("Show in Video")
                        visible: insp.firstWindowMs >= 0 && insp.aid > 0
                        focusPolicy: Qt.NoFocus
                        onClicked: win.showInVideo(
                            insp.filePath, insp.firstWindowMs, true, 0, insp.aid, true, false,
                            insp.videoTitle(), insp.firstJump ? insp.firstJump.choices : [])
                    }

                    VerdictPill {
                        objectName: "audioInspectorPill"
                        labelObjectName: "audioInspectorVerdict"
                        pillText: insp.verdictLabel
                        pillTone: win.verdictColor(insp.verdictKind, false, false)
                        Layout.maximumWidth: Math.max(100, inspBody.width * 0.45)
                    }
                }

                Label {
                    objectName: "audioInspectorVerdictLine"
                    visible: text !== ""
                    text: insp.referenceTrackId >= 0
                          ? qsTr("%1 (reference track %2)")
                            .arg(insp.verdictLabel)
                            .arg(insp.referenceTrackId)
                          : insp.verdictLabel
                    textFormat: Text.PlainText
                    wrapMode: Text.Wrap
                    Layout.fillWidth: true
                }

                Frame {
                    objectName: "audioTruncatedFrame"
                    visible: insp.truncatedWarning !== ""
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0

                    contentItem: Label {
                        objectName: "audioTruncatedLabel"
                        text: insp.truncatedWarning
                        textFormat: Text.PlainText
                        color: win.darkPalette ? "#e3b341" : "#9a6700"
                        wrapMode: Text.Wrap
                    }
                }

                SyncCommandBox {
                    objectName: "audioSyncBox"
                    headingText: qsTr("mkvmerge command")
                    commandText: insp.syncCommand
                    fieldObjectName: "audioSyncCommand"
                    buttonObjectName: "audioCopySync"
                    resetTick: insp.selectionTick
                    Layout.fillWidth: true
                    onCopyRequested: cmd => audioBridge.copyText(cmd)
                }

                SyncCommandBox {
                    objectName: "audioAltSyncBox"
                    headingText: qsTr("Alternative mkvmerge command")
                    commandText: insp.altSyncCommand
                    fieldObjectName: "audioAltSyncCommand"
                    buttonObjectName: "audioCopyAltSync"
                    resetTick: insp.selectionTick
                    Layout.fillWidth: true
                    onCopyRequested: cmd => audioBridge.copyText(cmd)
                }

                ColumnLayout {
                    objectName: "audioNotesBox"
                    visible: insp.adviceNote !== "" || insp.languageNote !== ""
                             || insp.unclearWindows.length > 0
                    spacing: 4
                    Layout.fillWidth: true

                    Label {
                        text: qsTr("Notes")
                        textFormat: Text.PlainText
                        font.bold: true
                        opacity: 0.8
                    }

                    Label {
                        objectName: "audioAdviceNote"
                        visible: insp.adviceNote !== ""
                        text: insp.adviceNote
                        textFormat: Text.PlainText
                        wrapMode: Text.Wrap
                        Layout.fillWidth: true
                    }

                    Label {
                        objectName: "audioLanguageNote"
                        visible: insp.languageNote !== ""
                        text: qsTr("Language tags: %1").arg(insp.languageNote)
                        textFormat: Text.PlainText
                        wrapMode: Text.Wrap
                        Layout.fillWidth: true
                    }

                    Label {
                        objectName: "audioUnclearWindows"
                        visible: insp.unclearWindows.length > 0
                        text: qsTr("Unclear windows: %1").arg(insp.unclearWindows.join(", "))
                        textFormat: Text.PlainText
                        font.family: "monospace"
                        opacity: 0.8
                        wrapMode: Text.Wrap
                        Layout.fillWidth: true
                    }
                }

                ColumnLayout {
                    objectName: "audioPairWindowsSection"
                    visible: insp.pairWindows.length > 0
                    spacing: 12
                    Layout.fillWidth: true

                    Repeater {
                        model: insp.pairWindows

                        ColumnLayout {
                            id: pairCard

                            required property int index
                            required property var modelData

                            readonly property string heading: String(pairCard.modelData?.heading ?? "")
                            readonly property var windows: pairCard.modelData?.windows ?? []

                            objectName: "audioPairSection" + pairCard.index
                            spacing: 6
                            Layout.fillWidth: true

                            Label {
                                objectName: "audioPairHeading" + pairCard.index
                                text: pairCard.heading
                                textFormat: Text.PlainText
                                font.bold: true
                                opacity: 0.85
                                wrapMode: Text.Wrap
                                Layout.fillWidth: true
                            }

                            Flickable {
                                id: pairFlick

                                objectName: "audioPairFlick" + pairCard.index
                                visible: pairCard.windows.length > 0
                                clip: true
                                flickableDirection: Flickable.HorizontalFlick
                                boundsBehavior: Flickable.StopAtBounds
                                contentWidth: pairTable.implicitWidth
                                contentHeight: pairTable.implicitHeight
                                implicitHeight: pairTable.implicitHeight
                                                + (pairScroll.visible
                                                   ? pairScroll.implicitHeight : 0)
                                Layout.fillWidth: true
                                ScrollBar.horizontal: ScrollBar {
                                    id: pairScroll

                                    objectName: "audioPairScroll" + pairCard.index
                                    policy: ScrollBar.AsNeeded
                                }

                                ColumnLayout {
                                    id: pairTable

                                    objectName: "audioPairTable" + pairCard.index
                                    width: Math.max(pairFlick.width, pairTable.implicitWidth)
                                    spacing: 4

                                    RowLayout {
                                        spacing: 8
                                        Layout.fillWidth: true

                                        Label {
                                            text: qsTr("Time")
                                            textFormat: Text.PlainText
                                            font.bold: true
                                            opacity: 0.75
                                            Layout.preferredWidth: insp.timeColWidth
                                        }
                                        Label {
                                            text: qsTr("Lag")
                                            textFormat: Text.PlainText
                                            font.bold: true
                                            horizontalAlignment: Text.AlignRight
                                            opacity: 0.75
                                            Layout.preferredWidth: insp.lagColWidth
                                        }
                                        Label {
                                            text: qsTr("Score")
                                            textFormat: Text.PlainText
                                            font.bold: true
                                            horizontalAlignment: Text.AlignRight
                                            opacity: 0.75
                                            Layout.preferredWidth: insp.scoreColWidth
                                        }
                                        Label {
                                            text: qsTr("Status")
                                            textFormat: Text.PlainText
                                            font.bold: true
                                            opacity: 0.75
                                            Layout.minimumWidth: insp.statusColWidth
                                            Layout.fillWidth: true
                                        }
                                        Item {
                                            visible: insp.aid > 0
                                            Layout.preferredWidth: playColMeasure.implicitWidth
                                        }
                                    }

                                    Rectangle {
                                        color: win.separator
                                        implicitHeight: 1
                                        Layout.fillWidth: true
                                    }

                                    Repeater {
                                        model: pairCard.windows

                                        RowLayout {
                                            id: winRow

                                            required property int index
                                            required property var modelData

                                            readonly property string timeStr:
                                                String(winRow.modelData?.time ?? "")
                                            readonly property real startMs:
                                                Number(winRow.modelData?.startMs ?? -1)
                                            readonly property string lagStr:
                                                String(winRow.modelData?.lagMs ?? "")
                                            readonly property string scoreStr:
                                                String(winRow.modelData?.score ?? "")
                                            readonly property string statusStr:
                                                String(winRow.modelData?.status ?? "")

                                            spacing: 8
                                            opacity: winRow.statusStr === "quiet" ? 0.65 : 1.0
                                            Layout.fillWidth: true

                                            Label {
                                                text: winRow.timeStr
                                                textFormat: Text.PlainText
                                                font.family: "monospace"
                                                Layout.preferredWidth: insp.timeColWidth
                                            }
                                            Label {
                                                text: winRow.lagStr !== "" ? winRow.lagStr : "—"
                                                textFormat: Text.PlainText
                                                font.family: "monospace"
                                                horizontalAlignment: Text.AlignRight
                                                Layout.preferredWidth: insp.lagColWidth
                                            }
                                            Label {
                                                text: winRow.scoreStr !== "" ? winRow.scoreStr : "—"
                                                textFormat: Text.PlainText
                                                font.family: "monospace"
                                                horizontalAlignment: Text.AlignRight
                                                Layout.preferredWidth: insp.scoreColWidth
                                            }
                                            Label {
                                                text: winRow.statusStr
                                                textFormat: Text.PlainText
                                                font.family: "monospace"
                                                color: insp.windowStatusColor(winRow.statusStr)
                                                Layout.minimumWidth: insp.statusColWidth
                                                Layout.fillWidth: true
                                            }
                                            Button {
                                                objectName: "audioWindowVideoButton_"
                                                            + pairCard.index + "_" + winRow.index
                                                text: qsTr("Play")
                                                visible: winRow.startMs >= 0 && insp.aid > 0
                                                focusPolicy: Qt.NoFocus
                                                onClicked: win.showInVideo(
                                                    insp.filePath, winRow.startMs, true, 0,
                                                    insp.aid, true, false, insp.videoTitle(),
                                                    insp.audioChoicesFor(pairCard.modelData))
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
