// A menu as wide as its items ask, each drawn whole with its shortcut. The styles size a menu item
// without its shortcut's text: Breeze gives the shortcut only the width the item has to spare and
// draws it over the label when there is none, and Fusion hides it. Fusion's menu keeps its
// background's width, too, whatever its items ask. So each item asks for its own width, the
// spacing and its shortcut's text laid end to end, and the menu takes the widest: an end-to-end
// sum, so that a style that already counts the shortcut gets a menu a little wider than it needs.
//
// An item that is one choice of several, its action in an exclusive ActionGroup, draws a radio: a
// check box reads as a choice that can be turned off. KDE's styles draw a radio of their own: the
// desktop style for any such item, and Breeze, which loads one into the item's indicator, only for
// an autoExclusive item, so each such item is made autoExclusive. For a style with none, the menu
// draws its own radio in the box's place: Fusion draws a check box on every checkable item, and
// Basic only a check mark while the item is checked. autoExclusive joins every such item of one
// menu into one group, whatever their actions' groups, so a menu holds at most one exclusive
// ActionGroup.
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls
import QtQuick.Templates as T

Menu {
    id: menu

    // What the item at `index` of `of` asks, the text of its shortcut measured in its font. A
    // separator asks its own width.
    component Need: TextMetrics {
        id: need

        required property T.Menu of
        required property int index

        readonly property Item drawn: of.itemAt(index)
        readonly property T.MenuItem item: drawn as T.MenuItem
        // The text the platform shows for the item's shortcut. Disabled, so that it catches no key,
        // which its action's own shortcut takes.
        readonly property Shortcut keys: Shortcut {
            enabled: false
            sequence: need.item?.action?.shortcut ?? ""
        }
        readonly property real asked: !item ? (drawn?.implicitWidth ?? 0)
                                            : item.implicitWidth + item.spacing
                                              + (text === "" ? 0 : advanceWidth)

        font: item?.font ?? of.font
        text: keys.nativeText
    }

    // The radio in place of the style's box on the item at `index` of `of`, where that item is one
    // choice of several and the style draws no radio of its own for it; never where the style's box
    // is a Loader, as Breeze's is, whatever it holds (the comment on `shown` says why). The style's
    // box stays, hidden, so that the item's words keep their place and the item the width Need
    // measures; the radio takes the box's place, as wide as the box's narrower side. Drawn in the
    // palette roles Basic's radio button takes, the base, light while the item is pressed, as
    // Basic's check box turns too, ringed in mid with a dot in text, from the item's palette, which
    // greys as the item does. Wherever the item is one choice of several, whether this radio is
    // drawn or not, the Choice makes the item autoExclusive.
    component Choice: Rectangle {
        id: choice

        required property T.Menu of
        required property int index
        // Set as its Instantiator drops it, at each change of the menu's items, so that its
        // Bindings give back what they hold at once. A Binding gives back what it held as it is
        // deleted, and the Instantiator deletes it only later, after the Choice made in its place
        // has taken the same item: the box would show again beside the new radio, and the item
        // would lose its autoExclusive.
        property bool dropped: false

        readonly property T.MenuItem item: of.itemAt(index) as T.MenuItem
        readonly property Item box: item?.indicator ?? null
        // The box untyped, so that what a style adds to its own box can be read: KDE's desktop
        // style's says by elementType whether it draws a radio, as it does on such an item already,
        // where this one would hide it. The property and its "radiobutton" are qqc2-desktop-style's
        // private CheckIndicator's, which no test here loads: should KDE rename either, or decide a
        // radio another way, this radio is drawn over KDE's own and hides it.
        readonly property var styleBox: box
        readonly property bool oneOfSeveral: {
            const group = item?.action?.T.ActionGroup.group;
            return item !== null && item.checkable && (group?.exclusive ?? false);
        }
        // Breeze's box is a Loader, which loads Breeze's own radio for an autoExclusive item. The
        // Loader sits at the item's corner while what it loads places itself, so a radio drawn in
        // the Loader's place would sit over the item's words; and hidden, the Loader would unload
        // Breeze's radio and give up the room Breeze's menu keeps for it. Should Breeze's box stop
        // being a Loader, this radio is drawn at the box's x and y, and should it stop choosing by
        // autoExclusive, Breeze draws a check box on each choice.
        readonly property bool shown: !dropped && box !== null && oneOfSeveral
                                      && styleBox.elementType !== "radiobutton"
                                      && (box as Loader) === null

        objectName: "radioIndicator"
        parent: shown ? item : null
        visible: shown
        x: shown ? box.x + (box.width - width) / 2 : 0
        y: shown ? box.y + (box.height - height) / 2 : 0
        width: shown ? Math.min(box.width, box.height) : 0
        height: width
        radius: width / 2
        color: !item ? "transparent" : item.down ? item.palette.light : item.palette.base
        border.color: item?.palette.mid ?? "transparent"

        // Breeze loads its own radio into the item's indicator only for an autoExclusive item, and
        // a check box for any other checkable item: without this, each choice under Breeze shows a
        // check box.
        Binding {
            target: choice.item
            property: "autoExclusive"
            value: true
            when: choice.oneOfSeveral && !choice.dropped
        }

        Binding {
            target: choice.box
            property: "visible"
            value: false
            when: choice.shown
        }

        // A quarter of the ring's width in from each side, in whole pixels, so that it sits in the
        // ring's middle.
        Rectangle {
            objectName: "radioDot"
            anchors.fill: parent
            anchors.margins: Math.round(choice.width / 4)
            radius: width / 2
            color: choice.item?.palette.text ?? "transparent"
            visible: choice.item?.checked ?? false
        }
    }

    // The widest that an item asks.
    readonly property real widest: {
        let widest = 0;
        for (let i = 0; i < needs.count; ++i) {
            const each = needs.objectAt(i) as Need;
            if (each) {
                widest = Math.max(widest, each.asked);
            }
        }
        return widest;
    }

    // Whole pixels, rounded up: a menu drawn in a window of its own is cut to whole pixels, which
    // would take the fraction from the widest item's shortcut.
    width: Math.ceil(Math.max(implicitWidth, leftPadding + rightPadding + widest))
    // Gone at once as it closes, whatever fade the style gives it, and KDE's styles give one: the
    // bar opens the next menu as it closes one, and on Wayland a menu in a window of its own that
    // opens while another still shows is placed under that one, and goes when that one does, a
    // fault in Qt (QTBUG-153040).
    exit: null

    Instantiator {
        id: needs

        objectName: "itemNeeds"
        model: menu.count
        delegate: Need {
            of: menu
        }
    }

    Instantiator {
        objectName: "itemChoices"
        model: menu.count
        delegate: Choice {
            of: menu
        }
        onObjectRemoved: (index, object) => {
            (object as Choice).dropped = true;
        }
    }
}
