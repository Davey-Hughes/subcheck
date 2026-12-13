// Modal ASR model download dialog for Tools ▸ Download ASR Models…. Opens in a Popup.Window above
// the embedded video window, seeds the destination folder from core's XDG/macOS default, streams
// download and SHA-256 verification progress off-thread via AsrModelsBridge with cooperative
// cancellation, displays the resulting `[asr]` TOML snippet to copy without editing config.toml,
// and restores window activation and review focus when closed.
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls
import QtQuick.Dialogs
import QtQuick.Layouts
import Subcheck

Dialog {
    id: dialog

    required property SessionBridge bridge
    required property ApplicationWindow parentWindow
    required property bool otherDialogsOpen
    required property bool videoOut

    property bool restoreActivation: false
    property bool syncingDirFromField: false
    property bool copied: false

    readonly property bool darkPalette: dialog.palette.window.hslLightness < 0.5

    signal restoreFocus

    function openDialog() {
        if (dialog.visible) {
            return;
        }
        dialog.copied = false;
        copiedTimer.stop();
        asrModelsBridge.reset();
        if (dialog.videoOut) {
            dialog.parentWindow.requestActivate();
        }
        dialog.open();
    }

    objectName: "asrModelsDialog"
    title: qsTr("Download ASR Models")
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
    closePolicy: asrModelsBridge.running ? Popup.NoAutoClose : Popup.CloseOnEscape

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
    onClosed: {
        copiedTimer.stop();
        if (asrModelsBridge.running) {
            asrModelsBridge.closeRun();
        }
        Qt.callLater(() => {
            if (!dialog.visible && !dialog.otherDialogsOpen && dialog.bridge.fatal === "") {
                if (dialog.restoreActivation) {
                    dialog.parentWindow.requestActivate();
                }
                if (!dialog.bridge.editing) {
                    dialog.restoreFocus();
                }
            }
        });
    }

    AsrModelsBridge {
        id: asrModelsBridge

        objectName: "asrModelsBridge"

        onDestDirChanged: {
            if (!dialog.syncingDirFromField && dirField.text !== asrModelsBridge.destDir) {
                dirField.text = asrModelsBridge.destDir;
            }
        }
    }

    Timer {
        id: copiedTimer

        interval: 2500
        repeat: false
        onTriggered: dialog.copied = false
    }

    FolderDialog {
        id: folderPicker

        objectName: "asrModelsFolderPicker"
        title: qsTr("Choose Models Folder")
        onAccepted: {
            const local = dialog.bridge.urlToLocalPath(folderPicker.selectedFolder);
            if (local.length > 0) {
                asrModelsBridge.destDir = local;
            }
        }
    }

    contentItem: ScrollView {
        id: formScroll

        objectName: "asrModelsScroll"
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
                text: qsTr("Destination folder")
                textFormat: Text.PlainText
                font.bold: true
                Layout.fillWidth: true
            }

            RowLayout {
                spacing: 8
                Layout.fillWidth: true

                TextField {
                    id: dirField

                    objectName: "asrModelsDirField"
                    enabled: !asrModelsBridge.running
                    placeholderText: qsTr("Directory for GGML models")
                    Accessible.name: qsTr("Destination folder")
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    onTextChanged: {
                        if (dirField.text !== asrModelsBridge.destDir) {
                            // Keep bridge in sync without clobbering user edits mid-typing.
                            dialog.syncingDirFromField = true;
                            try {
                                asrModelsBridge.destDir = dirField.text;
                            } finally {
                                dialog.syncingDirFromField = false;
                            }
                        }
                    }
                    onAccepted: {
                        if (asrModelsBridge.canStart) {
                            asrModelsBridge.start();
                        }
                    }
                }
                Button {
                    id: dirBrowseButton

                    objectName: "asrModelsDirBrowse"
                    text: qsTr("Browse…")
                    enabled: !asrModelsBridge.running
                    onClicked: {
                        folderPicker.currentFolder = asrModelsBridge.destFolderUrl();
                        folderPicker.open();
                    }
                }
            }

            CheckBox {
                id: vadOnlyCheck

                objectName: "asrModelsVadOnlyCheck"
                enabled: !asrModelsBridge.running
                checked: asrModelsBridge.vadOnly
                text: qsTr("Download Silero VAD model only (for external ASR)")
                Layout.fillWidth: true
                onToggled: {
                    const next = vadOnlyCheck.checked;
                    vadOnlyCheck.checked = Qt.binding(() => asrModelsBridge.vadOnly);
                    asrModelsBridge.vadOnly = next;
                }
            }

            CheckBox {
                id: forceCheck

                objectName: "asrModelsForceCheck"
                enabled: !asrModelsBridge.running
                checked: asrModelsBridge.force
                text: qsTr("Re-download and overwrite existing files")
                Layout.fillWidth: true
                onToggled: {
                    const next = forceCheck.checked;
                    forceCheck.checked = Qt.binding(() => asrModelsBridge.force);
                    asrModelsBridge.force = next;
                }
            }

            ProgressBar {
                id: progressBar

                objectName: "asrModelsProgress"
                visible: asrModelsBridge.running
                indeterminate: asrModelsBridge.progressIndeterminate
                value: asrModelsBridge.progressValue
                Layout.fillWidth: true
            }

            Label {
                id: statusLabel

                objectName: "asrModelsStatus"
                visible: text !== ""
                text: asrModelsBridge.statusMessage
                textFormat: Text.PlainText
                color: asrModelsBridge.statusIsError
                       ? (dialog.darkPalette ? "#ff7b72" : "#c62828")
                       : dialog.palette.windowText
                opacity: asrModelsBridge.statusIsError ? 1.0 : 0.85
                wrapMode: Text.Wrap
                Layout.fillWidth: true
            }

            Label {
                id: noAsrWarning

                objectName: "asrModelsNoAsrWarning"
                visible: !asrModelsBridge.hasAsrFeature
                text: qsTr("Note: this build was compiled without `--features asr` (--no-default-features). Rebuild with `--features asr` to use local Whisper (`model`) and Silero VAD (`vad_model`).")
                textFormat: Text.PlainText
                color: dialog.darkPalette ? "#e3b341" : "#9a6700"
                wrapMode: Text.Wrap
                Layout.fillWidth: true
            }

            ColumnLayout {
                id: snippetSection

                visible: asrModelsBridge.snippet !== ""
                spacing: 8
                Layout.topMargin: 4
                Layout.fillWidth: true

                Label {
                    id: snippetHeading

                    objectName: "asrModelsSnippetHeading"
                    text: asrModelsBridge.configPath !== ""
                          ? qsTr("Add to %1:").arg(asrModelsBridge.configPath)
                          : qsTr("Add to config.toml:")
                    textFormat: Text.PlainText
                    font.bold: true
                    wrapMode: Text.Wrap
                    Layout.fillWidth: true
                }

                Frame {
                    Layout.fillWidth: true
                    Layout.minimumHeight: 64
                    Layout.preferredHeight: Math.min(Math.max(88, Math.ceil(snippetArea.implicitHeight) + 20),
                                                     220)

                    ScrollView {
                        id: snippetScroll

                        anchors.fill: parent
                        clip: true
                        contentWidth: availableWidth
                        ScrollBar.vertical: ListScrollBar {
                            id: snippetBar
                        }

                        TextArea {
                            id: snippetArea

                            objectName: "asrModelsSnippet"
                            readOnly: true
                            selectByMouse: true
                            text: asrModelsBridge.snippet
                            textFormat: TextEdit.PlainText
                            wrapMode: TextEdit.Wrap
                            font.family: "monospace"
                            font.pointSize: dialog.font.pointSize
                            rightPadding: plainSnippet.rightPadding + snippetBar.room
                            Accessible.name: qsTr("ASR configuration snippet")

                            // Plain area of the style's own so rightPadding reads its inset
                            // without a binding loop or assuming symmetric insets.
                            TextArea {
                                id: plainSnippet

                                font: snippetArea.font
                                visible: false
                                Accessible.ignored: true
                            }
                        }
                    }
                }

                RowLayout {
                    spacing: 8
                    Layout.fillWidth: true

                    Button {
                        id: copySnippetButton

                        objectName: "asrModelsCopySnippet"
                        text: qsTr("Copy Snippet")
                        onClicked: {
                            asrModelsBridge.copySnippet();
                            dialog.copied = true;
                            copiedTimer.restart();
                        }
                    }
                    Label {
                        id: copiedLabel

                        objectName: "asrModelsCopied"
                        visible: dialog.copied
                        text: qsTr("Copied")
                        textFormat: Text.PlainText
                        opacity: 0.85
                    }
                    Item {
                        Layout.fillWidth: true
                    }
                }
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

            objectName: "asrModelsClose"
            text: asrModelsBridge.running
                  ? (asrModelsBridge.cancelling ? qsTr("Cancelling…") : qsTr("Cancel Download"))
                  : qsTr("Close")
            enabled: !asrModelsBridge.cancelling
            Layout.bottomMargin: 8
            onClicked: {
                if (asrModelsBridge.running) {
                    asrModelsBridge.cancel();
                } else {
                    dialog.close();
                }
            }
            Keys.onReturnPressed: closeButton.clicked()
            Keys.onEnterPressed: closeButton.clicked()
        }
        Button {
            id: startButton

            objectName: "asrModelsStart"
            text: asrModelsBridge.running ? qsTr("Downloading…") : qsTr("Download")
            highlighted: true
            enabled: asrModelsBridge.canStart
            Layout.rightMargin: 8
            Layout.bottomMargin: 8
            onClicked: asrModelsBridge.start()
            Keys.onReturnPressed: startButton.clicked()
            Keys.onEnterPressed: startButton.clicked()
        }
    }
}
