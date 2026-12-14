// The window: its menus, and a row's right-click menu; a toolbar with the view's name and counts,
// and at its right the Find box, which Edit ▸ Find… gives the keys; the columns, in View ▸ List
// three, the sidebar, the findings and the details panel, and in View ▸ One by One two, the
// findings as a slim list and the details panel, which takes the rest; under the panel's video a
// row with the video's control bar and Reject, Accept and Undo; the video, in a window of its own
// that the details panel holds, or that View ▸ Pop Out Video takes out beside this one, the control
// bar then under the video in that window; the status bar; the Settings window; and the fatal end's
// dialog. Layout, bindings and one-line handlers only: what each asks of review is the bridge's
// (session_bridge.cpp), and what the window remembers the settings' (window_settings.cpp). Its keys
// are the window's whatever has focus, but for a text field's, which takes the keys it types and
// those it moves through and ends by (KeyField.qml), an open menu's, which takes them all
// (menu_keys.h), and the Settings window's, which holds all of review's back. A press anywhere in
// the window or the video's but on the Find box, while no menu has the keys, takes the keys back
// from the box (press_away.h).
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import Subcheck

ApplicationWindow {
    id: window

    required property SessionBridge bridge
    required property WindowSettings settings
    required property ToolVideoBridge toolVideo

    // The width of a column handle's line, which the handles' room below and the window's least
    // width count, so that they follow it.
    readonly property int handleWidth: 1

    // Each column's least width, and room for the handles between them: two, between three
    // columns. As the window narrows, the list gives way first, then the details panel, then the
    // sidebar, whose widest leaves the other two their least.
    readonly property int sidebarLeast: 160
    readonly property int listLeast: 260
    // Never narrower than the details panel's least: its three buttons and each group of the
    // video's control bar whole, whose widths follow the window's size of text and the style.
    readonly property int detailsLeast: Math.max(340, Math.ceil(details.leastWidth))
    readonly property int handles: 2 * handleWidth

    // The lines between the window's parts. Qt Quick's palette has no separator role, so window
    // text at 20% alpha stands in for the style's, and follows light and dark with it.
    readonly property color separator: Qt.alpha(palette.windowText, 0.2)

    // A transient modal can leave this window active, so its keys could still match this window's
    // shortcuts. A menu bar outside the window could also run its items by key or click.
    readonly property bool localDialogOpen: openReviewDialog.visible || checkFolderDialog.visible
                                            || shortcutsDialog.visible || llmCostsDialog.visible
                                            || applyDialog.visible || applyCommandsDialog.visible
                                            || extractDialog.visible || asrModelsDialog.visible
    readonly property bool keysToReview: !settingsWindow.visible && !lineBreakDialog.visible
                                         && !questionDialog.visible && !window.localDialogOpen
    readonly property bool canAcceptDrop: window.keysToReview && window.bridge.canStartScan

    // Whether Reject, Edit Wording…, Keep the line break…, Back to Undecided, and the Reject and
    // Accept buttons under the video have a finding to act on: one shown, and not a greyed
    // episode's log in its place. Not while an edit is open, which Cancel and the edit's Accept
    // under the video (and Finding ▸ Accept via canAccept) decide: those actions would decide
    // the plain fix, start another edit, or drop the typed wording.
    readonly property bool canDecide: keysToReview && bridge.hasReview && !bridge.showingEpisode
                                      && bridge.detail.shown && !bridge.editing
    // Whether Finding ▸ Accept can act: stays enabled during an open wording edit so the menu
    // item saves the typed wording, while still waiting when a greyed episode's log hides the
    // finding and its edit field.
    readonly property bool canAccept: keysToReview && bridge.hasReview && !bridge.showingEpisode
                                      && bridge.detail.shown

    // Whether the video's pane draws in a window of its own, which the details panel holds at the
    // video's place, rather than in this window's scene at that place. Pop Out needs it: only a
    // window of its own can be taken out of this one.
    property bool videoWindowed: true
    // Whether the video's window is out, a window beside this one, rather than held by the details
    // panel.
    property bool videoOut: false
    // Whether the video can go out, and come back in: only from a window of its own, and not once
    // review has ended in an error, while the video's window stays hidden. The View menu's item,
    // the row's control bar and the pop-out's follow it alike.
    readonly property bool canPopOut: videoWindowed && bridge.hasReview && bridge.fatal === ""

    // Whether ‹ Previous and Next › under One by One's line step: as review's keys, not while
    // Settings is open; and not while an edit is open, as a move selects another row, which ends
    // the edit and drops its typed wording, and they lie a click beside the field.
    readonly property bool canStep: keysToReview && bridge.hasReview && !bridge.editing

    // Whether the window shows One by One, the findings as a slim list beside the details panel,
    // rather than List's three columns. One by One's main area is the details panel itself, made
    // the column that fills, not a panel of its own: the video's container keeps its one place in
    // both views, so that a switch moves neither the container nor the video's window it holds,
    // and only lays out columns.
    readonly property bool oneByOne: settings.layout === "oneByOne"

    // The window's own size of text, which its menus and dialogs take too; the list and the details
    // panel each have their own below.
    font.pointSize: settings.windowTextSize

    // The video's place's height at the details panel's least width, 16:9, the video alone: what
    // the least height keeps for it, and in One by One the least the panel gives it.
    readonly property real videoLeastHeight: detailsLeast * 9 / 16

    minimumWidth: sidebarLeast + listLeast + detailsLeast + handles
    // Never so short that the details panel cuts off its row of decisions: room for the menu bar
    // where the window draws it, the toolbar and the status line; for the video's place at its
    // least, videoLeastHeight; and for the row, the video's control bar in it while the video is
    // in, and the finding's first lines under it. At the panel's least width, not the width it has:
    // at that, a drag that widened the details column would make the window taller under the
    // pointer. While the video is out, it has no place there, and the row holds no bar.
    minimumHeight: Math.max(480, Math.ceil((bar.visible ? bar.height : 0) + header.height
                                           + footer.height + (videoOut ? 0 : videoLeastHeight)
                                           + details.leastHeightUnderVideo))
    title: bridge.title

    // Review decides when the window ends: closing it is quitting.
    onClosing: close => {
        close.accepted = false;
        bridge.quit();
    }

    // Pop Out on Wayland needs the video's window made before the container first holds it. Where
    // the video has no window of its own, the container never holds it and nothing pops out.
    Component.onCompleted: {
        if (window.videoWindowed) {
            window.settings.prepareVideo(videoWindow);
        }
    }
    Component.onDestruction: {
        timingWindow.closeTool();
        audioWindow.closeTool();
        retimeWindow.closeTool();
        toolVideoWindow.closeTool();
    }

    // Takes the video's window out of the details panel, a window of its own beside this one. Its
    // transient parent is set again, to this window, so that this window's shortcuts and menu
    // items hear the keys typed in it: a window a container has held has lost its transient
    // parent, though it can still read this one, and setting the value it reads changes nothing;
    // hence null first. It is sized, placed and shown in this same handler, where it was left or
    // else at its first size in the middle of this window's screen (WindowSettings::showVideo): let
    // go, the window stays where the container held it, at the pane's size, and would show there
    // first. Out, it takes the keys, but not while an edit is open: this window keeps them then,
    // and takes them back should the window manager give them to the pop-out as it shows it
    // (videoWindow).
    function popOut() {
        if (!window.videoWindowed || window.videoOut) {
            return;
        }
        window.videoOut = true;
        videoWindow.transientParent = null;
        videoWindow.transientParent = window;
        window.settings.showVideo(videoWindow, window);
        if (!window.bridge.editing) {
            videoWindow.requestActivate();
        }
    }

    // Puts the video's window back in the details panel, and gives this window the keys, which
    // the pop-out had. What the pop-out last said of its size and place is kept first, before the
    // container gives it the pane's, so that the next Pop Out opens where this one was left; that
    // alone: what this window last said can be halfway through a maximize, and is kept once it
    // settles.
    function popIn() {
        window.settings.keepVideo();
        window.videoOut = false;
        window.requestActivate();
    }

    function restoreReviewFocus() {
        findBox.release();
        if (window.bridge.hasReview) {
            list.forceActiveFocus();
        } else {
            welcomeCheckFolder.forceActiveFocus();
        }
    }

    // An open menu has the keys, each of which is otherwise one of the window's shortcuts: a menu
    // of the bar by this binding, any other by the popup it is drawn in (menu_keys.h).
    MenuKeys {
        id: menuKeys

        target: window
        menuOpen: bar.menus.some(function (menu: Menu): bool {
            return menu.visible;
        })
    }

    // A press of the pointer anywhere in the window but on the Find box, while no menu has the
    // keys, gives the window its keys back from the box, its words kept (press_away.h).
    PressAway {
        target: window
        keeper: findBox
        menus: menuKeys
        onPressedAway: findBox.release()
    }
    // The same for a press in the video's window, held or out: no part of it keeps the box's keys.
    // Out, while an edit is open, the press gives this window back the keys too, so that the next
    // letter goes on into the edit's field: a person who clicks the video while typing means to go
    // on typing, and the pop-out's keys are this window's shortcuts, a letter among them, which
    // would end the edit or quit. Held, the video's window takes no keys from the field.
    PressAway {
        target: videoWindow
        menus: menuKeys
        onPressedAway: {
            findBox.release();
            if (window.videoOut && window.bridge.editing) {
                window.requestActivate();
            }
        }
    }

    // One filter is always the one shown, so that choosing it again keeps its check.
    ActionGroup {
        id: shownFilter
    }

    // One row style is always the one drawn, chosen from View ▸ Rows ▸ or the list's heading.
    ActionGroup {
        id: rowStyles
    }

    // One view is always the one shown, so that choosing it again keeps its check.
    ActionGroup {
        id: layouts
    }

    // A palette chosen in Settings shows at once, everywhere it is drawn.
    Connections {
        target: window.settings

        function onColoursChanged() {
            window.bridge.recolour();
        }
    }

    // The sidebar lists the episodes in the order the View menu chose, from the first frame.
    Binding {
        target: window.bridge.episodes
        property: "noFindingsLast"
        value: window.settings.noFindingsLast
    }

    // Whether the video follows the selection is Settings' choice, the same in List and in One by
    // One: review opens only the row the selection rests on, so following loads no file per row
    // passed in either.
    Binding {
        target: window.bridge
        property: "following"
        value: window.settings.videoFollows
    }

    // Whether the video is paused, as the video's pane has it from mpv, for the word Play/Pause
    // shows, which the bridge works out: nothing plays while nothing shows.
    Binding {
        target: window.bridge
        property: "videoPaused"
        value: !videoPane.showing || videoPane.paused
    }

    // Clear Finding ▸ Accept's single-letter shortcut while an edit is open so pressing A outside
    // the field cannot accept early, while keeping the Action's initial "A" literal intact so menu
    // item creation draws the shortcut label.
    Binding {
        target: acceptAction
        property: "shortcut"
        value: ""
        when: window.bridge.editing
    }

    menuBar: MenuBar {
        id: bar

        // Each menu of the bar opens in a window of its own, the View menu's two too: drawn in the
        // window's scene, a menu draws under the video's window wherever the two meet. Each is
        // given the window's font, which a menu of the bar in a window of its own does not take.
        WholeMenu {
            title: qsTr("&File")
            popupType: Popup.Window
            font: window.font

            Action {
                objectName: "checkAFolderAction"
                enabled: window.keysToReview && window.bridge.canStartScan
                text: qsTr("Check a &Folder…")
                shortcut: "Ctrl+N"
                onTriggered: checkFolderDialog.openDialog()
            }
            Action {
                objectName: "openReview"
                enabled: window.keysToReview && !window.bridge.editing && !window.bridge.jobRunning
                text: qsTr("&Open Review…")
                shortcut: "Ctrl+O"
                onTriggered: openReviewDialog.openPicker()
            }
            MenuSeparator {}
            Action {
                objectName: "recheckEpisode"
                enabled: window.keysToReview && window.bridge.canRecheck
                text: qsTr("Check Episode &Again…")
                shortcut: "C"
                onTriggered: window.bridge.recheckCurrent()
            }
            Action {
                objectName: "applyFixes"
                enabled: window.keysToReview && window.bridge.canOpenApply
                text: qsTr("A&pply Fixes…")
                shortcut: "Shift+A"
                onTriggered: applyDialog.openDialog()
            }
            Action {
                objectName: "previewFixes"
                enabled: window.keysToReview && window.bridge.canApply
                text: qsTr("Pre&view Fixes")
                shortcut: "Shift+D"
                onTriggered: window.bridge.previewFixes(window.settings.applyKaraoke)
            }
            Action {
                objectName: "cancelJob"
                enabled: window.keysToReview && window.bridge.jobRunning
                         && !window.bridge.jobCancelling
                text: qsTr("Ca&ncel Job")
                onTriggered: window.bridge.cancelJob()
            }
            MenuSeparator {}
            // Not StandardKey.Preferences, which some platforms leave with no key. Enabled while
            // Settings is open, so that where a menu bar still offers it, it brings Settings to
            // the front rather than do nothing; but not once review has ended in an error, when
            // Settings, application-modal, would open over the error's dialog and hold back its
            // OK and Escape.
            Action {
                objectName: "settings"
                enabled: window.bridge.fatal === "" && !lineBreakDialog.visible
                         && !questionDialog.visible && !window.localDialogOpen
                text: qsTr("&Settings…")
                shortcut: "Ctrl+,"
                onTriggered: settingsWindow.open()
            }
            MenuSeparator {}
            // Not StandardKey.Close, which on Linux has a second key, Ctrl+F4, that KDE's styles
            // warn of as they draw the item. Qt reads Ctrl as Command on macOS, here and below.
            // Typed in the popped-out video, it puts the video back rather than quit: a person
            // closes the window the key is typed in, whose keys are this window's. Which window
            // has the keys tells, not whether the pop-out is active: transient for this window, it
            // reads active whenever this window does.
            Action {
                objectName: "close"
                enabled: window.keysToReview
                text: qsTr("&Close")
                shortcut: "Ctrl+W"
                onTriggered: {
                    if (window.videoOut && videoWindow.activeFocusItem !== null) {
                        window.popIn();
                    } else {
                        window.bridge.quit();
                    }
                }
            }
            // Not StandardKey.Quit, which some platforms leave with no key, Qt's offscreen one
            // among them.
            Action {
                objectName: "quit"
                enabled: window.keysToReview
                text: qsTr("&Quit")
                shortcut: "Ctrl+Q"
                onTriggered: window.bridge.quit()
            }
        }
        WholeMenu {
            title: qsTr("&Edit")
            popupType: Popup.Window
            font: window.font

            // Not StandardKey.Undo, which has further keys on some platforms, that KDE's styles
            // warn of as they draw the item. It waits while an edit is open, as its U and the
            // button under the video do: review selects what an undo takes back, and the edit,
            // with the wording typed, ends as the selection leaves it. Ctrl+Z in the field undoes
            // the typing.
            Action {
                objectName: "undo"
                enabled: window.keysToReview && window.bridge.hasReview && !window.bridge.editing
                text: qsTr("&Undo")
                shortcut: "Ctrl+Z"
                onTriggered: window.bridge.undo()
            }
            MenuSeparator {}
            // The selected row's line, as its file has it; none for a timing fix, whose words are
            // the timing check's. Not StandardKey.Copy, which has further keys on some platforms,
            // that KDE's styles warn of as they draw the item. It waits while a greyed episode's
            // view shows, as the finding's keys do. Ctrl+C in a text field is the field's own.
            Action {
                id: copyLineAction

                objectName: "copyLine"
                enabled: window.keysToReview && window.bridge.hasReview
                         && !window.bridge.showingEpisode && window.bridge.canCopy
                text: qsTr("&Copy Subtitle Line")
                shortcut: "Ctrl+C"
                onTriggered: window.bridge.copyLine(window.bridge.selected)
            }
            // Gives the Find box the keys, its words selected. It waits while an edit is open: from
            // the box, Return selects another row, which ends the edit and drops its typed wording.
            // It does not wait while a greyed episode's view shows: what it does is select a row,
            // which ends that view, as a click on a row does. Typed in the popped-out video, it
            // gives this window the keys too, as the box is this window's: left with the pop-out,
            // whose keys are this window's shortcuts, the next letter would run one, not go into
            // the box.
            Action {
                objectName: "find"
                enabled: window.keysToReview && window.bridge.hasReview && !window.bridge.editing
                text: qsTr("&Find…")
                shortcut: "Ctrl+F"
                onTriggered: {
                    findBox.take();
                    if (window.videoOut) {
                        window.requestActivate();
                    }
                }
            }
        }
        WholeMenu {
            title: qsTr("&View")
            popupType: Popup.Window
            font: window.font

            // Each lays the window out in its view at once, and is kept for the next start; the
            // selection, the filter, an open edit and the video stay as they are. They wait while
            // Settings is open, as review's keys do: Qt counts this window active then, and the
            // key typed into Settings would lay out the window behind it.
            Action {
                objectName: "layoutList"
                enabled: window.keysToReview && window.bridge.hasReview
                text: qsTr("&List")
                shortcut: "Ctrl+1"
                checkable: true
                checked: !window.oneByOne
                ActionGroup.group: layouts
                onTriggered: window.settings.layout = "list"
            }
            Action {
                objectName: "layoutOneByOne"
                enabled: window.keysToReview && window.bridge.hasReview
                text: qsTr("&One by One")
                shortcut: "Ctrl+2"
                checkable: true
                checked: window.oneByOne
                ActionGroup.group: layouts
                onTriggered: window.settings.layout = "oneByOne"
            }
            MenuSeparator {}
            WholeMenu {
                id: showMenu

                title: qsTr("&Show")
                popupType: Popup.Window
                font: window.font

                Instantiator {
                    model: window.bridge.filters
                    delegate: Action {
                        required property int index
                        required property string name
                        required property bool current

                        objectName: "show" + index
                        enabled: window.keysToReview && window.bridge.hasReview
                        text: name
                        checkable: true
                        checked: current
                        ActionGroup.group: shownFilter
                        onTriggered: window.bridge.setFilter(index)
                    }
                    onObjectAdded: (index, item) => showMenu.insertAction(index, item as Action)
                    onObjectRemoved: (index, item) => showMenu.removeAction(item as Action)
                }
            }
            // Each draws every row in its style at once, and is kept for the next start. The list's
            // heading opens these three under its Rows button too.
            WholeMenu {
                title: qsTr("&Rows")
                popupType: Popup.Window
                font: window.font

                Action {
                    id: rowsCompactAction

                    objectName: "rowsCompact"
                    enabled: window.keysToReview && window.bridge.hasReview
                    text: qsTr("&Compact")
                    checkable: true
                    checked: window.settings.rowStyle === "compact"
                    ActionGroup.group: rowStyles
                    onTriggered: window.settings.rowStyle = "compact"
                }
                Action {
                    id: rowsTwoLinesAction

                    objectName: "rowsTwoLines"
                    enabled: window.keysToReview && window.bridge.hasReview
                    text: qsTr("&Two Lines")
                    checkable: true
                    checked: window.settings.rowStyle === "twoLines"
                    ActionGroup.group: rowStyles
                    onTriggered: window.settings.rowStyle = "twoLines"
                }
                Action {
                    id: rowsRichAction

                    objectName: "rowsRich"
                    enabled: window.keysToReview && window.bridge.hasReview
                    text: qsTr("&Rich")
                    checkable: true
                    checked: window.settings.rowStyle === "rich"
                    ActionGroup.group: rowStyles
                    onTriggered: window.settings.rowStyle = "rich"
                }
            }
            Action {
                objectName: "noFindingsLast"
                text: qsTr("&Episodes Without Findings Last")
                checkable: true
                checked: window.settings.noFindingsLast
                onTriggered: window.settings.noFindingsLast = checked
            }
            Action {
                objectName: "switchView"
                enabled: window.keysToReview && window.bridge.hasReview
                text: window.bridge.switchLabel
                shortcut: "V"
                onTriggered: window.bridge.switchView()
            }
            // Takes the video out into a window of its own, or puts it back, as its check now
            // says; that window's close, and Ctrl+W typed in it, put it back too. Greyed where the
            // video has no window of its own, and once review has ended in an error, while the
            // video's window stays hidden.
            Action {
                objectName: "popOutVideo"
                enabled: window.keysToReview && window.canPopOut
                text: qsTr("&Pop Out Video")
                checkable: true
                checked: window.videoOut
                onTriggered: {
                    if (checked) {
                        window.popOut();
                    } else {
                        window.popIn();
                    }
                }
            }
        }
        WholeMenu {
            title: qsTr("F&inding")
            popupType: Popup.Window
            font: window.font

            // A greyed episode's log leaves the finding selected but out of view, so decision
            // actions wait. Accept uses canAccept so Finding ▸ Accept stays enabled during an open
            // wording edit to save the typed wording (with its A shortcut cleared above), while the
            // remaining decisions below use canDecide so they wait while editing.
            Action {
                id: acceptAction

                objectName: "accept"
                enabled: window.canAccept
                text: qsTr("&Accept")
                shortcut: "A"
                onTriggered: window.bridge.editing ? details.acceptEdit() : window.bridge.accept()
            }
            Action {
                id: rejectAction

                objectName: "reject"
                enabled: window.canDecide
                text: qsTr("&Reject")
                shortcut: "R"
                onTriggered: window.bridge.reject()
            }
            Action {
                id: editAction

                objectName: "edit"
                enabled: window.canDecide && window.bridge.canEdit
                text: qsTr("&Edit Wording…")
                shortcut: "E"
                // Asked here, by E, this item or the right-click menu's, the edit opens with the
                // cursor at the wording's end: a click on the fix that review has yet to answer
                // leaves its place behind, which is for the edit that click asked for alone.
                onTriggered: {
                    details.cursorAt = -1;
                    window.bridge.edit();
                }
            }
            Action {
                objectName: "keepLineBreak"
                enabled: window.canDecide && window.bridge.canPreviewLineBreak
                text: qsTr("Keep the &line break…")
                shortcut: "L"
                onTriggered: window.bridge.previewLineBreak()
            }
            Action {
                id: clearAction

                objectName: "clear"
                enabled: window.canDecide
                text: qsTr("&Back to Undecided")
                shortcut: "X"
                onTriggered: window.bridge.clear()
            }
            MenuSeparator {}
            Action {
                id: playAction

                objectName: "play"
                enabled: window.keysToReview && window.bridge.hasReview
                         && !window.bridge.showingEpisode
                text: qsTr("Show in &Video")
                shortcut: "O"
                onTriggered: window.bridge.play()
            }
            // Checked while the selected row is open, or one of its members is selected.
            Action {
                id: showEachEpisodeAction

                objectName: "showEachEpisode"
                enabled: window.keysToReview && window.bridge.hasReview
                         && !window.bridge.showingEpisode && window.bridge.canExpand
                text: qsTr("&Show Each Episode")
                shortcut: "Return"
                checkable: true
                checked: window.bridge.expanded
                onTriggered: window.bridge.toggle()
            }
            MenuSeparator {}
            Action {
                objectName: "nextEpisode"
                enabled: window.keysToReview && window.bridge.hasReview
                text: qsTr("&Next Episode")
                shortcut: "N"
                onTriggered: window.bridge.nextEpisode()
            }
            Action {
                objectName: "previousEpisode"
                enabled: window.keysToReview && window.bridge.hasReview
                text: qsTr("&Previous Episode")
                shortcut: "P"
                onTriggered: window.bridge.previousEpisode()
            }
        }
        WholeMenu {
            title: qsTr("Vi&deo")
            popupType: Popup.Window
            font: window.font

            Action {
                objectName: "pause"
                enabled: window.keysToReview && window.bridge.canPlayPause
                text: qsTr("&Play/Pause")
                shortcut: "Space"
                onTriggered: window.bridge.pause()
            }
            Action {
                objectName: "back5"
                enabled: window.keysToReview && window.bridge.hasReview
                text: qsTr("&Back 5 s")
                shortcut: "Left"
                onTriggered: window.bridge.seek(-5)
            }
            Action {
                objectName: "forward5"
                enabled: window.keysToReview && window.bridge.hasReview
                text: qsTr("&Forward 5 s")
                shortcut: "Right"
                onTriggered: window.bridge.seek(5)
            }
            Action {
                objectName: "back1"
                enabled: window.keysToReview && window.bridge.hasReview
                text: qsTr("Back 1 s")
                shortcut: ","
                onTriggered: window.bridge.seek(-1)
            }
            Action {
                objectName: "forward1"
                enabled: window.keysToReview && window.bridge.hasReview
                text: qsTr("Forward 1 s")
                shortcut: "."
                onTriggered: window.bridge.seek(1)
            }
            Action {
                objectName: "previousFrame"
                enabled: window.keysToReview && window.bridge.hasReview
                text: qsTr("Pre&vious Frame")
                shortcut: "["
                onTriggered: window.bridge.previousFrame()
            }
            Action {
                objectName: "nextFrame"
                enabled: window.keysToReview && window.bridge.hasReview
                text: qsTr("Ne&xt Frame")
                shortcut: "]"
                onTriggered: window.bridge.nextFrame()
            }
            MenuSeparator {}
            Action {
                objectName: "closeVideo"
                enabled: window.keysToReview && window.bridge.hasReview
                text: qsTr("&Close Video")
                shortcut: "Shift+O"
                onTriggered: window.bridge.closePlayer()
            }
        }
        WholeMenu {
            title: qsTr("&Tools")
            popupType: Popup.Window
            font: window.font

            Action {
                objectName: "checkTimingAction"
                enabled: window.keysToReview && window.bridge.fatal === ""
                text: qsTr("Check &Timing…")
                onTriggered: timingWindow.openTool()
            }
            Action {
                objectName: "checkAudioAction"
                enabled: window.keysToReview && window.bridge.fatal === ""
                text: qsTr("Check &Audio Sync…")
                onTriggered: audioWindow.openTool()
            }
            Action {
                objectName: "previewRetimeAction"
                enabled: window.keysToReview && window.bridge.fatal === ""
                text: qsTr("Preview ASR &Retime…")
                onTriggered: retimeWindow.openTool()
            }
            MenuSeparator {}
            Action {
                objectName: "extractSubtitleAction"
                enabled: window.keysToReview && !window.bridge.editing
                         && window.bridge.fatal === ""
                text: qsTr("Extract &Subtitle Track…")
                onTriggered: extractDialog.openDialog()
            }
            MenuSeparator {}
            Action {
                objectName: "fetchAsrModelsAction"
                enabled: window.keysToReview && window.bridge.fatal === ""
                text: qsTr("Download ASR &Models…")
                onTriggered: asrModelsDialog.openDialog()
            }
        }
        WholeMenu {
            title: qsTr("&Help")
            popupType: Popup.Window
            font: window.font

            Action {
                objectName: "keyboardShortcuts"
                enabled: window.keysToReview
                text: qsTr("&Keyboard Shortcuts")
                shortcut: "?"
                onTriggered: shortcutsDialog.openSheet()
            }
            Action {
                objectName: "llmCosts"
                enabled: window.keysToReview
                text: qsTr("&LLM Costs")
                onTriggered: llmCostsDialog.openSheet()
            }
        }
    }

    // The terminal's keys that no menu item has, and the keypad's Enter beside Show Each Episode's
    // Return.
    Shortcut {
        enabled: window.keysToReview && window.bridge.hasReview
        sequences: ["J", "Down"]
        onActivated: window.bridge.move(1)
    }
    Shortcut {
        enabled: window.keysToReview && window.bridge.hasReview
        sequences: ["K", "Up"]
        onActivated: window.bridge.move(-1)
    }
    // Moves, like J and K. A text field takes Home, End, PgUp, PgDn and letters itself, so these
    // reach the list only when no field has the focus.
    Shortcut {
        enabled: window.keysToReview && window.bridge.hasReview
        sequences: ["Home", "G"]
        onActivated: window.bridge.select(0)
    }
    Shortcut {
        enabled: window.keysToReview && window.bridge.hasReview
        sequences: ["End", "Shift+G"]
        onActivated: window.bridge.select(list.count - 1)
    }
    Shortcut {
        enabled: window.keysToReview && window.bridge.hasReview
        sequence: "PgUp"
        onActivated: window.bridge.move(-list.pageRows)
    }
    Shortcut {
        enabled: window.keysToReview && window.bridge.hasReview
        sequence: "PgDown"
        onActivated: window.bridge.move(list.pageRows)
    }
    // The keypad's Enter, waiting as Show Each Episode does. A shortcut of its own, as Return is
    // the menu item's alone: of two enabled shortcuts on one key, Qt runs neither.
    Shortcut {
        enabled: showEachEpisodeAction.enabled
        sequence: "Enter"
        onActivated: window.bridge.toggle()
    }
    Shortcut {
        enabled: window.keysToReview && window.bridge.hasReview
        sequence: "F"
        onActivated: window.bridge.cycleFilter()
    }
    Shortcut {
        enabled: window.keysToReview && window.bridge.hasReview && !window.bridge.editing
        sequence: "U"
        onActivated: window.bridge.undo()
    }
    Shortcut {
        enabled: window.keysToReview
        sequence: "Q"
        onActivated: window.bridge.quit()
    }

    header: ColumnLayout {
        spacing: 0

        // Where the window draws the menu bar, a line between it and the toolbar: the two are
        // otherwise one band. It shows only where the window draws the bar.
        Rectangle {
            objectName: "menuLine"
            visible: bar.visible && bar.height > 0
            color: window.separator
            implicitHeight: 1
            Layout.fillWidth: true
        }

        ToolBar {
            id: toolbar

            objectName: "toolbar"
            Layout.fillWidth: true

            RowLayout {
                anchors.fill: parent
                anchors.leftMargin: 8
                anchors.rightMargin: 8

                // Takes what the Find box leaves, so that a long title or long counts are cut
                // first, not run on.
                ColumnLayout {
                    spacing: 0
                    Layout.fillWidth: true
                    Layout.preferredWidth: 0

                    Label {
                        objectName: "title"
                        text: window.bridge.title
                        textFormat: Text.PlainText
                        font.bold: true
                        elide: Text.ElideRight
                        Layout.fillWidth: true
                    }
                    Label {
                        id: counts

                        objectName: "counts"
                        text: window.bridge.toolbarSubtitle
                        textFormat: Text.PlainText
                        opacity: 0.7
                        elide: Text.ElideRight
                        Layout.fillWidth: true

                        HoverHandler {
                            id: countsHover
                        }
                        ToolTip {
                            id: countsTip

                            objectName: "countsToolTip"
                            text: window.bridge.toolbarSubtitle
                            visible: countsHover.hovered && counts.truncated
                            delay: 500

                            contentItem: Text {
                                text: countsTip.text
                                textFormat: Text.PlainText
                                font: countsTip.font
                                color: countsTip.palette.toolTipText
                                wrapMode: Text.Wrap
                            }
                        }
                    }
                }
                FindBox {
                    id: findBox

                    objectName: "findBox"
                    bridge: window.bridge
                    Layout.preferredWidth: implicitWidth
                    Layout.minimumWidth: leastWidth
                }
            }
        }
    }

    SplitView {
        id: columns

        objectName: "columns"
        anchors.fill: parent
        // A thin line with a wide place to take hold of it.
        handle: Rectangle {
            id: columnHandle

            readonly property bool active: grip.hovered || SplitHandle.pressed

            // The handle at the sidebar's right edge, where its scroll bars end. Not while the
            // sidebar hides, in One by One: hidden, it keeps the place it had, which the slim
            // list's handle can meet.
            readonly property bool besideSidebar: sidebar.visible
                                                  && Math.abs(x - (sidebar.x + sidebar.width)) < 1

            objectName: "columnHandle"
            implicitWidth: window.handleWidth
            color: active ? window.palette.highlight : window.separator
            containmentMask: gripArea

            // An item of its own, as hover reaches only what an item's own bounds hold. It stays
            // within the columns' 8 px margins, so that it covers no content, but for 3 px over
            // the sidebar's scroll bars, which run to its right edge.
            Item {
                id: gripArea

                readonly property int reachLeft: columnHandle.besideSidebar ? 3 : 8

                x: -reachLeft
                width: reachLeft + columnHandle.width + 8
                height: columnHandle.height

                HoverHandler {
                    id: grip

                    cursorShape: Qt.SplitHCursor
                }
            }
        }
        // Kept once a drag ends, rather than at each step of it. Each column's own width, not the
        // one it has now: a narrow window squeezes a column the drag did not touch. In One by One
        // the slim list's, the one column a drag sizes there, apart from List's columns.
        onResizingChanged: {
            if (!resizing && window.bridge.hasReview) {
                if (window.oneByOne) {
                    window.settings.keepListWidth(listColumn.SplitView.preferredWidth);
                } else {
                    window.settings.keepColumns(sidebar.SplitView.preferredWidth,
                                                details.SplitView.preferredWidth);
                }
            }
        }

        Sidebar {
            id: sidebar

            objectName: "sidebar"
            bridge: window.bridge
            visible: !window.oneByOne
            SplitView.preferredWidth: window.settings.sidebarWidth
            SplitView.minimumWidth: window.sidebarLeast
            SplitView.maximumWidth: columns.width - window.listLeast - window.detailsLeast
                                    - window.handles
            onEpisodeMenuAsked: (path, from, at) => episodeMenu.openFor(path, from, at)
            onCheckFolderAsked: checkFolderDialog.openDialog()
        }

        // In List the list takes what the other two leave, so that it gives way first; in One by
        // One it is the slim list, at a width of its own, and the details panel takes the rest. A
        // Control, so that the labels in it take the list's size of text; its hover stays on, as a
        // Control's is by default, so that what is in it still follows the pointer. Kept visible in
        // SplitView so the two handles and saved column widths stay intact while emptyWelcome
        // covers the review area.
        Control {
            id: listColumn

            objectName: "listColumn"
            opacity: window.bridge.hasReview ? 1 : 0
            enabled: window.bridge.hasReview
            SplitView.fillWidth: !window.oneByOne
            SplitView.preferredWidth: window.settings.listWidth
            SplitView.minimumWidth: window.listLeast
            font.pointSize: window.settings.listTextSize

            // The filter shown and its count, cut before the Rows button, which opens the View
            // menu's Rows items under it.
            RowLayout {
                id: headingRow

                anchors.left: parent.left
                anchors.right: parent.right
                spacing: 0

                Label {
                    objectName: "heading"
                    padding: 6
                    font.bold: true
                    text: window.bridge.heading
                    textFormat: Text.PlainText
                    elide: Text.ElideRight
                    Layout.fillWidth: true
                }
                ToolButton {
                    id: rowStyleButton

                    objectName: "rowStyleButton"
                    // Not in One by One, whose slim list is Compact whatever the style chosen.
                    visible: !window.oneByOne
                    text: qsTr("Rows")
                    focusPolicy: Qt.NoFocus
                    onClicked: rowsMenu.open()

                    // Its right edge at the button's, so that it opens over the list it styles
                    // rather than the details beside it. In the window's scene, unlike the bar's
                    // menus: it opens over the list, away from the video, and in the scene it
                    // keeps its place under its button.
                    WholeMenu {
                        id: rowsMenu

                        objectName: "rowsMenu"
                        popupType: Popup.Item
                        x: rowStyleButton.width - width
                        y: rowStyleButton.height

                        MenuItem {
                            action: rowsCompactAction
                        }
                        MenuItem {
                            action: rowsTwoLinesAction
                        }
                        MenuItem {
                            action: rowsRichAction
                        }
                    }
                }
            }

            ListView {
                id: list

                objectName: "findings"
                anchors.top: headingRow.bottom
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.bottom: parent.bottom
                clip: true
                // A page is the rows on screen: the window knows its height, where the terminal
                // pages by a fixed ten.
                readonly property int pageRows: currentItem
                    ? Math.max(1, Math.floor(height / currentItem.height)) : 1
                // The selection is review's: the list only shows it.
                keyNavigationEnabled: false
                model: window.bridge.findings
                // Where the list is in a long run, and a handle to drag through it.
                ScrollBar.vertical: ListScrollBar {
                    id: listBar

                    objectName: "findingsScrollBar"
                }
                currentIndex: window.bridge.selected
                highlightMoveDuration: 0
                highlightResizeDuration: 0
                highlight: Rectangle {
                    // The inactive grey while a greyed episode's view shows: the finding is still
                    // review's selection, where a move goes on from, but not the one in view.
                    readonly property color tone: window.bridge.showingEpisode
                                                  ? window.palette.mid : window.palette.highlight

                    // As wide as the rows, which give way to the scroll bar.
                    width: ListView.view.width - listBar.room
                    // A tint, so that the row's own colours still read over it, and an outline
                    // at full strength, so that the selection shows on a pale highlight too.
                    color: Qt.alpha(tone, 0.3)
                    border.color: tone
                    border.width: 1
                }
                // Whether a change of row style in List, or of view, waits for the window's next
                // layout to place the selected row whole in the list: set by those changes alone,
                // and let go once the row is placed, so that a row that takes another height for
                // any other reason, a size of text or a decision's glyph among them, leaves the
                // list where the person scrolled it.
                property bool placing: false

                // The selected row placed whole in the list after a change of row style or of
                // view. A style draws every row at another height, and the list keeps its offset,
                // moving to its current row only as the selection moves: Two Lines and Rich grow
                // or shrink the same rows in place, and would leave the selection below the list
                // or above it. Placed once the window has laid the change out for a frame, the
                // list and then each row's own lines, so that the row is placed at the height it
                // is drawn at; the list laid out again first, for a change to it after that frame.
                function showSelected() {
                    list.placing = false;
                    list.ensurePolished();
                    if (list.currentIndex >= 0) {
                        list.positionViewAtIndex(list.currentIndex, ListView.Contain);
                    }
                }

                Connections {
                    target: window.settings

                    // Not in One by One, whose slim list keeps Compact rows whatever the style:
                    // there the change gives no row another height and need draw no frame, and
                    // the next one, which can be the first step of a scroll, would pull the list
                    // back to the selection.
                    function onRowStyleChanged() {
                        if (!window.oneByOne) {
                            list.placing = true;
                        }
                    }
                }
                Connections {
                    target: window

                    function onOneByOneChanged() {
                        list.placing = true;
                    }
                }
                // The window lays out every item a change has touched before it says it has
                // animated a frame.
                Connections {
                    target: window
                    enabled: list.placing

                    function onAfterAnimating() {
                        Qt.callLater(list.showSelected);
                    }
                }

                // Rows of the style chosen, and Compact in One by One whatever the style: there
                // the details panel beside the list shows the selected finding in full, and the
                // slim list, a line to each row, keeps the most rows in view. Two Lines and Rich
                // are one row's two looks, so that a change between them redraws the rows in
                // place; Compact's rows are their own. Two Components, not a Loader, which would
                // give the rows none of the model's required properties.
                delegate: window.oneByOne || window.settings.rowStyle === "compact"
                          ? compactRow : findingRow

                Component {
                    id: compactRow

                    CompactRow {
                        id: compactDelegate

                        width: ListView.view.width - listBar.room
                        onPicked: window.bridge.select(index)
                        onOpened: window.bridge.play()
                        onDisclosed: window.bridge.toggleRow(index)
                        onMenuAsked: at => rowMenu.openFor(index, compactDelegate, at)
                    }
                }
                Component {
                    id: findingRow

                    FindingRow {
                        id: findingDelegate

                        width: ListView.view.width - listBar.room
                        rich: window.settings.rowStyle === "rich"
                        separator: window.separator
                        onPicked: window.bridge.select(index)
                        onOpened: window.bridge.play()
                        onDisclosed: window.bridge.toggleRow(index)
                        onMenuAsked: at => rowMenu.openFor(index, findingDelegate, at)
                    }
                }
            }

            Label {
                objectName: "empty"
                anchors.centerIn: list
                visible: text !== ""
                text: window.bridge.emptyWords
            }
        }

        DetailsPanel {
            id: details

            objectName: "details"
            opacity: window.bridge.hasReview ? 1 : 0
            enabled: window.bridge.hasReview
            bridge: window.bridge
            separator: window.separator
            canDecide: window.canDecide
            windowFont: window.font
            videoClock: videoPane.clock
            canPopOut: window.canPopOut
            keysToReview: window.keysToReview
            videoOut: window.videoOut
            oneByOne: window.oneByOne
            listLines: list.count
            canStep: window.canStep
            videoLeastHeight: window.videoLeastHeight
            narrowestWidth: window.detailsLeast
            font.pointSize: window.settings.detailsTextSize
            SplitView.fillWidth: window.oneByOne
            SplitView.preferredWidth: window.settings.detailsWidth
            SplitView.minimumWidth: window.detailsLeast
            onMenuAsked: at => rowMenu.openFor(window.bridge.selected, details, at)
            onPopAsked: window.popOut()
        }
    }

    // Empty-store welcome pane covering the Findings/Details area beside the sidebar while no
    // review is open and no fatal error is showing. Kept outside SplitView so SplitView keeps its
    // two handles and saved column geometry unchanged across empty launch and live scan start.
    Rectangle {
        id: emptyWelcome

        objectName: "emptyWelcome"
        x: sidebar.visible ? sidebar.x + sidebar.width + window.handleWidth : 0
        y: columns.y
        width: Math.max(0, columns.width - x)
        height: columns.height
        z: 1
        color: window.palette.window
        visible: !window.bridge.hasReview && window.bridge.fatal === ""

        MouseArea {
            anchors.fill: parent
        }

        ColumnLayout {
            anchors.centerIn: parent
            width: Math.min(parent.width - 48, 420)
            spacing: 12

            Label {
                text: qsTr("No reviews yet")
                textFormat: Text.PlainText
                font.bold: true
                font.pointSize: window.font.pointSize + 4
                horizontalAlignment: Text.AlignHCenter
                wrapMode: Text.Wrap
                Layout.fillWidth: true
            }
            Label {
                text: qsTr("Pick or drop a folder or MKV files to check their subtitles.")
                textFormat: Text.PlainText
                opacity: 0.7
                horizontalAlignment: Text.AlignHCenter
                wrapMode: Text.Wrap
                Layout.fillWidth: true
            }
            Button {
                id: welcomeCheckFolder

                objectName: "welcomeCheckFolder"
                text: qsTr("Check a Folder…")
                highlighted: true
                enabled: window.bridge.canStartScan
                Layout.alignment: Qt.AlignHCenter
                Layout.topMargin: 4
                onClicked: checkFolderDialog.openDialog()
            }
        }
    }

    // The video's own window, which the container holds in the details panel, or which Pop Out
    // takes out. Held, it takes no focus: a clicked window takes the keys on X11, and the next
    // letter would then be one of this window's keys, not the field's that had them, an open
    // edit's among them. Out, it takes the keys, which are this window's (popOut). Its close puts
    // it back rather than close it.
    Window {
        id: videoWindow

        objectName: "videoWindow"
        color: "black"
        // The episode of the file the video shows, not the selected finding's: the video stays on
        // the moment it opened, whatever is selected after, until O opens another.
        title: videoPane.showing && window.bridge.videoLabel !== ""
               ? qsTr("%1 · subcheck").arg(window.bridge.videoLabel) : qsTr("subcheck")
        flags: Qt.Window | (window.videoOut ? 0 : Qt.WindowDoesNotAcceptFocus)
        // Out, room for each group of the control bar whole and a video above it at 16:9, at the
        // least width, the bar as tall as it is there: at the width it has, a drag that narrowed
        // the window would make it taller under the pointer, as the bar wraps onto more lines.
        // Held, none: the container sizes it, and for a layout pass after the size of text rises,
        // the place can be narrower than the bar's least.
        minimumWidth: window.videoOut ? Math.ceil(videoPane.leastWidth) : 0
        minimumHeight: window.videoOut
                       ? Math.ceil(videoPane.leastWidth * 9 / 16
                                   + videoPane.barHeightAt(videoPane.leastWidth)) : 0
        // Given the keys while an edit is open, however it came by them, it gives them back to the
        // main window, so that the next letter goes on into the edit's field: its keys are the main
        // window's shortcuts, a letter among them, which would end the edit or quit. A window
        // manager gives the keys to a window it maps, or one clicked, after anything asked before.
        // Which window has the keys tells, not whether it is active: transient for the main
        // window, it reads active whenever that one does. Nothing here asks the keys for it while an
        // edit is open, so that the two windows never ask for them in turn.
        onActiveChanged: {
            if (videoWindow.active && !window.videoOut) {
                if (settingsWindow.visible) {
                    settingsWindow.requestActivate();
                } else if (window.visible && window.keysToReview) {
                    window.requestActivate();
                }
            }
        }
        onActiveFocusItemChanged: {
            if (videoWindow.activeFocusItem !== null && window.bridge.editing) {
                window.requestActivate();
            }
        }
        onClosing: close => {
            close.accepted = false;
            window.popIn();
        }
    }

    // Holds the video's window at its place in the details panel while the video is in. One
    // container for the window's whole life, which never goes while it holds the window: a
    // container destroyed holding a window destroys that window, and mpv's video with it. So no
    // Loader holds it, nor a layout that drops what it does not show: to move the video, the
    // container moves.
    WindowContainer {
        id: videoContainer

        objectName: "videoContainer"
        parent: details.videoSlot
        anchors.fill: parent
        // Tab passes it by, as it passes the video by: given the focus, the container would hand
        // it to the window it holds, which takes none while held.
        activeFocusOnTab: false
    }
    // The window the container holds, bound from outside it: inside, `window` names the
    // container's own property, not this window. None once review has ended in an error, while the
    // error's dialog shows.
    Binding {
        target: videoContainer
        property: "window"
        value: window.videoWindowed && !window.videoOut && window.bridge.hasReview
               && window.bridge.fatal === "" ? videoWindow : null
    }
    // Once review has ended in an error or has no open review, the video's window hides, held or
    // out: let go by the container, a window stays shown, on its own at the place it was held.
    Connections {
        target: window.bridge

        function onSummaryChanged() {
            if (!window.bridge.hasReview) {
                videoWindow.visible = false;
            } else if (videoContainer.window === videoWindow) {
                videoContainer.ensurePolished();
            }
        }
        function onFatalChanged() {
            if (window.bridge.fatal !== "") {
                timingWindow.closeTool();
                audioWindow.closeTool();
                retimeWindow.closeTool();
                toolVideoWindow.closeTool();
                videoWindow.visible = false;
                // Out, this window takes the keys the pop-out had, so that Esc reaches the error's
                // dialog: not every window manager gives a hidden window's keys to the window it
                // is transient for.
                if (window.videoOut) {
                    window.requestActivate();
                }
            }
        }
        function onFinished() {
            timingWindow.closeTool();
            audioWindow.closeTool();
            retimeWindow.closeTool();
            toolVideoWindow.closeTool();
        }
        // An edit opened while the video is out, by E typed in the pop-out say, gives this window
        // the keys, so that the edit's field has them: left with the pop-out, whose keys are this
        // window's shortcuts, the next letter would run one, which would end the edit or quit.
        function onEditOpened() {
            if (window.videoOut) {
                window.requestActivate();
            }
        }
    }

    // In the video's window, or where the video has none, in this window's scene at the video's
    // place. Given this window's font, which a window of its own does not take from this one, and
    // its palette, which a window of its own takes but, while this one holds it, does not follow:
    // Qt sends a change of the platform's palette only to the windows that no other window holds.
    VideoPane {
        id: videoPane

        parent: window.videoWindowed ? videoWindow.contentItem : details.videoSlot
        anchors.fill: parent
        bridge: window.bridge
        font: window.font
        palette: window.palette
        stretching: columns.resizing && !window.videoOut
        out: window.videoOut
        canPopOut: window.canPopOut
        keysToReview: window.keysToReview
        onPopAsked: window.videoOut ? window.popIn() : window.popOut()
        onPathsDropped: paths => checkFolderDialog.openDialogWithPaths(paths)
    }

    // Window-wide drop target on window.contentItem so drags over the sidebar, list, details,
    // and welcome pane all reach one handler.
    DropArea {
        id: windowDropArea

        objectName: "windowDropArea"
        parent: window.contentItem
        anchors.fill: parent
        z: 100
        onEntered: drag => {
            if (!window.canAcceptDrop || !drag.hasUrls
                    || window.bridge.filterDroppableScanPaths(drag.urls).length === 0) {
                drag.accepted = false;
                return;
            }
            drag.accept();
        }
        onPositionChanged: drag => {
            if (!window.canAcceptDrop) {
                drag.accepted = false;
            }
        }
        onDropped: drop => {
            const paths = drop.hasUrls ? window.bridge.filterDroppableScanPaths(drop.urls) : [];
            if (!window.canAcceptDrop || paths.length === 0) {
                drop.accepted = false;
                return;
            }
            drop.accept();
            checkFolderDialog.openDialogWithPaths(paths);
        }
    }

    Rectangle {
        id: dropOverlay

        objectName: "dropOverlay"
        parent: window.contentItem
        anchors.fill: parent
        z: 101
        color: Qt.alpha(window.palette.window, 0.78)
        visible: windowDropArea.containsDrag && window.canAcceptDrop

        Rectangle {
            anchors.centerIn: parent
            width: Math.min(parent.width - 48, dropOverlayLabel.implicitWidth + 48)
            height: dropOverlayLabel.implicitHeight + 32
            radius: 8
            color: window.palette.base
            border.color: window.palette.highlight
            border.width: 2

            Label {
                id: dropOverlayLabel

                objectName: "dropOverlayLabel"
                anchors.centerIn: parent
                width: Math.min(implicitWidth, parent.width - 32)
                text: qsTr("Drop folders or MKV files to check")
                textFormat: Text.PlainText
                font.bold: true
                font.pointSize: window.font.pointSize + 2
                horizontalAlignment: Text.AlignHCenter
                wrapMode: Text.Wrap
            }
        }
    }

    footer: Control {
        id: statusBar

        objectName: "statusBar"
        leftPadding: 0
        rightPadding: 0
        topPadding: 0
        bottomPadding: 0
        implicitHeight: (window.bridge.jobRunning || window.bridge.applyCommands.length > 0)
                        ? Math.max(statusLine.implicitHeight, statusRow.implicitHeight)
                        : statusLine.implicitHeight

        contentItem: RowLayout {
            id: statusRow

            spacing: 8

            Label {
                id: statusLine

                objectName: "statusLine"
                padding: 4
                leftPadding: 8
                elide: Text.ElideRight
                text: window.bridge.statusLine
                textFormat: Text.PlainText
                Layout.fillWidth: true
                Layout.minimumWidth: 0
            }
            ProgressBar {
                id: jobProgress

                objectName: "jobProgress"
                visible: window.bridge.jobRunning
                indeterminate: window.bridge.jobProgressIndeterminate
                from: 0
                to: 1
                value: window.bridge.jobProgressValue
                Layout.preferredWidth: 120
                Layout.maximumWidth: 140
                Layout.alignment: Qt.AlignVCenter
                Accessible.name: window.bridge.jobText !== "" ? window.bridge.jobText
                                                              : qsTr("Job progress")
                Accessible.ignored: !visible
            }
            Button {
                id: cancelJobButton

                objectName: "cancelJobButton"
                visible: window.bridge.jobRunning
                text: window.bridge.jobCancelling ? qsTr("Cancelling…") : qsTr("Cancel Job")
                enabled: window.keysToReview && !window.bridge.jobCancelling
                focusPolicy: Qt.NoFocus
                Layout.rightMargin: 8
                Layout.topMargin: 2
                Layout.bottomMargin: 2
                Layout.alignment: Qt.AlignVCenter
                Accessible.ignored: !visible
                onClicked: window.bridge.cancelJob()
            }
            Button {
                id: viewCommandsButton

                objectName: "viewCommandsButton"
                visible: !window.bridge.jobRunning && window.bridge.applyCommands.length > 0
                text: qsTr("View Commands…")
                enabled: window.keysToReview
                focusPolicy: Qt.NoFocus
                Layout.rightMargin: 8
                Layout.topMargin: 2
                Layout.bottomMargin: 2
                Layout.alignment: Qt.AlignVCenter
                Accessible.ignored: !visible
                onClicked: applyCommandsDialog.openSheet()
            }
        }
    }

    // Where the right-click menus open from: a pixel square, moved to each click before the menu
    // opens (menuAnchor.popupAt). In the window's content, which outlives every row.
    Item {
        id: menuAnchor

        function popupAt(menu: WholeMenu, from: Item, where: point) {
            const at = window.contentItem.mapFromItem(from, where);
            menuAnchor.x = at.x;
            menuAnchor.y = at.y;
            menu.popup(menuAnchor, Qt.point(0, 0));
        }

        width: 1
        height: 1
    }

    // The right-click menu of a row of the list, or of the finding in the details panel, for the
    // entry openRowMenu(index) targets, at the point of the click. Its items read keyed properties
    // on the bridge so async splices and open questions never act on a stale selection or wrong
    // entry. Native where Qt has the platform's menus (on macOS, say), so that it is the system's
    // own right-click menu, which has the keys while open. Wherever Qt has none, offscreen among
    // them, Qt Quick draws it: in a popup window of its own over the window where the platform has
    // such windows, and in the window where it has none. Either way the window's shortcuts hear
    // each key first: MenuKeys' popup rule then gives the open menu its keys (menu_keys.h).
    WholeMenu {
        id: rowMenu

        property int openSeq: 0

        function openFor(index: int, from: Item, where: point) {
            rowMenu.openSeq += 1;
            window.bridge.openRowMenu(index);
            menuAnchor.popupAt(rowMenu, from, where);
        }

        objectName: "rowMenu"
        popupType: Popup.Native
        // The rect Qt hands Wayland is the item's moved right by the menu's overlap and narrowed by
        // twice it. A style's overlap shows only on a submenu, which this menu never is, so none:
        // the rect is then menuAnchor's own, at the click, in every style.
        overlap: 0
        // Native macOS menus emit closed before the chosen item's triggered, so defer clearing
        // menuKey until after triggered runs and ignore stale callbacks from an earlier open.
        onClosed: {
            const seq = rowMenu.openSeq;
            Qt.callLater(() => {
                if (!rowMenu.opened && rowMenu.openSeq === seq) {
                    window.bridge.closeRowMenu();
                }
            });
        }

        MenuItem {
            objectName: "rowAccept"
            text: qsTr("&Accept")
            enabled: window.keysToReview && window.bridge.rowMenuCanDecide
            onTriggered: window.bridge.rowMenuAccept()
        }
        MenuItem {
            objectName: "rowReject"
            text: qsTr("&Reject")
            enabled: window.keysToReview && window.bridge.rowMenuCanDecide
            onTriggered: window.bridge.rowMenuReject()
        }
        MenuItem {
            objectName: "rowEdit"
            text: qsTr("&Edit Wording…")
            enabled: window.keysToReview && window.bridge.rowMenuCanEdit
            onTriggered: {
                details.cursorAt = -1;
                window.bridge.rowMenuEdit();
            }
        }
        MenuItem {
            objectName: "rowClear"
            text: qsTr("&Back to Undecided")
            enabled: window.keysToReview && window.bridge.rowMenuCanDecide
            onTriggered: window.bridge.rowMenuClear()
        }
        MenuSeparator {}
        MenuItem {
            objectName: "rowPlay"
            text: qsTr("Show in &Video")
            enabled: window.keysToReview && window.bridge.rowMenuValid
            onTriggered: window.bridge.rowMenuPlay()
        }
        MenuItem {
            objectName: "rowShowEachEpisode"
            text: qsTr("&Show Each Episode")
            checkable: true
            checked: window.bridge.rowMenuExpanded
            enabled: window.keysToReview && window.bridge.rowMenuCanExpand
            onTriggered: window.bridge.rowMenuToggle()
        }
        MenuSeparator {}
        MenuItem {
            objectName: "rowCopy"
            text: qsTr("&Copy Subtitle Line")
            enabled: window.keysToReview && window.bridge.rowMenuCanCopy
            onTriggered: window.bridge.rowMenuCopy()
        }
        MenuItem {
            objectName: "rowShowInFolder"
            text: qsTr("Show &File in Folder")
            enabled: window.keysToReview && window.bridge.rowMenuValid
            onTriggered: window.bridge.rowMenuShowInFolder()
        }
        MenuSeparator {}
        MenuItem {
            objectName: "rowRecheck"
            text: qsTr("Check Episode A&gain…")
            enabled: window.keysToReview && window.bridge.rowMenuCanRecheck
            onTriggered: window.bridge.rowMenuRecheck()
        }
    }

    WholeMenu {
        id: episodeMenu

        property string path

        function openFor(path: string, from: Item, where: point) {
            episodeMenu.path = path;
            menuAnchor.popupAt(episodeMenu, from, where);
        }

        objectName: "episodeMenu"
        popupType: Popup.Native
        overlap: 0

        MenuItem {
            objectName: "episodeRecheck"
            text: qsTr("Check Episode &Again…")
            enabled: window.keysToReview && window.bridge.hasReview && !window.bridge.editing
                     && !window.bridge.jobApplying && !window.bridge.jobPreparing
                     && !window.bridge.jobCancelling && episodeMenu.path !== ""
            onTriggered: window.bridge.recheckPath(episodeMenu.path)
        }
    }

    SettingsWindow {
        id: settingsWindow

        settings: window.settings
        bridge: window.bridge
        separator: window.separator
    }

    component SubtitleRows: ColumnLayout {
        id: section

        required property string heading
        required property list<string> rows

        spacing: 4

        Label {
            objectName: "lineBreakHeading"
            text: section.heading
            font.bold: true
            Layout.fillWidth: true
        }
        Repeater {
            model: section.rows
            delegate: RowLayout {
                id: row

                required property int index
                required property string modelData

                objectName: "lineBreakRow"
                Layout.fillWidth: true

                // Number the subtitle rows so that a wrapped continuation can't look like a break.
                Label {
                    text: qsTr("%1.").arg(row.index + 1)
                    Layout.alignment: Qt.AlignTop
                    Accessible.ignored: true
                }
                Label {
                    objectName: "lineBreakRowText"
                    text: row.modelData
                    textFormat: Text.PlainText
                    wrapMode: Text.Wrap
                    Layout.fillWidth: true
                    Accessible.name: qsTr("Row %1: %2").arg(row.index + 1).arg(row.modelData)
                }
            }
        }
    }

    Dialog {
        id: lineBreakDialog

        objectName: "lineBreakDialog"
        readonly property string currentId: window.bridge.fatal === "" && !settingsWindow.visible
                                            && !questionDialog.visible
                                            && window.bridge.questionKind === ""
                                            && !window.localDialogOpen
                                            ? window.bridge.lineBreakPreviewId : ""
        property string offeredId: ""
        property bool restoreActivation: false

        title: qsTr("Keep the line break")
        anchors.centerIn: parent
        width: Math.min(window.width - 40, 540)
        height: Math.min(window.height - 40, implicitHeight)
        // The video's own window would draw over an item popup.
        popupType: Popup.Window
        modal: true
        focus: true
        font: window.font
        closePolicy: Popup.CloseOnEscape

        onCurrentIdChanged: {
            if (lineBreakDialog.offeredId !== "" && lineBreakDialog.offeredId !== currentId) {
                // Withdrawal may be the start of confirmation. Dismiss without answering it.
                lineBreakDialog.offeredId = "";
                lineBreakDialog.close();
            }
            if (currentId !== "") {
                lineBreakDialog.offeredId = currentId;
                if (window.videoOut) {
                    window.requestActivate();
                }
                lineBreakDialog.open();
            }
        }
        onOpened: {
            const scroll = layoutScroll.contentItem as Flickable;
            scroll.contentY = scroll.originY;
            cancelLayout.forceActiveFocus();
        }
        onAboutToHide: {
            // Qt clears the popup item's focus before the popup window gives up the keys.
            lineBreakDialog.restoreActivation = window.active;
            const preview = lineBreakDialog.offeredId;
            lineBreakDialog.offeredId = "";
            if (preview !== "") {
                window.bridge.cancelLineBreak(preview);
            }
        }
        // The popup window can still be relinquishing focus when it emits closed.
        onClosed: Qt.callLater(() => {
            if (!lineBreakDialog.visible && !questionDialog.visible && !window.bridge.editing
                    && !settingsWindow.visible && !window.localDialogOpen
                    && window.bridge.fatal === "") {
                if (lineBreakDialog.restoreActivation) {
                    window.requestActivate();
                }
                window.restoreReviewFocus();
            }
        })

        contentItem: ScrollView {
            id: layoutScroll

            clip: true
            implicitHeight: layoutsBody.implicitHeight
            contentHeight: layoutsBody.implicitHeight
            contentWidth: availableWidth
            activeFocusOnTab: contentHeight > availableHeight
            Keys.onUpPressed: rowsBar.decrease()
            Keys.onDownPressed: rowsBar.increase()
            ScrollBar.vertical: ScrollBar { id: rowsBar }

            ColumnLayout {
                id: layoutsBody

                width: layoutScroll.availableWidth - rowsBar.implicitWidth
                spacing: 12

                SubtitleRows {
                    objectName: "lineBreakSource"
                    heading: qsTr("Original")
                    rows: window.bridge.lineBreakSourceRows
                    Layout.fillWidth: true
                }
                SubtitleRows {
                    objectName: "lineBreakResult"
                    heading: qsTr("Keep the line break")
                    rows: window.bridge.lineBreakResultRows
                    Layout.fillWidth: true
                }
                Label {
                    objectName: "lineBreakCoverage"
                    text: window.bridge.lineBreakCoverage
                    textFormat: Text.PlainText
                    wrapMode: Text.Wrap
                    Layout.fillWidth: true
                }
            }
        }
        footer: RowLayout {
            Item { Layout.fillWidth: true }
            Button {
                id: cancelLayout

                objectName: "cancelLineBreak"
                text: qsTr("Cancel")
                Layout.bottomMargin: 8
                onClicked: lineBreakDialog.close()
            }
            Button {
                objectName: "useLineBreak"
                text: qsTr("Use this layout")
                enabled: lineBreakDialog.offeredId !== ""
                Layout.rightMargin: 8
                Layout.bottomMargin: 8
                onClicked: {
                    const preview = lineBreakDialog.offeredId;
                    lineBreakDialog.offeredId = "";
                    window.bridge.useLineBreak(preview);
                    lineBreakDialog.close();
                }
            }
        }
    }

    QuestionDialog {
        id: questionDialog

        bridge: window.bridge
        parentWindow: window
        settingsOpen: settingsWindow.visible || window.localDialogOpen
        lineBreakOpen: lineBreakDialog.visible
        videoOut: window.videoOut
        onAboutToShow: {
            rowMenu.close();
            episodeMenu.close();
        }
        onRestoreFocus: window.restoreReviewFocus()
    }

    OpenReviewDialog {
        id: openReviewDialog

        bridge: window.bridge
        parentWindow: window
        otherDialogsOpen: settingsWindow.visible || lineBreakDialog.visible
                          || questionDialog.visible || checkFolderDialog.visible
                          || shortcutsDialog.visible || llmCostsDialog.visible
                          || applyDialog.visible || applyCommandsDialog.visible
                          || extractDialog.visible || asrModelsDialog.visible
        videoOut: window.videoOut
        onAboutToShow: {
            rowMenu.close();
            episodeMenu.close();
        }
        onRestoreFocus: window.restoreReviewFocus()
    }

    CheckFolderDialog {
        id: checkFolderDialog

        bridge: window.bridge
        settings: window.settings
        parentWindow: window
        otherDialogsOpen: settingsWindow.visible || lineBreakDialog.visible
                          || questionDialog.visible || openReviewDialog.visible
                          || shortcutsDialog.visible || llmCostsDialog.visible
                          || applyDialog.visible || applyCommandsDialog.visible
                          || extractDialog.visible || asrModelsDialog.visible
        videoOut: window.videoOut
        onAboutToShow: {
            rowMenu.close();
            episodeMenu.close();
        }
        onRestoreFocus: window.restoreReviewFocus()
    }

    ShortcutsDialog {
        id: shortcutsDialog

        bridge: window.bridge
        parentWindow: window
        otherDialogsOpen: settingsWindow.visible || lineBreakDialog.visible
                          || questionDialog.visible || openReviewDialog.visible
                          || checkFolderDialog.visible || llmCostsDialog.visible
                          || applyDialog.visible || applyCommandsDialog.visible
                          || extractDialog.visible || asrModelsDialog.visible
        videoOut: window.videoOut
        onAboutToShow: {
            rowMenu.close();
            episodeMenu.close();
        }
        onRestoreFocus: window.restoreReviewFocus()
    }

    LlmCostsDialog {
        id: llmCostsDialog

        bridge: window.bridge
        parentWindow: window
        otherDialogsOpen: settingsWindow.visible || lineBreakDialog.visible
                          || questionDialog.visible || openReviewDialog.visible
                          || checkFolderDialog.visible || shortcutsDialog.visible
                          || applyDialog.visible || applyCommandsDialog.visible
                          || extractDialog.visible || asrModelsDialog.visible
        videoOut: window.videoOut
        onAboutToShow: {
            rowMenu.close();
            episodeMenu.close();
        }
        onRestoreFocus: window.restoreReviewFocus()
    }

    ApplyDialog {
        id: applyDialog

        bridge: window.bridge
        settings: window.settings
        parentWindow: window
        otherDialogsOpen: settingsWindow.visible || lineBreakDialog.visible
                          || questionDialog.visible || openReviewDialog.visible
                          || checkFolderDialog.visible || shortcutsDialog.visible
                          || llmCostsDialog.visible || applyCommandsDialog.visible
                          || extractDialog.visible || asrModelsDialog.visible
        videoOut: window.videoOut
        onAboutToShow: {
            rowMenu.close();
            episodeMenu.close();
        }
        onRestoreFocus: window.restoreReviewFocus()
    }

    ApplyCommandsDialog {
        id: applyCommandsDialog

        bridge: window.bridge
        parentWindow: window
        otherDialogsOpen: settingsWindow.visible || lineBreakDialog.visible
                          || questionDialog.visible || openReviewDialog.visible
                          || checkFolderDialog.visible || shortcutsDialog.visible
                          || llmCostsDialog.visible || applyDialog.visible
                          || extractDialog.visible || asrModelsDialog.visible
        videoOut: window.videoOut
        onAboutToShow: {
            rowMenu.close();
            episodeMenu.close();
        }
        onRestoreFocus: window.restoreReviewFocus()
    }

    TimingReportWindow {
        id: timingWindow

        objectName: "timingWindow"
        sessionBridge: window.bridge
        settings: window.settings
        parentWindow: window
        onShowInVideo: (file, atMs, exactFrame, sid, aid, play, forcePause, title,
                        audioChoices) => toolVideoWindow.openPreview(
                           file, atMs, exactFrame, sid, aid, play, forcePause, title, audioChoices)
    }

    AudioReportWindow {
        id: audioWindow

        objectName: "audioWindow"
        sessionBridge: window.bridge
        settings: window.settings
        parentWindow: window
        onShowInVideo: (file, atMs, exactFrame, sid, aid, play, forcePause, title,
                        audioChoices) => toolVideoWindow.openPreview(
                           file, atMs, exactFrame, sid, aid, play, forcePause, title, audioChoices)
    }

    RetimeReportWindow {
        id: retimeWindow

        objectName: "retimeWindow"
        sessionBridge: window.bridge
        settings: window.settings
        parentWindow: window
        onShowInVideo: (file, atMs, exactFrame, sid, aid, play, forcePause, title,
                        audioChoices) => toolVideoWindow.openPreview(
                           file, atMs, exactFrame, sid, aid, play, forcePause, title, audioChoices)
    }

    ToolVideoWindow {
        id: toolVideoWindow

        objectName: "toolVideoWindow"
        toolVideo: window.toolVideo
        settings: window.settings
        parentWindow: window
    }

    ExtractDialog {
        id: extractDialog

        bridge: window.bridge
        settings: window.settings
        parentWindow: window
        otherDialogsOpen: settingsWindow.visible || lineBreakDialog.visible
                          || questionDialog.visible || openReviewDialog.visible
                          || checkFolderDialog.visible || shortcutsDialog.visible
                          || llmCostsDialog.visible || applyDialog.visible
                          || applyCommandsDialog.visible || asrModelsDialog.visible
        videoOut: window.videoOut
        onAboutToShow: {
            rowMenu.close();
            episodeMenu.close();
        }
        onRestoreFocus: window.restoreReviewFocus()
    }

    AsrModelsDialog {
        id: asrModelsDialog

        bridge: window.bridge
        parentWindow: window
        otherDialogsOpen: settingsWindow.visible || lineBreakDialog.visible
                          || questionDialog.visible || openReviewDialog.visible
                          || checkFolderDialog.visible || shortcutsDialog.visible
                          || llmCostsDialog.visible || applyDialog.visible
                          || applyCommandsDialog.visible || extractDialog.visible
        videoOut: window.videoOut
        onAboutToShow: {
            rowMenu.close();
            episodeMenu.close();
        }
        onRestoreFocus: window.restoreReviewFocus()
    }

    // What ended review in an error; closing it ends the program. Drawn in the window's scene,
    // which draws under the video's window wherever the two meet: so the video's window hides while
    // it shows, held or out (the handler beside the video's container), as the error has ended
    // review and the video has nothing more to show.
    Dialog {
        objectName: "fatal"
        anchors.centerIn: parent
        // A width of its own: left to size itself, the dialog's width and its label's loop.
        width: Math.min(window.width - 40, 640)
        modal: true
        // Closing it ends the program, which a stray click beside it should not.
        closePolicy: Popup.CloseOnEscape
        title: qsTr("subcheck")
        standardButtons: Dialog.Ok
        visible: window.bridge.fatal !== ""
        // Settings, modal, would hold the keys from the window this dialog is in, and with them
        // the keys that close it.
        onAboutToShow: {
            settingsWindow.close();
            lineBreakDialog.close();
            questionDialog.close();
            openReviewDialog.close();
            checkFolderDialog.close();
            shortcutsDialog.close();
            llmCostsDialog.close();
            applyDialog.close();
            applyCommandsDialog.close();
            extractDialog.close();
            asrModelsDialog.close();
        }
        onClosed: window.bridge.dismiss()

        Label {
            anchors.fill: parent
            text: window.bridge.fatal
            textFormat: Text.PlainText
            wrapMode: Text.Wrap
        }
    }
}
