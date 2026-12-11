// Modal subtitle extraction dialog for Tools ▸ Extract Subtitle Track…. Opens in a
// Popup.Window above the embedded video window, pre-fills Source MKV from the active review
// episode, inspects text subtitle tracks off-thread via ExtractBridge, updates default output
// beside the MKV until customized, guards against silent overwrite, and restores window
// activation and review focus when closed.
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls
import QtQuick.Dialogs
import QtQuick.Layouts
import Subcheck

Dialog {
    id: dialog

    required property SessionBridge bridge
    required property WindowSettings settings
    required property ApplicationWindow parentWindow
    required property bool otherDialogsOpen
    required property bool videoOut

    property bool restoreActivation: false
    property bool syncingOutputFromField: false

    readonly property bool darkPalette: dialog.palette.window.hslLightness < 0.5
    readonly property string selectedExtension: {
        const idx = extractBridge.selectedTrackIndex;
        if (idx >= 0 && idx < extractBridge.tracks.length) {
            return String(extractBridge.tracks[idx].extension || "");
        }
        return "";
    }

    signal restoreFocus

    function parentDirectory(filePath: string): string {
        const slash = Math.max(filePath.lastIndexOf("/"), filePath.lastIndexOf("\\"));
        if (slash > 0) {
            return filePath.slice(0, slash);
        }
        return slash === 0 ? "/" : "";
    }

    function openDialog() {
        if (dialog.visible) {
            return;
        }
        extractBridge.reset(dialog.bridge.currentEpisodePath());
        if (dialog.videoOut) {
            dialog.parentWindow.requestActivate();
        }
        dialog.open();
    }

    objectName: "extractDialog"
    title: qsTr("Extract Subtitle Track")
    anchors.centerIn: parent
    width: Math.min(dialog.parentWindow.width - 40,
                    Math.max(540, Math.ceil(footerRow.implicitWidth + dialog.leftPadding
                                            + dialog.rightPadding)))
    height: Math.min(dialog.parentWindow.height - 40, dialog.implicitHeight)
    // The video's own window would draw over an item popup.
    popupType: Popup.Window
    modal: true
    focus: true
    font: dialog.parentWindow.font
    closePolicy: extractBridge.extracting ? Popup.NoAutoClose : Popup.CloseOnEscape

    onOpened: {
        footerRow.ensurePolished();
        const view = formScroll.contentItem as Flickable;
        if (view) {
            view.contentY = view.originY;
        }
        closeButton.forceActiveFocus();
    }
    onAboutToHide: {
        // Qt clears the popup item's focus before the popup window gives up the keys.
        dialog.restoreActivation = dialog.parentWindow.active;
    }
    // The popup window can still be relinquishing focus when it emits closed.
    onClosed: Qt.callLater(() => {
        if (!dialog.visible && !dialog.otherDialogsOpen && dialog.bridge.fatal === "") {
            if (dialog.restoreActivation) {
                dialog.parentWindow.requestActivate();
            }
            if (!dialog.bridge.editing) {
                dialog.restoreFocus();
            }
        }
    })

    ExtractBridge {
        id: extractBridge

        objectName: "extractBridge"

        onOutputChanged: {
            if (!dialog.syncingOutputFromField && outputField.text !== extractBridge.outputPath) {
                outputField.text = extractBridge.outputPath;
            }
        }
    }

    FontMetrics {
        id: metrics

        font: dialog.font
    }

    FileDialog {
        id: sourcePicker

        title: qsTr("Choose MKV File")
        fileMode: FileDialog.OpenFile
        nameFilters: [qsTr("Matroska video (*.mkv *.MKV)")]
        onAccepted: {
            const local = dialog.bridge.urlToLocalPath(sourcePicker.selectedFile);
            if (local.length > 0) {
                extractBridge.setSourceFile(local);
                const parentDir = dialog.parentDirectory(local);
                if (parentDir.length > 0) {
                    dialog.settings.lastToolDir = parentDir;
                }
            }
        }
    }

    FileDialog {
        id: outputPicker

        objectName: "extractOutputPicker"
        title: qsTr("Save Extracted Subtitles")
        fileMode: FileDialog.SaveFile
        nameFilters: {
            if (dialog.selectedExtension === "ass") {
                return [qsTr("ASS subtitles (*.ass)"), qsTr("All files (*)")];
            }
            if (dialog.selectedExtension === "ssa") {
                return [qsTr("SSA subtitles (*.ssa)"), qsTr("All files (*)")];
            }
            if (dialog.selectedExtension === "srt") {
                return [qsTr("SRT subtitles (*.srt)"), qsTr("All files (*)")];
            }
            return [qsTr("Subtitle files (*.ass *.ssa *.srt)"), qsTr("All files (*)")];
        }
        onAccepted: {
            const local = dialog.bridge.urlToLocalPath(outputPicker.selectedFile);
            if (local.length > 0) {
                extractBridge.setOutputFile(local);
                const parentDir = dialog.parentDirectory(local);
                if (parentDir.length > 0) {
                    dialog.settings.lastExtractDir = parentDir;
                }
            }
        }
    }

    contentItem: ScrollView {
        id: formScroll

        objectName: "extractScroll"
        clip: true
        implicitHeight: formBody.implicitHeight
        contentHeight: formBody.implicitHeight
        contentWidth: availableWidth
        ScrollBar.vertical: ScrollBar {
            id: formScrollBar
        }

        ColumnLayout {
            id: formBody

            width: Math.max(0, formScroll.availableWidth - formScrollBar.implicitWidth)
            spacing: 10

            Label {
                text: qsTr("Source MKV")
                textFormat: Text.PlainText
                font.bold: true
                Layout.fillWidth: true
            }

            RowLayout {
                spacing: 8
                Layout.fillWidth: true

                TextField {
                    id: sourceField

                    objectName: "extractSourceField"
                    readOnly: true
                    text: extractBridge.sourcePath
                    placeholderText: qsTr("No MKV file selected")
                    Accessible.name: qsTr("Source MKV")
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                }
                Button {
                    id: sourceBrowseButton

                    objectName: "extractSourceBrowse"
                    text: qsTr("Browse…")
                    enabled: !extractBridge.extracting
                    onClicked: {
                        sourcePicker.currentFolder = dialog.settings.lastToolFolderUrl();
                        sourcePicker.open();
                    }
                }
            }

            Label {
                objectName: "extractTruncatedWarning"
                visible: extractBridge.truncatedWarning !== ""
                text: extractBridge.truncatedWarning
                textFormat: Text.PlainText
                color: dialog.darkPalette ? "#e3b341" : "#9a6700"
                wrapMode: Text.Wrap
                Layout.fillWidth: true
            }

            Label {
                text: qsTr("Subtitle track")
                textFormat: Text.PlainText
                font.bold: true
                Layout.topMargin: 4
                Layout.fillWidth: true
            }

            Frame {
                Layout.fillWidth: true
                implicitHeight: Math.max(Math.ceil(metrics.lineSpacing) + 28,
                                         Math.min(Math.max(trackList.count, 1)
                                                  * (Math.ceil(metrics.lineSpacing) + 18) + 16,
                                                  160))

                ListView {
                    id: trackList

                    objectName: "extractTrackList"
                    anchors.fill: parent
                    clip: true
                    boundsBehavior: Flickable.StopAtBounds
                    enabled: !extractBridge.extracting && !extractBridge.inspecting
                    model: extractBridge.tracks
                    currentIndex: extractBridge.selectedTrackIndex
                    ScrollBar.vertical: ListScrollBar {
                        id: trackListBar
                    }

                    Keys.onUpPressed: {
                        if (extractBridge.selectedTrackIndex > 0) {
                            extractBridge.selectTrack(extractBridge.selectedTrackIndex - 1);
                        }
                    }
                    Keys.onDownPressed: {
                        if (extractBridge.selectedTrackIndex + 1 < extractBridge.tracks.length) {
                            extractBridge.selectTrack(extractBridge.selectedTrackIndex + 1);
                        }
                    }

                    delegate: ItemDelegate {
                        id: trackRow

                        required property int index
                        required property var modelData

                        readonly property color ink: trackRow.highlighted
                                                     ? trackRow.palette.highlightedText
                                                     : trackRow.palette.text

                        objectName: "extractTrackItem" + trackRow.index
                        width: trackList.width - trackListBar.room
                        highlighted: trackRow.index === extractBridge.selectedTrackIndex
                        focusPolicy: Qt.NoFocus
                        onClicked: {
                            extractBridge.selectTrack(trackRow.index);
                            trackList.forceActiveFocus();
                        }

                        contentItem: Label {
                            text: String(trackRow.modelData.label || "")
                            textFormat: Text.PlainText
                            color: trackRow.ink
                            elide: Text.ElideRight
                        }
                    }

                    Label {
                        anchors.centerIn: parent
                        width: Math.max(0, trackList.width - 16)
                        visible: extractBridge.inspecting || trackList.count === 0
                        text: extractBridge.inspecting
                              ? qsTr("Inspecting tracks…")
                              : (extractBridge.sourcePath === ""
                                 ? qsTr("Choose an MKV file to list its subtitle tracks.")
                                 : qsTr("No text subtitle tracks found in this MKV."))
                        textFormat: Text.PlainText
                        horizontalAlignment: Text.AlignHCenter
                        opacity: 0.7
                        wrapMode: Text.Wrap
                    }
                }
            }

            Label {
                text: qsTr("Output file")
                textFormat: Text.PlainText
                font.bold: true
                Layout.topMargin: 4
                Layout.fillWidth: true
            }

            RowLayout {
                spacing: 8
                Layout.fillWidth: true

                TextField {
                    id: outputField

                    objectName: "extractOutputField"
                    enabled: !extractBridge.extracting
                    placeholderText: qsTr("Output subtitle path")
                    Accessible.name: qsTr("Output file")
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    onTextChanged: {
                        if (outputField.text !== extractBridge.outputPath) {
                            // Keep bridge path normalized without clobbering whitespace mid-typing.
                            dialog.syncingOutputFromField = true;
                            try {
                                extractBridge.setOutputFile(outputField.text);
                            } finally {
                                dialog.syncingOutputFromField = false;
                            }
                        }
                    }
                    onAccepted: {
                        if (extractBridge.canExtract) {
                            extractBridge.extract();
                        }
                    }
                }
                Button {
                    id: outputSaveAsButton

                    objectName: "extractOutputBrowse"
                    text: qsTr("Save As…")
                    enabled: !extractBridge.extracting && extractBridge.tracks.length > 0
                    onClicked: {
                        outputPicker.currentFolder =
                            dialog.settings.lastExtractFolderUrl(extractBridge.sourcePath);
                        outputPicker.selectedFile = extractBridge.outputPath !== ""
                            ? dialog.bridge.localPathToUrl(extractBridge.outputPath)
                            : "";
                        outputPicker.open();
                    }
                }
            }

            CheckBox {
                id: overwriteCheck

                objectName: "extractOverwriteCheck"
                visible: extractBridge.outputExists
                enabled: !extractBridge.extracting
                checked: extractBridge.overwrite
                text: qsTr("Overwrite existing file")
                Layout.fillWidth: true
                onToggled: {
                    const next = overwriteCheck.checked;
                    overwriteCheck.checked = Qt.binding(() => extractBridge.overwrite);
                    extractBridge.overwrite = next;
                }
            }

            Label {
                objectName: "extractOverwriteHint"
                visible: extractBridge.outputExists && !extractBridge.overwrite
                text: qsTr("Output file already exists.")
                textFormat: Text.PlainText
                color: dialog.darkPalette ? "#e3b341" : "#9a6700"
                wrapMode: Text.Wrap
                Layout.leftMargin: 24
                Layout.fillWidth: true
            }

            Label {
                id: statusLabel

                objectName: "extractStatus"
                visible: text !== ""
                text: extractBridge.statusMessage
                textFormat: Text.PlainText
                color: extractBridge.statusIsError
                       ? (dialog.darkPalette ? "#ff7b72" : "#c62828")
                       : dialog.palette.windowText
                opacity: extractBridge.statusIsError ? 1.0 : 0.85
                wrapMode: Text.Wrap
                Layout.fillWidth: true
            }
        }
    }

    footer: RowLayout {
        id: footerRow

        spacing: 8

        Item {
            Layout.fillWidth: true
            Layout.leftMargin: 8
        }
        Button {
            id: closeButton

            objectName: "extractClose"
            text: qsTr("Close")
            enabled: !extractBridge.extracting
            Layout.bottomMargin: 8
            onClicked: dialog.close()
            Keys.onReturnPressed: closeButton.clicked()
            Keys.onEnterPressed: closeButton.clicked()
        }
        Button {
            id: extractButton

            objectName: "extractStart"
            text: extractBridge.extracting ? qsTr("Extracting…") : qsTr("Extract")
            highlighted: true
            enabled: extractBridge.canExtract
            Layout.rightMargin: 8
            Layout.bottomMargin: 8
            onClicked: extractBridge.extract()
            Keys.onReturnPressed: extractButton.clicked()
            Keys.onEnterPressed: extractButton.clicked()
        }
    }
}
