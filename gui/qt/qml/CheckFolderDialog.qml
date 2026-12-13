// Modal scan setup dialog for Check a Folder… (Ctrl+N). Opens in a Popup.Window above the
// embedded video window, loads LLM entries and defaults from core's config.toml, lets the user
// pick folders or MKV files via native dialogs, and dispatches Action::StartScan via SessionBridge.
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

    property list<string> paths: []
    property list<string> llmValues: []
    property list<string> llmLabels: []
    property string configError: ""
    property bool asrConfigured: false
    property bool userAsrChecked: false
    property bool restoreActivation: false

    readonly property string currentLlmValue: llmCombo.currentIndex >= 0
                                              && llmCombo.currentIndex < dialog.llmValues.length
                                              ? dialog.llmValues[llmCombo.currentIndex] : ""
    readonly property bool isOllama: dialog.currentLlmValue === "__ollama__"

    signal restoreFocus

    function parentDirectory(filePath: string): string {
        const slash = Math.max(filePath.lastIndexOf("/"), filePath.lastIndexOf("\\"));
        if (slash > 0) {
            return filePath.slice(0, slash);
        }
        return slash === 0 ? "/" : "";
    }

    function addPaths(newPaths: list<string>) {
        if (!newPaths || newPaths.length === 0) {
            return;
        }
        const next = [];
        for (let i = 0; i < dialog.paths.length; ++i) {
            next.push(dialog.paths[i]);
        }
        for (let i = 0; i < newPaths.length; ++i) {
            const p = String(newPaths[i] || "");
            if (p.length > 0 && next.indexOf(p) === -1) {
                next.push(p);
            }
        }
        dialog.paths = next;
    }

    function removePath(index: int) {
        if (index < 0 || index >= dialog.paths.length) {
            return;
        }
        const next = [];
        for (let i = 0; i < dialog.paths.length; ++i) {
            if (i !== index) {
                next.push(dialog.paths[i]);
            }
        }
        dialog.paths = next;
    }

    function openDialog() {
        openDialogWithPaths([]);
    }

    function openDialogWithPaths(initialPaths: list<string>) {
        if (dialog.visible) {
            return;
        }
        const cfg = dialog.bridge.loadScanConfig();
        const entries = cfg["entries"] || [];
        const presets = cfg["presets"] || [];
        const defaultLlm = cfg["defaultLlm"] ? String(cfg["defaultLlm"]) : "";
        const err = cfg["configError"] ? String(cfg["configError"]) : "";

        const values = [];
        const labels = [];
        for (let i = 0; i < entries.length; ++i) {
            const name = String(entries[i]);
            if (name.length > 0 && values.indexOf(name) === -1) {
                values.push(name);
                labels.push(name === defaultLlm ? qsTr("%1 (default)").arg(name) : name);
            }
        }
        for (let i = 0; i < presets.length; ++i) {
            const preset = String(presets[i]);
            if (preset.length > 0 && values.indexOf(preset) === -1) {
                values.push(preset);
                labels.push(preset === defaultLlm ? qsTr("%1 (default)").arg(preset) : preset);
            }
        }
        values.push("__ollama__");
        labels.push(qsTr("Ollama model…"));

        dialog.llmValues = values;
        dialog.llmLabels = labels;
        dialog.configError = err;
        dialog.asrConfigured = Boolean(cfg["asrConfigured"]);
        dialog.paths = [];
        ollamaModelField.text = "";
        const savedLangs = dialog.settings.lastScanLangs.trim();
        langsField.text = savedLangs.length > 0 ? savedLangs : "eng";
        forceCheck.checked = false;
        dialog.userAsrChecked = Boolean(cfg["asrEnabled"]);
        asrOnlyCheck.checked = false;

        const savedLlm = dialog.settings.lastScanLlm.trim();
        let selected = false;
        if (savedLlm.length > 0) {
            if (savedLlm.startsWith("ollama:")) {
                const savedModel = savedLlm.slice(7).trim();
                if (savedModel.length > 0) {
                    llmCombo.currentIndex = values.indexOf("__ollama__");
                    ollamaModelField.text = savedModel;
                    selected = true;
                }
            } else if (savedLlm !== "__ollama__") {
                const savedIdx = values.indexOf(savedLlm);
                if (savedIdx >= 0) {
                    llmCombo.currentIndex = savedIdx;
                    selected = true;
                }
            }
        }
        if (!selected) {
            if (defaultLlm.startsWith("ollama:")) {
                llmCombo.currentIndex = values.indexOf("__ollama__");
                ollamaModelField.text = defaultLlm.slice(7);
            } else {
                const idx = values.indexOf(defaultLlm);
                llmCombo.currentIndex = idx >= 0 ? idx : 0;
            }
        }

        if (initialPaths && initialPaths.length > 0) {
            dialog.addPaths(initialPaths);
            if (dialog.paths.length > 0) {
                const scanDir = dialog.bridge.scanDirForPath(dialog.paths[0]);
                if (scanDir.length > 0) {
                    dialog.settings.lastScanDir = scanDir;
                }
            }
        }

        if (dialog.videoOut) {
            dialog.parentWindow.requestActivate();
        }
        dialog.open();
    }

    function startCheck() {
        if (!startButton.enabled) {
            return;
        }
        const asrOnly = dialog.asrConfigured && asrOnlyCheck.checked;
        const asrEnabled = dialog.asrConfigured && (asrOnly || asrCheck.checked);
        const llm = asrOnly ? ""
                            : (dialog.isOllama ? ("ollama:" + ollamaModelField.text.trim())
                                               : dialog.currentLlmValue);
        dialog.settings.lastScanLangs = langsField.text.trim();
        // Keep the remembered LLM across ASR-only runs so switching back restores it.
        if (!asrOnly && llm.length > 0) {
            dialog.settings.lastScanLlm = llm;
        }
        dialog.bridge.startScan(dialog.paths, llm, langsField.text, forceCheck.checked,
                                asrEnabled, asrOnly);
        dialog.close();
    }

    objectName: "checkFolderDialog"
    title: qsTr("Check a Folder")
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

    onOpened: {
        footerRow.ensurePolished();
        const view = formScroll.contentItem as Flickable;
        view.contentY = view.originY;
        addFolderButton.forceActiveFocus();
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

    FontMetrics {
        id: metrics

        font: dialog.font
    }

    FolderDialog {
        id: folderPicker

        title: qsTr("Add Folder")
        onAccepted: {
            const local = dialog.bridge.urlToLocalPath(folderPicker.selectedFolder);
            if (local.length > 0) {
                dialog.addPaths([local]);
                dialog.settings.lastScanDir = local;
            }
        }
    }

    FileDialog {
        id: filePicker

        title: qsTr("Add MKV Files")
        fileMode: FileDialog.OpenFiles
        nameFilters: [qsTr("Matroska video (*.mkv *.MKV)")]
        onAccepted: {
            const localPaths = dialog.bridge.urlsToLocalPaths(filePicker.selectedFiles);
            if (localPaths.length > 0) {
                dialog.addPaths(localPaths);
                const parentDir = dialog.parentDirectory(localPaths[0]);
                if (parentDir.length > 0) {
                    dialog.settings.lastScanDir = parentDir;
                }
            }
        }
    }

    contentItem: Item {
        implicitWidth: formScroll.implicitWidth
        implicitHeight: formScroll.implicitHeight

        ScrollView {
            id: formScroll

            objectName: "checkFolderScroll"
            anchors.fill: parent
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
                    text: qsTr("Files or folders")
                    textFormat: Text.PlainText
                    font.bold: true
                    Layout.fillWidth: true
                }

                Frame {
                    Layout.fillWidth: true
                    implicitHeight: Math.max(Math.ceil(metrics.lineSpacing) + 28,
                                             Math.min(Math.max(pathList.count, 1)
                                                      * (Math.ceil(metrics.lineSpacing) + 18) + 16,
                                                      160))

                    ListView {
                        id: pathList

                        objectName: "checkFolderPathList"
                        anchors.fill: parent
                        clip: true
                        boundsBehavior: Flickable.StopAtBounds
                        model: dialog.paths
                        ScrollBar.vertical: ListScrollBar {
                            id: pathListBar
                        }

                        delegate: RowLayout {
                            id: pathRow

                            required property int index
                            required property string modelData

                            width: ListView.view.width - pathListBar.room
                            spacing: 6

                            Label {
                                text: pathRow.modelData
                                textFormat: Text.PlainText
                                elide: Text.ElideMiddle
                                Layout.fillWidth: true
                            }
                            ToolButton {
                                text: "×"
                                Accessible.name: qsTr("Remove %1").arg(pathRow.modelData)
                                onClicked: dialog.removePath(pathRow.index)
                            }
                        }

                        Label {
                            anchors.centerIn: parent
                            width: Math.max(0, pathList.width - 16)
                            visible: pathList.count === 0
                            text: qsTr("No folders or files selected")
                            textFormat: Text.PlainText
                            horizontalAlignment: Text.AlignHCenter
                            opacity: 0.7
                            wrapMode: Text.Wrap
                        }
                    }
                }

                Flow {
                    spacing: 8
                    Layout.fillWidth: true

                    Button {
                        id: addFolderButton

                        objectName: "addFolderButton"
                        text: qsTr("Add Folder…")
                        onClicked: {
                            folderPicker.currentFolder = dialog.settings.lastScanFolderUrl();
                            folderPicker.open();
                        }
                    }
                    Button {
                        id: addFilesButton

                        objectName: "addFilesButton"
                        text: qsTr("Add MKV Files…")
                        onClicked: {
                            filePicker.currentFolder = dialog.settings.lastScanFolderUrl();
                            filePicker.open();
                        }
                    }
                }

                Label {
                    text: qsTr("LLM")
                    textFormat: Text.PlainText
                    font.bold: true
                    Layout.topMargin: 4
                    Layout.fillWidth: true
                }

                ComboBox {
                    id: llmCombo

                    objectName: "llmCombo"
                    model: dialog.llmLabels
                    enabled: !(dialog.asrConfigured && asrOnlyCheck.checked)
                    Layout.fillWidth: true
                }

                TextField {
                    id: ollamaModelField

                    objectName: "ollamaModelField"
                    visible: dialog.isOllama
                    enabled: !(dialog.asrConfigured && asrOnlyCheck.checked)
                    placeholderText: qsTr("e.g. qwen2.5:14b")
                    Accessible.name: qsTr("Ollama model")
                    Layout.fillWidth: true
                    onAccepted: dialog.startCheck()
                }

                Label {
                    id: configErrorLabel

                    objectName: "configErrorLabel"
                    visible: dialog.configError !== ""
                    text: dialog.configError
                    textFormat: Text.PlainText
                    wrapMode: Text.Wrap
                    opacity: 0.85
                    Layout.fillWidth: true
                }

                Label {
                    text: qsTr("Languages")
                    textFormat: Text.PlainText
                    font.bold: true
                    Layout.topMargin: 4
                    Layout.fillWidth: true
                }

                TextField {
                    id: langsField

                    objectName: "langsField"
                    text: "eng"
                    placeholderText: qsTr("e.g. eng, und")
                    Accessible.name: qsTr("Languages")
                    Layout.fillWidth: true
                    onAccepted: dialog.startCheck()
                }

                Label {
                    text: qsTr("ISO 639-2 codes, e.g. eng, und")
                    textFormat: Text.PlainText
                    opacity: 0.7
                    wrapMode: Text.Wrap
                    Layout.fillWidth: true
                }

                CheckBox {
                    id: forceCheck

                    objectName: "forceCheck"
                    text: qsTr("Recheck files unchanged since last scan")
                    Layout.topMargin: 4
                    Layout.fillWidth: true
                }

                CheckBox {
                    id: asrCheck

                    objectName: "asrCheck"
                    visible: dialog.asrConfigured
                    enabled: !asrOnlyCheck.checked
                    checked: asrOnlyCheck.checked || dialog.userAsrChecked
                    text: qsTr("Run ASR subtitle retiming")
                    Layout.fillWidth: true
                    // Re-bind after Qt's built-in toggle so checking ASR-only still shows this box
                    // checked while disabled and unchecking ASR-only restores the user's choice.
                    onToggled: {
                        dialog.userAsrChecked = asrCheck.checked;
                        asrCheck.checked =
                            Qt.binding(() => asrOnlyCheck.checked || dialog.userAsrChecked);
                    }
                }

                CheckBox {
                    id: asrOnlyCheck

                    objectName: "asrOnlyCheck"
                    visible: dialog.asrConfigured
                    text: qsTr("ASR + timing only (skip LLM)")
                    Layout.fillWidth: true
                }
            }
        }

        DropArea {
            id: dialogDropArea

            objectName: "checkFolderDropArea"
            anchors.fill: parent
            onEntered: drag => {
                if (!dialog.visible || !drag.hasUrls
                        || dialog.bridge.filterDroppableScanPaths(drag.urls).length === 0) {
                    drag.accepted = false;
                    return;
                }
                drag.accept();
            }
            onDropped: drop => {
                const dropped = drop.hasUrls
                                ? dialog.bridge.filterDroppableScanPaths(drop.urls) : [];
                if (!dialog.visible || dropped.length === 0) {
                    drop.accepted = false;
                    return;
                }
                dialog.addPaths(dropped);
                const scanDir = dialog.bridge.scanDirForPath(dropped[0]);
                if (scanDir.length > 0) {
                    dialog.settings.lastScanDir = scanDir;
                }
                drop.accept();
            }
        }

        Rectangle {
            objectName: "checkFolderDropHighlight"
            anchors.fill: parent
            z: 2
            radius: 6
            color: Qt.alpha(dialog.palette.highlight, 0.1)
            border.color: dialog.palette.highlight
            border.width: 2
            visible: dialogDropArea.containsDrag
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

            objectName: "checkFolderCancel"
            text: qsTr("Cancel")
            Layout.bottomMargin: 8
            onClicked: dialog.close()
            Keys.onReturnPressed: cancelButton.clicked()
            Keys.onEnterPressed: cancelButton.clicked()
        }
        Button {
            id: startButton

            objectName: "checkFolderStart"
            text: qsTr("Start Check")
            highlighted: true
            enabled: dialog.paths.length > 0
                     && ((dialog.asrConfigured && asrOnlyCheck.checked)
                         || !dialog.isOllama || ollamaModelField.text.trim().length > 0)
            Layout.rightMargin: 8
            Layout.bottomMargin: 8
            onClicked: dialog.startCheck()
            Keys.onReturnPressed: startButton.clicked()
            Keys.onEnterPressed: startButton.clicked()
        }
    }
}
