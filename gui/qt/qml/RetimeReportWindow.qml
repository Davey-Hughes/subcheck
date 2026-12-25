// Standalone Preview ASR Retime… tool window instantiating the reusable ReportWindow shell and
// RetimeReportBridge: live-reloads [asr] preflight on open and on activation, exposes language
// filtering and the active ASR backend label, renders palette-aware verdict pills, and displays
// paired tracks, match/move stats, placement class breakdown, skip/error notes, and flagged cues.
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
        retimeBridge.refreshPreflight();
        if (!retimeBridge.running && retimeBridge.targets.length === 0
                && retimeBridge.fileCount === 0) {
            const paths = win.sessionBridge.currentReviewPaths();
            if (paths.length > 0) {
                retimeBridge.setTargets(paths);
            }
        }
        win.settings.showReportWindow(win, win.parentWindow, "retime");
        win.raise();
        win.requestActivate();
    }

    function closeTool() {
        retimeBridge.closeRun();
        win.settings.keepReportWindow("retime");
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
        case "alreadyAligned":
            return win.darkPalette ? "#56d364" : "#1a7f37";
        case "retimed":
        case "skipped":
            return win.darkPalette ? "#e3b341" : "#9a6700";
        case "readError":
            return win.darkPalette ? "#ff7b72" : "#c62828";
        case "unsupportedFormat":
        case "noDialogue":
        case "noMatchingAudio":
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

    toolKey: "retime"
    toolTitle: qsTr("Preview ASR Retime")
    blockedMessage: retimeBridge.preflightReady
                    ? ""
                    : (retimeBridge.blockedReason !== ""
                       ? retimeBridge.blockedReason
                       : qsTr("ASR is not configured."))
    targets: retimeBridge.targets
    running: retimeBridge.running
    cancelling: retimeBridge.cancelling
    doneCount: retimeBridge.doneCount
    totalCount: retimeBridge.totalCount
    statusText: retimeBridge.statusText
    summaryText: retimeBridge.summaryText
    warnings: retimeBridge.warnings
    errors: retimeBridge.errors
    issuesOnly: retimeBridge.issuesOnly
    totalSelectableCount: retimeBridge.totalSelectableCount
    issueSelectableCount: retimeBridge.issueSelectableCount
    canCopyCommands: false
    copyCommandsLabel: ""
    hasReportOutput: retimeBridge.fileCount > 0
    rowsModel: retimeBridge.rows
    selectedRow: retimeBridge.selectedRow
    defaultReportFilename: "retime-report.txt"

    // What the banner asks for (a model download, an edit to config.toml, an ffmpeg) is done in
    // another window, so the way back to this one is when it may have been done.
    onActiveChanged: {
        if (win.active) {
            retimeBridge.refreshPreflight();
        }
    }
    onAddPathsAsked: paths => retimeBridge.addPaths(paths)
    onRemoveTargetAsked: index => retimeBridge.removeTarget(index)
    onClearTargetsAsked: retimeBridge.clearTargets()
    onRunAsked: retimeBridge.start()
    onCancelAsked: retimeBridge.cancel()
    onIssuesOnlyToggled: on => {
        retimeBridge.issuesOnly = on;
    }
    onSelectRowAsked: row => retimeBridge.selectRow(row)
    onStepSelectionAsked: delta => retimeBridge.stepSelection(delta)
    onCopyTextAsked: retimeBridge.copyFullReport()
    onSaveReportAsked: url => retimeBridge.saveReport(url)
    onDismissed: retimeBridge.cancel()

    RetimeReportBridge {
        id: retimeBridge

        objectName: "retimeBridge"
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

            objectName: "retimeLangsField"
            text: retimeBridge.langsText
            enabled: !retimeBridge.running && retimeBridge.preflightReady
            placeholderText: qsTr("All (e.g. eng, jpn)")
            Accessible.name: qsTr("Languages")
            Layout.fillWidth: true
            Layout.minimumWidth: 120
            Layout.preferredWidth: Math.max(
                180,
                Math.ceil(langsMetrics.advanceWidth
                          + langsField.leftPadding + langsField.rightPadding + 8))
            onTextChanged: {
                if (langsField.text !== retimeBridge.langsText) {
                    retimeBridge.langsText = langsField.text;
                }
            }
            onEntered: {
                if (!retimeBridge.running && retimeBridge.preflightReady
                        && retimeBridge.targets.length > 0) {
                    retimeBridge.start();
                }
            }
            onEscaped: win.focusList()

            Connections {
                target: retimeBridge

                function onLangsTextChanged() {
                    if (langsField.text !== retimeBridge.langsText) {
                        langsField.text = retimeBridge.langsText;
                    }
                }
            }
        }

        Label {
            id: backendLabel

            objectName: "retimeBackendLabel"
            visible: retimeBridge.backendLabel !== ""
            text: retimeBridge.backendLabel
            textFormat: Text.PlainText
            opacity: 0.7
            elide: Text.ElideRight
            Layout.minimumWidth: 0
            Layout.maximumWidth: 280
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
        readonly property string errorText: String(rowItem.rowModel?.errorText ?? "")
        readonly property color pillTone: win.verdictColor(rowItem.verdictKind, rowItem.isError,
                                                           rowItem.isEmptyFile)

        objectName: "retimeRow" + rowItem.rowIndex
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
                objectName: "retimeRowLabel"
                text: {
                    if (rowItem.isError) {
                        return rowItem.errorText !== "" ? rowItem.errorText : qsTr("File error");
                    }
                    if (rowItem.isEmptyFile) {
                        return qsTr("No subtitle tracks");
                    }
                    return qsTr("Track %1 · %2").arg(rowItem.trackId).arg(rowItem.trackName);
                }
                textFormat: Text.PlainText
                elide: Text.ElideRight
                opacity: rowItem.isEmptyFile ? 0.75 : 1.0
                Layout.fillWidth: true
                Layout.minimumWidth: 0
            }

            VerdictPill {
                objectName: "retimeVerdictPill"
                labelObjectName: "retimeVerdictText"
                pillText: rowItem.verdictLabel
                pillTone: rowItem.pillTone
                Layout.maximumWidth: Math.max(80, rowLayout.width * 0.45)
            }
        }
    }

    inspectorContent: Item {
        id: insp

        function hasValue(value: var): bool {
            return value !== undefined && value !== null;
        }

        readonly property var detail: retimeBridge.selectedDetail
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
        readonly property var pairedTracks: insp.detail?.pairedTracks ?? []
        readonly property int audioTrackId: Number(insp.detail?.audioTrackId ?? -1)
        readonly property string audioName: String(insp.detail?.audioName ?? "")
        readonly property int wordMatchPct: Number(insp.detail?.wordMatchPct ?? -1)
        readonly property int matchedWords: Number(insp.detail?.matchedWords ?? -1)
        readonly property int totalWords: Number(insp.detail?.totalWords ?? -1)
        readonly property bool hasVadDefined: insp.hasValue(insp.detail?.hasVad)
        readonly property bool hasVad: insp.hasVadDefined && Boolean(insp.detail?.hasVad)
        readonly property int totalCues: Number(insp.detail?.totalCues ?? -1)
        readonly property int untouchedBlocks: Number(insp.detail?.untouchedBlocks ?? 0)
        // RetimeReportBridge omits absent move durations as invalid QVariants so -1 ms moves remain distinct.
        readonly property bool hasMoveStats: insp.hasValue(insp.detail?.medianMoveMs)
                                             && insp.hasValue(insp.detail?.p90MoveMs)
                                             && insp.hasValue(insp.detail?.maxMoveMs)
        readonly property int medianMoveMs: insp.hasMoveStats
                                           ? Number(insp.detail?.medianMoveMs) : 0
        readonly property int p90MoveMs: insp.hasMoveStats ? Number(insp.detail?.p90MoveMs) : 0
        readonly property int maxMoveMs: insp.hasMoveStats ? Number(insp.detail?.maxMoveMs) : 0
        readonly property int vadConfirmed: Number(insp.detail?.vadConfirmed ?? -1)
        readonly property int wordOnly: Number(insp.detail?.wordOnly ?? -1)
        readonly property int gapFilled: Number(insp.detail?.gapFilled ?? -1)
        readonly property int shifted: Number(insp.detail?.shifted ?? -1)
        readonly property int sound: Number(insp.detail?.sound ?? -1)
        readonly property bool hasPlacementBreakdown: insp.vadConfirmed >= 0 && insp.wordOnly >= 0
                                                      && insp.gapFilled >= 0 && insp.shifted >= 0
                                                      && insp.sound >= 0
        readonly property int flaggedCount: Number(insp.detail?.flaggedCount ?? 0)
        readonly property string skipReason: String(insp.detail?.skipReason ?? "")
        readonly property int sid: Number(insp.detail?.sid ?? 0)
        readonly property int audioAid: Number(insp.detail?.audioAid ?? 0)
        readonly property real sampleMs: Number(insp.detail?.sampleMs ?? -1)
        readonly property var flaggedCues: insp.detail?.flaggedCues ?? []

        function videoTitle(): string {
            return insp.trackName !== ""
                   ? qsTr("%1 · Track %2 (%3)")
                     .arg(insp.fileLabel, String(insp.trackId), insp.trackName)
                   : qsTr("%1 · Track %2").arg(insp.fileLabel, String(insp.trackId));
        }

        implicitHeight: inspBody.implicitHeight + 24

        ColumnLayout {
            id: inspBody

            x: 12
            y: 12
            width: Math.max(0, insp.width - 24)
            spacing: 10

            Label {
                objectName: "retimeInspectorEmpty"
                visible: !insp.hasDetail
                text: qsTr("Run a preview to inspect ASR subtitle retiming.")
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
                    objectName: insp.isError ? "retimeInspectorError" : "retimeInspectorEmptyFile"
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
                        objectName: "retimeInspectorTitle"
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
                        objectName: "retimeShowVideoButton"
                        text: qsTr("Show in Video")
                        visible: insp.sampleMs >= 0 && insp.sid > 0
                        focusPolicy: Qt.NoFocus
                        onClicked: win.showInVideo(insp.filePath, insp.sampleMs, false, insp.sid,
                                                   insp.audioAid, false, false, insp.videoTitle(),
                                                   [])
                    }

                    VerdictPill {
                        objectName: "retimeInspectorPill"
                        labelObjectName: "retimeInspectorVerdict"
                        pillText: insp.verdictLabel
                        pillTone: win.verdictColor(insp.verdictKind, false, false)
                        Layout.maximumWidth: Math.max(100, inspBody.width * 0.45)
                    }
                }

                Frame {
                    objectName: "retimeTruncatedFrame"
                    visible: insp.truncatedWarning !== ""
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0

                    contentItem: Label {
                        objectName: "retimeTruncatedLabel"
                        text: insp.truncatedWarning
                        textFormat: Text.PlainText
                        color: win.darkPalette ? "#e3b341" : "#9a6700"
                        wrapMode: Text.Wrap
                    }
                }

                Label {
                    objectName: "retimeInspectorPaired"
                    visible: insp.pairedTracks.length > 0
                    text: {
                        const list = [];
                        for (let i = 0; i < insp.pairedTracks.length; ++i) {
                            const pt = insp.pairedTracks[i];
                            const id = Number(pt.trackId ?? -1);
                            const name = String(pt.trackName ?? "");
                            list.push(name !== ""
                                      ? qsTr("Track %1 (%2)").arg(id).arg(name)
                                      : qsTr("Track %1").arg(id));
                        }
                        return qsTr("Paired tracks: %1").arg(list.join(", "));
                    }
                    textFormat: Text.PlainText
                    wrapMode: Text.Wrap
                    Layout.fillWidth: true
                }

                Label {
                    objectName: "retimeInspectorMatch"
                    visible: text !== ""
                    text: {
                        const parts = [];
                        if (insp.audioTrackId >= 0) {
                            parts.push(insp.audioName !== ""
                                       ? qsTr("Audio track %1 (%2)")
                                         .arg(insp.audioTrackId)
                                         .arg(insp.audioName)
                                       : qsTr("Audio track %1").arg(insp.audioTrackId));
                        }
                        if (insp.wordMatchPct >= 0) {
                            if (insp.matchedWords >= 0 && insp.totalWords >= 0) {
                                parts.push(qsTr("%1% word match (%2/%3 words)")
                                           .arg(insp.wordMatchPct)
                                           .arg(insp.matchedWords)
                                           .arg(insp.totalWords));
                            } else if (insp.matchedWords >= 0) {
                                parts.push(qsTr("%1% word match (%2 matched)")
                                           .arg(insp.wordMatchPct)
                                           .arg(insp.matchedWords));
                            } else {
                                parts.push(qsTr("%1% word match").arg(insp.wordMatchPct));
                            }
                        }
                        if (insp.hasVadDefined) {
                            parts.push(insp.hasVad ? qsTr("VAD") : qsTr("no VAD"));
                        }
                        return parts.join(" · ");
                    }
                    textFormat: Text.PlainText
                    wrapMode: Text.Wrap
                    Layout.fillWidth: true
                }

                Label {
                    objectName: "retimeInspectorMoves"
                    visible: insp.hasMoveStats
                    text: insp.hasMoveStats
                          ? qsTr("Moves: median %1 ms · p90 %2 ms · max %3 ms")
                            .arg(insp.medianMoveMs)
                            .arg(insp.p90MoveMs)
                            .arg(insp.maxMoveMs)
                          : ""
                    textFormat: Text.PlainText
                    wrapMode: Text.Wrap
                    Layout.fillWidth: true
                }

                Label {
                    objectName: "retimeInspectorUntouched"
                    visible: insp.untouchedBlocks > 0
                    text: qsTr("%1 non-dialogue untouched").arg(insp.untouchedBlocks)
                    textFormat: Text.PlainText
                    opacity: 0.8
                    wrapMode: Text.Wrap
                    Layout.fillWidth: true
                }

                Label {
                    objectName: "retimeInspectorBreakdown"
                    visible: insp.hasPlacementBreakdown
                    text: insp.hasPlacementBreakdown
                          ? qsTr("Cues (%1): %2 VAD-confirmed, %3 word-only, %4 gap-filled, "
                                 + "%5 shifted, %6 sound")
                            .arg(insp.totalCues >= 0 ? insp.totalCues : 0)
                            .arg(insp.vadConfirmed)
                            .arg(insp.wordOnly)
                            .arg(insp.gapFilled)
                            .arg(insp.shifted)
                            .arg(insp.sound)
                          : ""
                    textFormat: Text.PlainText
                    wrapMode: Text.Wrap
                    Layout.fillWidth: true
                }

                Label {
                    objectName: "retimeInspectorNote"
                    visible: insp.skipReason !== ""
                    text: insp.skipReason
                    textFormat: Text.PlainText
                    color: insp.verdictKind === "readError"
                           ? (win.darkPalette ? "#ff7b72" : "#c62828")
                           : win.palette.windowText
                    wrapMode: Text.Wrap
                    Layout.fillWidth: true
                }

                ColumnLayout {
                    visible: insp.flaggedCues.length > 0
                    spacing: 6
                    Layout.topMargin: 2
                    Layout.fillWidth: true

                    Label {
                        objectName: "retimeFlaggedHeading"
                        text: qsTr("Flagged cues (%1)")
                              .arg(insp.flaggedCount > 0
                                   ? insp.flaggedCount
                                   : insp.flaggedCues.length)
                        textFormat: Text.PlainText
                        font.bold: true
                        opacity: 0.85
                        wrapMode: Text.Wrap
                        Layout.fillWidth: true
                    }

                    Repeater {
                        model: insp.flaggedCues

                        ColumnLayout {
                            id: cueRow

                            required property int index
                            required property var modelData

                            readonly property int cueNumber:
                                Number(cueRow.modelData?.cueNumber ?? 0)
                            readonly property string oldRange:
                                String(cueRow.modelData?.oldRange ?? "")
                            readonly property string newRange:
                                String(cueRow.modelData?.newRange ?? "")
                            readonly property int moveMs: Number(cueRow.modelData?.moveMs ?? 0)
                            readonly property string moveSign: cueRow.moveMs >= 0 ? "+" : ""
                            readonly property real newStartMs: Number(cueRow.modelData?.newStartMs ?? -1)
                            readonly property string reason:
                                String(cueRow.modelData?.reason ?? "")
                            readonly property string textPreview:
                                String(cueRow.modelData?.textPreview ?? "")

                            objectName: "retimeCueRow" + cueRow.index
                            spacing: 2
                            Layout.topMargin: 2
                            Layout.fillWidth: true

                            RowLayout {
                                spacing: 6
                                Layout.fillWidth: true

                                Label {
                                    text: qsTr("#%1 · %2 → %3 (%4%5 ms)")
                                          .arg(cueRow.cueNumber)
                                          .arg(cueRow.oldRange, cueRow.newRange, cueRow.moveSign)
                                          .arg(cueRow.moveMs)
                                    textFormat: Text.PlainText
                                    font.bold: true
                                    wrapMode: Text.Wrap
                                    Layout.fillWidth: true
                                    Layout.minimumWidth: 0
                                }

                                Button {
                                    objectName: "retimeCuePlayButton" + cueRow.index
                                    text: qsTr("Play")
                                    visible: insp.sid > 0 && cueRow.newStartMs >= 0
                                    focusPolicy: Qt.NoFocus
                                    onClicked: win.showInVideo(insp.filePath, cueRow.newStartMs,
                                                               false, insp.sid, insp.audioAid,
                                                               false, false, insp.videoTitle(), [])
                                }
                            }

                            Label {
                                visible: text !== ""
                                text: cueRow.reason
                                textFormat: Text.PlainText
                                opacity: 0.75
                                wrapMode: Text.Wrap
                                Layout.fillWidth: true
                            }

                            Label {
                                visible: text !== ""
                                text: cueRow.textPreview
                                textFormat: Text.PlainText
                                wrapMode: Text.Wrap
                                Layout.fillWidth: true
                            }
                        }
                    }
                }
            }
        }
    }
}
