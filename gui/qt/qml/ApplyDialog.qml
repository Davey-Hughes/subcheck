// Modal Apply options and standalone folder Apply dialog for File ▸ Apply Fixes… (Shift+A).
// Opens in a Popup.Window above the embedded video window, lets the user pick a target (current
// review, stored review, or folder on disk) and mode (Apply, Preview, Export tracks, or Check
// remuxes), preserves the user's own Full Check preference when unchecked backups visually force
// it on, discards unsaved toggles on Cancel, and dispatches Action::RunApply via SessionBridge.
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
    property string targetKind: "current"
    property string applyMode: "apply"
    property bool userFullCheck: false

    readonly property bool darkPalette: dialog.palette.window.hslLightness < 0.5
    readonly property bool fullCheckForced: dialog.applyMode === "apply"
                                          && !keepBackupCheck.checked
    readonly property bool fullCheckEnabled: (dialog.applyMode === "apply"
                                              && keepBackupCheck.checked)
                                           || dialog.applyMode === "check"
    readonly property bool targetValid: {
        if (dialog.targetKind === "current") {
            return dialog.bridge.hasReview && dialog.bridge.applyFixesCount > 0;
        }
        if (dialog.targetKind === "folder") {
            return reviewCombo.currentIndex >= 0 && reviewCombo.count > 0
                   && String(reviewCombo.currentValue || "").length > 0;
        }
        return targetFolderPathField.text.trim().length > 0;
    }
    readonly property bool canSubmit: dialog.targetValid
                                    && (dialog.applyMode !== "tracksOnly"
                                        || tracksDirField.text.trim().length > 0)
    readonly property string startButtonLabel: {
        switch (dialog.applyMode) {
        case "dryRun":
            return qsTr("Preview Fixes");
        case "tracksOnly":
            return qsTr("Export Tracks");
        case "check":
            return qsTr("Check Remuxes");
        default:
            return qsTr("Apply Fixes");
        }
    }
    readonly property string currentSummaryText: {
        if (!dialog.bridge.hasReview) {
            return "";
        }
        const fixes = dialog.bridge.applyFixesCount;
        if (fixes <= 0) {
            return qsTr("No accepted fixes in this review");
        }
        const files = dialog.bridge.applyFilesCount;
        const already = dialog.bridge.applyAlreadyCount;
        const fixesWord = fixes === 1 ? qsTr("1 fix") : qsTr("%1 fixes").arg(fixes);
        const filesWord = files === 1 ? qsTr("1 episode") : qsTr("%1 episodes").arg(files);
        const base = qsTr("%1 in %2").arg(fixesWord, filesWord);
        return already > 0 ? qsTr("%1 · %2 already applied").arg(base).arg(already) : base;
    }

    signal restoreFocus

    function syncRadios() {
        targetCurrentRadio.checked = dialog.targetKind === "current";
        targetReviewRadio.checked = dialog.targetKind === "folder";
        targetFolderRadio.checked = dialog.targetKind === "path";
        modeApplyRadio.checked = dialog.applyMode === "apply";
        modePreviewRadio.checked = dialog.applyMode === "dryRun";
        modeTracksOnlyRadio.checked = dialog.applyMode === "tracksOnly";
        modeCheckRadio.checked = dialog.applyMode === "check";
    }

    function syncFullCheckDisplay() {
        fullCheckBox.checked = dialog.fullCheckForced || dialog.userFullCheck;
    }

    function openDialog() {
        if (dialog.visible) {
            return;
        }
        dialog.applyMode = "apply";
        keepBackupCheck.checked = dialog.settings.applyKeepBackup;
        dialog.userFullCheck = dialog.settings.applyFullCheck;
        dialog.syncFullCheckDisplay();
        karaokeCheck.checked = dialog.settings.applyKaraoke;
        tracksDirField.text = dialog.settings.lastTracksDir;
        targetFolderPathField.text = "";

        if (dialog.bridge.hasReview) {
            dialog.targetKind = "current";
        } else if (dialog.bridge.folders.rowCount() > 0) {
            dialog.targetKind = "folder";
        } else {
            dialog.targetKind = "path";
        }
        dialog.syncRadios();

        if (reviewCombo.count > 0) {
            const openIdx = dialog.bridge.folders.openRow();
            reviewCombo.currentIndex = openIdx >= 0 && openIdx < reviewCombo.count ? openIdx : 0;
        } else {
            reviewCombo.currentIndex = -1;
        }

        if (dialog.videoOut) {
            dialog.parentWindow.requestActivate();
        }
        dialog.open();
    }

    function startApply() {
        if (!startButton.enabled || !dialog.bridge.canOpenApply) {
            return;
        }
        dialog.settings.applyKeepBackup = keepBackupCheck.checked;
        dialog.settings.applyFullCheck = dialog.userFullCheck;
        dialog.settings.applyKaraoke = karaokeCheck.checked;
        const tracksDir = tracksDirField.text.trim();
        if (dialog.applyMode === "tracksOnly") {
            dialog.settings.lastTracksDir = tracksDir;
        }
        let targetPath = "";
        if (dialog.targetKind === "folder") {
            targetPath = String(reviewCombo.currentValue || "");
        } else if (dialog.targetKind === "path") {
            targetPath = targetFolderPathField.text.trim();
        }
        dialog.bridge.runApply(dialog.targetKind, targetPath, dialog.applyMode,
                               keepBackupCheck.checked, dialog.userFullCheck,
                               tracksDir, karaokeCheck.checked);
        dialog.close();
    }

    objectName: "applyDialog"
    title: qsTr("Apply Fixes")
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
    closePolicy: Popup.CloseOnEscape

    onTargetKindChanged: dialog.syncRadios()
    onApplyModeChanged: dialog.syncRadios()
    onFullCheckForcedChanged: dialog.syncFullCheckDisplay()
    onUserFullCheckChanged: dialog.syncFullCheckDisplay()

    onOpened: {
        footerRow.ensurePolished();
        const view = formScroll.contentItem as Flickable;
        if (view) {
            view.contentY = view.originY;
        }
        cancelButton.forceActiveFocus();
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

    ButtonGroup {
        id: targetGroup
    }

    ButtonGroup {
        id: modeGroup
    }

    FolderDialog {
        id: targetFolderPicker

        title: qsTr("Choose Folder")
        onAccepted: {
            const local = dialog.bridge.urlToLocalPath(targetFolderPicker.selectedFolder);
            if (local.length > 0) {
                targetFolderPathField.text = local;
                dialog.settings.lastScanDir = local;
                dialog.targetKind = "path";
            }
        }
    }

    FolderDialog {
        id: tracksFolderPicker

        title: qsTr("Choose Export Folder")
        onAccepted: {
            const local = dialog.bridge.urlToLocalPath(tracksFolderPicker.selectedFolder);
            if (local.length > 0) {
                tracksDirField.text = local;
                dialog.settings.lastTracksDir = local;
            }
        }
    }

    contentItem: ScrollView {
        id: formScroll

        objectName: "applyScroll"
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
                text: qsTr("Target")
                textFormat: Text.PlainText
                font.bold: true
                Layout.fillWidth: true
            }

            RadioButton {
                id: targetCurrentRadio

                objectName: "applyTargetCurrent"
                visible: dialog.bridge.hasReview
                text: qsTr("Current review")
                ButtonGroup.group: targetGroup
                Layout.fillWidth: true
                onCheckedChanged: {
                    if (checked) {
                        dialog.targetKind = "current";
                    }
                }
            }

            Label {
                id: currentSummaryLabel

                objectName: "applyCurrentSummary"
                visible: dialog.bridge.hasReview
                text: dialog.currentSummaryText
                textFormat: Text.PlainText
                opacity: 0.7
                wrapMode: Text.Wrap
                Layout.leftMargin: 24
                Layout.fillWidth: true
            }

            RadioButton {
                id: targetReviewRadio

                objectName: "applyTargetReview"
                visible: reviewCombo.count > 0
                text: qsTr("Stored review")
                ButtonGroup.group: targetGroup
                Layout.fillWidth: true
                onCheckedChanged: {
                    if (checked) {
                        dialog.targetKind = "folder";
                    }
                }
            }

            ComboBox {
                id: reviewCombo

                objectName: "applyTargetReviewCombo"
                visible: reviewCombo.count > 0
                enabled: reviewCombo.count > 0
                model: dialog.bridge.folders
                textRole: "name"
                valueRole: "path"
                Accessible.name: qsTr("Stored review")
                Layout.leftMargin: 24
                Layout.fillWidth: true
                Layout.minimumWidth: 0
                onActivated: dialog.targetKind = "folder"

                HoverHandler {
                    id: reviewComboHover
                }
                ToolTip {
                    id: reviewComboTip

                    text: reviewCombo.currentValue ? String(reviewCombo.currentValue) : ""
                    visible: reviewComboHover.hovered && text !== ""
                    delay: 500

                    contentItem: Text {
                        text: reviewComboTip.text
                        textFormat: Text.PlainText
                        font: reviewComboTip.font
                        color: reviewComboTip.palette.toolTipText
                        wrapMode: Text.Wrap
                    }
                }
            }

            RadioButton {
                id: targetFolderRadio

                objectName: "applyTargetFolder"
                text: qsTr("Folder on disk")
                ButtonGroup.group: targetGroup
                Layout.fillWidth: true
                onCheckedChanged: {
                    if (checked) {
                        dialog.targetKind = "path";
                    }
                }
            }

            RowLayout {
                spacing: 8
                Layout.leftMargin: 24
                Layout.fillWidth: true

                TextField {
                    id: targetFolderPathField

                    objectName: "applyTargetFolderPath"
                    readOnly: true
                    placeholderText: qsTr("No folder selected")
                    Accessible.name: qsTr("Folder on disk")
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                }
                Button {
                    id: targetBrowseButton

                    objectName: "applyTargetBrowse"
                    text: qsTr("Browse…")
                    onClicked: {
                        targetFolderPicker.currentFolder = dialog.settings.lastScanFolderUrl();
                        targetFolderPicker.open();
                    }
                }
            }

            Label {
                text: qsTr("Mode")
                textFormat: Text.PlainText
                font.bold: true
                Layout.topMargin: 4
                Layout.fillWidth: true
            }

            RadioButton {
                id: modeApplyRadio

                objectName: "applyModeApply"
                text: qsTr("Apply fixes")
                ButtonGroup.group: modeGroup
                Layout.fillWidth: true
                onCheckedChanged: {
                    if (checked) {
                        dialog.applyMode = "apply";
                    }
                }
            }
            Label {
                text: qsTr("Remux, verify, and swap MKVs in place")
                textFormat: Text.PlainText
                opacity: 0.7
                wrapMode: Text.Wrap
                Layout.leftMargin: 24
                Layout.fillWidth: true
            }

            RadioButton {
                id: modePreviewRadio

                objectName: "applyModePreview"
                text: qsTr("Preview (dry run)")
                ButtonGroup.group: modeGroup
                Layout.fillWidth: true
                onCheckedChanged: {
                    if (checked) {
                        dialog.applyMode = "dryRun";
                    }
                }
            }
            Label {
                text: qsTr("Show what would change without writing files")
                textFormat: Text.PlainText
                opacity: 0.7
                wrapMode: Text.Wrap
                Layout.leftMargin: 24
                Layout.fillWidth: true
            }

            RadioButton {
                id: modeTracksOnlyRadio

                objectName: "applyModeTracksOnly"
                text: qsTr("Export tracks only")
                ButtonGroup.group: modeGroup
                Layout.fillWidth: true
                onCheckedChanged: {
                    if (checked) {
                        dialog.applyMode = "tracksOnly";
                    }
                }
            }
            Label {
                text: qsTr("Write fixed subtitle tracks and mkvmerge commands")
                textFormat: Text.PlainText
                opacity: 0.7
                wrapMode: Text.Wrap
                Layout.leftMargin: 24
                Layout.fillWidth: true
            }

            RowLayout {
                visible: dialog.applyMode === "tracksOnly"
                spacing: 8
                Layout.leftMargin: 24
                Layout.fillWidth: true

                TextField {
                    id: tracksDirField

                    objectName: "applyTracksDirField"
                    placeholderText: qsTr("Export folder")
                    Accessible.name: qsTr("Export folder")
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    onAccepted: dialog.startApply()
                }
                Button {
                    id: tracksBrowseButton

                    objectName: "applyTracksBrowse"
                    text: qsTr("Browse…")
                    onClicked: {
                        tracksFolderPicker.currentFolder = dialog.settings.lastTracksFolderUrl();
                        tracksFolderPicker.open();
                    }
                }
            }

            RadioButton {
                id: modeCheckRadio

                objectName: "applyModeCheck"
                text: qsTr("Check remuxes")
                ButtonGroup.group: modeGroup
                Layout.fillWidth: true
                onCheckedChanged: {
                    if (checked) {
                        dialog.applyMode = "check";
                    }
                }
            }
            Label {
                text: qsTr("Verify .<name>.mkv.subcheck remuxes against originals")
                textFormat: Text.PlainText
                opacity: 0.7
                wrapMode: Text.Wrap
                Layout.leftMargin: 24
                Layout.fillWidth: true
            }

            Label {
                text: qsTr("Options")
                textFormat: Text.PlainText
                font.bold: true
                Layout.topMargin: 4
                Layout.fillWidth: true
            }

            CheckBox {
                id: keepBackupCheck

                objectName: "applyKeepBackupCheck"
                text: qsTr("Keep .orig backups")
                enabled: dialog.applyMode === "apply"
                Layout.fillWidth: true
            }

            // The box comes back unticked once an apply was started that way, and Apply Fixes then
            // starts at once: said beside it in a warning's colour, as the Extract dialog's hint
            // is, where the other notes here are dimmed.
            Label {
                id: noBackupNote

                objectName: "applyNoBackupNote"
                visible: dialog.applyMode === "apply" && !keepBackupCheck.checked
                text: qsTr("Originals will be replaced with no backup kept.")
                textFormat: Text.PlainText
                color: dialog.darkPalette ? "#e3b341" : "#9a6700"
                wrapMode: Text.Wrap
                Layout.leftMargin: 24
                Layout.fillWidth: true
            }

            CheckBox {
                id: fullCheckBox

                objectName: "applyFullCheck"
                text: qsTr("Full frame-by-frame verification")
                enabled: dialog.fullCheckEnabled
                Layout.fillWidth: true
                onToggled: dialog.userFullCheck = fullCheckBox.checked
            }

            Label {
                id: fullRequiredNote

                objectName: "applyFullRequiredNote"
                visible: dialog.fullCheckForced
                text: qsTr("Required when backups are off")
                textFormat: Text.PlainText
                opacity: 0.7
                wrapMode: Text.Wrap
                Layout.leftMargin: 24
                Layout.fillWidth: true
            }

            CheckBox {
                id: karaokeCheck

                objectName: "applyKaraokeCheck"
                text: qsTr("Fix per-letter karaoke")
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
            id: cancelButton

            objectName: "applyCancel"
            text: qsTr("Cancel")
            Layout.bottomMargin: 8
            onClicked: dialog.close()
            Keys.onReturnPressed: cancelButton.clicked()
            Keys.onEnterPressed: cancelButton.clicked()
        }
        Button {
            id: startButton

            objectName: "applyStart"
            text: dialog.startButtonLabel
            highlighted: true
            enabled: dialog.canSubmit
            Layout.rightMargin: 8
            Layout.bottomMargin: 8
            onClicked: dialog.startApply()
            Keys.onReturnPressed: startButton.clicked()
            Keys.onEnterPressed: startButton.clicked()
        }
    }
}
