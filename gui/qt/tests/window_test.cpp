// The real window, its QML loaded from the module as the app loads it, offscreen, on real sessions
// over the runs seeded for it: keys pressed, menu items chosen and rows, entries and buttons
// clicked as a person would, through the QML's handlers to review and back. Every test leaves the
// runs as it found them. Its video pane makes a real mpv, which offscreen can never show video:
// the player's own tests run it on a fake, and so do the tests here that need an Open to land. Its
// settings are in a directory each window makes and removes, never the user's.
#include "fake_mpv.h"
#include "key_names.h"
#include "menu_keys.h"
#include "mpv_item.h"
#include "offscreen_main.h"
#include "press_away.h"
#include "said.h"
#include "told.h"
#include "window_settings.h"
#include "words.h"

#include <QAccessible>
#include <QClipboard>
#include <QCoreApplication>
#include <QDateTime>
#include <QDir>
#include <QElapsedTimer>
#include <QEventLoop>
#include <QFile>
#include <QFileInfo>
#include <QFont>
#include <QFontInfo>
#include <QFontMetricsF>
#include <QKeyEvent>
#include <QKeySequence>
#include <QMetaProperty>
#include <QPalette>
#include <QPointingDevice>
#include <QProcess>
#include <QQmlApplicationEngine>
#include <QQmlComponent>
#include <QQmlEngine>
#include <QQuickItem>
#include <QQuickWindow>
#include <QRegularExpression>
#include <QScopeGuard>
#include <QScreen>
#include <QSignalSpy>
#include <QStandardPaths>
#include <QStyleHints>
#include <QTemporaryDir>
#include <QTest>
#include <QTimer>
#include <QWheelEvent>
#include <QtMath>
#include <QtQml/QQmlExtensionPlugin>

#include <algorithm>
#include <chrono>
#include <cmath>
#include <cstdio>
#include <functional>
#include <memory>
#include <optional>
#include <sstream>
#include <string>
#include <tuple>
#include <utility>
#include <variant>
#include <vector>

Q_IMPORT_QML_PLUGIN(SubcheckPlugin)

namespace {

std::string media() { return qEnvironmentVariable("SUBCHECK_TEST_MEDIA").toStdString(); }

std::string clean() { return qEnvironmentVariable("SUBCHECK_TEST_CLEAN").toStdString(); }

// The message handler quietOffscreen was installed over, which every message but the three it
// drops goes on to, and whether it was installed, so that the end of the run puts that handler
// back.
QtMessageHandler testsOwn = nullptr;
bool quieted = false;

// The offscreen platform can neither raise a window, pass a window's least size on nor put a
// window in another, and says so each time Settings is raised or its contents grow and each time
// the details panel takes the video's window in or lets it go: nothing here rests on any of them.
// With no handler beneath it, a message goes to stderr, as Qt's own handler would write it.
void quietOffscreen(QtMsgType type, const QMessageLogContext &context, const QString &message) {
    if (message == QLatin1String("This plugin does not support raise()") ||
        message == QLatin1String("This plugin does not support propagateSizeHints()") ||
        message == QLatin1String("This plugin does not support setParent!")) {
        return;
    }
    if (testsOwn) {
        testsOwn(type, context, message);
    } else {
        std::fprintf(stderr, "%s\n", qPrintable(qFormatLogMessage(type, context, message)));
    }
}

// More reviews than the sidebar has room for, each with `count` findings.
std::vector<subcheck_ffi::FolderView> manyReviews(uint64_t count = 0) {
    std::vector<subcheck_ffi::FolderView> folders;
    for (int i = 0; i < 30; ++i) {
        const std::string name = "Show " + std::to_string(i);
        folders.push_back(subcheck_ffi::FolderView{"/m/" + name, name, count, false});
    }
    return folders;
}

// More episodes than the sidebar has room for at the window's least height: E00 to E39, of which
// the first twenty have no findings.
std::vector<subcheck_ffi::FileView> manyEpisodes() {
    std::vector<subcheck_ffi::FileView> files;
    for (int i = 0; i < 40; ++i) {
        const std::string label = (i < 10 ? "E0" : "E") + std::to_string(i);
        const uint64_t findings = i < 20 ? 0 : 2;
        files.push_back(subcheck_ffi::FileView{
            .path = "/m/S1/" + label + ".mkv",
            .label = label,
            .stage = subcheck_ffi::ScanStage(subcheck_ffi::ScanStage::kDone{findings}),
            .applying = std::nullopt,
            .lines = 400,
            .timing_only = false,
        });
    }
    return files;
}

// A finding with every part the details panel draws, each unlike the others.
subcheck_ffi::Detail everyPartOfAFinding() {
    using namespace subcheck_ffi;
    return Detail{
        .file = "/m/S1/E03.mkv",
        .label = "E03",
        .group = Group{{{"E03", std::nullopt}, {"E04", std::nullopt}}, 1},
        .at_ms = 754'450,
        .track = Track{3, 2, "Full", "en"},
        .more = 2,
        .note = FileNote::kChanged,
        .checking = Checking(Checking::kQueued{}),
        .truncated = Truncated{2'000'000, 1'000'000},
        .state = State::kRejected,
        .edited = false,
        .mark = Mark(Mark::kApplied{}),
        .original = "Your going",
        .wording = "You're going",
        .original_changed = Span{0, 4},
        .wording_changed = Span{0, 6},
        .reason = "your for you're",
        .kind = Kind(Kind::kLine{{"First before", "Second before"}, {"After"}}),
    };
}

// A row of 12 under `key`, 4 of them shown, with these fixes.
subcheck_ffi::EntryView rowOfTwelve(const subcheck_ffi::EntryKey &key,
                                    std::vector<subcheck_ffi::FixCount> fixes = {}) {
    return subcheck_ffi::EntryView{
        .key = key,
        .state = subcheck_ffi::State::kPending,
        .is_member = false,
        .expanded = false,
        .label = "E01",
        .shown = 4,
        .total = 12,
        .at_ms = 1000,
        .original = "befor",
        .wording = "before",
        .style = "Default",
        .marks = {},
        .track = std::nullopt,
        .fixes = std::move(fixes),
        .checking = false,
        .note = std::nullopt,
        .mixed = false,
        .check = subcheck_ffi::Check::kLlm,
        .original_changed = {0, 5},
        .wording_changed = {0, 6},
        .reason = "befor for before",
        .file = "/m/S1/E01.mkv",
        .editable = true,
    };
}

// The window over a bridge on `selector`, made as main.cpp makes it but for a short wait after a
// quit, as in the bridge's tests: the store is the test's own, so no lock held elsewhere slows
// review's end, and a review that does not end fails its test sooner. Its player gives an Open a
// long wait for the pane, which offscreen never shows video, so that a Show in Video still waits
// there however slow the runner. Its settings are kept in `settings`, a directory given, or else
// its own. Its bridge tells each action it sends, and holds them back from review once a test asks
// it to, so that a test sees what the window does before review answers. The window's other
// initial properties are `more`, given as main.cpp would give them. Its settings take the rules
// of `platform`, the one Qt runs on unless a test names another.
struct Shown {
    std::ostringstream out;
    std::ostringstream err;
    PlayerPort player{std::chrono::seconds(1), std::chrono::seconds(2), std::chrono::minutes(1)};
    Holding bridge;
    QTemporaryDir own;
    WindowSettings settings;
    QQmlApplicationEngine engine;
    QQuickWindow *window = nullptr;

    // Taken down once its video's place is laid out, or after a second all the same: the video's
    // window lays its pane out a frame or more after this one changes size; taken down before it
    // has, Qt warns that its animation driver is not running. Then what is still posted runs while
    // the windows stand: Qt's animation timer stops itself by a queued call, which, left to run
    // once the windows have gone, finds the driver stopped and warns in the next test.
    ~Shown() {
        if (engine.rootObjects().contains(window)) {
            static_cast<void>(runUntil([this] { return videoNotLaidOut().isEmpty(); }, 1000));
        }
        QCoreApplication::sendPostedEvents();
        QCoreApplication::processEvents();
    }

    // Runs the events until `done` holds, or for `ms` all the same, in an event loop as the app
    // runs them, not QTest's waits, which sleep between rounds of events: slept through while the
    // video's place settles, Qt's animation timer is left to stop a driver that has already
    // stopped, and Qt warns that it is not running in the next test.
    static bool runUntil(const std::function<bool()> &done, int ms = 5000) {
        QElapsedTimer clock;
        clock.start();
        while (!done()) {
            if (clock.elapsed() >= ms) {
                return false;
            }
            QEventLoop round;
            QTimer::singleShot(5, &round, &QEventLoop::quit);
            round.exec();
        }
        return true;
    }

    explicit Shown(std::vector<std::string> selector, const QString &kept = {},
                   const QVariantMap &more = {},
                   const QString &platform = QGuiApplication::platformName())
        : bridge(std::move(selector), player, out, err, std::chrono::seconds(1)),
          settings(std::make_unique<QSettings>((kept.isEmpty() ? own.path() : kept) +
                                                   "/subcheck-qt.conf",
                                               QSettings::IniFormat),
                   platform) {
        QVariantMap properties{{QStringLiteral("bridge"), QVariant::fromValue(&bridge)},
                               {QStringLiteral("settings"), QVariant::fromValue(&settings)}};
        properties.insert(more);
        engine.setInitialProperties(properties);
        engine.loadFromModule("Subcheck", "Main");
        if (!engine.rootObjects().isEmpty()) {
            window = qobject_cast<QQuickWindow *>(engine.rootObjects().first());
        }
    }

    // The window shown, as main.cpp shows it, and active, as a person's would be, its video's place
    // laid out; the session not started yet.
    bool show() {
        if (!window) {
            return false;
        }
        settings.show(window);
        return exposedAndActive();
    }

    // The window shown and the session started in main.cpp's order, review before the window's
    // first frame, so that what review says before then is covered too; then the window active
    // and its video's place laid out.
    bool start() {
        if (!window) {
            return false;
        }
        settings.show(window);
        bridge.start();
        return exposedAndActive();
    }

    QObject *find(const char *name) const { return window->findChild<QObject *>(name); }

    // The item called `name` in what the window draws, a Repeater's among them, which are no
    // QObject's children.
    QQuickItem *item(const char *name) const { return item(window->contentItem(), name); }

    QQuickWindow *settingsWindow() const {
        return qobject_cast<QQuickWindow *>(find("settingsWindow"));
    }
    // The item called `name` in the Settings window, which is not in the main window's scene.
    QQuickItem *settingsItem(const char *name) const {
        QQuickWindow *settings = settingsWindow();
        return settings ? item(settings->contentItem(), name) : nullptr;
    }

    // The video's own window, which the details panel holds, or which is out on its own. Out, it is
    // no child of the main window, which it is while held and where it is never held: the pane
    // drawn in it names it then.
    QQuickWindow *videoWindow() const {
        if (auto *child = qobject_cast<QQuickWindow *>(find("videoWindow"))) {
            return child;
        }
        QQuickItem *pane = videoItem("videoPane");
        return pane && pane->window() != window ? pane->window() : nullptr;
    }
    // The item called `name` in the video's pane, whichever window draws it.
    QQuickItem *videoItem(const char *name) const {
        auto *pane = qobject_cast<QQuickItem *>(find("videoPane"));
        return pane ? item(pane, name) : nullptr;
    }
    // The control bar that shows: the pane's while the video is out, the details panel's row's
    // while it is in. The row's by its own name, as the main window's scene holds the pane's too
    // where the video has no window of its own.
    QQuickItem *shownBar() const {
        return window->property("videoOut").toBool() ? videoItem("controlBar") : item("rowBar");
    }

    // What keeps the control bar that shows from being laid out at its width, and the video's
    // place from holding the video's pane, the video filling it, at the height the details panel
    // gives the place, said; nothing once they are. The bar's height moves all that is under it,
    // and the pane is laid out in the video's own window, which can draw after this one has placed
    // it, so a test that clicks there waits for both. Out, the bar is laid out at the pop-out's
    // width, and that alone is checked; a bar whose window is hidden lays nothing out.
    QString videoNotLaidOut() const {
        QQuickItem *slot = item("videoSlot");
        QQuickItem *pane = videoItem("videoPane");
        QQuickItem *video = videoItem("video");
        QQuickItem *bar = shownBar();
        if (!slot || !pane || !video || !bar) {
            return QStringLiteral("no videoSlot, videoPane, video or the bar shown");
        }
        if (!bar->window()->isVisible() || !bar->isVisible()) {
            return {};
        }
        auto *flow = bar->property("contentItem").value<QQuickItem *>();
        if (!flow) {
            return QStringLiteral("the bar shown has no contentItem");
        }
        QStringList off;
        // The lines the bar's groups take at its width, as its Flow fills them, against the lines
        // they are drawn on.
        const qreal spacing = flow->property("spacing").toReal();
        int lines = 0;
        int drawn = 0;
        qreal x = 0;
        qreal lastY = -1;
        const QList<QQuickItem *> groups = flow->childItems();
        for (QQuickItem *group : groups) {
            if (lines == 0 || (x > 0 && x + group->width() > flow->width())) {
                ++lines;
                x = 0;
            }
            x += group->width() + spacing;
            if (qAbs(group->y() - lastY) >= 0.5) {
                ++drawn;
                lastY = group->y();
            }
        }
        if (drawn != lines) {
            off << QStringLiteral("the bar's groups are on %1 lines, where %2 wide takes %3")
                       .arg(drawn)
                       .arg(flow->width())
                       .arg(lines);
        }
        if (window->property("videoOut").toBool()) {
            return off.join(QStringLiteral("; "));
        }
        // The pane at the place's size while its window shows, which lays out a frame after this
        // one. The window the container holds takes the place's size in whole pixels, so a 16:9
        // height that ends in a half is never the pane's; where the video has no window of its own
        // the pane fills the place itself.
        if (pane->window()->isVisible()) {
            const QSizeF held =
                pane->window() == window ? slot->size() : QSizeF(slot->size().toSize());
            if (qAbs(pane->width() - held.width()) >= 0.5 ||
                qAbs(pane->height() - held.height()) >= 0.5) {
                off << QStringLiteral("the pane is %1x%2 in a place %3x%4")
                           .arg(pane->width())
                           .arg(pane->height())
                           .arg(held.width())
                           .arg(held.height());
            }
            if (qAbs(video->height() - pane->height()) >= 0.5) {
                off << QStringLiteral("the video is %1 tall in a pane %2 tall")
                           .arg(video->height())
                           .arg(pane->height());
            }
        }
        const QVariant place = item("details")->property("videoPlaceHeight");
        if (!place.isValid()) {
            off << QStringLiteral("the details panel has no videoPlaceHeight");
        } else if (qAbs(slot->height() - place.toReal()) > 1) {
            off << QStringLiteral("the place is %1x%2, where the panel gives %3")
                       .arg(slot->width())
                       .arg(slot->height())
                       .arg(place.toReal());
        }
        return off.join(QStringLiteral("; "));
    }

    static QQuickItem *item(QQuickItem *in, const char *name) {
        if (in->objectName() == QLatin1String(name)) {
            return in;
        }
        const QList<QQuickItem *> children = in->childItems();
        for (QQuickItem *child : children) {
            if (QQuickItem *found = item(child, name)) {
                return found;
            }
        }
        return nullptr;
    }

    // The text the label called `name` in `in` draws.
    static QString text(QQuickItem *in, const char *name) {
        QQuickItem *label = item(in, name);
        return label ? label->property("text").toString() : QStringLiteral("(no %1)").arg(name);
    }

    // The lines a list of labels draws, in order: its Repeater, among its children, has no text.
    static QStringList lines(QQuickItem *of) {
        QStringList drawn;
        const QList<QQuickItem *> children = of->childItems();
        for (QQuickItem *child : children) {
            const QVariant line = child->property("text");
            if (line.isValid()) {
                drawn << line.toString();
            }
        }
        return drawn;
    }

    // The button in `in` that says `words`.
    static QQuickItem *button(QQuickItem *in, const QString &words) {
        if (in->inherits("QQuickAbstractButton") && in->property("text").toString() == words) {
            return in;
        }
        const QList<QQuickItem *> children = in->childItems();
        for (QQuickItem *child : children) {
            if (QQuickItem *found = button(child, words)) {
                return found;
            }
        }
        return nullptr;
    }

    // The menu of the bar, or under one of its menus, with the title `title`.
    QObject *menu(const char *title) const {
        QObject *bar = window->property("menuBar").value<QObject *>();
        for (QObject *each : bar->findChildren<QObject *>()) {
            if (each->inherits("QQuickMenu") && each->property("title").toString() == title) {
                return each;
            }
        }
        return nullptr;
    }

    // The entry of the bar that opens its menu at `index`.
    QQuickItem *barEntry(int index) const {
        QObject *bar = window->property("menuBar").value<QObject *>();
        QQuickItem *entry = nullptr;
        QMetaObject::invokeMethod(bar, "itemAt", Q_RETURN_ARG(QQuickItem *, entry),
                                  Q_ARG(int, index));
        return entry;
    }

    int rows() { return bridge.findings()->rowCount(); }

    QString decision(int row) {
        FindingsModel *list = bridge.findings();
        if (row >= list->rowCount()) {
            return {};
        }
        return list->data(list->index(row), FindingsModel::StateWordRole).toString();
    }

    // The delegate showing `row`, wherever the list has put it: never the highlight, which is the
    // list's child too, with no index of its own.
    QQuickItem *delegate(int row) const {
        auto *content = find("findings")->property("contentItem").value<QQuickItem *>();
        const QList<QQuickItem *> items = content->childItems();
        for (QQuickItem *each : items) {
            const QVariant index = each->property("index");
            if (index.isValid() && index.toInt() == row) {
                return each;
            }
        }
        return nullptr;
    }

    QPoint middle(QQuickItem *of) const {
        return of->mapToScene(QPointF(of->width() / 2, of->height() / 2)).toPoint();
    }

    // In the window the item is drawn in: an item of a menu Qt draws in a popup window of its own,
    // the right-click menu's among them, takes its clicks in that window.
    void click(QQuickItem *of) { click(of->window(), of); }
    void click(QQuickWindow *in, QQuickItem *of) {
        QTest::mouseClick(in, Qt::LeftButton, {}, middle(of));
    }
    void rightClick(QQuickItem *of) { QTest::mouseClick(window, Qt::RightButton, {}, middle(of)); }

    // The middle of the handle between the column `left` ends and the one `right` starts.
    QPoint handle(QQuickItem *left, QQuickItem *right) const {
        const qreal end = left->mapToScene(QPointF(left->width(), 0)).x();
        const qreal start = right->mapToScene(QPointF(0, 0)).x();
        return {qRound((end + start) / 2), window->height() / 2};
    }

    // That handle dragged `by` across.
    void drag(QQuickItem *left, QQuickItem *right, int by) {
        const QPoint at = handle(left, right);
        QTest::mousePress(window, Qt::LeftButton, {}, at);
        QTest::mouseMove(window, at + QPoint(by / 3, 0));
        QTest::mouseMove(window, at + QPoint(by, 0));
        QTest::mouseRelease(window, Qt::LeftButton, {}, at + QPoint(by, 0));
    }

    // The actions sent since `from`, the count of those sent before; and the last, none before
    // the first.
    QStringList since(qsizetype from) const { return bridge.sent.mid(from); }
    QString last() const { return bridge.sent.isEmpty() ? QString() : bridge.sent.last(); }

private:
    // The window shown waited for until it is exposed, then made active, as a person's would be,
    // and until its video's place is laid out.
    bool exposedAndActive() {
        if (!QTest::qWaitForWindowExposed(window)) {
            return false;
        }
        window->requestActivate();
        return QTest::qWaitForWindowActive(window) &&
               runUntil([this] { return videoNotLaidOut().isEmpty(); });
    }
};

// The file of the episode the check found nothing in, in a view of the run with no findings and
// the run with two episodes: first in review's order, as its folder's path sorts first, so the file
// review selects as that view opens.
QString noFindingsFile() { return QString::fromStdString(clean()) + "/typos.mkv"; }

// The details panel's view of what it scrolls; none without the panel's scroll view.
QQuickItem *detailsView(const Shown &w) {
    QQuickItem *scroll = w.item("detailsScroll");
    return scroll ? scroll->property("contentItem").value<QQuickItem *>() : nullptr;
}

// Where `item` starts in the details panel's view, and whether it lies wholly inside it. Without
// the view, NaN, which no place is, and false: mapped to no item, a place is the scene's, which a
// caller would take for the view's.
qreal topInDetails(const Shown &w, QQuickItem *item) {
    QQuickItem *view = detailsView(w);
    return view ? item->mapToItem(view, QPointF(0, 0)).y() : qQNaN();
}
bool inDetailsView(const Shown &w, QQuickItem *item) {
    QQuickItem *view = detailsView(w);
    if (!view) {
        return false;
    }
    const qreal top = topInDetails(w, item);
    return top >= -0.5 && top + item->height() <= view->height() + 0.5;
}

// The details' view's scroll bar that scrolls `which` way: the sideways one along the view's foot,
// the upright one along its right edge. None where the style gives the view none.
QQuickItem *detailsBar(const Shown &w, Qt::Orientation which) {
    QQuickItem *scroll = w.item("detailsScroll");
    const QList<QQuickItem *> parts = scroll ? scroll->childItems() : QList<QQuickItem *>();
    for (QQuickItem *part : parts) {
        if (part->inherits("QQuickScrollBar") &&
            part->property("orientation").value<Qt::Orientation>() == which) {
            return part;
        }
    }
    return nullptr;
}

// The room the video's control bar takes in the row under the video while the video is in: the
// row's height past its decisions and its top and bottom paddings, which is the bar's height and
// the gap under it while the bar has lines of its own, and what the bar stands past the buttons
// where it shares their line; 0 while the video is out, when the row holds the decisions alone.
// NaN, which no room is, without the row or its decisions.
qreal rowBarsPart(const Shown &w) {
    QQuickItem *decisions = w.item("decisions");
    QQuickItem *row = decisions ? Shown::item(decisions, "decisionRow") : nullptr;
    if (!row) {
        return qQNaN();
    }
    return decisions->height() - row->height() - decisions->property("topPadding").toReal() -
           decisions->property("bottomPadding").toReal();
}

// The window grown by the room the video's control bar takes in the row under the video, so that
// the details' view has the room it has without the bar: at the window's first size, a part low in
// the finding lies below the view, the bar taking that much of the panel's height above the
// finding. Grown, not scrolled to, as a scroll shows the view's scroll bar, which fades for a
// while after, and the window would be taken down while it fades.
void roomForTheBar(Shown &w) {
    QVERIFY2(w.item("decisions") && w.item("rowBar"), "no decisions or rowBar");
    QQuickItem *view = detailsView(w);
    QVERIFY2(view, "no detailsScroll");
    const qreal before = view->height();
    const qreal bar = rowBarsPart(w);
    QVERIFY2(!qIsNaN(bar), "no decisionRow");
    w.window->resize(w.window->width(), w.window->height() + qCeil(bar));
    QTRY_VERIFY(view->height() >= before + bar - 0.5);
}

// What keeps the details panel's block with the fix from being laid out as the window draws it
// next, the panel `width` wide, nothing once it is: the block as wide as the column it is in, its
// line inside it, and the video's place above it laid out. A change of the text's size or the
// window's moves the line's own size at once, and the panel and the block only as the window lays
// out what changed, before its next frame.
QString fixNotLaidOut(const Shown &w, qreal width) {
    QQuickItem *panel = w.item("details");
    QQuickItem *fixed = w.item("fixedBlock");
    QQuickItem *line = Shown::item(fixed, "blockLine");
    const QRectF drawn = line->mapRectToItem(fixed, line->boundingRect());
    QStringList off;
    if (qAbs(panel->width() - width) >= 0.5) {
        off << QStringLiteral("the panel is %1 wide, not %2").arg(panel->width()).arg(width);
    }
    if (qAbs(fixed->width() - fixed->parentItem()->width()) >= 0.5) {
        off << QStringLiteral("the block is %1 wide in a column %2 wide")
                   .arg(fixed->width())
                   .arg(fixed->parentItem()->width());
    }
    if (!fixed->boundingRect().adjusted(-0.5, -0.5, 0.5, 0.5).contains(drawn)) {
        off << QStringLiteral("the line is at %1,%2 %3x%4 in a block %5x%6")
                   .arg(drawn.x())
                   .arg(drawn.y())
                   .arg(drawn.width())
                   .arg(drawn.height())
                   .arg(fixed->width())
                   .arg(fixed->height());
    }
    if (const QString video = w.videoNotLaidOut(); !video.isEmpty()) {
        off << video;
    }
    return off.join(QStringLiteral("; "));
}

void layOut(QQuickItem *item);

// The fix's line drawn on one line: the details panel is given one fixed width at once, the
// window with it (`roomForOneLine`, which callers pass to fixNotLaidOut), an allowance that the
// wait below checks and that Row 0's fix fits in any font this suite meets, so that what a test
// says of a line of one never counts on a font. The window's height grows with the video above the
// line, which is as tall as the panel is wide times 9/16, and then by the room the video's control
// bar takes in the row under it at that width, measured once the row is laid out there, so that the
// details' view has the room it has without the bar. Fails the test, saying what it could not get,
// when the panel does not take the width or the line is not drawn on one line at it.
constexpr int roomForOneLine = 900;

void askRoomForOneLine(Shown &w, QQuickItem *line) {
    constexpr int asked = roomForOneLine;
    const QFont font = line->property("font").value<QFont>();
    const auto drawnLines = [line, font] {
        return qRound(line->property("contentHeight").toReal() / QFontMetricsF(font).lineSpacing());
    };
    QQuickItem *details = w.item("details");
    QVERIFY2(details, "no details");
    const int videoGrowth = qMax(0, qCeil((asked - details->width()) * 9.0 / 16.0));
    w.window->resize(w.settings.sidebarWidth() + asked + w.window->property("listLeast").toInt() +
                         w.window->property("handles").toInt(),
                     w.window->height() + videoGrowth);
    w.settings.keepColumns(w.settings.sidebarWidth(), asked);
    QTRY_VERIFY2(fixNotLaidOut(w, asked).isEmpty() && drawnLines() == 1,
                 qPrintable(QStringLiteral("asked for a panel %1 wide; it is %2 wide and draws the "
                                           "line in %3 lines; %4")
                                .arg(asked)
                                .arg(details->width())
                                .arg(drawnLines())
                                .arg(fixNotLaidOut(w, asked))));
    layOut(details);
    roomForTheBar(w);
}

// The entry `list` draws for its row `row`; none while it draws none.
QQuickItem *drawnEntry(QQuickItem *list, int row) {
    QQuickItem *each = nullptr;
    QMetaObject::invokeMethod(list, "itemAtIndex", Q_RETURN_ARG(QQuickItem *, each),
                              Q_ARG(int, row));
    return each;
}

// Where `entry` starts in `list`'s view, and whether it lies wholly inside it.
qreal topInList(QQuickItem *list, QQuickItem *entry) {
    return entry->mapToItem(list, QPointF(0, 0)).y();
}
bool inList(QQuickItem *list, QQuickItem *entry) {
    if (!entry) {
        return false;
    }
    const qreal top = topInList(list, entry);
    return top >= -0.5 && top + entry->height() <= list->height() + 0.5;
}

// The part called `name` of the details panel's block with the fix, where its edit opens: its line
// and the field that takes the line's place, no buttons. The block above it has the same parts and
// comes first in the window, its field never shown.
QQuickItem *inEdit(const Shown &w, const char *name) {
    QQuickItem *fixed = w.item("fixedBlock");
    return fixed ? Shown::item(fixed, name) : nullptr;
}

// Answers as mpv would the Open the window's player has under way on `mpv`, from its first
// request, where mpv is, to its load of `file`, which is left to land: mpv with `held` open (none
// when empty), with the given pause state. What the player asked, said, should it not be what the
// Open asks; nothing once it is.
QString answeredUpToTheLoad(FakeMpv &mpv, PlayerPort &player, const QString &file,
                            const QString &held = {}, bool paused = true) {
    QStringList expected{QStringLiteral("get path")};
    QStringList asked{mpv.last()};
    if (held.isEmpty()) {
        mpv.answer(player, {}, QStringLiteral("property unavailable"));
    } else {
        mpv.answer(player, held);
        expected << QStringLiteral("get pause");
        asked << mpv.last();
        mpv.answer(player, paused);
    }
    expected << QStringLiteral("set pause yes") << QStringLiteral("loadfile %1 replace").arg(file);
    asked << mpv.last();
    mpv.answer(player);
    asked << mpv.last().left(expected.last().size());
    mpv.answer(player);
    return asked == expected ? QString()
                             : QStringLiteral("asked %1").arg(asked.join(QStringLiteral(" | ")));
}

// `text` typed a key at a time into what has the window's keys.
void typeIn(const Shown &w, const char *text) {
    for (const char *key = text; *key; ++key) {
        QTest::keyClick(w.window, *key);
    }
}

// `window` resized and moved to `to`, waited for in an event loop until it has said so, as the
// settings hear it: its geometry reads as the platform has it at once, and the window says what
// changed only as the platform's report of it is handled.
bool resizeAndMove(QQuickWindow *window, const QRect &to) {
    QRect said = window->geometry();
    const QObject heard;
    QObject::connect(window, &QWindow::xChanged, &heard, [&said](int x) { said.moveLeft(x); });
    QObject::connect(window, &QWindow::yChanged, &heard, [&said](int y) { said.moveTop(y); });
    QObject::connect(window, &QWindow::widthChanged, &heard, [&said](int w) { said.setWidth(w); });
    QObject::connect(window, &QWindow::heightChanged, &heard,
                     [&said](int h) { said.setHeight(h); });
    window->resize(to.size());
    window->setPosition(to.topLeft());
    return Shown::runUntil([&said, &to] { return said == to; });
}

// The colour of the window palette's `role`.
QColor paletteColour(const Shown &w, const char *role) {
    return w.window->property("palette").value<QObject *>()->property(role).value<QColor>();
}

// The contrast between two colours as WCAG counts it: 1 for the same light, 21 for black on white.
qreal contrast(const QColor &a, const QColor &b) {
    const auto luminance = [](const QColor &c) {
        const auto linear = [](qreal v) {
            return v <= 0.04045 ? v / 12.92 : std::pow((v + 0.055) / 1.055, 2.4);
        };
        return 0.2126 * linear(c.redF()) + 0.7152 * linear(c.greenF()) + 0.0722 * linear(c.blueF());
    };
    const qreal x = luminance(a);
    const qreal y = luminance(b);
    return (std::max(x, y) + 0.05) / (std::min(x, y) + 0.05);
}

// What keeps `back`, a change block's background, from being a faint step from the window's colour:
// one the eye sees, but that leaves the block in the window's light or dark. Away from the window's
// text, so that it takes no contrast from the text nor from any of `tones`, which the block draws
// on it; or, where `toward`, as on a window with no room for the step away, toward the text, so
// that it takes no more contrast from a tone than the step is. Empty when it is one.
QString notAFaintStep(const QColor &window, const QColor &text, const QColor &back,
                      const QList<QColor> &tones, bool toward = false) {
    QStringList off;
    const qreal step = contrast(back, window);
    if (step < 1.02 || step > 1.2) {
        off << QStringLiteral("%1 is %2:1 from the window's %3")
                   .arg(back.name())
                   .arg(step)
                   .arg(window.name());
    }
    const bool nearer = contrast(back, text) < contrast(window, text);
    if (nearer != toward) {
        off << QStringLiteral("%1 is %2 the text's %3 than the window's %4 is")
                   .arg(back.name(),
                        nearer ? QStringLiteral("nearer") : QStringLiteral("no nearer"),
                        text.name(), window.name());
    }
    for (const QColor &tone : tones) {
        // A tone further from the window's colour than the block's is loses the step's contrast
        // exactly, on a block a step toward the text: the least rounding is let pass.
        const qreal kept =
            (toward ? contrast(tone, window) / step : contrast(tone, window)) * (1 - 1e-9);
        if (contrast(tone, back) < kept) {
            off << QStringLiteral("the tone %1 is %2:1 on %3, %4:1 on the window's %5")
                       .arg(tone.name())
                       .arg(contrast(tone, back))
                       .arg(back.name())
                       .arg(contrast(tone, window))
                       .arg(window.name());
        }
    }
    return off.join(QStringLiteral("; "));
}

// The play mark drawn in `holder`: the glyph its two bars are part of.
QQuickItem *glyphIn(QQuickItem *holder) {
    QQuickItem *bars = Shown::item(holder, "barsMark");
    return bars ? bars->parentItem() : nullptr;
}

// One pass over `item`'s layouts, the innermost first: an outer layout sizes its items from the
// implicit sizes the inner ones have then.
void layOutOnce(QQuickItem *item) {
    const QList<QQuickItem *> children = item->childItems();
    for (QQuickItem *child : children) {
        layOutOnce(child);
    }
    item->ensurePolished();
}

// `item`'s layouts laid out now, as the window lays them out before its next frame. Two passes, as
// the window goes on until nothing asks again: an outer layout gives its items their width only
// as it is laid out, after them, and what wraps at its width, as the control bar in the row under
// the video does, is as tall as it is at that width only on the pass after, which the outer layout
// then counts.
void layOut(QQuickItem *item) {
    layOutOnce(item);
    layOutOnce(item);
}

// The least width the window keeps: the sidebar's and the list's least, the handles between the
// columns, and the details panel's least, 340 px or, where any is wider, its decisions or the
// widest group of the row's control bar, each padded by the row, or One by One's row under the
// line, which the panel keeps room for in List too, with the column's margins, 8 px each side, the
// view's upright scroll bar and the view's frame beside it; whole pixels up. The decisions count
// from their parts: Undo, two of the row's spacings and the wider of the pairs beside it, Reject
// and Accept or Cancel and the edit's Accept, whichever shows, each button rounded up to a whole
// pixel, as the row lays each out. -1, which no window is, without one of the row's parts, the row
// under the line, the details' scroll view or its upright bar.
int leastWindowWidth(const Shown &w) {
    QQuickItem *decisions = w.item("decisions");
    QQuickItem *row = decisions ? Shown::item(decisions, "decisionRow") : nullptr;
    QQuickItem *bar = w.item("rowBar");
    QQuickItem *steps = w.item("steps");
    QQuickItem *scroll = w.item("detailsScroll");
    QQuickItem *upright = detailsBar(w, Qt::Vertical);
    if (!row || !bar || !steps || !scroll || !upright) {
        return -1;
    }
    for (const char *name :
         {"undoButton", "rejectButton", "acceptButton", "cancelButton", "saveButton"}) {
        if (!w.item(name)) {
            return -1;
        }
    }
    const auto wide = [&w](const char *name) { return std::ceil(w.item(name)->implicitWidth()); };
    const qreal decide = wide("rejectButton") + wide("acceptButton");
    const qreal edit = wide("cancelButton") + wide("saveButton");
    const qreal paddings =
        decisions->property("leftPadding").toReal() + decisions->property("rightPadding").toReal();
    const qreal group =
        wide("undoButton") + 2 * row->property("spacing").toReal() + std::max(decide, edit);
    const qreal barLeast = bar->property("leastWidth").toReal();
    const qreal under = steps->property("leastWidth").toReal() + 16 + upright->width() +
                        scroll->property("framePadding").toReal();
    return 160 + 260 + 2 +
           std::max(340, int(std::ceil(std::max({paddings + group, paddings + barLeast, under}))));
}

// The window at its least width. Read each time: the decisions' and the bar's widths follow their
// font's, and settle after a size of text does; and a window is never shrunk to a lowered minimum,
// so it is asked for the least each time the least has moved.
void toTheLeastWidth(Shown &w) {
    QVERIFY2(w.item("decisions") && w.item("rowBar") && w.item("steps"),
             "no decisions, rowBar or steps");
    QTRY_VERIFY2(
        [&w] {
            w.window->resize(w.window->minimumWidth(), w.window->minimumHeight());
            return w.window->minimumWidth() == leastWindowWidth(w) &&
                   w.window->width() == leastWindowWidth(w);
        }(),
        qPrintable(QStringLiteral("minimumWidth %1, width %2, least %3")
                       .arg(w.window->minimumWidth())
                       .arg(w.window->width())
                       .arg(leastWindowWidth(w))));
}

// The window grown until the details' view holds the details panel's block with the fix whole, its
// foot above the view's sideways scroll bar, which lies along the view's foot and takes a click
// there: in the narrowest panel at the largest size of text, what is above the block wraps at the
// panel's width and can push it that far down at the window's first height. Grown, not scrolled to,
// for the reason roomForTheBar gives.
void roomForTheFix(Shown &w) {
    QQuickItem *fixed = w.item("fixedBlock");
    QVERIFY2(fixed, "no fixedBlock");
    QQuickItem *sideways = detailsBar(w, Qt::Horizontal);
    QVERIFY2(sideways, "no sideways scroll bar");
    // How far the block's foot lies below the bar's top.
    const auto below = [fixed, sideways] {
        return fixed->mapToScene(QPointF(0, fixed->height())).y() -
               sideways->mapToScene(QPointF(0, 0)).y();
    };
    layOut(w.item("details"));
    if (below() > 0) {
        w.window->resize(w.window->width(), w.window->height() + qCeil(below()));
    }
    QTRY_VERIFY2(
        below() <= 0 && inDetailsView(w, fixed),
        qPrintable(
            QStringLiteral("the block's foot is %1 below the scroll bar's top").arg(below())));
}

// What keeps the window from being laid out in One by One at its width, said; nothing once it is:
// the slim list at the window's left, the details panel from past the handle after it to the
// window's right, and the video's place laid out in the panel. A switch of view lays the columns
// out only at the next frame, and the video's place, sized from the panel's width, follows them.
QString notInOneByOne(const Shown &w) {
    QQuickItem *listColumn = w.item("listColumn");
    QQuickItem *details = w.item("details");
    if (!listColumn || !details) {
        return QStringLiteral("no listColumn or details");
    }
    const qreal handle = w.window->property("handleWidth").toReal();
    const auto left = [](QQuickItem *of) { return of->mapToScene(QPointF(0, 0)).x(); };
    QStringList off;
    if (qAbs(left(listColumn)) >= 0.5 ||
        qAbs(left(details) - (left(listColumn) + listColumn->width() + handle)) >= 0.5 ||
        qAbs(left(details) + details->width() - w.window->width()) >= 0.5) {
        off << QStringLiteral("the list is at %1, %2 wide; the details at %3, %4 wide, in a window "
                              "%5 wide")
                   .arg(left(listColumn))
                   .arg(listColumn->width())
                   .arg(left(details))
                   .arg(details->width())
                   .arg(w.window->width());
    }
    if (const QString video = w.videoNotLaidOut(); !video.isEmpty()) {
        off << video;
    }
    return off.join(QStringLiteral("; "));
}

// In One by One, the details panel at its least width: at the window's least width the panel is
// the window less the slim list and a handle, wider than its least, so the slim list's edge is
// dragged right by the difference, once the columns are laid out at the window's width.
void detailsToTheirLeast(Shown &w) {
    QQuickItem *listColumn = w.item("listColumn");
    QQuickItem *details = w.item("details");
    QVERIFY2(listColumn && details, "no listColumn or details");
    QTRY_VERIFY2(notInOneByOne(w).isEmpty(), qPrintable(notInOneByOne(w)));
    const int least = w.window->property("detailsLeast").toInt();
    w.drag(listColumn, details, qRound(details->width()) - least);
    QTRY_VERIFY2(qAbs(details->width() - least) < 0.5,
                 qPrintable(QStringLiteral("the details are %1 wide, their least %2")
                                .arg(details->width())
                                .arg(least)));
}

// In One by One, the details panel `width` wide: the window made as wide as the slim list, the
// handle after it and `width`, its height kept, as the panel takes all the window's width past
// the two. Fails the test, saying what it got, when the panel does not take the width or the
// video's place is not laid out at it.
void detailsToWidth(Shown &w, int width) {
    QQuickItem *listColumn = w.item("listColumn");
    QQuickItem *details = w.item("details");
    QVERIFY2(listColumn && details, "no listColumn or details");
    const int beside = qRound(listColumn->width() + w.window->property("handleWidth").toReal());
    w.window->resize(beside + width, w.window->height());
    QTRY_VERIFY2(qAbs(details->width() - width) < 0.5 && w.videoNotLaidOut().isEmpty(),
                 qPrintable(QStringLiteral("asked for details %1 wide; they are %2 wide in a "
                                           "window %3 wide, its least %4; %5")
                                .arg(width)
                                .arg(details->width())
                                .arg(w.window->width())
                                .arg(w.window->minimumWidth())
                                .arg(w.videoNotLaidOut())));
}

// What keeps the row under the video from being laid out for its width as the window draws it
// next, said; nothing once it is: the row as wide as the details panel, on one line where it is as
// wide as its one-line need and on two where it is not; the decisions at the row's right inside
// its padding, Undo last and the pair that shows against it, each button whole, and inside the
// row's top and bottom paddings; and while the row shows the video's control bar, the bar inside
// them too: on one line the bar level with the decisions, both tops on whole pixels, the bar
// ending where the row's room less the gap and the decisions at their widest ends and its last
// group the row's gap or more before them, and on two lines the bar across the row with the
// decisions the line gap or more under its foot. A resize, a switch of view or a Pop Out gives the
// row its width only as the panel's column is laid out, before the window's next frame, and the
// row picks its lines from that width.
QString rowNotLaidOut(const Shown &w) {
    QQuickItem *details = w.item("details");
    QQuickItem *decisions = w.item("decisions");
    QQuickItem *bar = w.item("rowBar");
    QQuickItem *row = decisions ? Shown::item(decisions, "decisionRow") : nullptr;
    QQuickItem *undo = row ? Shown::item(row, "undoButton") : nullptr;
    if (!details || !bar || !undo) {
        return QStringLiteral("no details, decisions, rowBar, decisionRow or undoButton");
    }
    if (!decisions->property("oneLineWidth").isValid()) {
        return QStringLiteral("the row has no oneLineWidth");
    }
    layOut(decisions);
    const auto of = [decisions](const char *name) { return decisions->property(name).toReal(); };
    const auto left = [decisions](QQuickItem *item) {
        return item->mapToItem(decisions, QPointF()).x();
    };
    const auto right = [&left](QQuickItem *item) { return left(item) + item->width(); };
    const auto top = [decisions](QQuickItem *item) {
        return item->mapToItem(decisions, QPointF()).y();
    };
    const bool oneLine = decisions->property("oneLine").toBool();
    QStringList off;
    if (qAbs(decisions->width() - details->width()) >= 0.5) {
        off << QStringLiteral("the row is %1 wide in a panel %2 wide")
                   .arg(decisions->width())
                   .arg(details->width());
    }
    if (oneLine != (decisions->width() >= of("oneLineWidth"))) {
        off << QStringLiteral("the row is on %1, %2 wide, where one line takes %3")
                   .arg(oneLine ? "one line" : "two lines")
                   .arg(decisions->width())
                   .arg(of("oneLineWidth"));
    }
    const qreal end = decisions->width() - of("rightPadding");
    if (qAbs(right(row) - end) >= 0.5 || qAbs(right(undo) - end) >= 0.5) {
        off << QStringLiteral("the decisions end at %1 and Undo at %2, the row's room at %3")
                   .arg(right(row))
                   .arg(right(undo))
                   .arg(end);
    }
    QQuickItem *last = nullptr;
    for (const char *name : {"rejectButton", "acceptButton", "cancelButton", "saveButton"}) {
        QQuickItem *button = Shown::item(row, name);
        if (!button) {
            return QStringLiteral("no %1").arg(QLatin1String(name));
        }
        if (button->isVisible()) {
            last = button;
        }
    }
    const qreal beforeUndo = left(undo) - row->property("spacing").toReal();
    if (!last) {
        off << QStringLiteral("the row shows neither pair");
    } else if (qAbs(right(last) - beforeUndo) >= 0.5) {
        off << QStringLiteral("%1 ends at %2, where Undo's left less the spacing is %3")
                   .arg(last->objectName())
                   .arg(right(last))
                   .arg(beforeUndo);
    }
    const QList<QQuickItem *> buttons = row->childItems();
    for (QQuickItem *button : buttons) {
        if (button->isVisible() && button->width() < button->implicitWidth() - 0.5) {
            off << QStringLiteral("%1 is %2 wide, its own width %3")
                       .arg(button->objectName())
                       .arg(button->width())
                       .arg(button->implicitWidth());
        }
    }
    const qreal roomTop = of("topPadding");
    const qreal roomFoot = decisions->height() - of("bottomPadding");
    const auto inside = [&off, &top, roomTop, roomFoot](QQuickItem *part) {
        if (top(part) < roomTop - 0.5 || top(part) + part->height() > roomFoot + 0.5) {
            off << QStringLiteral("%1 is from %2 to %3 down the row, whose room is from %4 to %5")
                       .arg(part->objectName())
                       .arg(top(part))
                       .arg(top(part) + part->height())
                       .arg(roomTop)
                       .arg(roomFoot);
        }
    };
    inside(row);
    if (!bar->isVisible()) {
        return off.join(QStringLiteral("; "));
    }
    inside(bar);
    if (oneLine) {
        // On whole pixels: a part centred on a half pixel draws its text and its borders across
        // two rows of pixels.
        for (QQuickItem *part : {bar, row}) {
            if (qAbs(top(part) - std::round(top(part))) > 0.01) {
                off << QStringLiteral("on one line %1's top is at %2, between two pixels")
                           .arg(part->objectName())
                           .arg(top(part));
            }
        }
        const qreal barEnd = end - of("groupWidth") - of("gap");
        if (qAbs(right(bar) - barEnd) >= 0.5) {
            off << QStringLiteral("on one line the bar ends at %1, where the row's room less the "
                                  "gap and the decisions at their widest ends at %2")
                       .arg(right(bar))
                       .arg(barEnd);
        }
        const qreal barMiddle = top(bar) + bar->height() / 2;
        const qreal rowMiddle = top(row) + row->height() / 2;
        if (qAbs(barMiddle - rowMiddle) > 0.5) {
            off << QStringLiteral("on one line the bar's middle is at %1, the decisions' at %2")
                       .arg(barMiddle)
                       .arg(rowMiddle);
        }
        QQuickItem *flow = bar->property("contentItem").value<QQuickItem *>();
        const QList<QQuickItem *> groups = flow ? flow->childItems() : QList<QQuickItem *>();
        if (groups.isEmpty()) {
            off << QStringLiteral("the bar has no groups");
            return off.join(QStringLiteral("; "));
        }
        const qreal between = left(row) - right(groups.last());
        if (between < of("gap") - 0.5) {
            off << QStringLiteral("on one line the bar's last group ends %1 before the decisions, "
                                  "the gap %2")
                       .arg(between)
                       .arg(of("gap"));
        }
    } else {
        if (qAbs(left(bar) - of("leftPadding")) >= 0.5 || qAbs(right(bar) - end) >= 0.5) {
            off << QStringLiteral("on two lines the bar is from %1 to %2 in a row from %3 to %4")
                       .arg(left(bar))
                       .arg(right(bar))
                       .arg(of("leftPadding"))
                       .arg(end);
        }
        const qreal under = top(row) - (top(bar) + bar->height());
        if (under < of("lineGap") - 0.5) {
            off << QStringLiteral("on two lines the decisions start %1 under the bar's foot, the "
                                  "line gap %2")
                       .arg(under)
                       .arg(of("lineGap"));
        }
    }
    return off.join(QStringLiteral("; "));
}

// What keeps the window, asked for its least size, from showing the row under the video wholly
// inside the details panel and, in the details' view under it scrolled to its top, the finding as
// it is laid out down to the foot of the first line of what is in the subtitles now: the kind's
// row, then that block's label and the line's first line, at the line's own size, which the
// unseen layout of the line under it tells; said, nothing once it does. Asked each time, as the
// least moves while a size of text settles.
QString offAtTheLeast(Shown &w) {
    QQuickItem *panel = w.item("details");
    QQuickItem *decisions = w.item("decisions");
    QQuickItem *now = w.item("nowBlock");
    QQuickItem *nowLine = now ? Shown::item(now, "lineLayout") : nullptr;
    if (!panel || !decisions || !nowLine) {
        return QStringLiteral("no details, decisions or nowBlock's lineLayout");
    }
    QQuickItem *view = detailsView(w);
    if (!view) {
        return QStringLiteral("no detailsScroll");
    }
    w.window->resize(w.window->minimumWidth(), w.window->minimumHeight());
    view->setProperty("contentY", 0);
    QStringList off;
    if (w.window->height() != w.window->minimumHeight()) {
        off << QStringLiteral("the window is %1 tall, its least %2")
                   .arg(w.window->height())
                   .arg(w.window->minimumHeight());
    }
    if (const QString video = w.videoNotLaidOut(); !video.isEmpty()) {
        off << video;
    }
    const qreal foot = decisions->mapToItem(panel, QPointF(0, decisions->height())).y();
    if (foot > panel->height() + 0.5) {
        off << QStringLiteral("the row's foot is at %1 in a panel %2 tall, the window %3 tall")
                   .arg(foot)
                   .arg(panel->height())
                   .arg(w.window->height());
    }
    QRectF first;
    QMetaObject::invokeMethod(nowLine, "positionToRectangle", Q_RETURN_ARG(QRectF, first),
                              Q_ARG(int, 0));
    const qreal lineFoot = nowLine->mapToItem(view, QPointF(0, first.bottom())).y();
    if (first.isEmpty() || lineFoot > view->height() + 0.5) {
        off << QStringLiteral("the subtitle's first line ends at %1 in a view %2 tall")
                   .arg(lineFoot)
                   .arg(view->height());
    }
    return off.join(QStringLiteral("; "));
}

// The outline of the findings list's highlight, which marks the selected row.
QColor selectionOutline(const Shown &w) {
    auto *selection = w.find("findings")->property("highlightItem").value<QQuickItem *>();
    auto *border = selection ? selection->property("border").value<QObject *>() : nullptr;
    return border ? border->property("color").value<QColor>() : QColor();
}

// Counts the key events that reach the object it watches. Installed before another filter, it
// hears only what that filter lets through, as Qt asks the filter installed last first.
struct HeardKeys : QObject {
    int heard = 0;

    bool eventFilter(QObject *, QEvent *event) override {
        if (event->type() == QEvent::ShortcutOverride || event->type() == QEvent::KeyPress) {
            ++heard;
        }
        return false;
    }
};

// Whether the video's window had its native window when a window first held it, read at the first
// change of its parent to a window, wherever Qt makes that change; and how often its native window
// has been destroyed since, told by the event Qt sends the window just before it destroys it.
// Installed on the application, it hears every object's events.
struct FirstHold : QObject {
    std::optional<bool> madeAtHold;
    int destroyedSince = 0;

    bool eventFilter(QObject *watched, QEvent *event) override {
        if (!madeAtHold && event->type() == QEvent::ParentWindowChange &&
            watched->objectName() == QLatin1String("videoWindow")) {
            const auto *window = qobject_cast<QWindow *>(watched);
            if (window && window->parent()) {
                madeAtHold = window->handle() != nullptr;
            }
        } else if (madeAtHold && event->type() == QEvent::PlatformSurface &&
                   static_cast<QPlatformSurfaceEvent *>(event)->surfaceEventType() ==
                       QPlatformSurfaceEvent::SurfaceAboutToBeDestroyed &&
                   watched->objectName() == QLatin1String("videoWindow")) {
            ++destroyedSince;
        }
        return false;
    }
};

// The style `row` is drawn in, told by a part only that style draws: Compact's glyph, or Rich's
// tile.
QString drawnStyle(QQuickItem *row) {
    if (Shown::item(row, "rowGlyph")) {
        return QStringLiteral("compact");
    }
    QQuickItem *tile = Shown::item(row, "rowTile");
    return tile && tile->isVisible() ? QStringLiteral("rich") : QStringLiteral("twoLines");
}

// The style of each row the list draws now.
QStringList drawnStyles(const Shown &w) {
    auto *content = w.find("findings")->property("contentItem").value<QQuickItem *>();
    QStringList styles;
    const QList<QQuickItem *> rows = content->childItems();
    for (QQuickItem *row : rows) {
        if (row->property("index").isValid() && row->isVisible()) {
            styles << drawnStyle(row);
        }
    }
    return styles;
}

// The names a screen reader is told of under `in`, in the order of its tree.
QStringList accessibleNames(QAccessibleInterface *in) {
    QStringList names;
    for (int i = 0; in && i < in->childCount(); ++i) {
        QAccessibleInterface *child = in->child(i);
        if (child) {
            names << child->text(QAccessible::Name) << accessibleNames(child);
        }
    }
    return names;
}

// The objects a screen reader is told of under `in`: what tells two parts of one name apart.
QList<QObject *> accessibleObjects(QAccessibleInterface *in) {
    QList<QObject *> objects;
    for (int i = 0; in && i < in->childCount(); ++i) {
        QAccessibleInterface *child = in->child(i);
        if (child) {
            objects << child->object() << accessibleObjects(child);
        }
    }
    return objects;
}

// The View menu's Rows items checked now, by name.
QStringList checkedRowStyles(const Shown &w) {
    QStringList checked;
    for (const char *name : {"rowsCompact", "rowsTwoLines", "rowsRich"}) {
        QObject *action = w.find(name);
        if (!action) {
            checked << QStringLiteral("(no %1)").arg(QLatin1String(name));
        } else if (action->property("checked").toBool()) {
            checked << QString::fromLatin1(name);
        }
    }
    return checked;
}

// What `menu` holds, in order: each item's words, and "-" for a separator.
QStringList menuWords(QObject *menu) {
    QStringList words;
    const int count = menu->property("count").toInt();
    for (int i = 0; i < count; ++i) {
        QQuickItem *each = nullptr;
        QMetaObject::invokeMethod(menu, "itemAt", Q_RETURN_ARG(QQuickItem *, each), Q_ARG(int, i));
        if (!each) {
            words << QStringLiteral("(no item %1)").arg(i);
        } else if (each->inherits("QQuickMenuSeparator")) {
            words << QStringLiteral("-");
        } else {
            words << each->property("text").toString();
        }
    }
    return words;
}

// The radio WholeMenu draws in `item`'s check box's place, where the item is one choice of
// several, or null: drawn in the item, though not its child.
QQuickItem *radioOf(QQuickItem *item) {
    const QList<QQuickItem *> drawn = item->childItems();
    for (QQuickItem *each : drawn) {
        if (each->objectName() == QLatin1String("radioIndicator")) {
            return each;
        }
    }
    return nullptr;
}

// What keeps a person from reading `item` of a menu whole, said of each of its words: a text cut
// short, one running past the item's left or right edge, two running into each other, a text over
// the item's check box or the radio in its place, and a shortcut of its action's that it does not
// show, as Fusion hides one it has no room for, where the platform shows shortcuts in menus. Empty
// for an item drawn whole.
QStringList notWhole(QQuickItem *item) {
    QList<QQuickItem *> texts;
    const std::function<void(QQuickItem *)> collect = [&texts, &collect](QQuickItem *in) {
        const QList<QQuickItem *> children = in->childItems();
        for (QQuickItem *child : children) {
            if (child->isVisible() && child->inherits("QQuickText") &&
                !child->property("text").toString().isEmpty()) {
                texts << child;
            }
            collect(child);
        }
    };
    collect(item);
    // Where `part` draws across the item: for a text, its words, which run out of its box where the
    // box is narrower than they are, to the box's left for words aligned to its right.
    const auto across = [item](QQuickItem *part) {
        return part->mapRectToItem(item, part->boundingRect());
    };
    const auto meet = [](const QRectF &one, const QRectF &other) {
        return one.left() < other.right() - 0.5 && other.left() < one.right() - 0.5;
    };
    QStringList wrong;
    auto *box = item->property("indicator").value<QQuickItem *>();
    if (QQuickItem *radio = radioOf(item); radio && radio->isVisible()) {
        box = radio;
    }
    for (qsizetype i = 0; i < texts.size(); ++i) {
        const QString words = texts[i]->property("text").toString();
        const QRectF drawn = across(texts[i]);
        if (texts[i]->property("truncated").toBool()) {
            wrong << QStringLiteral("\"%1\" is cut short").arg(words);
        }
        if (drawn.left() < -0.5 || drawn.right() > item->width() + 0.5) {
            wrong << QStringLiteral("\"%1\" runs past the item's edge").arg(words);
        }
        for (qsizetype j = i + 1; j < texts.size(); ++j) {
            if (meet(drawn, across(texts[j]))) {
                wrong << QStringLiteral("\"%1\" runs into \"%2\"")
                             .arg(words, texts[j]->property("text").toString());
            }
        }
        if (box && box->isVisible() && meet(drawn, across(box))) {
            wrong << QStringLiteral("\"%1\" runs over the check box").arg(words);
        }
    }
    auto *action = item->property("action").value<QObject *>();
    const QString keys = action ? action->property("shortcut").toString() : QString();
    if (!keys.isEmpty() && QGuiApplication::styleHints()->showShortcutsInContextMenus()) {
        const QString shown = QKeySequence(keys).toString(QKeySequence::NativeText);
        if (std::none_of(texts.begin(), texts.end(), [&shown](QQuickItem *text) {
                return text->property("text").toString() == shown;
            })) {
            wrong << QStringLiteral("its shortcut \"%1\" is not shown").arg(shown);
        }
    }
    return wrong;
}

// What keeps a person from reading each item of `menu` but its separators whole, each said with
// the menu and the item.
QStringList itemsNotWhole(QObject *menu) {
    const QString title = menu->property("title").toString();
    const QString name = title.isEmpty() ? menu->objectName() : title;
    QStringList wrong;
    const int count = menu->property("count").toInt();
    for (int i = 0; i < count; ++i) {
        QQuickItem *each = nullptr;
        QMetaObject::invokeMethod(menu, "itemAt", Q_RETURN_ARG(QQuickItem *, each), Q_ARG(int, i));
        if (!each) {
            wrong << QStringLiteral("%1: no item %2").arg(name).arg(i);
        } else if (!each->inherits("QQuickMenuSeparator")) {
            const QString words = each->property("text").toString();
            const QStringList found = notWhole(each);
            for (const QString &what : found) {
                wrong << QStringLiteral("%1 ▸ %2: %3").arg(name, words, what);
            }
        }
    }
    return wrong;
}

// What is wrong with how the items of `menu` mark their check, each said with its action's name: an
// item whose action is among `choices` that is not autoExclusive, which a style that draws a radio
// of its own reads, with no check box to place a radio in, with no radio, with the style's check
// box beside its radio, with its radio outside the box's place or narrower or wider than the box's
// narrower side, or with the radio's dot on while the action is not checked or off while it is; any
// other item that is autoExclusive or has a radio, or a checkable one with no check box, which
// Fusion, which the tests draw in, draws on every checkable item. Adds the name of each action it
// looks at to `met`.
QStringList checksWrong(QObject *menu, const QStringList &choices, QStringList &met) {
    QStringList wrong;
    const int count = menu->property("count").toInt();
    for (int i = 0; i < count; ++i) {
        QQuickItem *each = nullptr;
        QMetaObject::invokeMethod(menu, "itemAt", Q_RETURN_ARG(QQuickItem *, each), Q_ARG(int, i));
        auto *action = each ? each->property("action").value<QObject *>() : nullptr;
        // A separator, or the item that opens a submenu.
        if (!action) {
            continue;
        }
        const QString name = action->objectName();
        if (!met.contains(name)) {
            met << name;
        }
        QQuickItem *radio = radioOf(each);
        auto *box = each->property("indicator").value<QQuickItem *>();
        const bool drawsRadio = radio && radio->isVisible();
        const bool drawsBox = box && box->isVisible();
        const bool exclusive = each->property("autoExclusive").toBool();
        if (!choices.contains(name)) {
            if (exclusive) {
                wrong << QStringLiteral("%1: autoExclusive").arg(name);
            }
            if (drawsRadio) {
                wrong << QStringLiteral("%1: a radio").arg(name);
            }
            if (action->property("checkable").toBool() && !drawsBox) {
                wrong << QStringLiteral("%1: no check box").arg(name);
            }
            continue;
        }
        if (!exclusive) {
            wrong << QStringLiteral("%1: not autoExclusive").arg(name);
        }
        if (!box) {
            wrong << QStringLiteral("%1: no check box to place its radio in").arg(name);
            continue;
        }
        if (!drawsRadio) {
            wrong << QStringLiteral("%1: no radio").arg(name);
            continue;
        }
        if (drawsBox) {
            wrong << QStringLiteral("%1: the check box beside its radio").arg(name);
        }
        const QRectF place = box->mapRectToItem(each, box->boundingRect());
        const QRectF drawn = radio->mapRectToItem(each, radio->boundingRect());
        if (!place.adjusted(-0.5, -0.5, 0.5, 0.5).contains(drawn) ||
            qAbs(drawn.width() - qMin(place.width(), place.height())) > 0.5) {
            wrong << QStringLiteral("%1: its radio is not in the check box's place").arg(name);
        }
        auto *dot = radio->findChild<QQuickItem *>(QStringLiteral("radioDot"));
        const bool checked = action->property("checked").toBool();
        if (!dot || dot->isVisible() != checked) {
            wrong << QStringLiteral("%1: checked %2, its radio's dot %3")
                         .arg(name, checked ? "yes" : "no", dot && dot->isVisible() ? "on" : "off");
        }
    }
    return wrong;
}

// The popup windows open, none once every one is closed. Qt hands each press to the popup window
// open last, and Qt Quick's popup window takes a press on the menu bar as one outside it: it
// closes and keeps the press from the bar, whose menu then never opens.
QString popupWindowsOpen() {
    QStringList open;
    const QWindowList windows = QGuiApplication::allWindows();
    for (QWindow *each : windows) {
        if (each->type() == Qt::Popup && each->isVisible()) {
            open << QString::fromLatin1(each->metaObject()->className());
        }
    }
    return open.join(QStringLiteral(", "));
}

// Each popup window that shows while others of the application's still do, by title, for as long
// as it is installed on the application: on Wayland a popup window that shows over another is
// placed under that one, and goes when that one does.
class PopupsShownOverOthers : public QObject {
public:
    QStringList met;

protected:
    bool eventFilter(QObject *watched, QEvent *event) override {
        auto *shown = qobject_cast<QWindow *>(watched);
        if (event->type() == QEvent::Show && shown && shown->type() == Qt::Popup) {
            const QWindowList windows = QGuiApplication::allWindows();
            for (QWindow *each : windows) {
                if (each != shown && each->type() == Qt::Popup && each->isVisible()) {
                    met << shown->title() + QStringLiteral(" over ") + each->title();
                }
            }
        }
        return false;
    }
};

// The rect Qt hands Wayland to place a menu it draws in a popup window of its own, below the rect's
// bottom-left corner, whatever the menu's place in its parent: the parent item's rect in the
// window, moved right by the menu's overlap and narrowed by twice it, to no less than a quarter of
// its width. It follows Qt 6.12's QQuickPopupWindow::parentControlGeometry, which is private and
// can change in any release, so a newer Qt needs it checked against that function again.
QRect waylandAnchor(QObject *menu) {
    auto *parent = menu->property("parent").value<QQuickItem *>();
    const qreal overlap = menu->property("overlap").toReal();
    const QRectF bounds = parent->boundingRect();
    const QPointF at = parent->mapToScene(bounds.topLeft());
    return {qFloor(at.x() + overlap), qFloor(at.y()),
            qCeil(qMax(qAbs(bounds.width() - overlap * 2), bounds.width() / 4)),
            qCeil(bounds.height())};
}

// The windows shown, the one with the keys and the bar's entries it takes as current: what a menu
// that did not open met.
QString menusMet(const Shown &w) {
    QStringList shown;
    const QWindowList windows = QGuiApplication::allWindows();
    for (QWindow *each : windows) {
        if (each->isVisible()) {
            shown << QStringLiteral("%1 (type %2)")
                         .arg(QString::fromLatin1(each->metaObject()->className()))
                         .arg(int(each->type()), 0, 16);
        }
    }
    QStringList current;
    QObject *bar = w.window->property("menuBar").value<QObject *>();
    const int barCount = bar ? bar->property("count").toInt() : 0;
    for (int i = 0; i < barCount; ++i) {
        QQuickItem *entry = w.barEntry(i);
        if (entry && entry->property("highlighted").toBool()) {
            current << entry->property("text").toString();
        }
    }
    QWindow *keys = QGuiApplication::focusWindow();
    return QStringLiteral("windows shown: %1; the keys: %2; the bar's current entry: %3")
        .arg(shown.join(QStringLiteral(", ")),
             keys ? QString::fromLatin1(keys->metaObject()->className()) : QStringLiteral("none"),
             current.join(QStringLiteral(", ")));
}

// The item of `menu` that triggers `action`; none while it has none.
QQuickItem *actionItem(QObject *menu, QObject *action) {
    const int count = menu->property("count").toInt();
    for (int i = 0; i < count; ++i) {
        QQuickItem *each = nullptr;
        QMetaObject::invokeMethod(menu, "itemAt", Q_RETURN_ARG(QQuickItem *, each), Q_ARG(int, i));
        if (each && each->property("action").value<QObject *>() == action) {
            return each;
        }
    }
    return nullptr;
}

// The item of `menu` that opens its menu `sub`; none while it has none.
QQuickItem *subMenuItem(QObject *menu, QObject *sub) {
    const int count = menu->property("count").toInt();
    for (int i = 0; i < count; ++i) {
        QQuickItem *each = nullptr;
        QMetaObject::invokeMethod(menu, "itemAt", Q_RETURN_ARG(QQuickItem *, each), Q_ARG(int, i));
        if (each && each->property("subMenu").value<QObject *>() == sub) {
            return each;
        }
    }
    return nullptr;
}

// The action a click on the list's row at `row` sends: its Select.
QString selecting(Shown &w, int row) {
    const subcheck_ffi::EntryView *entry = w.bridge.findings()->at(row);
    return entry ? told(subcheck_ffi::Action(subcheck_ffi::Action::kSelect{entry->key}))
                 : QStringLiteral("(no row %1)").arg(row);
}

// The action a click on the list's row triangle at `row` sends: its ToggleEntry.
QString toggling(Shown &w, int row) {
    const subcheck_ffi::EntryView *entry = w.bridge.findings()->at(row);
    return entry ? told(subcheck_ffi::Action(subcheck_ffi::Action::kToggleEntry{entry->key}))
                 : QStringLiteral("(no row %1)").arg(row);
}

// Runs the events until review has gone quiet, with no event of its for a while: by then it has
// answered the actions sent, and the window has heard each answer.
void untilReviewQuiet(Shown &w) {
    QSignalSpy arrived(&w.bridge, &SessionBridge::eventArrived);
    for (qsizetype before = -1; before != arrived.count();) {
        before = arrived.count();
        QTest::qWait(300);
    }
}

// What the control bar's clock shows while mpv has no time to say: dashes shaped like a time.
const QString clockDashes = QStringLiteral("‒:‒‒:‒‒.‒‒‒");

// What keeps the window from having sent `actions` since `from`, in order, and nothing more a
// moment later, said; nothing once it has. The Wake after a move goes once the selection has
// rested, after review's answer to the move.
QString notSentAlone(const Shown &w, qsizetype from, const QStringList &actions) {
    static_cast<void>(QTest::qWaitFor([&w, from, &actions] { return w.since(from) == actions; }));
    QTest::qWait(300);
    const QStringList sent = w.since(from);
    return sent == actions
               ? QString()
               : QStringLiteral("sent %1, not %2")
                     .arg(sent.join(QStringLiteral(" | ")), actions.join(QStringLiteral(" | ")));
}

// `sent` but for its Wakes. Besides the Wake that opens, one review takes as nothing can go out
// when review is slow between two inputs: one for a time that a later input has since put off.
QStringList withoutWakes(QStringList sent) {
    sent.removeAll(QStringLiteral("Wake"));
    return sent;
}

// Each moment review hands the window's player an Open of, in order, kept in `opens` from the
// window's events, from now on.
void recordOpens(Shown &w, std::vector<subcheck_ffi::Moment> &opens) {
    QObject::connect(
        &w.bridge, &SessionBridge::eventArrived, &w.bridge,
        [&opens](const subcheck_ffi::Event &event) {
            const auto *player = std::get_if<subcheck_ffi::Event::kPlayer>(&event.get_variant());
            const auto *open =
                player ? std::get_if<subcheck_ffi::PlayerCommand::kOpen>(&player->v1.get_variant())
                       : nullptr;
            if (open) {
                opens.push_back(open->moment);
            }
        });
}

// What keeps the last Open handed to the player, once review has gone quiet, from being the moment
// O opens on the finding selected, said; nothing once it is. O's own Open is waited for, and
// compared.
QString notOnTheSelected(Shown &w, const std::vector<subcheck_ffi::Moment> &opens) {
    untilReviewQuiet(w);
    if (opens.empty()) {
        return QStringLiteral("no Open was handed over");
    }
    const subcheck_ffi::Moment shown = opens.back();
    const std::size_t before = opens.size();
    QTest::keyClick(w.window, Qt::Key_O);
    if (!QTest::qWaitFor([&opens, before] { return opens.size() > before; })) {
        return QStringLiteral("O opened nothing");
    }
    const subcheck_ffi::Moment &own = opens.back();
    if (shown.file == own.file && shown.start_us == own.start_us) {
        return QString();
    }
    return QStringLiteral("the video is at %1 µs of %2; O opens %3 µs of %4")
        .arg(shown.start_us)
        .arg(QString::fromStdString(shown.file))
        .arg(own.start_us)
        .arg(QString::fromStdString(own.file));
}

// The item called `name` of the right-click menu, open or not.
QQuickItem *rowMenuItem(const Shown &w, const char *name) {
    return qobject_cast<QQuickItem *>(w.find(name));
}

// A timing row made up in the selected row's place, drawn as review's next change would: its fix
// is accepted or rejected, never reworded. False if the list would not take it.
bool timingRowAtTheSelection(Shown &w) {
    subcheck_ffi::EntryView timing =
        rowOfTwelve(subcheck_ffi::EntryKey(subcheck_ffi::EntryKey::kRow{{500}}));
    timing.check = subcheck_ffi::Check::kTiming;
    timing.editable = false;
    if (!w.bridge.findings()->apply(
            subcheck_ffi::Splice{static_cast<uint64_t>(w.bridge.selected()), 1, {timing}})) {
        return false;
    }
    emit w.bridge.summaryChanged();
    return true;
}

// The window on that view at its least size, E01 clicked: its file selected and its first
// finding, so that what its check said shows below the finding, out of view. Review answers a
// click on the episode with no findings after this with a change, as it selects another file.
void clickE01AtTheLeastSize(Shown &w) {
    QVERIFY(w.start());
    QTRY_COMPARE(w.rows(), 2);
    w.window->resize(w.window->minimumSize());
    QTRY_COMPARE(w.window->height(), 480);
    QTRY_VERIFY(w.item("episode0") && w.item("episode1"));
    QCOMPARE(w.bridge.episodes()
                 ->data(w.bridge.episodes()->index(0, 0), EpisodesModel::PathRole)
                 .toString(),
             noFindingsFile());
    w.click(w.item("episode1"));
    QCOMPARE(w.bridge.sent,
             (QStringList{"SetFollowing on",
                          "SelectFile " + QString::fromStdString(media()) + "/typos - E01.mkv",
                          "ShowFileFindings"}));
    QTRY_COMPARE(w.bridge.episodeName(), "E01");
    QQuickItem *heading = w.item("episodeLogHeading");
    QTRY_VERIFY(heading->isVisible());
    QTRY_VERIFY(topInDetails(w, heading) >= detailsView(w)->height());
}

// An item inside `dialogName` (a Popup.Window dialog whose contentItem and footer parent inside
// the popup window rather than Main.qml's scene).
QQuickItem *popupDialogItem(const Shown &w, const char *dialogName, const char *name) {
    QObject *dialog = w.find(dialogName);
    if (!dialog) {
        return nullptr;
    }
    for (const char *slot : {"contentItem", "footer"}) {
        if (auto *part = dialog->property(slot).value<QQuickItem *>()) {
            if (part->objectName() == QLatin1String(name)) {
                return part;
            }
            if (QQuickItem *found = Shown::item(part, name)) {
                return found;
            }
        }
    }
    return qobject_cast<QQuickItem *>(dialog->findChild<QObject *>(name));
}

// An item inside `questionDialog`, whether in its contentItem or its footer (which Popup.Window
// parents inside the popup's window rather than Main.qml's scene).
QQuickItem *dialogItem(const Shown &w, const char *name) {
    if (QQuickItem *direct = qobject_cast<QQuickItem *>(w.find(name))) {
        return direct;
    }
    return popupDialogItem(w, "questionDialog", name);
}

QQuickItem *openReviewDelegate(const Shown &w, int row) {
    QQuickItem *list = popupDialogItem(w, "openReviewDialog", "openReviewList");
    if (!list) {
        return nullptr;
    }
    auto *content = list->property("contentItem").value<QQuickItem *>();
    if (!content) {
        return nullptr;
    }
    const QList<QQuickItem *> items = content->childItems();
    for (QQuickItem *each : items) {
        const QVariant index = each->property("index");
        if (index.isValid() && index.toInt() == row) {
            return each;
        }
    }
    return nullptr;
}

void verifyPopupDialogFits(const Shown &w, const char *dialogName,
                           const QList<const char *> &buttonNames) {
    QObject *dialog = w.find(dialogName);
    QVERIFY2(dialog, dialogName);
    const auto mismatch = [&]() -> QString {
        const qreal dialogWidth = dialog->property("width").toReal();
        const qreal dialogHeight = dialog->property("height").toReal();
        if (dialogWidth > w.window->width() + 0.5) {
            return QStringLiteral("%1 width=%2 windowWidth=%3")
                .arg(dialogName)
                .arg(dialogWidth)
                .arg(w.window->width());
        }
        if (dialogHeight > w.window->height() + 0.5) {
            return QStringLiteral("%1 height=%2 windowHeight=%3")
                .arg(dialogName)
                .arg(dialogHeight)
                .arg(w.window->height());
        }
        QQuickItem *footer = dialog->property("footer").value<QQuickItem *>();
        if (!footer) {
            return QStringLiteral("%1 missing footer").arg(dialogName);
        }
        qreal prevRight = -0.5;
        for (const char *name : buttonNames) {
            QQuickItem *btn = popupDialogItem(w, dialogName, name);
            if (!btn || !btn->isVisible()) {
                return QStringLiteral("%1 missing or hidden").arg(name);
            }
            if (btn->implicitWidth() > btn->width() + 0.5) {
                return QStringLiteral("%1 squeezed: implicitWidth=%2 width=%3 (dialogWidth=%4)")
                    .arg(name)
                    .arg(btn->implicitWidth())
                    .arg(btn->width())
                    .arg(dialogWidth);
            }
            const QPointF pos = btn->mapToItem(footer, QPointF(0, 0));
            if (pos.x() < prevRight) {
                return QStringLiteral("%1 overlaps left at x=%2 (prevRight=%3)")
                    .arg(name)
                    .arg(pos.x())
                    .arg(prevRight);
            }
            if (pos.x() + btn->width() > footer->width() + 0.5) {
                return QStringLiteral("%1 clipped at right=%2 (footerWidth=%3)")
                    .arg(name)
                    .arg(pos.x() + btn->width())
                    .arg(footer->width());
            }
            prevRight = pos.x() + btn->width() - 0.5;
        }
        return {};
    };
    QTRY_VERIFY2(mismatch().isEmpty(), qPrintable(mismatch()));
}

// Temporarily redirects store, state and config env vars to an isolated test directory and restores
// them in reverse order when torn down.
class EnvOverride {
public:
    EnvOverride(const QString &db, const QString &state, const QString &config) {
        saveAndSet("SUBCHECK_DB", db.toUtf8());
        saveAndSet("XDG_STATE_HOME", state.toUtf8());
        saveAndSet("SUBCHECK_CONFIG", config.toUtf8());
    }
    ~EnvOverride() {
        for (qsizetype i = saved.size(); i > 0; --i) {
            const Saved &entry = saved[i - 1];
            if (entry.had) {
                qputenv(entry.name, entry.value);
            } else {
                qunsetenv(entry.name);
            }
        }
    }
    EnvOverride(const EnvOverride &) = delete;
    EnvOverride &operator=(const EnvOverride &) = delete;

private:
    struct Saved {
        const char *name;
        bool had;
        QByteArray value;
    };
    std::vector<Saved> saved;

    void saveAndSet(const char *name, const QByteArray &next) {
        saved.push_back(Saved{name, qEnvironmentVariableIsSet(name), qgetenv(name)});
        qputenv(name, next);
    }
};

// An isolated temporary store + media directory seeded via the real `subcheck scan` binary and a
// gateable/overridable offline LLM wrapper so media/DB mutations never touch the shared seeded
// fixtures.
struct IsolatedStore {
    QTemporaryDir root;

    bool init() {
        if (!root.isValid()) {
            return false;
        }
        QDir base(root.path());
        if (!base.mkpath("media") || !base.mkpath("state")) {
            return false;
        }
        const QString realFake = QDir(QStringLiteral(QT_TESTCASE_SOURCEDIR "/../../core/tests"))
                                     .absoluteFilePath("fake-llm.sh");
        QFile script(llmScript());
        if (!script.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
            return false;
        }
        const QByteArray body =
            QByteArrayLiteral("#!/usr/bin/env bash\n"
                              "set -euo pipefail\n"
                              "prompt=$(cat)\n"
                              "dir=$(dirname \"$0\")\n"
                              "n=0\n"
                              "while [ -f \"$dir/gate\" ] && [ \"$n\" -lt 500 ]; do\n"
                              "  sleep 0.02\n"
                              "  n=$((n + 1))\n"
                              "done\n"
                              "if [ -f \"$dir/reply.txt\" ]; then\n"
                              "  cat \"$dir/reply.txt\"\n"
                              "  exit 0\n"
                              "fi\n"
                              "printf '%s\\n' \"$prompt\" | '") +
            realFake.toUtf8() + QByteArrayLiteral("'\n");
        if (script.write(body) != body.size()) {
            return false;
        }
        script.close();
        return script.setPermissions(QFileDevice::ReadOwner | QFileDevice::WriteOwner |
                                     QFileDevice::ExeOwner | QFileDevice::ReadGroup |
                                     QFileDevice::ExeGroup | QFileDevice::ReadOther |
                                     QFileDevice::ExeOther);
    }

    std::string mediaDir() const { return (root.path() + "/media").toStdString(); }
    QString mediaPath() const { return root.path() + "/media"; }
    QString dbPath() const { return root.path() + "/subcheck.db"; }
    QString statePath() const { return root.path() + "/state"; }
    QString configPath() const { return root.path() + "/config.toml"; }
    QString llmScript() const { return root.path() + "/llm.sh"; }
    QString gatePath() const { return root.path() + "/gate"; }
    QString replyPath() const { return root.path() + "/reply.txt"; }

    bool copyFixture(const QString &fixtureName, const QString &destName = {}) const {
        const QString src =
            QStringLiteral(QT_TESTCASE_SOURCEDIR "/../../core/tests/fixtures/") + fixtureName;
        const QString dst = mediaPath() + "/" + (destName.isEmpty() ? fixtureName : destName);
        if (QFile::exists(dst) && !QFile::remove(dst)) {
            return false;
        }
        return QFile::copy(src, dst);
    }

    void setGate(bool on) const {
        if (on) {
            QFile f(gatePath());
            if (f.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
                f.write("1");
            }
        } else {
            QFile::remove(gatePath());
        }
    }

    void setReply(const QString &text) const {
        QFile f(replyPath());
        if (f.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
            f.write(text.toUtf8());
        }
    }

    bool scan(const QString &dir = {}, const QString &llm = {}) const {
        QProcess proc;
        QProcessEnvironment env = QProcessEnvironment::systemEnvironment();
        env.insert("SUBCHECK_DB", dbPath());
        env.insert("XDG_STATE_HOME", statePath());
        env.insert("SUBCHECK_CONFIG", configPath());
        proc.setProcessEnvironment(env);
        const QString target = dir.isEmpty() ? mediaPath() : dir;
        QStringList args{"scan", "--no-tui"};
        if (llm.isEmpty()) {
            args << "--llm-cmd" << QStringLiteral("'%1'").arg(llmScript());
        } else {
            args << "--llm" << llm;
        }
        args << target;
        proc.start(QCoreApplication::applicationDirPath() + "/subcheck", args);
        if (!proc.waitForFinished(30000)) {
            return false;
        }
        return proc.exitStatus() == QProcess::NormalExit && proc.exitCode() == 0;
    }

    std::unique_ptr<EnvOverride> isolateEnv() const {
        return std::make_unique<EnvOverride>(dbPath(), statePath(), configPath());
    }
};

// Records review's latest Event::kChanged while `!w.bridge.holding` so Holding-based tests can
// stand in with synthetic job/question/splice events deterministically. Disconnected via `context`
// before `last` or `w` tears down.
struct StandIn {
    Shown &w;
    std::optional<subcheck_ffi::Event::kChanged> last;
    QObject context;

    explicit StandIn(Shown &window) : w(window) {
        QObject::connect(&w.bridge, &SessionBridge::eventArrived, &context,
                         [this](const subcheck_ffi::Event &e) {
                             if (w.bridge.holding) {
                                 return;
                             }
                             if (const auto *answer =
                                     std::get_if<subcheck_ffi::Event::kAnswered>(&e.get_variant());
                                 answer && last) {
                                 last->summary.answered = answer->answered;
                             }
                             if (const auto *change =
                                     std::get_if<subcheck_ffi::Event::kChanged>(&e.get_variant())) {
                                 last = *change;
                             }
                         });
    }
    StandIn(const StandIn &) = delete;
    StandIn &operator=(const StandIn &) = delete;

    void holdQuiet() {
        untilReviewQuiet(w);
        w.bridge.holding = true;
        QVERIFY(last.has_value());
    }

    void emitChanged(const subcheck_ffi::Summary &summary,
                     std::optional<subcheck_ffi::Splice> rows = std::nullopt,
                     std::optional<subcheck_ffi::DetailNow> detail = std::nullopt,
                     std::optional<subcheck_ffi::FilesSplice> files = std::nullopt,
                     std::optional<subcheck_ffi::LogsNow> logs = std::nullopt,
                     std::optional<std::vector<subcheck_ffi::FolderView>> folders = std::nullopt) {
        emit w.bridge.eventArrived(subcheck_ffi::Event(
            subcheck_ffi::Event::kChanged{std::move(rows), summary, std::move(detail),
                                          std::move(files), std::move(logs), std::move(folders)}));
    }
};

// Counts transitions into `Job::kApplyDone` on `w.bridge` (and captures any `Job::kApplyFailed`
// error text immediately) so tests wait for each Apply/Preview run to finish before inspecting
// results. Disconnected via `context` before `count`/`failedError` or `w` tears down.
struct ApplyDoneWatcher {
    int count = 0;
    QString failedError;
    QObject context;

    explicit ApplyDoneWatcher(Shown &w) {
        QObject::connect(
            &w.bridge, &SessionBridge::eventArrived, &context,
            [this, seenDone = false](const subcheck_ffi::Event &e) mutable {
                if (const auto *c = std::get_if<subcheck_ffi::Event::kChanged>(&e.get_variant())) {
                    if (c->summary.job) {
                        if (const auto *failed = std::get_if<subcheck_ffi::Job::kApplyFailed>(
                                &c->summary.job->get_variant())) {
                            failedError = QString::fromStdString(failed->error);
                        }
                    }
                    const bool isDone =
                        c->summary.job && std::holds_alternative<subcheck_ffi::Job::kApplyDone>(
                                              c->summary.job->get_variant());
                    if (isDone && !seenDone) {
                        ++count;
                    }
                    seenDone = isDone;
                }
            });
    }
    ApplyDoneWatcher(const ApplyDoneWatcher &) = delete;
    ApplyDoneWatcher &operator=(const ApplyDoneWatcher &) = delete;
};

} // namespace

class WindowTest : public QObject {
    Q_OBJECT

    // As main.cpp, made after the application and before the first window (key_names.h).
    KeyNames keyNames;

private slots:
    void initTestCase() {
        // A test decides findings in whatever store it opens: without CTest's environment, that
        // would be the user's own.
        QVERIFY2(qEnvironmentVariableIsSet("SUBCHECK_DB") &&
                     qEnvironmentVariableIsSet("SUBCHECK_TEST_MEDIA"),
                 "run through ctest, which seeds a store of the test's own");
        // Its mpv reads mpvqt/mpvqt.conf in Qt's config location, which CTest moves into the build
        // directory, beside this test: on Linux by XDG_CONFIG_HOME, on macOS by the home
        // CoreFoundation takes from CFFIXED_USER_HOME. Should either not take, every test stops
        // here, before any makes an mpv, rather than run on the user's own file. The location and
        // the file are checked apart, so that a failure on a runner no one can step through names
        // the half to fix.
#ifdef Q_OS_MACOS
        const QString config =
            QCoreApplication::applicationDirPath() + "/test-home/Library/Preferences";
#else
        const QString config = QCoreApplication::applicationDirPath() + "/test-config";
#endif
        const QString location = QStandardPaths::writableLocation(QStandardPaths::ConfigLocation);
        QVERIFY2(QDir::cleanPath(location) == QDir::cleanPath(config) ||
                     QFileInfo(location).canonicalFilePath() ==
                         QFileInfo(config).canonicalFilePath(),
                 qPrintable("Qt's config location is " + location + ", not the test's " + config));
        const QString conf = config + "/mpvqt/mpvqt.conf";
        QVERIFY2(
            QFile::exists(conf),
            qPrintable("the test's mpvqt.conf, which CMake writes as it configures, is not at " +
                       conf));
        // A fixed style CTest gives, so that sizes here are alike on every machine: Fusion, or
        // Material for window_test_material's aMenuOfTheBarClosesBeforeTheNextOpens, which needs
        // a style that fades a menu out. And a screen larger than the window's default, which the
        // offscreen platform's is not.
        const QString style = qEnvironmentVariable("QT_QUICK_CONTROLS_STYLE");
        QVERIFY2(style == QLatin1String("Fusion") || style == QLatin1String("Material"),
                 qPrintable("the style is " + style + ", not one CTest gives"));
        QVERIFY2(QGuiApplication::primaryScreen()->availableSize() == QSize(1920, 1080),
                 "run through ctest, which gives this test a large screen");
        // As main.cpp, before the first window.
        QQuickWindow::setGraphicsApi(QSGRendererInterface::OpenGL);
        // Only where the three messages it drops are the platform's.
        if (QGuiApplication::platformName() == QLatin1String("offscreen")) {
            testsOwn = qInstallMessageHandler(quietOffscreen);
            quieted = true;
        }
    }

    void cleanupTestCase() {
        if (quieted) {
            qInstallMessageHandler(testsOwn);
            quieted = false;
        }
    }

    void init() {
        // A warning from the QML at run time, a binding loop say, which qmllint cannot see, fails
        // the test that met it.
        QTest::failOnWarning(QRegularExpression(QStringLiteral("\\.qml:\\d+")));
        // So does Qt's warning that its animation driver is not running, which a window taken down
        // too early leaves for the next test (Shown's teardown): ctest prints nothing of a test
        // that passes, so a warning that was only printed would go unseen.
        QTest::failOnWarning(QRegularExpression(QStringLiteral("^QUnifiedTimer::")));
    }

    void assLineBreakShowsRowsAndConfirmsOnlyOneFinding() {
        if (!qEnvironmentVariableIsSet("SUBCHECK_TEST_ASS_LINE_BREAK")) {
            QSKIP("requires the dedicated ASS line-break seed");
        }
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 1);
        const auto *group = w.bridge.findings()->at(0);
        QCOMPARE(group->total, 2);
        QCOMPARE(QString::fromStdString(group->original), "Grape fruit water");
        QVERIFY(QDir(QString::fromStdString(media())).exists("ass-line-break - E01.mkv"));

        QObject *action = w.find("keepLineBreak");
        QVERIFY2(action, "Finding menu has no Keep the line break action");
        QVERIFY(!action->property("enabled").toBool());
        QTest::keyClick(w.window, Qt::Key_L);
        QVERIFY(!w.bridge.sent.contains("PreviewLineBreak"));

        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.rows(), 3);
        QTest::keyClick(w.window, Qt::Key_J);
        QTRY_COMPARE(w.bridge.selected(), 1);
        QTRY_VERIFY(action->property("enabled").toBool());

        QObject *dialog = w.find("lineBreakDialog");
        QVERIFY(dialog);
        const auto opened = [dialog] { return dialog->property("opened").toBool(); };
        const auto previewId = [&w] { return w.bridge.property("lineBreakPreviewId").toString(); };
        QTest::keyClick(w.window, Qt::Key_L);
        QTRY_VERIFY(opened());
        QVERIFY(!previewId().isEmpty());
        const QStringList sourceRows{"Grape", "fruit", "water"};
        const QStringList resultRows{"Grape-", "fruit"};
        QCOMPARE(w.bridge.property("lineBreakSourceRows").toStringList(), sourceRows);
        QCOMPARE(w.bridge.property("lineBreakResultRows").toStringList(), resultRows);
        const auto drawnRows = [](QQuickItem *section) {
            QStringList rows;
            for (QQuickItem *row : section->childItems()) {
                if (row->objectName() == "lineBreakRow") {
                    rows << Shown::text(row, "lineBreakRowText");
                }
            }
            return rows;
        };
        auto *source = qobject_cast<QQuickItem *>(w.find("lineBreakSource"));
        auto *result = qobject_cast<QQuickItem *>(w.find("lineBreakResult"));
        QVERIFY(source && result);
        QCOMPARE(Shown::text(source, "lineBreakHeading"), "Original");
        QCOMPARE(Shown::text(result, "lineBreakHeading"), "Keep the line break");
        QCOMPARE(drawnRows(source), sourceRows);
        QCOMPARE(drawnRows(result), resultRows);
        QObject *coverage = w.find("lineBreakCoverage");
        QVERIFY(coverage);
        QCOMPARE(coverage->property("text").toString(), "28 events across 2 tracks");
        auto *use = qobject_cast<QQuickItem *>(w.find("useLineBreak"));
        auto *cancel = qobject_cast<QQuickItem *>(w.find("cancelLineBreak"));
        QVERIFY(use && cancel);
        QCOMPARE(use->property("text").toString(), "Use this layout");
        QCOMPARE(cancel->property("text").toString(), "Cancel");

        const QString escaped = previewId();
        QTRY_VERIFY(cancel->hasActiveFocus());
        QTest::keyClick(cancel->window(), Qt::Key_Tab);
        QTRY_VERIFY(use->hasActiveFocus());
        QTest::keyClick(cancel->window(), Qt::Key_A);
        QVERIFY(opened());
        QVERIFY(!w.bridge.sent.contains("Accept"));
        QTest::keyClick(cancel->window(), Qt::Key_Escape);
        QTRY_VERIFY(!dialog->property("visible").toBool());
        QTRY_VERIFY(previewId().isEmpty());
        QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));
        QTRY_VERIFY(w.item("findings")->hasActiveFocus());
        QVERIFY(w.bridge.sent.contains("CancelLineBreak " + escaped));
        QCOMPARE(w.decision(1), "To review");
        QCOMPARE(w.decision(2), "To review");

        w.window->resize(w.window->minimumWidth(), w.window->minimumHeight());
        QTest::keyClick(w.window, Qt::Key_L);
        QTRY_VERIFY(opened());
        const QString cancelled = previewId();
        w.click(cancel);
        QTRY_VERIFY(!dialog->property("visible").toBool());
        QTRY_VERIFY(previewId().isEmpty());
        QVERIFY(w.bridge.sent.contains("CancelLineBreak " + cancelled));
        QCOMPARE(w.decision(1), "To review");
        QCOMPARE(w.decision(2), "To review");

        QTest::keyClick(w.window, Qt::Key_L);
        QTRY_VERIFY(opened());
        const QString withdrawn = previewId();
        w.bridge.select(2);
        QTRY_COMPARE(w.bridge.selected(), 2);
        QTRY_VERIFY(!dialog->property("visible").toBool());
        QVERIFY(previewId().isEmpty());
        QVERIFY(!w.bridge.sent.contains("CancelLineBreak " + withdrawn));
        QVERIFY(!w.bridge.sent.contains("UseLineBreak " + withdrawn));
        QCOMPARE(w.decision(1), "To review");
        QCOMPARE(w.decision(2), "To review");

        QTest::keyClick(w.window, Qt::Key_L);
        QTRY_VERIFY(opened());
        const QString confirmed = previewId();
        QVERIFY(confirmed != withdrawn);
        w.click(use);
        QTRY_COMPARE(w.decision(2), "Accepted");
        QCOMPARE(w.decision(1), "To review");
        QVERIFY(w.bridge.sent.contains("UseLineBreak " + confirmed));
        QVERIFY(!w.bridge.sent.contains("CancelLineBreak " + confirmed));

        QTest::keyClick(w.window, Qt::Key_U);
        QTRY_COMPARE(w.decision(1), "To review");
        QTRY_COMPARE(w.decision(2), "To review");
    }

    void assLineBreakWaitsOutAQuietEpisodeClick() {
        if (!qEnvironmentVariableIsSet("SUBCHECK_TEST_ASS_LINE_BREAK")) {
            QSKIP("requires the dedicated ASS line-break seed");
        }
        using namespace subcheck_ffi;
        std::optional<Summary> last;
        Shown w({clean(), media()});
        connect(&w.bridge, &SessionBridge::eventArrived, &w.bridge, [&last](const Event &event) {
            if (const auto *change = std::get_if<Event::kChanged>(&event.get_variant())) {
                last = change->summary;
            }
        });
        QVERIFY(w.start());
        QTRY_VERIFY(w.item("episode0") && w.item("episode1"));
        QCOMPARE(w.bridge.episodes()
                     ->data(w.bridge.episodes()->index(0, 0), EpisodesModel::PathRole)
                     .toString(),
                 noFindingsFile());
        w.click(w.item("episode1"));
        QTRY_COMPARE(w.bridge.episodeName(), "E01");
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.rows(), 3);
        QTest::keyClick(w.window, Qt::Key_J);
        QTRY_COMPARE(w.bridge.selected(), 1);
        QTRY_VERIFY(last && last->selected == 1 && last->file_selected &&
                    last->can_preview_line_break);
        QCOMPARE(QString::fromStdString(w.bridge.findings()->at(1)->original), "Grape fruit water");
        QObject *dialog = w.find("lineBreakDialog");
        QVERIFY(dialog);
        QSignalSpy shown(dialog, SIGNAL(aboutToShow()));
        QVERIFY(shown.isValid());
        w.bridge.holding = true;
        const qsizetype from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_L);
        w.click(w.item("episode0"));
        QTest::keyClick(w.window, Qt::Key_L);
        QCOMPARE(w.since(from),
                 (QStringList{"PreviewLineBreak", "SelectFile " + noFindingsFile()}));

        const Summary finding = *last;
        Summary reply = finding;
        ++reply.answered;
        reply.line_break_preview =
            LineBreakPreview{42, {"Grape", "fruit", "water"}, {"Grape-", "fruit"}, 28, 2};
        const auto deliver = [&w](Summary summary, std::optional<FileLogs> logs = std::nullopt) {
            emit w.bridge.eventArrived(
                Event(Event::kChanged{.rows = std::nullopt,
                                      .summary = summary,
                                      .detail = std::nullopt,
                                      .files = std::nullopt,
                                      .logs = logs ? std::optional{LogsNow{*logs}} : std::nullopt,
                                      .folders = std::nullopt}));
            QCoreApplication::sendPostedEvents(&w.bridge, QEvent::MetaCall);
        };
        deliver(reply);
        QVERIFY(!w.bridge.showingEpisode());
        QCOMPARE(shown.count(), 0);

        ++reply.answered;
        reply.file_selected = 0;
        deliver(reply, FileLogs{{"No findings"}, {}});
        QVERIFY(w.bridge.showingEpisode());
        QCOMPARE(w.bridge.selected(), 1);
        QCOMPARE(shown.count(), 0);
        QVERIFY(!w.bridge.canPreviewLineBreak());
        w.bridge.useLineBreak("42");

        reply.line_break_preview.reset();
        deliver(reply);
        w.bridge.select(1);
        ++reply.answered;
        deliver(reply);
        QVERIFY(!w.bridge.showingEpisode());
        QVERIFY(w.bridge.canPreviewLineBreak());
        QCOMPARE(shown.count(), 0);
        QCOMPARE(w.since(from), (QStringList{"PreviewLineBreak", "SelectFile " + noFindingsFile(),
                                             selecting(w, 1)}));
        QCOMPARE(w.decision(1), "To review");
    }

    void theKeysAndAClickDriveReview() {
        Shown w({media()});
        QSignalSpy finished(&w.bridge, &SessionBridge::finished);
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QObject *list = w.find("findings");
        QObject *status = w.find("statusLine");
        QObject *counts = w.find("counts");
        QVERIFY(list && status && counts);
        QObject *empty = w.find("empty");
        QVERIFY(empty && !empty->property("visible").toBool());
        QCOMPARE(counts->property("text").toString(), "4 to review · 0 accepted · 0 rejected");
        QCOMPARE(status->property("text").toString(), "");

        QTest::keyClick(w.window, Qt::Key_J);
        QTRY_COMPARE(list->property("currentIndex").toInt(), 1);
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.rows(), 4);
        QTest::keyClick(w.window, Qt::Key_K);
        QTRY_COMPARE(list->property("currentIndex").toInt(), 0);
        QTest::keyClick(w.window, Qt::Key_A);
        QTRY_COMPARE(w.decision(0), "Accepted");
        QTRY_COMPARE(status->property("text").toString(), "Accepted 2 findings");
        QTest::keyClick(w.window, Qt::Key_U);
        QTRY_COMPARE(w.decision(0), "To review");
        QTest::keyClick(w.window, Qt::Key_R);
        QTRY_COMPARE(w.decision(0), "Rejected");
        QTest::keyClick(w.window, Qt::Key_U);
        QTRY_COMPARE(w.decision(0), "To review");

        // The last of the expanded rows' members.
        QTRY_VERIFY(w.delegate(3));
        QQuickItem *member = w.delegate(3);
        w.click(member);
        QTRY_COMPARE(list->property("currentIndex").toInt(), 3);
        // Collapsed from its member, the row is selected, and the list follows the splice.
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.rows(), 2);
        QCOMPARE(list->property("currentIndex").toInt(), 1);

        QTest::keyClick(w.window, Qt::Key_Q);
        QTRY_COMPARE(finished.count(), 1);
        QCOMPARE(finished[0][0].toInt(), 0);
        QCOMPARE(w.out.str(), "media: 0 accepted, 0 rejected, 4 pending\n");
    }

    // Keys pressed without waiting for the window to catch up land where the terminal's would: two
    // moves add up, and a move after an accept starts where the accept moved on to.
    void keysPressedFasterThanTheWindowCatchesUpLandAsTheTerminalsDo() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QObject *list = w.find("findings");
        QTest::keyClick(w.window, Qt::Key_J);
        QTRY_COMPARE(list->property("currentIndex").toInt(), 1);
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.rows(), 4);
        QTest::keyClick(w.window, Qt::Key_K);
        QTRY_COMPARE(list->property("currentIndex").toInt(), 0);
        // Read once the move's answer is in, which lets the accept's message go; checked after
        // the undo, so that the run is left as found whatever it shows.
        QTest::keyClick(w.window, Qt::Key_A);
        QTest::keyClick(w.window, Qt::Key_J);
        QTRY_COMPARE(w.bridge.counts(), "2 to review · 2 accepted · 0 rejected");
        QTRY_COMPARE(w.bridge.statusLine(), "");
        const int landed = list->property("currentIndex").toInt();
        QTest::keyClick(w.window, Qt::Key_U);
        QTRY_COMPARE(w.decision(0), "To review");
        QCOMPARE(landed, 2);
        QTest::keyClick(w.window, Qt::Key_J);
        QTest::keyClick(w.window, Qt::Key_J);
        QTest::keyClick(w.window, Qt::Key_J);
        QTRY_COMPARE(list->property("currentIndex").toInt(), 3);
        QTest::keyClick(w.window, Qt::Key_K);
        QTest::keyClick(w.window, Qt::Key_K);
        QTRY_COMPARE(list->property("currentIndex").toInt(), 1);
    }

    // Home and g go to the first row, End and Shift+G to the last, and a page is the rows the list
    // shows at once: fewer in Rich than in Compact, as its rows are taller.
    void homeEndAndPagesMoveAsTheTerminalsDo() {
        int pages[2] = {0, 0};
        int at = 0;
        for (const char *style : {"compact", "rich"}) {
            Shown w({media()});
            w.settings.setRowStyle(QString::fromLatin1(style));
            QVERIFY(w.start());
            QTRY_COMPARE(w.rows(), 2);
            w.window->resize(w.window->minimumSize());
            QTRY_COMPARE(w.window->height(), 480);
            std::vector<subcheck_ffi::EntryView> more;
            for (uint64_t id = 100; id < 120; ++id) {
                more.push_back(
                    rowOfTwelve(subcheck_ffi::EntryKey(subcheck_ffi::EntryKey::kRow{{id}})));
            }
            QVERIFY(w.bridge.findings()->apply(subcheck_ffi::Splice{2, 0, more}));
            auto *list = qobject_cast<QQuickItem *>(w.find("findings"));
            QTRY_VERIFY(list->property("contentHeight").toReal() > list->height());
            QTRY_VERIFY(w.delegate(0));
            QCOMPARE(w.bridge.selected(), 0);
            const int rows = int(std::floor(list->height() / w.delegate(0)->height()));
            QVERIFY(rows > 1);
            QCOMPARE(list->property("pageRows").toInt(), rows);
            const QString last = selecting(w, w.bridge.findings()->rowCount() - 1);
            QVERIFY2(last.contains("119"), qPrintable(last));
            const qsizetype from = w.bridge.sent.size();
            for (const auto &[key, modifiers] :
                 {std::pair{Qt::Key_End, Qt::KeyboardModifiers{}},
                  std::pair{Qt::Key_G, Qt::KeyboardModifiers{Qt::ShiftModifier}}}) {
                QTest::keyClick(w.window, key, modifiers);
                QCOMPARE(w.last(), last);
            }
            for (const Qt::Key key : {Qt::Key_Home, Qt::Key_G}) {
                QTest::keyClick(w.window, key);
                QCOMPARE(w.last(), selecting(w, 0));
            }
            QTest::keyClick(w.window, Qt::Key_PageDown);
            QCOMPARE(w.last(), QString("Move %1").arg(rows));
            QTest::keyClick(w.window, Qt::Key_PageUp);
            QCOMPARE(w.last(), QString("Move -%1").arg(rows));
            QCOMPARE(w.since(from).size(), 6);
            pages[at++] = rows;
        }
        QVERIFY2(pages[1] < pages[0], qPrintable(QString("%1 %2").arg(pages[0]).arg(pages[1])));
    }

    // Every key the window has sends its action, the same in List and in One by One, where Return
    // still opens and closes a row of several and the video follows no key before it is opened;
    // review takes them in order, so only a key whose action the window works out from what
    // review last said waits for that, and the run is left as found. The keys that quit are the
    // next test's.
    void everyKeySendsItsAction_data() {
        QTest::addColumn<bool>("oneByOne");
        QTest::newRow("List") << false;
        QTest::newRow("One by One") << true;
    }
    void everyKeySendsItsAction() {
        QFETCH(bool, oneByOne);
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        // The slim list's page is read once its column is laid out.
        if (oneByOne) {
            QTest::keyClick(w.window, Qt::Key_2, Qt::ControlModifier);
            QTRY_VERIFY2(notInOneByOne(w).isEmpty(), qPrintable(notInOneByOne(w)));
        }
        QObject *heading = w.find("heading");
        QVERIFY(heading);
        // Ctrl+C copies the selected row's line, and asks review nothing.
        QGuiApplication::clipboard()->clear();
        QCOMPARE(w.bridge.selected(), 0);
        QTest::keyClick(w.window, Qt::Key_C, Qt::ControlModifier);
        QCOMPARE(w.bridge.sent, QStringList{"SetFollowing on"});
        QCOMPARE(QGuiApplication::clipboard()->text(),
                 QString::fromStdString(w.bridge.findings()->at(0)->original));
        const int page = w.item("findings")->property("pageRows").toInt();
        QVERIFY(page > 1);
        const std::vector<std::tuple<int, Qt::KeyboardModifiers, QString>> keys = {
            {Qt::Key_J, {}, "Move 1"},
            {Qt::Key_Down, {}, "Move 1"},
            {Qt::Key_K, {}, "Move -1"},
            {Qt::Key_Up, {}, "Move -1"},
            {Qt::Key_Home, {}, selecting(w, 0)},
            {Qt::Key_End, {}, selecting(w, 1)},
            {Qt::Key_G, {}, selecting(w, 0)},
            {Qt::Key_G, Qt::ShiftModifier, selecting(w, 1)},
            {Qt::Key_PageUp, {}, QString("Move -%1").arg(page)},
            {Qt::Key_PageDown, {}, QString("Move %1").arg(page)},
            {Qt::Key_Return, {}, "Toggle"},
            {Qt::Key_Enter, Qt::KeypadModifier, "Toggle"},
            {Qt::Key_A, {}, "Accept"},
            {Qt::Key_U, {}, "Undo"},
            {Qt::Key_R, {}, "Reject"},
            {Qt::Key_Z, Qt::ControlModifier, "Undo"},
            {Qt::Key_X, {}, "Clear"},
            {Qt::Key_N, {}, "NextFile"},
            {Qt::Key_P, {}, "PreviousFile"},
            {Qt::Key_O, {}, "Play"},
            {Qt::Key_Space, {}, "PlayPause Play"},
            {Qt::Key_Left, {}, "Playback Seek -5"},
            {Qt::Key_Right, {}, "Playback Seek 5"},
            {Qt::Key_Comma, {}, "Playback Seek -1"},
            {Qt::Key_Period, {}, "Playback Seek 1"},
            {Qt::Key_BracketLeft, {}, "Playback PreviousFrame"},
            {Qt::Key_BracketRight, {}, "Playback NextFrame"},
            {Qt::Key_O, Qt::ShiftModifier, "ClosePlayer"},
        };
        for (const auto &[key, modifiers, action] : keys) {
            // In One by One the video follows a move once O has opened it, and a key's press runs
            // the events, among them review's answers to the keys before: those, each of which can
            // move, are all in before O, so that none is followed.
            if (oneByOne && key == Qt::Key_O && modifiers == Qt::NoModifier) {
                untilReviewQuiet(w);
            }
            const qsizetype from = w.bridge.sent.size();
            QTest::keyClick(w.window, Qt::Key(key), modifiers);
            QVERIFY2(w.since(from) == QStringList{action},
                     qPrintable(QKeySequence(key | modifiers).toString() + ": " +
                                w.since(from).join(" | ")));
        }
        QTRY_COMPARE(w.decision(0), "To review");
        QTRY_COMPARE(w.decision(1), "To review");
        // Each switch opens another view, from the one shown when review takes it.
        for (const char *now : {"Show Folders", "Show Newest Check"}) {
            QTest::keyClick(w.window, Qt::Key_V);
            QCOMPARE(w.last(), "SwitchView");
            QTRY_COMPARE(w.bridge.switchLabel(), now);
        }
        QCOMPARE(w.bridge.title(), "media");
        // The filter steps from the one shown, so each is waited for.
        for (const char *after :
             {"To Review · 4", "Accepted · 0", "Rejected · 0", "All Findings · 4"}) {
            QTest::keyClick(w.window, Qt::Key_F);
            QTRY_COMPARE(heading->property("text").toString(), after);
        }
        QCOMPARE(w.bridge.sent.mid(w.bridge.sent.size() - 4),
                 (QStringList{"SetFilter Pending", "SetFilter Accepted", "SetFilter Rejected",
                              "SetFilter All"}));
        // Last, as the edit it opens and the Find box each have the keys: Esc, their field's, ends
        // the edit and gives the window its keys back from the box, which stays. Ctrl+F asks review
        // nothing.
        const qsizetype from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_E);
        QTRY_VERIFY(w.since(from) == QStringList{"Edit"});
        QTRY_VERIFY(inEdit(w, "editField")->hasActiveFocus());
        QTest::keyClick(w.window, Qt::Key_Escape);
        QCOMPARE(w.since(from), (QStringList{"Edit", "CancelEdit"}));
        QTRY_VERIFY(!w.bridge.editing());
        QQuickItem *findBox = w.item("findBox");
        QQuickItem *findField = w.item("findField");
        QVERIFY(findBox && findField);
        QVERIFY(findBox->isVisible());
        QTest::keyClick(w.window, Qt::Key_F, Qt::ControlModifier);
        QTRY_VERIFY(findField->hasActiveFocus());
        QVERIFY(findBox->isVisible());
        QTest::keyClick(w.window, Qt::Key_Escape);
        QVERIFY(!findField->hasActiveFocus());
        QVERIFY(findBox->isVisible());
        QCOMPARE(w.since(from), (QStringList{"Edit", "CancelEdit"}));
    }

    // The window's quit key, Close and Quit each quit: one Interrupt when idle.
    void eachWayToQuitQuits() {
        const std::vector<std::pair<int, Qt::KeyboardModifiers>> keys = {
            {Qt::Key_Q, {}}, {Qt::Key_W, Qt::ControlModifier}, {Qt::Key_Q, Qt::ControlModifier}};
        for (const auto &[key, modifiers] : keys) {
            Shown w({media()});
            QSignalSpy finished(&w.bridge, &SessionBridge::finished);
            QVERIFY(w.start());
            QTRY_COMPARE(w.rows(), 2);
            QTest::keyClick(w.window, Qt::Key(key), modifiers);
            QVERIFY2(w.bridge.sent == (QStringList{"SetFollowing on", "Interrupt"}),
                     qPrintable(QKeySequence(key | modifiers).toString() + ": " +
                                w.bridge.sent.join(" | ")));
            QTRY_COMPARE(finished.count(), 1);
            QCOMPARE(finished[0][0].toInt(), 0);
        }
    }

    // The window's own close quits, as the others do; the window stays until review has ended,
    // and the counts are printed.
    void closingTheWindowQuits() {
        Shown w({media()});
        QSignalSpy finished(&w.bridge, &SessionBridge::finished);
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        w.window->close();
        QCOMPARE(w.bridge.sent, (QStringList{"SetFollowing on", "Interrupt"}));
        QTRY_COMPARE(finished.count(), 1);
        QCOMPARE(finished[0][0].toInt(), 0);
        QVERIFY(w.window->isVisible());
        QCOMPARE(w.out.str(), "media: 0 accepted, 0 rejected, 4 pending\n");
    }

    // Each menu holds the items the window has now, each sending its action; the View menu's
    // words follow the kind of view shown, and its Show menu checks the filter shown.
    void everyMenuItemSendsItsAction() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        // Copy Subtitle Line copies the selected row's line, and asks review nothing.
        QGuiApplication::clipboard()->clear();
        QCOMPARE(w.bridge.selected(), 0);
        QObject *copyLine = w.find("copyLine");
        QVERIFY(copyLine);
        QVERIFY(QMetaObject::invokeMethod(copyLine, "trigger"));
        QCOMPARE(w.bridge.sent, QStringList{"SetFollowing on"});
        QCOMPARE(QGuiApplication::clipboard()->text(),
                 QString::fromStdString(w.bridge.findings()->at(0)->original));
        const std::vector<std::pair<const char *, QStringList>> items = {
            {"accept", {"Accept"}},
            {"undo", {"Undo"}},
            {"reject", {"Reject"}},
            {"undo", {"Undo"}},
            {"clear", {"Clear"}},
            {"edit", {"Edit"}},
            {"nextEpisode", {"NextFile"}},
            {"previousEpisode", {"PreviousFile"}},
            {"play", {"Play"}},
            {"showEachEpisode", {"Toggle"}},
            {"pause", {"PlayPause Play"}},
            {"back5", {"Playback Seek -5"}},
            {"forward5", {"Playback Seek 5"}},
            {"back1", {"Playback Seek -1"}},
            {"forward1", {"Playback Seek 1"}},
            {"previousFrame", {"Playback PreviousFrame"}},
            {"nextFrame", {"Playback NextFrame"}},
            {"closeVideo", {"ClosePlayer"}},
            {"show2", {"SetFilter Accepted"}},
            {"show3", {"SetFilter Rejected"}},
            {"show1", {"SetFilter Pending"}},
            {"show0", {"SetFilter All"}},
        };
        for (const auto &[name, actions] : items) {
            QObject *item = w.find(name);
            QVERIFY2(item, name);
            const qsizetype from = w.bridge.sent.size();
            QVERIFY(QMetaObject::invokeMethod(item, "trigger"));
            QCOMPARE(w.since(from), actions);
            // The edit it opens would hold the decisions after it back.
            if (actions == QStringList{"Edit"}) {
                w.bridge.cancelEdit();
            }
        }
        QTRY_COMPARE(w.decision(0), "To review");
        QObject *show0 = w.find("show0");
        QObject *show2 = w.find("show2");
        QTRY_VERIFY(show0->property("checked").toBool());
        QVERIFY(!show2->property("checked").toBool());
        QCOMPARE(show2->property("text").toString(), "Accepted");

        QObject *switchView = w.find("switchView");
        QCOMPARE(switchView->property("text").toString(), "Show Newest Check");
        QVERIFY(QMetaObject::invokeMethod(switchView, "trigger"));
        QTRY_COMPARE(switchView->property("text").toString(), "Show Folders");
        QVERIFY(QMetaObject::invokeMethod(switchView, "trigger"));
        QTRY_COMPARE(switchView->property("text").toString(), "Show Newest Check");

        // Pop Out Video asks review nothing: it takes the video out, and again puts it back.
        QObject *popOut = w.find("popOutVideo");
        QVERIFY(popOut);
        for (const bool out : {true, false}) {
            const qsizetype from = w.bridge.sent.size();
            QVERIFY(QMetaObject::invokeMethod(popOut, "trigger"));
            QCOMPARE(w.since(from), QStringList());
            QCOMPARE(w.window->property("videoOut").toBool(), out);
        }

        // List and One by One ask review nothing: each lays the window out in its view.
        for (const auto &[name, layout] :
             {std::pair{"layoutOneByOne", "oneByOne"}, std::pair{"layoutList", "list"}}) {
            QObject *item = w.find(name);
            QVERIFY2(item, name);
            const qsizetype from = w.bridge.sent.size();
            QVERIFY(QMetaObject::invokeMethod(item, "trigger"));
            QCOMPARE(w.since(from), QStringList());
            QCOMPARE(w.settings.layout(), layout);
        }

        // Find asks review nothing: it gives the Find box's field the keys.
        QObject *find = w.find("find");
        QVERIFY(find);
        QCOMPARE(find->property("text").toString(), "&Find…");
        const qsizetype from = w.bridge.sent.size();
        QVERIFY(QMetaObject::invokeMethod(find, "trigger"));
        QCOMPARE(w.since(from), QStringList());
        QTRY_VERIFY(w.item("findField")->hasActiveFocus());

        // The line-break item has its own seeded case.
        const std::vector<std::pair<const char *, int>> counts = {
            {"&File", 12},    {"&Edit", 4},  {"&View", 8},  {"&Show", 4}, {"&Rows", 3},
            {"F&inding", 11}, {"Vi&deo", 9}, {"&Tools", 2}, {"&Help", 2}};
        for (const auto &[title, count] : counts) {
            QObject *each = w.menu(title);
            QVERIFY2(each, title);
            QCOMPARE(each->property("count").toInt(), count);
        }
        // One key, as StandardKey.Undo's several draw a warning on KDE's styles.
        QCOMPARE(w.find("undo")->property("shortcut").toString(), "Ctrl+Z");
        // Return, which the menu item shows; the keypad's Enter is a shortcut of its own.
        QCOMPARE(w.find("showEachEpisode")->property("shortcut").toString(), "Return");
        QCOMPARE(w.find("edit")->property("shortcut").toString(), "E");
        QCOMPARE(copyLine->property("shortcut").toString(), "Ctrl+C");
        QCOMPARE(find->property("shortcut").toString(), "Ctrl+F");
        QCOMPARE(w.find("checkAFolderAction")->property("shortcut").toString(), "Ctrl+N");
        QCOMPARE(w.find("openReview")->property("shortcut").toString(), "Ctrl+O");
        QCOMPARE(w.find("keyboardShortcuts")->property("shortcut").toString(), "?");
    }

    // The Show menu checks the filter shown and no other, whichever that is, and choosing the one
    // already shown leaves it checked.
    void theShowMenuChecksTheFilterShown() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        FiltersModel *filters = w.bridge.filters();
        const auto checked = [&w] {
            QList<bool> each;
            for (const char *name : {"show0", "show1", "show2", "show3"}) {
                each << w.find(name)->property("checked").toBool();
            }
            return each;
        };
        for (const int shown : {2, 3, 1, 0}) {
            QList<bool> only{false, false, false, false};
            only[shown] = true;
            QObject *item = w.find(qPrintable(QStringLiteral("show%1").arg(shown)));
            QVERIFY(QMetaObject::invokeMethod(item, "trigger"));
            // Read once review has answered: until then the check is only the click's.
            QTRY_VERIFY(filters->data(filters->index(shown), FiltersModel::CurrentRole).toBool());
            QTRY_COMPARE(checked(), only);
            QTRY_COMPARE(w.bridge.statusLine(), "");
            const qsizetype from = w.bridge.sent.size();
            QVERIFY(QMetaObject::invokeMethod(item, "trigger"));
            QCOMPARE(w.since(from).size(), qsizetype(1));
            // Review takes its actions in order, so this answer comes after the filter's.
            w.bridge.undo();
            QTRY_COMPARE(w.bridge.statusLine(), "Nothing to undo");
            QCOMPARE(checked(), only);
        }
    }

    // While a menu of the bar is open the keys are the menu's: a letter chooses the item it
    // underlines there, whatever shortcut it is elsewhere; the arrows move along the bar; and a
    // letter no item underlines does nothing. With the menu closed, each is the window's again.
    void anOpenMenuHasTheKeys() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        const QList<const char *> titles = {"&File",  "&Edit",  "&View", "F&inding",
                                            "Vi&deo", "&Tools", "&Help"};
        const auto noneOpen = [&] {
            return std::none_of(titles.begin(), titles.end(), [&w](const char *title) {
                return w.menu(title)->property("visible").toBool();
            });
        };
        struct Case {
            int menu;
            Qt::Key key;
            QStringList sends;
            int opens;
        };
        // Qt has no mnemonics on Apple platforms, so there a letter chooses no item: it still stays
        // with the menu, and no shortcut fires.
#ifdef Q_OS_MACOS
        const auto chosen = [](const char *) { return QStringList(); };
#else
        const auto chosen = [](const char *action) { return QStringList{action}; };
#endif
        const std::vector<Case> cases = {
            {4, Qt::Key_X, chosen("Playback NextFrame"), -1},
            {4, Qt::Key_P, chosen("PlayPause Play"), -1},
            {4, Qt::Key_V, chosen("Playback PreviousFrame"), -1},
            {3, Qt::Key_V, chosen("Play"), -1},
            {0, Qt::Key_Right, {}, 1},
            {4, Qt::Key_Left, {}, 3},
            {0, Qt::Key_X, {}, -1},
        };
        for (const Case &each : cases) {
            QTRY_VERIFY(noneOpen());
            QQuickItem *entry = w.barEntry(each.menu);
            QVERIFY(entry);
            w.click(entry);
            QTRY_VERIFY(w.menu(titles[each.menu])->property("opened").toBool());
            const qsizetype from = w.bridge.sent.size();
            QTest::keyClick(w.window, each.key);
            if (each.opens >= 0) {
                QTRY_VERIFY(w.menu(titles[each.opens])->property("opened").toBool());
            }
            QTRY_COMPARE(w.since(from), each.sends);
            if (each.sends.isEmpty()) {
                QTest::keyClick(w.window, Qt::Key_Escape);
            }
            QTRY_VERIFY(noneOpen());
            QCOMPARE(w.since(from), each.sends);
        }
        QTest::keyClick(w.window, Qt::Key_X);
        QCOMPARE(w.last(), "Clear");
    }

    // A menu's keys are kept from the window's shortcuts only while it is open, and only for a bar
    // the window draws: the system's own bar has the keys of its open menu before the window does.
    void theKeysAreKeptForAnOpenMenuOfABarTheWindowDraws() {
        const auto kept = [](const QString &platform, bool open, QEvent::Type type) {
            MenuKeys keys(platform);
            QObject window;
            keys.setTarget(&window);
            keys.setProperty("menuOpen", open);
            QKeyEvent event(type, Qt::Key_X, Qt::NoModifier);
            event.ignore();
            QCoreApplication::sendEvent(&window, &event);
            return event.isAccepted();
        };
        for (const char *platform : {"xcb", "wayland", "wayland-egl", "offscreen", "windows"}) {
            QVERIFY2(kept(platform, true, QEvent::ShortcutOverride), platform);
            QVERIFY2(!kept(platform, false, QEvent::ShortcutOverride), platform);
            QVERIFY2(!kept(platform, true, QEvent::KeyPress), platform);
        }
        QVERIFY(!kept("cocoa", true, QEvent::ShortcutOverride));
        // An app can ask Qt to draw the bar on macOS too.
        QCoreApplication::setAttribute(Qt::AA_DontUseNativeMenuBar, true);
        const bool drawnWhenAsked = kept("cocoa", true, QEvent::ShortcutOverride);
        QCoreApplication::setAttribute(Qt::AA_DontUseNativeMenuBar, false);
        QVERIFY(drawnWhenAsked);

        // A window it no longer watches keeps its shortcuts, and a new one gives way.
        MenuKeys keys(QStringLiteral("xcb"));
        QObject first;
        QObject second;
        keys.setProperty("menuOpen", true);
        keys.setTarget(&first);
        QCOMPARE(keys.target(), &first);
        keys.setTarget(&first);
        keys.setTarget(&second);
        QKeyEvent toFirst(QEvent::ShortcutOverride, Qt::Key_X, Qt::NoModifier);
        toFirst.ignore();
        QCoreApplication::sendEvent(&first, &toFirst);
        QVERIFY(!toFirst.isAccepted());
        QKeyEvent toSecond(QEvent::ShortcutOverride, Qt::Key_X, Qt::NoModifier);
        toSecond.ignore();
        QCoreApplication::sendEvent(&second, &toSecond);
        QVERIFY(toSecond.isAccepted());
    }

    // An open popup the window draws that has the keys keeps them from the window's shortcuts on
    // every platform, a Mac's among them: a menu off the bar, a text field's own menu, a sheet.
    // Closed, it keeps nothing, and on a Mac an open menu of the bar alone still keeps nothing.
    void aPopupWithTheKeysHoldsThemOnEveryPlatform() {
        QQmlEngine engine;
        QQmlComponent component(&engine);
        component.setData(QByteArrayLiteral(R"(
import QtQuick
import QtQuick.Controls

Window {
    width: 200
    height: 200

    Item {
        objectName: "outer"
        focus: true
    }
    Popup {
        objectName: "popup"
        focus: true

        Item {
            objectName: "inner"
            focus: true
        }
    }
}
)"),
                          QUrl(QStringLiteral("popup.qml")));
        const std::unique_ptr<QObject> made(component.create());
        auto *window = qobject_cast<QQuickWindow *>(made.get());
        QVERIFY2(window, qPrintable(component.errorString()));
        window->show();
        QVERIFY(QTest::qWaitForWindowExposed(window));
        window->requestActivate();
        QVERIFY(QTest::qWaitForWindowActive(window));
        QObject *popup = window->findChild<QObject *>("popup");
        auto *outer = window->findChild<QQuickItem *>("outer");
        auto *inner = popup ? popup->findChild<QQuickItem *>("inner") : nullptr;
        QVERIFY(popup && outer && inner);
        // Whether `platform`'s MenuKeys, watching the window, keeps a key sent to it as `type`:
        // accepted, so that it is no shortcut, and none of the window's to handle. Whether the
        // window then accepts a key it is given is Qt's: an open popup accepts every key press.
        const auto kept = [window](const QString &platform, QEvent::Type type,
                                   bool menuOpen = false) {
            HeardKeys past;
            window->installEventFilter(&past);
            MenuKeys keys(platform);
            keys.setTarget(window);
            keys.setProperty("menuOpen", menuOpen);
            QKeyEvent event(type, Qt::Key_X, Qt::NoModifier);
            event.ignore();
            QCoreApplication::sendEvent(window, &event);
            window->removeEventFilter(&past);
            return event.isAccepted() && past.heard == 0;
        };
        const QStringList platforms = {"xcb", "wayland", "offscreen", "windows", "cocoa"};

        QTRY_VERIFY(outer->hasActiveFocus());
        for (const QString &platform : platforms) {
            QVERIFY2(!kept(platform, QEvent::ShortcutOverride), qPrintable(platform));
            QVERIFY2(!kept(platform, QEvent::KeyPress), qPrintable(platform));
        }
        QVERIFY(!kept("cocoa", QEvent::ShortcutOverride, true));

        QVERIFY(QMetaObject::invokeMethod(popup, "open"));
        QTRY_VERIFY(popup->property("opened").toBool());
        QTRY_VERIFY(inner->hasActiveFocus());
        for (const QString &platform : platforms) {
            QVERIFY2(kept(platform, QEvent::ShortcutOverride), qPrintable(platform));
            QVERIFY2(!kept(platform, QEvent::KeyPress), qPrintable(platform));
        }

        QVERIFY(QMetaObject::invokeMethod(popup, "close"));
        QTRY_VERIFY(!popup->property("visible").toBool());
        outer->forceActiveFocus();
        QTRY_VERIFY(outer->hasActiveFocus());
        for (const QString &platform : platforms) {
            QVERIFY2(!kept(platform, QEvent::ShortcutOverride), qPrintable(platform));
            QVERIFY2(!kept(platform, QEvent::KeyPress), qPrintable(platform));
        }
    }

    // A popup Qt Quick opens in a window of its own over the window, as Fusion's text field menu
    // is, holds the keys too on every platform, whichever window a key reaches: its own, where the
    // platform sends a key while it is open, or the window, both of whose shortcuts Qt asks about
    // it. Closed, it holds none.
    void aPopupInAWindowOfItsOwnHoldsTheKeysOnEveryPlatform() {
        QQmlEngine engine;
        QQmlComponent component(&engine);
        component.setData(QByteArrayLiteral(R"(
import QtQuick
import QtQuick.Controls

Window {
    width: 200
    height: 200

    Item {
        objectName: "outer"
        focus: true
    }
    Popup {
        objectName: "popup"
        popupType: Popup.Window
        focus: true
        width: 50
        height: 50

        Item {
            objectName: "inner"
            focus: true
        }
    }
}
)"),
                          QUrl(QStringLiteral("popup-window.qml")));
        const std::unique_ptr<QObject> made(component.create());
        auto *window = qobject_cast<QQuickWindow *>(made.get());
        QVERIFY2(window, qPrintable(component.errorString()));
        window->show();
        QVERIFY(QTest::qWaitForWindowExposed(window));
        window->requestActivate();
        QVERIFY(QTest::qWaitForWindowActive(window));
        QObject *popup = window->findChild<QObject *>("popup");
        QVERIFY(popup);
        // Whether `platform`'s MenuKeys, watching the window, keeps a key sent to `to` from every
        // shortcut.
        const auto kept = [window](const QString &platform, QWindow *to) {
            MenuKeys keys(platform);
            keys.setTarget(window);
            QKeyEvent event(QEvent::ShortcutOverride, Qt::Key_X, Qt::NoModifier);
            event.ignore();
            QCoreApplication::sendEvent(to, &event);
            return event.isAccepted();
        };
        const QStringList platforms = {"xcb", "wayland", "offscreen", "windows", "cocoa"};
        for (const QString &platform : platforms) {
            QVERIFY2(!kept(platform, window), qPrintable(platform));
        }

        QVERIFY(QMetaObject::invokeMethod(popup, "open"));
        QTRY_VERIFY(popup->property("opened").toBool());
        QTRY_VERIFY(QGuiApplication::focusWindow() != window);
        QWindow *own = QGuiApplication::focusWindow();
        QVERIFY(own);
        QCOMPARE(own->type(), Qt::Popup);
        QCOMPARE(own->transientParent(), window);
        for (const QString &platform : platforms) {
            QVERIFY2(kept(platform, own), qPrintable(platform));
            QVERIFY2(kept(platform, window), qPrintable(platform));
        }

        QVERIFY(QMetaObject::invokeMethod(popup, "close"));
        QTRY_VERIFY(!popup->property("visible").toBool());
        for (const QString &platform : platforms) {
            QVERIFY2(!kept(platform, window), qPrintable(platform));
        }
    }

    // A press in the window away from the keeper is told, by the mouse or by touch, and one on the
    // keeper is not; nor is one while a popup the window draws has the keys, on the popup or
    // beside it, closing it. With no keeper every press is away, and a window it no longer watches
    // tells nothing.
    void aPressAwayFromTheKeeperIsToldWhileNoPopupHasTheKeys() {
        QQmlEngine engine;
        QQmlComponent component(&engine);
        component.setData(QByteArrayLiteral(R"(
import QtQuick
import QtQuick.Controls

Window {
    width: 200
    height: 200

    Item {
        objectName: "keeper"
        width: 50
        height: 50
    }
    Item {
        objectName: "outer"
        focus: true
    }
    Popup {
        objectName: "popup"
        popupType: Popup.Item
        focus: true
        x: 100
        width: 50
        height: 50

        Item {
            objectName: "inner"
            focus: true
        }
    }
}
)"),
                          QUrl(QStringLiteral("press-away.qml")));
        const std::unique_ptr<QObject> made(component.create());
        auto *window = qobject_cast<QQuickWindow *>(made.get());
        QVERIFY2(window, qPrintable(component.errorString()));
        window->show();
        QVERIFY(QTest::qWaitForWindowExposed(window));
        window->requestActivate();
        QVERIFY(QTest::qWaitForWindowActive(window));
        QObject *popup = window->findChild<QObject *>("popup");
        auto *keeper = window->findChild<QQuickItem *>("keeper");
        auto *outer = window->findChild<QQuickItem *>("outer");
        auto *inner = popup ? popup->findChild<QQuickItem *>("inner") : nullptr;
        QVERIFY(popup && keeper && outer && inner);
        PressAway away;
        away.setTarget(window);
        away.setTarget(window);
        QCOMPARE(away.target(), window);
        away.setKeeper(keeper);
        away.setKeeper(keeper);
        QCOMPARE(away.keeper(), keeper);
        QSignalSpy told(&away, &PressAway::pressedAway);
        // Whether `press` is told.
        const auto toldOf = [&told](const std::function<void()> &press) {
            const qsizetype before = told.count();
            press();
            return told.count() > before;
        };
        static QPointingDevice *const touch = QTest::createTouchDevice();
        const auto tap = [window](QPoint at) {
            QTest::touchEvent(window, touch).press(0, at, window);
            QTest::touchEvent(window, touch).release(0, at, window);
        };
        const QPoint onKeeper(25, 25);
        const QPoint elsewhere(25, 150);
        const QPoint onPopup(125, 25);
        for (const Qt::MouseButton button : {Qt::LeftButton, Qt::RightButton}) {
            QVERIFY(!toldOf([&] { QTest::mouseClick(window, button, {}, onKeeper); }));
            QVERIFY(toldOf([&] { QTest::mouseClick(window, button, {}, elsewhere); }));
        }
        QVERIFY(!toldOf([&] { tap(onKeeper); }));
        QVERIFY(toldOf([&] { tap(elsewhere); }));

        QVERIFY(QMetaObject::invokeMethod(popup, "open"));
        QTRY_VERIFY(popup->property("opened").toBool());
        QTRY_VERIFY(inner->hasActiveFocus());
        QVERIFY(!toldOf([&] { QTest::mouseClick(window, Qt::LeftButton, {}, onPopup); }));
        QVERIFY(popup->property("visible").toBool());
        QVERIFY(!toldOf([&] { QTest::mouseClick(window, Qt::LeftButton, {}, elsewhere); }));
        QTRY_VERIFY(!popup->property("visible").toBool());
        outer->forceActiveFocus();
        QTRY_VERIFY(outer->hasActiveFocus());
        QVERIFY(toldOf([&] { QTest::mouseClick(window, Qt::LeftButton, {}, elsewhere); }));

        away.setKeeper(nullptr);
        QVERIFY(toldOf([&] { QTest::mouseClick(window, Qt::LeftButton, {}, onKeeper); }));
        away.setTarget(nullptr);
        QVERIFY(!toldOf([&] { QTest::mouseClick(window, Qt::LeftButton, {}, elsewhere); }));
    }

    // While a menu of a bar the window draws is open, a press away from the keeper is the menu's,
    // as its keys are (menu_keys.h): it is not told. On a Mac the bar is the system's, and a press
    // that reaches the window is told; so is one once the menu has closed.
    void aPressWhileAMenuOfTheDrawnBarIsOpenIsNotTold() {
        QQmlEngine engine;
        QQmlComponent component(&engine);
        component.setData(QByteArrayLiteral(R"(
import QtQuick

Window {
    width: 200
    height: 200

    Item {
        objectName: "keeper"
        width: 50
        height: 50
    }
}
)"),
                          QUrl(QStringLiteral("press-away-bar.qml")));
        const std::unique_ptr<QObject> made(component.create());
        auto *window = qobject_cast<QQuickWindow *>(made.get());
        QVERIFY2(window, qPrintable(component.errorString()));
        window->show();
        QVERIFY(QTest::qWaitForWindowExposed(window));
        auto *keeper = window->findChild<QQuickItem *>("keeper");
        QVERIFY(keeper);
        // Whether a press away from the keeper is told while `platform`'s bar has a menu `open`.
        const auto told = [window, keeper](const QString &platform, bool open) {
            MenuKeys keys(platform);
            keys.setTarget(window);
            keys.setProperty("menuOpen", open);
            PressAway away;
            away.setTarget(window);
            away.setKeeper(keeper);
            away.setMenus(&keys);
            away.setMenus(&keys);
            if (away.menus() != &keys) {
                return false;
            }
            QSignalSpy spy(&away, &PressAway::pressedAway);
            QTest::mouseClick(window, Qt::LeftButton, {}, QPoint(150, 150));
            return spy.count() == 1;
        };
        for (const char *platform : {"xcb", "wayland", "offscreen", "windows"}) {
            QVERIFY2(!told(platform, true), platform);
            QVERIFY2(told(platform, false), platform);
        }
        QVERIFY(told("cocoa", true));
    }

    // While the list's Rows menu is open the keys are its own, as an open menu of the bar has
    // them: a letter that is a shortcut elsewhere and no item's here does nothing, and Esc closes
    // the menu. Closed, each key is the window's again.
    void theRowsMenuHasTheKeys() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QObject *menu = w.find("rowsMenu");
        QQuickItem *button = w.item("rowStyleButton");
        QVERIFY(menu && button);
        w.click(button);
        QTRY_VERIFY(menu->property("opened").toBool());
        const qsizetype from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_X);
        QTest::keyClick(w.window, Qt::Key_J);
        QVERIFY(menu->property("visible").toBool());
        QCOMPARE(w.since(from), QStringList());
        QCOMPARE(w.settings.rowStyle(), "twoLines");
        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(!menu->property("visible").toBool());
        QCOMPARE(w.since(from), QStringList());
        QTest::keyClick(w.window, Qt::Key_X);
        QCOMPARE(w.last(), "Clear");
    }

    // The bar's seven menus, the View menu's two among them, open in windows of their own, over the
    // video's window, under which the window's scene draws wherever the two meet. The list's Rows
    // menu, which opens over the list, away from the video, stays in the scene, and the right-click
    // menu is the platform's own where it has one. Qt Quick's Popup.Item, Popup.Window and
    // Popup.Native are 0, 1 and 2.
    void theBarsMenusOpenInWindowsOfTheirOwn() {
        Shown w({media()});
        QVERIFY(w.show());
        QStringList inTheScene;
        for (const char *title : {"&File", "&Edit", "&View", "&Show", "&Rows", "F&inding", "Vi&deo",
                                  "&Tools", "&Help"}) {
            QObject *menu = w.menu(title);
            QVERIFY2(menu, title);
            if (menu->property("popupType").toInt() != 1) {
                inTheScene << QString::fromUtf8(title);
            }
        }
        QCOMPARE(inTheScene, QStringList());
        QObject *rowsMenu = w.find("rowsMenu");
        QObject *rowMenu = w.find("rowMenu");
        QVERIFY(rowsMenu && rowMenu);
        QCOMPARE(rowsMenu->property("popupType").toInt(), 0);
        QCOMPARE(rowMenu->property("popupType").toInt(), 2);
    }

    // Moved along the bar while one of its menus is open, the bar closes that menu before it opens
    // the next one, in a style that fades a menu out as it closes, as KDE's do: each menu of the
    // bar opens in a window of its own. The arrow keys move along it here: offscreen, a move of the
    // pointer that the open menu's window passes on to the bar hovers no entry. The pointer moves
    // along the bar by the same switch. Material, a style of Qt's own, fades its menus, and
    // window_test_material runs this in it; Fusion fades none, and its run skips this.
    void aMenuOfTheBarClosesBeforeTheNextOpens() {
        // On macOS, even offscreen where the platform has no native menu bar, Qt's MenuBar still
        // resolves its menus as Popup.Native unless AA_DontUseNativeMenuBar is set; native menu
        // creation then fails and each menu falls back to Popup.Item in the main window rather
        // than opening in a popup window of its own.
        const bool hadNoNative = QCoreApplication::testAttribute(Qt::AA_DontUseNativeMenuBar);
        QCoreApplication::setAttribute(Qt::AA_DontUseNativeMenuBar, true);
        const auto restored = qScopeGuard([hadNoNative] {
            QCoreApplication::setAttribute(Qt::AA_DontUseNativeMenuBar, hadNoNative);
        });
        Shown w({media()});
        QVERIFY(w.show());
        QQmlComponent plain(&w.engine);
        plain.setData("import QtQuick.Controls\nMenu {}", QUrl());
        const std::unique_ptr<QObject> stylesOwn(plain.create());
        QVERIFY2(stylesOwn, qPrintable(plain.errorString()));
        if (!stylesOwn->property("exit").value<QObject *>()) {
            QVERIFY2(qEnvironmentVariable("QT_QUICK_CONTROLS_STYLE") != QLatin1String("Material"),
                     "Material fades its menus out no more: window_test_material tests nothing");
            QSKIP("The style fades no menu out as it closes");
        }
        PopupsShownOverOthers over;
        QCoreApplication::instance()->installEventFilter(&over);
        const auto removed =
            qScopeGuard([&over] { QCoreApplication::instance()->removeEventFilter(&over); });
        auto *bar = w.window->property("menuBar").value<QObject *>();
        QVERIFY(bar);
        const int entries = bar->property("count").toInt();
        QVERIFY(entries > 1);
        const auto openPopup = [&w]() -> QWindow * {
            QWindow *focus = QGuiApplication::focusWindow();
            return focus && focus != w.window && focus->type() == Qt::Popup && focus->isVisible()
                       ? focus
                       : nullptr;
        };
        QQuickItem *entry = w.barEntry(0);
        QVERIFY(entry);
        w.click(entry);
        for (int next = 1; next < entries; ++next) {
            auto *menu = entry->property("menu").value<QObject *>();
            QVERIFY(menu);
            QTRY_VERIFY2(menu->property("opened").toBool(),
                         qPrintable(menu->property("title").toString()));
            entry = w.barEntry(next);
            QVERIFY(entry);
            // To the open menu's window, which has the keys.
            QTRY_VERIFY2(openPopup(), qPrintable(menusMet(w)));
            QTest::keyClick(openPopup(), Qt::Key_Right);
        }
        auto *last = entry->property("menu").value<QObject *>();
        QVERIFY(last);
        QTRY_VERIFY(last->property("opened").toBool());
        QCOMPARE(over.met, QStringList());
        QTRY_VERIFY2(openPopup(), qPrintable(menusMet(w)));
        QTest::keyClick(openPopup(), Qt::Key_Escape);
        QTRY_COMPARE(popupWindowsOpen(), QString());
    }

    // Every menu the window draws is as wide as its items, each drawn whole with its shortcut, at
    // the platform's text size and at the largest Settings offers: the right-click menu, the list's
    // Rows menu, each menu of the bar and the View menu's two, Show among them, whose items come
    // from review after the window starts. Each takes the window's size of text, the Rows menu
    // too, which opens over the list.
    void everyMenuDrawsEachItemWhole_data() {
        QTest::addColumn<bool>("largest");
        QTest::newRow("the platform's size") << false;
        QTest::newRow("the largest size") << true;
    }
    void everyMenuDrawsEachItemWhole() {
        QFETCH(bool, largest);
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        if (largest) {
            QSignalSpy laidOut(w.window, &QQuickWindow::afterAnimating);
            w.settings.setWindowTextSize(w.settings.mostHalfPoints() / 2.0);
            // The bar's entries take their new widths at once, but the bar moves them only as the
            // window lays itself out for its next frame, which it says by afterAnimating: until
            // then an entry runs over its neighbour's old place, and a click at its middle lands on
            // the neighbour, which lies above it.
            QTRY_VERIFY(!laidOut.isEmpty());
        }
        QTRY_VERIFY(w.delegate(0));
        QQuickItem *rowStyleButton = w.item("rowStyleButton");
        QVERIFY(rowStyleButton);
        // Each menu, what opens it, and the menu it opens from, which closes after it.
        std::vector<std::tuple<QObject *, std::function<void()>, QObject *>> menus = {
            {w.find("rowMenu"), [&w] { w.rightClick(w.delegate(0)); }, nullptr},
            {w.find("rowsMenu"), [&w, rowStyleButton] { w.click(rowStyleButton); }, nullptr},
        };
        QObject *bar = w.window->property("menuBar").value<QObject *>();
        QVERIFY(bar);
        const int barCount = bar->property("count").toInt();
        QCOMPARE(barCount, 7);
        for (int i = 0; i < barCount; ++i) {
            QQuickItem *entry = w.barEntry(i);
            QVERIFY(entry);
            menus.emplace_back(
                entry->property("menu").value<QObject *>(), [&w, entry] { w.click(entry); },
                nullptr);
        }
        QObject *view = w.menu("&View");
        QVERIFY(view);
        for (const char *title : {"&Show", "&Rows"}) {
            QObject *sub = w.menu(title);
            QVERIFY(sub);
            menus.emplace_back(
                sub,
                [&w, view, sub] {
                    w.click(w.barEntry(2));
                    QTRY_VERIFY(view->property("opened").toBool());
                    QQuickItem *item = subMenuItem(view, sub);
                    QVERIFY(item);
                    w.click(item);
                },
                view);
        }
        for (const auto &[menu, open, from] : menus) {
            QVERIFY(menu);
            const QString name = menu->property("title").toString() + menu->objectName();
            QTRY_COMPARE(popupWindowsOpen(), QString());
            open();
            QTRY_VERIFY2(menu->property("opened").toBool(), qPrintable(name + ": " + menusMet(w)));
            QCOMPARE(menu->property("font").value<QFont>().pointSizeF(),
                     w.settings.windowTextSize());
            QStringList wrong;
            QTRY_VERIFY2((wrong = itemsNotWhole(menu)).isEmpty(), qPrintable(wrong.join(" | ")));
            QTest::keyClick(w.window, Qt::Key_Escape);
            QTRY_VERIFY2(!menu->property("visible").toBool(), qPrintable(name));
            if (from) {
                QTest::keyClick(w.window, Qt::Key_Escape);
                QTRY_VERIFY2(!from->property("visible").toBool(), qPrintable(name));
            }
            // The window manager gives the keys back to the window a menu drawn in a window of its
            // own was over, which offscreen has none to do.
            w.window->requestActivate();
            QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));
        }
    }

    // An item that is one choice of several, its action one of an exclusive ActionGroup's, draws a
    // radio in its check box's place, where Basic and Fusion would draw the box they draw on every
    // checkable item, the radio's dot on while its action is checked: View ▸ List and One by One,
    // each filter of View ▸ Show, and the three row styles of View ▸ Rows and of the list heading's
    // Rows menu, which holds the same three. An item that is on or off on its own, as Episodes
    // Without Findings Last and Pop Out Video are, keeps the style's check box and draws no radio.
    // Each menu is looked at again once another row style and another filter are chosen, so that
    // the dots are seen to follow a change of choice.
    void exclusiveChoicesInTheMenusDrawARadio() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        FiltersModel *filters = w.bridge.filters();
        QTRY_COMPARE(filters->rowCount(), 4);
        QObject *view = w.menu("&View");
        QObject *rowsMenu = w.find("rowsMenu");
        QQuickItem *rowStyleButton = w.item("rowStyleButton");
        QVERIFY(view && rowsMenu && rowStyleButton);
        // Each menu, what opens it, false where the menu it opens from did not open or holds no
        // item for it, and the menu it opens from, which closes after it.
        std::vector<std::tuple<QObject *, std::function<bool()>, QObject *>> menus = {
            {view,
             [&w] {
                 w.click(w.barEntry(2));
                 return true;
             },
             nullptr},
            {rowsMenu,
             [&w, rowStyleButton] {
                 w.click(rowStyleButton);
                 return true;
             },
             nullptr},
        };
        for (const char *title : {"&Show", "&Rows"}) {
            QObject *sub = w.menu(title);
            QVERIFY(sub);
            menus.emplace_back(
                sub,
                [&w, view, sub] {
                    w.click(w.barEntry(2));
                    if (!QTest::qWaitFor([view] { return view->property("opened").toBool(); })) {
                        return false;
                    }
                    QQuickItem *item = subMenuItem(view, sub);
                    if (!item) {
                        return false;
                    }
                    w.click(item);
                    return true;
                },
                view);
        }
        const QStringList choices = {"layoutList",  "layoutOneByOne", "show0",
                                     "show1",       "show2",          "show3",
                                     "rowsCompact", "rowsTwoLines",   "rowsRich"};
        QStringList met;
        for (const bool chosenAgain : {false, true}) {
            if (chosenAgain) {
                QVERIFY(QMetaObject::invokeMethod(w.find("rowsRich"), "trigger"));
                QCOMPARE(checkedRowStyles(w), QStringList{"rowsRich"});
                QVERIFY(QMetaObject::invokeMethod(w.find("show1"), "trigger"));
                // Read once review has answered: until then the check is only the click's.
                QTRY_VERIFY(filters->data(filters->index(1), FiltersModel::CurrentRole).toBool());
            }
            for (const auto &[menu, open, from] : menus) {
                const QString name = menu->property("title").toString() + menu->objectName();
                QTRY_COMPARE(popupWindowsOpen(), QString());
                QVERIFY2(open(), qPrintable(name +
                                            ": the menu it opens from did not open or holds "
                                            "no item for it, " +
                                            menusMet(w)));
                QTRY_VERIFY2(menu->property("opened").toBool(),
                             qPrintable(name + ": " + menusMet(w)));
                QStringList wrong;
                QTRY_VERIFY2((wrong = checksWrong(menu, choices, met)).isEmpty(),
                             qPrintable(name + ": " + wrong.join(" | ")));
                QTest::keyClick(w.window, Qt::Key_Escape);
                QTRY_VERIFY2(!menu->property("visible").toBool(), qPrintable(name));
                if (from) {
                    QTest::keyClick(w.window, Qt::Key_Escape);
                    QTRY_VERIFY2(!from->property("visible").toBool(), qPrintable(name));
                }
                // The window manager gives the keys back to the window a menu drawn in a window of
                // its own was over, which offscreen has none to do.
                w.window->requestActivate();
                QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));
            }
        }
        for (const QString &name : choices + QStringList{"noFindingsLast", "popOutVideo"}) {
            QVERIFY2(met.contains(name), qPrintable(name + " is in none of the menus"));
        }
    }

    // A menu whose items change after the window has started still draws a radio, and no check box
    // beside it, on each choice: View ▸ Rows with Rich's item taken out and put back in its place.
    void aMenusChoicesKeepTheirRadioAloneAsItsItemsChange() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QObject *view = w.menu("&View");
        QObject *rows = w.menu("&Rows");
        QObject *rich = w.find("rowsRich");
        QVERIFY(view && rows && rich);
        QCOMPARE(menuWords(rows), (QStringList{"&Compact", "&Two Lines", "&Rich"}));
        QQuickItem *taken = nullptr;
        QVERIFY(QMetaObject::invokeMethod(rows, "takeItem", Q_RETURN_ARG(QQuickItem *, taken),
                                          Q_ARG(int, 2)));
        QVERIFY(taken);
        QCOMPARE(taken->property("action").value<QObject *>(), rich);
        QCOMPARE(menuWords(rows), (QStringList{"&Compact", "&Two Lines"}));
        QVERIFY(QMetaObject::invokeMethod(rows, "insertItem", Q_ARG(int, 2),
                                          Q_ARG(QQuickItem *, taken)));
        QCOMPARE(menuWords(rows), (QStringList{"&Compact", "&Two Lines", "&Rich"}));
        // What the changes left to be deleted later, deleted now: the checks below could otherwise
        // pass before it is, and pass on what it does as it goes.
        QCoreApplication::sendPostedEvents(nullptr, QEvent::DeferredDelete);
        w.click(w.barEntry(2));
        QTRY_VERIFY(view->property("opened").toBool());
        QQuickItem *opens = subMenuItem(view, rows);
        QVERIFY(opens);
        w.click(opens);
        QTRY_VERIFY2(rows->property("opened").toBool(), qPrintable(menusMet(w)));
        const QStringList choices = {"rowsCompact", "rowsTwoLines", "rowsRich"};
        QStringList met;
        QStringList wrong;
        QTRY_VERIFY2((wrong = checksWrong(rows, choices, met)).isEmpty(),
                     qPrintable(wrong.join(" | ")));
        QCOMPARE(met, choices);
        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(!rows->property("visible").toBool());
        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(!view->property("visible").toBool());
    }

    // WholeMenu draws its radio only where the style draws a check box: a style whose box says by
    // elementType that it draws a radio, as KDE's style's does on a choice of several, keeps its
    // own. And the radio turns light while its item is pressed, as Basic's check box and radio
    // button do, and back to the base once it is not.
    void aWholeMenuLeavesAStylesOwnRadioAndShadesItsOwnWhilePressed() {
        QQmlEngine engine;
        QQmlComponent component(&engine);
        component.setData(QByteArrayLiteral(R"(
import QtQuick
import QtQuick.Controls
import Subcheck

Window {
    width: 300
    height: 300

    ActionGroup {
        id: choices
    }
    WholeMenu {
        objectName: "menu"
        popupType: Popup.Item

        MenuItem {
            action: Action {
                text: "Own"
                checkable: true
                ActionGroup.group: choices
            }
            // A box that says it draws a radio, as KDE's style's says.
            indicator: Rectangle {
                property string elementType: "radiobutton"

                implicitWidth: 14
                implicitHeight: 14
            }
        }
        MenuItem {
            // Two colours told apart, which a style's light and base need not be.
            palette.light: "#c0c0c0"
            palette.base: "#ffffff"
            action: Action {
                text: "Pressed"
                checkable: true
                checked: true
                ActionGroup.group: choices
            }
        }
    }
}
)"),
                          QUrl(QStringLiteral("radios.qml")));
        const std::unique_ptr<QObject> made(component.create());
        auto *window = qobject_cast<QQuickWindow *>(made.get());
        QVERIFY2(window, qPrintable(component.errorString()));
        window->show();
        QVERIFY(QTest::qWaitForWindowExposed(window));
        QObject *menu = window->findChild<QObject *>("menu");
        QVERIFY(menu);
        QVERIFY(QMetaObject::invokeMethod(menu, "open"));
        QTRY_VERIFY(menu->property("opened").toBool());
        QQuickItem *own = nullptr;
        QQuickItem *pressed = nullptr;
        QVERIFY(QMetaObject::invokeMethod(menu, "itemAt", Q_RETURN_ARG(QQuickItem *, own),
                                          Q_ARG(int, 0)));
        QVERIFY(QMetaObject::invokeMethod(menu, "itemAt", Q_RETURN_ARG(QQuickItem *, pressed),
                                          Q_ARG(int, 1)));
        QVERIFY(own && pressed);

        auto *ownBox = own->property("indicator").value<QQuickItem *>();
        QVERIFY(ownBox);
        QTRY_VERIFY(pressed->isVisible());
        QVERIFY(ownBox->isVisible());
        QQuickItem *notOurs = radioOf(own);
        QVERIFY(!notOurs || !notOurs->isVisible());

        QQuickItem *radio = radioOf(pressed);
        QVERIFY(radio && radio->isVisible());
        auto *colours = pressed->property("palette").value<QObject *>();
        QVERIFY(colours);
        const auto light = colours->property("light").value<QColor>();
        const auto base = colours->property("base").value<QColor>();
        QVERIFY(light != base);
        QCOMPARE(radio->property("color").value<QColor>(), base);
        const QPoint at =
            pressed->mapToScene(QPointF(pressed->width() / 2, pressed->height() / 2)).toPoint();
        QTest::mousePress(window, Qt::LeftButton, {}, at);
        QTRY_VERIFY(pressed->property("down").toBool());
        QCOMPARE(radio->property("color").value<QColor>(), light);
        QTest::mouseRelease(window, Qt::LeftButton, {}, at);
        QTRY_VERIFY(!pressed->property("down").toBool());
        QCOMPARE(radio->property("color").value<QColor>(), base);
    }

    // A choice of several is autoExclusive, so that a style that loads its own radio for such an
    // item draws it, as KDE's Breeze does: here a box that, as Breeze's, is a Loader at the item's
    // corner, which loads a radio for an autoExclusive item and a check box for any other, and
    // unloads its box while hidden. WholeMenu leaves that box shown and draws no radio of its own,
    // and an item that is no choice keeps the check box. A click on the other choice checks it
    // alone, as does a click on the choice checked already.
    void aWholeMenuLeavesTheRadioToAStyleThatLoadsItsBox() {
        QQmlEngine engine;
        QQmlComponent component(&engine);
        component.setData(QByteArrayLiteral(R"(
import QtQuick
import QtQuick.Controls
import Subcheck

Window {
    width: 300
    height: 300

    ActionGroup {
        id: choices
    }
    Component {
        id: styleRadio

        Rectangle {
            objectName: "styleRadio"
            implicitWidth: 14
            implicitHeight: 14
        }
    }
    Component {
        id: styleCheck

        Rectangle {
            objectName: "styleCheck"
            implicitWidth: 14
            implicitHeight: 14
        }
    }
    WholeMenu {
        objectName: "menu"
        popupType: Popup.Item

        delegate: MenuItem {
            id: drawn

            indicator: Loader {
                active: visible
                sourceComponent: drawn.autoExclusive ? styleRadio : styleCheck
            }
        }

        Action {
            objectName: "first"
            text: "First"
            checkable: true
            checked: true
            ActionGroup.group: choices
        }
        Action {
            objectName: "second"
            text: "Second"
            checkable: true
            ActionGroup.group: choices
        }
        Action {
            objectName: "alone"
            text: "Alone"
            checkable: true
        }
    }
}
)"),
                          QUrl(QStringLiteral("loaded-radios.qml")));
        const std::unique_ptr<QObject> made(component.create());
        auto *window = qobject_cast<QQuickWindow *>(made.get());
        QVERIFY2(window, qPrintable(component.errorString()));
        window->show();
        QVERIFY(QTest::qWaitForWindowExposed(window));
        QObject *menu = window->findChild<QObject *>("menu");
        QObject *first = window->findChild<QObject *>("first");
        QObject *second = window->findChild<QObject *>("second");
        QObject *alone = window->findChild<QObject *>("alone");
        QVERIFY(menu && first && second && alone);
        QVERIFY(QMetaObject::invokeMethod(menu, "open"));
        QTRY_VERIFY(menu->property("opened").toBool());
        for (const auto &[action, loads] :
             {std::pair{first, "styleRadio"}, std::pair{second, "styleRadio"},
              std::pair{alone, "styleCheck"}}) {
            const QString name = action->objectName();
            QQuickItem *item = actionItem(menu, action);
            QVERIFY2(item, qPrintable(name));
            QTRY_VERIFY2(item->isVisible(), qPrintable(name));
            QCOMPARE(item->property("autoExclusive").toBool(), action != alone);
            auto *box = item->property("indicator").value<QQuickItem *>();
            QVERIFY2(box && box->inherits("QQuickLoader"), qPrintable(name));
            QVERIFY2(box->isVisible(), qPrintable(name));
            auto *loaded = box->property("item").value<QObject *>();
            QVERIFY2(loaded, qPrintable(name));
            QCOMPARE(loaded->objectName(), QLatin1String(loads));
            QQuickItem *radio = radioOf(item);
            QVERIFY2(!radio || !radio->isVisible(), qPrintable(name));
        }
        // The choices checked, by their actions' names.
        const auto checked = [first, second] {
            QStringList names;
            for (QObject *each : {first, second}) {
                if (each->property("checked").toBool()) {
                    names << each->objectName();
                }
            }
            return names;
        };
        for (QObject *click : {second, second, first}) {
            if (!menu->property("opened").toBool()) {
                QTRY_VERIFY(!menu->property("visible").toBool());
                QVERIFY(QMetaObject::invokeMethod(menu, "open"));
                QTRY_VERIFY(menu->property("opened").toBool());
            }
            QQuickItem *item = actionItem(menu, click);
            QVERIFY(item);
            QTest::mouseClick(
                window, Qt::LeftButton, {},
                item->mapToScene(QPointF(item->width() / 2, item->height() / 2)).toPoint());
            QTRY_VERIFY(!menu->property("visible").toBool());
            QCOMPARE(checked(), QStringList{click->objectName()});
        }
    }

    // Return is named by its symbol, ⏎, wherever Qt names it for a person, Shift+Return as
    // Shift+⏎, so that the word beside a menu item's words does not read as more of them; the
    // keypad's Enter keeps its name, and the window's "Return" still names the key. A menu measures
    // the symbol: the Finding menu's Show Each Episode asks room for it. macOS names these keys by
    // symbols of its own.
    void returnIsNamedByItsSymbol() {
#ifdef Q_OS_MACOS
        const QString symbol = QStringLiteral("↵");
        const QString shifted = QStringLiteral("⇧↵");
        const QString enter = QStringLiteral("⌤");
#else
        const QString symbol = QStringLiteral("⏎");
        const QString shifted = QStringLiteral("Shift+⏎");
        const QString enter = QStringLiteral("Enter");
#endif
        QCOMPARE(QKeySequence(Qt::Key_Return).toString(QKeySequence::NativeText), symbol);
        QCOMPARE(QKeySequence(Qt::SHIFT | Qt::Key_Return).toString(QKeySequence::NativeText),
                 shifted);
        QCOMPARE(QKeySequence(Qt::Key_Enter).toString(QKeySequence::NativeText), enter);
        QCOMPARE(QKeySequence(Qt::Key_Return).toString(QKeySequence::PortableText), "Return");
        QCOMPARE(QKeySequence(QStringLiteral("Return")), QKeySequence(Qt::Key_Return));
        QCOMPARE(QKeySequence(QStringLiteral("Shift+Return")),
                 QKeySequence(Qt::SHIFT | Qt::Key_Return));

        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QObject *finding = w.menu("F&inding");
        QObject *show = w.find("showEachEpisode");
        QVERIFY(finding && show);
        // WholeMenu's measures, one for each item, in the menu's order.
        auto *needs =
            finding->findChild<QObject *>(QStringLiteral("itemNeeds"), Qt::FindDirectChildrenOnly);
        QVERIFY(needs);
        QObject *need = nullptr;
        const int count = finding->property("count").toInt();
        for (int i = 0; i < count; ++i) {
            QQuickItem *each = nullptr;
            QMetaObject::invokeMethod(finding, "itemAt", Q_RETURN_ARG(QQuickItem *, each),
                                      Q_ARG(int, i));
            if (each && each->property("action").value<QObject *>() == show) {
                QMetaObject::invokeMethod(needs, "objectAt", Q_RETURN_ARG(QObject *, need),
                                          Q_ARG(int, i));
            }
        }
        QVERIFY(need);
        QCOMPARE(need->property("text").toString(), symbol);
        QCOMPARE(need->property("advanceWidth").toReal(),
                 QFontMetricsF(need->property("font").value<QFont>()).horizontalAdvance(symbol));
    }

    void aRightClickMenuOpensWhereTheClickWas_data() {
        QTest::addColumn<QString>("where");
        for (const char *where : {"a Two Lines row", "a Compact row", "a Rich row",
                                  "a row's triangle", "the finding in the details"}) {
            QTest::newRow(where) << QString::fromLatin1(where);
        }
    }
    // The menu opens at the click, whatever the pointer's position on the screen is: Wayland gives
    // a window none. Offscreen goes by the menu's place in its parent, but Wayland places a menu Qt
    // draws in a popup window of its own by the rect waylandAnchor gives, its parent's: so the menu
    // opens from an item a pixel square at the click, never from one of the window's parts. The
    // click is a quarter across and a third down the part, the triangle's the middle of it, so that
    // no part's middle is the point.
    void aRightClickMenuOpensWhereTheClickWas() {
        QFETCH(QString, where);
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        const bool compact = where == "a Compact row";
        w.settings.setRowStyle(compact ? "compact" : where == "a Rich row" ? "rich" : "twoLines");
        QTRY_VERIFY(w.delegate(1));
        QObject *menu = w.find("rowMenu");
        QVERIFY(menu);
        QQuickItem *of = nullptr;
        QPoint at;
        if (where == "the finding in the details") {
            QTest::keyClick(w.window, Qt::Key_J);
            QTRY_COMPARE(w.bridge.selected(), 1);
            of = w.item("nowBlock");
            QTRY_VERIFY(of->isVisible());
            QVERIFY(inDetailsView(w, of));
        } else if (where == "a row's triangle") {
            of = Shown::item(w.delegate(0), "rowDisclosure");
            QVERIFY(of);
            at = w.middle(of);
        } else {
            of = w.delegate(1);
        }
        if (at.isNull()) {
            at = of->mapToScene(QPointF(of->width() / 4, of->height() / 3)).toPoint();
        }
        QCursor::setPos(w.window->mapToGlobal(QPoint(5, w.window->height() - 5)));
        QTest::mouseClick(w.window, Qt::RightButton, {}, at);
        QTRY_VERIFY(menu->property("opened").toBool());
        auto *parent = menu->property("parent").value<QQuickItem *>();
        QVERIFY(parent);
        QVERIFY(parent != w.window->property("contentItem").value<QQuickItem *>());
        QCOMPARE(parent->size(), QSizeF(1, 1));
        QCOMPARE(parent->mapToScene(QPointF(0, 0)), QPointF(at));
        QCOMPARE(waylandAnchor(menu), QRect(at, QSize(1, 1)));
        const QPointF opened =
            parent->mapToScene(QPointF(menu->property("x").toReal(), menu->property("y").toReal()));
        QVERIFY2(qAbs(opened.x() - at.x()) <= 3 && qAbs(opened.y() - at.y()) <= 3,
                 qPrintable(QStringLiteral("opened at %1,%2 for a click at %3,%4")
                                .arg(opened.x())
                                .arg(opened.y())
                                .arg(at.x())
                                .arg(at.y())));
        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(!menu->property("visible").toBool());
    }

    // A right-click on a row selects it, as a click does, then opens the row's menu over it: the
    // Finding menu's items that act on a finding, Copy Subtitle Line, Show File in Folder, and
    // Check Episode Again…, in each row style.
    void aRightClickSelectsTheRowThenOpensItsMenu() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QObject *menu = w.find("rowMenu");
        QVERIFY(menu);
        const QStringList words = {"&Accept",
                                   "&Reject",
                                   "&Edit Wording…",
                                   "&Back to Undecided",
                                   "-",
                                   "Show in &Video",
                                   "&Show Each Episode",
                                   "-",
                                   "&Copy Subtitle Line",
                                   "Show &File in Folder",
                                   "-",
                                   "Check Episode A&gain…"};
        for (const char *style : {"twoLines", "compact", "rich"}) {
            w.settings.setRowStyle(style);
            QTRY_COMPARE(drawnStyles(w), (QStringList{style, style}));
            QTRY_VERIFY(w.delegate(1));
            const QString select = selecting(w, 1);
            const qsizetype from = w.bridge.sent.size();
            w.rightClick(w.delegate(1));
            QVERIFY2(w.since(from) == QStringList{select},
                     qPrintable(QString::fromLatin1(style) + ": " + w.since(from).join(" | ")));
            QTRY_VERIFY2(menu->property("opened").toBool(), style);
            QCOMPARE(menuWords(menu), words);
            QQuickItem *recheck = rowMenuItem(w, "rowRecheck");
            QVERIFY(recheck && recheck->property("enabled").toBool());
            QTest::keyClick(w.window, Qt::Key_Escape);
            QTRY_VERIFY2(!menu->property("visible").toBool(), style);
            QCOMPARE(w.since(from), QStringList{select});
            QTRY_COMPARE(w.bridge.selected(), 1);
        }
        // The triangle's clicks are its own, but not a right-click, which is the row's.
        QQuickItem *triangle = Shown::item(w.delegate(0), "rowDisclosure");
        QVERIFY(triangle && triangle->isVisible() && triangle->opacity() > 0);
        const QString select = selecting(w, 0);
        const qsizetype from = w.bridge.sent.size();
        w.rightClick(triangle);
        QCOMPARE(w.since(from), QStringList{select});
        QTRY_VERIFY(menu->property("opened").toBool());
        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(!menu->property("visible").toBool());
        QCOMPARE(w.rows(), 2);
    }

    // Each item of a row's menu, chosen on a fresh right-click of row 0, does what its item of the
    // bar's menus does, after the right-click's Select; and the menu closes once one is chosen.
    // Back to Undecided comes after Reject, which moves review on to row 1, so that it takes the
    // row clicked, not the one review had selected before the click.
    void eachRightClickItemDoesWhatItsMenuItemDoes() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QObject *menu = w.find("rowMenu");
        QVERIFY(menu);
        const QString line = text(w.bridge.findings()->at(0)->original);
        const QString file = text(w.bridge.findings()->at(0)->file);
        const QString toggleRow0 = toggling(w, 0);
        QGuiApplication::clipboard()->clear();
        // What each item sends after the Select, and what the test then checks, or does to leave
        // the run as found.
        const std::vector<std::tuple<const char *, QStringList, std::function<void()>>> items = {
            {"rowAccept",
             {"Accept"},
             [&w] {
                 QTRY_COMPARE(w.decision(0), "Accepted");
                 w.bridge.undo();
                 QTRY_COMPARE(w.decision(0), "To review");
             }},
            {"rowReject",
             {"Reject"},
             [&w] {
                 QTRY_COMPARE(w.decision(0), "Rejected");
                 QTRY_COMPARE(w.bridge.selected(), 1);
             }},
            {"rowClear",
             {"Clear"},
             [&w] {
                 QTRY_COMPARE(w.decision(0), "To review");
                 w.bridge.undo();
                 QTRY_COMPARE(w.decision(0), "Rejected");
                 w.bridge.undo();
                 QTRY_COMPARE(w.decision(0), "To review");
             }},
            {"rowPlay", {"Play"}, [] {}},
            {"rowShowEachEpisode", {toggleRow0}, [&w] { QTRY_COMPARE(w.rows(), 4); }},
            {"rowEdit",
             {"Edit"},
             [&w] {
                 QTRY_VERIFY(w.bridge.editing());
                 QQuickItem *cancel = w.item("cancelButton");
                 QTRY_VERIFY(cancel && cancel->isVisible());
                 const qsizetype from = w.bridge.sent.size();
                 w.click(cancel);
                 QCOMPARE(w.since(from), QStringList{"CancelEdit"});
                 QTRY_VERIFY(!w.bridge.editing());
             }},
            {"rowCopy", {}, [line] { QCOMPARE(QGuiApplication::clipboard()->text(), line); }},
            {"rowShowInFolder", {}, [&w, file] { QCOMPARE(w.bridge.revealed, QStringList{file}); }},
        };
        for (const auto &[name, actions, then] : items) {
            QTRY_VERIFY(w.delegate(0));
            const QString select = selecting(w, 0);
            const qsizetype from = w.bridge.sent.size();
            w.rightClick(w.delegate(0));
            QTRY_VERIFY2(menu->property("opened").toBool(), name);
            QQuickItem *item = rowMenuItem(w, name);
            QVERIFY2(item, name);
            QTRY_VERIFY2(item->property("enabled").toBool(), name);
            w.click(item);
            QTRY_VERIFY2(!menu->property("visible").toBool(), name);
            QTRY_VERIFY2(w.since(from) == QStringList{select} + actions,
                         qPrintable(QString::fromLatin1(name) + ": " + w.since(from).join(" | ")));
            then();
            if (QTest::currentTestFailed()) {
                return;
            }
        }
    }

    // While a row's menu is open the keys are its own, as an open menu of the bar has them: a
    // letter that is a shortcut elsewhere and no item's here does nothing; one an item underlines
    // chooses that item; and Esc closes the menu. Closed, each key is the window's again.
    void anOpenRowMenuHasTheKeys() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QObject *menu = w.find("rowMenu");
        QVERIFY(menu);
        // Qt has no mnemonics on Apple platforms, so there a letter chooses no item: it still stays
        // with the menu, and no shortcut fires.
#ifdef Q_OS_MACOS
        const QStringList chosen;
#else
        const QStringList chosen{"Accept"};
#endif
        QTRY_VERIFY(w.delegate(0));
        w.rightClick(w.delegate(0));
        QTRY_VERIFY(menu->property("opened").toBool());
        qsizetype from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_X);
        QVERIFY(menu->property("visible").toBool());
        QCOMPARE(w.since(from), QStringList());
        QTest::keyClick(w.window, Qt::Key_A);
        QTRY_COMPARE(w.since(from), chosen);
        if (!chosen.isEmpty()) {
            QTRY_VERIFY(!menu->property("visible").toBool());
            QTRY_COMPARE(w.decision(0), "Accepted");
            w.bridge.undo();
            QTRY_COMPARE(w.decision(0), "To review");
            w.rightClick(w.delegate(0));
            QTRY_VERIFY(menu->property("opened").toBool());
            from = w.bridge.sent.size();
        }
        QVERIFY(menu->property("visible").toBool());
        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(!menu->property("visible").toBool());
        QCOMPARE(w.since(from), QStringList());
        QTest::keyClick(w.window, Qt::Key_X);
        QCOMPARE(w.last(), "Clear");
    }

    // A timing row's menu greys what a timing fix cannot take, Edit Wording… and Copy Subtitle
    // Line, and offers the rest, Show Each Episode among them, as the row is one of several.
    void aTimingRowsMenuGreysWhatItCannotTake() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QObject *menu = w.find("rowMenu");
        QVERIFY(menu);
        // A timing row of three made up in the selected row's place, drawn as review's next change
        // would. Review is held, as the right-click's Select names an entry review never sent.
        const int at = w.bridge.selected();
        subcheck_ffi::EntryView timing =
            rowOfTwelve(subcheck_ffi::EntryKey(subcheck_ffi::EntryKey::kRow{{500}}));
        timing.shown = 3;
        timing.total = 3;
        timing.check = subcheck_ffi::Check::kTiming;
        timing.editable = false;
        QVERIFY(w.bridge.findings()->apply(
            subcheck_ffi::Splice{static_cast<uint64_t>(at), 1, {timing}}));
        emit w.bridge.summaryChanged();
        w.bridge.holding = true;
        QTRY_VERIFY(w.delegate(at));
        w.rightClick(w.delegate(at));
        QTRY_VERIFY(menu->property("opened").toBool());
        const auto enabled = [&w](const char *name) {
            QQuickItem *item = rowMenuItem(w, name);
            return item && item->property("enabled").toBool();
        };
        QVERIFY(!enabled("rowEdit"));
        QVERIFY(!enabled("rowCopy"));
        for (const char *name : {"rowAccept", "rowReject", "rowClear", "rowPlay",
                                 "rowShowEachEpisode", "rowShowInFolder", "rowRecheck"}) {
            QVERIFY2(enabled(name), name);
        }
        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(!menu->property("visible").toBool());
    }

    // Copy Subtitle Line follows the clicked entry by stable EntryKey across splices while the
    // menu is open: inserting a timing row ahead of the text row keeps Copy Subtitle Line enabled
    // on the text row, while removing the clicked entry disables the menu's items. Review is held,
    // and its changes stood in for, as the timing row is made up.
    void theRowMenusCopyFollowsTheEntryAtItsRow() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QObject *menu = w.find("rowMenu");
        QVERIFY(menu);
        subcheck_ffi::EntryView timing =
            rowOfTwelve(subcheck_ffi::EntryKey(subcheck_ffi::EntryKey::kRow{{500}}));
        timing.check = subcheck_ffi::Check::kTiming;
        timing.editable = false;
        // Review's change at row 1, drawn as review's would be.
        const auto change = [&w](uint64_t removed, std::vector<subcheck_ffi::EntryView> inserted) {
            const bool applied =
                w.bridge.findings()->apply(subcheck_ffi::Splice{1, removed, std::move(inserted)});
            emit w.bridge.summaryChanged();
            return applied;
        };
        const auto copyEnabled = [&w] {
            QQuickItem *item = rowMenuItem(w, "rowCopy");
            return item && item->property("enabled").toBool();
        };
        QVERIFY(change(0, {timing}));
        QCOMPARE(w.rows(), 3);
        w.bridge.holding = true;
        QTRY_VERIFY(w.delegate(1));
        w.rightClick(w.delegate(1));
        QTRY_VERIFY(menu->property("opened").toBool());
        QVERIFY(!copyEnabled());
        // Clicked timing row removed while the menu is open: menu target disappears cleanly.
        QVERIFY(change(1, {}));
        QCOMPARE(w.rows(), 2);
        QVERIFY(!w.bridge.rowMenuValid());
        QVERIFY(!copyEnabled());
        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(!menu->property("visible").toBool());

        // Right-click the text row at row 1, then insert the timing row ahead of it at row 1: the
        // menu still targets the text row by EntryKey so Copy Subtitle Line remains enabled.
        QTRY_VERIFY(w.delegate(1));
        w.rightClick(w.delegate(1));
        QTRY_VERIFY(menu->property("opened").toBool());
        QVERIFY(copyEnabled());
        QVERIFY(change(0, {timing}));
        QCOMPARE(w.rows(), 3);
        QVERIFY(w.bridge.rowMenuValid());
        QVERIFY(copyEnabled());
        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(!menu->property("visible").toBool());
    }

    // Copy Subtitle Line and Show File in Folder take the row right-clicked at once, though review
    // has not answered the right-click's Select, as while a job runs, and the selection stays where
    // review has it. The row is row 1's member in the second episode, whose line and file are both
    // unlike row 0's: rows 0 and 1 are both the first episode's.
    void copyAndShowFileInFolderReadTheClickedRowAtOnce() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QObject *menu = w.find("rowMenu");
        QVERIFY(menu);
        w.bridge.toggleRow(1);
        QTRY_COMPARE(w.rows(), 4);
        QTRY_COMPARE(w.bridge.selected(), 1);
        w.bridge.select(0);
        QTRY_COMPARE(w.bridge.selected(), 0);
        const subcheck_ffi::EntryView *clicked = w.bridge.findings()->at(3);
        const subcheck_ffi::EntryView *selected = w.bridge.findings()->at(0);
        QVERIFY(clicked && selected);
        QVERIFY(clicked->original != selected->original);
        QVERIFY(clicked->file != selected->file);
        const QString line = text(clicked->original);
        const QString file = text(clicked->file);
        const QString select = selecting(w, 3);
        w.bridge.holding = true;
        QGuiApplication::clipboard()->clear();
        const qsizetype from = w.bridge.sent.size();

        QTRY_VERIFY(w.delegate(3));
        w.rightClick(w.delegate(3));
        QTRY_VERIFY(menu->property("opened").toBool());
        w.click(rowMenuItem(w, "rowShowInFolder"));
        QTRY_VERIFY(!menu->property("visible").toBool());
        QCOMPARE(w.bridge.revealed, QStringList{file});
        QCOMPARE(w.bridge.selected(), 0);

        w.rightClick(w.delegate(3));
        QTRY_VERIFY(menu->property("opened").toBool());
        w.click(rowMenuItem(w, "rowCopy"));
        QTRY_VERIFY(!menu->property("visible").toBool());
        QCOMPARE(QGuiApplication::clipboard()->text(), line);
        QCOMPARE(w.bridge.selected(), 0);
        QCOMPARE(w.since(from), (QStringList{select, select}));
    }

    // A right-click on the finding in the details panel opens the menu of its row via openRowMenu,
    // sending Select for that row so keyed menu actions track it consistently. A greyed episode's
    // log in the finding's place has no menu.
    void aRightClickOnTheDetailsOpensTheMenuForTheFindingShown() {
        Shown w({clean(), media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QObject *menu = w.find("rowMenu");
        QVERIFY(menu);
        QTest::keyClick(w.window, Qt::Key_J);
        QTRY_COMPARE(w.bridge.selected(), 1);
        QQuickItem *now = w.item("nowBlock");
        QTRY_VERIFY(now->isVisible());
        QVERIFY(inDetailsView(w, now));
        const QString select1 = selecting(w, 1);
        qsizetype from = w.bridge.sent.size();
        w.rightClick(now);
        QTRY_VERIFY(menu->property("opened").toBool());
        QCOMPARE(w.since(from), QStringList{select1});
        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(!menu->property("visible").toBool());

        QTRY_VERIFY(w.item("episode0"));
        w.click(w.item("episode0"));
        QTRY_VERIFY(w.bridge.showingEpisode());
        QQuickItem *heading = w.item("episodeLogHeading");
        QTRY_VERIFY(heading->isVisible());
        QTRY_VERIFY(inDetailsView(w, heading));
        from = w.bridge.sent.size();
        w.rightClick(heading);
        QVERIFY(!menu->property("visible").toBool());
        QCOMPARE(w.since(from), QStringList());
    }

    // The window's Close and Quit, from their menu.
    void theFileMenusItemsQuit() {
        for (const char *name : {"close", "quit"}) {
            Shown w({media()});
            QSignalSpy finished(&w.bridge, &SessionBridge::finished);
            QVERIFY(w.start());
            QTRY_COMPARE(w.rows(), 2);
            QVERIFY(QMetaObject::invokeMethod(w.find(name), "trigger"));
            QCOMPARE(w.bridge.sent, (QStringList{"SetFollowing on", "Interrupt"}));
            QTRY_COMPARE(finished.count(), 1);
        }
    }

    // The sidebar: a review opens its folder, a filter is set, an episode selected and then its
    // first finding; Check a Folder… opens its dialog and Escape dismisses it cleanly. A click
    // takes no keys from the window, so a key after it still sends its action.
    void theSidebarsEntriesAskReviewAndLeaveTheKeysWorking() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        const QString folder = QString::fromStdString(media());
        const QString clean = QFileInfo(folder).path() + "/clean";
        // A list makes its entries when it next lays itself out, which can come after the rows.
        QTRY_VERIFY(w.item("review0") && w.item("episode1"));
        QQuickItem *review = w.item("review0");
        QQuickItem *filter = w.item("filter2");
        QQuickItem *episode = w.item("episode1");
        QQuickItem *check = w.item("checkAFolder");
        QObject *checkDialog = w.find("checkFolderDialog");
        QVERIFY(review && filter && episode && check && checkDialog);
        QCOMPARE(review->property("text").toString(), "clean");
        QVERIFY(check->isEnabled());
        w.click(check);
        QTRY_VERIFY(checkDialog->property("opened").toBool());
        QQuickItem *cancelBtn = popupDialogItem(w, "checkFolderDialog", "checkFolderCancel");
        QVERIFY(cancelBtn);
        QTest::keyClick(cancelBtn->window(), Qt::Key_Escape);
        QTRY_VERIFY(!checkDialog->property("visible").toBool());
        w.window->requestActivate();
        QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));
        QCOMPARE(w.bridge.sent, QStringList{"SetFollowing on"});

        w.click(episode);
        QCOMPARE(w.bridge.sent,
                 (QStringList{"SetFollowing on", "SelectFile " + folder + "/typos - E02.mkv",
                              "ShowFileFindings"}));
        QTRY_COMPARE(w.bridge.episodeName(), "E02");
        QTest::keyClick(w.window, Qt::Key_J);
        QCOMPARE(w.last(), "Move 1");

        w.click(filter);
        QCOMPARE(w.last(), "SetFilter Accepted");
        QTRY_COMPARE(w.rows(), 0);
        QTest::keyClick(w.window, Qt::Key_F);
        QCOMPARE(w.last(), "SetFilter Rejected");

        w.click(review);
        QCOMPARE(w.last(), "OpenFolder " + clean);
        QTRY_COMPARE(w.bridge.title(), "clean");
        QTRY_VERIFY(w.item("review0") && w.item("review0")->property("highlighted").toBool());
        QTest::keyClick(w.window, Qt::Key_K);
        QCOMPARE(w.last(), "Move -1");
    }

    // Each entry of each of the sidebar's lists asks for its own row, says what review says of
    // that row, and is marked while it is the one shown.
    void eachSidebarEntryIsItsOwnRow() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QTRY_VERIFY(w.item("review1") && w.item("episode1"));
        const auto entry = [&w](const char *list, int row) {
            return w.item(qPrintable(QStringLiteral("%1%2").arg(list).arg(row)));
        };
        const auto marked = [&entry](const char *list, int row) {
            return entry(list, row)->property("highlighted").toBool();
        };

        FiltersModel *filters = w.bridge.filters();
        const QStringList names = {"All", "Pending", "Accepted", "Rejected"};
        QCOMPARE(qsizetype(filters->rowCount()), names.size());
        for (const int row : {1, 2, 3, 0}) {
            const QVariant count = filters->data(filters->index(row), FiltersModel::CountRole);
            QCOMPARE(Shown::text(entry("filter", row), "entrySide"), count.toString());
            w.click(entry("filter", row));
            QCOMPARE(w.last(), "SetFilter " + names[row]);
            QTRY_VERIFY(marked("filter", row));
            QVERIFY(!marked("filter", (row + 1) % 4));
        }
        QCOMPARE(Shown::text(entry("filter", 0), "entrySide"), "4");
        QTRY_COMPARE(w.rows(), 2);
        QTRY_VERIFY(entry("episode", 1));

        EpisodeOrder *files = w.bridge.episodes();
        QCOMPARE(files->rowCount(), 2);
        QTRY_VERIFY(marked("episode", 0));
        QVERIFY(!marked("episode", 1));
        for (const int row : {1, 0}) {
            const QModelIndex at = files->index(row, 0);
            const QString stage = files->data(at, EpisodesModel::StageRole).toString();
            QVERIFY(!stage.isEmpty());
            QCOMPARE(Shown::text(entry("episode", row), "entrySide"), stage);
            const QString path = files->data(at, EpisodesModel::PathRole).toString();
            const qsizetype from = w.bridge.sent.size();
            w.click(entry("episode", row));
            QCOMPARE(w.since(from), (QStringList{"SelectFile " + path, "ShowFileFindings"}));
            QTRY_COMPARE(w.bridge.episodeName(),
                         files->data(at, EpisodesModel::LabelRole).toString());
            QTRY_VERIFY(marked("episode", row));
            QVERIFY(!marked("episode", 1 - row));
        }

        FoldersModel *folders = w.bridge.folders();
        QCOMPARE(folders->rowCount(), 2);
        QTRY_VERIFY(marked("review", 1));
        QVERIFY(!marked("review", 0));
        for (const int row : {0, 1}) {
            const QModelIndex at = folders->index(row);
            const QString path = folders->data(at, FoldersModel::PathRole).toString();
            const int count = folders->data(at, FoldersModel::CountRole).toInt();
            QCOMPARE(Shown::text(entry("review", row), "entrySide"),
                     count > 0 ? QString::number(count) : QString());
            w.click(entry("review", row));
            QCOMPARE(w.last(), "OpenFolder " + path);
            QTRY_COMPARE(w.bridge.title(), folders->data(at, FoldersModel::NameRole).toString());
            QTRY_VERIFY(entry("review", row) && marked("review", row));
            QVERIFY(!marked("review", 1 - row));
        }
    }

    // View ▸ Episodes Without Findings Last lists the episodes the check found nothing in after the
    // rest, and keeps the choice; a click on an entry then opens the episode it shows, not the one
    // review has at that row, and N and P still step through review's own order.
    void theViewMenuPutsEpisodesWithoutFindingsLastAndAClickOpensTheRowUnderIt() {
        Shown w({clean(), media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        EpisodeOrder *episodes = w.bridge.episodes();
        QTRY_COMPARE(episodes->rowCount(), 3);
        const auto paths = [episodes] {
            QStringList each;
            for (int row = 0; row < episodes->rowCount(); ++row) {
                each << episodes->data(episodes->index(row, 0), EpisodesModel::PathRole).toString();
            }
            return each;
        };
        const auto drawn = [&w] {
            QStringList labels;
            for (const char *name : {"episode0", "episode1", "episode2"}) {
                QQuickItem *entry = w.item(name);
                labels << (entry ? entry->property("text").toString() : QString());
            }
            return labels;
        };
        // Review lists the folder with no findings first, as its path sorts first.
        const QString folder = QString::fromStdString(media());
        const QString none = QString::fromStdString(clean()) + "/typos.mkv";
        const QString e01 = folder + "/typos - E01.mkv";
        const QString e02 = folder + "/typos - E02.mkv";
        QCOMPARE(paths(), (QStringList{none, e01, e02}));
        const QString noneLabel =
            episodes->data(episodes->index(0, 0), EpisodesModel::LabelRole).toString();
        QTRY_COMPARE(drawn(), (QStringList{noneLabel, "E01", "E02"}));

        QObject *last = w.find("noFindingsLast");
        QVERIFY(last);
        QCOMPARE(last->property("text").toString(), "&Episodes Without Findings Last");
        QVERIFY(!last->property("checked").toBool());
        QVERIFY(!w.settings.noFindingsLast());
        QVERIFY(QMetaObject::invokeMethod(last, "trigger"));
        QVERIFY(last->property("checked").toBool());
        QVERIFY(w.settings.noFindingsLast());
        QVERIFY(episodes->noFindingsLast());
        QCOMPARE(paths(), (QStringList{e01, e02, none}));
        QTRY_COMPARE(drawn(), (QStringList{"E01", "E02", noneLabel}));
        // The greyed entry says why wherever it is listed, in the disabled colour alone: the word
        // is the one sign of the grey that is not a colour, so it is not dimmed as other words are.
        QCOMPARE(Shown::text(w.item("episode2"), "entrySide"), "No findings");
        QQuickItem *greyedWord = Shown::item(w.item("episode2"), "entrySide");
        QQuickItem *word = Shown::item(w.item("episode0"), "entrySide");
        QVERIFY(greyedWord && word);
        QCOMPARE(greyedWord->opacity(), 1.0);
        QCOMPARE(word->opacity(), 0.7);

        const qsizetype from = w.bridge.sent.size();
        w.click(w.item("episode0"));
        QCOMPARE(w.since(from), (QStringList{"SelectFile " + e01, "ShowFileFindings"}));
        QTRY_COMPARE(w.bridge.episodeName(), "E01");
        QTRY_VERIFY(w.item("episode0")->property("highlighted").toBool());
        QVERIFY(!w.item("episode2")->property("highlighted").toBool());
        // The greyed entry, last now, opens its own file too, which has no finding to go to.
        const qsizetype quiet = w.bridge.sent.size();
        w.click(w.item("episode2"));
        QCOMPARE(w.since(quiet), QStringList{"SelectFile " + none});
        QTRY_COMPARE(w.bridge.episodeName(), noneLabel);
        QTRY_VERIFY(w.item("episode2")->property("highlighted").toBool());
        QVERIFY(!w.item("episode0")->property("highlighted").toBool());

        QTest::keyClick(w.window, Qt::Key_N);
        QCOMPARE(w.last(), "NextFile");
        QTest::keyClick(w.window, Qt::Key_P);
        QCOMPARE(w.last(), "PreviousFile");
    }

    // View ▸ Episodes Without Findings Last, on and then off again, keeps the marked episode in
    // view at its row in the new order, which the list would otherwise not scroll to. The episodes
    // are made up, in a window whose review is not started, at the least height, where the list
    // shows fewer than ten: the marked episode's two rows are twenty apart, and the nearer is ten
    // from the top.
    void theSortKeepsTheMarkedEpisodeInView() {
        Shown w({media()});
        QVERIFY(w.show());
        auto *files = qobject_cast<EpisodesModel *>(w.bridge.episodes()->sourceModel());
        QVERIFY(files);
        QVERIFY(files->apply(subcheck_ffi::FilesSplice{0, 0, manyEpisodes()}));
        w.window->resize(w.window->minimumSize());
        QTRY_COMPARE(w.window->height(), 480);
        QQuickItem *sidebar = w.item("sidebar");
        QVERIFY(sidebar);
        QQuickItem *list = Shown::item(sidebar, "episodes");
        QVERIFY(list);
        EpisodeOrder *order = w.bridge.episodes();
        const QString marked = QStringLiteral("/m/S1/E30.mkv");
        // The marked episode's row in the list's order now, and the entry the list draws for it.
        const auto row = [order, &marked] {
            for (int each = 0; each < order->rowCount(); ++each) {
                if (order->data(order->index(each, 0), EpisodesModel::PathRole).toString() ==
                    marked) {
                    return each;
                }
            }
            return -1;
        };
        const auto drawn = [list](int at) {
            QQuickItem *each = nullptr;
            QMetaObject::invokeMethod(list, "itemAtIndex", Q_RETURN_ARG(QQuickItem *, each),
                                      Q_ARG(int, at));
            return each;
        };
        const auto entry = [&drawn, &row] { return drawn(row()); };
        const auto inView = [list](QQuickItem *of) {
            if (!of) {
                return false;
            }
            const qreal top = of->mapToItem(list, QPointF(0, 0)).y();
            return top >= -0.5 && top + of->height() <= list->height() + 0.5;
        };

        // Laid out at the least height.
        QTRY_VERIFY(drawn(0) && list->height() < 10 * drawn(0)->height());

        files->follow(marked.toStdString());
        QCOMPARE(row(), 30);
        // Scrolled to it, as a person would to find it: ListView.Beginning.
        const int beginning = 0;
        QVERIFY(QMetaObject::invokeMethod(list, "positionViewAtIndex", Q_ARG(int, row()),
                                          Q_ARG(int, beginning)));
        QTRY_VERIFY(inView(entry()));
        QVERIFY(entry()->property("highlighted").toBool());

        QObject *last = w.find("noFindingsLast");
        QVERIFY(last);
        QVERIFY(QMetaObject::invokeMethod(last, "trigger"));
        QVERIFY(order->noFindingsLast());
        QCOMPARE(row(), 10);
        QTRY_VERIFY(inView(entry()));
        QVERIFY(entry()->property("highlighted").toBool());

        QVERIFY(QMetaObject::invokeMethod(last, "trigger"));
        QVERIFY(!order->noFindingsLast());
        QCOMPARE(row(), 30);
        QTRY_VERIFY(inView(entry()));
        QVERIFY(entry()->property("highlighted").toBool());
    }

    // The sidebar's lists keep their marks in view as the marks move, which nothing else scrolls
    // them to: the marked episode, far down the list and then back at its top, and the open review
    // of a new list. The reviews and episodes are made up, in a window whose review is not started,
    // at the least size, where each list is longer than its view.
    void theSidebarsListsFollowTheirMarks() {
        Shown w({media()});
        QVERIFY(w.show());
        w.window->resize(w.window->minimumSize());
        QTRY_COMPARE(w.window->height(), 480);
        auto *files = qobject_cast<EpisodesModel *>(w.bridge.episodes()->sourceModel());
        QVERIFY(files);
        QVERIFY(files->apply(subcheck_ffi::FilesSplice{0, 0, manyEpisodes()}));
        QQuickItem *episodes = w.item("episodes");
        QQuickItem *reviews = w.item("reviews");
        QVERIFY(episodes && reviews);
        // Laid out, showing fewer than ten from the top.
        QTRY_VERIFY(drawnEntry(episodes, 0) &&
                    episodes->height() < 10 * drawnEntry(episodes, 0)->height());
        QCOMPARE(episodes->property("contentY").toReal(), 0.0);

        files->follow("/m/S1/E35.mkv");
        QTRY_VERIFY(inList(episodes, drawnEntry(episodes, 35)));
        QVERIFY(drawnEntry(episodes, 35)->property("highlighted").toBool());

        files->follow("/m/S1/E00.mkv");
        QTRY_VERIFY(drawnEntry(episodes, 0) &&
                    qAbs(topInList(episodes, drawnEntry(episodes, 0))) < 0.5);
        QVERIFY(inList(episodes, drawnEntry(episodes, 0)));
        QVERIFY(drawnEntry(episodes, 0)->property("highlighted").toBool());

        // A new list of reviews, open at row 25, and the mark moved in the same go, as one change
        // of review's can bring them, the mark first: the reviews take room from the episodes,
        // and each list still shows its mark once both are laid out.
        std::vector<subcheck_ffi::FolderView> folders = manyReviews();
        folders[25].open = true;
        const qreal tall = episodes->height();
        files->follow("/m/S1/E35.mkv");
        w.bridge.folders()->set(folders);
        QTRY_VERIFY(inList(reviews, drawnEntry(reviews, 25)));
        QVERIFY(drawnEntry(reviews, 25)->property("highlighted").toBool());
        // Scrolled to it: the list shows only a few from its top.
        QVERIFY(reviews->property("contentY").toReal() > 0);
        QTRY_VERIFY(episodes->height() < tall);
        QTRY_VERIFY(inList(episodes, drawnEntry(episodes, 35)));
        QVERIFY(drawnEntry(episodes, 35)->property("highlighted").toBool());
    }

    // A click on an episode the check found nothing in selects its file alone: it has no finding
    // to go to, and review's word for that would take the status bar. What the check said of it
    // shows, scrolled into view, while review keeps the finding selected; and the sidebar marks the
    // episode clicked.
    void aClickOnAnEpisodeWithNoFindingsShowsItsLogAndKeepsTheFinding() {
        Shown w({clean(), media()});
        QSignalSpy shown(&w.bridge, &SessionBridge::episodeShown);
        clickE01AtTheLeastSize(w);
        if (QTest::currentTestFailed()) {
            return;
        }
        const QStringList e01Log = w.bridge.episodeLog();
        DetailView *detail = w.bridge.detail();
        QVERIFY(detail->shown() && detail->isOf("E01"));
        const QString place = detail->place();
        const QString label = w.bridge.episodes()
                                  ->data(w.bridge.episodes()->index(0, 0), EpisodesModel::LabelRole)
                                  .toString();
        QVERIFY(!label.isEmpty() && label != "E01");

        const qsizetype from = w.bridge.sent.size();
        w.click(w.item("episode0"));
        QCOMPARE(w.since(from), QStringList{"SelectFile " + noFindingsFile()});
        QTRY_COMPARE(w.bridge.episodeName(), label);
        QCOMPARE(shown.count(), 1);
        QQuickItem *heading = w.item("episodeLogHeading");
        QCOMPARE(heading->property("text").toString(), "What the check said of " + label);
        QVERIFY(heading->isVisible());
        QTRY_VERIFY2(inDetailsView(w, heading),
                     qPrintable(QStringLiteral("the heading starts at %1 of %2")
                                    .arg(topInDetails(w, heading))
                                    .arg(detailsView(w)->height())));
        QVERIFY(!w.bridge.episodeLog().isEmpty());
        QVERIFY(w.bridge.episodeLog() != e01Log);
        QTRY_COMPARE(Shown::lines(w.item("episodeLog")), w.bridge.episodeLog());
        QCOMPARE(w.bridge.selected(), 0);
        QVERIFY(detail->shown() && detail->isOf("E01"));
        QCOMPARE(detail->place(), place);
        QTRY_VERIFY(w.item("episode0")->property("highlighted").toBool());
        QVERIFY(!w.item("episode1")->property("highlighted").toBool());
        QCOMPARE(w.bridge.statusLine(), QString());
    }

    // As the view opens, review's file is its first episode's, here the one with no findings. A
    // click on it changes nothing of review's but its count, yet what its check said, never shown
    // till then, shows with review's answer and is scrolled into view.
    void aClickOnTheEpisodeSelectedAsTheViewOpensShowsItsLog() {
        Shown w({clean(), media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        w.window->resize(w.window->minimumSize());
        QTRY_COMPARE(w.window->height(), 480);
        QTRY_VERIFY(w.item("episode0") && w.item("episode1"));
        QQuickItem *heading = w.item("episodeLogHeading");
        QVERIFY(!heading->isVisible());
        QTRY_VERIFY(w.item("episode1")->property("highlighted").toBool());
        // The finding alone is taller than the panel at this size, so that a log after it would be
        // out of view.
        QTRY_VERIFY(detailsView(w)->property("contentHeight").toReal() > detailsView(w)->height());

        w.click(w.item("episode0"));
        QCOMPARE(w.bridge.sent, (QStringList{"SetFollowing on", "SelectFile " + noFindingsFile()}));
        QTRY_VERIFY(heading->isVisible());
        // In the finding's place, at the top of what the panel scrolls; and in view.
        QTRY_VERIFY(!w.item("nowBlock")->isVisible());
        QTRY_COMPARE(heading->y(), 0.0);
        QTRY_COMPARE(Shown::lines(w.item("episodeLog")), w.bridge.episodeLog());
        QVERIFY2(inDetailsView(w, heading),
                 qPrintable(QStringLiteral("the heading starts at %1 of %2")
                                .arg(topInDetails(w, heading))
                                .arg(detailsView(w)->height())));
        QTRY_VERIFY(w.item("episode0")->property("highlighted").toBool());
        QVERIFY(!w.item("episode1")->property("highlighted").toBool());
    }

    // What the check said of an episode with no findings goes once another finding is selected,
    // and the sidebar marks that finding's episode again.
    void theLogGoesOnceTheSelectedFindingChanges() {
        Shown w({clean(), media()});
        clickE01AtTheLeastSize(w);
        if (QTest::currentTestFailed()) {
            return;
        }
        w.click(w.item("episode0"));
        QTRY_VERIFY(w.item("episode0")->property("highlighted").toBool());
        QVERIFY(!w.bridge.episodeName().isEmpty() && w.bridge.episodeName() != "E01");

        QTest::keyClick(w.window, Qt::Key_Down);
        QCOMPARE(w.last(), "Move 1");
        QTRY_COMPARE(w.bridge.selected(), 1);
        QVERIFY(w.bridge.detail()->isOf("E01"));
        QCOMPARE(w.bridge.episodeName(), QString());
        QCOMPARE(w.bridge.episodeLog(), QStringList());
        QTRY_VERIFY(!w.item("episodeLogHeading")->isVisible());
        QTRY_VERIFY(w.item("episode1")->property("highlighted").toBool());
        QVERIFY(!w.item("episode0")->property("highlighted").toBool());
    }

    // Under a filter that shows no finding, a click on an episode with no findings still shows
    // what its check said: alone in the details panel, with nothing of a finding, and Accept
    // greyed.
    void aClickOnAnEpisodeWithNoFindingsShowsItsLogWithNoFindingSelected() {
        Shown w({clean(), media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QTRY_VERIFY(w.item("episode0") && w.item("episode1") && w.item("filter2"));
        // E01's file first, so that review answers the click with a change.
        w.click(w.item("episode1"));
        QTRY_COMPARE(w.bridge.episodeName(), "E01");
        w.click(w.item("filter2"));
        QCOMPARE(w.last(), "SetFilter Accepted");
        QTRY_COMPARE(w.rows(), 0);
        QTRY_VERIFY(!w.bridge.detail()->shown());
        QQuickItem *heading = w.item("episodeLogHeading");
        QTRY_VERIFY(!heading->isVisible());

        const qsizetype from = w.bridge.sent.size();
        w.click(w.item("episode0"));
        QCOMPARE(w.since(from), QStringList{"SelectFile " + noFindingsFile()});
        QTRY_VERIFY(!w.bridge.episodeName().isEmpty());
        QCOMPARE(heading->property("text").toString(),
                 "What the check said of " + w.bridge.episodeName());
        QTRY_VERIFY(heading->isVisible());
        QTRY_VERIFY(inDetailsView(w, heading));
        QVERIFY(!w.bridge.episodeLog().isEmpty());
        QTRY_COMPARE(Shown::lines(w.item("episodeLog")), w.bridge.episodeLog());
        QQuickItem *accept = w.item("acceptButton");
        QVERIFY(accept->isVisible());
        QVERIFY(!accept->property("enabled").toBool());
        QTRY_VERIFY(w.item("episode0")->property("highlighted").toBool());
        QCOMPARE(w.bridge.statusLine(), QString());
    }

    // A click on an episode with no findings while a question is open only lets the question go,
    // as review then selects nothing: no log of it shows, and the mark stays. As the view opens,
    // that episode's file is the one selected, which the click names again; then with E01's
    // selected, which the click would change.
    void aClickOnAnEpisodeWithNoFindingsUnderAQuestionOnlyLetsItGo() {
        {
            Shown w({clean(), media()});
            StandIn standIn(w);
            QSignalSpy shown(&w.bridge, &SessionBridge::episodeShown);
            QVERIFY(w.start());
            QTRY_COMPARE(w.rows(), 2);
            QTRY_VERIFY(w.item("episode0") && w.item("episode1"));
            QTRY_VERIFY(w.item("episode1")->property("highlighted").toBool());
            QCOMPARE(w.bridge.episodeName(), QString());
            QObject *dialog = w.find("questionDialog");
            QVERIFY(dialog);
            // Clicking the greyed episode just before the question event reaches the window sends
            // SelectFile while review is asking: review only drops the question and selects
            // nothing.
            standIn.holdQuiet();
            qsizetype from = w.bridge.sent.size();
            w.click(w.item("episode0"));
            QCOMPARE(w.since(from), QStringList{"SelectFile " + noFindingsFile()});
            subcheck_ffi::Summary ask = standIn.last->summary;
            ask.question =
                subcheck_ffi::Question(subcheck_ffi::Question::kRecheck{"Other", "claude"});
            standIn.emitChanged(ask);
            subcheck_ffi::Summary done = standIn.last->summary;
            done.answered = static_cast<uint64_t>(w.bridge.sent.size());
            standIn.emitChanged(done);
            QTRY_VERIFY(!dialog->property("visible").toBool());
            QCOMPARE(w.bridge.episodeName(), QString());
            QVERIFY(!w.item("episodeLogHeading")->isVisible());
            QVERIFY(w.item("episode1")->property("highlighted").toBool());
            QVERIFY(!w.item("episode0")->property("highlighted").toBool());
            QCOMPARE(shown.count(), 0);
        }
        {
            Shown w({clean(), media()});
            StandIn standIn(w);
            QSignalSpy shown(&w.bridge, &SessionBridge::episodeShown);
            QVERIFY(w.start());
            QTRY_COMPARE(w.rows(), 2);
            QTRY_VERIFY(w.item("episode0") && w.item("episode1"));
            w.click(w.item("episode1"));
            QTRY_COMPARE(w.bridge.episodeName(), "E01");
            QObject *dialog = w.find("questionDialog");
            QVERIFY(dialog);
            standIn.holdQuiet();
            qsizetype from = w.bridge.sent.size();
            w.click(w.item("episode0"));
            QCOMPARE(w.since(from), QStringList{"SelectFile " + noFindingsFile()});
            subcheck_ffi::Summary ask = standIn.last->summary;
            ask.question =
                subcheck_ffi::Question(subcheck_ffi::Question::kRecheck{"Other", "claude"});
            standIn.emitChanged(ask);
            subcheck_ffi::Summary done = standIn.last->summary;
            done.answered = static_cast<uint64_t>(w.bridge.sent.size());
            standIn.emitChanged(done);
            QTRY_VERIFY(!dialog->property("visible").toBool());
            QCOMPARE(w.bridge.episodeName(), "E01");
            QCOMPARE(w.item("episodeLogHeading")->property("text").toString(),
                     "What the check said of E01");
            QVERIFY(w.item("episode1")->property("highlighted").toBool());
            QVERIFY(!w.item("episode0")->property("highlighted").toBool());
            QCOMPARE(shown.count(), 0);
        }
    }

    // A click on an episode the check found nothing in, with a finding selected, shows what its
    // check said alone under the video: nothing of the finding, which review still has selected,
    // and no line above the log, which has nothing above it to set it off from. Reject and Accept
    // stay under the video, greyed. The list draws the finding's row in the inactive grey.
    void aGreyedEpisodesViewShowsItsLogAlone() {
        Shown w({clean(), media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QTRY_VERIFY(w.item("episode0") && w.item("episode1"));
        QTRY_VERIFY(w.item("nowBlock")->isVisible());
        const QString label = w.bridge.episodes()
                                  ->data(w.bridge.episodes()->index(0, 0), EpisodesModel::LabelRole)
                                  .toString();
        w.click(w.item("episode0"));
        QTRY_VERIFY(w.bridge.showingEpisode());
        QCOMPARE(w.bridge.selected(), 0);
        for (const char *name : {"nowBlock", "fixedBlock", "detailKind"}) {
            QTRY_VERIFY2(!w.item(name)->isVisible(), name);
        }
        for (const char *name : {"acceptButton", "rejectButton"}) {
            QVERIFY2(w.item(name)->isVisible(), name);
            QVERIFY2(!w.item(name)->property("enabled").toBool(), name);
        }
        QQuickItem *heading = w.item("episodeLogHeading");
        QVERIFY(heading->isVisible());
        QCOMPARE(heading->property("text").toString(), "What the check said of " + label);
        QTRY_COMPARE(Shown::lines(w.item("episodeLog")), w.bridge.episodeLog());
        QQuickItem *divider = w.item("episodeLogDivider");
        QVERIFY(divider);
        QVERIFY(!divider->isVisible());

        const QColor mid = paletteColour(w, "mid");
        QVERIFY(mid != paletteColour(w, "highlight"));
        QTRY_COMPARE(selectionOutline(w), mid);
        auto *selection = w.find("findings")->property("highlightItem").value<QQuickItem *>();
        const QColor tint = selection->property("color").value<QColor>();
        QCOMPARE(tint.rgb(), mid.rgb());
        QVERIFY(qAbs(tint.alphaF() - 0.3) < 0.01);
    }

    // While a greyed episode's view shows, the keys, menu items and buttons that act on the finding
    // wait, as the finding is not shown: Accept, Reject, Back to Undecided, Edit Wording…, Show in
    // Video, Show Each Episode, by Return or Enter, Copy Subtitle Line, by Ctrl+C, and, with no
    // video open, Play/Pause, by Space, which would open the finding. The rest still work. Undo,
    // which takes a decision back and with it the selection, ends the view.
    void theFindingKeysWaitWhileAnEpisodesViewShows() {
        Shown w({clean(), media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QTRY_VERIFY(w.item("episode0"));
        w.click(w.item("episode0"));
        QTRY_VERIFY(w.bridge.showingEpisode());

        const qsizetype from = w.bridge.sent.size();
        QGuiApplication::clipboard()->setText(QStringLiteral("held before the view"));
        for (const Qt::Key key : {Qt::Key_A, Qt::Key_R, Qt::Key_X, Qt::Key_E, Qt::Key_O,
                                  Qt::Key_Return, Qt::Key_Space}) {
            QTest::keyClick(w.window, key);
        }
        QTest::keyClick(w.window, Qt::Key_Enter, Qt::KeypadModifier);
        QTest::keyClick(w.window, Qt::Key_C, Qt::ControlModifier);
        QCOMPARE(w.since(from), QStringList());
        QCOMPARE(QGuiApplication::clipboard()->text(), "held before the view");
        for (const char *name : {"accept", "reject", "clear", "edit", "play", "showEachEpisode",
                                 "copyLine", "pause"}) {
            QObject *action = w.find(name);
            QVERIFY2(action, name);
            QVERIFY2(!action->property("enabled").toBool(), name);
        }
        QVERIFY(w.find("undo")->property("enabled").toBool());
        QVERIFY(w.find("nextEpisode")->property("enabled").toBool());

        QTest::keyClick(w.window, Qt::Key_O, Qt::ShiftModifier);
        QCOMPARE(w.since(from), QStringList{"ClosePlayer"});
        QVERIFY(w.bridge.showingEpisode());

        QTest::keyClick(w.window, Qt::Key_U);
        QCOMPARE(w.since(from), (QStringList{"ClosePlayer", "Undo"}));
        QTRY_VERIFY(!w.bridge.showingEpisode());
        QTRY_VERIFY(w.item("nowBlock")->isVisible());
        QTRY_COMPARE(selectionOutline(w), paletteColour(w, "highlight"));
        for (const char *name : {"accept", "reject", "clear", "edit", "play", "showEachEpisode",
                                 "copyLine", "pause"}) {
            QVERIFY2(w.find(name)->property("enabled").toBool(), name);
        }

        // A right-click on a row ends the view as a click does, once review answers its Select;
        // the menu's items then act on that row.
        QObject *menu = w.find("rowMenu");
        QVERIFY(menu);
        w.click(w.item("episode0"));
        QTRY_VERIFY(w.bridge.showingEpisode());
        QTRY_VERIFY(w.delegate(1));
        const QString select = selecting(w, 1);
        const qsizetype right = w.bridge.sent.size();
        w.rightClick(w.delegate(1));
        QCOMPARE(w.since(right), QStringList{select});
        QTRY_VERIFY(menu->property("opened").toBool());
        QTRY_VERIFY(!w.bridge.showingEpisode());
        QCOMPARE(w.bridge.selected(), 1);
        QQuickItem *accept = rowMenuItem(w, "rowAccept");
        QVERIFY(accept);
        QTRY_VERIFY(accept->property("enabled").toBool());
        w.click(accept);
        QCOMPARE(w.since(right), (QStringList{select, "Accept"}));
        QTRY_COMPARE(w.decision(1), "Accepted");
        w.bridge.undo();
        QTRY_COMPARE(w.decision(1), "To review");
    }

    // On a greyed episode's view, with no video open, Play/Pause waits, as Show in Video does
    // there: a press would open the finding review still has selected, which is not in view. The
    // row's button and the Video menu's item are greyed, and Space sends nothing. With a video
    // open, both work, and Space pauses or plays it. Review is held once it has gone quiet, and its
    // change stood in for, as no video opens here.
    void onAGreyedEpisodePlayPauseWaitsUnlessAVideoIsOpen() {
        // Review's last change, with the count of any answer alone after it. Declared before the
        // window, whose bridge's handler below writes it, so that it outlives the handler.
        std::optional<subcheck_ffi::Event::kChanged> last;
        Shown w({clean(), media()});
        QObject::connect(&w.bridge, &SessionBridge::eventArrived, &w.bridge,
                         [&w, &last](const subcheck_ffi::Event &e) {
                             if (w.bridge.holding) {
                                 return;
                             }
                             if (const auto *answer =
                                     std::get_if<subcheck_ffi::Event::kAnswered>(&e.get_variant());
                                 answer && last) {
                                 last->summary.answered = answer->answered;
                             }
                             if (const auto *change =
                                     std::get_if<subcheck_ffi::Event::kChanged>(&e.get_variant())) {
                                 last = *change;
                             }
                         });
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QTRY_VERIFY(w.item("episode0"));
        QQuickItem *play = Shown::item(w.item("rowBar"), "playButton");
        QObject *pause = w.find("pause");
        QVERIFY(play && pause);
        QQuickItem *word = Shown::item(play, "playWord");
        QVERIFY(word);
        // The word's colour: the button draws its word itself, which looks greyed only if that
        // colour follows the button's state.
        const auto colour = [word] { return word->property("color").value<QColor>(); };
        const QColor live = colour();
        QVERIFY(play->property("enabled").toBool());
        QVERIFY(pause->property("enabled").toBool());
        w.click(w.item("episode0"));
        QTRY_VERIFY(w.bridge.showingEpisode());
        QVERIFY(!play->property("enabled").toBool());
        QVERIFY(!pause->property("enabled").toBool());
        QVERIFY(colour() != live);
        qsizetype from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_Space);
        QCOMPARE(w.since(from), QStringList());

        untilReviewQuiet(w);
        w.bridge.holding = true;
        QVERIFY(last);
        subcheck_ffi::Summary open = last->summary;
        open.video_open = true;
        emit w.bridge.eventArrived(subcheck_ffi::Event(subcheck_ffi::Event::kChanged{
            std::nullopt, open, std::nullopt, std::nullopt, std::nullopt, std::nullopt}));
        QTRY_VERIFY(play->property("enabled").toBool());
        QVERIFY(pause->property("enabled").toBool());
        QCOMPARE(colour(), live);
        QVERIFY(w.bridge.showingEpisode());
        from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_Space);
        QCOMPARE(w.since(from), QStringList{"PlayPause Play, may not open"});
    }

    // U on a greyed episode's view, the run's first row accepted and the second selected, goes
    // from the log straight to the first row, which the undo took back, with Undo's message: no
    // change between ends the view on the second.
    void uOnAGreyedEpisodesLogShowsTheRowItTookBackNext() {
        // At each change: whether the view shows, and the row selected. Declared before the
        // window, whose bridge the handler below writes it from, so that it outlives it.
        QList<std::pair<bool, int>> seen;
        Shown w({clean(), media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QTRY_VERIFY(w.item("episode0"));
        QTRY_VERIFY(w.find("accept")->property("enabled").toBool());
        QTest::keyClick(w.window, Qt::Key_A);
        QTRY_COMPARE(w.decision(0), "Accepted");
        QTRY_COMPARE(w.bridge.selected(), 1);
        w.click(w.item("episode0"));
        QTRY_VERIFY(w.bridge.showingEpisode());
        QObject::connect(&w.bridge, &SessionBridge::summaryChanged, &w.bridge, [&] {
            seen << std::pair{w.bridge.showingEpisode(), w.bridge.selected()};
        });

        QTest::keyClick(w.window, Qt::Key_U);
        QTRY_VERIFY(!w.bridge.showingEpisode());
        QVERIFY(!seen.contains(std::pair{false, 1}));
        QCOMPARE(seen.last(), (std::pair{false, 0}));
        QVERIFY2(w.find("statusLine")->property("text").toString().startsWith("Undone: "),
                 qPrintable(w.find("statusLine")->property("text").toString()));
        QCOMPARE(w.decision(0), "To review");
    }

    // Each way to press Play/Pause on a greyed episode's view, with a video open.
    void aPlayPausePressOnAGreyedEpisodesLogGoesToTheVideosRow_data() {
        QTest::addColumn<QString>("press");
        QTest::newRow("Space") << QStringLiteral("Space");
        QTest::newRow("control bar") << QStringLiteral("control bar");
        QTest::newRow("Video menu") << QStringLiteral("Video menu");
    }

    // A press on a greyed episode's view, with the video open for the second row and review
    // keeping the first, ends the view at review's answer, which selects the second: its finding
    // shows, and Accept acts on it. With no row of the video's in the list, the answer leaves the
    // log. Review is held once it has gone quiet, and its changes stood in for, as no video opens
    // here.
    void aPlayPausePressOnAGreyedEpisodesLogGoesToTheVideosRow() {
        QFETCH(QString, press);
        // Review's last change, with the count of any answer alone after it; and the details of
        // the second row, as review sends them once it is selected. Declared before the window,
        // whose bridge's handler below writes them, so that they outlive the handler.
        std::optional<subcheck_ffi::Event::kChanged> last;
        std::optional<subcheck_ffi::DetailNow> second;
        Shown w({clean(), media()});
        QObject::connect(&w.bridge, &SessionBridge::eventArrived, &w.bridge,
                         [&w, &last, &second](const subcheck_ffi::Event &e) {
                             if (w.bridge.holding) {
                                 return;
                             }
                             if (const auto *answer =
                                     std::get_if<subcheck_ffi::Event::kAnswered>(&e.get_variant());
                                 answer && last) {
                                 last->summary.answered = answer->answered;
                             }
                             if (const auto *change =
                                     std::get_if<subcheck_ffi::Event::kChanged>(&e.get_variant())) {
                                 last = *change;
                                 if (change->detail && change->summary.selected == 1) {
                                     second = change->detail;
                                 }
                             }
                         });
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QTRY_VERIFY(w.item("episode0"));
        QQuickItem *details = w.item("details");
        QQuickItem *play = Shown::item(w.item("rowBar"), "playButton");
        QObject *pause = w.find("pause");
        QVERIFY(details && play && pause);
        QTest::keyClick(w.window, Qt::Key_Down);
        QTRY_VERIFY(second);
        QTRY_COMPARE(w.bridge.selected(), 1);
        const QString place = Shown::text(details, "place");
        QTest::keyClick(w.window, Qt::Key_Up);
        QTRY_COMPARE(w.bridge.selected(), 0);
        QTRY_VERIFY(Shown::text(details, "place") != place);
        w.click(w.item("episode0"));
        QTRY_VERIFY(w.bridge.showingEpisode());

        untilReviewQuiet(w);
        w.bridge.holding = true;
        QVERIFY(last);
        const uint64_t count = last->summary.answered;
        // Review's change with the video open for `videoRow`, answering the action counted `at`
        // with the entry at `row` selected and `detail`.
        const auto standIn = [&w, &last](uint64_t at, uint64_t row,
                                         std::optional<uint64_t> videoRow,
                                         std::optional<subcheck_ffi::DetailNow> detail = {}) {
            subcheck_ffi::Summary summary = last->summary;
            summary.answered = at;
            summary.selected = row;
            summary.video_open = true;
            summary.video_row = videoRow;
            emit w.bridge.eventArrived(subcheck_ffi::Event(
                subcheck_ffi::Event::kChanged{std::nullopt, summary, std::move(detail),
                                              std::nullopt, std::nullopt, std::nullopt}));
        };
        const auto pressed = [&] {
            if (press == "Space") {
                QTest::keyClick(w.window, Qt::Key_Space);
            } else if (press == "control bar") {
                w.click(play);
            } else {
                QMetaObject::invokeMethod(pause, "trigger");
            }
        };
        QSignalSpy changed(&w.bridge, &SessionBridge::summaryChanged);

        // No row of the video's in the list: the press's answer leaves the log.
        standIn(count, 0, std::nullopt);
        QTRY_VERIFY(play->property("enabled").toBool());
        QVERIFY(pause->property("enabled").toBool());
        qsizetype from = w.bridge.sent.size();
        pressed();
        QCOMPARE(w.since(from), QStringList{"PlayPause Play, may not open"});
        standIn(count + 1, 0, std::nullopt);
        QTRY_COMPARE(changed.count(), 2);
        QVERIFY(w.bridge.showingEpisode());
        QVERIFY(!w.item("nowBlock")->isVisible());

        // The video's row the second: the press's answer selects it, and the view ends there.
        standIn(count + 1, 0, 1);
        QTRY_COMPARE(changed.count(), 3);
        QVERIFY(w.bridge.showingEpisode());
        from = w.bridge.sent.size();
        pressed();
        QCOMPARE(w.since(from), QStringList{"PlayPause Play, may not open"});
        standIn(count + 2, 1, 1, second);
        QTRY_VERIFY(!w.bridge.showingEpisode());
        QCOMPARE(w.bridge.selected(), 1);
        QTRY_VERIFY(w.item("nowBlock")->isVisible());
        QCOMPARE(Shown::text(details, "place"), place);
        QTRY_VERIFY(w.item("acceptButton")->property("enabled").toBool());
    }

    // A click on the grey row, the row already selected, moves nothing in review, and still ends a
    // greyed episode's view with review's answer: its finding shows again, Accept with it, and the
    // sidebar marks the finding's episode.
    void aClickOnTheGreyRowEndsTheEpisodesView() {
        Shown w({clean(), media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QTRY_VERIFY(w.item("episode0") && w.item("episode1") && w.delegate(0));
        QTRY_VERIFY(w.item("episode1")->property("highlighted").toBool());
        w.click(w.item("episode0"));
        QTRY_VERIFY(w.bridge.showingEpisode());
        QTRY_VERIFY(w.item("episode0")->property("highlighted").toBool());
        QTRY_VERIFY(!w.item("nowBlock")->isVisible());

        const qsizetype from = w.bridge.sent.size();
        w.click(w.delegate(w.bridge.selected()));
        const QStringList sent = w.since(from);
        QVERIFY2(sent.size() == 1 && sent.first().startsWith("Select row "),
                 qPrintable(sent.join(" | ")));
        QTRY_VERIFY(!w.bridge.showingEpisode());
        QTRY_VERIFY(w.item("nowBlock")->isVisible());
        QVERIFY(w.item("acceptButton")->property("enabled").toBool());
        QTRY_VERIFY(w.item("episode1")->property("highlighted").toBool());
        QVERIFY(!w.item("episode0")->property("highlighted").toBool());
        QCOMPARE(w.bridge.selected(), 0);
    }

    // A greyed episode's view scrolled down its log ends at a click on the grey row, which moves no
    // selection: the finding comes back at its top, as another finding opens at its own. The
    // details column is made wide enough that its video leaves the log too little room.
    void theFindingComesBackAtItsTopWhenAnEpisodesViewEnds() {
        Shown w({clean(), media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QTRY_VERIFY(w.item("episode0") && w.delegate(0));
        w.window->resize(1400, 480);
        QTRY_COMPARE(w.window->size(), QSize(1400, 480));
        QQuickItem *details = w.item("details");
        QTRY_VERIFY(details->height() < 480);
        const int wide = qRound((details->height() - 24) * 16 / 9);
        w.settings.keepColumns(w.settings.sidebarWidth(), wide);
        QTRY_COMPARE(qRound(details->width()), wide);

        w.click(w.item("episode0"));
        QTRY_VERIFY(w.bridge.showingEpisode());
        QTRY_VERIFY(!w.item("nowBlock")->isVisible());
        QQuickItem *view = detailsView(w);
        QTRY_VERIFY(view->property("contentHeight").toReal() - view->height() > 10);
        const qreal down = view->property("contentHeight").toReal() - view->height();
        view->setProperty("contentY", down);
        QCOMPARE(view->property("contentY").toReal(), down);

        const qsizetype from = w.bridge.sent.size();
        w.click(w.delegate(w.bridge.selected()));
        QVERIFY(w.since(from).size() == 1 && w.since(from).first().startsWith("Select row "));
        QTRY_VERIFY(!w.bridge.showingEpisode());
        QTRY_VERIFY(w.item("nowBlock")->isVisible());
        QTRY_COMPARE(view->property("contentY").toReal(), 0.0);
    }

    // J at the last finding moves nothing, and review's answer says nothing else: the view still
    // ends with it, and the finding and its keys are back.
    void jAtTheLastFindingEndsTheEpisodesView() {
        Shown w({clean(), media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QTRY_VERIFY(w.item("episode0") && w.item("episode1"));
        QTest::keyClick(w.window, Qt::Key_J);
        QTRY_COMPARE(w.bridge.selected(), 1);
        w.click(w.item("episode0"));
        QTRY_VERIFY(w.bridge.showingEpisode());
        QTRY_VERIFY(!w.item("nowBlock")->isVisible());

        const qsizetype from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_J);
        QCOMPARE(w.since(from), QStringList{"Move 1"});
        QTRY_VERIFY(w.item("nowBlock")->isVisible());
        QCOMPARE(selectionOutline(w), paletteColour(w, "highlight"));
        QVERIFY(w.find("accept")->property("enabled").toBool());
        QTRY_VERIFY(w.item("episode1")->property("highlighted").toBool());
        QCOMPARE(w.bridge.selected(), 1);
    }

    // A list longer than its view has a scroll bar, the style's own, and the rows give way to it
    // while it shows, so that it covers none of their words: at the least size, where a row is at
    // its narrowest, its state still ends before the bar. The highlight that marks the selected row
    // is as wide as the rows, with the bar and without it.
    void aLongListOfFindingsHasAScrollBar() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        w.window->resize(w.window->minimumSize());
        QTRY_COMPARE(w.window->height(), 480);
        auto *list = qobject_cast<QQuickItem *>(w.find("findings"));
        QQuickItem *bar = w.item("findingsScrollBar");
        QVERIFY(list && bar);
        QCOMPARE(bar->property("orientation").toInt(), int(Qt::Vertical));
        QTRY_COMPARE(bar->property("size").toReal(), 1.0);
        QTRY_VERIFY(w.delegate(0));
        QCOMPARE(w.delegate(0)->width(), list->width());
        auto *selection = list->property("highlightItem").value<QQuickItem *>();
        QVERIFY(selection);
        QCOMPARE(selection->width(), w.delegate(0)->width());
        // Rows made up after review's two, enough for the list to scroll.
        std::vector<subcheck_ffi::EntryView> more;
        for (uint64_t id = 100; id < 120; ++id) {
            more.push_back(rowOfTwelve(subcheck_ffi::EntryKey(subcheck_ffi::EntryKey::kRow{{id}})));
        }
        QVERIFY(w.bridge.findings()->apply(subcheck_ffi::Splice{2, 0, more}));
        QTRY_VERIFY(list->property("contentHeight").toReal() > list->height());
        QTRY_VERIFY(bar->property("size").toReal() < 1);
        QVERIFY(bar->isVisible());
        QTRY_VERIFY(w.delegate(0));
        QTRY_COMPARE(w.delegate(0)->width(), list->width() - bar->width());
        QTRY_COMPARE(selection->width(), w.delegate(0)->width());
        QQuickItem *state = Shown::item(w.delegate(0), "rowState");
        QVERIFY(state);
        const auto stateEnds = [list, state] {
            return state->mapToItem(list, QPointF(state->width(), 0)).x();
        };
        QTRY_VERIFY2(stateEnds() <= bar->x() + 0.5,
                     qPrintable(QStringLiteral("the state ends at %1, the bar starts at %2")
                                    .arg(stateEnds())
                                    .arg(bar->x())));
    }

    // The sidebar's lists give way to their scroll bars too, while they show: a review's count and
    // an episode's word end before the bar. The reviews and episodes are made up, in a window whose
    // review is not started, at the least size, where each list is longer than its view.
    void theSidebarsEntriesGiveWayToTheirScrollBars() {
        Shown w({media()});
        QVERIFY(w.show());
        w.bridge.folders()->set(manyReviews(12));
        auto *files = qobject_cast<EpisodesModel *>(w.bridge.episodes()->sourceModel());
        QVERIFY(files);
        QVERIFY(files->apply(subcheck_ffi::FilesSplice{0, 0, manyEpisodes()}));
        w.window->resize(w.window->minimumSize());
        QTRY_COMPARE(w.window->height(), 480);
        for (const auto &[listName, barName, entryName] :
             {std::tuple{"reviews", "reviewsScrollBar", "review0"},
              std::tuple{"episodes", "episodesScrollBar", "episode0"}}) {
            QQuickItem *list = w.item(listName);
            QQuickItem *bar = w.item(barName);
            QVERIFY2(list && bar, barName);
            QTRY_VERIFY2(bar->property("size").toReal() < 1, barName);
            QVERIFY2(bar->isVisible(), barName);
            QTRY_VERIFY2(w.item(entryName), entryName);
            QQuickItem *entry = w.item(entryName);
            QTRY_COMPARE(entry->width(), list->width() - bar->width());
            QQuickItem *side = Shown::item(entry, "entrySide");
            QVERIFY2(side && !side->property("text").toString().isEmpty(), entryName);
            const qreal sideEnds = side->mapToItem(list, QPointF(side->width(), 0)).x();
            QVERIFY2(sideEnds <= bar->x() + 0.5,
                     qPrintable(QStringLiteral("%1's word ends at %2, the bar starts at %3")
                                    .arg(entryName)
                                    .arg(sideEnds)
                                    .arg(bar->x())));
        }
    }

    // The log of the selected finding's own episode sits below the finding, set off by a line in
    // the colour of the window's other lines.
    void theLogUnderAFindingSitsBelowADivider() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QTRY_VERIFY(w.bridge.detail()->shown());
        QQuickItem *heading = w.item("episodeLogHeading");
        QQuickItem *divider = w.item("episodeLogDivider");
        QVERIFY(heading && divider);
        QTRY_VERIFY(heading->isVisible());
        QVERIFY(w.item("nowBlock")->isVisible());
        QVERIFY(divider->isVisible());
        QCOMPARE(divider->height(), 1.0);
        QCOMPARE(divider->property("color").value<QColor>(),
                 w.window->property("separator").value<QColor>());
        QTRY_VERIFY2(topInDetails(w, divider) < topInDetails(w, heading),
                     qPrintable(QStringLiteral("the line starts at %1, the heading at %2")
                                    .arg(topInDetails(w, divider))
                                    .arg(topInDetails(w, heading))));
        QVERIFY(topInDetails(w, w.item("technical")) < topInDetails(w, divider));
    }

    // Each review's path shows as its tooltip while the pointer is on it. Whether controls follow
    // the pointer is the platform's to say, and the offscreen one says not, so this test asks.
    void aReviewsPathIsItsTooltip() {
        QStyleHints *hints = QGuiApplication::styleHints();
        const auto restore = qScopeGuard(
            [hints, was = hints->useHoverEffects()] { hints->setUseHoverEffects(was); });
        hints->setUseHoverEffects(true);
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QTRY_VERIFY(w.item("review1"));
        FoldersModel *folders = w.bridge.folders();
        for (const int row : {0, 1}) {
            const QString name = QStringLiteral("review%1").arg(row);
            QQuickItem *review = w.item(qPrintable(name));
            QVERIFY(review);
            auto *tip = review->findChild<QObject *>("reviewPath");
            QVERIFY(tip);
            QVERIFY(!tip->property("visible").toBool());
            QTest::mouseMove(w.window, w.middle(review));
            // Long past the tooltip's own delay, however busy the machine.
            QTRY_VERIFY_WITH_TIMEOUT(tip->property("visible").toBool(), 15000);
            const QString path =
                folders->data(folders->index(row), FoldersModel::PathRole).toString();
            QCOMPARE(tip->property("text").toString(), path);
            auto *drawn = tip->property("contentItem").value<QQuickItem *>();
            QVERIFY(drawn);
            QCOMPARE(drawn->property("text").toString(), path);
        }
    }

    // A row and the details panel each draw what review says of the finding, every part in its
    // own place.
    void aRowAndTheDetailsDrawWhatReviewSays() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        FindingsModel *list = w.bridge.findings();
        for (const int row : {0, 1}) {
            QTRY_VERIFY(w.delegate(row));
            QQuickItem *drawn = w.delegate(row);
            const auto says = [list, row](int role) {
                return list->data(list->index(row), role).toString();
            };
            QVERIFY(!says(FindingsModel::SeveralRole).isEmpty());
            QCOMPARE(Shown::text(drawn, "rowKind"), says(FindingsModel::KindRole));
            QCOMPARE(Shown::text(drawn, "rowSeveral"), says(FindingsModel::SeveralRole));
            QCOMPARE(Shown::text(drawn, "rowPlace"), says(FindingsModel::PlaceRole));
            QCOMPARE(Shown::text(drawn, "rowState"),
                     says(FindingsModel::GlyphRole) + " " + says(FindingsModel::StateWordRole));
            const auto colour = [list, row](int role) {
                return list->data(list->index(row), role).value<QColor>();
            };
            QCOMPARE(Shown::item(drawn, "rowState")->property("color").value<QColor>(),
                     colour(FindingsModel::StateToneRole));
            QCOMPARE(Shown::item(drawn, "badge")->property("color").value<QColor>(),
                     colour(FindingsModel::KindToneRole));
        }
        QTRY_COMPARE(w.window->title(), w.bridge.title());
        QCOMPARE(w.window->title(), "media");

        // The selected row: the style's selection colour as a tint, outlined at full strength.
        auto *selection = w.find("findings")->property("highlightItem").value<QQuickItem *>();
        QVERIFY(selection);
        const QColor highlight =
            w.window->property("palette").value<QObject *>()->property("highlight").value<QColor>();
        const QColor tint = selection->property("color").value<QColor>();
        QCOMPARE(tint.rgb(), highlight.rgb());
        QVERIFY(qAbs(tint.alphaF() - 0.3) < 0.01);
        auto *outline = selection->property("border").value<QObject *>();
        QVERIFY(outline);
        QCOMPARE(outline->property("color").value<QColor>(), highlight);
        QCOMPARE(outline->property("width").toInt(), 1);

        // A row's parts start where its triangle's column ends; a member, which has none, sits in
        // under its row by the triangle's glyph and the gap after it.
        const auto sitsAt = [&w](int row) -> qreal {
            QQuickItem *drawn = w.delegate(row);
            QQuickItem *line = drawn ? Shown::item(drawn, "rowLine") : nullptr;
            return line ? line->mapToItem(drawn, QPointF(0, 0)).x() : -1;
        };
        QQuickItem *triangle = Shown::item(w.delegate(0), "rowDisclosure");
        QVERIFY(triangle);
        const qreal start = triangle->mapToItem(w.delegate(0), QPointF(triangle->width(), 0)).x();
        const qreal glyph = triangle->property("glyphWidth").toReal();
        QVERIFY(glyph > 0);
        QTRY_COMPARE(sitsAt(0), start);
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.rows(), 4);
        QTRY_COMPARE(sitsAt(1), start + glyph + 6);
        QTRY_COMPARE(sitsAt(0), start);
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.rows(), 2);

        DetailView *detail = w.bridge.detail();
        QTRY_VERIFY(detail->shown());
        QQuickItem *panel = w.item("details");
        QVERIFY(panel);
        // Parts unlike each other, so that one drawn in another's place shows.
        QVERIFY(detail->now() != detail->fixed());
        QVERIFY(!detail->reason().isEmpty());
        QVERIFY(detail->reason() != detail->mark());
        QCOMPARE(Shown::text(panel, "detailKind"), detail->kind());
        QCOMPARE(Shown::text(panel, "place"), detail->place());
        QCOMPARE(Shown::text(panel, "state"), detail->glyph() + " " + detail->stateWord());
        QQuickItem *now = Shown::item(panel, "nowBlock");
        QQuickItem *fixed = Shown::item(panel, "fixedBlock");
        QVERIFY(now && fixed);
        QCOMPARE(Shown::text(now, "blockLabel"), "− In the subtitles now");
        QCOMPARE(Shown::text(now, "blockLine"), detail->now());
        QCOMPARE(Shown::text(fixed, "blockLabel"), "+ With the fix");
        QCOMPARE(Shown::text(fixed, "blockLine"), detail->fixed());
        QCOMPARE(Shown::text(panel, "reason"), detail->reason());
        QCOMPARE(Shown::text(panel, "mark"), detail->mark());
    }

    // Each row style draws its parts of a row from what review says of it. Compact, on one line
    // and so shorter than Two Lines' row: the state's glyph, where the row is in short, and its
    // change. Rich, taller: Two Lines' two lines and why the row was found, beside a dark tile
    // with its line, 16:9 and as tall as the lines, but no wider than a quarter of the row, so
    // that a narrow list keeps room for the lines.
    void eachRowStyleDrawsItsParts() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        FindingsModel *list = w.bridge.findings();
        const auto says = [list](int row, int role) { return list->data(list->index(row), role); };
        QTRY_VERIFY(w.delegate(0) && w.delegate(1));
        const qreal twoLines[] = {w.delegate(0)->height(), w.delegate(1)->height()};
        // Row 1's place, as Two Lines words it and in short.
        QCOMPARE(says(1, FindingsModel::PlaceRole).toString(), "E01 · 0:20");
        QCOMPARE(says(1, FindingsModel::ShortPlaceRole).toString(), "E01 0:20");

        w.settings.setRowStyle("compact");
        for (const int row : {0, 1}) {
            QTRY_VERIFY(w.delegate(row) && drawnStyle(w.delegate(row)) == "compact");
            QQuickItem *drawn = w.delegate(row);
            QCOMPARE(Shown::text(drawn, "rowGlyph"),
                     says(row, FindingsModel::GlyphRole).toString());
            QCOMPARE(Shown::item(drawn, "rowGlyph")->property("color").value<QColor>(),
                     says(row, FindingsModel::StateToneRole).value<QColor>());
            QCOMPARE(Shown::text(drawn, "rowShortPlace"),
                     says(row, FindingsModel::ShortPlaceRole).toString());
            QCOMPARE(Shown::text(drawn, "rowChange"),
                     says(row, FindingsModel::ChangeRole).toString());
            QVERIFY(!Shown::item(drawn, "rowLine"));
            QVERIFY2(drawn->height() < twoLines[row],
                     qPrintable(
                         QStringLiteral("%1 against %2").arg(drawn->height()).arg(twoLines[row])));
        }
        QCOMPARE(Shown::text(w.delegate(1), "rowShortPlace"), "E01 0:20");

        w.settings.setRowStyle("rich");
        const QColor separator = w.window->property("separator").value<QColor>();
        // The tile's width against the row's lines' height, and its height against its width.
        const auto tileIn = [](QQuickItem *row) {
            QQuickItem *tile = Shown::item(row, "rowTile");
            QQuickItem *lines = Shown::item(row, "rowReason")->parentItem();
            return QStringLiteral("a tile %1 by %2 beside lines %3 high in a row %4 wide")
                .arg(tile->width())
                .arg(tile->height())
                .arg(lines->height())
                .arg(row->width());
        };
        for (const int row : {0, 1}) {
            QTRY_VERIFY(w.delegate(row) && drawnStyle(w.delegate(row)) == "rich");
            QQuickItem *drawn = w.delegate(row);
            QQuickItem *tile = Shown::item(drawn, "rowTile");
            QQuickItem *tileLine = Shown::item(drawn, "rowTileLine");
            QQuickItem *reason = Shown::item(drawn, "rowReason");
            QVERIFY(tile && tileLine && reason);
            QVERIFY(!says(row, FindingsModel::ReasonRole).toString().isEmpty());
            QCOMPARE(Shown::text(drawn, "rowTileLine"),
                     says(row, FindingsModel::TileLineRole).toString());
            QCOMPARE(tileLine->property("color").value<QColor>(), QColor("#f0f0f0"));
            QCOMPARE(tileLine->property("font").value<QFont>().pointSizeF(),
                     reason->property("font").value<QFont>().pointSizeF() - 2);
            QCOMPARE(tile->property("color").value<QColor>(), QColor("#202020"));
            auto *edge = tile->property("border").value<QObject *>();
            QCOMPARE(edge->property("width").toInt(), 1);
            QCOMPARE(edge->property("color").value<QColor>(), separator);
            QCOMPARE(Shown::text(drawn, "rowReason"),
                     says(row, FindingsModel::ReasonRole).toString());
            QVERIFY(reason->isVisible());
            QVERIFY(Shown::item(drawn, "rowLine")->isVisible());
            QVERIFY2(drawn->height() > twoLines[row],
                     qPrintable(
                         QStringLiteral("%1 against %2").arg(drawn->height()).arg(twoLines[row])));
            QQuickItem *lines = reason->parentItem();
            QTRY_VERIFY2(qAbs(tile->width() - lines->height() * 16 / 9) <= 1,
                         qPrintable(tileIn(drawn)));
            QVERIFY2(qAbs(tile->height() - tile->width() * 9 / 16) <= 1, qPrintable(tileIn(drawn)));
        }

        w.window->resize(w.window->minimumSize());
        QTRY_COMPARE(qRound(w.item("findings")->width()), 260);
        for (const int row : {0, 1}) {
            QQuickItem *drawn = w.delegate(row);
            QQuickItem *tile = Shown::item(drawn, "rowTile");
            QTRY_VERIFY2(tile->width() <= drawn->width() / 4 + 0.5, qPrintable(tileIn(drawn)));
            QVERIFY2(qAbs(tile->height() - tile->width() * 9 / 16) <= 1, qPrintable(tileIn(drawn)));
        }
    }

    // Every part of a finding is drawn in the details panel, from what review says of it: the
    // lines around it with the line itself between them, what sets its file apart, its row's
    // episodes, a timing finding's stretches, and what the check said of its episode.
    void everyPartOfAFindingIsDrawnInTheDetails() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        DetailView *detail = w.bridge.detail();
        QTRY_VERIFY(detail->shown());
        QQuickItem *panel = w.item("details");
        QVERIFY(panel);
        const auto drawn = [panel](const char *name) {
            return Shown::lines(Shown::item(panel, name));
        };

        QTRY_VERIFY(!w.bridge.episodeLog().isEmpty());
        QQuickItem *heading = Shown::item(panel, "episodeLogHeading");
        QVERIFY(heading);
        QTRY_VERIFY(heading->isVisible());
        QCOMPARE(heading->property("text").toString(),
                 "What the check said of " + w.bridge.episodeName());
        QTRY_COMPARE(drawn("episodeLog"), w.bridge.episodeLog());

        subcheck_ffi::Detail finding = everyPartOfAFinding();
        detail->show(finding);
        QVERIFY(!detail->before().isEmpty() && !detail->after().isEmpty());
        QVERIFY(detail->before() != detail->after());
        QVERIFY(!detail->banners().isEmpty());
        QVERIFY(!detail->episodes().isEmpty());
        QTRY_COMPARE(drawn("before"), detail->before());
        QTRY_COMPARE(drawn("after"), detail->after());
        QTRY_COMPARE(drawn("banners"), detail->banners());
        QCOMPARE(Shown::text(panel, "between"), detail->now());
        QCOMPARE(Shown::text(panel, "episodes"), detail->episodes());
        QCOMPARE(Shown::item(panel, "state")->property("color").value<QColor>(),
                 detail->stateTone());

        finding.kind = subcheck_ffi::Kind(subcheck_ffi::Kind::kTiming{
            {{2, std::nullopt, 60'000}}, {{1'000, 2'000}}, std::nullopt});
        detail->show(finding);
        QVERIFY(!detail->timing().isEmpty());
        QTRY_COMPARE(drawn("timing"), detail->timing());
    }

    void theDetailsHeaderFitsTheNarrowestPanelAtTheLargestSize_data() {
        QTest::addColumn<qreal>("points");
        QTest::newRow("window text at the platform's size") << qreal(0);
        QTest::newRow("window text at 6 pt") << 6.0;
        QTest::newRow("window text at 24 pt") << 24.0;
    }
    // At the largest size of the details' text, in the narrowest details panel the window keeps at
    // each size of its own text, the finding's kind, place and state each end inside the panel's
    // column, the state whole while the badge leaves it the room and cut short otherwise, and the
    // finding's blocks and the episode log's heading are no wider than the column: for review's
    // first finding, a rejected one, and a timing one, whose wider badge can leave the state too
    // little room.
    void theDetailsHeaderFitsTheNarrowestPanelAtTheLargestSize() {
        QFETCH(qreal, points);
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        if (points > 0) {
            w.settings.setWindowTextSize(points);
        }
        w.settings.setDetailsTextSize(24);
        QQuickItem *panel = w.item("details");
        QVERIFY(panel);
        // Whether the window and its video's place are laid out at the sizes of text, the window's
        // least width the one they ask for, and, once `resized`, the window at it. Waited for in an
        // event loop, after the sizes of text and again at the least width, for the reason
        // Shown::runUntil gives.
        const auto settled = [&w, panel](bool resized) {
            const int least = leastWindowWidth(w);
            return w.videoNotLaidOut().isEmpty() && w.window->minimumWidth() == least &&
                   (!resized || qAbs(panel->width() - (least - 160 - 260 - 2)) < 0.5);
        };
        QVERIFY2(Shown::runUntil([&settled] { return settled(false); }),
                 qPrintable(w.videoNotLaidOut()));
        toTheLeastWidth(w);
        if (QTest::currentTestFailed()) {
            return;
        }
        QVERIFY2(Shown::runUntil([&settled] { return settled(true); }),
                 qPrintable(QStringLiteral("the panel is %1 wide in a window %2 wide; %3")
                                .arg(panel->width())
                                .arg(w.window->width())
                                .arg(w.videoNotLaidOut())));
        DetailView *detail = w.bridge.detail();
        QTRY_VERIFY(detail->shown());
        QTRY_VERIFY(!w.bridge.episodeLog().isEmpty());
        QTRY_VERIFY(Shown::item(panel, "episodeLogHeading")->isVisible());
        QQuickItem *badge = Shown::item(panel, "detailKind")->parentItem();
        QQuickItem *row = badge->parentItem();
        QQuickItem *state = Shown::item(panel, "state");
        QCOMPARE(state->property("font").value<QFont>().pointSizeF(), 24.0);

        // What keeps `finding`'s header and blocks from lying inside the panel's column as the
        // window lays them out next, said; nothing once they do.
        const auto off = [&w, panel, badge, row, state](const QString &finding) {
            layOut(panel);
            QStringList said;
            const std::vector<std::pair<const char *, QQuickItem *>> parts = {
                {"the badge", badge},
                {"the place", Shown::item(panel, "place")},
                {"the state", state}};
            for (const auto &[name, part] : parts) {
                const qreal end = part->mapToItem(panel, QPointF(part->width(), 0)).x();
                if (end > panel->width() - 8 + 0.5) {
                    said << QStringLiteral("%1 ends at %2 in a panel %3 wide")
                                .arg(QLatin1String(name))
                                .arg(end)
                                .arg(panel->width());
                }
            }
            const qreal room =
                row->width() - badge->width() - 2 * row->property("spacing").toReal();
            const bool truncated = state->property("truncated").toBool();
            const bool whole = !truncated && state->width() >= state->implicitWidth() - 0.5;
            if (state->implicitWidth() <= room ? !whole : !truncated) {
                said << QStringLiteral("the state is %1 wide of %2%3, with %4 beside the badge")
                            .arg(state->width())
                            .arg(state->implicitWidth())
                            .arg(truncated ? QStringLiteral(", cut short") : QString())
                            .arg(room);
            }
            const qreal column = detailsView(w)->width() - 16;
            for (const char *name : {"nowBlock", "fixedBlock", "episodeLogHeading"}) {
                QQuickItem *block = Shown::item(panel, name);
                if (block->width() > column + 0.5) {
                    said << QStringLiteral("%1 is %2 wide in a column %3 wide")
                                .arg(QLatin1String(name))
                                .arg(block->width())
                                .arg(column);
                }
            }
            // The heading's words wrap inside it, rather than run past its right edge.
            QQuickItem *heading = Shown::item(panel, "episodeLogHeading");
            const qreal words = heading->property("contentWidth").toReal();
            if (words > heading->width() + 0.5) {
                said << QStringLiteral("the log's heading draws %1 wide in its %2")
                            .arg(words)
                            .arg(heading->width());
            }
            return said.isEmpty() ? QString() : finding + ": " + said.join(QStringLiteral("; "));
        };

        QCOMPARE(w.bridge.selected(), 0);
        QTRY_VERIFY2(off("row 0").isEmpty(), qPrintable(off("row 0")));
        subcheck_ffi::Detail finding = everyPartOfAFinding();
        detail->show(finding);
        QCOMPARE(detail->stateWord(), "Rejected");
        QTRY_VERIFY2(off("rejected").isEmpty(), qPrintable(off("rejected")));
        finding.kind = subcheck_ffi::Kind(subcheck_ffi::Kind::kTiming{
            {{2, std::nullopt, 60'000}}, {{1'000, 2'000}}, std::nullopt});
        finding.state = subcheck_ffi::State::kPending;
        detail->show(finding);
        QCOMPARE(detail->stateWord(), "To review");
        QTRY_VERIFY2(off("timing").isEmpty(), qPrintable(off("timing")));
    }

    // Another finding opens at the top of the details panel, however far the last was scrolled;
    // the same finding, refreshed in place by a decision on it, stays where it was.
    void anotherFindingOpensAtTheTopOfTheDetails() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        w.window->resize(w.window->minimumSize());
        QTRY_COMPARE(w.window->height(), 480);
        auto *scroll = w.item("detailsScroll")->property("contentItem").value<QQuickItem *>();
        QVERIFY(scroll);
        const qreal down = 40;
        QTRY_VERIFY(scroll->property("contentHeight").toReal() - scroll->height() > down);

        // The last row: a decision on it has no row to move on to, so it refreshes it in place.
        QTest::keyClick(w.window, Qt::Key_J);
        QTRY_COMPARE(w.bridge.selected(), 1);
        scroll->setProperty("contentY", down);
        QCOMPARE(scroll->property("contentY").toReal(), down);
        QTest::keyClick(w.window, Qt::Key_A);
        QTRY_COMPARE(w.bridge.detail()->stateWord(), "Accepted");
        QCOMPARE(w.bridge.selected(), 1);
        QCOMPARE(scroll->property("contentY").toReal(), down);
        QTest::keyClick(w.window, Qt::Key_U);
        QTRY_COMPARE(w.bridge.detail()->stateWord(), "To review");
        QCOMPARE(w.bridge.selected(), 1);
        QCOMPARE(scroll->property("contentY").toReal(), down);

        QTest::keyClick(w.window, Qt::Key_K);
        QTRY_COMPARE(w.bridge.selected(), 0);
        QTRY_COMPARE(scroll->property("contentY").toReal(), 0.0);
    }

    // However long a row's count of places, at the list's least width its state stays inside
    // the row: a state is never shown by colour alone, so its glyph and word must be in view.
    void aNarrowRowKeepsItsStateInView() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        w.window->resize(w.window->minimumSize());
        QTRY_COMPARE(qRound(w.item("findings")->width()), 260);
        FindingsModel *findings = w.bridge.findings();
        const std::optional<subcheck_ffi::EntryKey> key = findings->keyAt(0);
        QVERIFY(key);
        QVERIFY(findings->apply(subcheck_ffi::Splice{0, 1, {rowOfTwelve(*key)}}));
        const QString several = "In 12 places, 4 shown";
        QTRY_VERIFY(w.delegate(0) && Shown::text(w.delegate(0), "rowSeveral") == several);
        QQuickItem *row = w.delegate(0);
        QQuickItem *count = Shown::item(row, "rowSeveral");
        QQuickItem *state = Shown::item(row, "rowState");
        // The row lays itself out in more than one pass, so what is waited for is the end of it:
        // the count cut short, and the state inside the row's margin.
        const auto stateEnds = [row, state] {
            return state->mapToItem(row, QPointF(state->width(), 0)).x();
        };
        QTRY_VERIFY2(count->property("truncated").toBool() && stateEnds() <= row->width() - 8 + 0.5,
                     qPrintable(QStringLiteral("the state ends at %1").arg(stateEnds())));

        // With room to spare, the count is drawn whole and takes no more than that.
        w.window->resize(1280, 800);
        QTRY_VERIFY(row->width() > 400);
        QTRY_VERIFY(!count->property("truncated").toBool());
        QTRY_COMPARE(qRound(count->width()), qCeil(count->implicitWidth()));
    }

    // A row's fixes are one line like any other: too many for the row, they end at its margin.
    void aLongListOfFixesElidesAtTheRowsEdge() {
        using subcheck_ffi::Fix;
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        w.window->resize(w.window->minimumSize());
        QTRY_COMPARE(qRound(w.item("findings")->width()), 260);
        FindingsModel *findings = w.bridge.findings();
        const std::optional<subcheck_ffi::EntryKey> key = findings->keyAt(0);
        QVERIFY(key);
        QVERIFY(findings->apply(
            subcheck_ffi::Splice{0,
                                 1,
                                 {rowOfTwelve(*key, {{Fix(Fix::kShift{4}), 5},
                                                     {Fix(Fix::kShift{3}), 3},
                                                     {Fix(Fix::kShift{2}), 2},
                                                     {Fix(Fix::kShift{1}), 1},
                                                     {Fix(Fix::kPartial{}), 1}})}}));
        const QString said = "4 frames late × 5 · 3 frames late × 3 · 2 frames late × 2 · "
                             "1 frame late × 1 · partly off × 1";
        QTRY_VERIFY(w.delegate(0) && Shown::text(w.delegate(0), "rowLine") == said);
        QQuickItem *row = w.delegate(0);
        QQuickItem *line = Shown::item(row, "rowLine");
        QTRY_VERIFY(line->property("truncated").toBool());
        QVERIFY(line->mapToItem(row, QPointF(line->width(), 0)).x() <= row->width() - 8 + 0.5);
    }

    // A click held past a long press is still a click on its row.
    void aClickHeldLongStillSelectsItsRow() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QTRY_VERIFY(w.delegate(1));
        const QPoint at = w.middle(w.delegate(1));
        QTest::mousePress(w.window, Qt::LeftButton, {}, at);
        QTest::qWait(QGuiApplication::styleHints()->mousePressAndHoldInterval() + 200);
        QTest::mouseRelease(w.window, Qt::LeftButton, {}, at);
        QTRY_COMPARE(w.find("findings")->property("currentIndex").toInt(), 1);
        QVERIFY2(w.last().startsWith("Select row "), qPrintable(w.last()));
    }

    // Whatever the finding's lines, the details panel wraps them at its width and never scrolls
    // sideways: its technical details hold the longest, a file's whole path.
    void theDetailsPanelScrollsOnlyUpAndDown() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *scroll = w.item("detailsScroll");
        QQuickItem *technical = w.item("technical");
        QVERIFY(scroll && technical);
        roomForTheBar(w);
        if (QTest::currentTestFailed()) {
            return;
        }
        QTRY_VERIFY(inDetailsView(w, technical));
        w.click(technical);
        QTRY_VERIFY(w.item("technicalLines")->isVisible());
        QTRY_COMPARE(scroll->property("contentWidth").toReal(),
                     scroll->property("availableWidth").toReal());
    }

    // The toolbar holds the view's name and counts at its left, the Find box at its right, and no
    // decision. At the window's least width, at the platform's text size and at the largest
    // Settings offers, the Find field and its ‹ and › lie after the title and counts, left to
    // right, each whole in the bar, at the window's size of text. A title and counts too long for
    // the bar are cut, and leave the box its width. "No match" shows whole inside the field's right
    // end, clear of the words typed, and moves nothing.
    void theToolbarHoldsTheTitleCountsAndFind_data() {
        QTest::addColumn<bool>("largest");
        QTest::newRow("the platform's size") << false;
        QTest::newRow("the largest size") << true;
    }
    void theToolbarHoldsTheTitleCountsAndFind() {
        QFETCH(bool, largest);
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        if (largest) {
            w.settings.setWindowTextSize(w.settings.mostHalfPoints() / 2.0);
            QCOMPARE(w.settings.windowTextSize(), 24.0);
        }
        w.window->resize(w.window->minimumSize());
        QTRY_COMPARE(w.window->width(), w.window->minimumWidth());
        QQuickItem *toolbar = w.item("toolbar");
        QQuickItem *title = w.item("title");
        QQuickItem *counts = w.item("counts");
        QQuickItem *box = w.item("findBox");
        QQuickItem *field = w.item("findField");
        QQuickItem *previous = w.item("findPrevious");
        QQuickItem *next = w.item("findNext");
        QQuickItem *noMatch = w.item("noMatch");
        QVERIFY(toolbar && title && counts && box && field && previous && next && noMatch);
        for (const QString words : {"Reject", "Accept", "Undo", "Edit Wording…"}) {
            QVERIFY2(!Shown::button(toolbar, words), qPrintable(words));
        }
        QVERIFY(!w.item("editButton"));
        // The two glyphs, and what they find in words.
        const std::vector<std::tuple<QQuickItem *, QString, QString>> glyphs = {
            {previous, "‹", "Previous Match"}, {next, "›", "Next Match"}};
        for (const auto &[button, glyph, name] : glyphs) {
            QCOMPARE(button->property("text").toString(), glyph);
            QAccessibleInterface *said = QAccessible::queryAccessibleInterface(button);
            QVERIFY(said);
            QCOMPARE(said->text(QAccessible::Name), name);
            QCOMPARE(button->property("focusPolicy").value<Qt::FocusPolicy>(), Qt::NoFocus);
        }
        QCOMPARE(field->property("placeholderText").toString(), "Find");
        QAccessibleInterface *fieldSaid = QAccessible::queryAccessibleInterface(field);
        QVERIFY(fieldSaid);
        QCOMPARE(fieldSaid->text(QAccessible::Name), "Find");
        QCOMPARE(field->property("font").value<QFont>().pointSizeF(), w.settings.windowTextSize());
        const QList<QQuickItem *> parts = {box, field, previous, next};
        for (QQuickItem *part : parts) {
            QVERIFY2(toolbar->isAncestorOf(part), qPrintable(part->objectName()));
        }

        // The title and the counts are a column of their own, before the box.
        QQuickItem *column = title->parentItem();
        QVERIFY(column->isAncestorOf(counts));
        const auto starts = [toolbar](QQuickItem *of) {
            return of->mapToItem(toolbar, QPointF()).x();
        };
        const auto ends = [toolbar](QQuickItem *of) {
            return of->mapToItem(toolbar, QPointF(of->width(), 0)).x();
        };
        // What is out of place in the bar, nothing once it is laid out at the window's width: the
        // column ends before the field starts, the field, ‹ and › follow each other, each part is
        // whole inside the bar, and the box is no narrower than its least.
        const auto outOfPlace = [&] {
            QStringList out;
            const QList<QQuickItem *> inTurn = {column, field, previous, next};
            for (qsizetype i = 1; i < inTurn.size(); ++i) {
                if (ends(inTurn[i - 1]) > starts(inTurn[i]) + 0.5) {
                    out << QStringLiteral("%1 ends at %2, %3 starts at %4")
                               .arg(inTurn[i - 1]->objectName())
                               .arg(ends(inTurn[i - 1]))
                               .arg(inTurn[i]->objectName())
                               .arg(starts(inTurn[i]));
                }
            }
            for (QQuickItem *part : parts) {
                const qreal top = part->mapToItem(toolbar, QPointF()).y();
                if (starts(part) < -0.5 || ends(part) > toolbar->width() + 0.5 || top < -0.5 ||
                    top + part->height() > toolbar->height() + 0.5) {
                    out << QStringLiteral("%1 runs from %2 to %3, %4 to %5 down")
                               .arg(part->objectName())
                               .arg(starts(part))
                               .arg(ends(part))
                               .arg(top)
                               .arg(top + part->height());
                }
            }
            for (QQuickItem *button : {previous, next}) {
                if (button->width() < button->implicitWidth() - 0.5) {
                    out << QStringLiteral("%1 is %2 of its %3 wide")
                               .arg(button->objectName())
                               .arg(button->width())
                               .arg(button->implicitWidth());
                }
            }
            const qreal least = box->property("leastWidth").toReal();
            if (least <= 0 || box->width() < least - 0.5) {
                out << QStringLiteral("the box is %1 of its least %2 wide")
                           .arg(box->width())
                           .arg(least);
            }
            return out;
        };
        QStringList out;
        QTRY_VERIFY2((out = outOfPlace()).isEmpty(), qPrintable(out.join("; ")));

        // A title and counts too long for the bar, and the bar laid out for them, as the window
        // lays out what changed before each frame it draws.
        const qreal kept = box->width();
        QSignalSpy laidOut(w.window, &QQuickWindow::afterAnimating);
        title->setProperty("text", QStringLiteral("A very long name for a show ").repeated(10));
        counts->setProperty("text", QStringLiteral("40 to review · 10 accepted · ").repeated(10));
        QVERIFY(laidOut.wait());
        QVERIFY(title->property("truncated").toBool());
        QVERIFY(counts->property("truncated").toBool());
        QVERIFY2(qAbs(box->width() - kept) <= 0.5, qPrintable(QString::number(box->width())));
        out = outOfPlace();
        QVERIFY2(out.isEmpty(), qPrintable(out.join("; ")));

        // Words no row holds: "No match" inside the field's right end, past the room for the words.
        const QSizeF fieldWas = field->size();
        const qreal toolbarWas = toolbar->height();
        QTest::keyClick(w.window, Qt::Key_F, Qt::ControlModifier);
        QTRY_VERIFY(field->hasActiveFocus());
        typeIn(w, "zzz");
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_VERIFY(noMatch->isVisible());
        QVERIFY(laidOut.wait());
        QCOMPARE(noMatch->property("text").toString(), "No match");
        QVERIFY(!noMatch->property("truncated").toBool());
        QVERIFY(field->isAncestorOf(noMatch));
        const QRectF drawn =
            noMatch->mapRectToItem(field, QRectF(0, 0, noMatch->width(), noMatch->height()));
        QVERIFY2(drawn.left() >= -0.5 && drawn.right() <= field->width() + 0.5 &&
                     drawn.top() >= -0.5 && drawn.bottom() <= field->height() + 0.5 &&
                     noMatch->width() >= noMatch->implicitWidth() - 0.5,
                 qPrintable(QStringLiteral("%1, %2 to %3, %4 in a field %5 by %6")
                                .arg(drawn.left())
                                .arg(drawn.top())
                                .arg(drawn.right())
                                .arg(drawn.bottom())
                                .arg(field->width())
                                .arg(field->height())));
        const qreal wordsEnd = field->width() - field->property("rightPadding").toReal();
        QVERIFY2(drawn.left() >= wordsEnd + 6 - 0.5,
                 qPrintable(QStringLiteral("starts at %1, the words end at %2")
                                .arg(drawn.left())
                                .arg(wordsEnd)));
        QCOMPARE(field->size(), fieldWas);
        QVERIFY(qAbs(box->width() - kept) <= 0.5);
        QCOMPARE(toolbar->height(), toolbarWas);
    }

    // The Find field's right inset, with no "No match" in it, is the style's own at a field's
    // right, as a shown field of the style has it, the edit's: the field never shown that the Find
    // field reads it from has it as a shown one does.
    void theFindFieldsRightInsetIsAShownFieldsOfTheStyle() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *find = w.item("findField");
        QQuickItem *plain = w.item("plainField");
        QQuickItem *noMatch = w.item("noMatch");
        QQuickItem *edit = inEdit(w, "editField");
        QVERIFY(find && plain && noMatch && edit);
        QVERIFY(!plain->isVisible());
        QTRY_VERIFY(w.find("edit")->property("enabled").toBool());
        QTest::keyClick(w.window, Qt::Key_E);
        QTRY_VERIFY(edit->hasActiveFocus());
        QVERIFY(edit->isVisible());
        QVERIFY(!noMatch->isVisible());
        const qreal shown = edit->property("rightPadding").toReal();
        QCOMPARE(plain->property("rightPadding").toReal(), shown);
        QCOMPARE(find->property("rightPadding").toReal(), shown);
        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(!w.bridge.editing());
    }

    // The buttons under the video, a click on the fix, whose edit Cancel ends, and a double-click
    // on a row; and the finding's particulars under their disclosure.
    void theButtonsAndADoubleClickAskReview() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *accept = w.item("acceptButton");
        QQuickItem *reject = w.item("rejectButton");
        QQuickItem *undo = w.item("undoButton");
        QQuickItem *technical = w.item("technical");
        QVERIFY(accept && reject && undo && technical);
        w.click(accept);
        QTRY_COMPARE(w.decision(0), "Accepted");
        w.click(undo);
        QTRY_COMPARE(w.decision(0), "To review");
        w.click(reject);
        QTRY_COMPARE(w.decision(0), "Rejected");
        w.click(undo);
        QTRY_COMPARE(w.decision(0), "To review");
        QCOMPARE(w.bridge.sent,
                 (QStringList{"SetFollowing on", "Accept", "Undo", "Reject", "Undo"}));
        QQuickItem *cancel = w.item("cancelButton");
        QQuickItem *line = inEdit(w, "blockLine");
        QVERIFY(cancel && line);
        QTRY_VERIFY(w.find("edit")->property("enabled").toBool());
        w.click(line);
        QTRY_VERIFY(cancel->isVisible());
        w.click(cancel);
        QCOMPARE(w.bridge.sent.mid(5), (QStringList{"Edit", "CancelEdit"}));
        QTRY_VERIFY(!cancel->isVisible());

        QQuickItem *particulars = w.item("technicalLines");
        QVERIFY(particulars);
        QVERIFY(!technical->property("checked").toBool());
        QVERIFY(!particulars->isVisible());
        roomForTheBar(w);
        if (QTest::currentTestFailed()) {
            return;
        }
        QTRY_VERIFY(inDetailsView(w, technical));
        w.click(technical);
        QVERIFY(technical->property("checked").toBool());
        QTRY_VERIFY(particulars->isVisible());
        QVERIFY(!w.bridge.detail()->technical().isEmpty());
        QTRY_COMPARE(Shown::lines(particulars), w.bridge.detail()->technical());

        QTRY_VERIFY(w.delegate(1));
        QQuickItem *second = w.delegate(1);
        const qsizetype from = w.bridge.sent.size();
        QTest::mouseDClick(w.window, Qt::LeftButton, {}, w.middle(second));
        const QStringList sent = w.since(from);
        QVERIFY2(sent.size() >= 2 && sent.last() == "Play" &&
                     sent.first().startsWith("Select row "),
                 qPrintable(sent.join(" | ")));
        QTRY_COMPARE(w.bridge.statusLine(), "Opening E01 at 0:00:20.000");
    }

    void aRowOfSeveralOpensAndClosesByItsTriangle_data() {
        QTest::addColumn<QString>("style");
        for (const char *style : {"twoLines", "compact", "rich"}) {
            QTest::newRow(style) << QString::fromLatin1(style);
        }
    }
    // A click on a row of several's triangle selects the row and opens it, and another closes it:
    // the triangle says which, as Finding ▸ Show Each Episode's check does, and a screen reader is
    // told so in those words, and can press it. It comes first in a row of every style, in a column
    // as tall as the row that takes the click anywhere in it; the row's members have none, and sit
    // in from the row's parts. Two quick clicks on it open and close the row, and are no
    // double-click on the row, which would open the video.
    void aRowOfSeveralOpensAndClosesByItsTriangle() {
        QFETCH(QString, style);
        Shown w({media()});
        w.settings.setRowStyle(style);
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QTRY_VERIFY(w.delegate(0) && drawnStyle(w.delegate(0)) == style);
        QObject *showEach = w.find("showEachEpisode");
        QVERIFY(showEach);
        // Row 0's triangle, wherever the list has put the row; and where a row's first part after
        // the triangle starts in it.
        const auto triangle = [&w] {
            QQuickItem *row = w.delegate(0);
            return row ? Shown::item(row, "rowDisclosure") : nullptr;
        };
        const char *first = style == "compact" ? "rowGlyph" : style == "rich" ? "rowTile" : "badge";
        const auto starts = [first](QQuickItem *row) {
            QQuickItem *part = Shown::item(row, first);
            return part ? part->mapToItem(row, QPointF(0, 0)).x() : -1.0;
        };
        QVERIFY(triangle() && triangle()->isVisible());
        QCOMPARE(triangle()->property("text").toString(), "▸");
        QCOMPARE(triangle()->mapToItem(w.delegate(0), QPointF(0, 0)), QPointF(0, 0));
        QCOMPARE(triangle()->height(), w.delegate(0)->height());
        // A point in the triangle's column, `x` and `y` from its top left. The column's first
        // 8 px are under the hold of the handle between the sidebar and the list, which takes a
        // press there.
        const auto inColumn = [&triangle](qreal x, qreal y) {
            return triangle()->mapToScene(QPointF(x, y)).toPoint();
        };
        const qreal ends =
            triangle()->mapToItem(w.delegate(0), QPointF(triangle()->width(), 0)).x();
        QVERIFY2(ends <= starts(w.delegate(0)),
                 qPrintable(QStringLiteral("the triangle ends at %1, the row's %2 starts at %3")
                                .arg(ends)
                                .arg(QLatin1String(first))
                                .arg(starts(w.delegate(0)))));
        QVERIFY(!showEach->property("checked").toBool());

        const QString toggle0 = toggling(w, 0);
        qsizetype from = w.bridge.sent.size();
        QTest::mouseClick(w.window, Qt::LeftButton, {}, inColumn(9, 1));
        QStringList sent = w.since(from);
        QVERIFY2(sent == QStringList{toggle0}, qPrintable(sent.join(" | ")));
        QTRY_COMPARE(w.rows(), 4);
        QTRY_COMPARE(triangle()->property("text").toString(), "▾");
        QTRY_VERIFY(showEach->property("checked").toBool());
        for (const int member : {1, 2}) {
            QTRY_VERIFY(w.delegate(member));
            QQuickItem *drawn = Shown::item(w.delegate(member), "rowDisclosure");
            QVERIFY2(!drawn || !drawn->isVisible(), qPrintable(QString::number(member)));
            QVERIFY2(starts(w.delegate(member)) > starts(w.delegate(0)) + 0.5,
                     qPrintable(QStringLiteral("member %1's %2 starts at %3, the row's at %4")
                                    .arg(member)
                                    .arg(QLatin1String(first))
                                    .arg(starts(w.delegate(member)))
                                    .arg(starts(w.delegate(0)))));
        }

        from = w.bridge.sent.size();
        QTest::mouseClick(w.window, Qt::LeftButton, {},
                          inColumn(triangle()->width() - 1, triangle()->height() - 1));
        sent = w.since(from);
        QVERIFY2(sent == QStringList{toggle0}, qPrintable(sent.join(" | ")));
        QTRY_COMPARE(w.rows(), 2);
        QTRY_COMPARE(triangle()->property("text").toString(), "▸");
        QTRY_VERIFY(!showEach->property("checked").toBool());

        from = w.bridge.sent.size();
        QTest::mouseDClick(w.window, Qt::LeftButton, {}, w.middle(triangle()));
        sent = w.since(from);
        QVERIFY2(sent == (QStringList{toggle0, toggle0}), qPrintable(sent.join(" | ")));
        // Review takes the actions in order: once it has answered a move sent after the clicks, it
        // has answered them too.
        QTest::keyClick(w.window, Qt::Key_J);
        QTRY_COMPARE(w.bridge.selected(), 1);
        QCOMPARE(w.rows(), 2);
        QCOMPARE(triangle()->property("text").toString(), "▸");
        QVERIFY(!showEach->property("checked").toBool());

        QAccessibleInterface *said = QAccessible::queryAccessibleInterface(triangle());
        QVERIFY(said && said->actionInterface());
        QCOMPARE(said->role(), QAccessible::Button);
        QCOMPARE(said->text(QAccessible::Name), "Show Each Episode");
        QVERIFY(said->state().checkable);
        QVERIFY(!said->state().checked);
        for (const int rows : {4, 2}) {
            from = w.bridge.sent.size();
            said->actionInterface()->doAction(QAccessibleActionInterface::pressAction());
            sent = w.since(from);
            QVERIFY2(sent == QStringList{toggle0}, qPrintable(sent.join(" | ")));
            QTRY_COMPARE(w.rows(), rows);
            QTRY_COMPARE(QAccessible::queryAccessibleInterface(triangle())->state().checked,
                         rows == 4);
        }
    }

    // A row of one keeps the triangle's room, so that its parts start where a row of several's do,
    // but draws no triangle there, and a click there is the row's; with accessibility on, a screen
    // reader is told of the one triangle there is, named for what it does, and of no glyph. Open or
    // closed, the triangle is one width, so that the row's parts stay put as it opens.
    void aRowOfOneKeepsTheTrianglesRoomAndDrawsNone() {
        QAccessible::setActive(true);
        const auto inactive = qScopeGuard([] { QAccessible::setActive(false); });
        QQmlEngine engine;
        QQmlComponent component(&engine);
        component.setData(QByteArrayLiteral(R"(
import QtQuick
import Subcheck

Window {
    width: 200
    height: 100

    Row {
        Disclosure {
            objectName: "several"
        }
        Disclosure {
            objectName: "one"
            shown: false
        }
    }
}
)"),
                          QUrl(QStringLiteral("disclosure.qml")));
        const std::unique_ptr<QObject> made(component.create());
        auto *window = qobject_cast<QQuickWindow *>(made.get());
        QVERIFY2(window, qPrintable(component.errorString()));
        window->show();
        QVERIFY(QTest::qWaitForWindowExposed(window));
        auto *several = window->findChild<QQuickItem *>("several");
        auto *one = window->findChild<QQuickItem *>("one");
        QVERIFY(several && one);
        QSignalSpy severalToggled(several, SIGNAL(toggled()));
        QSignalSpy oneToggled(one, SIGNAL(toggled()));
        QVERIFY(several->width() > 0);
        QCOMPARE(one->width(), several->width());
        QCOMPARE(several->opacity(), 1.0);
        QCOMPARE(one->opacity(), 0.0);
        const qreal closed = several->width();
        several->setProperty("open", true);
        QCOMPARE(several->property("text").toString(), "▾");
        QCOMPARE(several->width(), closed);
        const auto middle = [](QQuickItem *of) {
            return of->mapToScene(QPointF(of->width() / 2, of->height() / 2)).toPoint();
        };
        QTest::mouseClick(window, Qt::LeftButton, {}, middle(several));
        QTest::mouseClick(window, Qt::LeftButton, {}, middle(one));
        QCOMPARE(severalToggled.count(), 1);
        QCOMPARE(oneToggled.count(), 0);

        QCOMPARE(accessibleNames(QAccessible::queryAccessibleInterface(window)),
                 QStringList{"Show Each Episode"});
        QAccessibleInterface *said = QAccessible::queryAccessibleInterface(several);
        QVERIFY(said && said->actionInterface());
        QVERIFY(said->state().checked);
        said->actionInterface()->doAction(QAccessibleActionInterface::pressAction());
        QCOMPARE(severalToggled.count(), 2);
    }

    void aMemberSitsInFromItsRowAtTheSmallestAndLargestSize_data() {
        QTest::addColumn<QString>("style");
        QTest::addColumn<qreal>("points");
        for (const char *style : {"compact", "twoLines", "rich"}) {
            for (const qreal points : {6.0, 24.0}) {
                QTest::addRow("%s at %g pt", style, points) << QString::fromLatin1(style) << points;
            }
        }
    }
    // An open row's members sit in from the row's parts at every size of text, from the least
    // Settings offers to the largest: each member's first part starts right of its row's.
    void aMemberSitsInFromItsRowAtTheSmallestAndLargestSize() {
        QFETCH(QString, style);
        QFETCH(qreal, points);
        Shown w({media()});
        w.settings.setRowStyle(style);
        w.settings.setListTextSize(points);
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QTRY_VERIFY(w.find("showEachEpisode")->property("enabled").toBool());
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.rows(), 4);
        const char *first = style == "compact" ? "rowGlyph" : style == "rich" ? "rowTile" : "badge";
        const auto starts = [&w, first](int at) {
            QQuickItem *row = w.delegate(at);
            QQuickItem *part = row ? Shown::item(row, first) : nullptr;
            return part ? part->mapToItem(row, QPointF(0, 0)).x() : -1.0;
        };
        QTRY_VERIFY(w.delegate(0) && w.delegate(1) && w.delegate(2));
        const char *label = style == "compact" ? "rowGlyph" : "rowPlace";
        QCOMPARE(Shown::item(w.delegate(0), label)->property("font").value<QFont>().pointSizeF(),
                 points);
        for (const int member : {1, 2}) {
            QTRY_VERIFY2(starts(member) > starts(0) + 0.5,
                         qPrintable(QStringLiteral("member %1's %2 starts at %3, the row's at %4")
                                        .arg(member)
                                        .arg(QLatin1String(first))
                                        .arg(starts(member))
                                        .arg(starts(0))));
        }
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.rows(), 2);
    }

    // Reject, Accept and Undo sit in a row of their own under the video, at its right with Undo
    // last, under the video's control bar, which spans the row; each whole at each size of text the
    // window takes, and the details panel and the window are never narrower than the row. The
    // video's place holds the video alone. At the window's least size the row lies wholly inside
    // the panel, with room under it for a few lines of the finding: the least height counts the
    // video's place and the row as it is laid out at the panel's least width, whose bar takes more
    // lines as the text grows, and while the video is out it counts neither the place nor the bar.
    // The row takes the window's size of text, not the details panel's, takes no focus, and stays
    // where it is as the details scroll, the finding changes and a decision is made and taken back.
    void theDecisionsSitUnderTheVideo_data() {
        QTest::addColumn<qreal>("points");
        // Only for its least and most sizes.
        QTemporaryDir dir;
        WindowSettings sizes(
            std::make_unique<QSettings>(dir.path() + "/subcheck-qt.conf", QSettings::IniFormat),
            QGuiApplication::platformName());
        QTest::newRow("the least size") << sizes.leastHalfPoints() / 2.0;
        QTest::newRow("the platform's size") << qreal(0);
        // Between them, where the video's control bar first wraps onto more lines at the least
        // width, in the desktop's fonts and in DejaVu.
        QTest::newRow("14 pt") << qreal(14);
        QTest::newRow("18 pt") << qreal(18);
        QTest::newRow("the largest size") << sizes.mostHalfPoints() / 2.0;
    }
    void theDecisionsSitUnderTheVideo() {
        QFETCH(qreal, points);
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        if (points > 0) {
            w.settings.setWindowTextSize(points);
        }
        // Another size for the details panel, so that the row is seen to take the window's.
        w.settings.setDetailsTextSize(w.settings.windowTextSize() == 24 ? 6 : 24);
        QQuickItem *panel = w.item("details");
        QQuickItem *decisions = w.item("decisions");
        QQuickItem *toolbar = w.item("toolbar");
        QQuickItem *scroll = w.item("detailsScroll");
        QQuickItem *slot = w.item("videoSlot");
        QQuickItem *bar = w.item("rowBar");
        QVERIFY(panel && decisions && toolbar && scroll && slot && bar);
        QQuickItem *row = Shown::item(decisions, "decisionRow");
        QVERIFY(row);
        toTheLeastWidth(w);
        if (QTest::currentTestFailed()) {
            return;
        }
        QTRY_COMPARE(panel->width(), qreal(leastWindowWidth(w) - 160 - 260 - 2));
        const std::vector<std::pair<const char *, QString>> words = {
            {"undoButton", "Undo"}, {"rejectButton", "Reject"}, {"acceptButton", "Accept"}};
        QList<QQuickItem *> buttons;
        for (const auto &[name, text] : words) {
            QQuickItem *button = w.item(name);
            QVERIFY2(button, name);
            QCOMPARE(button->property("text").toString(), text);
            QVERIFY2(panel->isAncestorOf(button), name);
            QVERIFY2(!toolbar->isAncestorOf(button), name);
            QVERIFY2(!scroll->isAncestorOf(button), name);
            QCOMPARE(button->property("focusPolicy").value<Qt::FocusPolicy>(), Qt::NoFocus);
            QCOMPARE(button->property("font").value<QFont>().pointSizeF(),
                     w.settings.windowTextSize());
            QVERIFY2(button->width() >= button->implicitWidth() - 0.5, name);
            const QPointF at = button->mapToItem(panel, QPointF(0, 0));
            QVERIFY2(at.x() >= 0 && at.x() + button->width() <= panel->width() + 0.5, name);
            buttons << button;
        }
        QVERIFY(buttons[2]->property("highlighted").toBool());
        const auto left = [panel](QQuickItem *of) { return of->mapToItem(panel, QPointF()).x(); };
        const auto right = [&left](QQuickItem *of) { return left(of) + of->width(); };
        const qreal spacing = row->property("spacing").toReal();
        // Reject, Accept, Undo: Undo last at the row's right, the pair against it.
        QVERIFY(left(buttons[1]) < left(buttons[2]) && left(buttons[2]) < left(buttons[0]));
        QVERIFY(qAbs(right(buttons[0]) - (panel->width() - 8)) < 0.5);
        QVERIFY(qAbs(right(buttons[2]) - (left(buttons[0]) - spacing)) < 0.5);
        QVERIFY(qAbs(right(row) - (panel->width() - 8)) < 0.5);
        // Two lines, which the checks below take. The panel's least is the widest of the bar's
        // widest group, the decisions, the row under the line and the window's floor: by its terms
        // narrower than the bar's three groups beside the decisions for the first two alone, so
        // read here rather than assumed, once the row is laid out at the size of text set above,
        // as the bar's groups are as wide as they are at it only then.
        layOut(decisions);
        const qreal oneLineWidth = decisions->property("oneLineWidth").toReal();
        QVERIFY2(panel->width() < oneLineWidth,
                 qPrintable(QStringLiteral("the panel is %1 wide at its least, the row's one "
                                           "line %2")
                                .arg(panel->width())
                                .arg(oneLineWidth)));
        // The bar across the row, above the decisions.
        QVERIFY(qAbs(left(bar) - 8) < 0.5 && qAbs(right(bar) - (panel->width() - 8)) < 0.5);
        QVERIFY(bar->mapToItem(panel, QPointF(0, bar->height())).y() +
                    decisions->property("lineGap").toReal() <=
                row->mapToItem(panel, QPointF()).y() + 0.5);
        QVERIFY(!w.videoItem("controlBar")->isVisible());
        QTRY_VERIFY2(rowNotLaidOut(w).isEmpty(), qPrintable(rowNotLaidOut(w)));
        // The video's place holds the video alone, 16:9.
        QTRY_VERIFY2(
            qAbs(slot->height() - slot->width() * 9 / 16) <= 1,
            qPrintable(
                QStringLiteral("the place is %1x%2").arg(slot->width()).arg(slot->height())));
        const qreal videoBottom = slot->mapToItem(panel, QPointF(0, slot->height())).y();
        const qreal top = decisions->mapToItem(panel, QPointF()).y();
        QVERIFY(top >= videoBottom - 0.5);
        QVERIFY(top + decisions->height() <= scroll->mapToItem(panel, QPointF()).y() + 0.5);

        // At the window's least height too, the row lies wholly inside the panel, and the details'
        // view under it, scrolled to its top, shows the finding down to the foot of the first line
        // of what is in the subtitles now.
        QQuickItem *view = detailsView(w);
        QTRY_VERIFY2(offAtTheLeast(w).isEmpty(), qPrintable(offAtTheLeast(w)));
        const int leastHeight = w.window->minimumHeight();
        // The height the window counts for the row at the least width, the bar in it, is the one it
        // is laid out at.
        qreal counted = 0;
        QVERIFY(QMetaObject::invokeMethod(decisions, "heightAt", Q_RETURN_ARG(qreal, counted),
                                          Q_ARG(qreal, panel->width())));
        QVERIFY2(
            qAbs(counted - decisions->height()) <= 0.5,
            qPrintable(
                QStringLiteral("counted %1, laid out %2").arg(counted).arg(decisions->height())));

        // Where the row is in the window, kept and compared after what would move it.
        const auto sceneY = [decisions] { return decisions->mapToScene(QPointF()).y(); };
        const qreal kept = sceneY();
        QTRY_VERIFY(view->property("contentHeight").toReal() > view->height());
        view->setProperty("contentY", view->property("contentHeight").toReal() - view->height());
        QCOMPARE(sceneY(), kept);
        QTest::keyClick(w.window, Qt::Key_J);
        QTRY_COMPARE(w.bridge.selected(), 1);
        QCOMPARE(sceneY(), kept);
        QTest::keyClick(w.window, Qt::Key_A);
        QTRY_COMPARE(w.bridge.detail()->stateWord(), "Accepted");
        QCOMPARE(sceneY(), kept);
        QTest::keyClick(w.window, Qt::Key_U);
        QTRY_COMPARE(w.bridge.detail()->stateWord(), "To review");
        QCOMPARE(sceneY(), kept);
        // At the least height the subtitle's first line is whole whatever the decision, whose
        // glyph a font can lack and draw from a taller fallback: accepted and rejected too.
        for (const auto &[key, word] :
             {std::pair{Qt::Key_A, "Accepted"}, std::pair{Qt::Key_R, "Rejected"}}) {
            QTest::keyClick(w.window, key);
            QTRY_COMPARE(w.bridge.detail()->stateWord(), word);
            // Taken back before the check, so that a failed check still leaves the run as found.
            static_cast<void>(Shown::runUntil([&w] { return offAtTheLeast(w).isEmpty(); }));
            const QString off = offAtTheLeast(w);
            QTest::keyClick(w.window, Qt::Key_U);
            QTRY_COMPARE(w.bridge.detail()->stateWord(), "To review");
            QVERIFY2(off.isEmpty(), qPrintable(QStringLiteral("%1: %2").arg(word, off)));
        }
        // Nor does the least height change from one finding to the next, or with none shown.
        QCOMPARE(w.window->minimumHeight(), leastHeight);
        w.bridge.setFilter(3);
        QTRY_VERIFY(!w.bridge.detail()->shown());
        QCOMPARE(w.window->minimumHeight(), leastHeight);
        w.bridge.setFilter(0);
        QTRY_COMPARE(w.rows(), 2);

        // Nor with the view's padding, which a style that draws its scroll bar beside the finding
        // grows by the bar's width while the finding overflows, as KDE's does: at that padding the
        // subtitle's first line is still whole at the least height; and a padding at which the
        // label of what is in the subtitles now would take more lines, were the least height
        // counted from it, leaves the least height as it was. The label's words are as wide as
        // its width unwrapped, and no line holds more than its width of them.
        QQuickItem *scrollBar = nullptr;
        for (QQuickItem *child : scroll->childItems()) {
            if (child->inherits("QQuickScrollBar") &&
                child->property("orientation").toInt() == Qt::Vertical) {
                scrollBar = child;
            }
        }
        QQuickItem *nowLabel = Shown::item(w.item("nowBlock"), "blockLabel");
        QVERIFY(scrollBar && nowLabel);
        const QMetaProperty rightPadding =
            scroll->metaObject()->property(scroll->metaObject()->indexOfProperty("rightPadding"));
        const qreal padding = rightPadding.read(scroll).toReal();
        rightPadding.write(scroll, padding + scrollBar->width());
        QTRY_VERIFY2(offAtTheLeast(w).isEmpty(), qPrintable(offAtTheLeast(w)));
        QCOMPARE(w.window->minimumHeight(), leastHeight);
        const int labelLines = nowLabel->property("lineCount").toInt();
        const qreal moreLines = nowLabel->implicitWidth() / (labelLines + 2);
        rightPadding.write(scroll, padding + scrollBar->width() + nowLabel->width() - moreLines);
        QTRY_VERIFY(w.videoNotLaidOut().isEmpty());
        QCOMPARE(w.window->minimumHeight(), leastHeight);
        QVERIFY(rightPadding.reset(scroll));
        QTRY_VERIFY2(offAtTheLeast(w).isEmpty(), qPrintable(offAtTheLeast(w)));

        // A frame drawn around the view, which a style pads the view by on each side whatever the
        // finding, as KDE's does by its background's padding where it frames the view, narrows
        // the width the label of what is in the subtitles now is counted at by as much, less what
        // the panel's least width grows by, as the room it keeps for One by One's row under the
        // line counts the frame too, so that the label never takes more lines than the least
        // height counts; one not drawn narrows nothing. The subtitle's first line is still whole
        // at the least height either way.
        QQuickItem *nowBlock = w.item("nowBlock");
        const auto least = [nowBlock] { return nowBlock->property("leastWidth").toReal(); };
        const qreal unframed = least();
        const auto detailsLeast = [&w] { return w.window->property("detailsLeast").toInt(); };
        const int unframedLeast = detailsLeast();
        QQmlComponent frameKind(&w.engine);
        frameKind.setData("import QtQuick\nItem { property real leftPadding: 3; property real "
                          "rightPadding: 5 }",
                          QUrl());
        std::unique_ptr<QObject> made(frameKind.create());
        auto *frame = qobject_cast<QQuickItem *>(made.get());
        QVERIFY2(frame, qPrintable(frameKind.errorString()));
        const QMetaProperty leftPadding =
            scroll->metaObject()->property(scroll->metaObject()->indexOfProperty("leftPadding"));
        // The style's own background, put back after as it was found, so that the rest of the
        // test lays out as the style does. A control hides the background it gives up, and given
        // it back, shows it only once what the style binds its visibility to changes. The
        // paddings go back first, as a style that pads the view by its background's padding sets
        // them again when the background comes back.
        auto *styleFrame = scroll->property("background").value<QQuickItem *>();
        const bool styleFrameShown = styleFrame && styleFrame->isVisible();
        {
            const auto unframe =
                qScopeGuard([scroll, styleFrame, styleFrameShown, &leftPadding, &rightPadding] {
                    leftPadding.reset(scroll);
                    rightPadding.reset(scroll);
                    scroll->setProperty("background", QVariant::fromValue(styleFrame));
                    if (styleFrame) {
                        styleFrame->setVisible(styleFrameShown);
                    }
                });
            QVERIFY(scroll->setProperty("background", QVariant::fromValue(frame)));
            leftPadding.write(scroll, leftPadding.read(scroll).toReal() + 3);
            rightPadding.write(scroll, padding + 5);
            QTRY_VERIFY2(qAbs(least() - (unframed - 8 + (detailsLeast() - unframedLeast))) < 0.5,
                         qPrintable(QStringLiteral("counted at %1, %2 unframed; the panel's least "
                                                   "%3, %4 unframed")
                                        .arg(least())
                                        .arg(unframed)
                                        .arg(detailsLeast())
                                        .arg(unframedLeast)));
            QTRY_VERIFY2(offAtTheLeast(w).isEmpty(), qPrintable(offAtTheLeast(w)));
            QVERIFY(w.window->minimumHeight() >= leastHeight);
            frame->setVisible(false);
            QTRY_COMPARE(least(), unframed);
        }
        QTRY_COMPARE(least(), unframed);
        QTRY_VERIFY2(offAtTheLeast(w).isEmpty(), qPrintable(offAtTheLeast(w)));
        QCOMPARE(w.window->minimumHeight(), leastHeight);

        // Out, the least height no longer counts the video's place nor the bar's part of the row,
        // which the row is shorter by, and back in it counts both again.
        const int held = w.window->minimumHeight();
        const qreal place = slot->height();
        const qreal rowIn = decisions->height();
        QObject *popOut = w.find("popOutVideo");
        QVERIFY(popOut);
        QVERIFY(QMetaObject::invokeMethod(popOut, "trigger"));
        QTRY_VERIFY(!bar->isVisible());
        QTRY_VERIFY2(qAbs(w.window->minimumHeight() -
                          std::max(480.0, held - place - (rowIn - decisions->height()))) <= 1,
                     qPrintable(QStringLiteral("held, the least height %1, the place %2 tall, the "
                                               "row %3; out, %4, the row %5")
                                    .arg(held)
                                    .arg(place)
                                    .arg(rowIn)
                                    .arg(w.window->minimumHeight())
                                    .arg(decisions->height())));
        QVERIFY(QMetaObject::invokeMethod(popOut, "trigger"));
        QTRY_COMPARE(w.window->minimumHeight(), held);
        QVERIFY(bar->isVisible());
        QTRY_VERIFY(w.videoNotLaidOut().isEmpty());

        // The least height is counted at the details panel's least width, whatever its width now,
        // at which the label of what is in the subtitles now can take fewer lines.
        QQuickItem *list = w.item("findings");
        QVERIFY(list);
        w.window->resize(w.window->width() + 400, w.window->height());
        QTRY_VERIFY(w.videoNotLaidOut().isEmpty());
        w.drag(list, panel, -150);
        QTRY_VERIFY(panel->width() > leastWindowWidth(w) - 160 - 260 - 2 + 100);
        QTRY_VERIFY(w.videoNotLaidOut().isEmpty());
        QCOMPARE(w.window->minimumHeight(), leastHeight);
    }

    // Undo is as wide as its words and the style's paddings, and Reject, Accept, Cancel and the
    // edit's Accept as the widest of their four, not the style's least width for a button, which,
    // counted for a decision whose words are narrower, would keep the bar and the decisions off one
    // line in a panel that holds both at their words' widths. The four are one width so that each
    // pair reads as a pair and an edit's swap of one pair for the other moves no edge. Each one's
    // content is as wide as its text in its own font too, to within 2 px: where a style's button
    // counts no width for its content, as one that draws the words in its background does, both
    // sides of each width check are paddings alone, however wide. At the least size of text, the
    // platform's and the largest.
    void theDecisionsAreAsWideAsTheirWords_data() {
        QTest::addColumn<qreal>("points");
        // Only for its least and most sizes.
        QTemporaryDir dir;
        WindowSettings sizes(
            std::make_unique<QSettings>(dir.path() + "/subcheck-qt.conf", QSettings::IniFormat),
            QGuiApplication::platformName());
        QTest::newRow("the least size") << sizes.leastHalfPoints() / 2.0;
        QTest::newRow("the platform's size") << qreal(0);
        QTest::newRow("the largest size") << sizes.mostHalfPoints() / 2.0;
    }
    void theDecisionsAreAsWideAsTheirWords() {
        QFETCH(qreal, points);
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        if (points > 0) {
            w.settings.setWindowTextSize(points);
        }
        QQuickItem *decisions = w.item("decisions");
        QQuickItem *reject = w.item("rejectButton");
        QQuickItem *accept = w.item("acceptButton");
        QVERIFY(decisions && reject && accept);
        for (const char *name : {"undoButton", "cancelButton", "saveButton"}) {
            QVERIFY2(w.item(name), name);
        }
        // Each at the size set before a width is read.
        for (const char *name :
             {"undoButton", "rejectButton", "acceptButton", "cancelButton", "saveButton"}) {
            QTRY_COMPARE(w.item(name)->property("font").value<QFont>().pointSizeF(),
                         w.settings.windowTextSize());
        }
        // Read from each button, its words and its paddings, as the font the scene draws them in
        // is the one that counts.
        const auto words = [&w](const char *name) {
            QQuickItem *button = w.item(name);
            return button->property("implicitContentWidth").toReal() +
                   button->property("leftPadding").toReal() +
                   button->property("rightPadding").toReal();
        };
        const auto implicitWidth = [&w](const char *name) { return w.item(name)->implicitWidth(); };
        const auto said = [&](const char *name, qreal expected) {
            return QStringLiteral("%1 is %2 wide, where it should be %3; its words and paddings %4")
                .arg(QLatin1String(name))
                .arg(implicitWidth(name))
                .arg(expected)
                .arg(words(name));
        };
        QVERIFY2(qAbs(implicitWidth("undoButton") - words("undoButton")) <= 0.5,
                 qPrintable(said("undoButton", words("undoButton"))));
        const std::vector<const char *> four = {"rejectButton", "acceptButton", "cancelButton",
                                                "saveButton"};
        qreal widest = 0;
        for (const char *name : four) {
            widest = std::max(widest, words(name));
        }
        for (const char *name : four) {
            QVERIFY2(qAbs(implicitWidth(name) - widest) <= 0.5, qPrintable(said(name, widest)));
        }
        // Each text measured in Qt Quick, in the button's font: a QFontMetricsF made here can
        // resolve the font to another face than the scene's text does. Each content is read
        // against it with 2 px to spare, for a text drawn another way, whose hinted advances can
        // differ from this measure's; a fixed slack, not the paddings, as wide paddings would pass
        // a content of no width.
        QQmlComponent metricsKind(&w.engine);
        metricsKind.setData("import QtQuick\nTextMetrics {}", QUrl());
        std::unique_ptr<QObject> metrics(metricsKind.create());
        QVERIFY2(metrics, qPrintable(metricsKind.errorString()));
        for (const char *name :
             {"undoButton", "rejectButton", "acceptButton", "cancelButton", "saveButton"}) {
            QQuickItem *button = w.item(name);
            QVERIFY(metrics->setProperty("font", button->property("font")));
            QVERIFY(metrics->setProperty("text", button->property("text")));
            const qreal text = metrics->property("advanceWidth").toReal();
            const qreal content = button->property("implicitContentWidth").toReal();
            QVERIFY2(content >= text - 2,
                     qPrintable(QStringLiteral("%1's content is %2 wide, its text %3")
                                    .arg(QLatin1String(name))
                                    .arg(content)
                                    .arg(text)));
        }
        layOut(decisions);
        // Laid out, one width.
        QCOMPARE(reject->width(), accept->width());
    }

    // Accept and Reject act on the finding shown, so with none to act on they are greyed, never
    // hidden, so that the row under the video keeps its place: while a greyed episode's log shows
    // in the finding's place, while Settings holds the keys and while the filter shows no finding.
    // Undo is neither hidden nor greyed in any of them. A click on one then asks review nothing.
    // The Finding menu's Accept, Reject and Back to Undecided, and with them their keys, follow the
    // same rule.
    void acceptAndRejectGreyWithNoFindingToActOn() {
        Shown w({clean(), media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QTRY_VERIFY(w.item("episode0") && w.item("filter2") && w.delegate(0));
        QQuickItem *accept = w.item("acceptButton");
        QQuickItem *reject = w.item("rejectButton");
        QQuickItem *undo = w.item("undoButton");
        QQuickItem *row = w.item("decisions");
        QVERIFY(accept && reject && undo && row);
        // Whether each is enabled and whether it shows, Accept's, Reject's, then Undo's, which
        // never waits for a finding, and the row's, which shows.
        const auto state = [accept, reject, undo, row] {
            return QList<bool>{accept->property("enabled").toBool(),
                               accept->isVisible(),
                               reject->property("enabled").toBool(),
                               reject->isVisible(),
                               undo->property("enabled").toBool(),
                               undo->isVisible(),
                               row->isVisible()};
        };
        const QList<bool> enabled{true, true, true, true, true, true, true};
        const QList<bool> greyed{false, true, false, true, true, true, true};
        // Whether the Finding menu's Accept, Reject and Back to Undecided are each enabled.
        const auto items = [&w] {
            QList<bool> each;
            for (const char *name : {"accept", "reject", "clear"}) {
                each << w.find(name)->property("enabled").toBool();
            }
            return each;
        };
        const QList<bool> itemsOn{true, true, true};
        const QList<bool> itemsOff{false, false, false};
        QTRY_VERIFY(w.bridge.detail()->shown());
        QTRY_COMPARE(state(), enabled);
        QCOMPARE(items(), itemsOn);

        w.click(w.item("episode0"));
        QTRY_VERIFY(w.bridge.showingEpisode());
        QTRY_COMPARE(state(), greyed);
        QCOMPARE(items(), itemsOff);
        qsizetype from = w.bridge.sent.size();
        w.click(accept);
        w.click(reject);
        QCOMPARE(w.since(from), QStringList());
        w.click(w.delegate(w.bridge.selected()));
        QTRY_VERIFY(!w.bridge.showingEpisode());
        QTRY_COMPARE(state(), enabled);
        QCOMPARE(items(), itemsOn);

        QQuickWindow *settings = w.settingsWindow();
        QVERIFY(settings);
        QTest::keyClick(w.window, Qt::Key_Comma, Qt::ControlModifier);
        QTRY_VERIFY(settings->isVisible());
        QCOMPARE(state(), greyed);
        QCOMPARE(items(), itemsOff);
        QTest::keyClick(settings, Qt::Key_Escape);
        QTRY_VERIFY(!settings->isVisible());
        QCOMPARE(state(), enabled);
        QCOMPARE(items(), itemsOn);

        w.click(w.item("filter2"));
        QTRY_COMPARE(w.rows(), 0);
        QTRY_VERIFY(!w.bridge.detail()->shown());
        QTRY_COMPARE(state(), greyed);
        QCOMPARE(items(), itemsOff);
        from = w.bridge.sent.size();
        w.click(accept);
        w.click(reject);
        for (const Qt::Key key : {Qt::Key_A, Qt::Key_R, Qt::Key_X}) {
            QTest::keyClick(w.window, key);
        }
        QCOMPARE(w.since(from), QStringList());
    }

    // E opens the edit: the fix's line gives way to a field in its font holding review's wording,
    // the cursor at its end, and the field has the keys. What is typed asks review nothing until
    // Return saves it, which accepts the finding and closes the field. The keypad's Enter saves as
    // Return does. Both decisions are undone, so that the run is left as found.
    void editWordingOpensTheFieldWithReviewsWordingAndSaves() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *field = inEdit(w, "editField");
        QQuickItem *line = inEdit(w, "blockLine");
        QVERIFY(field && line);
        QVERIFY(!field->isVisible());
        QTRY_VERIFY(w.find("edit")->property("enabled").toBool());

        qsizetype from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_E);
        QTRY_VERIFY(w.since(from) == QStringList{"Edit"});
        QTRY_VERIFY(field->hasActiveFocus());
        QVERIFY(field->isVisible());
        QVERIFY(!line->isVisible());
        const QString wording = w.bridge.editWording();
        QVERIFY(!wording.isEmpty());
        QCOMPARE(field->property("text").toString(), wording);
        QCOMPARE(field->property("cursorPosition").toInt(), wording.size());
        QCOMPARE(field->property("font").value<QFont>(), line->property("font").value<QFont>());

        typeIn(w, "!");
        QCOMPARE(field->property("text").toString(), wording + "!");
        QTRY_VERIFY(w.since(from) == QStringList{"Edit"});
        QTest::keyClick(w.window, Qt::Key_Return);
        QCOMPARE(w.since(from), (QStringList{"Edit", "Reword " + wording + "!"}));
        QTRY_COMPARE(w.decision(0), "Accepted");
        QTRY_VERIFY(!field->isVisible());
        QVERIFY(line->isVisible());

        // The accept moved on, to the row the second edit is of.
        QTRY_COMPARE(w.bridge.selected(), 1);
        from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_E);
        QTRY_VERIFY(field->hasActiveFocus());
        const QString second = w.bridge.editWording();
        QCOMPARE(field->property("text").toString(), second);
        QTest::keyClick(w.window, Qt::Key_Enter, Qt::KeypadModifier);
        QCOMPARE(w.since(from), (QStringList{"Edit", "Reword " + second}));
        QTRY_COMPARE(w.decision(1), "Accepted");
        QTRY_VERIFY(!field->isVisible());

        QTest::keyClick(w.window, Qt::Key_U);
        QTRY_COMPARE(w.decision(1), "To review");
        QTest::keyClick(w.window, Qt::Key_U);
        QTRY_COMPARE(w.decision(0), "To review");
    }

    // The edit's Accept leaves the field open with the words typed, and Cancel beside it, until
    // review's answer to the save moves on to the next row: no change before it shows the field
    // gone or its words other than those typed. The accept is undone, so that the run is left as
    // found.
    void theEditsFieldKeepsTheWordsTypedUntilTheSaveMovesOn() {
        // At each change: whether the field shows, its words, whether Cancel shows, and the row
        // selected. Declared before the window, whose bridge the handler below writes it from, so
        // that it outlives it.
        QList<std::tuple<bool, QString, bool, int>> seen;
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *field = inEdit(w, "editField");
        QQuickItem *cancel = w.item("cancelButton");
        QVERIFY(field && cancel);
        QTRY_VERIFY(w.find("edit")->property("enabled").toBool());
        QTest::keyClick(w.window, Qt::Key_E);
        QTRY_VERIFY(field->hasActiveFocus());
        const QString typed = w.bridge.editWording() + "!";
        typeIn(w, "!");
        QCOMPARE(field->property("text").toString(), typed);
        QObject::connect(&w.bridge, &SessionBridge::summaryChanged, &w.bridge, [&] {
            seen << std::tuple{field->isVisible(), field->property("text").toString(),
                               cancel->isVisible(), w.bridge.selected()};
        });

        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.decision(0), "Accepted");
        QTRY_COMPARE(w.bridge.selected(), 1);
        for (const auto &[shown, text, cancelShown, selected] : seen) {
            if (selected == 1) {
                break;
            }
            QVERIFY(shown);
            QCOMPARE(text, typed);
            QVERIFY(cancelShown);
        }

        QTest::keyClick(w.window, Qt::Key_U);
        QTRY_COMPARE(w.decision(0), "To review");
    }

    // A change of review's that keeps the edit open, as a failed save's answer does, leaves the
    // field as it was, open, with the keys and the words typed, and the status bar says why it is
    // still open. Review is held back once it has gone quiet, and its last change stood in for
    // with the save's failure.
    void aChangeThatKeepsTheEditOpenKeepsTheWordsTyped() {
        // Review's last change. Declared before the window, whose bridge's handler below writes
        // it, so that it outlives the handler.
        std::optional<subcheck_ffi::Event::kChanged> last;
        Shown w({media()});
        QObject::connect(&w.bridge, &SessionBridge::eventArrived, &w.bridge,
                         [&w, &last](const subcheck_ffi::Event &e) {
                             const auto *change =
                                 std::get_if<subcheck_ffi::Event::kChanged>(&e.get_variant());
                             if (change && !w.bridge.holding) {
                                 last = *change;
                             }
                         });
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *field = inEdit(w, "editField");
        QVERIFY(field);
        QTRY_VERIFY(w.find("edit")->property("enabled").toBool());
        QTest::keyClick(w.window, Qt::Key_E);
        QTRY_VERIFY(field->hasActiveFocus());
        typeIn(w, "abc");
        const QString typed = field->property("text").toString();
        QVERIFY(typed.endsWith("abc"));

        untilReviewQuiet(w);
        w.bridge.holding = true;
        QVERIFY(last && last->summary.edit);
        subcheck_ffi::Summary failed = last->summary;
        failed.status = subcheck_ffi::Status(subcheck_ffi::Status::kFailed{
            subcheck_ffi::Failure(subcheck_ffi::Failure::kSave{}), "disk full"});
        QSignalSpy changed(&w.bridge, &SessionBridge::summaryChanged);
        emit w.bridge.eventArrived(subcheck_ffi::Event(subcheck_ffi::Event::kChanged{
            std::nullopt, failed, std::nullopt, std::nullopt, std::nullopt, std::nullopt}));
        QTRY_COMPARE(changed.count(), 1);
        QCOMPARE(w.find("statusLine")->property("text").toString(), "Not saved: disk full");
        QVERIFY(field->isVisible());
        QVERIFY(field->hasActiveFocus());
        QCOMPARE(field->property("text").toString(), typed);
    }

    // Esc in the field, or Cancel, ends the edit, as review is asked to. The edit's Accept with no
    // wording is refused by review, on the status bar, and the edit goes on, the field with the
    // keys.
    void escOrCancelEndsTheEditAndAnEmptyWordingIsRefused() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *field = inEdit(w, "editField");
        QQuickItem *save = w.item("saveButton");
        QQuickItem *cancel = w.item("cancelButton");
        QVERIFY(field && save && cancel);
        QCOMPARE(save->property("text").toString(), "Accept");
        QVERIFY(save->property("highlighted").toBool());
        QCOMPARE(cancel->property("text").toString(), "Cancel");
        for (QQuickItem *button : {save, cancel}) {
            QCOMPARE(button->property("focusPolicy").value<Qt::FocusPolicy>(), Qt::NoFocus);
        }
        QTRY_VERIFY(w.find("edit")->property("enabled").toBool());

        QTest::keyClick(w.window, Qt::Key_E);
        QTRY_VERIFY(field->hasActiveFocus());
        QTest::keyClick(w.window, Qt::Key_Escape);
        QCOMPARE(w.bridge.sent, (QStringList{"SetFollowing on", "Edit", "CancelEdit"}));
        QTRY_VERIFY(!field->isVisible());

        QTRY_VERIFY(w.find("edit")->property("enabled").toBool());
        QMetaObject::invokeMethod(w.find("edit"), "trigger");
        QTRY_VERIFY(field->hasActiveFocus());
        QVERIFY(cancel->isVisible());
        w.click(cancel);
        QCOMPARE(w.bridge.sent.mid(3), (QStringList{"Edit", "CancelEdit"}));
        QTRY_VERIFY(!field->isVisible());

        QTRY_VERIFY(w.find("edit")->property("enabled").toBool());
        QTest::keyClick(w.window, Qt::Key_E);
        QTRY_VERIFY(field->hasActiveFocus());
        field->setProperty("text", QString());
        const qsizetype from = w.bridge.sent.size();
        w.click(save);
        QCOMPARE(w.since(from), QStringList{"Reword "});
        QTRY_COMPARE(w.bridge.statusLine(), "The wording cannot be empty");
        QVERIFY(w.bridge.editing());
        QVERIFY(field->isVisible());
        QVERIFY(field->hasActiveFocus());
        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(!field->isVisible());
        QCOMPARE(w.decision(0), "To review");
    }

    // While an edit is open, Cancel and the edit's Accept stand exactly in Reject's and Accept's
    // places in the row of decisions, against Undo, so that the swap moves no edge, and Reject and
    // Accept are back once it ends: at each size of text the window takes, in the window at its
    // least width, and with the video in or out, where the row is the panel's first and holds no
    // control bar. The two take the window's size of text and no focus, and lie whole inside the
    // panel before Undo, none over another; Undo, last at the row's right, never moves; the row's
    // height, the panel's least width and the window's are as they were.
    void anEditSwapsRejectAndAcceptForItsCancelAndAccept_data() {
        QTest::addColumn<qreal>("points");
        QTest::addColumn<bool>("out");
        const std::vector<std::pair<const char *, qreal>> sizes = {
            {"the platform's size", 0}, {"14 pt", 14}, {"18 pt", 18}, {"24 pt", 24}};
        for (const auto &[size, points] : sizes) {
            QTest::addRow("%s, the video in", size) << points << false;
            QTest::addRow("%s, the video out", size) << points << true;
        }
    }
    void anEditSwapsRejectAndAcceptForItsCancelAndAccept() {
        QFETCH(qreal, points);
        QFETCH(bool, out);
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        if (points > 0) {
            w.settings.setWindowTextSize(points);
        }
        QQuickItem *panel = w.item("details");
        QQuickItem *decisions = w.item("decisions");
        QQuickItem *fixed = w.item("fixedBlock");
        QQuickItem *scroll = w.item("detailsScroll");
        QQuickItem *undo = w.item("undoButton");
        QQuickItem *reject = w.item("rejectButton");
        QQuickItem *accept = w.item("acceptButton");
        QQuickItem *cancel = w.item("cancelButton");
        QQuickItem *save = w.item("saveButton");
        QObject *popOut = w.find("popOutVideo");
        QVERIFY(panel && decisions && fixed && scroll && undo && reject && accept && cancel &&
                save && popOut);
        QQuickItem *row = Shown::item(decisions, "decisionRow");
        QVERIFY(row);
        if (out) {
            QVERIFY(QMetaObject::invokeMethod(popOut, "trigger"));
            QTRY_VERIFY(w.window->property("videoOut").toBool());
            QTRY_VERIFY(!w.item("videoSlot")->isVisible());
            QVERIFY(!w.item("rowBar")->isVisible());
            QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));
        }
        toTheLeastWidth(w);
        if (QTest::currentTestFailed()) {
            return;
        }
        QTRY_COMPARE(panel->width(), qreal(leastWindowWidth(w) - 160 - 260 - 2));
        const auto leftEdge = [panel](QQuickItem *of) {
            return of->mapToItem(panel, QPointF()).x();
        };
        const auto rightEdge = [panel](QQuickItem *of) {
            return of->mapToItem(panel, QPointF(of->width(), 0)).x();
        };
        layOut(panel);
        // Reject's and Accept's places, left and right edges, with no edit open.
        const QList<std::pair<qreal, qreal>> places = {{leftEdge(reject), rightEdge(reject)},
                                                       {leftEdge(accept), rightEdge(accept)}};
        const qreal undoLeft = leftEdge(undo);
        const qreal spacing = row->property("spacing").toReal();
        const qreal rowTall = decisions->height();
        const qreal least = panel->property("leastWidth").toReal();
        const int leastWindow = w.window->minimumWidth();
        // What keeps the row from showing `shown` then Undo, each of `shown` whole, inside the
        // panel and clear of the one before it, each in the place Reject or Accept, in their order,
        // had with no edit open, the last against Undo, and Undo where it was, at the panel's right
        // less the row's padding, from hiding `hidden`, and from being as tall as it was, which
        // would move the details' view under it, said; nothing once it does.
        const auto offRow = [&](const QList<QQuickItem *> &shown,
                                const QList<QQuickItem *> &hidden) {
            layOut(panel);
            QStringList said;
            for (QQuickItem *button : hidden) {
                if (button->isVisible()) {
                    said << QStringLiteral("%1 shows").arg(button->objectName());
                }
            }
            QQuickItem *before = nullptr;
            for (qsizetype i = 0; i < shown.size(); ++i) {
                QQuickItem *button = shown[i];
                const QString name = button->objectName();
                const qreal left = leftEdge(button);
                const auto &[placeLeft, placeRight] = places[i];
                if (qAbs(left - placeLeft) > 0.5 || qAbs(rightEdge(button) - placeRight) > 0.5) {
                    said << QStringLiteral("%1 spans %2 to %3, its place %4 to %5")
                                .arg(name)
                                .arg(left)
                                .arg(rightEdge(button))
                                .arg(placeLeft)
                                .arg(placeRight);
                }
                if (!button->isVisible()) {
                    said << QStringLiteral("%1 is hidden").arg(name);
                }
                if (button->width() < button->implicitWidth() - 0.5) {
                    said << QStringLiteral("%1 is %2 wide, its words %3")
                                .arg(name)
                                .arg(button->width())
                                .arg(button->implicitWidth());
                }
                if (left < -0.5 || rightEdge(button) > panel->width() + 0.5) {
                    said << QStringLiteral("%1 spans %2 to %3 in a panel %4 wide")
                                .arg(name)
                                .arg(left)
                                .arg(rightEdge(button))
                                .arg(panel->width());
                }
                if (before && left < rightEdge(before) - 0.5) {
                    said << QStringLiteral("%1 starts at %2, before %3 ends at %4")
                                .arg(name)
                                .arg(left)
                                .arg(before->objectName())
                                .arg(rightEdge(before));
                }
                before = button;
            }
            // Undo never moves as an edit opens or ends, and the pair that shows stands against
            // it.
            if (qAbs(leftEdge(undo) - undoLeft) > 0.5) {
                said
                    << QStringLiteral("Undo is at %1, was at %2").arg(leftEdge(undo)).arg(undoLeft);
            }
            if (qAbs(rightEdge(undo) - (panel->width() - 8)) > 0.5) {
                said << QStringLiteral("Undo ends at %1, the panel's right less 8 at %2")
                            .arg(rightEdge(undo))
                            .arg(panel->width() - 8);
            }
            if (qAbs(rightEdge(before) - (leftEdge(undo) - spacing)) > 0.5) {
                said << QStringLiteral("%1 ends at %2, Undo starts at %3")
                            .arg(before->objectName())
                            .arg(rightEdge(before))
                            .arg(leftEdge(undo));
            }
            if (qAbs(decisions->height() - rowTall) > 0.5) {
                said << QStringLiteral("the row is %1 tall, was %2")
                            .arg(decisions->height())
                            .arg(rowTall);
            }
            return said.join(QStringLiteral("; "));
        };
        QVERIFY2(offRow({reject, accept}, {cancel, save}).isEmpty(),
                 qPrintable(offRow({reject, accept}, {cancel, save})));

        QTRY_VERIFY(w.find("edit")->property("enabled").toBool());
        QTest::keyClick(w.window, Qt::Key_E);
        QTRY_VERIFY(inEdit(w, "editField")->hasActiveFocus());
        QTRY_VERIFY2(offRow({cancel, save}, {reject, accept}).isEmpty(),
                     qPrintable(offRow({cancel, save}, {reject, accept})));
        for (QQuickItem *button : {cancel, save}) {
            const QByteArray name = button->objectName().toUtf8();
            QVERIFY2(panel->isAncestorOf(button), name);
            QVERIFY2(decisions->isAncestorOf(button), name);
            QVERIFY2(!fixed->isAncestorOf(button), name);
            QVERIFY2(!scroll->isAncestorOf(button), name);
            QCOMPARE(button->property("focusPolicy").value<Qt::FocusPolicy>(), Qt::NoFocus);
            QCOMPARE(button->property("font").value<QFont>().pointSizeF(),
                     w.settings.windowTextSize());
        }
        QCOMPARE(cancel->property("text").toString(), "Cancel");
        QCOMPARE(save->property("text").toString(), "Accept");
        QVERIFY(save->property("highlighted").toBool());
        QCOMPARE(panel->property("leastWidth").toReal(), least);
        QCOMPARE(w.window->minimumWidth(), leastWindow);
        if (out) {
            // The row is the panel's first, at its top, as it is with no edit open.
            QCOMPARE(decisions->mapToItem(panel, QPointF()).y(),
                     panel->property("topPadding").toReal());
        }

        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(!w.bridge.editing());
        QTRY_VERIFY2(offRow({reject, accept}, {cancel, save}).isEmpty(),
                     qPrintable(offRow({reject, accept}, {cancel, save})));
        QCOMPARE(panel->property("leastWidth").toReal(), least);
        QCOMPARE(w.window->minimumWidth(), leastWindow);
    }

    // An edit, opened by E, a click on the line or Finding ▸ Edit Wording…, and ended, moves
    // nothing below the fix, at each size of text the details panel takes, and in One by One, at
    // its larger line: the field takes the line's place, in the room the line keeps, and the block
    // grows no row of buttons. Its height, and where One by One's row under the line, its banners,
    // its mark, Why and the disclosure of its particulars start in the details' column, are the
    // same while the edit is open and once it has ended as before.
    void anEditMovesNothingBelowTheFix_data() {
        QTest::addColumn<qreal>("points");
        QTest::addColumn<QString>("how");
        QTest::addColumn<QString>("layout");
        // Only for its least size, the smallest the Settings window lets a person set, where the
        // field's own padding is the most of its height against the line's room.
        QTemporaryDir dir;
        WindowSettings least(
            std::make_unique<QSettings>(dir.path() + "/subcheck-qt.conf", QSettings::IniFormat),
            QGuiApplication::platformName());
        const std::vector<std::pair<const char *, qreal>> sizes = {
            {"the least size", least.leastHalfPoints() / 2.0},
            {"the platform's size", 0},
            {"14 pt", 14},
            {"18 pt", 18},
            {"24 pt", 24}};
        const std::vector<std::pair<const char *, const char *>> hows = {
            {"E", "E"}, {"a click on the line", "click"}, {"Finding ▸ Edit Wording…", "edit"}};
        for (const auto &[size, points] : sizes) {
            for (const auto &[name, how] : hows) {
                QTest::addRow("%s, by %s", size, name)
                    << points << QString::fromLatin1(how) << QStringLiteral("list");
            }
        }
        QTest::newRow("One by One, the platform's size, E")
            << qreal(0) << QStringLiteral("E") << QStringLiteral("oneByOne");
        QTest::newRow("One by One, 24 pt, E")
            << qreal(24) << QStringLiteral("E") << QStringLiteral("oneByOne");
    }
    void anEditMovesNothingBelowTheFix() {
        QFETCH(qreal, points);
        QFETCH(QString, how);
        QFETCH(QString, layout);
        Shown w({media()});
        w.settings.setLayout(layout);
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        if (points > 0) {
            w.settings.setDetailsTextSize(points);
        }
        QQuickItem *panel = w.item("details");
        QQuickItem *fixed = w.item("fixedBlock");
        QQuickItem *line = inEdit(w, "blockLine");
        QQuickItem *field = inEdit(w, "editField");
        QQuickItem *area = inEdit(w, "rewordArea");
        QVERIFY(panel && fixed && line && field && area);
        QTRY_VERIFY(w.bridge.detail()->shown());
        // In view, for the click on the line.
        roomForTheFix(w);
        if (QTest::currentTestFailed()) {
            return;
        }
        auto *column = detailsView(w)->property("contentItem").value<QQuickItem *>();
        QVERIFY(column);
        // The block's height, and where each part below it that shows starts in the details'
        // column, as laid out next, by name.
        const auto measured = [panel, fixed, column] {
            layOut(panel);
            QList<std::pair<QString, qreal>> each{{QStringLiteral("fixedBlock"), fixed->height()}};
            for (const char *name : {"steps", "banners", "mark", "reason", "technical"}) {
                QQuickItem *part = Shown::item(panel, name);
                if (part && part->isVisible()) {
                    each.append(
                        {QString::fromLatin1(name), part->mapToItem(column, QPointF()).y()});
                }
            }
            return each;
        };
        const QList<std::pair<QString, qreal>> before = measured();
        QStringList shown;
        for (const auto &part : before) {
            shown << part.first;
        }
        QVERIFY2(shown.contains("reason") && shown.contains("technical") &&
                     shown.contains("steps") == (layout == "oneByOne"),
                 qPrintable(shown.join(QStringLiteral(", "))));
        // What differs from `before`, said; nothing when all is as it was.
        const auto moved = [&measured, &before] {
            const QList<std::pair<QString, qreal>> now = measured();
            QStringList said;
            if (now.size() != before.size()) {
                said << QStringLiteral("%1 parts measured, of %2")
                            .arg(now.size())
                            .arg(before.size());
            }
            for (qsizetype i = 0; i < std::min(now.size(), before.size()); ++i) {
                if (now[i].first != before[i].first ||
                    qAbs(now[i].second - before[i].second) > 0.5) {
                    said << QStringLiteral("%1 %2, was %3 %4")
                                .arg(now[i].first)
                                .arg(now[i].second)
                                .arg(before[i].first)
                                .arg(before[i].second);
                }
            }
            return said.join(QStringLiteral("; "));
        };

        QTRY_VERIFY(w.find("edit")->property("enabled").toBool());
        const qsizetype from = w.bridge.sent.size();
        if (how == "E") {
            QTest::keyClick(w.window, Qt::Key_E);
        } else if (how == "click") {
            QTRY_VERIFY(area->isVisible());
            QVERIFY(inDetailsView(w, line));
            w.click(line);
        } else {
            QVERIFY(QMetaObject::invokeMethod(w.find("edit"), "trigger"));
        }
        QTRY_VERIFY(w.since(from) == QStringList{"Edit"});
        QTRY_VERIFY(field->hasActiveFocus());
        QVERIFY2(moved().isEmpty(), qPrintable(moved()));
        QVERIFY2(field->height() <= line->height() + 0.5,
                 qPrintable(QStringLiteral("the field is %1 tall, the line's room %2")
                                .arg(field->height())
                                .arg(line->height())));

        QTest::keyClick(w.window, Qt::Key_Escape);
        QCOMPARE(w.since(from), (QStringList{"Edit", "CancelEdit"}));
        QTRY_VERIFY(!w.bridge.editing());
        QTRY_VERIFY(line->isVisible());
        QVERIFY2(moved().isEmpty(), qPrintable(moved()));
    }

    // The edit's Accept under the video saves the words typed in the field, not review's wording,
    // and accepts the finding; Cancel there ends the edit and decides nothing. The decision is
    // undone, so that the run is left as found.
    void theEditsAcceptUnderTheVideoSavesTheWordsTyped() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *field = inEdit(w, "editField");
        QQuickItem *save = w.item("saveButton");
        QQuickItem *cancel = w.item("cancelButton");
        QVERIFY(field && save && cancel);
        QTRY_VERIFY(w.find("edit")->property("enabled").toBool());

        qsizetype from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_E);
        QTRY_VERIFY(field->hasActiveFocus());
        const QString wording = w.bridge.editWording();
        QTest::keyClick(w.window, Qt::Key_X);
        QCOMPARE(field->property("text").toString(), wording + "x");
        QTRY_VERIFY(save->isVisible());
        w.click(save);
        QCOMPARE(w.since(from), (QStringList{"Edit", "Reword " + wording + "x"}));
        QTRY_COMPARE(w.decision(0), "Accepted");
        QTRY_VERIFY(!w.bridge.editing());

        // The accept moved on, to the next finding.
        QTRY_COMPARE(w.bridge.selected(), 1);
        QTRY_VERIFY(w.find("edit")->property("enabled").toBool());
        from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_E);
        QTRY_VERIFY(field->hasActiveFocus());
        QTRY_VERIFY(cancel->isVisible());
        w.click(cancel);
        QCOMPARE(w.since(from), (QStringList{"Edit", "CancelEdit"}));
        QTRY_VERIFY(!w.bridge.editing());
        QCOMPARE(w.decision(1), "To review");

        QTest::keyClick(w.window, Qt::Key_U);
        QTRY_COMPARE(w.decision(0), "To review");
    }

    // A double-click on Reject, Accept, Cancel or the edit's Accept under the video acts once
    // (Undo's is aDoubleClickOnTheDecisionsActsOnce_undo): the first click acts, and the second,
    // within the double-click interval as the clicks' times say, does nothing, whether it lands on
    // the same button or on Reject or Accept, which take the edit's pair's places as the edit ends
    // and stand for the next finding once review moves on; and whether review answers the first
    // click before the second comes or after, however long the window takes between the two. The
    // edit's Accept over Accept's place, which it stands in, as Cancel stands in Reject's, at the
    // window's least width at 24 pt, so that the guard runs at a large size of text too. Cancel at
    // the least width at the platform's size: in a double-click on its own place, whose second
    // press reaches it before review has answered the first, as Cancel hides once review has; and
    // over Reject's place with review answering between. In One by One too, the details panel at
    // its least width. Every decision sent is undone, so that the run is left as found.
    void aDoubleClickOnTheDecisionsActsOnce_data() {
        QTest::addColumn<QString>("on");
        QTest::addColumn<QString>("over");
        QTest::addColumn<qreal>("points");
        QTest::addColumn<QString>("how");
        QTest::addColumn<QString>("layout");
        // The button double-clicked, the one whose place the second click is to lie in once
        // review has answered the first, and the window's size of text, the platform's at 0.
        const struct {
            const char *name;
            const char *on;
            const char *over;
            qreal points;
        } buttons[] = {
            {"the edit's Accept over Accept's place", "saveButton", "acceptButton", 24},
            {"Accept", "acceptButton", "acceptButton", 0},
            {"Reject", "rejectButton", "rejectButton", 0},
        };
        for (const auto &button : buttons) {
            for (const char *how :
                 {"a double-click", "review answering between",
                  "review answering between, the window held past the interval"}) {
                QTest::addRow("%s, %s", button.name, how)
                    << button.on << button.over << button.points << how << QStringLiteral("list");
            }
        }
        // Cancel in a double-click alone: it hides once review has answered, so only a second
        // press before that reaches it.
        QTest::newRow("Cancel, a double-click")
            << QStringLiteral("cancelButton") << QStringLiteral("cancelButton") << qreal(0)
            << QStringLiteral("a double-click") << QStringLiteral("list");
        // Cancel over Reject's place with review answering between alone: in a double-click both
        // presses reach Cancel before review answers, as the row above has them.
        for (const char *how : {"review answering between",
                                "review answering between, the window held past the interval"}) {
            QTest::addRow("Cancel over Reject's place, %s", how)
                << QStringLiteral("cancelButton") << QStringLiteral("rejectButton") << qreal(0)
                << how << QStringLiteral("list");
        }
        // The same row under the video in One by One's main area, at the panel's least width.
        QTest::newRow("the edit's Accept over Accept's place, in One by One, a double-click")
            << QStringLiteral("saveButton") << QStringLiteral("acceptButton") << qreal(24)
            << QStringLiteral("a double-click") << QStringLiteral("oneByOne");
        QTest::newRow("Accept, in One by One, a double-click")
            << QStringLiteral("acceptButton") << QStringLiteral("acceptButton") << qreal(0)
            << QStringLiteral("a double-click") << QStringLiteral("oneByOne");
    }
    void aDoubleClickOnTheDecisionsActsOnce() {
        QFETCH(QString, on);
        QFETCH(QString, over);
        QFETCH(qreal, points);
        QFETCH(QString, how);
        QFETCH(QString, layout);
        Shown w({media()});
        w.settings.setLayout(layout);
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        if (points > 0) {
            w.settings.setWindowTextSize(points);
        }
        QQuickItem *panel = w.item("details");
        QQuickItem *button = w.item(qPrintable(on));
        QQuickItem *under = w.item(qPrintable(over));
        QQuickItem *field = inEdit(w, "editField");
        QVERIFY(panel && button && under && field);
        toTheLeastWidth(w);
        if (QTest::currentTestFailed()) {
            return;
        }
        if (layout == "oneByOne") {
            detailsToTheirLeast(w);
            if (QTest::currentTestFailed()) {
                return;
            }
        }
        QTRY_COMPARE(panel->width(), qreal(leastWindowWidth(w) - 160 - 260 - 2));
        const bool edits = on == "saveButton" || on == "cancelButton";
        // What the first click asks for, how it leaves the finding, and the finding selected once
        // review has answered it: a decision moves on to the next.
        const QString decided = on == "cancelButton"   ? QStringLiteral("To review")
                                : on == "rejectButton" ? QStringLiteral("Rejected")
                                                       : QStringLiteral("Accepted");
        const int then = on == "cancelButton" ? 0 : 1;
        const auto sceneRect = [](QQuickItem *item) {
            return item->mapRectToScene(QRectF(0, 0, item->width(), item->height()));
        };
        // Where the button the second click is to land on lies, as the row lays it out with no
        // edit open, and again once review has answered the first; the button clicked first, where
        // it is drawn for that click, as Cancel shows only while an edit is open.
        layOut(panel);
        const QRectF before = sceneRect(under);
        QTRY_VERIFY(w.find("edit")->property("enabled").toBool());
        const qsizetype from = w.bridge.sent.size();
        QStringList acted;
        if (edits) {
            QTest::keyClick(w.window, Qt::Key_E);
            QTRY_VERIFY(field->hasActiveFocus());
            acted << "Edit"
                  << (on == "saveButton" ? "Reword " + w.bridge.editWording()
                                         : QStringLiteral("CancelEdit"));
        } else {
            acted << (on == "rejectButton" ? QStringLiteral("Reject") : QStringLiteral("Accept"));
        }
        layOut(panel);
        const QRectF drawn = sceneRect(button);
        const QRectF place = under == button ? drawn : before;
        // The whole pixels where the button and that place meet: a press lands at a pixel's top
        // left corner, which an item holds on its left and top edges but not on its right and
        // bottom ones, so a point rounded from where they meet can land on an edge one does not.
        const QRectF meet = drawn.intersected(place);
        const QRect pixels(
            QPoint(int(std::ceil(meet.left())), int(std::ceil(meet.top()))),
            QPoint(int(std::ceil(meet.right())) - 1, int(std::ceil(meet.bottom())) - 1));
        // With no whole pixel shared, a press would prove nothing: the row fails here.
        const auto rectText = [](const QRectF &rect) {
            return QStringLiteral("%1,%2 %3x%4")
                .arg(rect.x())
                .arg(rect.y())
                .arg(rect.width())
                .arg(rect.height());
        };
        QVERIFY2(!pixels.isEmpty(),
                 qPrintable(QStringLiteral("%1 at %2 and %3's place at %4 share no whole pixel")
                                .arg(on, rectText(drawn), over, rectText(place))));
        // In the middle of those pixels.
        const QPoint at = pixels.center();
        const auto where = [&at](const QString &name, const QRectF &rect) {
            return QStringLiteral("%1,%2 not on %3 at %4,%5 %6x%7")
                .arg(at.x())
                .arg(at.y())
                .arg(name)
                .arg(rect.x())
                .arg(rect.y())
                .arg(rect.width())
                .arg(rect.height());
        };
        QVERIFY2(drawn.contains(at), qPrintable(where(on, drawn)));
        QVERIFY2(place.contains(at), qPrintable(where(over, place)));
        bool answered = true;
        bool lands = true;
        QString lastPlace;
        if (how == "a double-click") {
            QTest::mouseDClick(w.window, Qt::LeftButton, {}, at);
        } else {
            // Two clicks within the double-click interval, as their times say, with the events
            // between them run, so that review answers the first: the edit ends and the row swaps
            // back, or the next finding is selected.
            QTest::mousePress(w.window, Qt::LeftButton, {}, at, 10);
            QTest::mouseRelease(w.window, Qt::LeftButton, {}, at, 10);
            // Waited for without failing, so that whatever the clicks decide is undone below.
            answered = QTest::qWaitFor([&] {
                return !w.bridge.editing() && under->isVisible() && w.bridge.selected() == then;
            });
            if (how != "review answering between") {
                // Longer than the interval in real time, as a stalled machine can take, while
                // the clicks' times stay within it.
                QTest::qWait(QGuiApplication::styleHints()->mouseDoubleClickInterval() + 200);
            }
            layOut(panel);
            lands = sceneRect(under).contains(at);
            lastPlace = where(over, sceneRect(under));
            if (lands) {
                QTest::mousePress(w.window, Qt::LeftButton, {}, at, 10);
                QTest::mouseRelease(w.window, Qt::LeftButton, {}, at, 10);
            }
        }
        const bool ended = QTest::qWaitFor([&] { return !w.bridge.editing(); });
        const bool settled = QTest::qWaitFor([&] { return w.decision(0) == decided; });
        QTest::qWait(100);
        const QStringList sent = w.since(from);
        const QString first = w.decision(0);
        const QString next = w.decision(1);
        // An edit still open ends first, as the field would take the keys of the undoing.
        if (w.bridge.editing()) {
            QTest::keyClick(w.window, Qt::Key_Escape);
            (void)QTest::qWaitFor([&] { return !w.bridge.editing(); });
        }
        // Every decision sent undone before anything is checked, so that the run is left as found
        // whatever the clicks decided.
        for (const QString &each : sent) {
            if (each == "Accept" || each == "Reject" || each.startsWith("Reword ")) {
                QTest::keyClick(w.window, Qt::Key_U);
            }
        }
        QVERIFY2(answered, "review did not answer the first click before the second");
        QVERIFY2(lands, qPrintable(lastPlace));
        QVERIFY2(ended, "the edit did not end");
        QTRY_COMPARE(w.decision(0), "To review");
        QTRY_COMPARE(w.decision(1), "To review");
        QVERIFY2(sent == acted, qPrintable(sent.join(QStringLiteral(" | "))));
        QVERIFY2(settled,
                 qPrintable(QStringLiteral("the finding is %1, not %2").arg(first, decided)));
        QCOMPARE(next, "To review");
    }

    // A double-click on Undo takes back one decision, the later, as the other buttons under the
    // video act once on one; in a double-click, with review answering between the clicks, and
    // with the window held past the interval between them.
    void aDoubleClickOnTheDecisionsActsOnce_undo_data() {
        QTest::addColumn<QString>("how");
        for (const char *how : {"a double-click", "review answering between",
                                "review answering between, the window held past the interval"}) {
            QTest::addRow("%s", how) << QString::fromLatin1(how);
        }
    }
    void aDoubleClickOnTheDecisionsActsOnce_undo() {
        QFETCH(QString, how);
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *undo = w.item("undoButton");
        QVERIFY(undo);
        QTRY_VERIFY(w.find("edit")->property("enabled").toBool());
        QTest::keyClick(w.window, Qt::Key_A);
        // Waited for without failing from here, so that whatever stays decided is undone below.
        const bool first0 = QTest::qWaitFor(
            [&] { return w.decision(0) == "Accepted" && w.bridge.selected() == 1; });
        QTest::keyClick(w.window, Qt::Key_A);
        const bool first1 = QTest::qWaitFor(
            [&] { return w.decision(1) == "Accepted" && undo->property("enabled").toBool(); });
        const qsizetype from = w.bridge.sent.size();
        const QRectF drawn = undo->mapRectToScene(QRectF(0, 0, undo->width(), undo->height()));
        const QPoint at = drawn.center().toPoint();
        bool answered = true;
        if (how == "a double-click") {
            QTest::mouseDClick(w.window, Qt::LeftButton, {}, at);
        } else {
            QTest::mousePress(w.window, Qt::LeftButton, {}, at, 10);
            QTest::mouseRelease(w.window, Qt::LeftButton, {}, at, 10);
            answered = QTest::qWaitFor([&] { return w.decision(1) == "To review"; });
            if (how != "review answering between") {
                // Longer than the interval in real time, as a stalled machine can take, while
                // the clicks' times stay within it.
                QTest::qWait(QGuiApplication::styleHints()->mouseDoubleClickInterval() + 200);
            }
            QTest::mousePress(w.window, Qt::LeftButton, {}, at, 10);
            QTest::mouseRelease(w.window, Qt::LeftButton, {}, at, 10);
        }
        QTest::qWait(300);
        const QStringList sent = w.since(from);
        const QString first = w.decision(0);
        const QString next = w.decision(1);
        // Whatever stays decided is undone, so that the run is left as found.
        for (int i = 0; i < 2; ++i) {
            QTest::keyClick(w.window, Qt::Key_U);
        }
        QVERIFY2(first0, "the first Accept did not land");
        QVERIFY2(first1, "the second Accept did not land");
        QVERIFY2(answered, "review did not answer the first Undo before the second click");
        QTRY_COMPARE(w.decision(0), "To review");
        QTRY_COMPARE(w.decision(1), "To review");
        QVERIFY2(sent == QStringList{"Undo"}, qPrintable(sent.join(QStringLiteral(" | "))));
        QCOMPARE(first, "Accepted");
        QCOMPARE(next, "To review");
    }

    // A screen reader is told of the pair at the right of the row under the video that shows,
    // Reject and Accept or, while an edit is open, Cancel and the edit's Accept, never of the pair
    // hidden: of one Accept, as the two read alike, the edit's described as saving the wording
    // typed too.
    void aScreenReaderIsToldOfThePairThatShows() {
        QAccessible::setActive(true);
        const auto inactive = qScopeGuard([] { QAccessible::setActive(false); });
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *field = inEdit(w, "editField");
        QQuickItem *save = w.item("saveButton");
        QVERIFY(field && save);
        const std::vector<const char *> names = {"rejectButton", "acceptButton", "cancelButton",
                                                 "saveButton"};
        for (const char *name : names) {
            QVERIFY2(w.item(name), name);
        }
        // Which of the two pairs' buttons a screen reader is told of, by name, as the edit's Accept
        // and Accept say the same words.
        const auto told = [&w, &names] {
            const QList<QObject *> objects =
                accessibleObjects(QAccessible::queryAccessibleInterface(w.window));
            QStringList each;
            for (const char *name : names) {
                if (objects.contains(w.item(name))) {
                    each << QString::fromLatin1(name);
                }
            }
            return each;
        };
        // How many of the window's parts a screen reader is told of by the words Accept.
        const auto accepts = [&w] {
            return accessibleNames(QAccessible::queryAccessibleInterface(w.window))
                .count(QStringLiteral("Accept"));
        };
        QAccessibleInterface *saveSaid = QAccessible::queryAccessibleInterface(save);
        QVERIFY(saveSaid);
        QCOMPARE(saveSaid->text(QAccessible::Name), "Accept");
        QCOMPARE(saveSaid->text(QAccessible::Description),
                 "Saves the wording typed and accepts the finding");
        QTRY_COMPARE(told(), (QStringList{"rejectButton", "acceptButton"}));
        QCOMPARE(accepts(), 1);
        QTRY_VERIFY(w.find("edit")->property("enabled").toBool());
        QTest::keyClick(w.window, Qt::Key_E);
        QTRY_VERIFY(field->hasActiveFocus());
        QTRY_COMPARE(told(), (QStringList{"cancelButton", "saveButton"}));
        QCOMPARE(accepts(), 1);
        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(!w.bridge.editing());
        QTRY_COMPARE(told(), (QStringList{"rejectButton", "acceptButton"}));
        QCOMPARE(accepts(), 1);
    }

    // A screen reader is told of one control bar, the one that shows: the row's while the video is
    // in, the pop-out's while it is out, never of the one hidden, which is still an item of its
    // window. Each of the bar's parts, by its name, and the clock, by the time it says.
    void aScreenReaderIsToldOfTheBarThatShows() {
        QAccessible::setActive(true);
        const auto inactive = qScopeGuard([] { QAccessible::setActive(false); });
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickWindow *video = w.videoWindow();
        auto *mpv = qobject_cast<MpvItem *>(w.videoItem("video"));
        QObject *popOut = w.find("popOutVideo");
        QVERIFY(video && mpv && popOut);
        // A time, so that each bar's clock says one.
        mpv->heard(QStringLiteral("time-pos"), 754.45);
        const QString time = mpv->clock();
        QVERIFY(!time.isEmpty());
        // Every name a part of a bar can have: Pop Out reads Pop In on the bar of a video that is
        // out.
        const QStringList names = {QStringLiteral("Play/Pause"), time,
                                   QStringLiteral("Back 5 s"),   QStringLiteral("Previous Frame"),
                                   QStringLiteral("Next Frame"), QStringLiteral("Forward 5 s"),
                                   QStringLiteral("Pop Out"),    QStringLiteral("Pop In")};
        const auto line = [](const QString &name, qsizetype here, qsizetype there) {
            return QStringLiteral("%1: %2 in the main window, %3 in the video's")
                .arg(name)
                .arg(here)
                .arg(there);
        };
        // How many parts of the main window, then of the video's, a screen reader is told of by
        // each name. Held, the video's window may give a screen reader nothing at all, which
        // counts as none told there.
        const auto told = [&w, video, &names, &line] {
            const QStringList here =
                accessibleNames(QAccessible::queryAccessibleInterface(w.window));
            const QStringList there = accessibleNames(QAccessible::queryAccessibleInterface(video));
            QStringList each;
            for (const QString &name : names) {
                each << line(name, here.count(name), there.count(name));
            }
            return each;
        };
        // Each part told of once, in the main window while the video is in and in the video's
        // while it is out; and the one of Pop Out and Pop In that the bar there does not read,
        // nowhere.
        const auto once = [&names, &line](bool out) {
            const QString unread = out ? QStringLiteral("Pop Out") : QStringLiteral("Pop In");
            QStringList each;
            for (const QString &name : names) {
                const int shown = name == unread ? 0 : 1;
                each << line(name, out ? 0 : shown, out ? shown : 0);
            }
            return each;
        };
        QTRY_COMPARE(told(), once(false));
        QVERIFY(QMetaObject::invokeMethod(popOut, "trigger"));
        QTRY_VERIFY(w.window->property("videoOut").toBool());
        QTRY_COMPARE(told(), once(true));
        QVERIFY(QMetaObject::invokeMethod(popOut, "trigger"));
        QTRY_VERIFY(!w.window->property("videoOut").toBool());
        QTRY_COMPARE(told(), once(false));
        QTRY_VERIFY(w.videoNotLaidOut().isEmpty());
    }

    // While a greyed episode's log shows over an open edit, its field hidden with the finding, the
    // row under the video shows Reject and Accept, greyed, rather than the edit's Accept, which
    // would save words no one can see; with the finding back, Cancel and the edit's Accept are too,
    // and the field has the keys.
    void aGreyedEpisodesLogOverAnOpenEditShowsRejectAndAcceptGreyed() {
        Shown w({clean(), media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QTRY_VERIFY(w.item("episode0") && w.delegate(0));
        QQuickItem *field = inEdit(w, "editField");
        QVERIFY(field);
        const std::vector<const char *> names = {"rejectButton", "acceptButton", "cancelButton",
                                                 "saveButton"};
        for (const char *name : names) {
            QVERIFY2(w.item(name), name);
        }
        // The row's buttons that show, by name, each greyed one said to be.
        const auto shown = [&w, &names] {
            QStringList each;
            for (const char *name : names) {
                QQuickItem *button = w.item(name);
                if (button->isVisible()) {
                    each << (button->property("enabled").toBool()
                                 ? QString::fromLatin1(name)
                                 : QStringLiteral("%1 greyed").arg(name));
                }
            }
            return each;
        };
        QTRY_VERIFY(w.find("edit")->property("enabled").toBool());
        QTest::keyClick(w.window, Qt::Key_E);
        QTRY_VERIFY(field->hasActiveFocus());
        QTRY_COMPARE(shown(), (QStringList{"cancelButton", "saveButton"}));

        w.click(w.item("episode0"));
        QTRY_VERIFY(w.bridge.showingEpisode());
        QTRY_COMPARE(shown(), (QStringList{"rejectButton greyed", "acceptButton greyed"}));
        QVERIFY(w.bridge.editing());

        w.click(w.delegate(w.bridge.selected()));
        QTRY_VERIFY(!w.bridge.showingEpisode());
        QTRY_COMPARE(shown(), (QStringList{"cancelButton", "saveButton"}));
        QTRY_VERIFY(field->isVisible() && field->hasActiveFocus());
        QTest::keyClick(w.window, Qt::Key_Escape);
        QCOMPARE(w.last(), "CancelEdit");
        QTRY_VERIFY(!w.bridge.editing());
    }

    // A Play/Pause press on a greyed episode's view over an open edit moves no selection, which
    // would end the edit and lose the words typed: review's answer keeps the finding selected, the
    // log stays, and the edit with it, whose field comes back with the words typed and the keys
    // once a click on the row ends the view. Review is held once it has gone quiet, and its changes
    // stood in for, as no video opens here.
    void aPressOnAGreyedEpisodesLogOverAnOpenEditKeepsTheEdit() {
        // Review's last change. Declared before the window, whose bridge's handler below writes
        // it, so that it outlives the handler.
        std::optional<subcheck_ffi::Event::kChanged> last;
        Shown w({clean(), media()});
        QObject::connect(&w.bridge, &SessionBridge::eventArrived, &w.bridge,
                         [&w, &last](const subcheck_ffi::Event &e) {
                             const auto *change =
                                 std::get_if<subcheck_ffi::Event::kChanged>(&e.get_variant());
                             if (change && !w.bridge.holding) {
                                 last = *change;
                             }
                         });
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QTRY_VERIFY(w.item("episode0") && w.delegate(0));
        QQuickItem *field = inEdit(w, "editField");
        QObject *pause = w.find("pause");
        QVERIFY(field && pause);
        QTRY_VERIFY(w.find("edit")->property("enabled").toBool());
        QTest::keyClick(w.window, Qt::Key_E);
        QTRY_VERIFY(field->hasActiveFocus());
        typeIn(w, "abc");
        const QString typed = field->property("text").toString();
        QVERIFY(typed.endsWith("abc"));
        w.click(w.item("episode0"));
        QTRY_VERIFY(w.bridge.showingEpisode());
        QTRY_VERIFY(!field->isVisible());
        QVERIFY(w.bridge.editing());

        untilReviewQuiet(w);
        w.bridge.holding = true;
        QVERIFY(last && last->summary.selected == std::optional<uint64_t>(0));
        const auto count = static_cast<uint64_t>(w.bridge.sent.size());
        QSignalSpy changed(&w.bridge, &SessionBridge::summaryChanged);
        // The video open for the other row, and review's answers with the selection unmoved, as
        // review gives them under an edit.
        subcheck_ffi::Summary open = last->summary;
        open.video_open = true;
        open.video_row = 1;
        emit w.bridge.eventArrived(subcheck_ffi::Event(subcheck_ffi::Event::kChanged{
            std::nullopt, open, std::nullopt, std::nullopt, std::nullopt, std::nullopt}));
        QTRY_VERIFY(pause->property("enabled").toBool());
        qsizetype from = w.bridge.sent.size();
        QMetaObject::invokeMethod(pause, "trigger");
        QCOMPARE(w.since(from), QStringList{"PlayPause Play, may not open"});
        open.answered = count + 1;
        emit w.bridge.eventArrived(subcheck_ffi::Event(subcheck_ffi::Event::kChanged{
            std::nullopt, open, std::nullopt, std::nullopt, std::nullopt, std::nullopt}));
        QTRY_COMPARE(changed.count(), 2);
        QVERIFY(w.bridge.showingEpisode());
        QVERIFY(w.bridge.editing());
        QVERIFY(!field->isVisible());

        from = w.bridge.sent.size();
        w.click(w.delegate(w.bridge.selected()));
        QVERIFY2(w.since(from).size() == 1 && w.since(from).first().startsWith("Select row "),
                 qPrintable(w.since(from).join(" | ")));
        open.answered = count + 2;
        emit w.bridge.eventArrived(subcheck_ffi::Event(subcheck_ffi::Event::kChanged{
            std::nullopt, open, std::nullopt, std::nullopt, std::nullopt, std::nullopt}));
        QTRY_VERIFY(!w.bridge.showingEpisode());
        QTRY_VERIFY(field->isVisible() && field->hasActiveFocus());
        QCOMPARE(field->property("text").toString(), typed);
    }

    // While the field has the keys, those it types, moves through or has no use for in one line are
    // its own: none reaches the window's shortcuts, the list's moves, the video's and the View
    // menu's letter among them, nor any shortcut the window gains.
    void theEditFieldTakesItsKeys() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *field = inEdit(w, "editField");
        QVERIFY(field);
        QTest::keyClick(w.window, Qt::Key_E);
        QTRY_VERIFY(field->hasActiveFocus());
        const QString wording = field->property("text").toString();
        const qsizetype from = w.bridge.sent.size();
        for (const Qt::Key key :
             {Qt::Key_Up, Qt::Key_Down, Qt::Key_PageUp, Qt::Key_PageDown, Qt::Key_Home, Qt::Key_End,
              Qt::Key_Space, Qt::Key_A, Qt::Key_Left, Qt::Key_Right, Qt::Key_V}) {
            const QString name = QKeySequence(key).toString();
            QKeyEvent override(QEvent::ShortcutOverride, key, Qt::NoModifier);
            override.ignore();
            QCoreApplication::sendEvent(field, &override);
            QVERIFY2(override.isAccepted(), qPrintable(name));
            QTest::keyClick(w.window, key);
            QVERIFY2(w.since(from).isEmpty(), qPrintable(name + ": " + w.since(from).join(" | ")));
            QVERIFY2(field->hasActiveFocus(), qPrintable(name));
        }
        QCOMPARE(field->property("text").toString(), wording + " av");
        QTest::qWait(100);
        QCOMPARE(w.since(from), QStringList());
        QVERIFY(w.bridge.editing());
        QTest::keyClick(w.window, Qt::Key_Escape);
        QCOMPARE(w.since(from), QStringList{"CancelEdit"});
        QTRY_VERIFY(!w.bridge.editing());
    }

    // Ctrl+Z in the field undoes what was typed there, back to the wording it opened with, and asks
    // review nothing: the decision before the edit stays. It is undone, so that the run is left as
    // found.
    void ctrlZInTheFieldUndoesTheTypingNotADecision() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *field = inEdit(w, "editField");
        QVERIFY(field);
        QTest::keyClick(w.window, Qt::Key_A);
        QTRY_COMPARE(w.decision(0), "Accepted");
        QTRY_COMPARE(w.bridge.selected(), 1);
        QTest::keyClick(w.window, Qt::Key_E);
        QTRY_VERIFY(field->hasActiveFocus());
        const QString opened = field->property("text").toString();
        typeIn(w, "zz");
        QCOMPARE(field->property("text").toString(), opened + "zz");
        const qsizetype from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_Z, Qt::ControlModifier);
        QCOMPARE(field->property("text").toString(), opened);
        QTest::qWait(100);
        QCOMPARE(w.since(from), QStringList());
        QCOMPARE(w.decision(0), "Accepted");
        QVERIFY(w.bridge.editing());
        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(!w.bridge.editing());
        QTest::keyClick(w.window, Qt::Key_U);
        QTRY_COMPARE(w.decision(0), "To review");
    }

    // What is typed stays, and the field keeps the keys, whatever review or the window changes
    // while it is open: review's message, a palette chosen, and the same edit with its entry
    // renamed, as a re-check renames it.
    void aChangeWhileTypingKeepsWhatWasTyped() {
        const auto restore = qScopeGuard([] { useColours(Colours::Default); });
        Shown w({media()});
        std::optional<subcheck_ffi::Event::kChanged> last;
        QObject::connect(&w.bridge, &SessionBridge::eventArrived, &w.bridge,
                         [&last](const subcheck_ffi::Event &e) {
                             const auto *change =
                                 std::get_if<subcheck_ffi::Event::kChanged>(&e.get_variant());
                             if (change) {
                                 last = *change;
                             }
                         });
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *field = inEdit(w, "editField");
        QQuickItem *bar = inEdit(w, "blockBar");
        QVERIFY(field && bar);
        QTest::keyClick(w.window, Qt::Key_E);
        QTRY_VERIFY(field->hasActiveFocus());
        typeIn(w, "abc");
        const QString typed = field->property("text").toString();
        QVERIFY(typed.endsWith("abc"));
        // Whether the field still holds what was typed, and the keys.
        const auto kept = [field, &typed] {
            return field->isVisible() && field->hasActiveFocus() &&
                   field->property("text").toString() == typed;
        };

        w.bridge.undo();
        QTRY_COMPARE(w.bridge.statusLine(), "Nothing to undo");
        QVERIFY(kept());

        w.settings.setColours(QStringLiteral("deuteran"));
        QTRY_COMPARE(bar->property("color").value<QColor>(),
                     tones(Colours::Deuteran, dark()).added);
        QVERIFY(kept());

        QTRY_VERIFY(last && last->summary.edit);
        subcheck_ffi::Summary renamed = last->summary;
        renamed.edit->entry = subcheck_ffi::EntryKey(subcheck_ffi::EntryKey::kRow{{9001, 9002}});
        QSignalSpy changed(&w.bridge, &SessionBridge::summaryChanged);
        emit w.bridge.eventArrived(subcheck_ffi::Event(subcheck_ffi::Event::kChanged{
            std::nullopt, renamed, std::nullopt, std::nullopt, std::nullopt, std::nullopt}));
        QTRY_VERIFY(changed.count() > 0);
        QVERIFY(w.bridge.editing());
        QVERIFY(kept());

        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(!w.bridge.editing());
    }

    // A text field's own right-click menu, the edit's or the Find box's, has the keys while it is
    // open, as a menu of the window's has them, whichever window a key reaches, the menu's own or
    // the window: the window's letters ask review nothing. Esc closes it, and the field has the
    // keys again, the Find field with the "No match" it showed, as it took no keys by a click or
    // Ctrl+F; Esc again ends the edit or gives the window its keys back from the box, which stays,
    // and the window's keys are its own again.
    void aTextFieldsOwnMenuHasTheKeys() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *field = inEdit(w, "editField");
        QVERIFY(field);
        QTest::keyClick(w.window, Qt::Key_E);
        QTRY_VERIFY(field->hasActiveFocus());
        const QString opened = field->property("text").toString();
        // Whether the menu of the field `of` is open.
        const auto menuOpen = [](QQuickItem *of) {
            const QList<QObject *> parts = of->findChildren<QObject *>();
            return std::any_of(parts.begin(), parts.end(), [](QObject *part) {
                return part->inherits("QQuickMenu") && part->property("opened").toBool();
            });
        };
        QTest::mouseClick(w.window, Qt::RightButton, {}, w.middle(field));
        QTRY_VERIFY(menuOpen(field));
        QWindow *menu = QGuiApplication::focusWindow();
        QVERIFY(menu);
        const qsizetype from = w.bridge.sent.size();
        for (const Qt::Key key : {Qt::Key_A, Qt::Key_X, Qt::Key_N}) {
            for (QWindow *to : {menu, static_cast<QWindow *>(w.window)}) {
                QTest::keyClick(to, key);
            }
        }
        QTest::qWait(100);
        QCOMPARE(w.since(from), QStringList());
        QVERIFY(menuOpen(field));
        QVERIFY(w.bridge.editing());
        QTest::keyClick(menu, Qt::Key_Escape);
        QTRY_VERIFY(!menuOpen(field));
        // The window manager gives the keys back to the window the menu was over, which offscreen
        // has none to do.
        w.window->requestActivate();
        QVERIFY(QTest::qWaitForWindowActive(w.window));
        QTRY_VERIFY(field->hasActiveFocus());
        QCOMPARE(field->property("text").toString(), opened);
        QTest::keyClick(w.window, Qt::Key_End);
        QTest::keyClick(w.window, Qt::Key_X);
        QCOMPARE(field->property("text").toString(), opened + "x");
        QCOMPARE(w.since(from), QStringList());
        QTest::keyClick(w.window, Qt::Key_Escape);
        QCOMPARE(w.since(from), QStringList{"CancelEdit"});
        QTRY_VERIFY(!w.bridge.editing());
        QTRY_VERIFY(w.find("clear")->property("enabled").toBool());
        QTest::keyClick(w.window, Qt::Key_X);
        QCOMPARE(w.last(), "Clear");

        QQuickItem *findBox = w.item("findBox");
        QQuickItem *findField = w.item("findField");
        QQuickItem *noMatch = w.item("noMatch");
        QVERIFY(findBox && findField && noMatch);
        QTest::keyClick(w.window, Qt::Key_F, Qt::ControlModifier);
        QTRY_VERIFY(findField->hasActiveFocus());
        typeIn(w, "zzz");
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_VERIFY(noMatch->isVisible());
        QTest::mouseClick(w.window, Qt::RightButton, {}, w.middle(findField));
        QTRY_VERIFY(menuOpen(findField));
        QWindow *findMenu = QGuiApplication::focusWindow();
        QVERIFY(findMenu);
        const qsizetype found = w.bridge.sent.size();
        for (const Qt::Key key : {Qt::Key_A, Qt::Key_X, Qt::Key_N}) {
            for (QWindow *to : {findMenu, static_cast<QWindow *>(w.window)}) {
                QTest::keyClick(to, key);
            }
        }
        QTest::qWait(100);
        QCOMPARE(w.since(found), QStringList());
        QVERIFY(menuOpen(findField));
        QTest::keyClick(findMenu, Qt::Key_Escape);
        QTRY_VERIFY(!menuOpen(findField));
        w.window->requestActivate();
        QVERIFY(QTest::qWaitForWindowActive(w.window));
        QTRY_VERIFY(findField->hasActiveFocus());
        QVERIFY(noMatch->isVisible());
        QCOMPARE(findField->property("text").toString(), "zzz");
        QTest::keyClick(w.window, Qt::Key_Escape);
        QVERIFY(!findField->hasActiveFocus());
        QVERIFY(findBox->isVisible());
        QCOMPARE(w.since(found), QStringList());
        QTest::keyClick(w.window, Qt::Key_X);
        QCOMPARE(w.since(found), QStringList{"Clear"});
    }

    // A click on another row selects it, and review ends the edit, the words typed with it: the
    // field closes, and the row it was of is undecided still.
    void movingOffAnEditEndsIt() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QTRY_VERIFY(w.delegate(1));
        QQuickItem *field = inEdit(w, "editField");
        QVERIFY(field);
        QTest::keyClick(w.window, Qt::Key_E);
        QTRY_VERIFY(field->hasActiveFocus());
        typeIn(w, "abc");
        const qsizetype from = w.bridge.sent.size();
        w.click(w.delegate(1));
        const QStringList sent = w.since(from);
        QVERIFY2(sent.size() == 1 && sent[0].startsWith("Select row "),
                 qPrintable(sent.join(" | ")));
        QTRY_COMPARE(w.bridge.selected(), 1);
        QTRY_VERIFY(!field->isVisible());
        QVERIFY(!w.bridge.editing());
        QCOMPARE(w.decision(0), "To review");
        QCOMPARE(w.since(from), sent);
    }

    // A greyed episode clicked while an edit is open moves no selection, so the edit stays open
    // under the episode's view, but its field, hidden there, gives the window its keys: Return and
    // the keypad's Enter send nothing, as Show Each Episode waits in that view, nor does Space, as
    // Play/Pause waits there with no video open, and Right seeks. A click on the grey row ends the
    // view, and the field has its words and the keys again.
    void aGreyedEpisodesViewHasTheKeysOfAnOpenEditUntilItEnds() {
        Shown w({clean(), media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QTRY_VERIFY(w.item("episode0") && w.delegate(0));
        QQuickItem *field = inEdit(w, "editField");
        QVERIFY(field);
        QTRY_VERIFY(w.find("edit")->property("enabled").toBool());
        QTest::keyClick(w.window, Qt::Key_E);
        QTRY_VERIFY(field->hasActiveFocus());
        typeIn(w, "abc");
        const QString typed = field->property("text").toString();
        QVERIFY(typed.endsWith("abc"));

        qsizetype from = w.bridge.sent.size();
        w.click(w.item("episode0"));
        QVERIFY2(w.since(from).size() == 1 && w.since(from).first().startsWith("SelectFile "),
                 qPrintable(w.since(from).join(" | ")));
        QTRY_VERIFY(w.bridge.showingEpisode());
        QTRY_VERIFY(!field->isVisible());
        QVERIFY(w.bridge.editing());
        QVERIFY(!field->hasActiveFocus());
        from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_Return);
        QTest::keyClick(w.window, Qt::Key_Enter, Qt::KeypadModifier);
        QTest::keyClick(w.window, Qt::Key_Space);
        QCOMPARE(w.since(from), QStringList());
        QTest::keyClick(w.window, Qt::Key_Right);
        QCOMPARE(w.since(from), QStringList{"Playback Seek 5"});
        QCOMPARE(field->property("text").toString(), typed);
        QVERIFY(w.bridge.editing());

        from = w.bridge.sent.size();
        w.click(w.delegate(w.bridge.selected()));
        QVERIFY2(w.since(from).size() == 1 && w.since(from).first().startsWith("Select row "),
                 qPrintable(w.since(from).join(" | ")));
        QTRY_VERIFY(!w.bridge.showingEpisode());
        QVERIFY(w.bridge.editing());
        QTRY_VERIFY(field->isVisible() && field->hasActiveFocus());
        QCOMPARE(field->property("text").toString(), typed);
        QCOMPARE(detailsView(w)->property("contentY").toReal(), 0.0);
        QVERIFY(inDetailsView(w, field));
        typeIn(w, "d");
        QCOMPARE(field->property("text").toString(), typed + "d");
        QCOMPARE(w.since(from).size(), 1);
        QTest::keyClick(w.window, Qt::Key_Escape);
        QCOMPARE(w.last(), "CancelEdit");
        QTRY_VERIFY(!w.bridge.editing());
    }

    // An edit opened with the details panel scrolled down, to the log under the finding, brings
    // its field into view, so that what is typed is seen.
    void anEditOpenedScrolledPastItsFieldBringsTheFieldIntoView() {
        Shown w({clean(), media()});
        clickE01AtTheLeastSize(w);
        QQuickItem *view = detailsView(w);
        QQuickItem *field = inEdit(w, "editField");
        QQuickItem *fixed = w.item("fixedBlock");
        QVERIFY(field && fixed);
        const qreal down = view->property("contentHeight").toReal() - view->height();
        QVERIFY(down > 0);
        view->setProperty("contentY", down);
        QCOMPARE(view->property("contentY").toReal(), down);
        QVERIFY(topInDetails(w, fixed) + fixed->height() <= 0);
        QTRY_VERIFY(w.find("edit")->property("enabled").toBool());
        QTest::keyClick(w.window, Qt::Key_E);
        QTRY_VERIFY(field->hasActiveFocus());
        QTRY_VERIFY2(inDetailsView(w, field),
                     qPrintable(QStringLiteral("the field starts at %1 in a view %2 tall")
                                    .arg(topInDetails(w, field))
                                    .arg(view->height())));
        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(!w.bridge.editing());
    }

    // While an edit is open, the decisions and Undo wait, by menu, key and button alike: a
    // decision would decide the plain fix, and Undo would undo another, either dropping the typed
    // wording. Reject and Accept are hidden, Cancel and the edit's Accept in their places, which
    // decide the edit, and Undo is greyed. Once it ends Reject, Accept and Undo are back, and
    // Cancel and the edit's Accept hidden.
    void theDecisionsWaitWhileAnEditIsOpen() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *field = inEdit(w, "editField");
        QQuickItem *cancel = w.item("cancelButton");
        QQuickItem *save = w.item("saveButton");
        QVERIFY(field && cancel && save);
        // Whether Cancel and the edit's Accept each show, and each is enabled.
        const auto editsOwn = [cancel, save] {
            return QList<bool>{cancel->isVisible(), cancel->property("enabled").toBool(),
                               save->isVisible(), save->property("enabled").toBool()};
        };
        const QStringList actions{"accept", "reject", "clear", "edit", "undo"};
        const QStringList buttons{"rejectButton", "acceptButton", "undoButton"};
        // Which of them are enabled, by name.
        const auto enabled = [&] {
            QStringList on;
            for (const QString &name : actions) {
                if (w.find(qPrintable(name))->property("enabled").toBool()) {
                    on << name;
                }
            }
            for (const QString &name : buttons) {
                QQuickItem *button = w.item(qPrintable(name));
                if (!button->isVisible()) {
                    on << name + " hidden";
                }
                if (button->property("enabled").toBool()) {
                    on << name;
                }
            }
            return on;
        };
        QTRY_COMPARE(enabled(), actions + buttons);
        QCOMPARE(editsOwn(), (QList<bool>{false, true, false, true}));
        QTest::keyClick(w.window, Qt::Key_E);
        QTRY_VERIFY(field->hasActiveFocus());
        QCOMPARE(enabled(), (QStringList{"rejectButton hidden", "acceptButton hidden"}));
        QCOMPARE(editsOwn(), (QList<bool>{true, true, true, true}));
        const qsizetype from = w.bridge.sent.size();
        // Only those that show: a hidden button takes no click, and Cancel or the edit's Accept now
        // stands in its place.
        for (const QString &name : buttons) {
            QQuickItem *button = w.item(qPrintable(name));
            if (button->isVisible()) {
                w.click(button);
            }
        }
        QVERIFY2(w.since(from).isEmpty(), qPrintable(w.since(from).join(QStringLiteral(" | "))));
        QVERIFY(field->hasActiveFocus());
        w.click(cancel);
        QCOMPARE(w.since(from), QStringList{"CancelEdit"});
        QTRY_COMPARE(enabled(), actions + buttons);
        QCOMPARE(editsOwn(), (QList<bool>{false, true, false, true}));
    }

    // The row's buttons that the swap of an edit shows or hides stand where they are drawn the
    // moment they change, not at the next frame: until laid out, a button just shown stands at the
    // row's start, and a press between the two on the button drawn there would reach it, the edit's
    // Accept, which saves the wording, being the worst. Each of the four, as it shows, lies clear
    // of every other button the row shows then, Undo and the other pair's still shown among them,
    // and the pair the swap leaves, as its last change is made, lies where the frame after puts it.
    // On two lines, the decisions under the bar, and on one, beside it.
    void theRowLaysOutTheMomentAnEditSwapsIt_data() {
        QTest::addColumn<bool>("oneLine");
        QTest::newRow("two lines, List") << false;
        QTest::newRow("one line, One by One") << true;
    }
    void theRowLaysOutTheMomentAnEditSwapsIt() {
        QFETCH(bool, oneLine);
        // Before the window, so that they outlive the event loops its teardown runs.
        QList<QQuickItem *> rowButtons;
        QStringList overAnother;
        QMap<QString, QRectF> atTheLastChange;
        QList<QMetaObject::Connection> connections;
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *field = inEdit(w, "editField");
        QQuickItem *undo = w.item("undoButton");
        QQuickItem *save = w.item("saveButton");
        QQuickItem *decisions = w.item("decisions");
        QVERIFY(field && undo && save && decisions);
        if (oneLine) {
            QTest::keyClick(w.window, Qt::Key_2, Qt::ControlModifier);
            QTRY_VERIFY2(notInOneByOne(w).isEmpty(), qPrintable(notInOneByOne(w)));
            detailsToWidth(w, qCeil(decisions->property("oneLineWidth").toReal()));
            if (QTest::currentTestFailed()) {
                return;
            }
            QTRY_VERIFY2(rowNotLaidOut(w).isEmpty(), qPrintable(rowNotLaidOut(w)));
        }
        QCOMPARE(decisions->property("oneLine").toBool(), oneLine);
        const auto disconnect = qScopeGuard([&] {
            for (const QMetaObject::Connection &each : connections) {
                QObject::disconnect(each);
            }
        });
        const QStringList names{"rejectButton", "acceptButton", "cancelButton", "saveButton"};
        const auto sceneRect = [](QQuickItem *item) {
            return item->mapRectToScene(QRectF(0, 0, item->width(), item->height()));
        };
        QTRY_VERIFY(w.find("edit")->property("enabled").toBool());
        rowButtons << undo;
        for (const QString &name : names) {
            QQuickItem *button = w.item(qPrintable(name));
            QVERIFY2(button, qPrintable(name));
            rowButtons << button;
        }
        for (QQuickItem *button : std::as_const(rowButtons).mid(1)) {
            connections << QObject::connect(
                button, &QQuickItem::visibleChanged, button, [&, button] {
                    if (!button->isVisible()) {
                        return;
                    }
                    for (QQuickItem *other : std::as_const(rowButtons)) {
                        if (other != button && other->isVisible() &&
                            sceneRect(button).intersects(sceneRect(other))) {
                            overAnother << QStringLiteral("%1 over %2")
                                               .arg(button->objectName(), other->objectName());
                        }
                    }
                });
        }
        // The row as each of the four changes, the last of them, whichever it is, leaving the row
        // whole.
        const auto snapshot = [&] {
            atTheLastChange.clear();
            for (const QString &name : names) {
                QQuickItem *button = w.item(qPrintable(name));
                if (button->isVisible()) {
                    atTheLastChange[name] = sceneRect(button);
                }
            }
        };
        for (const QString &name : names) {
            QQuickItem *button = w.item(qPrintable(name));
            connections << QObject::connect(button, &QQuickItem::visibleChanged, button, snapshot);
        }
        // What the frame after the change puts where.
        const auto settledAgainstTheLastChange = [&](const QStringList &which) {
            QTest::qWait(200);
            QStringList moved;
            for (const QString &name : which) {
                const QRectF now = sceneRect(w.item(qPrintable(name)));
                if (atTheLastChange.value(name) != now) {
                    moved << QStringLiteral("%1 was at %2,%3, is at %4,%5")
                                 .arg(name)
                                 .arg(atTheLastChange.value(name).x())
                                 .arg(atTheLastChange.value(name).y())
                                 .arg(now.x())
                                 .arg(now.y());
                }
            }
            return moved;
        };
        QTest::keyClick(w.window, Qt::Key_E);
        QTRY_VERIFY(field->hasActiveFocus());
        const QStringList opened = settledAgainstTheLastChange({"cancelButton", "saveButton"});
        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(!w.bridge.editing());
        const QStringList closed = settledAgainstTheLastChange({"rejectButton", "acceptButton"});
        QVERIFY2(overAnother.isEmpty(),
                 qPrintable(overAnother.join(QStringLiteral(", ")) + ", as shown"));
        QVERIFY2(opened.isEmpty(), qPrintable(opened.join(QStringLiteral(" | "))));
        QVERIFY2(closed.isEmpty(), qPrintable(closed.join(QStringLiteral(" | "))));
    }

    // A timing fix is accepted or rejected, never reworded: with one selected, Edit Wording… is
    // greyed in the menu, and a click on the fix asks for no edit.
    void aTimingRowCannotBeReworded() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QObject *edit = w.find("edit");
        QQuickItem *area = inEdit(w, "rewordArea");
        QVERIFY(edit && area);
        QTRY_VERIFY(edit->property("enabled").toBool());
        QVERIFY(area->isVisible());
        QVERIFY(timingRowAtTheSelection(w));
        QVERIFY(!w.bridge.canEdit());
        QTRY_VERIFY(!edit->property("enabled").toBool());
        QVERIFY(!area->isVisible());
        QVERIFY(w.find("accept")->property("enabled").toBool());
    }

    // A click on the line with the fix opens its edit, the field's cursor where the click was: on
    // the line's first drawn line, and on its second where it wraps, at a large size in a narrow
    // panel. The pointer shows a text cursor over it. Open, the field takes its own clicks; E
    // opens the edit with the cursor at its end, as a click's place is not kept. A click while the
    // Find box has the keys gives them to the edit's field and greys the box, so that Return saves
    // and never finds.
    void aClickOnTheFixOpensTheEditWithTheCursorThere() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *area = inEdit(w, "rewordArea");
        QQuickItem *line = inEdit(w, "blockLine");
        QQuickItem *field = inEdit(w, "editField");
        QQuickItem *findBox = w.item("findBox");
        QQuickItem *findField = w.item("findField");
        QVERIFY(area && line && field && findBox && findField);
        QTRY_VERIFY(w.find("edit")->property("enabled").toBool());
        const QString wording = QStringLiteral("We should leave before it rains.");
        QCOMPARE(text(w.bridge.findings()->at(0)->wording), wording);
        QVERIFY(area->isVisible());
        const QList<QObject *> handlers = area->children();
        const auto hover = std::find_if(handlers.begin(), handlers.end(), [](QObject *each) {
            return each->inherits("QQuickHoverHandler");
        });
        QVERIFY(hover != handlers.end());
        QCOMPARE((*hover)->property("cursorShape").value<Qt::CursorShape>(), Qt::IBeamCursor);

        // A point `across` and `down` the line, in the window.
        const auto onLine = [line](qreal across, qreal down) {
            return line->mapToScene(QPointF(across, down)).toPoint();
        };
        const qreal left = line->property("leftPadding").toReal();
        const qreal top = line->property("topPadding").toReal();
        // A quarter into the first character of a word before the change, which the plain font's
        // metrics place.
        const QFontMetricsF m(line->property("font").value<QFont>());
        const qsizetype s = wording.indexOf("should");
        qsizetype from = w.bridge.sent.size();
        QTest::mouseClick(w.window, Qt::LeftButton, {},
                          onLine(left + m.horizontalAdvance(wording.left(s)) +
                                     m.horizontalAdvance(wording.at(s)) / 4,
                                 top + m.height() / 2));
        QTRY_VERIFY(w.since(from) == QStringList{"Edit"});
        QTRY_VERIFY(field->hasActiveFocus());
        QCOMPARE(field->property("text").toString(), w.bridge.editWording());
        QCOMPARE(field->property("cursorPosition").toInt(), s);

        QVERIFY(!area->isVisible());
        QTest::mouseClick(w.window, Qt::LeftButton, {},
                          field->mapToScene(QPointF(1, field->height() / 2)).toPoint());
        QCOMPARE(field->property("cursorPosition").toInt(), 0);
        QTRY_VERIFY(w.since(from) == QStringList{"Edit"});
        QTest::keyClick(w.window, Qt::Key_Escape);
        QCOMPARE(w.since(from), (QStringList{"Edit", "CancelEdit"}));
        QTRY_VERIFY(!field->isVisible());

        QTRY_VERIFY(w.find("edit")->property("enabled").toBool());
        QTest::keyClick(w.window, Qt::Key_E);
        QTRY_VERIFY(field->hasActiveFocus());
        QCOMPARE(field->property("cursorPosition").toInt(), w.bridge.editWording().size());
        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(!field->isVisible());

        w.settings.setDetailsTextSize(24);
        w.window->resize(w.window->minimumWidth(), w.window->height());
        QTRY_COMPARE(w.window->width(), w.window->minimumWidth());
        QTRY_COMPARE(fixNotLaidOut(w, w.window->property("detailsLeast").toReal()), QString());
        const QFontMetricsF large(line->property("font").value<QFont>());
        QTRY_VERIFY2(line->height() >= 2 * large.lineSpacing(),
                     qPrintable(QStringLiteral("the line is %1 tall, a line %2")
                                    .arg(line->height())
                                    .arg(large.lineSpacing())));
        QTRY_VERIFY(area->isVisible());
        roomForTheFix(w);
        QTRY_VERIFY(inDetailsView(w, line));
        from = w.bridge.sent.size();
        QTest::mouseClick(w.window, Qt::LeftButton, {},
                          onLine(left + 1, top + 1.5 * large.lineSpacing()));
        QTRY_VERIFY(w.since(from) == QStringList{"Edit"});
        QTRY_VERIFY(field->hasActiveFocus());
        const int p = field->property("cursorPosition").toInt();
        QVERIFY2(p > 0 && wording.at(p - 1) == ' ',
                 qPrintable(QStringLiteral("the cursor is at %1 of \"%2\"").arg(p).arg(wording)));
        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(!field->isVisible());

        QTest::keyClick(w.window, Qt::Key_F, Qt::ControlModifier);
        QTRY_VERIFY(findField->hasActiveFocus());
        typeIn(w, "x");
        QCOMPARE(findField->property("text").toString(), "x");
        QTRY_VERIFY(area->isVisible());
        from = w.bridge.sent.size();
        w.click(line);
        QTRY_VERIFY(w.since(from) == QStringList{"Edit"});
        QTRY_VERIFY(field->hasActiveFocus());
        QVERIFY(!findField->hasActiveFocus());
        QVERIFY(!findBox->isEnabled());
        QTest::keyClick(w.window, Qt::Key_Escape);
        QCOMPARE(w.since(from), (QStringList{"Edit", "CancelEdit"}));
        QTRY_VERIFY(!w.bridge.editing());
    }

    // A click anywhere on the block with the fix opens its edit, on its bar, its label and the room
    // around its line as on the line, with the field's cursor at the line's character nearest the
    // click: on the label, the first drawn line's at the click's x; below the line, the last
    // drawn line's; beside a drawn line, its start or end. The pointer shows a text cursor over
    // all of it.
    void aClickAnywhereOnTheFixsBlockOpensTheEdit_data() {
        QTest::addColumn<QString>("where");
        for (const char *where :
             {"the label", "the padding below the line", "right of a short line", "the bar",
              "the label over a wrapped line", "below a wrapped line"}) {
            QTest::newRow(where) << QString::fromLatin1(where);
        }
    }
    void aClickAnywhereOnTheFixsBlockOpensTheEdit() {
        QFETCH(QString, where);
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *fixed = w.item("fixedBlock");
        QQuickItem *area = inEdit(w, "rewordArea");
        QQuickItem *label = inEdit(w, "blockLabel");
        QQuickItem *line = inEdit(w, "blockLine");
        QQuickItem *field = inEdit(w, "editField");
        QVERIFY(fixed && area && label && line && field);
        QTRY_VERIFY(w.find("edit")->property("enabled").toBool());
        const QString wording = QStringLiteral("We should leave before it rains.");
        QCOMPARE(text(w.bridge.findings()->at(0)->wording), wording);
        if (where.contains(QStringLiteral("wrapped"))) {
            w.settings.setDetailsTextSize(24);
            w.window->resize(w.window->minimumWidth(), w.window->height());
            QTRY_COMPARE(w.window->width(), w.window->minimumWidth());
            QTRY_COMPARE(fixNotLaidOut(w, w.window->property("detailsLeast").toReal()), QString());
            const qreal spacing =
                QFontMetricsF(line->property("font").value<QFont>()).lineSpacing();
            QTRY_VERIFY(line->property("contentHeight").toReal() >= 1.5 * spacing);
            roomForTheFix(w);
        } else {
            askRoomForOneLine(w, line);
            if (QTest::currentTestFailed()) {
                return;
            }
            QTRY_COMPARE(fixNotLaidOut(w, roomForOneLine), QString());
        }
        QTRY_VERIFY(area->isVisible());
        QTRY_VERIFY(inDetailsView(w, fixed));
        QCOMPARE(area->mapRectToScene(area->boundingRect()),
                 fixed->mapRectToScene(fixed->boundingRect()));

        // Places in the block: across, a quarter into the first character of a word before the
        // change, as the plain font's metrics place it in the line, and the line's start; down,
        // the middle of the label, of the line's first drawn line, and the block's foot.
        const QFontMetricsF m(line->property("font").value<QFont>());
        const qsizetype s = wording.indexOf("should");
        const qreal left = line->property("leftPadding").toReal();
        const qreal top = line->property("topPadding").toReal();
        const QPointF onLine =
            line->mapToItem(fixed, QPointF(left + m.horizontalAdvance(wording.left(s)) +
                                               m.horizontalAdvance(wording.at(s)) / 4,
                                           top + m.height() / 2));
        const qreal lineStart = line->mapToItem(fixed, QPointF(left + 1, 0)).x();
        const qreal onLabel = label->mapToItem(fixed, QPointF(0, label->height() / 2)).y();
        const qreal foot = fixed->height() - 2;
        QVERIFY(line->mapToItem(fixed, QPointF(0, line->height())).y() < foot);
        QPointF in;
        if (where.startsWith(QStringLiteral("the label"))) {
            in = {onLine.x(), onLabel};
        } else if (where == "the padding below the line") {
            in = {onLine.x(), foot};
        } else if (where == "right of a short line") {
            // In the padding, short of the panel's scroll bar, which lies over the block's edge.
            in = {line->mapToItem(fixed, QPointF(line->width(), 0)).x() + 2, onLine.y()};
        } else if (where == "the bar") {
            // Inside the bar and clear of the column handle's grip, which the check below proves.
            in = {2, onLine.y()};
        } else {
            in = {lineStart, foot};
        }
        const QPoint at = fixed->mapToScene(in).toPoint();
        if (where == "the bar") {
            // The handle nearest the details panel: the one furthest right of those left of the
            // block.
            QQuickItem *grip = nullptr;
            qreal gripX = -1;
            for (QQuickItem *part : w.item("columns")->childItems()) {
                const QList<QQuickItem *> inside = part->childItems();
                const qreal x = part->mapToScene(QPointF()).x();
                if (part->objectName() == QLatin1String("columnHandle") && !inside.isEmpty() &&
                    x < fixed->mapToScene(QPointF()).x() && x > gripX) {
                    grip = inside.first();
                    gripX = x;
                }
            }
            QVERIFY(grip);
            QVERIFY2(!grip->contains(grip->mapFromScene(QPointF(at))),
                     "the click is in the column handle's grip");
        }

        // Off the block first, so that the text cursor is the block's own.
        QTest::mouseMove(w.window, w.middle(w.item("nowBlock")));
        QTRY_VERIFY(w.window->cursor().shape() != Qt::IBeamCursor);
        QTest::mouseMove(w.window, at);
        QTRY_COMPARE(w.window->cursor().shape(), Qt::IBeamCursor);

        const qsizetype from = w.bridge.sent.size();
        QTest::mouseClick(w.window, Qt::LeftButton, {}, at);
        QTRY_VERIFY(w.since(from) == QStringList{"Edit"});
        QTRY_VERIFY(field->hasActiveFocus());
        const int p = field->property("cursorPosition").toInt();
        if (where == "right of a short line") {
            QCOMPARE(p, field->property("text").toString().size());
        } else if (where == "the bar") {
            QCOMPARE(p, 0);
        } else if (where == "below a wrapped line") {
            // The start of a drawn line after the first.
            QVERIFY2(
                p > 0 && wording.at(p - 1) == ' ',
                qPrintable(QStringLiteral("the cursor is at %1 of \"%2\"").arg(p).arg(wording)));
        } else {
            QCOMPARE(p, s);
        }
        QTest::keyClick(w.window, Qt::Key_Escape);
        QCOMPARE(w.since(from), (QStringList{"Edit", "CancelEdit"}));
        QTRY_VERIFY(!w.bridge.editing());
    }

    // Where a click on the fix put the cursor goes with the selection: should review move to
    // another finding before it opens the edit the click asked for, that finding's edit starts
    // with the cursor at its end.
    void aClicksPlaceNeverReachesAnotherFindingsEdit() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *details = w.item("details");
        QQuickItem *field = inEdit(w, "editField");
        QVERIFY(details && field);
        // As a click leaves it while its edit waits for review.
        QVERIFY(details->setProperty("cursorAt", 3));
        QTest::keyClick(w.window, Qt::Key_J);
        QTRY_COMPARE(w.bridge.selected(), 1);
        QTRY_VERIFY(w.find("edit")->property("enabled").toBool());
        QTest::keyClick(w.window, Qt::Key_E);
        QTRY_VERIFY(field->hasActiveFocus());
        QCOMPARE(field->property("cursorPosition").toInt(), w.bridge.editWording().size());
        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(!w.bridge.editing());
    }

    // An edit asked other than by a click on the fix, by E, Finding ▸ Edit Wording… or the
    // right-click menu's, opens with the cursor at the wording's end, even while review has yet to
    // answer a click on the fix: the click's place is for the edit that click asked for alone.
    void anEditAskedOtherwiseOpensAtTheWordingsEnd_data() {
        QTest::addColumn<QString>("how");
        QTest::newRow("E") << "E";
        QTest::newRow("Finding ▸ Edit Wording…") << "edit";
        QTest::newRow("the right-click menu's Edit Wording…") << "rowEdit";
    }
    void anEditAskedOtherwiseOpensAtTheWordingsEnd() {
        QFETCH(QString, how);
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *details = w.item("details");
        QQuickItem *field = inEdit(w, "editField");
        QObject *edit = w.find("edit");
        QObject *menu = w.find("rowMenu");
        QVERIFY(details && field && edit && menu);
        QTRY_VERIFY(edit->property("enabled").toBool());
        if (how == "rowEdit") {
            w.rightClick(w.item("nowBlock"));
            QTRY_VERIFY(menu->property("opened").toBool());
        }
        // As a click on the fix leaves it while its edit waits for review.
        QVERIFY(details->setProperty("cursorAt", 3));
        const qsizetype from = w.bridge.sent.size();
        if (how == "E") {
            QTest::keyClick(w.window, Qt::Key_E);
        } else if (how == "edit") {
            QVERIFY(QMetaObject::invokeMethod(edit, "trigger"));
        } else {
            QQuickItem *rowEdit = rowMenuItem(w, "rowEdit");
            QVERIFY(rowEdit);
            QTRY_VERIFY(rowEdit->property("enabled").toBool());
            w.click(rowEdit);
            QTRY_VERIFY(!menu->property("visible").toBool());
            // The window manager gives the keys back to the window a menu drawn in a window of its
            // own was over, which offscreen has none to do.
            w.window->requestActivate();
            QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));
        }
        QTRY_VERIFY(w.since(from) == QStringList{"Edit"});
        QTRY_VERIFY(field->hasActiveFocus());
        QCOMPARE(field->property("cursorPosition").toInt(), w.bridge.editWording().size());
        QTest::keyClick(w.window, Qt::Key_Escape);
        QCOMPARE(w.since(from), (QStringList{"Edit", "CancelEdit"}));
        QTRY_VERIFY(!w.bridge.editing());
    }

    // A click on the fix that review answers with no edit open, as under a question, which the
    // Edit only lets go, leaves its place to no later edit: E then opens one with the cursor at its
    // end.
    void aClickReviewAnswersWithNoEditLeavesNoPlace() {
        Shown w({media()});
        StandIn standIn(w);
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *area = inEdit(w, "rewordArea");
        QQuickItem *line = inEdit(w, "blockLine");
        QQuickItem *field = inEdit(w, "editField");
        QVERIFY(area && line && field);
        const QString wording = QStringLiteral("We should leave before it rains.");
        QCOMPARE(text(w.bridge.findings()->at(0)->wording), wording);
        standIn.holdQuiet();
        QTRY_VERIFY(area->isVisible());
        // A quarter into the first character of a word before the change, as a click that opens
        // the edit puts the cursor there.
        const QFontMetricsF m(line->property("font").value<QFont>());
        const qsizetype s = wording.indexOf("should");
        const qreal across = line->property("leftPadding").toReal() +
                             m.horizontalAdvance(wording.left(s)) +
                             m.horizontalAdvance(wording.at(s)) / 4;
        const qreal down = line->property("topPadding").toReal() + m.height() / 2;
        const qsizetype from = w.bridge.sent.size();
        QTest::mouseClick(w.window, Qt::LeftButton, {},
                          line->mapToScene(QPointF(across, down)).toPoint());
        QCOMPARE(w.since(from), QStringList{"Edit"});
        subcheck_ffi::Summary done = standIn.last->summary;
        done.answered = static_cast<uint64_t>(w.bridge.sent.size());
        standIn.emitChanged(done);
        QVERIFY(!w.bridge.editing());
        QVERIFY(!field->isVisible());

        QTRY_VERIFY(w.find("edit")->property("enabled").toBool());
        QTest::keyClick(w.window, Qt::Key_E);
        QCOMPARE(w.since(from), (QStringList{"Edit", "Edit"}));
        subcheck_ffi::Summary opened = standIn.last->summary;
        opened.answered = static_cast<uint64_t>(w.bridge.sent.size());
        opened.edit = subcheck_ffi::Editing{w.bridge.findings()->at(0)->key, wording.toStdString()};
        standIn.emitChanged(opened);
        QTRY_VERIFY(field->hasActiveFocus());
        QCOMPARE(field->property("cursorPosition").toInt(), w.bridge.editWording().size());
        QTest::keyClick(w.window, Qt::Key_Escape);
        QCOMPARE(w.since(from), (QStringList{"Edit", "Edit", "CancelEdit"}));
        subcheck_ffi::Summary closed = standIn.last->summary;
        closed.answered = static_cast<uint64_t>(w.bridge.sent.size());
        standIn.emitChanged(closed);
        QTRY_VERIFY(!w.bridge.editing());
    }

    // A double-click on the fix, as on words to select them, opens one edit and asks nothing else,
    // whether review answers the first click before the second comes or after it. Once the edit
    // is open, the block holds no button and is as tall as it was, Cancel and the edit's Accept
    // under the video, clear of every point a click on the block could be at, so that a second
    // click that comes after the edit has opened lands on the field or the block's empty room: at
    // the foot of a line of one, which keeps room for two, on the lower half of a wrapped line's
    // second, at the largest size in the narrowest window, at the block's foot, under a line of one
    // and under a wrapped one, and on the label.
    void aDoubleClickOnTheFixOpensOneEdit_data() {
        QTest::addColumn<QString>("where");
        QTest::addColumn<bool>("answered");
        QTest::newRow("before review answers") << "the middle" << false;
        QTest::newRow("at the foot of a line of one") << "the foot" << true;
        QTest::newRow("on a wrapped line's second") << "the second line" << true;
        QTest::newRow("at the block's foot") << "the block's foot" << true;
        QTest::newRow("at a wrapped line's block's foot") << "the wrapped block's foot" << true;
        QTest::newRow("on the label") << "the label" << true;
    }
    void aDoubleClickOnTheFixOpensOneEdit() {
        QFETCH(QString, where);
        QFETCH(bool, answered);
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *fixed = w.item("fixedBlock");
        QQuickItem *area = inEdit(w, "rewordArea");
        QQuickItem *label = inEdit(w, "blockLabel");
        QQuickItem *line = inEdit(w, "blockLine");
        QQuickItem *field = inEdit(w, "editField");
        QQuickItem *save = w.item("saveButton");
        QQuickItem *cancel = w.item("cancelButton");
        QVERIFY(fixed && area && label && line && field && save && cancel);
        QTRY_VERIFY(w.find("edit")->property("enabled").toBool());
        const qreal left = line->property("leftPadding").toReal();
        // How many lines the line is drawn in, as its text is laid out: a rich text's lineCount is
        // not kept.
        const auto drawnLines = [line] {
            const qreal spacing =
                QFontMetricsF(line->property("font").value<QFont>()).lineSpacing();
            return qRound(line->property("contentHeight").toReal() / spacing);
        };
        if (where == "the second line" || where == "the wrapped block's foot") {
            w.settings.setDetailsTextSize(24);
            w.window->resize(w.window->minimumWidth(), w.window->height());
            QTRY_COMPARE(w.window->width(), w.window->minimumWidth());
            QTRY_COMPARE(fixNotLaidOut(w, w.window->property("detailsLeast").toReal()), QString());
            QVERIFY2(drawnLines() >= 2, qPrintable(QString::number(drawnLines())));
            roomForTheFix(w);
        } else {
            askRoomForOneLine(w, line);
            if (QTest::currentTestFailed()) {
                return;
            }
            QTRY_COMPARE(fixNotLaidOut(w, roomForOneLine), QString());
            QCOMPARE(drawnLines(), 1);
        }
        QTRY_VERIFY(area->isVisible());
        QTRY_VERIFY(inDetailsView(w, line));
        const qreal spacing = QFontMetricsF(line->property("font").value<QFont>()).lineSpacing();
        QPoint at;
        if (where == "the middle") {
            at = w.middle(line);
        } else if (where == "the foot") {
            at = line->mapToScene(QPointF(left + 1, line->height() - 1)).toPoint();
        } else if (where == "the second line") {
            at = line->mapToScene(
                         QPointF(left + 1, line->property("topPadding").toReal() + 1.75 * spacing))
                     .toPoint();
        } else if (where == "the label") {
            at = w.middle(label);
        } else {
            // In the block's padding under the line's room: the second click lands on the field or
            // the block's empty foot.
            at = fixed
                     ->mapToScene(
                         QPointF(fixed->property("leftPadding").toReal() + 1, fixed->height() - 1))
                     .toPoint();
        }
        // Where a click asks for the edit, and the block's height, before it opens.
        const QRectF covered = area->mapRectToScene(QRectF(0, 0, area->width(), area->height()));
        layOut(w.item("details"));
        const qreal tall = fixed->height();
        QVERIFY(covered.contains(at));
        const qsizetype from = w.bridge.sent.size();
        if (answered) {
            // Two clicks within the double-click interval, as their times say, with the events
            // between them run, so that review answers the first and the edit opens.
            QTest::mousePress(w.window, Qt::LeftButton, {}, at, 10);
            QTest::mouseRelease(w.window, Qt::LeftButton, {}, at, 10);
            QTRY_VERIFY(field->hasActiveFocus());
            QTest::mousePress(w.window, Qt::LeftButton, {}, at, 10);
            QTest::mouseRelease(w.window, Qt::LeftButton, {}, at, 10);
        } else {
            QTest::mouseDClick(w.window, Qt::LeftButton, {}, at);
        }
        QVERIFY2(w.since(from) == QStringList{"Edit"}, qPrintable(w.since(from).join(" | ")));
        QTRY_VERIFY(field->hasActiveFocus());
        QTest::qWait(100);
        QVERIFY2(w.since(from) == QStringList{"Edit"}, qPrintable(w.since(from).join(" | ")));
        QVERIFY(field->hasActiveFocus());
        // The edit's parts laid out, as the next frame draws them.
        layOut(w.item("details"));
        QVERIFY2(qAbs(fixed->height() - tall) <= 0.5,
                 qPrintable(QStringLiteral("the block is %1 tall, %2 before the edit")
                                .arg(fixed->height())
                                .arg(tall)));
        for (QQuickItem *button : {save, cancel}) {
            QVERIFY(button->isVisible());
            QVERIFY(!fixed->isAncestorOf(button));
            const QRectF drawn =
                button->mapRectToScene(QRectF(0, 0, button->width(), button->height()));
            QVERIFY2(!drawn.intersects(covered),
                     qPrintable(QStringLiteral("%1 at %2,%3 %4x%5 under a click on the block, "
                                               "which covered %6,%7 %8x%9")
                                    .arg(button->property("text").toString())
                                    .arg(drawn.x())
                                    .arg(drawn.y())
                                    .arg(drawn.width())
                                    .arg(drawn.height())
                                    .arg(covered.x())
                                    .arg(covered.y())
                                    .arg(covered.width())
                                    .arg(covered.height())));
        }
        QTest::keyClick(w.window, Qt::Key_Escape);
        QCOMPARE(w.since(from), (QStringList{"Edit", "CancelEdit"}));
        QTRY_VERIFY(!w.bridge.editing());
    }

    // A click on the line with the fix after the edit a click opened has ended asks for the edit
    // again, however soon after the first it comes: the edit came between the two, which are not a
    // double-click. A double-click then asks once, as any does.
    void aClickAfterTheEditAClickOpenedEndsAsksAgain() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *area = inEdit(w, "rewordArea");
        QQuickItem *line = inEdit(w, "blockLine");
        QQuickItem *field = inEdit(w, "editField");
        QVERIFY(area && line && field);
        QTRY_VERIFY(w.find("edit")->property("enabled").toBool());
        QTRY_VERIFY(area->isVisible());
        QTRY_VERIFY(inDetailsView(w, line));
        const QPoint at = w.middle(line);
        const qsizetype from = w.bridge.sent.size();
        // Each click within the double-click interval of the one before, as their times say, with
        // the events between them run.
        QTest::mousePress(w.window, Qt::LeftButton, {}, at, 10);
        QTest::mouseRelease(w.window, Qt::LeftButton, {}, at, 10);
        QTRY_VERIFY(field->hasActiveFocus());
        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(area->isVisible());
        QTest::mousePress(w.window, Qt::LeftButton, {}, at, 10);
        QTest::mouseRelease(w.window, Qt::LeftButton, {}, at, 10);
        QCOMPARE(w.since(from), (QStringList{"Edit", "CancelEdit", "Edit"}));
        QTRY_VERIFY(field->hasActiveFocus());
        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(area->isVisible());
        QTest::mouseDClick(w.window, Qt::LeftButton, {}, at, 10);
        const QStringList asked{"Edit", "CancelEdit", "Edit", "CancelEdit", "Edit"};
        QCOMPARE(w.since(from), asked);
        QTRY_VERIFY(field->hasActiveFocus());
        QTest::qWait(100);
        QCOMPARE(w.since(from), asked);
        QTest::keyClick(w.window, Qt::Key_Escape);
        QCOMPARE(w.since(from), asked + QStringList{"CancelEdit"});
        QTRY_VERIFY(!w.bridge.editing());
    }

    // A click on the line with the fix that review answers with no edit open, as under a question,
    // which the Edit only lets go, ends its ask as an edit opened does: the next click asks again,
    // however soon after the first it comes, and opens the edit.
    void aClickReviewAnswersWithNoEditEndsItsAsk() {
        Shown w({media()});
        StandIn standIn(w);
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *area = inEdit(w, "rewordArea");
        QQuickItem *line = inEdit(w, "blockLine");
        QQuickItem *field = inEdit(w, "editField");
        QVERIFY(area && line && field);
        standIn.holdQuiet();
        QTRY_VERIFY(area->isVisible());
        QTRY_VERIFY(inDetailsView(w, line));
        const QPoint at = w.middle(line);
        const qsizetype from = w.bridge.sent.size();
        // Each click within the double-click interval of the one before, as their times say, with
        // the events between them run.
        QTest::mousePress(w.window, Qt::LeftButton, {}, at, 10);
        QTest::mouseRelease(w.window, Qt::LeftButton, {}, at, 10);
        QCOMPARE(w.since(from), QStringList{"Edit"});
        subcheck_ffi::Summary done = standIn.last->summary;
        done.answered = static_cast<uint64_t>(w.bridge.sent.size());
        standIn.emitChanged(done);
        QVERIFY(!w.bridge.editing());
        QVERIFY(area->isVisible());
        QTest::mousePress(w.window, Qt::LeftButton, {}, at, 10);
        QTest::mouseRelease(w.window, Qt::LeftButton, {}, at, 10);
        QCOMPARE(w.since(from), (QStringList{"Edit", "Edit"}));
        subcheck_ffi::Summary opened = standIn.last->summary;
        opened.answered = static_cast<uint64_t>(w.bridge.sent.size());
        opened.edit = subcheck_ffi::Editing{w.bridge.findings()->at(0)->key,
                                            std::string("We should leave before it rains.")};
        standIn.emitChanged(opened);
        QTRY_VERIFY(field->hasActiveFocus());
        QTest::keyClick(w.window, Qt::Key_Escape);
        QCOMPARE(w.since(from), (QStringList{"Edit", "Edit", "CancelEdit"}));
        subcheck_ffi::Summary closed = standIn.last->summary;
        closed.answered = static_cast<uint64_t>(w.bridge.sent.size());
        standIn.emitChanged(closed);
        QTRY_VERIFY(!w.bridge.editing());
    }

    // A click on the fix does nothing where it cannot be reworded: while Settings has the keys, as
    // the decisions wait then too, and on Settings' sample of it; on a timing fix, which shows no
    // text cursor either; and under a greyed episode's log, which hides the fix.
    void aClickOnTheFixDoesNothingWhereItCannotReword() {
        {
            Shown w({media()});
            QVERIFY(w.start());
            QTRY_COMPARE(w.rows(), 2);
            QQuickItem *fixed = w.item("fixedBlock");
            QQuickItem *area = inEdit(w, "rewordArea");
            QQuickItem *field = inEdit(w, "editField");
            QQuickWindow *sw = w.settingsWindow();
            QVERIFY(fixed && area && field && sw);
            QTRY_VERIFY(area->isVisible());
            const qsizetype from = w.bridge.sent.size();
            QTest::keyClick(w.window, Qt::Key_Comma, Qt::ControlModifier);
            QTRY_VERIFY(sw->isVisible());
            QVERIFY(!area->isVisible());
            w.click(fixed);
            QQuickItem *sample = w.settingsItem("sampleFixed");
            QVERIFY(sample);
            QQuickItem *sampleArea = Shown::item(sample, "rewordArea");
            QVERIFY(sampleArea);
            QVERIFY(!sampleArea->isVisible());
            w.click(sample);
            QTest::keyClick(sw, Qt::Key_Escape);
            QTRY_VERIFY(!sw->isVisible());
            QTRY_VERIFY(area->isVisible());

            QVERIFY(timingRowAtTheSelection(w));
            QTRY_VERIFY(!area->isVisible());
            w.click(fixed);
            QTest::qWait(100);
            QCOMPARE(w.since(from), QStringList());
            QVERIFY(!field->isVisible());
        }
        Shown w({clean(), media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *fixed = w.item("fixedBlock");
        QQuickItem *area = inEdit(w, "rewordArea");
        QVERIFY(fixed && area);
        QTRY_VERIFY(area->isVisible());
        QTRY_VERIFY(w.item("episode0"));
        w.click(w.item("episode0"));
        QTRY_VERIFY(w.bridge.showingEpisode());
        QTRY_VERIFY(!fixed->isVisible());
        QVERIFY(!area->isVisible());
    }

    // A right-click on the line with the fix opens the finding's menu via openRowMenu, sending
    // Select for the selected row and opening no edit.
    void aRightClickOnTheFixIsStillTheMenu() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QObject *menu = w.find("rowMenu");
        QQuickItem *fixed = w.item("fixedBlock");
        QQuickItem *area = inEdit(w, "rewordArea");
        QQuickItem *field = inEdit(w, "editField");
        QVERIFY(menu && fixed && area && field);
        QTRY_VERIFY(area->isVisible());
        const QString select = selecting(w, w.bridge.selected());
        const qsizetype from = w.bridge.sent.size();
        w.rightClick(fixed);
        QTRY_VERIFY(menu->property("opened").toBool());
        QCOMPARE(w.since(from), QStringList{select});
        QVERIFY(!field->isVisible());
        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(!menu->property("visible").toBool());
        QCOMPARE(w.since(from), QStringList{select});
        QVERIFY(!field->isVisible());
    }

    // For a screen reader the line with the fix is a button named as the menus' Edit Wording…,
    // which opens the edit with the cursor at its end; while the fix cannot be reworded, the
    // window tells of none.
    void theFixIsAButtonForAScreenReader() {
        QAccessible::setActive(true);
        const auto inactive = qScopeGuard([] { QAccessible::setActive(false); });
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *area = inEdit(w, "rewordArea");
        QQuickItem *button = inEdit(w, "rewordButton");
        QQuickItem *label = inEdit(w, "blockLabel");
        QQuickItem *field = inEdit(w, "editField");
        QVERIFY(area && button && label && field);
        QTRY_VERIFY(area->isVisible());
        const QString name = QStringLiteral("Edit Wording…");
        QAccessibleInterface *said = QAccessible::queryAccessibleInterface(button);
        QVERIFY(said && said->actionInterface());
        QCOMPARE(said->role(), QAccessible::Button);
        QCOMPARE(said->text(QAccessible::Name), name);
        const QStringList names = accessibleNames(QAccessible::queryAccessibleInterface(w.window));
        QCOMPARE(names.count(name), 1);
        // The click area over the whole block is no button of its own, and the button covers only
        // the line: the label's words stay for a screen reader's pointer review to meet.
        QAccessibleInterface *label_said = QAccessible::queryAccessibleInterface(label);
        QVERIFY(label_said);
        QVERIFY(names.contains(label_said->text(QAccessible::Name)));
        QVERIFY(!said->rect().intersects(label_said->rect()));
        const qsizetype from = w.bridge.sent.size();
        said->actionInterface()->doAction(QAccessibleActionInterface::pressAction());
        QTRY_VERIFY(w.since(from) == QStringList{"Edit"});
        QTRY_VERIFY(field->hasActiveFocus());
        QCOMPARE(field->property("cursorPosition").toInt(), w.bridge.editWording().size());
        QTest::keyClick(w.window, Qt::Key_Escape);
        QCOMPARE(w.since(from), (QStringList{"Edit", "CancelEdit"}));
        QTRY_VERIFY(area->isVisible());

        QVERIFY(timingRowAtTheSelection(w));
        QTRY_VERIFY(!area->isVisible());
        QVERIFY(!accessibleNames(QAccessible::queryAccessibleInterface(w.window)).contains(name));
    }

    // Ctrl+F gives the Find box at the toolbar's right the keys; the box shows from the start, and
    // what is typed there asks review nothing. Return selects the next row after the selected one
    // that holds the words, Shift+Return the one before, round past either end, as the box's › and
    // ‹ do, which take no keys from the field. Words no row holds select nothing and say "No
    // match", until the words change. None of it moves the list, which stays under its heading.
    // The first row is opened, so that its line is in three rows of four, the row and its members,
    // and the next and the one before differ.
    void theFindBoxFindsFromTheSelectionAndSaysNoMatch() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *box = w.item("findBox");
        QQuickItem *field = w.item("findField");
        QQuickItem *next = w.item("findNext");
        QQuickItem *noMatch = w.item("noMatch");
        QQuickItem *list = w.item("findings");
        QQuickItem *heading = w.item("heading");
        QVERIFY(box && field && next && noMatch && list && heading);
        QVERIFY(!w.item("findDone"));
        QVERIFY(box->isVisible());
        // Whether the list starts where its heading's row ends.
        QQuickItem *headingRow = heading->parentItem();
        const auto underItsHeading = [list, headingRow] {
            return qAbs(list->mapToItem(headingRow, QPointF()).y() - headingRow->height()) < 0.5;
        };
        QVERIFY(underItsHeading());
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.rows(), 4);

        const qsizetype from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_F, Qt::ControlModifier);
        QTRY_VERIFY(field->hasActiveFocus());
        QVERIFY(box->isVisible());
        QVERIFY(underItsHeading());
        QVERIFY(text(w.bridge.findings()->at(0)->original).contains("befor"));
        typeIn(w, "befor");
        QCOMPARE(field->property("text").toString(), "befor");
        QCOMPARE(w.since(from), QStringList());
        // Each way to find, whether it goes back, and the row it lands on from the one selected.
        const std::vector<std::tuple<QString, bool, int>> finds = {{"Return", false, 1},
                                                                   {"Shift+Return", true, 0},
                                                                   {"findPrevious", true, 2},
                                                                   {"findNext", false, 0}};
        QSignalSpy missed(&w.bridge, &SessionBridge::findMissed);
        for (const auto &[how, back, lands] : finds) {
            const qsizetype before = w.bridge.sent.size();
            if (how == "Return") {
                QTest::keyClick(w.window, Qt::Key_Return);
            } else if (how == "Shift+Return") {
                QTest::keyClick(w.window, Qt::Key_Return, Qt::ShiftModifier);
            } else {
                w.click(w.item(qPrintable(how)));
            }
            QVERIFY2(w.since(before) == QStringList{back ? QStringLiteral("Find back befor")
                                                         : QStringLiteral("Find befor")},
                     qPrintable(how + ": " + w.since(before).join(" | ")));
            QTRY_COMPARE(w.bridge.selected(), lands);
            QTRY_VERIFY(!missed.isEmpty());
            QVERIFY(!missed.last().at(0).toBool());
            QVERIFY2(field->hasActiveFocus(), qPrintable(how));
            QVERIFY2(!noMatch->isVisible(), qPrintable(how));
            QVERIFY2(underItsHeading(), qPrintable(how));
        }

        // Ctrl+F selects the words, so that the next typed take their place.
        QTest::keyClick(w.window, Qt::Key_F, Qt::ControlModifier);
        typeIn(w, "zzz");
        QCOMPARE(field->property("text").toString(), "zzz");
        const qsizetype before = w.bridge.sent.size();
        const qsizetype missedBefore = missed.count();
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(missed.count(), missedBefore + 1);
        QVERIFY(missed.last().at(0).toBool());
        QTRY_VERIFY(noMatch->isVisible());
        QCOMPARE(noMatch->property("text").toString(), "No match");
        QVERIFY(underItsHeading());
        w.click(next);
        QTRY_COMPARE(missed.count(), missedBefore + 2);
        QVERIFY(missed.last().at(0).toBool());
        QVERIFY(noMatch->isVisible());
        typeIn(w, "z");
        QVERIFY(!noMatch->isVisible());
        QCOMPARE(w.since(before), (QStringList{"Find zzz", "Find zzz"}));
        QCOMPARE(w.bridge.selected(), 0);
        QVERIFY(underItsHeading());
    }

    // "No match" is the last search's: it stays while the field gives the window its keys, and as
    // the field has them back with its window active again, and goes once the field takes them
    // again, by Ctrl+F, a click, Tab or Shift+Tab. Words that are empty, or spaces alone, are no
    // search: Return, Shift+Return, › and ‹ on them say nothing and select nothing. The box never
    // hides.
    void theFindBoxSaysNoMatchOnlyForTheSearchItShowsWith() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *box = w.item("findBox");
        QQuickItem *field = w.item("findField");
        QQuickItem *noMatch = w.item("noMatch");
        QVERIFY(box && field && noMatch);
        QTest::keyClick(w.window, Qt::Key_F, Qt::ControlModifier);
        QTRY_VERIFY(field->hasActiveFocus());
        typeIn(w, "zzz");
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_VERIFY(noMatch->isVisible());
        QTest::keyClick(w.window, Qt::Key_Escape);
        QVERIFY(!field->hasActiveFocus());
        QVERIFY(noMatch->isVisible());
        QTest::keyClick(w.window, Qt::Key_F, Qt::ControlModifier);
        QTRY_VERIFY(field->hasActiveFocus());
        QCOMPARE(field->property("selectedText").toString(), "zzz");
        QVERIFY(!noMatch->isVisible());
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_VERIFY(noMatch->isVisible());
        QTest::keyClick(w.window, Qt::Key_Escape);
        QVERIFY(!field->hasActiveFocus());
        QVERIFY(noMatch->isVisible());
        w.click(field);
        QTRY_VERIFY(field->hasActiveFocus());
        QVERIFY(!noMatch->isVisible());
        QCOMPARE(field->property("text").toString(), "zzz");
        for (const bool back : {false, true}) {
            QTest::keyClick(w.window, Qt::Key_Return);
            QTRY_VERIFY(noMatch->isVisible());
            QTest::keyClick(w.window, Qt::Key_Escape);
            QVERIFY(!field->hasActiveFocus());
            QVERIFY(noMatch->isVisible());
            QTest::keyClick(w.window, back ? Qt::Key_Backtab : Qt::Key_Tab,
                            back ? Qt::ShiftModifier : Qt::NoModifier);
            QTRY_VERIFY2(field->hasActiveFocus(), back ? "Shift+Tab" : "Tab");
            QVERIFY2(!noMatch->isVisible(), back ? "Shift+Tab" : "Tab");
        }
        // Another window active, then this one again, the field's keys with it.
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_VERIFY(noMatch->isVisible());
        QWindow other;
        other.resize(100, 100);
        other.show();
        other.requestActivate();
        QVERIFY(QTest::qWaitForWindowActive(&other));
        QTRY_VERIFY(!field->hasActiveFocus());
        w.window->requestActivate();
        QVERIFY(QTest::qWaitForWindowActive(w.window));
        QTRY_VERIFY(field->hasActiveFocus());
        QVERIFY(noMatch->isVisible());
        other.close();

        QTest::keyClick(w.window, Qt::Key_F, Qt::ControlModifier);
        QCOMPARE(field->property("selectedText").toString(), "zzz");
        QTest::keyClick(w.window, Qt::Key_Backspace);
        QCOMPARE(field->property("text").toString(), "");
        const qsizetype emptyFrom = w.bridge.sent.size();
        for (const char *words : {"", "  "}) {
            typeIn(w, words);
            QCOMPARE(field->property("text").toString(), words);
            QTest::keyClick(w.window, Qt::Key_Return);
            QVERIFY2(!noMatch->isVisible(), words);
            QTest::keyClick(w.window, Qt::Key_Return, Qt::ShiftModifier);
            QVERIFY2(!noMatch->isVisible(), words);
            w.click(w.item("findNext"));
            QVERIFY2(!noMatch->isVisible(), words);
            w.click(w.item("findPrevious"));
            QVERIFY2(!noMatch->isVisible(), words);
        }
        QTest::qWait(100);
        QCOMPARE(w.since(emptyFrom), QStringList());
        QCOMPARE(w.bridge.selected(), 0);
        QTest::keyClick(w.window, Qt::Key_Escape);
        QVERIFY(!field->hasActiveFocus());
        QVERIFY(box->isVisible());
    }

    // While the Find field has the keys, those it ends by, moves through or types are its own:
    // Return and the keypad's Enter find, and open or close no row; Up, Down, PgUp and PgDn move
    // nothing; Home and End move through the words; the window's letters type themselves, Shift+G
    // among them. Ctrl+F again selects what was typed. Esc gives the window its keys back and
    // keeps the words, the box still there; a click in the field gives it the keys again.
    void theFindBoxTakesItsKeysAndEscGivesThemBack() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *box = w.item("findBox");
        QQuickItem *field = w.item("findField");
        QVERIFY(box && field);
        QVERIFY(!w.item("findDone"));
        QTest::keyClick(w.window, Qt::Key_F, Qt::ControlModifier);
        QTRY_VERIFY(field->hasActiveFocus());
        const qsizetype from = w.bridge.sent.size();
        const std::vector<std::pair<Qt::Key, Qt::KeyboardModifiers>> keys = {
            {Qt::Key_Return, {}}, {Qt::Key_Enter, Qt::KeypadModifier},
            {Qt::Key_Up, {}},     {Qt::Key_Down, {}},
            {Qt::Key_PageUp, {}}, {Qt::Key_PageDown, {}}};
        for (const auto &[key, modifiers] : keys) {
            const QString name = QKeySequence(key | modifiers).toString();
            QTest::keyClick(w.window, key, modifiers);
            QVERIFY2(w.since(from).isEmpty(), qPrintable(name + ": " + w.since(from).join(" | ")));
            QVERIFY2(field->hasActiveFocus(), qPrintable(name));
        }
        QTest::keyClick(w.window, Qt::Key_J);
        QTest::keyClick(w.window, Qt::Key_K);
        QCOMPARE(field->property("text").toString(), "jk");
        QTest::keyClick(w.window, Qt::Key_Home);
        QCOMPARE(field->property("cursorPosition").toInt(), 0);
        QTest::keyClick(w.window, Qt::Key_End);
        QCOMPARE(field->property("cursorPosition").toInt(), 2);
        QTest::keyClick(w.window, 'G', Qt::ShiftModifier);
        QCOMPARE(field->property("text").toString(), "jkG");
        QVERIFY(field->hasActiveFocus());
        QCOMPARE(w.since(from), QStringList());
        QCOMPARE(field->property("selectedText").toString(), "");
        QTest::keyClick(w.window, Qt::Key_F, Qt::ControlModifier);
        QCOMPARE(field->property("selectedText").toString(), "jkG");
        QVERIFY(field->hasActiveFocus());
        QTest::qWait(100);
        QCOMPARE(w.since(from), QStringList());
        QCOMPARE(w.rows(), 2);
        QCOMPARE(w.bridge.selected(), 0);

        QTest::keyClick(w.window, Qt::Key_Escape);
        QVERIFY(box->isVisible());
        QVERIFY(!field->hasActiveFocus());
        QCOMPARE(field->property("text").toString(), "jkG");
        QCOMPARE(w.since(from), QStringList());
        QTest::keyClick(w.window, Qt::Key_J);
        QCOMPARE(w.since(from), QStringList{"Move 1"});

        // A click in the field gives it the keys again, with the words it had.
        w.click(field);
        QTRY_VERIFY(field->hasActiveFocus());
        QCOMPARE(field->property("text").toString(), "jkG");
        QTest::keyClick(w.window, Qt::Key_Escape);
        QVERIFY(!field->hasActiveFocus());
        QVERIFY(box->isVisible());
        QTest::keyClick(w.window, Qt::Key_K);
        QCOMPARE(w.since(from), (QStringList{"Move 1", "Move -1"}));
    }

    // While an edit is open, Find waits: from its box, Return would select another row, which ends
    // the edit and drops its typed wording. The box is greyed, never hidden, and Ctrl+F types
    // nothing into the edit's field. An edit opened while the box has the keys, by Finding ▸ Edit
    // Wording… as E there is a letter the Find field types, takes them: the Find field, greyed,
    // gives them up, and keeps its words. By the right-click menu's Edit Wording…, the right-click
    // has given the window its keys already, and the edit takes them alike.
    void theFindBoxWaitsWhileAnEditIsOpen() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QObject *find = w.find("find");
        QQuickItem *findField = w.item("findField");
        QQuickItem *previous = w.item("findPrevious");
        QQuickItem *next = w.item("findNext");
        QQuickItem *editField = inEdit(w, "editField");
        QQuickItem *now = w.item("nowBlock");
        QObject *menu = w.find("rowMenu");
        QVERIFY(find && findField && previous && next && editField && now && menu);
        const QList<QQuickItem *> parts = {findField, previous, next};
        QTRY_VERIFY(find->property("enabled").toBool());
        const qsizetype from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_E);
        QTRY_VERIFY(editField->hasActiveFocus());
        QTRY_VERIFY(!find->property("enabled").toBool());
        for (QQuickItem *part : parts) {
            QVERIFY2(!part->isEnabled(), qPrintable(part->objectName()));
            QVERIFY2(part->isVisible(), qPrintable(part->objectName()));
        }
        const QString wording = editField->property("text").toString();
        QTest::keyClick(w.window, Qt::Key_F, Qt::ControlModifier);
        QCOMPARE(editField->property("text").toString(), wording);
        QVERIFY(editField->hasActiveFocus());
        QVERIFY(!findField->hasActiveFocus());
        QTRY_VERIFY(w.since(from) == QStringList{"Edit"});
        QTest::keyClick(w.window, Qt::Key_Escape);
        QCOMPARE(w.since(from), (QStringList{"Edit", "CancelEdit"}));
        QTRY_VERIFY(find->property("enabled").toBool());
        for (QQuickItem *part : parts) {
            QVERIFY2(part->isEnabled(), qPrintable(part->objectName()));
        }

        QTest::keyClick(w.window, Qt::Key_F, Qt::ControlModifier);
        QTRY_VERIFY(findField->hasActiveFocus());
        QTest::keyClick(w.window, Qt::Key_E);
        QCOMPARE(findField->property("text").toString(), "e");
        QCOMPARE(w.since(from), (QStringList{"Edit", "CancelEdit"}));
        QObject *edit = w.find("edit");
        QTRY_VERIFY(edit->property("enabled").toBool());
        QVERIFY(QMetaObject::invokeMethod(edit, "trigger"));
        QCOMPARE(w.since(from), (QStringList{"Edit", "CancelEdit", "Edit"}));
        QTRY_VERIFY(editField->hasActiveFocus());
        QVERIFY(!findField->hasActiveFocus());
        QVERIFY(!findField->isEnabled());
        QTest::keyClick(w.window, Qt::Key_Escape);
        QCOMPARE(w.since(from), (QStringList{"Edit", "CancelEdit", "Edit", "CancelEdit"}));
        QTRY_VERIFY(!w.bridge.editing());
        QCOMPARE(findField->property("text").toString(), "e");

        QTest::keyClick(w.window, Qt::Key_F, Qt::ControlModifier);
        QTRY_VERIFY(findField->hasActiveFocus());
        QTRY_VERIFY(edit->property("enabled").toBool());
        const QString select = selecting(w, w.bridge.selected());
        const qsizetype menuFrom = w.bridge.sent.size();
        w.rightClick(now);
        QTRY_VERIFY(menu->property("opened").toBool());
        QQuickItem *rowEdit = rowMenuItem(w, "rowEdit");
        QVERIFY(rowEdit);
        QTRY_VERIFY(rowEdit->property("enabled").toBool());
        w.click(rowEdit);
        QTRY_VERIFY(!menu->property("visible").toBool());
        QTRY_COMPARE(w.since(menuFrom), (QStringList{select, "Edit"}));
        // The window manager gives the keys back to the window a menu drawn in a window of its own
        // was over, which offscreen has none to do.
        w.window->requestActivate();
        QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));
        QTRY_VERIFY(editField->hasActiveFocus());
        QVERIFY(!findField->hasActiveFocus());
        QVERIFY(!findField->isEnabled());
        QTest::keyClick(w.window, Qt::Key_Escape);
        QCOMPARE(w.since(menuFrom), (QStringList{select, "Edit", "CancelEdit"}));
        QTRY_VERIFY(!w.bridge.editing());
        QCOMPARE(findField->property("text").toString(), "e");
    }

    // A click on a row, or on its triangle, while the Find field has the keys selects the row, the
    // triangle opening or closing it too, and gives the window its keys back, the words kept: the
    // box stays, and a letter after the click is the window's, not typed into the field.
    void aClickOnARowTakesTheKeysFromTheFindBox_data() {
        QTest::addColumn<QString>("style");
        QTest::addColumn<bool>("triangle");
        QTest::newRow("a Two Lines row") << "twoLines" << false;
        QTest::newRow("a Two Lines row's triangle") << "twoLines" << true;
        QTest::newRow("a Compact row") << "compact" << false;
        QTest::newRow("a Compact row's triangle") << "compact" << true;
    }
    void aClickOnARowTakesTheKeysFromTheFindBox() {
        QFETCH(QString, style);
        QFETCH(bool, triangle);
        Shown w({media()});
        w.settings.setRowStyle(style);
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *field = w.item("findField");
        QVERIFY(field);
        // Opened, so that the find lands on another row than the one clicked.
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.rows(), 4);
        QTest::keyClick(w.window, Qt::Key_F, Qt::ControlModifier);
        QTRY_VERIFY(field->hasActiveFocus());
        typeIn(w, "befor");
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.bridge.selected(), 1);
        QVERIFY(field->hasActiveFocus());
        QTRY_VERIFY(w.delegate(0) && drawnStyle(w.delegate(0)) == style);
        QStringList clicked;
        const qsizetype from = w.bridge.sent.size();
        if (triangle) {
            clicked << toggling(w, 0);
            // Past the column's first 8 px, which the handle between the sidebar and the list
            // takes.
            QQuickItem *disclosure = Shown::item(w.delegate(0), "rowDisclosure");
            QVERIFY(disclosure && disclosure->isVisible());
            QTest::mouseClick(
                w.window, Qt::LeftButton, {},
                disclosure->mapToScene(QPointF(9, disclosure->height() / 2)).toPoint());
        } else {
            clicked << selecting(w, 0);
            w.click(w.delegate(0));
        }
        QCOMPARE(w.since(from), clicked);
        QTRY_COMPARE(w.bridge.selected(), 0);
        QTRY_COMPARE(w.rows(), triangle ? 2 : 4);
        QVERIFY(!field->hasActiveFocus());
        QCOMPARE(field->property("text").toString(), "befor");
        QTRY_VERIFY(w.find("accept")->property("enabled").toBool());
        QTest::keyClick(w.window, Qt::Key_A);
        QCOMPARE(w.since(from), clicked + QStringList{"Accept"});
        QTRY_COMPARE(w.decision(0), "Accepted");
        QCOMPARE(field->property("text").toString(), "befor");
        QTest::keyClick(w.window, Qt::Key_U);
        QCOMPARE(w.since(from), (clicked + QStringList{"Accept", "Undo"}));
        QTRY_COMPARE(w.decision(0), "To review");
    }

    // A click on an entry of the sidebar, an episode, a filter or a review, while the Find field
    // has the keys asks review about it and gives the window its keys back, the words kept: the
    // box stays, and a letter after the click is the window's, not typed into the field.
    void aClickInTheSidebarTakesTheKeysFromTheFindBox_data() {
        QTest::addColumn<QString>("entry");
        QTest::newRow("an episode") << "episode1";
        QTest::newRow("a filter") << "filter1";
        QTest::newRow("a review") << "review0";
    }
    void aClickInTheSidebarTakesTheKeysFromTheFindBox() {
        QFETCH(QString, entry);
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *field = w.item("findField");
        QVERIFY(field);
        // A list makes its entries when it next lays itself out, which can come after the rows.
        QTRY_VERIFY(w.item(qPrintable(entry)));
        // Opened, so that the find lands on another row.
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.rows(), 4);
        QTest::keyClick(w.window, Qt::Key_F, Qt::ControlModifier);
        QTRY_VERIFY(field->hasActiveFocus());
        typeIn(w, "befor");
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.bridge.selected(), 1);
        QVERIFY(field->hasActiveFocus());
        const qsizetype from = w.bridge.sent.size();
        w.click(w.item(qPrintable(entry)));
        QVERIFY(!w.since(from).isEmpty());
        QVERIFY(!field->hasActiveFocus());
        QCOMPARE(field->property("text").toString(), "befor");
        const qsizetype clicked = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_J);
        QCOMPARE(w.since(clicked), QStringList{"Move 1"});
        QCOMPARE(field->property("text").toString(), "befor");
    }

    // A right-click on a row, or on the finding in the details panel, while the Find field has the
    // keys gives the window its keys back as its menu opens, the words kept: once the menu closes,
    // by Esc or by an item, the keys are the window's, not the field's again, and a letter after it
    // is the window's, not typed into the field.
    void aRightClickMenuTakesTheKeysFromTheFindBox_data() {
        QTest::addColumn<bool>("onDetails");
        QTest::addColumn<bool>("byItem");
        QTest::newRow("a row's, closed by Esc") << false << false;
        QTest::newRow("a row's, closed by an item") << false << true;
        QTest::newRow("the details', closed by Esc") << true << false;
        QTest::newRow("the details', closed by an item") << true << true;
    }
    void aRightClickMenuTakesTheKeysFromTheFindBox() {
        QFETCH(bool, onDetails);
        QFETCH(bool, byItem);
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *field = w.item("findField");
        QObject *menu = w.find("rowMenu");
        QVERIFY(field && menu);
        QTest::keyClick(w.window, Qt::Key_F, Qt::ControlModifier);
        QTRY_VERIFY(field->hasActiveFocus());
        typeIn(w, "befor");
        QTRY_VERIFY(w.delegate(0));
        QQuickItem *clicked = onDetails ? w.item("nowBlock") : w.delegate(0);
        QVERIFY(clicked && clicked->isVisible());
        w.rightClick(clicked);
        QTRY_VERIFY(menu->property("opened").toBool());
        const qsizetype from = w.bridge.sent.size();
        if (byItem) {
            QQuickItem *accept = rowMenuItem(w, "rowAccept");
            QVERIFY(accept);
            QTRY_VERIFY(accept->property("enabled").toBool());
            w.click(accept);
        } else {
            QTest::keyClick(w.window, Qt::Key_Escape);
        }
        QTRY_VERIFY(!menu->property("visible").toBool());
        // The window manager gives the keys back to the window a menu drawn in a window of its own
        // was over, which offscreen has none to do.
        w.window->requestActivate();
        QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));
        QVERIFY(!field->hasActiveFocus());
        QCOMPARE(field->property("text").toString(), "befor");
        // Accept, by the menu's item or by A, then Undo by U: the window's keys.
        if (!byItem) {
            QTRY_VERIFY(w.find("accept")->property("enabled").toBool());
            QTest::keyClick(w.window, Qt::Key_A);
        }
        QTRY_COMPARE(w.since(from), QStringList{"Accept"});
        QTRY_COMPARE(w.decision(0), "Accepted");
        QTest::keyClick(w.window, Qt::Key_U);
        QCOMPARE(w.since(from), (QStringList{"Accept", "Undo"}));
        QTRY_COMPARE(w.decision(0), "To review");
        QCOMPARE(field->property("text").toString(), "befor");
    }

    // A click on Undo, Reject or Accept under the video, on the control bar's Play/Pause beside
    // them, on the video or on the list's Rows button, while the Find field has the keys, gives the
    // window its keys back, the words kept: none of them takes the keys, and the box stays, so a
    // letter after the click is the window's, not typed into the field. The Rows menu the button
    // opens leaves the keys with the window as it closes.
    void aClickUnderTheVideoOrOnRowsTakesTheKeysFromTheFindBox_data() {
        QTest::addColumn<QString>("control");
        QTest::addColumn<QStringList>("asks");
        QTest::addColumn<QString>("decided");
        QTest::newRow("Undo") << "undoButton" << QStringList{"Undo"} << "To review";
        QTest::newRow("Reject") << "rejectButton" << QStringList{"Reject"} << "Rejected";
        QTest::newRow("Accept") << "acceptButton" << QStringList{"Accept"} << "Accepted";
        QTest::newRow("the bar's Play/Pause")
            << "playButton" << QStringList{"PlayPause Play"} << "To review";
        QTest::newRow("the video") << "video" << QStringList() << "To review";
        QTest::newRow("the Rows button") << "rowStyleButton" << QStringList() << "To review";
    }
    void aClickUnderTheVideoOrOnRowsTakesTheKeysFromTheFindBox() {
        QFETCH(QString, control);
        QFETCH(QStringList, asks);
        QFETCH(QString, decided);
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *field = w.item("findField");
        // The video in its own window, where the click lands; the bar's button the row's, the one
        // the main window's scene holds while the pane draws in that window.
        QQuickItem *clicked =
            control == "video" ? w.videoItem("video") : w.item(qPrintable(control));
        QObject *rowsMenu = w.find("rowsMenu");
        QVERIFY(field && clicked && rowsMenu);
        // Opened, so that the find lands on another row, a member.
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.rows(), 4);
        QTest::keyClick(w.window, Qt::Key_F, Qt::ControlModifier);
        QTRY_VERIFY(field->hasActiveFocus());
        typeIn(w, "befor");
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.bridge.selected(), 1);
        QVERIFY(field->hasActiveFocus());
        QTRY_VERIFY(clicked->isEnabled());
        const qsizetype from = w.bridge.sent.size();
        w.click(clicked);
        QCOMPARE(w.since(from), asks);
        if (control == "rowStyleButton") {
            QTRY_VERIFY(rowsMenu->property("opened").toBool());
            QTest::keyClick(w.window, Qt::Key_Escape);
            QTRY_VERIFY(!rowsMenu->property("visible").toBool());
            // The window manager gives the keys back to the window a menu drawn in a window of its
            // own was over, which offscreen has none to do.
            w.window->requestActivate();
            QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));
        }
        QVERIFY(!field->hasActiveFocus());
        QCOMPARE(field->property("text").toString(), "befor");
        // Undone once review has decided, so that the run is left as found.
        QTRY_COMPARE(w.decision(1), decided);
        QTest::keyClick(w.window, Qt::Key_U);
        QCOMPARE(w.since(from), asks + QStringList{"Undo"});
        QCOMPARE(field->property("text").toString(), "befor");
        QTRY_COMPARE(w.decision(1), "To review");
    }

    // A click anywhere else in the window while the Find field has the keys gives the window its
    // keys back, the words kept, whatever it lands on: the finding's place in the details panel,
    // Technical details, the list below its rows, a handle between the columns, the toolbar's
    // title, or the fix while review asks, whose Edit then only lets the question go, and opens no
    // edit to take the keys.
    void aClickAnywhereElseTakesTheKeysFromTheFindBox_data() {
        QTest::addColumn<QString>("where");
        QTest::newRow("the finding's place") << "place";
        QTest::newRow("Technical details") << "technical";
        QTest::newRow("the list below its rows") << "below the rows";
        QTest::newRow("a column handle") << "a column handle";
        QTest::newRow("the toolbar's title") << "title";
        QTest::newRow("the fix while review asks") << "the fix";
    }
    void aClickAnywhereElseTakesTheKeysFromTheFindBox() {
        QFETCH(QString, where);
        Shown w({media()});
        StandIn standIn(w);
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *box = w.item("findBox");
        QQuickItem *field = w.item("findField");
        QQuickItem *list = w.item("findings");
        QVERIFY(box && field && list);
        QTRY_VERIFY(w.delegate(1));
        QPoint at;
        QStringList asks;
        if (where == "below the rows") {
            QQuickItem *lastRow = w.delegate(1);
            const qreal end = lastRow->mapToItem(list, QPointF(0, lastRow->height())).y();
            QVERIFY2(end < list->height() - 2, qPrintable(QString::number(end)));
            at = list->mapToScene(QPointF(list->width() / 2, (end + list->height()) / 2)).toPoint();
        } else if (where == "a column handle") {
            at = w.handle(w.item("sidebar"), list->parentItem());
        } else if (where == "the fix") {
            QQuickItem *area = inEdit(w, "rewordArea");
            QQuickItem *line = inEdit(w, "blockLine");
            QVERIFY(area && line);
            QTRY_VERIFY(area->isVisible());
            QTRY_VERIFY(inDetailsView(w, line));
            at = w.middle(line);
            asks << "Edit";
        } else {
            QQuickItem *clicked = w.item(qPrintable(where));
            QVERIFY(clicked && clicked->isVisible());
            if (where != "title") {
                roomForTheBar(w);
                if (QTest::currentTestFailed()) {
                    return;
                }
                QTRY_VERIFY(inDetailsView(w, clicked));
            }
            at = w.middle(clicked);
        }
        QVERIFY(!box->contains(box->mapFromScene(at)));
        QTest::keyClick(w.window, Qt::Key_F, Qt::ControlModifier);
        QTRY_VERIFY(field->hasActiveFocus());
        typeIn(w, "befor");
        if (where == "the fix") {
            standIn.holdQuiet();
        }
        const qsizetype from = w.bridge.sent.size();
        QTest::mouseClick(w.window, Qt::LeftButton, {}, at);
        QCOMPARE(w.since(from), asks);
        if (where == "the fix") {
            subcheck_ffi::Summary done = standIn.last->summary;
            done.answered = static_cast<uint64_t>(w.bridge.sent.size());
            standIn.emitChanged(done);
            QVERIFY(!w.bridge.editing());
        }
        QVERIFY(!field->hasActiveFocus());
        QCOMPARE(field->property("text").toString(), "befor");
        const qsizetype clicked = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_J);
        QCOMPARE(w.since(clicked), QStringList{"Move 1"});
        QCOMPARE(field->property("text").toString(), "befor");
    }

    // The three columns side by side, the list between; the video's place at the top of the
    // details panel, 16:9 at its width, and the video the mpv of the window's player; a key of the
    // video's reaches it through review, whose answer is the status bar, and Space with no video
    // open opens the selected finding to play. Offscreen, mpv never becomes ready, so Show in
    // Video waits there.
    void theColumnsAndTheVideoAreWhereTheyBelong() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *sidebar = w.item("sidebar");
        QQuickItem *list = w.item("findings");
        QQuickItem *details = w.item("details");
        QQuickItem *slot = w.item("videoSlot");
        QQuickItem *video = w.videoItem("video");
        QVERIFY(sidebar && list && details && slot && video);
        const auto left = [](QQuickItem *of) { return of->mapToScene(QPointF(0, 0)).x(); };
        QCOMPARE(left(sidebar), 0.0);
        QVERIFY(left(list) >= sidebar->width());
        QVERIFY(left(details) >= left(list) + list->width());
        QVERIFY(qAbs(left(details) + details->width() - w.window->width()) < 1);
        QCOMPARE(video->property("player").value<PlayerPort *>(), &w.player);
        QCOMPARE(left(slot), left(details));
        QCOMPARE(slot->width(), details->width());
        QTRY_VERIFY(qAbs(slot->height() - slot->width() * 9 / 16) < 1);
        QCOMPARE(slot->mapToItem(details, QPointF(0, 0)).y(), 0.0);

        QObject *status = w.find("statusLine");
        QTest::keyClick(w.window, Qt::Key_Right);
        QTRY_COMPARE(status->property("text").toString(),
                     "The video has no file open; Show in Video opens one");
        QTest::keyClick(w.window, Qt::Key_O);
        QTRY_COMPARE(status->property("text").toString(), "Opening E01 at 0:00:01.000");
        // The Open comes after the file check, on its own thread; a seek before it finds no Open.
        QTRY_VERIFY(w.player.opening());
        QTest::keyClick(w.window, Qt::Key_Right);
        QTRY_COMPARE(status->property("text").toString(), "The video is still opening the file");
        QTest::keyClick(w.window, Qt::Key_O, Qt::ShiftModifier);
        QTRY_COMPARE(status->property("text").toString(), "Video closed");
        QTest::keyClick(w.window, Qt::Key_Space);
        QTRY_COMPARE(status->property("text").toString(), "Opening E01 at 0:00:01.000, will play");
    }

    // The video draws in a window of its own, black, which a container in the details panel holds
    // at the video's place, 16:9 at the panel's width: the video, the mark in its corner, the busy
    // animation and the pane's own control bar are that window's, and none of them is in the main
    // window's scene. Held, that bar is hidden, as the row under the video has the one that shows,
    // and the video fills the pane. The window keeps to the place as the main window is resized and
    // as the columns are dragged.
    void theVideoDrawsInAWindowOfItsOwnThatTheDetailsPanelHolds() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickWindow *video = w.videoWindow();
        QVERIFY(video);
        QVERIFY(video->isVisible());
        QCOMPARE(video->color(), QColor(Qt::black));
        for (const char *name :
             {"videoPane", "video", "playIndicator", "videoLoading", "controlBar", "quietLine"}) {
            QQuickItem *each = w.videoItem(name);
            QVERIFY2(each, name);
            QVERIFY2(each->window() == video, name);
        }
        QVERIFY(!w.item("video"));
        auto *mpv = qobject_cast<MpvItem *>(w.videoItem("video"));
        QQuickItem *pane = w.videoItem("videoPane");
        QQuickItem *bar = w.videoItem("controlBar");
        QVERIFY(mpv && pane && bar);
        QCOMPARE(mpv->player(), &w.player);
        // Held, the pane's bar is hidden, and the video fills the pane.
        QVERIFY(!bar->isVisible());
        QTRY_COMPARE(mpv->mapRectToItem(pane, mpv->boundingRect()), pane->boundingRect());
        auto *container = qobject_cast<QQuickItem *>(w.find("videoContainer"));
        QQuickItem *slot = w.item("videoSlot");
        QQuickItem *details = w.item("details");
        QQuickItem *list = w.item("findings");
        QVERIFY(container && slot && details && list);
        QCOMPARE(container->property("window").value<QWindow *>(), video);
        QCOMPARE(container->parentItem(), slot);
        // What keeps the video's window from its place, said; nothing once it is there.
        const auto off = [&] {
            QStringList said;
            if (container->size() != slot->size()) {
                said << QStringLiteral("the container is %1x%2 in a place %3x%4")
                            .arg(container->width())
                            .arg(container->height())
                            .arg(slot->width())
                            .arg(slot->height());
            }
            if (qAbs(slot->width() - details->width()) >= 0.5 ||
                qAbs(slot->height() - slot->width() * 9 / 16) > 1) {
                said << QStringLiteral("the place is %1x%2 in a panel %3 wide")
                            .arg(slot->width())
                            .arg(slot->height())
                            .arg(details->width());
            }
            const QRect held(container->mapToScene(QPointF()).toPoint(),
                             container->size().toSize());
            if (video->geometry() != held) {
                said << QStringLiteral("the window is at %1,%2 %3x%4, held at %5,%6 %7x%8")
                            .arg(video->x())
                            .arg(video->y())
                            .arg(video->width())
                            .arg(video->height())
                            .arg(held.x())
                            .arg(held.y())
                            .arg(held.width())
                            .arg(held.height());
            }
            return said.join(QStringLiteral("; "));
        };
        const auto place = [slot] { return slot->mapRectToScene(slot->boundingRect()); };
        QTRY_VERIFY2(off().isEmpty(), qPrintable(off()));
        const QRectF first = place();
        w.window->resize(1100, 700);
        QTRY_VERIFY(place() != first);
        QTRY_VERIFY2(off().isEmpty(), qPrintable(off()));
        const QRectF resized = place();
        w.drag(list, details, 40);
        QTRY_VERIFY(place() != resized);
        QTRY_VERIFY2(off().isEmpty(), qPrintable(off()));
    }

    // View ▸ Pop Out Video takes the video's window out of the details panel, into a window of its
    // own, 960 by 540, whose keys reach review as the main window's do, once each; Ctrl+W typed in
    // it puts it back rather than quit, as a person closes the window the key is typed in. Twice
    // round, as each time out sets again what the container's hold took away. The main window has
    // its keys after.
    void popOutVideoTakesTheVideoOutAndCtrlWPutsItBack() {
        Shown w({media()});
        QSignalSpy finished(&w.bridge, &SessionBridge::finished);
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickWindow *video = w.videoWindow();
        QObject *container = w.find("videoContainer");
        QObject *popOut = w.find("popOutVideo");
        QVERIFY(video && container && popOut);
        // Space's Play/Pause carries the word the bar shows as it is pressed: Play in the first
        // round, with nothing open; in the second, what a click does to the open that Space began.
        const std::vector<std::pair<Qt::Key, QStringList>> keys = {
            {Qt::Key_J, {"Move 1"}}, {Qt::Key_K, {"Move -1"}}, {Qt::Key_Space, {}}};
        for (int round = 1; round <= 2; ++round) {
            qsizetype from = w.bridge.sent.size();
            QVERIFY(QMetaObject::invokeMethod(popOut, "trigger"));
            QCOMPARE(w.since(from), QStringList());
            QCOMPARE(container->property("window").value<QWindow *>(), nullptr);
            QVERIFY(video->isVisible());
            // Holds offscreen without popOut's null first: only the Plasma and Mac runs guard it.
            QCOMPARE(video->transientParent(), w.window);
            QCOMPARE(video->size(), QSize(960, 540));
            QVERIFY(popOut->property("checked").toBool());
            video->requestActivate();
            QVERIFY(QTest::qWaitForWindowActive(video));
            for (const auto &[key, listed] : keys) {
                const QStringList actions =
                    key == Qt::Key_Space
                        ? QStringList{"PlayPause " + Shown::text(w.shownBar(), "playWord")}
                        : listed;
                from = w.bridge.sent.size();
                QTest::keyClick(video, key);
                QVERIFY2(w.since(from) == actions,
                         qPrintable(QStringLiteral("round %1, %2: %3")
                                        .arg(round)
                                        .arg(QKeySequence(key).toString(),
                                             w.since(from).join(QStringLiteral(" | ")))));
            }
            from = w.bridge.sent.size();
            QTest::keyClick(video, Qt::Key_W, Qt::ControlModifier);
            QCOMPARE(w.since(from), QStringList());
            QCOMPARE(container->property("window").value<QWindow *>(), video);
            QVERIFY(!popOut->property("checked").toBool());
        }
        QCOMPARE(finished.count(), 0);
        const qsizetype from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_J);
        QCOMPARE(w.since(from), QStringList{"Move 1"});
    }

    // Where windows cannot place themselves, as on Wayland, the video's window has its native
    // window before the details panel first holds it, and stays hidden until the panel shows it;
    // elsewhere it has none until then. Qt's Wayland window learns its parent only from a change of
    // parent, so a window first made inside the container is never let go of, and the next resize
    // of the popped-out window crashes. Offscreen, the settings told the platform is Wayland stand
    // in for it: the window is seen made when first held, and taken out and put back. The other row
    // sees it not made when first held, so that each row shows the probe tells the two apart.
    void theVideosWindowIsMadeBeforeThePanelHoldsItOnWayland_data() {
        QTest::addColumn<QString>("platform");
        QTest::addColumn<bool>("made");
        QTest::newRow("wayland") << QStringLiteral("wayland") << true;
        QTest::newRow("where windows place themselves") << QGuiApplication::platformName() << false;
    }
    void theVideosWindowIsMadeBeforeThePanelHoldsItOnWayland() {
        QFETCH(QString, platform);
        QFETCH(bool, made);
        if (!made && QGuiApplication::platformName().startsWith(QLatin1String("wayland"))) {
            QSKIP("Qt itself runs on Wayland here, so this row is the wayland row under another "
                  "name");
        }
        FirstHold hold;
        QCoreApplication::instance()->installEventFilter(&hold);
        const auto removed =
            qScopeGuard([&hold] { QCoreApplication::instance()->removeEventFilter(&hold); });
        Shown w({media()}, {}, {}, platform);
        QQuickWindow *video = w.videoWindow();
        QVERIFY(video);
        // Right after the load, before the main window shows.
        QCOMPARE(video->handle() != nullptr, made);
        QVERIFY(!video->isVisible());
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QTRY_VERIFY(hold.madeAtHold.has_value());
        QCOMPARE(*hold.madeAtHold, made);
        if (made) {
            // One round trip under the settings' Wayland rules, which place no window: out and
            // back in, laid out each time, its native window never destroyed from the first hold
            // on: a let-go or a hold that destroyed it would make the next hold a fresh create
            // inside the container again. Both ways by the View menu's item, not by a key: the
            // layout is what this sees, and other tests see the keys. A compositor need not give
            // the pop-out the keys, and it reads active through the main window either way.
            QObject *popOut = w.find("popOutVideo");
            QVERIFY(popOut);
            QVERIFY(QMetaObject::invokeMethod(popOut, "trigger"));
            QTRY_VERIFY(w.window->property("videoOut").toBool());
            QTRY_VERIFY2(w.videoNotLaidOut().isEmpty(), qPrintable(w.videoNotLaidOut()));
            QCOMPARE(hold.destroyedSince, 0);
            QVERIFY(QMetaObject::invokeMethod(popOut, "trigger"));
            QTRY_VERIFY(!w.window->property("videoOut").toBool());
            QTRY_VERIFY2(w.videoNotLaidOut().isEmpty(), qPrintable(w.videoNotLaidOut()));
            QCOMPARE(hold.destroyedSince, 0);
        }
    }

    // Ctrl+W typed in the main window while the video is out quits, as it does with the video in:
    // the pop-out, transient for the main window, reads active whenever the main window does, so
    // it is the pop-out's keys, not its being active, that make Ctrl+W put the video back.
    void ctrlWInTheMainWindowQuitsWhileTheVideoIsOut() {
        Shown w({media()});
        QSignalSpy finished(&w.bridge, &SessionBridge::finished);
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QObject *popOut = w.find("popOutVideo");
        QVERIFY(popOut);
        QVERIFY(QMetaObject::invokeMethod(popOut, "trigger"));
        QVERIFY(QTest::qWaitForWindowActive(w.videoWindow()));
        w.window->requestActivate();
        QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));
        const qsizetype from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_W, Qt::ControlModifier);
        QCOMPARE(w.since(from), (QStringList{"Interrupt"}));
        QVERIFY(w.window->property("videoOut").toBool());
        QTRY_COMPARE(finished.count(), 1);
    }

    // The popped-out window's own close puts the video back, the same window and the same video,
    // and asks review nothing.
    void closingThePoppedOutWindowPutsItBack() {
        Shown w({media()});
        QSignalSpy finished(&w.bridge, &SessionBridge::finished);
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        const QPointer<QQuickWindow> video = w.videoWindow();
        const QPointer<QQuickItem> mpv = w.videoItem("video");
        QObject *container = w.find("videoContainer");
        QObject *popOut = w.find("popOutVideo");
        QVERIFY(video && mpv && container && popOut);
        QVERIFY(QMetaObject::invokeMethod(popOut, "trigger"));
        QVERIFY(w.window->property("videoOut").toBool());
        QCOMPARE(container->property("window").value<QWindow *>(), nullptr);
        const qsizetype from = w.bridge.sent.size();
        QVERIFY(!video->close());
        QVERIFY(!w.window->property("videoOut").toBool());
        QVERIFY(video && mpv);
        QCOMPARE(container->property("window").value<QWindow *>(), video.data());
        QCOMPARE(w.videoWindow(), video.data());
        QCOMPARE(w.videoItem("video"), mpv.data());
        QCOMPARE(w.since(from), QStringList());
        QCOMPARE(finished.count(), 0);
    }

    // Held in the details panel, the video's window takes no focus, so that a click on the video
    // leaves the keys where they were: with an open edit's field, which the next letter is typed
    // into. Out, it takes focus, and in again, none. Offscreen, no click moves the focus between
    // windows: this sees the flag, and that no part of the video takes the keys. Nor does the
    // control bar in the row under the video, in the main window: a click on its Play/Pause does
    // what the button does and leaves the field the keys.
    void theEmbeddedVideoTakesNoFocus() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickWindow *video = w.videoWindow();
        QObject *popOut = w.find("popOutVideo");
        QVERIFY(video && popOut);
        QVERIFY(video->flags().testFlag(Qt::WindowDoesNotAcceptFocus));
        QVERIFY(QMetaObject::invokeMethod(popOut, "trigger"));
        QVERIFY(!video->flags().testFlag(Qt::WindowDoesNotAcceptFocus));
        QVERIFY(QMetaObject::invokeMethod(popOut, "trigger"));
        QVERIFY(video->flags().testFlag(Qt::WindowDoesNotAcceptFocus));
        QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));

        const qsizetype from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_E);
        QQuickItem *field = inEdit(w, "editField");
        QVERIFY(field);
        QTRY_VERIFY(field->hasActiveFocus());
        const QString wording = field->property("text").toString();
        const qsizetype clicked = w.bridge.sent.size();
        w.click(w.videoItem("video"));
        QVERIFY(field->hasActiveFocus());
        QTest::keyClick(w.window, 'q');
        QCOMPARE(w.since(clicked), QStringList());
        QCOMPARE(field->property("text").toString(), wording + "q");
        QVERIFY(w.item("rowBar"));
        w.click(Shown::item(w.item("rowBar"), "playButton"));
        QCOMPARE(w.since(clicked), QStringList{"PlayPause Play"});
        QVERIFY(field->hasActiveFocus());
        QTest::keyClick(w.window, 'q');
        QCOMPARE(w.since(clicked), QStringList{"PlayPause Play"});
        QCOMPARE(field->property("text").toString(), wording + "qq");
        // Ended unsaved, so that the run is left as found.
        QTest::keyClick(w.window, Qt::Key_Escape);
        QCOMPARE(w.since(from), (QStringList{"Edit", "PlayPause Play", "CancelEdit"}));
        QTRY_VERIFY(!w.bridge.editing());
    }

    // The first Pop Out opens the video at 960 by 540, centred on the free area of the main
    // window's screen; after that, at the size and place it was left at: across a Pop In, however
    // the main window and its columns move the video while it is held, and across a restart.
    void popOutOpensWhereItWasLeftAndKeepsItAcrossARestart() {
        QTemporaryDir kept;
        QVERIFY(kept.isValid());
        const QRect left(QPoint(300, 200), QSize(800, 450));
        const auto there = [&left](QQuickWindow *video) {
            return video->geometry() == left ? QString()
                                             : QStringLiteral("the pop-out is at %1,%2 %3x%4")
                                                   .arg(video->x())
                                                   .arg(video->y())
                                                   .arg(video->width())
                                                   .arg(video->height());
        };
        {
            Shown w({media()}, kept.path());
            QVERIFY(w.start());
            QTRY_COMPARE(w.rows(), 2);
            QObject *popOut = w.find("popOutVideo");
            QQuickWindow *video = w.videoWindow();
            QQuickItem *list = w.item("findings");
            QQuickItem *details = w.item("details");
            QVERIFY(popOut && video && list && details);
            QVERIFY(QMetaObject::invokeMethod(popOut, "trigger"));
            QCOMPARE(video->size(), QSize(960, 540));
            const QRect free = w.window->screen()->availableGeometry();
            const QPoint centred =
                free.topLeft() + QPoint((free.width() - 960) / 2, (free.height() - 540) / 2);
            const QPoint frame = video->framePosition();
            QVERIFY2(qAbs(frame.x() - centred.x()) <= 1 && qAbs(frame.y() - centred.y()) <= 1,
                     qPrintable(QStringLiteral("the frame is at %1,%2, centred is %3,%4")
                                    .arg(frame.x())
                                    .arg(frame.y())
                                    .arg(centred.x())
                                    .arg(centred.y())));
            QVERIFY(resizeAndMove(video, left));

            QVERIFY(QMetaObject::invokeMethod(popOut, "trigger"));
            QVERIFY(QMetaObject::invokeMethod(popOut, "trigger"));
            QVERIFY2(there(video).isEmpty(), qPrintable(there(video)));

            QVERIFY(QMetaObject::invokeMethod(popOut, "trigger"));
            QTRY_VERIFY(w.videoNotLaidOut().isEmpty());
            const QRect held = video->geometry();
            w.window->resize(1100, 700);
            w.drag(list, details, 40);
            QTRY_VERIFY(video->geometry().size() != held.size() &&
                        video->geometry().topLeft() != held.topLeft());
            QTRY_VERIFY(w.videoNotLaidOut().isEmpty());
            // Longer than the settings wait for a window to settle.
            static_cast<void>(Shown::runUntil([] { return false; }, 400));
            QVERIFY(QMetaObject::invokeMethod(popOut, "trigger"));
            QVERIFY2(there(video).isEmpty(), qPrintable(there(video)));
        }
        Shown w({media()}, kept.path());
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickWindow *video = w.videoWindow();
        QVERIFY(video);
        QVERIFY(QMetaObject::invokeMethod(w.find("popOutVideo"), "trigger"));
        QVERIFY2(there(video).isEmpty(), qPrintable(there(video)));
    }

    // The pop-out's title names the episode of the file the video shows, as the episodes list names
    // it, once mpv shows that file; with none shown, or once the video is closed, it is the app's
    // name. While an Open of another episode's file waits for mpv, past its settle time too, as on
    // a slow share, the title keeps the episode whose frame still shows. The main window's title is
    // the view's all the while. On a fake mpv in the pane's place, which the test answers as mpv
    // would, and made first, as the window's end stops it.
    void thePopOutsTitleNamesTheEpisodeItShows() {
        FakeMpv fake;
        int reports = 0;
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QVERIFY(QMetaObject::invokeMethod(w.find("popOutVideo"), "trigger"));
        QQuickWindow *video = w.videoWindow();
        auto *mpv = qobject_cast<MpvItem *>(w.videoItem("video"));
        QVERIFY(video && mpv);
        connect(&w.player, &PlayerPort::reported, this,
                [&reports](const subcheck_ffi::PlayerReport &) { ++reports; });
        w.player.attach(&fake);
        w.player.ready();
        QCOMPARE(video->title(), "subcheck");
        const auto *first = w.bridge.findings()->at(0);
        QCOMPARE(QString::fromStdString(first->label), "E01");
        const QString e01 = QString::fromStdString(first->file);
        QTest::keyClick(w.window, Qt::Key_O);
        QTRY_COMPARE(fake.last(), "get path");
        QCOMPARE(answeredUpToTheLoad(fake, w.player, e01), QString());
        QCOMPARE(video->title(), "subcheck");
        w.player.restarted();
        mpv->heard(QStringLiteral("vo-configured"), true);
        QCOMPARE(video->title(), "E01 · subcheck");
        QCOMPARE(w.window->title(), w.bridge.title());
        QTRY_COMPARE(reports, 1);

        // The row's members, the second of which is the finding in E02.
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.rows(), 4);
        QTest::keyClick(w.window, Qt::Key_J);
        QTest::keyClick(w.window, Qt::Key_J);
        QTRY_COMPARE(w.bridge.selected(), 2);
        const auto *other = w.bridge.findings()->at(2);
        QCOMPARE(QString::fromStdString(other->label), "E02");
        QTest::keyClick(w.window, Qt::Key_O);
        QTRY_COMPARE(fake.last(), "get path");
        QCOMPARE(answeredUpToTheLoad(fake, w.player, QString::fromStdString(other->file), e01),
                 QString());
        QCOMPARE(video->title(), "E01 · subcheck");
        // Reported opened once its settle time is up, mpv having said nothing; still to show.
        QTRY_COMPARE(reports, 2);
        QVERIFY(w.player.opening());
        QCOMPARE(w.bridge.videoLabel(), "E01");
        QCOMPARE(video->title(), "E01 · subcheck");
        w.player.restarted();
        QCOMPARE(video->title(), "E02 · subcheck");
        QCOMPARE(w.window->title(), w.bridge.title());

        QTest::keyClick(w.window, Qt::Key_O, Qt::ShiftModifier);
        QTRY_COMPARE(w.bridge.videoLabel(), QString());
        QCOMPARE(video->title(), "subcheck");
        QCOMPARE(w.window->title(), w.bridge.title());
        QTRY_COMPARE(fake.last(), "get path");
        fake.answer(w.player, QString::fromStdString(other->file));
        QCOMPARE(fake.last(), "stop");
        fake.answer(w.player);
        QTRY_COMPARE(reports, 3);

        // A Close made while an Open still settles leaves the video nameless, though that Open,
        // which the player runs ahead of the Close, then lands and plays its file until the
        // Close's stop; the next Open names its file again once it shows.
        QTest::keyClick(w.window, Qt::Key_O);
        QTRY_COMPARE(fake.last(), "get path");
        QCOMPARE(answeredUpToTheLoad(fake, w.player, QString::fromStdString(other->file)),
                 QString());
        w.player.restarted();
        QCOMPARE(w.bridge.videoLabel(), "E02");
        QTRY_COMPARE(reports, 4);
        QTest::keyClick(w.window, Qt::Key_K);
        QTRY_COMPARE(w.bridge.selected(), 1);
        QCOMPARE(QString::fromStdString(w.bridge.findings()->at(1)->file), e01);
        QTest::keyClick(w.window, Qt::Key_O);
        QTRY_COMPARE(fake.last(), "get path");
        QCOMPARE(answeredUpToTheLoad(fake, w.player, e01, QString::fromStdString(other->file)),
                 QString());
        QTest::keyClick(w.window, Qt::Key_O, Qt::ShiftModifier);
        QTRY_COMPARE(w.bridge.videoLabel(), QString());
        QVERIFY(w.player.opening());
        w.player.restarted();
        QTRY_COMPARE(reports, 5);
        QCOMPARE(w.bridge.videoLabel(), QString());
        QTRY_COMPARE(fake.last(), "get path");
        fake.answer(w.player, e01);
        QCOMPARE(fake.last(), "stop");
        fake.answer(w.player);
        QTRY_COMPARE(reports, 6);
        QCOMPARE(w.bridge.videoLabel(), QString());
        QCOMPARE(video->title(), "subcheck");
        QTest::keyClick(w.window, Qt::Key_O);
        QTRY_COMPARE(fake.last(), "get path");
        QCOMPARE(answeredUpToTheLoad(fake, w.player, e01), QString());
        QCOMPARE(w.bridge.videoLabel(), QString());
        w.player.restarted();
        QCOMPARE(w.bridge.videoLabel(), "E01");
        QTRY_COMPARE(reports, 7);
    }

    // While the video is out, its place in the details panel goes, and the row of decisions is the
    // panel's first, holding the decisions alone at the right edge they keep, inside its paddings,
    // and as tall as it counts itself at the panel's width: the row's control bar hides and the
    // pane's, in the pop-out, shows. Put back, the row is under the place again, its bar the one
    // that shows.
    void whileTheVideoIsOutTheDecisionsSitAtTheTopOfTheDetails() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *details = w.item("details");
        QQuickItem *slot = w.item("videoSlot");
        QQuickItem *decisions = w.item("decisions");
        QQuickItem *rowBar = w.item("rowBar");
        QQuickItem *paneBar = w.videoItem("controlBar");
        QObject *popOut = w.find("popOutVideo");
        QVERIFY(details && slot && decisions && rowBar && paneBar && popOut);
        QQuickItem *row = Shown::item(decisions, "decisionRow");
        QVERIFY(row);
        const auto top = [details, decisions] {
            return decisions->mapToItem(details, QPointF(0, 0)).y();
        };
        const auto slotFoot = [details, slot] {
            return slot->mapToItem(details, QPointF(0, slot->height())).y();
        };
        const auto edge = [details, row] {
            return row->mapToItem(details, QPointF(row->width(), 0)).x();
        };
        QVERIFY(slotFoot() > 0);
        QTRY_VERIFY(qAbs(top() - slotFoot()) < 0.5);
        QVERIFY(rowBar->isVisible() && !paneBar->isVisible());
        const qreal edgeIn = edge();
        QVERIFY(QMetaObject::invokeMethod(popOut, "trigger"));
        QTRY_VERIFY(!slot->isVisible());
        QTRY_COMPARE(top(), 0.0);
        QTRY_VERIFY(!rowBar->isVisible());
        QVERIFY(paneBar->isVisible());
        // On two lines in List's panel, where the decisions would stand under the hidden bar's
        // place were its lines still counted.
        const qreal oneLineWidth = decisions->property("oneLineWidth").toReal();
        QVERIFY2(details->width() < oneLineWidth,
                 qPrintable(QStringLiteral("the panel is %1 wide, the row's one line %2")
                                .arg(details->width())
                                .arg(oneLineWidth)));
        QTRY_VERIFY2(rowNotLaidOut(w).isEmpty(), qPrintable(rowNotLaidOut(w)));
        // The row's height at a width, which the window's least height counts at the panel's
        // least.
        const auto counted = [decisions, details] {
            qreal height = 0;
            QMetaObject::invokeMethod(decisions, "heightAt", Q_RETURN_ARG(qreal, height),
                                      Q_ARG(qreal, details->width()));
            return height;
        };
        QTRY_VERIFY2(
            qAbs(counted() - decisions->height()) <= 0.5,
            qPrintable(
                QStringLiteral("counted %1, laid out %2").arg(counted()).arg(decisions->height())));
        QTRY_VERIFY2(
            qAbs(edge() - edgeIn) < 0.5,
            qPrintable(
                QStringLiteral("the decisions end at %1 out, %2 in").arg(edge()).arg(edgeIn)));
        QVERIFY(QMetaObject::invokeMethod(popOut, "trigger"));
        QTRY_VERIFY(slot->isVisible());
        QTRY_VERIFY(slotFoot() > 0 && qAbs(top() - slotFoot()) < 0.5);
        QVERIFY(rowBar->isVisible() && !paneBar->isVisible());
        QTRY_VERIFY2(qAbs(edge() - edgeIn) < 0.5,
                     qPrintable(QStringLiteral("the decisions end at %1 back in, %2 at first")
                                    .arg(edge())
                                    .arg(edgeIn)));
        QTRY_VERIFY(w.videoNotLaidOut().isEmpty());
    }

    // The row's control bar and the pop-out's ask the same room, the row's inside the row's
    // paddings and the pop-out's inside its own, and the details panel counts the row's whether it
    // shows or not: Pop Out and Pop In leave the window's least width as it was, at each size of
    // text, and a size set while the video is out is measured in the hidden bar then, so that a
    // Pop In measures nothing afresh and never widens the window.
    void bothBarsKeepOneLeastWidthInAndOut_data() {
        QTest::addColumn<qreal>("points");
        QTest::addColumn<bool>("whileOut");
        QTest::newRow("the platform's size") << qreal(0) << false;
        QTest::newRow("18 pt") << qreal(18) << false;
        QTest::newRow("24 pt") << qreal(24) << false;
        QTest::newRow("24 pt set while out") << qreal(24) << true;
    }
    void bothBarsKeepOneLeastWidthInAndOut() {
        QFETCH(qreal, points);
        QFETCH(bool, whileOut);
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        if (points > 0 && !whileOut) {
            w.settings.setWindowTextSize(points);
        }
        QQuickItem *details = w.item("details");
        QQuickItem *decisions = w.item("decisions");
        QQuickItem *rowBar = w.item("rowBar");
        QQuickItem *paneBar = w.videoItem("controlBar");
        QObject *popOut = w.find("popOutVideo");
        QVERIFY(details && decisions && rowBar && paneBar && popOut);
        const qreal paddings = decisions->property("leftPadding").toReal() +
                               decisions->property("rightPadding").toReal();
        const auto least = [](QQuickItem *of) { return of->property("leastWidth").toReal(); };
        QQuickItem *rowPop = Shown::item(rowBar, "popButton");
        QQuickItem *panePop = Shown::item(paneBar, "popButton");
        QVERIFY2(rowPop, "no popButton in rowBar");
        QVERIFY2(panePop, "no popButton in the pop-out's controlBar");
        // Whether a bar's buttons, by its Pop Out `pop`, have taken the window's size of text,
        // which they take at once; its groups are as wide as they are at it only once laid out.
        const auto atTheSize = [&w](QQuickItem *pop) {
            const QFont font = pop->property("font").value<QFont>();
            return font.pointSizeF() == w.settings.windowTextSize();
        };
        QTRY_VERIFY(atTheSize(rowPop) && atTheSize(panePop));
        layOut(details);
        layOut(paneBar);
        // The two bars ask the same room.
        QTRY_COMPARE(least(rowBar) + paddings, least(paneBar));
        // The bar made the widest term of the panel's least, whatever the fonts, so that what
        // follows passes only if the bar is counted: its left padding written wide, then put back
        // to the 0 the row gives it, as a reset would give it the style's padding.
        const qreal written = least(details);
        const auto unwritten = qScopeGuard([rowBar] { rowBar->setProperty("leftPadding", 0); });
        rowBar->setProperty("leftPadding", written);
        QTRY_COMPARE(least(details), least(rowBar) + paddings);
        toTheLeastWidth(w);
        if (QTest::currentTestFailed()) {
            return;
        }
        int leastWindow = w.window->minimumWidth();

        QVERIFY(QMetaObject::invokeMethod(popOut, "trigger"));
        QTRY_VERIFY(!rowBar->isVisible());
        // Laid out first, so that a width the Pop Out changed has reached the window's least.
        layOut(details);
        QCOMPARE(w.window->minimumWidth(), leastWindow);
        // The hidden bar still counted.
        QCOMPARE(least(details), least(rowBar) + paddings);
        // Hidden, its Pop Out keeps its words: the pop-out's, Pop In, would give the bar other
        // widths than the ones it shows with.
        QCOMPARE(Shown::text(rowBar, "popButton"), "Pop Out");
        if (whileOut) {
            w.settings.setWindowTextSize(points);
            QTRY_VERIFY(atTheSize(panePop));
            layOut(paneBar);
            // The hidden bar measured at the new size, as the shown one is, and left to: nothing
            // here lays it out.
            QTRY_COMPARE(least(rowBar) - written + paddings, least(paneBar));
            QTRY_VERIFY(w.window->minimumWidth() > leastWindow);
            leastWindow = w.window->minimumWidth();
        }

        QVERIFY(QMetaObject::invokeMethod(popOut, "trigger"));
        QTRY_VERIFY(rowBar->isVisible());
        QTRY_VERIFY2(w.videoNotLaidOut().isEmpty(), qPrintable(w.videoNotLaidOut()));
        layOut(details);
        // Nothing measured afresh once it shows.
        QCOMPARE(w.window->minimumWidth(), leastWindow);
    }

    // A key typed in the pop-out reaches review once, as from the main window; Settings, opened
    // from the pop-out, holds them back there too, until it closes.
    void keysFromThePopOutReachReviewOnceAndSettingsHoldsThemBack() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickWindow *settings = w.settingsWindow();
        QVERIFY(settings);
        QVERIFY(QMetaObject::invokeMethod(w.find("popOutVideo"), "trigger"));
        QQuickWindow *video = w.videoWindow();
        QVERIFY(video);
        QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(video));
        qsizetype from = w.bridge.sent.size();
        QTest::keyClick(video, Qt::Key_J);
        QCOMPARE(w.since(from), QStringList{"Move 1"});
        QTest::keyClick(video, Qt::Key_Comma, Qt::ControlModifier);
        QTRY_VERIFY(settings->isVisible());
        from = w.bridge.sent.size();
        QTest::keyClick(video, Qt::Key_J);
        QTest::keyClick(video, Qt::Key_Space);
        QCOMPARE(w.since(from), QStringList());
        QTest::keyClick(settings, Qt::Key_Escape);
        QTRY_VERIFY(!settings->isVisible());
        video->requestActivate();
        QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(video));
        from = w.bridge.sent.size();
        QTest::keyClick(video, Qt::Key_J);
        QCOMPARE(w.since(from), QStringList{"Move 1"});
    }

    // Out, while an edit is open, a press in the pop-out gives the main window back the keys, so
    // that the next letter goes on into the edit's field, and none of the main window's keys runs:
    // on the video, and on the control bar, whose button still does what it does. With no edit
    // open, the pop-out keeps the keys, which reach review.
    void aPressInThePopOutWhileAnEditIsOpenGivesTheFieldItsKeys() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QVERIFY(QMetaObject::invokeMethod(w.find("popOutVideo"), "trigger"));
        QQuickWindow *video = w.videoWindow();
        QVERIFY(video);
        w.window->requestActivate();
        QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));
        const qsizetype from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_E);
        QQuickItem *field = inEdit(w, "editField");
        QVERIFY(field);
        QTRY_VERIFY(field->hasActiveFocus());

        // The press as a window manager answers it, giving the pop-out the keys, which offscreen
        // does not.
        const qsizetype clicked = w.bridge.sent.size();
        video->requestActivate();
        w.click(w.videoItem("video"));
        QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));
        QTRY_VERIFY(field->hasActiveFocus());
        QTest::keyClick(QGuiApplication::focusWindow(), 'q');
        QCOMPARE(w.since(clicked), QStringList());
        QVERIFY(field->property("text").toString().endsWith('q'));
        const qsizetype played = w.bridge.sent.size();
        w.click(w.videoItem("playButton"));
        QCOMPARE(w.since(played), QStringList{"PlayPause Play"});
        QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));
        QVERIFY(field->hasActiveFocus());
        // Ended unsaved, so that the run is left as found.
        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(!w.bridge.editing());
        QCOMPARE(w.since(from), (QStringList{"Edit", "PlayPause Play", "CancelEdit"}));

        video->requestActivate();
        QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(video));
        w.click(w.videoItem("video"));
        // Long enough for an activation asked for to have landed.
        static_cast<void>(Shown::runUntil([] { return false; }, 100));
        QCOMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(video));
        const qsizetype moved = w.bridge.sent.size();
        QTest::keyClick(video, Qt::Key_J);
        QCOMPARE(w.since(moved), QStringList{"Move 1"});
    }

    // E typed in the pop-out opens the edit and gives the main window back the keys, so that the
    // letters typed next go on into the edit's field and none of the main window's keys runs: the
    // pop-out's keys are the main window's shortcuts, J's move and Q's quit among them, which would
    // end the edit, dropping the wording, or quit.
    void eTypedInThePopOutGivesTheEditsFieldTheKeys() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QVERIFY(QMetaObject::invokeMethod(w.find("popOutVideo"), "trigger"));
        QQuickWindow *video = w.videoWindow();
        QQuickItem *field = inEdit(w, "editField");
        QVERIFY(video && field);
        QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(video));
        const qsizetype from = w.bridge.sent.size();
        QTest::keyClick(video, Qt::Key_E);
        QTRY_VERIFY(w.bridge.editing());
        QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));
        QTRY_VERIFY(field->hasActiveFocus());
        const QString wording = field->property("text").toString();
        QTest::keyClick(QGuiApplication::focusWindow(), 'j');
        QTest::keyClick(QGuiApplication::focusWindow(), 'q');
        QTRY_VERIFY(w.since(from) == QStringList{"Edit"});
        QVERIFY(w.bridge.editing());
        QCOMPARE(field->property("text").toString(), wording + "jq");
        // Ended unsaved, so that the run is left as found.
        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(!w.bridge.editing());
        QCOMPARE(w.since(from), (QStringList{"Edit", "CancelEdit"}));
    }

    // Pop Out while an edit is open, by View ▸ Pop Out Video or by the bar's Pop Out, leaves the
    // main window the keys, even once the window manager has given them to the pop-out, so that
    // the letters typed next go on into the edit's field and none of the main window's keys runs:
    // kept by the pop-out, they would be the main window's shortcuts, J's move and Q's quit among
    // them, which would end the edit, dropping the wording, or quit.
    void popOutWhileAnEditIsOpenLeavesTheFieldItsKeys() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QObject *popOut = w.find("popOutVideo");
        QQuickWindow *video = w.videoWindow();
        QQuickItem *field = inEdit(w, "editField");
        QVERIFY(popOut && video && field);
        const qsizetype from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_E);
        QTRY_VERIFY(w.bridge.editing());
        QTRY_VERIFY(field->hasActiveFocus());
        QString wording = field->property("text").toString();
        for (const bool byTheBar : {false, true}) {
            if (byTheBar) {
                w.click(Shown::item(w.item("rowBar"), "popButton"));
            } else {
                QVERIFY(QMetaObject::invokeMethod(popOut, "trigger"));
            }
            QTRY_VERIFY(w.window->property("videoOut").toBool());
            // Long enough for an activation asked for to have landed.
            static_cast<void>(Shown::runUntil([] { return false; }, 100));
            QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));
            QVERIFY(field->hasActiveFocus());
            // Then the pop-out given the keys, as a window manager gives them to a window it has
            // mapped, after anything the main window asked: they come back once, as neither
            // window asks for them in turn.
            QSignalSpy keys(qGuiApp, &QGuiApplication::focusWindowChanged);
            video->requestActivate();
            QTRY_VERIFY(!keys.isEmpty());
            QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));
            static_cast<void>(Shown::runUntil([] { return false; }, 200));
            QCOMPARE(keys.size(), 2);
            QVERIFY(field->hasActiveFocus());
            QTest::keyClick(QGuiApplication::focusWindow(), 'j');
            QTest::keyClick(QGuiApplication::focusWindow(), 'q');
            wording += "jq";
            QTRY_VERIFY(w.since(from) == QStringList{"Edit"});
            QVERIFY(w.bridge.editing());
            QCOMPARE(field->property("text").toString(), wording);
            QVERIFY(QMetaObject::invokeMethod(popOut, "trigger"));
            QTRY_VERIFY(!w.window->property("videoOut").toBool());
            QTRY_VERIFY(w.videoNotLaidOut().isEmpty());
            QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));
            QVERIFY(field->hasActiveFocus());
        }
        // Ended unsaved, so that the run is left as found.
        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(!w.bridge.editing());
        QCOMPARE(w.since(from), (QStringList{"Edit", "CancelEdit"}));
    }

    // Ctrl+F typed in the pop-out gives the Find box the keys, and the main window with them, so
    // that the letters typed next go into the box and none of the main window's keys runs.
    void ctrlFTypedInThePopOutGivesTheFindBoxTheKeys() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QVERIFY(QMetaObject::invokeMethod(w.find("popOutVideo"), "trigger"));
        QQuickWindow *video = w.videoWindow();
        QQuickItem *field = w.item("findField");
        QVERIFY(video && field);
        QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(video));
        const qsizetype from = w.bridge.sent.size();
        QTest::keyClick(video, Qt::Key_F, Qt::ControlModifier);
        QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));
        QTRY_VERIFY(field->hasActiveFocus());
        QTest::keyClick(QGuiApplication::focusWindow(), 'j');
        QTest::keyClick(QGuiApplication::focusWindow(), 'q');
        QCOMPARE(w.since(from), QStringList());
        QCOMPARE(field->property("text").toString(), "jq");
        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(!field->hasActiveFocus());
        QCOMPARE(w.since(from), QStringList());
    }

    // Show in Video while the video is out: the busy animation shows in the pop-out once the wait
    // has lasted its moment, in place of the quiet line, and the title follows the file once it
    // shows, which it does here once a fake mpv in the pane's place, which the test answers as mpv
    // would and makes first, as the window's end stops it, has played the file.
    void showInVideoWhilePoppedOutLoadsThere() {
        FakeMpv fake;
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QVERIFY(QMetaObject::invokeMethod(w.find("popOutVideo"), "trigger"));
        QQuickWindow *video = w.videoWindow();
        auto *mpv = qobject_cast<MpvItem *>(w.videoItem("video"));
        QQuickItem *loading = w.videoItem("videoLoading");
        QQuickItem *line = w.videoItem("quietLine");
        QVERIFY(video && mpv && loading && line);
        QCOMPARE(loading->window(), video);
        QCOMPARE(line->window(), video);
        QVERIFY(line->isVisible());
        QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(video));
        QElapsedTimer pressed;
        pressed.start();
        QTest::keyClick(video, Qt::Key_O);
        QVERIFY(!loading->property("running").toBool());
        QTRY_VERIFY(loading->property("running").toBool());
        // A coarse timer can end a little early.
        QVERIFY2(pressed.elapsed() >= 475, qPrintable(QString::number(pressed.elapsed())));
        QVERIFY(!line->isVisible());
        QCOMPARE(video->title(), "subcheck");
        w.player.attach(&fake);
        w.player.ready();
        QCOMPARE(answeredUpToTheLoad(fake, w.player,
                                     QString::fromStdString(w.bridge.findings()->at(0)->file)),
                 QString());
        mpv->heard(QStringLiteral("vo-configured"), true);
        QCOMPARE(video->title(), "subcheck");
        w.player.restarted();
        QCOMPARE(video->title(), "E01 · subcheck");
        QTest::keyClick(video, Qt::Key_O, Qt::ShiftModifier);
        QTRY_COMPARE(fake.last(), "get path");
        fake.answer(w.player, QString::fromStdString(w.bridge.findings()->at(0)->file));
        QCOMPARE(fake.last(), "stop");
        fake.answer(w.player);
        QTRY_COMPARE(w.bridge.statusLine(), "Video closed");
        QCOMPARE(video->title(), "subcheck");
    }

    // Quitting from the pop-out ends review as from the main window, and the pop-out's size, said
    // just before, before it could settle, is kept for the next start.
    void quittingWhilePoppedOutEndsAndKeepsItsSize() {
        QTemporaryDir kept;
        QVERIFY(kept.isValid());
        {
            Shown w({media()}, kept.path());
            QSignalSpy finished(&w.bridge, &SessionBridge::finished);
            QVERIFY(w.start());
            QTRY_COMPARE(w.rows(), 2);
            QVERIFY(QMetaObject::invokeMethod(w.find("popOutVideo"), "trigger"));
            QQuickWindow *video = w.videoWindow();
            QVERIFY(video);
            QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(video));
            QVERIFY(resizeAndMove(video, QRect(video->position(), QSize(700, 400))));
            const qsizetype from = w.bridge.sent.size();
            QTest::keyClick(video, Qt::Key_Q);
            QCOMPARE(w.since(from), (QStringList{"Interrupt"}));
            QTRY_COMPARE(finished.count(), 1);
            QCOMPARE(finished.at(0).at(0).toInt(), 0);
        }
        const QSettings settings(kept.filePath("subcheck-qt.conf"), QSettings::IniFormat);
        QCOMPARE(settings.value("video/size").toSize(), QSize(700, 400));
    }

    // A size of text or a palette changed while the video is out reaches the pop-out at once: its
    // bar's buttons take the size and wrap inside the pop-out, whose size stays, whose least width
    // keeps each of the bar's groups whole and whose least height is counted at that width; and its
    // bar draws in the new palette. Put back, the window has no least size of its own, as the
    // container sizes it.
    void aTextSizeChangedWhileOutReachesThePopOut() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QObject *popOut = w.find("popOutVideo");
        QVERIFY(popOut);
        QVERIFY(QMetaObject::invokeMethod(popOut, "trigger"));
        QQuickWindow *video = w.videoWindow();
        QQuickItem *bar = w.videoItem("controlBar");
        QVERIFY(video && bar);
        QCOMPARE(video->size(), QSize(960, 540));
        const auto least = [bar] { return qCeil(bar->property("leastWidth").toReal()); };
        const int smaller = least();
        w.settings.setWindowTextSize(24);
        const std::vector<const char *> buttons = {"playButton",          "back5Button",
                                                   "previousFrameButton", "nextFrameButton",
                                                   "forward5Button",      "popButton"};
        for (const char *name : buttons) {
            QQuickItem *button = w.videoItem(name);
            QVERIFY2(button, name);
            QTRY_COMPARE(button->property("font").value<QFont>().pointSizeF(), 24.0);
        }
        // The bar's groups laid out at the new size, which they are only at a frame after it.
        QTRY_VERIFY(least() > smaller);
        auto *flow = bar->property("contentItem").value<QQuickItem *>();
        QVERIFY(flow);
        // What keeps a group of the bar from lying inside the pop-out, said; nothing once each
        // does.
        const auto off = [&w, video, flow] {
            QStringList said;
            const QList<QQuickItem *> groups = flow->childItems();
            for (QQuickItem *group : groups) {
                const QRectF at = group->mapRectToItem(video->contentItem(), group->boundingRect());
                if (at.left() < -0.5 || at.right() > video->width() + 0.5) {
                    said << QStringLiteral("a group spans %1 to %2 in a pop-out %3 wide")
                                .arg(at.left())
                                .arg(at.right())
                                .arg(video->width());
                }
            }
            if (const QString laidOut = w.videoNotLaidOut(); !laidOut.isEmpty()) {
                said << laidOut;
            }
            return said.join(QStringLiteral("; "));
        };
        QTRY_VERIFY2(off().isEmpty(), qPrintable(off()));
        QCOMPARE(video->size(), QSize(960, 540));
        QTRY_COMPARE(video->minimumWidth(), least());
        // The least height is the same at every width on the way in to the least, where the bar
        // wraps onto more lines than it takes wider, so that a drag that narrows the pop-out does
        // not make it taller under the pointer; and at the least width it is the video at 16:9 and
        // the bar as it is laid out there.
        const int leastHeight = video->minimumHeight();
        const QSize wide = video->size();
        for (int width = video->width(); width > least();) {
            width = std::max(least(), width - 80);
            QVERIFY(resizeAndMove(video, QRect(video->position(), QSize(width, wide.height()))));
            QTRY_VERIFY2(off().isEmpty(), qPrintable(off()));
            QVERIFY2(video->minimumHeight() == leastHeight,
                     qPrintable(QStringLiteral("the least height is %1 at %2 wide, %3 at %4")
                                    .arg(video->minimumHeight())
                                    .arg(width)
                                    .arg(leastHeight)
                                    .arg(wide.width())));
        }
        const qreal room = least() * 9.0 / 16 + bar->height();
        QVERIFY2(leastHeight >= room - 0.5 && leastHeight < room + 1,
                 qPrintable(QStringLiteral("the least height is %1, the video and the bar %2 at "
                                           "the least width")
                                .arg(leastHeight)
                                .arg(room)));

        auto *background = bar->property("background").value<QQuickItem *>();
        QVERIFY(background);
        const QColor before = background->property("color").value<QColor>();
        {
            const auto putBack = qScopeGuard([] { QGuiApplication::setPalette(QPalette()); });
            QPalette dark;
            dark.setColor(QPalette::Window, QColor("#202020"));
            QGuiApplication::setPalette(dark);
            QTRY_COMPARE(background->property("color").value<QColor>(), QColor("#202020"));
        }
        QTRY_COMPARE(background->property("color").value<QColor>(), before);

        QVERIFY(QMetaObject::invokeMethod(popOut, "trigger"));
        QCOMPARE(video->minimumWidth(), 0);
        QCOMPARE(video->minimumHeight(), 0);
        QTRY_VERIFY(w.videoNotLaidOut().isEmpty());
    }

    // Where the video has no window of its own, its pane draws in the main window's scene, at its
    // place in the details panel, the video filling it with the quiet line on it and the pane's
    // own control bar hidden; the bar that shows is the row's, under the place, and Pop Out is
    // greyed, on the bar too: Ctrl+W quits, as it always does there.
    void withoutAWindowOfItsOwnTheVideoDrawsInTheWindowAndCannotPopOut() {
        Shown w({media()}, {}, {{QStringLiteral("videoWindowed"), false}});
        QSignalSpy finished(&w.bridge, &SessionBridge::finished);
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *pane = w.videoItem("videoPane");
        QObject *container = w.find("videoContainer");
        QObject *popOut = w.find("popOutVideo");
        QVERIFY(pane && container && popOut && w.videoWindow());
        QCOMPARE(pane->window(), w.window);
        QQuickItem *slot = w.item("videoSlot");
        QCOMPARE(pane->parentItem(), slot);
        QQuickItem *video = w.item("video");
        QVERIFY(video);
        QCOMPARE(container->property("window").value<QWindow *>(), nullptr);
        QVERIFY(!w.videoWindow()->isVisible());
        QVERIFY(!popOut->property("enabled").toBool());
        QQuickItem *paneBar = Shown::item(pane, "controlBar");
        QQuickItem *bar = w.item("rowBar");
        QQuickItem *line = w.item("quietLine");
        QVERIFY(paneBar && bar && line);
        QVERIFY(!paneBar->isVisible());
        QVERIFY(bar->isVisible());
        QCOMPARE(bar->window(), w.window);
        QVERIFY(w.item("decisions")->isAncestorOf(bar));
        QTRY_COMPARE(video->mapRectToItem(pane, video->boundingRect()), pane->boundingRect());
        QTRY_VERIFY2(
            qAbs(slot->height() - slot->width() * 9 / 16) <= 1,
            qPrintable(
                QStringLiteral("the place is %1x%2").arg(slot->width()).arg(slot->height())));
        QVERIFY(!Shown::item(bar, "popButton")->property("enabled").toBool());
        // The row's button, by its bar: the main window's scene holds the pane's too here.
        qsizetype from = w.bridge.sent.size();
        w.click(Shown::item(bar, "playButton"));
        QCOMPARE(w.since(from), QStringList{"PlayPause Play"});
        from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_W, Qt::ControlModifier);
        QCOMPARE(w.since(from), (QStringList{"Interrupt"}));
        QTRY_COMPARE(finished.count(), 1);
    }

    // The control bar's clock says where mpv last said the video is, to the millisecond, as the
    // details panel says a time; while mpv has no place to say, as with no file open, dashes shaped
    // like a time, dimmed, which a screen reader hears as no video. The same time said again
    // changes nothing. The row's bar says what the pane's does.
    void theClockSaysWhereMpvIsOrShowsDashes() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        auto *video = qobject_cast<MpvItem *>(w.videoItem("video"));
        QQuickItem *label = w.videoItem("clockLabel");
        QVERIFY(video && label && w.item("rowBar"));
        QQuickItem *rowClock = Shown::item(w.item("rowBar"), "clockLabel");
        QVERIFY(rowClock);
        // A clock's text, its opacity and the name a screen reader hears.
        const auto says = [](QQuickItem *clock) {
            QAccessibleInterface *named = QAccessible::queryAccessibleInterface(clock);
            return QStringList{clock->property("text").toString(),
                               QString::number(clock->opacity()),
                               named ? named->text(QAccessible::Name) : "(no interface)"};
        };
        const QStringList dashes = {clockDashes, "0.7", "No video"};
        const auto time = [](const QString &said) { return QStringList{said, "1", said}; };
        QCOMPARE(video->clock(), QString());
        QCOMPARE(says(label), dashes);
        QCOMPARE(says(rowClock), dashes);
        QSignalSpy changed(video, &MpvItem::clockChanged);
        video->heard(QStringLiteral("time-pos"), 754.45);
        QCOMPARE(video->clock(), "0:12:34.450");
        QCOMPARE(says(label), time("0:12:34.450"));
        QCOMPARE(says(rowClock), time("0:12:34.450"));
        QCOMPARE(changed.count(), 1);
        video->heard(QStringLiteral("time-pos"), 754.45);
        QCOMPARE(says(rowClock), time("0:12:34.450"));
        QCOMPARE(changed.count(), 1);
        video->heard(QStringLiteral("time-pos"), 0.0);
        QCOMPARE(video->clock(), "0:00:00.000");
        QCOMPARE(says(label), time("0:00:00.000"));
        QCOMPARE(says(rowClock), time("0:00:00.000"));
        QCOMPARE(changed.count(), 2);
        video->heard(QStringLiteral("time-pos"), QVariant());
        QCOMPARE(video->clock(), QString());
        QCOMPARE(says(label), dashes);
        QCOMPARE(says(rowClock), dashes);
        QCOMPARE(changed.count(), 3);
    }

    void theClockHoldsItsTimeThroughAReplacement_data() {
        QTest::addColumn<QString>("outcome");
        QTest::newRow("restarts") << QStringLiteral("restarts");
        QTest::newRow("fails") << QStringLiteral("fails");
        QTest::newRow("closes") << QStringLiteral("closes");
        QTest::newRow("closes then opens") << QStringLiteral("closes then opens");
    }
    void theClockHoldsItsTimeThroughAReplacement() {
        using subcheck_ffi::How;
        using subcheck_ffi::Moment;
        using subcheck_ffi::PlayerCommand;

        QFETCH(QString, outcome);
        FakeMpv fake;
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        auto *mpv = qobject_cast<MpvItem *>(w.videoItem("video"));
        QQuickItem *paneClock = w.videoItem("clockLabel");
        QQuickItem *rowClock = Shown::item(w.item("rowBar"), "clockLabel");
        QVERIFY(mpv && paneClock && rowClock);
        const auto clocksSay = [paneClock, rowClock] {
            return QStringList{paneClock->property("text").toString(),
                               rowClock->property("text").toString()};
        };
        w.player.attach(&fake);
        w.player.ready();
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.rows(), 4);
        const QString first = QString::fromStdString(w.bridge.findings()->at(0)->file);
        const QString next = QString::fromStdString(w.bridge.findings()->at(2)->file);
        QVERIFY(first != next);
        w.bridge.play();
        QTRY_COMPARE(fake.last(), "get path");
        QCOMPARE(answeredUpToTheLoad(fake, w.player, first), QString());
        w.player.restarted();
        mpv->heard(QStringLiteral("vo-configured"), true);
        mpv->heard(QStringLiteral("time-pos"), 3.520);
        const QStringList before = {"0:00:03.520", "0:00:03.520"};
        QCOMPARE(clocksSay(), before);

        w.bridge.select(2);
        QTRY_COMPARE(fake.last(), "get path");
        QCOMPARE(answeredUpToTheLoad(fake, w.player, next, first), QString());
        w.player.ended(PlayerPort::End::Stopped);
        QSignalSpy changed(mpv, &MpvItem::clockChanged);
        mpv->heard(QStringLiteral("time-pos"), {});
        QCOMPARE(clocksSay(), before);
        QCOMPARE(rowClock->opacity(), 1.0);
        QCOMPARE(paneClock->opacity(), 1.0);
        QCOMPARE(changed.count(), 0);

        if (outcome == "restarts") {
            w.player.restarted();
            QCOMPARE(clocksSay(), before);
            QVERIFY(!w.player.opening());
            mpv->heard(QStringLiteral("time-pos"), 5.0);
            QCOMPARE(clocksSay(), (QStringList{"0:00:05.000", "0:00:05.000"}));
        } else {
            if (outcome.startsWith("closes")) {
                w.player.run(PlayerCommand(PlayerCommand::kClose{}));
                if (outcome == "closes then opens") {
                    w.player.run(PlayerCommand(PlayerCommand::kOpen{
                        Moment{first.toStdString(), 0, std::nullopt}, How::kLoad, {}, false}));
                }
                w.player.restarted();
                QCOMPARE(clocksSay(), before);
                QCOMPARE(fake.last(), "get path");
                fake.answer(w.player, next);
                QCOMPARE(fake.last(), "stop");
                fake.answer(w.player);
            } else {
                w.player.ended(PlayerPort::End::Failed);
            }
            const bool openingAgain = outcome == "closes then opens";
            QTRY_COMPARE(w.bridge.videoWaits(), openingAgain);
            QCOMPARE(clocksSay(), (QStringList{clockDashes, clockDashes}));
            QAccessibleInterface *named = QAccessible::queryAccessibleInterface(rowClock);
            QVERIFY(named);
            QCOMPARE(named->text(QAccessible::Name), openingAgain ? "Opening video" : "No video");
        }
        QCOMPARE(changed.count(), 1);
    }

    // While Show in Video waits, the dashes are heard as the video opening, in the row's bar and
    // in the pane's, and as no video once nothing waits; a time is heard as itself, waiting or
    // not. Review is held, and its changes stood in for.
    void theDashesAreHeardAsTheVideoOpeningWhileItWaits() {
        // Review's last change. Declared before the window, whose bridge's handler below writes it,
        // so that it outlives the handler.
        std::optional<subcheck_ffi::Event::kChanged> last;
        Shown w({media()});
        QObject::connect(&w.bridge, &SessionBridge::eventArrived, &w.bridge,
                         [&last](const subcheck_ffi::Event &e) {
                             const auto *change =
                                 std::get_if<subcheck_ffi::Event::kChanged>(&e.get_variant());
                             if (change) {
                                 last = *change;
                             }
                         });
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        auto *video = qobject_cast<MpvItem *>(w.videoItem("video"));
        QQuickItem *label = w.videoItem("clockLabel");
        QVERIFY(video && label && w.item("rowBar"));
        QQuickItem *rowClock = Shown::item(w.item("rowBar"), "clockLabel");
        QVERIFY(rowClock);
        w.bridge.holding = true;
        QTRY_VERIFY(last);
        // Review's last change, but for whether Show in Video waits on its file's check.
        const auto stamping = [&w, &last](bool waits) {
            subcheck_ffi::Summary summary = last->summary;
            summary.stamping = waits;
            emit w.bridge.eventArrived(subcheck_ffi::Event(subcheck_ffi::Event::kChanged{
                std::nullopt, summary, std::nullopt, std::nullopt, std::nullopt, std::nullopt}));
        };
        // What a screen reader hears of each clock: the pane's, then the row's.
        const auto heard = [label, rowClock] {
            QStringList said;
            for (QQuickItem *clock : {label, rowClock}) {
                QAccessibleInterface *named = QAccessible::queryAccessibleInterface(clock);
                said << (named ? named->text(QAccessible::Name) : "(no interface)");
            }
            return said;
        };
        const QStringList none = {"No video", "No video"};
        const QStringList opening = {"Opening video", "Opening video"};
        QCOMPARE(heard(), none);
        stamping(true);
        QTRY_VERIFY(w.bridge.videoWaits());
        QCOMPARE(heard(), opening);
        QCOMPARE(rowClock->property("text").toString(), clockDashes);
        video->heard(QStringLiteral("time-pos"), 754.45);
        QCOMPARE(heard(), (QStringList{"0:12:34.450", "0:12:34.450"}));
        video->heard(QStringLiteral("time-pos"), QVariant());
        QCOMPARE(heard(), opening);
        stamping(false);
        QTRY_VERIFY(!w.bridge.videoWaits());
        QCOMPARE(heard(), none);
    }

    // The control bar, in the row under the video while the video is in and under the video in its
    // own window while it is out: Play/Pause with the action's mark and word, which a toggle never
    // moves, the seeks and the frame steps, each sending what its item of the Video menu sends and
    // named as that item is; and Pop Out, which sends nothing and takes the video out, where the
    // pop-out's bar shows in the row's place and its Pop In puts the video back. None takes the
    // keys, and the bar waits while Settings is open. The mark grows with the word's text, where
    // the one in the video's corner keeps its size.
    void theControlBarSitsUnderTheVideoAndSendsWhatTheVideoMenuSends_data() {
        QTest::addColumn<bool>("out");
        QTest::newRow("in the row under the video") << false;
        QTest::newRow("out, in the pop-out") << true;
    }
    void theControlBarSitsUnderTheVideoAndSendsWhatTheVideoMenuSends() {
        QFETCH(bool, out);
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickWindow *video = w.videoWindow();
        auto *mpv = qobject_cast<MpvItem *>(w.videoItem("video"));
        QQuickItem *pane = w.videoItem("videoPane");
        QQuickItem *rowBar = w.item("rowBar");
        QQuickItem *paneBar = w.videoItem("controlBar");
        QQuickItem *slot = w.item("videoSlot");
        QQuickItem *decisions = w.item("decisions");
        QObject *container = w.find("videoContainer");
        QObject *popOut = w.find("popOutVideo");
        QVERIFY(video && mpv && pane && rowBar && paneBar && slot && decisions && container &&
                popOut);
        if (out) {
            QVERIFY(QMetaObject::invokeMethod(popOut, "trigger"));
            QTRY_VERIFY(w.window->property("videoOut").toBool());
            QTRY_VERIFY2(w.videoNotLaidOut().isEmpty(), qPrintable(w.videoNotLaidOut()));
        }
        QQuickItem *bar = w.shownBar();
        QCOMPARE(bar, out ? paneBar : rowBar);
        QVERIFY(bar->isVisible());
        QQuickItem *play = Shown::item(bar, "playButton");
        QQuickItem *word = Shown::item(bar, "playWord");
        QQuickItem *pop = Shown::item(bar, "popButton");
        QVERIFY(play && word && pop);
        if (out) {
            // In the video's window, under the video, at the pane's foot.
            QCOMPARE(bar->window(), video);
            const auto videoFoot = [mpv, pane] {
                return mpv->mapToItem(pane, QPointF(0, mpv->height())).y();
            };
            QTRY_VERIFY(qAbs(bar->mapToItem(pane, QPointF()).y() - videoFoot()) <= 0.5);
            QVERIFY(qAbs(bar->mapToItem(pane, QPointF(0, bar->height())).y() - pane->height()) <=
                    0.5);
        } else {
            // In the main window, in the row under the video's place.
            QCOMPARE(bar->window(), w.window);
            QVERIFY(decisions->isAncestorOf(bar));
            QVERIFY(bar->mapToScene(QPointF()).y() >=
                    slot->mapToScene(QPointF(0, slot->height())).y() - 0.5);
        }

        struct Part {
            const char *name;
            QString words;
            QString said;
            QStringList sends;
        };
        const std::vector<Part> parts = {
            {"playButton", "Play", "Play/Pause", {"PlayPause Play"}},
            {"back5Button", "−5 s", "Back 5 s", {"Playback Seek -5"}},
            {"previousFrameButton", "‹ Frame", "Previous Frame", {"Playback PreviousFrame"}},
            {"nextFrameButton", "Frame ›", "Next Frame", {"Playback NextFrame"}},
            {"forward5Button", "+5 s", "Forward 5 s", {"Playback Seek 5"}},
        };
        // Review is held, so that each click reaches the bridge alone: Play/Pause with no video
        // open would open one to play, and the bar would then say how that open will land, where
        // the rest of this test reads the bar as mpv alone leaves it.
        w.bridge.holding = true;
        for (const Part &part : parts) {
            QQuickItem *button = Shown::item(bar, part.name);
            QVERIFY2(button, part.name);
            // Play/Pause's words are its word's, beside the mark.
            QQuickItem *words = button == play ? word : button;
            QCOMPARE(words->property("text").toString(), part.words);
            QAccessibleInterface *named = QAccessible::queryAccessibleInterface(button);
            QVERIFY2(named, part.name);
            QCOMPARE(named->text(QAccessible::Name), part.said);
            QCOMPARE(button->property("focusPolicy").value<Qt::FocusPolicy>(), Qt::NoFocus);
            const qsizetype from = w.bridge.sent.size();
            w.click(button);
            QVERIFY2(w.since(from) == part.sends,
                     qPrintable(QStringLiteral("%1: %2").arg(
                         part.name, w.since(from).join(QStringLiteral(" | ")))));
        }

        // Pop Out and Pop In are named as they read, as the bar's other buttons are named. The
        // row's is always Pop Out, as it shows only while the video is in, and the pop-out's Pop In
        // while it shows.
        const auto said = [](QQuickItem *button) {
            QAccessibleInterface *named = QAccessible::queryAccessibleInterface(button);
            return named ? named->text(QAccessible::Name) : QStringLiteral("(no interface)");
        };
        QQuickItem *rowPop = Shown::item(rowBar, "popButton");
        QQuickItem *panePop = Shown::item(paneBar, "popButton");
        QVERIFY(rowPop && panePop);
        QCOMPARE(pop->property("focusPolicy").value<Qt::FocusPolicy>(), Qt::NoFocus);
        const qsizetype beforePop = w.bridge.sent.size();
        if (out) {
            QCOMPARE(panePop->property("text").toString(), "Pop In");
            QCOMPARE(said(panePop), "Pop In");
            QCOMPARE(panePop->window(), video);
            w.click(panePop);
            QCOMPARE(w.since(beforePop), QStringList());
            QVERIFY(!w.window->property("videoOut").toBool());
            QCOMPARE(container->property("window").value<QWindow *>(), video);
            QVERIFY(rowBar->isVisible());
            QVERIFY(!paneBar->isVisible());
            QCOMPARE(rowPop->property("text").toString(), "Pop Out");
            QCOMPARE(said(rowPop), "Pop Out");
            // Out again, so that the rest runs on the pop-out's bar.
            QVERIFY(QMetaObject::invokeMethod(popOut, "trigger"));
            QTRY_VERIFY(w.window->property("videoOut").toBool());
            QTRY_VERIFY2(w.videoNotLaidOut().isEmpty(), qPrintable(w.videoNotLaidOut()));
            QCOMPARE(panePop->property("text").toString(), "Pop In");
        } else {
            QCOMPARE(rowPop->property("text").toString(), "Pop Out");
            QCOMPARE(said(rowPop), "Pop Out");
            w.click(rowPop);
            QCOMPARE(w.since(beforePop), QStringList());
            QVERIFY(w.window->property("videoOut").toBool());
            QCOMPARE(container->property("window").value<QWindow *>(), nullptr);
            QVERIFY(!rowBar->isVisible());
            QTRY_VERIFY2(w.videoNotLaidOut().isEmpty(), qPrintable(w.videoNotLaidOut()));
            QVERIFY(paneBar->isVisible());
            QCOMPARE(panePop->property("text").toString(), "Pop In");
            QCOMPARE(said(panePop), "Pop In");
            QCOMPARE(panePop->window(), video);
            w.click(panePop);
            QCOMPARE(w.since(beforePop), QStringList());
            QVERIFY(!w.window->property("videoOut").toBool());
            QCOMPARE(container->property("window").value<QWindow *>(), video);
            QVERIFY(rowBar->isVisible());
            QCOMPARE(rowPop->property("text").toString(), "Pop Out");
            QTRY_VERIFY2(w.videoNotLaidOut().isEmpty(), qPrintable(w.videoNotLaidOut()));
        }

        // The word and the mark say what a click does: the triangle and Play while the video is
        // paused, the two bars and Pause while it plays; and Play while nothing shows, which
        // nothing plays.
        QQuickItem *bars = Shown::item(play, "barsMark");
        QQuickItem *triangle = Shown::item(play, "triangleMark");
        QVERIFY(bars && triangle);
        QCOMPARE(word->property("text").toString(), "Play");
        QVERIFY(triangle->isVisible());
        QVERIFY(!bars->isVisible());
        // One width playing and paused, and one need of the row's bar for a line: the word's room
        // is the wider of the two words, and no more.
        layOut(bar);
        // Each word measured as Qt Quick measures it, as the word's room is: a QFontMetricsF made
        // here can resolve the font to another face than the scene's text does.
        QQmlComponent metricsKind(&w.engine);
        metricsKind.setData("import QtQuick\nTextMetrics {}", QUrl());
        std::unique_ptr<QObject> metrics(metricsKind.create());
        QVERIFY2(metrics, qPrintable(metricsKind.errorString()));
        QVERIFY(metrics->setProperty("font", word->property("font")));
        const auto advance = [&metrics](const QString &text) {
            metrics->setProperty("text", text);
            return metrics->property("advanceWidth").toReal();
        };
        const qreal room =
            std::ceil(std::max(advance(QStringLiteral("Play")), advance(QStringLiteral("Pause"))));
        QVERIFY2(qAbs(word->width() - room) <= 0.5,
                 qPrintable(QStringLiteral("the word is %1 wide, the wider word %2")
                                .arg(word->width())
                                .arg(room)));
        const qreal pausedWidth = play->width();
        const qreal pausedNeed = rowBar->property("oneLineWidth").toReal();
        mpv->heard(QStringLiteral("vo-configured"), true);
        mpv->heard(QStringLiteral("pause"), false);
        QCOMPARE(word->property("text").toString(), "Pause");
        QVERIFY(bars->isVisible());
        QVERIFY(!triangle->isVisible());
        layOut(bar);
        QVERIFY2(
            qAbs(play->width() - pausedWidth) <= 0.5,
            qPrintable(
                QStringLiteral("%1 wide playing, %2 paused").arg(play->width()).arg(pausedWidth)));
        QCOMPARE(rowBar->property("oneLineWidth").toReal(), pausedNeed);
        mpv->heard(QStringLiteral("pause"), true);
        QCOMPARE(word->property("text").toString(), "Play");
        QVERIFY(triangle->isVisible());
        QVERIFY(!bars->isVisible());
        mpv->heard(QStringLiteral("vo-configured"), false);
        QCOMPARE(word->property("text").toString(), "Play");

        QQuickWindow *settings = w.settingsWindow();
        QVERIFY(settings);
        QTest::keyClick(w.window, Qt::Key_Comma, Qt::ControlModifier);
        QTRY_VERIFY(settings->isVisible());
        QVERIFY(!bar->isEnabled());
        QTest::keyClick(settings, Qt::Key_Escape);
        QTRY_VERIFY(!settings->isVisible());
        QVERIFY(bar->isEnabled());

        // The mark as tall as the word's letters reach, at the window's size of text and at the
        // largest; the corner's the same at both.
        QQuickItem *glyph = glyphIn(play);
        QQuickItem *corner = glyphIn(w.videoItem("playIndicator"));
        QVERIFY(glyph && corner);
        const auto ascent = [word] {
            return QFontMetricsF(word->property("font").value<QFont>()).ascent();
        };
        const auto tall = [glyph, ascent] {
            return QStringLiteral("%1 tall, ascent %2").arg(glyph->height()).arg(ascent());
        };
        QVERIFY2(qAbs(glyph->height() - ascent()) <= 1, qPrintable(tall()));
        QCOMPARE(corner->height(), 16.0);
        w.settings.setWindowTextSize(24);
        QTRY_COMPARE(word->property("font").value<QFont>().pointSizeF(), 24.0);
        QTRY_VERIFY2(qAbs(glyph->height() - ascent()) <= 1, qPrintable(tall()));
        QCOMPARE(corner->height(), 16.0);
    }

    // While Show in Video waits, Play/Pause's mark and word say what a click does to how the video
    // will land, in the row's bar and in the pop-out's: the two bars and Pause while review holds a
    // Space for it, the triangle and Play once a second click lets the Space go, and the triangle
    // and Play with no open under way, as mpv shows nothing. Named Play/Pause throughout. Review is
    // held, and its changes stood in for.
    void playPauseSaysWhatAClickDoesToAnOpenUnderWay_data() {
        QTest::addColumn<bool>("out");
        QTest::newRow("in the row under the video") << false;
        QTest::newRow("out, in the pop-out") << true;
    }
    void playPauseSaysWhatAClickDoesToAnOpenUnderWay() {
        QFETCH(bool, out);
        // Review's last change. Declared before the window, whose bridge's handler below writes it,
        // so that it outlives the handler.
        std::optional<subcheck_ffi::Event::kChanged> last;
        Shown w({media()});
        QObject::connect(&w.bridge, &SessionBridge::eventArrived, &w.bridge,
                         [&last](const subcheck_ffi::Event &e) {
                             const auto *change =
                                 std::get_if<subcheck_ffi::Event::kChanged>(&e.get_variant());
                             if (change) {
                                 last = *change;
                             }
                         });
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        if (out) {
            QObject *popOut = w.find("popOutVideo");
            QVERIFY(popOut);
            QVERIFY(QMetaObject::invokeMethod(popOut, "trigger"));
            QTRY_VERIFY(w.window->property("videoOut").toBool());
            QTRY_VERIFY2(w.videoNotLaidOut().isEmpty(), qPrintable(w.videoNotLaidOut()));
        }
        QQuickItem *bar = w.shownBar();
        QVERIFY(bar && bar->isVisible());
        QQuickItem *play = Shown::item(bar, "playButton");
        QQuickItem *word = Shown::item(bar, "playWord");
        QVERIFY(play && word);
        QQuickItem *bars = Shown::item(play, "barsMark");
        QQuickItem *triangle = Shown::item(play, "triangleMark");
        QVERIFY(bars && triangle);
        w.bridge.holding = true;
        QTRY_VERIFY(last);
        // Review's last change, but for whether Show in Video waits on its file's check, and
        // whether a Space is held for the video it opens.
        const auto stamping = [&w, &last](bool waits, bool held) {
            subcheck_ffi::Summary summary = last->summary;
            summary.stamping = waits;
            summary.held = held;
            emit w.bridge.eventArrived(subcheck_ffi::Event(subcheck_ffi::Event::kChanged{
                std::nullopt, summary, std::nullopt, std::nullopt, std::nullopt, std::nullopt}));
        };
        // The button's word, its mark and the name a screen reader hears.
        const auto says = [play, word, bars, triangle] {
            QAccessibleInterface *named = QAccessible::queryAccessibleInterface(play);
            const QString mark = bars->isVisible() == triangle->isVisible() ? "both or neither"
                                 : bars->isVisible()                        ? "bars"
                                                                            : "triangle";
            return QStringList{word->property("text").toString(), mark,
                               named ? named->text(QAccessible::Name) : "(no interface)"};
        };
        const QStringList playing = {"Pause", "bars", "Play/Pause"};
        const QStringList paused = {"Play", "triangle", "Play/Pause"};
        QCOMPARE(says(), paused);
        const std::vector<std::tuple<const char *, bool, bool, QStringList>> steps = {
            {"the check waits, a Space held", true, true, playing},
            {"a second click", true, false, paused},
            {"a Space held again", true, true, playing},
            {"no open", false, false, paused},
        };
        for (const auto &[step, waits, held, said] : steps) {
            stamping(waits, held);
            QTRY_VERIFY2(says() == said,
                         qPrintable(QStringLiteral("%1: %2").arg(step, says().join(", "))));
        }
    }

    void aPlayingSeekKeepsItsPlaybackMarks_data() {
        QTest::addColumn<bool>("out");
        QTest::addColumn<bool>("resumes");
        QTest::addColumn<bool>("pauseObservedBeforeReply");
        QTest::addColumn<bool>("pausesAgain");
        QTest::newRow("docked, resumes") << false << true << true << false;
        QTest::newRow("popped out, resumes") << true << true << true << false;
        QTest::newRow("docked, cannot resume") << false << false << true << false;
        QTest::newRow("resume refused before pause event") << false << false << false << false;
        QTest::newRow("pause events coalesce") << false << true << true << true;
    }
    void aPlayingSeekKeepsItsPlaybackMarks() {
        QFETCH(bool, out);
        QFETCH(bool, resumes);
        QFETCH(bool, pauseObservedBeforeReply);
        QFETCH(bool, pausesAgain);
        FakeMpv fake;
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        if (out) {
            QVERIFY(QMetaObject::invokeMethod(w.find("popOutVideo"), "trigger"));
            QTRY_VERIFY(w.window->property("videoOut").toBool());
        }
        auto *mpv = qobject_cast<MpvItem *>(w.videoItem("video"));
        QQuickItem *corner = w.videoItem("playIndicator");
        QQuickItem *word = Shown::item(w.shownBar(), "playWord");
        QVERIFY(mpv && corner && word);
        const auto says = [corner, word] {
            return QStringList{corner->property("paused").toBool() ? "paused" : "playing",
                               word->property("text").toString()};
        };
        const QStringList playing = {"playing", "Pause"};
        const QStringList paused = {"paused", "Play"};
        w.player.attach(&fake);
        w.player.ready();
        const QString file = QString::fromStdString(w.bridge.findings()->at(0)->file);
        w.bridge.play();
        QTRY_COMPARE(fake.last(), "get path");
        QCOMPARE(answeredUpToTheLoad(fake, w.player, file), QString());
        w.player.restarted();
        mpv->heard(QStringLiteral("vo-configured"), true);
        mpv->heard(QStringLiteral("pause"), false);
        QVERIFY(corner->isVisible());
        QCOMPARE(says(), playing);

        w.bridge.play();
        QTRY_COMPARE(fake.last(), "get path");
        fake.answer(w.player, file);
        QCOMPARE(fake.last(), "get pause");
        fake.answer(w.player, false);
        QCOMPARE(fake.last(), "set pause yes");
        fake.answer(w.player);
        if (pauseObservedBeforeReply) {
            mpv->heard(QStringLiteral("pause"), true);
        }
        const QStringList duringSeek = says();
        if (fake.last().startsWith("set sid ")) {
            fake.answer(w.player);
        }
        QCOMPARE(fake.last(), "set sub-visibility yes");
        fake.answer(w.player);
        QVERIFY(fake.last().startsWith("seek "));
        fake.answer(w.player);
        w.player.restarted();
        QCOMPARE(fake.last(), "set pause no");
        const int watches = fake.pauseRefreshes;
        fake.answer(w.player, {}, resumes ? QString() : QStringLiteral("command failed"));
        const QStringList atReply = says();
        if (pausesAgain) {
            // The unpause and pause can coalesce. Only a fresh watch reports the unchanged value.
            if (fake.pauseRefreshes != watches) {
                mpv->heard(QStringLiteral("pause"), true);
            }
        } else if (resumes) {
            mpv->heard(QStringLiteral("pause"), false);
            QCOMPARE(says(), playing);
            mpv->heard(QStringLiteral("pause"), true);
        }
        QCOMPARE(says(), paused);
        QCOMPARE((QStringList{duringSeek.join(", "), atReply.join(", ")}),
                 (QStringList{playing.join(", "), (resumes ? playing : paused).join(", ")}));
    }

    void aPlayingReplacementKeepsItsPlaybackMarks_data() {
        QTest::addColumn<bool>("late");
        QTest::newRow("normal") << false;
        QTest::newRow("late") << true;
    }
    void aPlayingReplacementKeepsItsPlaybackMarks() {
        QFETCH(bool, late);
        FakeMpv fake;
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        auto *mpv = qobject_cast<MpvItem *>(w.videoItem("video"));
        QQuickItem *corner = w.videoItem("playIndicator");
        QQuickItem *word = Shown::item(w.shownBar(), "playWord");
        QVERIFY(mpv && corner && word);
        w.player.attach(&fake);
        w.player.ready();
        mpv->heard(QStringLiteral("vo-configured"), true);
        mpv->heard(QStringLiteral("pause"), false);
        const QString file = QString::fromStdString(w.bridge.findings()->at(0)->file);
        QSignalSpy reports(&w.player, &PlayerPort::reported);
        w.bridge.play();
        QTRY_COMPARE(fake.last(), "get path");
        QCOMPARE(answeredUpToTheLoad(fake, w.player, file, "other.mkv", false), QString());
        mpv->heard(QStringLiteral("pause"), true);
        QVERIFY(!corner->property("paused").toBool());
        QCOMPARE(word->property("text").toString(), "Pause");
        if (late) {
            QTRY_COMPARE(reports.count(), 1);
            QVERIFY(w.player.opening());
        }
        w.player.restarted();
        QVERIFY(!corner->property("paused").toBool());
        QCOMPARE(word->property("text").toString(), "Pause");
        mpv->heard(QStringLiteral("pause"), false);
        QVERIFY(!corner->property("paused").toBool());
        QCOMPARE(word->property("text").toString(), "Pause");
    }

    void theControlBarKeepsEachGroupWholeAtEveryTextSize_data() {
        QTest::addColumn<qreal>("points");
        QTest::newRow("the platform's size") << qreal(0);
        QTest::newRow("14 pt") << qreal(14);
        QTest::newRow("18 pt") << qreal(18);
        QTest::newRow("24 pt") << qreal(24);
    }
    // At each size of text, with the window at its least width, the control bar in the row under
    // the video wraps between its groups, never inside one, as the window's least width counts its
    // widest group: each part whole and inside the bar, the four seeks on one line, and Play/Pause
    // on the clock's. Each part is drawn at the window's size of text.
    void theControlBarKeepsEachGroupWholeAtEveryTextSize() {
        QFETCH(qreal, points);
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        if (points > 0) {
            w.settings.setWindowTextSize(points);
        }
        auto *mpv = qobject_cast<MpvItem *>(w.videoItem("video"));
        QQuickItem *bar = w.item("rowBar");
        QVERIFY(mpv && bar);
        // A time, so that the clock draws one.
        mpv->heard(QStringLiteral("time-pos"), 754.45);
        toTheLeastWidth(w);
        if (QTest::currentTestFailed()) {
            return;
        }
        const std::vector<const char *> names = {
            "playButton",          "playWord",        "clockLabel",     "back5Button",
            "previousFrameButton", "nextFrameButton", "forward5Button", "popButton"};
        for (const char *name : names) {
            QVERIFY2(Shown::item(bar, name), name);
        }
        // What keeps a part from being whole, inside the bar, on its group's line and at the
        // window's size of text, said; nothing once each is.
        const auto off = [&] {
            QStringList said;
            const qreal left = bar->property("leftPadding").toReal();
            const qreal right = bar->width() - bar->property("rightPadding").toReal();
            for (const char *name : names) {
                QQuickItem *part = Shown::item(bar, name);
                const QRectF at = part->mapRectToItem(bar, part->boundingRect());
                if (part->width() < part->implicitWidth() - 0.5) {
                    said << QStringLiteral("%1 is %2 wide of %3")
                                .arg(name)
                                .arg(part->width())
                                .arg(part->implicitWidth());
                }
                if (at.left() < left - 0.5 || at.right() > right + 0.5 || at.top() < -0.5 ||
                    at.bottom() > bar->height() + 0.5) {
                    said << QStringLiteral("%1 is at %2,%3 %4x%5 in a bar %6x%7")
                                .arg(name)
                                .arg(at.x())
                                .arg(at.y())
                                .arg(at.width())
                                .arg(at.height())
                                .arg(bar->width())
                                .arg(bar->height());
                }
                const qreal size = part->property("font").value<QFont>().pointSizeF();
                if (size != w.settings.windowTextSize()) {
                    said << QStringLiteral("%1 is at %2 pt").arg(name).arg(size);
                }
            }
            const auto middle = [bar](const char *name) {
                QQuickItem *part = Shown::item(bar, name);
                return part->mapToItem(bar, QPointF(0, part->height() / 2)).y();
            };
            for (const char *name : {"previousFrameButton", "nextFrameButton", "forward5Button"}) {
                if (qAbs(middle(name) - middle("back5Button")) > 0.5) {
                    said << QStringLiteral("%1 is not on back5Button's line").arg(name);
                }
            }
            if (qAbs(middle("clockLabel") - middle("playButton")) > 0.5) {
                said << QStringLiteral("clockLabel is not on playButton's line");
            }
            return said.join(QStringLiteral("; "));
        };
        QTRY_VERIFY2(off().isEmpty(), qPrintable(off()));
    }

    void theDashesTakeTheTimesRoomAtEveryTextSize_data() {
        QTest::addColumn<qreal>("points");
        QTest::newRow("6 pt") << qreal(6);
        QTest::newRow("the platform's size") << qreal(0);
        QTest::newRow("24 pt") << qreal(24);
    }
    // At each size of text, the clock's dashes fit the room the bar keeps for a time, so that
    // nothing moves as the first time comes: not the seeks beside the clock, nor the bar's width,
    // which the details panel's least width counts.
    void theDashesTakeTheTimesRoomAtEveryTextSize() {
        QFETCH(qreal, points);
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        if (points > 0) {
            w.settings.setWindowTextSize(points);
        }
        auto *mpv = qobject_cast<MpvItem *>(w.videoItem("video"));
        QQuickItem *bar = w.item("rowBar");
        QVERIFY(mpv && bar);
        QQuickItem *clock = Shown::item(bar, "clockLabel");
        QQuickItem *back5 = Shown::item(bar, "back5Button");
        QVERIFY(clock && back5);
        QTRY_COMPARE(clock->property("font").value<QFont>().pointSizeF(),
                     w.settings.windowTextSize());
        QTRY_VERIFY2(w.videoNotLaidOut().isEmpty(), qPrintable(w.videoNotLaidOut()));
        // A frame drawn after the text size changed, by which the window has laid everything out.
        QSignalSpy laidOut(w.window, &QQuickWindow::afterAnimating);
        w.window->update();
        QVERIFY(laidOut.wait());
        QCOMPARE(clock->property("text").toString(), clockDashes);
        QVERIFY2(clock->implicitWidth() <= clock->width() + 0.5,
                 qPrintable(QStringLiteral("the dashes are %1 wide in a room %2 wide")
                                .arg(clock->implicitWidth())
                                .arg(clock->width())));
        const qreal seeksAt = back5->mapToItem(bar, QPointF(0, 0)).x();
        const qreal barWidth = bar->implicitWidth();

        laidOut.clear();
        mpv->heard(QStringLiteral("time-pos"), 754.45);
        QCOMPARE(clock->property("text").toString(), "0:12:34.450");
        QVERIFY(laidOut.wait());
        QCOMPARE(back5->mapToItem(bar, QPointF(0, 0)).x(), seeksAt);
        QCOMPARE(bar->implicitWidth(), barWidth);
    }

    // While the video is black, a quiet line at its foot says how to show a finding in it: a fixed
    // white, as the pane is black in every palette, centred, at the window's size of text, wrapping
    // inside the video's sides and kept below its middle, where the busy animation draws. It goes
    // while mpv shows a video, and while Show in Video waits, once the animation shows.
    void theQuietLineShowsWhileTheVideoIsBlack() {
        const auto restore = qScopeGuard([] { useColours(Colours::Default); });
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        auto *mpv = qobject_cast<MpvItem *>(w.videoItem("video"));
        QQuickItem *line = w.videoItem("quietLine");
        QQuickItem *loading = w.videoItem("videoLoading");
        QVERIFY(mpv && line && loading);
        QVERIFY(line->isVisible());
        QCOMPARE(line->property("text").toString(), "Show in Video, or press O");
        QCOMPARE(line->property("textFormat").toInt(), int(Qt::PlainText));
        // As a text draws it, eight bits a channel.
        const QRgb white = QColor::fromRgbF(1, 1, 1, 0.7).rgba();
        QCOMPARE(line->property("color").value<QColor>().rgba(), white);
        for (const Colours colours : everyColours) {
            useColours(colours);
            QCOMPARE(line->property("color").value<QColor>().rgba(), white);
        }
        useColours(Colours::Default);
        // What keeps the line from its place on the video, said; nothing once it is there.
        const auto off = [&w, mpv, line] {
            QStringList said;
            const QRectF at = line->mapRectToItem(mpv, line->boundingRect());
            if (qAbs(at.bottom() - (mpv->height() - 8)) > 0.5) {
                said << QStringLiteral("its foot is at %1 on a video %2 tall")
                            .arg(at.bottom())
                            .arg(mpv->height());
            }
            if (qAbs(at.center().x() - mpv->width() / 2) > 0.5) {
                said << QStringLiteral("its middle is at %1 on a video %2 wide")
                            .arg(at.center().x())
                            .arg(mpv->width());
            }
            if (at.left() < -0.5 || at.right() > mpv->width() + 0.5) {
                said << QStringLiteral("it spans %1 to %2 on a video %3 wide")
                            .arg(at.left())
                            .arg(at.right())
                            .arg(mpv->width());
            }
            if (at.top() <= mpv->height() / 2) {
                said << QStringLiteral("its top is at %1 on a video %2 tall")
                            .arg(at.top())
                            .arg(mpv->height());
            }
            const qreal size = line->property("font").value<QFont>().pointSizeF();
            if (size != w.settings.windowTextSize()) {
                said << QStringLiteral("it is at %1 pt").arg(size);
            }
            return said.join(QStringLiteral("; "));
        };
        QTRY_VERIFY2(off().isEmpty(), qPrintable(off()));
        w.settings.setWindowTextSize(24);
        toTheLeastWidth(w);
        if (QTest::currentTestFailed()) {
            return;
        }
        QTRY_VERIFY2(off().isEmpty(), qPrintable(off()));

        mpv->heard(QStringLiteral("vo-configured"), true);
        QVERIFY(!line->isVisible());
        mpv->heard(QStringLiteral("vo-configured"), false);
        QVERIFY(line->isVisible());
        QTest::keyClick(w.window, Qt::Key_O);
        QTRY_VERIFY(loading->property("running").toBool());
        QVERIFY(!line->isVisible());
        QTest::keyClick(w.window, Qt::Key_O, Qt::ShiftModifier);
        QTRY_COMPARE(w.bridge.statusLine(), "Video closed");
        QTRY_VERIFY(line->isVisible());
    }

    // The control bar draws in the style's palette, its window colour behind it and its mark in
    // the button text's colour, as its buttons' words are, and follows a palette the platform
    // changes to; a palette of the window's own, which colours what review says, leaves it alone.
    // The row's bar, in the main window, and the pane's, in the video's, alike.
    void theControlBarDrawsInTheStylesPalette() {
        const auto restore = qScopeGuard([] { useColours(Colours::Default); });
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QVERIFY(w.item("rowBar") && w.videoItem("controlBar"));
        for (QQuickItem *bar : {w.item("rowBar"), w.videoItem("controlBar")}) {
            QQuickItem *play = Shown::item(bar, "playButton");
            QVERIFY(play);
            auto *background = bar->property("background").value<QQuickItem *>();
            QQuickItem *glyph = glyphIn(play);
            QVERIFY(background && glyph);
            const auto behind = [background] {
                return background->property("color").value<QColor>();
            };
            const auto mark = [glyph] { return glyph->property("colour").value<QColor>(); };
            const QColor window = paletteColour(w, "window");
            const QColor buttonText = paletteColour(w, "buttonText");
            QCOMPARE(behind(), window);
            QCOMPARE(mark(), buttonText);
            {
                const auto putBack = qScopeGuard([] { QGuiApplication::setPalette(QPalette()); });
                QPalette dark;
                dark.setColor(QPalette::Window, QColor("#202020"));
                dark.setColor(QPalette::ButtonText, QColor("#f0f0f0"));
                QGuiApplication::setPalette(dark);
                QTRY_COMPARE(behind(), QColor("#202020"));
                QTRY_COMPARE(mark(), QColor("#f0f0f0"));
                QCOMPARE(paletteColour(w, "window"), QColor("#202020"));
                QCOMPARE(paletteColour(w, "buttonText"), QColor("#f0f0f0"));
            }
            QTRY_COMPARE(behind(), window);
            QTRY_COMPARE(mark(), buttonText);
            for (const Colours colours : everyColours) {
                useColours(colours);
                QCOMPARE(behind(), window);
                QCOMPARE(mark(), buttonText);
            }
            // The next bar starts from the palette this one did.
            useColours(Colours::Default);
        }
    }

    // However many reviews the store holds, they take a third of the sidebar at most, and Show and
    // the episodes stay in view below them.
    void aLongListOfReviewsLeavesShowAndTheEpisodesInView() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QTRY_VERIFY(w.item("episode1"));
        QQuickItem *sidebar = w.item("sidebar");
        QQuickItem *reviews = w.item("reviews");
        QVERIFY(sidebar && reviews);
        // Shorter than its third, the list takes only the height of its entries.
        QTRY_VERIFY(reviews->property("contentHeight").toReal() > 0);
        QTRY_COMPARE(reviews->height(), reviews->property("contentHeight").toReal());
        QVERIFY(reviews->height() < sidebar->height() / 3);
        w.bridge.folders()->set(manyReviews());
        // Taller than the third it has, so that the list fills that third and no more.
        QTRY_VERIFY(reviews->property("contentHeight").toReal() > sidebar->height() / 3);
        QTRY_VERIFY(qAbs(reviews->height() - sidebar->height() / 3) < 1);
        const auto inView = [sidebar](QQuickItem *of) {
            return of && of->mapToItem(sidebar, QPointF(0, of->height())).y() <= sidebar->height();
        };
        QTRY_VERIFY(inView(w.item("filter3")));
        QTRY_VERIFY(inView(w.item("episode1")));
    }

    // At the window's least height the episodes keep room for three entries, which the reviews
    // give up, and everything under the reviews stays inside the sidebar.
    void aShortWindowKeepsRoomForTheEpisodes() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QTRY_VERIFY(w.item("episode1"));
        w.bridge.folders()->set(manyReviews());
        w.window->resize(w.window->minimumSize());
        QTRY_COMPARE(w.window->height(), 480);
        QQuickItem *sidebar = w.item("sidebar");
        QQuickItem *reviews = w.item("reviews");
        QQuickItem *entry = w.item("checkAFolder");
        QVERIFY(sidebar && reviews && entry);
        QQuickItem *episodes = Shown::item(sidebar, "episodes");
        QVERIFY(episodes);
        // Read once the sidebar has laid itself out at the new height, with the long list in it:
        // the episodes then end where the sidebar does.
        QTRY_VERIFY(sidebar->height() < w.window->height());
        QTRY_VERIFY(reviews->property("contentHeight").toReal() > sidebar->height() / 3);
        const auto end = [sidebar, episodes] {
            return episodes->mapToItem(sidebar, QPointF(0, episodes->height())).y();
        };
        QTRY_VERIFY(qAbs(end() - sidebar->height()) < 1);
        QVERIFY(episodes->height() >= 3 * entry->height());
        QVERIFY(reviews->height() < sidebar->height() / 3);
        QVERIFY(reviews->height() > 0);
    }

    // A row draws its whole line while all of its change ends inside the row, and the line cut
    // before its change once it would not, following the list's width as a column is dragged: the
    // change is in view at each width. The line is made up, in place of the first row's, with one
    // long word first so that its cut line fits the list's least width.
    void aRowsLineIsCutOnlyWhenTheWholeLineWouldHideItsChange() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        const QString words = QString("x").repeated(35) + " bb ";
        const auto at = static_cast<uint64_t>(words.size());
        const QString original = words + "befor it";
        const QString wording = words + "before it";
        const subcheck_ffi::Span was{at, at + 5};
        const subcheck_ffi::Span now{at, at + 6};
        FindingsModel *findings = w.bridge.findings();
        const std::optional<subcheck_ffi::EntryKey> key = findings->keyAt(0);
        QVERIFY(key);
        const auto firstRowSays = [&](const QString &said, const QString &fixed) {
            return findings->apply(subcheck_ffi::Splice{0,
                                                        1,
                                                        {subcheck_ffi::EntryView{
                                                            .key = *key,
                                                            .state = subcheck_ffi::State::kPending,
                                                            .is_member = false,
                                                            .expanded = false,
                                                            .label = "E01",
                                                            .shown = 1,
                                                            .total = 1,
                                                            .at_ms = 1000,
                                                            .original = said.toStdString(),
                                                            .wording = fixed.toStdString(),
                                                            .style = "Default",
                                                            .marks = {},
                                                            .track = std::nullopt,
                                                            .fixes = {},
                                                            .checking = false,
                                                            .note = std::nullopt,
                                                            .mixed = false,
                                                            .check = subcheck_ffi::Check::kLlm,
                                                            .original_changed = was,
                                                            .wording_changed = now,
                                                            .reason = "befor for before",
                                                            .file = "/m/S1/E01.mkv",
                                                            .editable = true,
                                                        }}});
        };
        QVERIFY(firstRowSays(original, wording));
        const RowLine forms = rowLine(original, was, wording, now);
        QTRY_VERIFY(w.delegate(0));
        QQuickItem *line = Shown::item(w.delegate(0), "rowLine");
        QQuickItem *reach = Shown::item(w.delegate(0), "rowReach");
        QQuickItem *list = w.item("findings");
        QQuickItem *details = w.item("details");
        QVERIFY(line && reach && list && details);
        QVERIFY(!reach->isVisible());

        QTRY_COMPARE(line->property("text").toString(), forms.whole);
        QVERIFY(reach->implicitWidth() > 0 && reach->implicitWidth() <= line->width());

        w.drag(list, details, -340);
        QTRY_COMPARE(line->property("text").toString(), forms.cut);
        QVERIFY(reach->implicitWidth() > line->width());
        QVERIFY(!line->property("truncated").toBool());

        w.drag(list, details, 340);
        QTRY_COMPARE(line->property("text").toString(), forms.whole);
        QVERIFY(reach->implicitWidth() <= line->width());

        // A line too long for its row stays whole while its change is in view: a row measures its
        // change, not its line, and only the row's end cuts the words after it.
        const QString tail = QString(" and the words go on").repeated(10);
        QVERIFY(firstRowSays(original + tail, wording + tail));
        const QString wholeLine = rowLine(original + tail, was, wording + tail, now).whole;
        const auto lineNow = [&w]() -> QQuickItem * {
            QQuickItem *row = w.delegate(0);
            return row ? Shown::item(row, "rowLine") : nullptr;
        };
        QTRY_VERIFY(lineNow() && lineNow()->property("text").toString() == wholeLine);
        QTRY_VERIFY(lineNow() && lineNow()->property("truncated").toBool());
    }

    // What review names is drawn as it is, so that a word in angle brackets is a word: the heading
    // over an episode's log, and a review's path in its tooltip.
    void whatReviewNamesIsDrawnAsPlainText() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_VERIFY(w.item("review0"));
        QQuickItem *heading = w.item("episodeLogHeading");
        QVERIFY(heading);
        QCOMPARE(heading->property("textFormat").toInt(), int(Qt::PlainText));
        QObject *tip = w.item("review0")->findChild<QObject *>("reviewPath");
        QVERIFY(tip);
        auto *content = tip->property("contentItem").value<QQuickItem *>();
        QVERIFY(content);
        QCOMPARE(content->property("textFormat").toInt(), int(Qt::PlainText));
    }

    // At its least width the window keeps each column's least: the list's gives way before the
    // details panel's.
    void aNarrowWindowKeepsEachColumnsLeastWidth() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        w.window->resize(w.window->minimumSize());
        QTRY_COMPARE(w.window->width(), 762);
        QQuickItem *sidebar = w.item("sidebar");
        QQuickItem *list = w.item("findings");
        QQuickItem *details = w.item("details");
        QTRY_COMPARE(w.item("columns")->width(), 762);
        QTRY_VERIFY(sidebar->width() <= 160);
        QVERIFY(list->width() <= 280);
        QVERIFY(list->width() >= 260);
        QVERIFY(details->width() >= 340);
        QVERIFY(sidebar->width() >= 160);
        const auto right = [](QQuickItem *of) {
            return of->mapToScene(QPointF(of->width(), 0)).x();
        };
        QVERIFY(right(details) <= w.window->width() + 0.5);
    }

    // The window opens at its default size, the sidebar and the details panel at theirs and the
    // list taking what is left; the size and the columns' widths a person leaves are those the next
    // window starts with, from the same settings.
    void theSizeAndTheColumnsStickAcrossARestart() {
        QTemporaryDir kept;
        QVERIFY(kept.isValid());
        {
            Shown w({media()}, kept.path());
            QVERIFY(w.start());
            QTRY_COMPARE(w.rows(), 2);
            QQuickItem *sidebar = w.item("sidebar");
            QQuickItem *list = w.item("findings");
            QQuickItem *details = w.item("details");
            QVERIFY(sidebar && list && details);
            QCOMPARE(w.window->size(), QSize(1280, 800));
            QTRY_COMPARE(qRound(sidebar->width()), 220);
            QCOMPARE(qRound(details->width()), 480);
            QCOMPARE(qRound(list->width()), 578);
            w.window->resize(1100, 700);
            QTRY_COMPARE(qRound(list->width()), 398);
            w.drag(sidebar, list, 30);
            QTRY_COMPARE(qRound(sidebar->width()), 250);
            w.drag(list, details, 40);
            QTRY_COMPARE(qRound(details->width()), 440);
            QCOMPARE(w.settings.sidebarWidth(), 250);
            QCOMPARE(w.settings.detailsWidth(), 440);
        }
        Shown w({media()}, kept.path());
        QVERIFY(w.start());
        QCOMPARE(w.window->size(), QSize(1100, 700));
        QTRY_COMPARE(qRound(w.item("sidebar")->width()), 250);
        QCOMPARE(qRound(w.item("details")->width()), 440);
    }

    // View ▸ Rows ▸ chooses the row style, and so does the menu the list's heading opens under its
    // Rows button, with the same three items: each draws every row in its style at once, is the
    // one checked, and is kept, so that the next start draws its rows in it from its first frame.
    void theRowStyleIsChosenFromTheViewMenuOrTheListsHeadingAndSticksAcrossARestart() {
        QTemporaryDir kept;
        QVERIFY(kept.isValid());
        const std::vector<std::pair<const char *, QString>> styles = {
            {"rowsCompact", "compact"}, {"rowsTwoLines", "twoLines"}, {"rowsRich", "rich"}};
        {
            Shown w({media()}, kept.path());
            QVERIFY(w.start());
            QTRY_COMPARE(w.rows(), 2);
            QCOMPARE(checkedRowStyles(w), QStringList{"rowsTwoLines"});
            for (const auto &[name, style] : styles) {
                QVERIFY(QMetaObject::invokeMethod(w.find(name), "trigger"));
                QCOMPARE(w.settings.rowStyle(), style);
                QTRY_COMPARE(drawnStyles(w), (QStringList{style, style}));
                QCOMPARE(checkedRowStyles(w), QStringList{name});
            }

            QObject *menu = w.find("rowsMenu");
            QQuickItem *button = w.item("rowStyleButton");
            QVERIFY(menu && button);
            QCOMPARE(button->property("text").toString(), "Rows");
            QCOMPARE(menu->property("count").toInt(), 3);
            // From Rich, each other style in turn, Compact last.
            for (const int at : {1, 2, 0}) {
                w.click(button);
                QTRY_VERIFY(menu->property("opened").toBool());
                auto *drawn = menu->property("background").value<QQuickItem *>();
                const QRectF opened =
                    drawn->mapRectToScene(QRectF(0, 0, drawn->width(), drawn->height()));
                const QRectF under =
                    button->mapRectToScene(QRectF(0, 0, button->width(), button->height()));
                QVERIFY2(
                    qAbs(opened.top() - under.bottom()) <= 1 && opened.left() < under.right() &&
                        opened.right() > under.left(),
                    qPrintable(QStringLiteral("the menu at %1, %2 to %3; the button %4, %5 to %6")
                                   .arg(opened.top())
                                   .arg(opened.left())
                                   .arg(opened.right())
                                   .arg(under.bottom())
                                   .arg(under.left())
                                   .arg(under.right())));
                QQuickItem *item = nullptr;
                QVERIFY(QMetaObject::invokeMethod(menu, "itemAt", Q_RETURN_ARG(QQuickItem *, item),
                                                  Q_ARG(int, at)));
                QVERIFY(item);
                const auto &[name, style] = styles[at];
                QCOMPARE(item->property("text").toString(),
                         w.find(name)->property("text").toString());
                w.click(item);
                QTRY_VERIFY(!menu->property("visible").toBool());
                QCOMPARE(w.settings.rowStyle(), style);
                QTRY_COMPARE(drawnStyles(w), (QStringList{style, style}));
                QCOMPARE(checkedRowStyles(w), QStringList{name});
            }
        }
        // Every row the next window draws, from its first frame on; made before the window, so
        // that it outlives every frame.
        QStringList seen;
        Shown w({media()}, kept.path());
        QObject::connect(w.window, &QQuickWindow::afterAnimating, w.window, [&seen, &w] {
            const QStringList now = drawnStyles(w);
            for (const QString &style : now) {
                if (!seen.contains(style)) {
                    seen << style;
                }
            }
        });
        QCOMPARE(checkedRowStyles(w), QStringList{"rowsCompact"});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QTRY_VERIFY(!seen.isEmpty());
        QCOMPARE(seen, QStringList{"compact"});
    }

    // View ▸ List and View ▸ One by One, first in the View menu, and their keys, Ctrl+1 and Ctrl+2,
    // lay the window out in List's three columns or One by One's two, check the view chosen alone,
    // whether its item is clicked or its action triggered, and ask review nothing. One by One hides
    // the sidebar and the list's Rows button, and its slim list draws Compact rows whatever style
    // View ▸ Rows has chosen, which stays chosen for List. The view is kept, so that the next start
    // shows it from its first frame, and opens no video, nor at a move there.
    void theViewIsChosenFromTheViewMenuOrCtrl1AndCtrl2AndSticksAcrossARestart() {
        QTemporaryDir kept;
        QVERIFY(kept.isValid());
        {
            Shown w({media()}, kept.path());
            QVERIFY(w.start());
            QTRY_COMPARE(w.rows(), 2);
            QObject *view = w.menu("&View");
            QVERIFY(view);
            QCOMPARE(menuWords(view).mid(0, 3), (QStringList{"&List", "&One by One", "-"}));
            QObject *list = w.find("layoutList");
            QObject *oneByOne = w.find("layoutOneByOne");
            QQuickItem *sidebar = w.item("sidebar");
            QQuickItem *button = w.item("rowStyleButton");
            QVERIFY(list && oneByOne && sidebar && button);
            QCOMPARE(list->property("shortcut").toString(), "Ctrl+1");
            QCOMPARE(oneByOne->property("shortcut").toString(), "Ctrl+2");
            QVERIFY(list->property("checkable").toBool());
            QVERIFY(oneByOne->property("checkable").toBool());
            QVERIFY(list->property("checked").toBool());
            QVERIFY(!oneByOne->property("checked").toBool());
            QCOMPARE(w.settings.layout(), "list");
            // How a view is chosen: by its key, by a click on its item in the open View menu, or
            // by the item's action.
            enum class By { Key, Click, Action };
            // By the keys, there and back; by a click on the menu's items, there and back; then by
            // their actions, there and back and there again, so that the next start finds One by
            // One kept.
            const std::vector<std::pair<By, bool>> switches = {
                {By::Key, true},    {By::Key, false},    {By::Click, true}, {By::Click, false},
                {By::Action, true}, {By::Action, false}, {By::Action, true}};
            for (const auto &[by, toOneByOne] : switches) {
                const QString layout =
                    toOneByOne ? QStringLiteral("oneByOne") : QStringLiteral("list");
                const QString style =
                    toOneByOne ? QStringLiteral("compact") : QStringLiteral("twoLines");
                QObject *chosen = toOneByOne ? oneByOne : list;
                const qsizetype from = w.bridge.sent.size();
                if (by == By::Key) {
                    QTest::keyClick(w.window, toOneByOne ? Qt::Key_2 : Qt::Key_1,
                                    Qt::ControlModifier);
                } else if (by == By::Click) {
                    QTRY_COMPARE(popupWindowsOpen(), QString());
                    w.click(w.barEntry(2));
                    QTRY_VERIFY2(view->property("opened").toBool(), qPrintable(menusMet(w)));
                    QQuickItem *item = actionItem(view, chosen);
                    QVERIFY(item);
                    w.click(item);
                    QTRY_VERIFY(!view->property("visible").toBool());
                    // The window manager gives the keys back to the window a menu drawn in a window
                    // of its own was over, which offscreen has none to do.
                    w.window->requestActivate();
                    QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));
                } else {
                    QVERIFY(QMetaObject::invokeMethod(chosen, "trigger"));
                }
                QCOMPARE(w.settings.layout(), layout);
                QCOMPARE(w.window->property("oneByOne").toBool(), toOneByOne);
                QTRY_COMPARE(sidebar->isVisible(), !toOneByOne);
                QCOMPARE(button->isVisible(), !toOneByOne);
                QTRY_COMPARE(drawnStyles(w), (QStringList{style, style}));
                QCOMPARE(w.settings.rowStyle(), "twoLines");
                QCOMPARE(checkedRowStyles(w), QStringList{"rowsTwoLines"});
                QCOMPARE(oneByOne->property("checked").toBool(), toOneByOne);
                QCOMPARE(list->property("checked").toBool(), !toOneByOne);
                QCOMPARE(w.since(from), QStringList());
            }
        }
        // Every frame the next window draws, from its first on: watched from before the window
        // shows, so that the watch outlives every frame.
        QStringList seen;
        bool sidebarDrawn = false;
        Shown w({media()}, kept.path());
        QQuickItem *sidebar = w.item("sidebar");
        QVERIFY(sidebar);
        QObject::connect(w.window, &QQuickWindow::afterAnimating, w.window,
                         [&seen, &sidebarDrawn, &w, sidebar] {
                             sidebarDrawn = sidebarDrawn || sidebar->isVisible();
                             const QStringList now = drawnStyles(w);
                             for (const QString &style : now) {
                                 if (!seen.contains(style)) {
                                     seen << style;
                                 }
                             }
                         });
        QCOMPARE(w.settings.layout(), "oneByOne");
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QTRY_VERIFY(!seen.isEmpty());
        QCOMPARE(seen, QStringList{"compact"});
        QVERIFY(!sidebarDrawn);
        QVERIFY(w.window->property("oneByOne").toBool());
        QVERIFY(!w.bridge.sent.contains("Play"));
        QVERIFY(!w.bridge.sent.contains("Wake"));
        QVERIFY(w.videoItem("quietLine")->isVisible());
        // Nor does a move: the video follows only once Show in Video has opened it.
        const qsizetype from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_J);
        QTRY_COMPARE(w.bridge.selected(), 1);
        const QString off = notSentAlone(w, from, {"Move 1"});
        QVERIFY2(off.isEmpty(), qPrintable(off));
    }

    // A change of row style, or of view, keeps the selected row whole in the list: every row takes
    // another height, and the list, which moves to its row only as the selection moves, would
    // keep its offset. Two Lines and Rich are one row's two looks, so that a change between them
    // grows or shrinks the rows in place; the others make new rows. One by One draws Compact rows
    // whatever the style; there and back is with the style Rich. The last of six lines is
    // selected, at the list's largest size of text in the window at its least size, where the
    // rows are tallest and the list shortest.
    void aChangeOfRowStyleOrViewKeepsTheSelectionInView_data() {
        QTest::addColumn<QString>("from");
        QTest::addColumn<QString>("to");
        QTest::newRow("Two Lines to Rich") << QStringLiteral("twoLines") << QStringLiteral("rich");
        QTest::newRow("Rich to Two Lines") << QStringLiteral("rich") << QStringLiteral("twoLines");
        QTest::newRow("Compact to Rich") << QStringLiteral("compact") << QStringLiteral("rich");
        QTest::newRow("Rich to Compact") << QStringLiteral("rich") << QStringLiteral("compact");
        QTest::newRow("Rich to One by One") << QStringLiteral("rich") << QStringLiteral("oneByOne");
        QTest::newRow("One by One to Rich") << QStringLiteral("oneByOne") << QStringLiteral("rich");
    }
    void aChangeOfRowStyleOrViewKeepsTheSelectionInView() {
        QFETCH(QString, from);
        QFETCH(QString, to);
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *list = w.item("findings");
        QVERIFY(list);
        w.settings.setListTextSize(24);
        QTRY_VERIFY(w.find("showEachEpisode")->property("enabled").toBool());
        QTest::keyClick(w.window, Qt::Key_J);
        QTRY_COMPARE(w.bridge.selected(), 1);
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.rows(), 4);
        QTest::keyClick(w.window, Qt::Key_K);
        QTRY_COMPARE(w.bridge.selected(), 0);
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.rows(), 6);
        w.window->resize(w.window->minimumSize());
        // `look` shown: One by One in the style Rich, or List in the style named.
        const auto show = [&w](const QString &look) {
            const bool oneByOne = look == "oneByOne";
            w.settings.setRowStyle(oneByOne ? QStringLiteral("rich") : look);
            w.settings.setLayout(oneByOne ? QStringLiteral("oneByOne") : QStringLiteral("list"));
        };
        // What keeps the last line's row from lying whole inside the list, drawn as `look` draws
        // it, said; nothing once it does. In One by One, read once the columns are laid out.
        const auto notWhole = [&w, list](const QString &look) {
            if (look == "oneByOne") {
                if (const QString columns = notInOneByOne(w); !columns.isEmpty()) {
                    return columns;
                }
            }
            QQuickItem *row = w.delegate(5);
            if (!row) {
                return QStringLiteral("no row for the last line");
            }
            const QString style = look == "oneByOne" ? QStringLiteral("compact") : look;
            if (drawnStyle(row) != style) {
                return QStringLiteral("the row is drawn %1, not %2").arg(drawnStyle(row), style);
            }
            const qreal top = row->mapToItem(list, QPointF(0, 0)).y();
            const qreal foot = top + row->height();
            if (top < -0.5 || foot > list->height() + 0.5) {
                return QStringLiteral("the row is at %1 to %2 in a list %3 tall")
                    .arg(top)
                    .arg(foot)
                    .arg(list->height());
            }
            return QString();
        };
        show(from);
        QTest::keyClick(w.window, Qt::Key_End);
        QTRY_COMPARE(w.bridge.selected(), 5);
        QTRY_VERIFY2(notWhole(from).isEmpty(), qPrintable(notWhole(from)));
        // Read once the window has laid the rows out for a frame in their new style: until then
        // each row keeps the height and the place it had.
        QSignalSpy laidOut(w.window, &QQuickWindow::afterAnimating);
        show(to);
        QTRY_VERIFY(!laidOut.isEmpty());
        QTRY_VERIFY2(notWhole(to).isEmpty(), qPrintable(notWhole(to)));
        // The second row closed from its member, then the first.
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.rows(), 4);
        QTest::keyClick(w.window, Qt::Key_Home);
        QTRY_COMPARE(w.bridge.selected(), 0);
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.rows(), 2);
        w.settings.setRowStyle(QStringLiteral("twoLines"));
        w.settings.setLayout(QStringLiteral("list"));
        w.settings.setListTextSize(w.settings.windowTextSize());
    }

    // Only a change of row style or of view places the selected row in the list again, and only
    // once: a change that leaves the selected row at its height, Compact rows in List to One by
    // One's, leaves nothing waiting to place it later. Scrolled away from the selection by the
    // wheel, the list stays where it is as every row takes another height from a change of the
    // list's size of text, the selected row's among them; as a decision redraws the selected row,
    // whose glyph a font can draw from a taller fallback; and as it is moved, as a drag of its
    // scroll bar moves it, to its end and back to its top past the selected row, a step at a time.
    // Rows made up after review's two make the list long enough to leave the selection out of
    // view.
    void aScrollAwayFromTheSelectionStaysThroughASizeOfTextADecisionAndAScrollBack() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QTest::keyClick(w.window, Qt::Key_J);
        QTRY_COMPARE(w.bridge.selected(), 1);
        std::vector<subcheck_ffi::EntryView> more;
        for (uint64_t id = 100; id < 160; ++id) {
            more.push_back(rowOfTwelve(subcheck_ffi::EntryKey(subcheck_ffi::EntryKey::kRow{{id}})));
        }
        QVERIFY(w.bridge.findings()->apply(subcheck_ffi::Splice{2, 0, more}));
        QQuickItem *list = w.item("findings");
        QVERIFY(list);
        QTRY_VERIFY(list->property("contentHeight").toReal() > 3 * list->height());
        w.settings.setRowStyle(QStringLiteral("compact"));
        QTRY_COMPARE(drawnStyles(w).value(0), QStringLiteral("compact"));
        QTest::keyClick(w.window, Qt::Key_2, Qt::ControlModifier);
        QTRY_VERIFY2(notInOneByOne(w).isEmpty(), qPrintable(notInOneByOne(w)));
        const auto offset = [list] { return list->property("contentY").toReal(); };
        // Whether any of the selected row lies inside the list.
        const auto selectedInView = [&w, list] {
            QQuickItem *row = w.delegate(1);
            if (!row) {
                return false;
            }
            const qreal top = row->mapToItem(list, QPointF(0, 0)).y();
            return top + row->height() > 0 && top < list->height();
        };
        // The list let alone for longer than the window takes to lay a change out and place a
        // row, so that a row placed after it would have moved the list.
        const auto settled = [] { Shown::runUntil([] { return false; }, 300); };

        // Ten notches of the wheel down over the list's middle, run out.
        const QPointF middle = list->mapToScene(QPointF(list->width() / 2, list->height() / 2));
        QWheelEvent wheel(middle, w.window->mapToGlobal(middle), QPoint(), QPoint(0, -1200),
                          Qt::NoButton, Qt::NoModifier, Qt::NoScrollPhase, false);
        QCoreApplication::sendEvent(w.window, &wheel);
        QTRY_VERIFY(!list->property("moving").toBool());
        QVERIFY(!selectedInView());
        QVERIFY(offset() > 0);
        qreal kept = offset();

        QSignalSpy laidOut(w.window, &QQuickWindow::afterAnimating);
        const qreal tall = w.delegate(1)->height();
        w.settings.setListTextSize(w.settings.mostHalfPoints() / 2.0);
        QTRY_VERIFY(!laidOut.isEmpty() && w.delegate(1) && w.delegate(1)->height() != tall);
        settled();
        QCOMPARE(offset(), kept);
        QVERIFY(!selectedInView());

        QTRY_VERIFY(w.bridge.detail()->shown());
        QTest::keyClick(w.window, Qt::Key_A);
        QTRY_COMPARE(w.decision(1), "Accepted");
        QCOMPARE(w.bridge.selected(), 1);
        settled();
        QCOMPARE(offset(), kept);
        QTest::keyClick(w.window, Qt::Key_U);
        QTRY_COMPARE(w.decision(1), "To review");
        settled();
        QCOMPARE(offset(), kept);

        // To the end and back to the top, half the list's height at a step.
        const qreal top = list->property("originY").toReal();
        const qreal end = top + list->property("contentHeight").toReal() - list->height();
        const qreal step = list->height() / 2;
        QList<qreal> steps;
        for (qreal y = kept; y < end; y += step) {
            steps << y;
        }
        for (qreal y = end; y > top; y -= step) {
            steps << y;
        }
        steps << top;
        for (const qreal y : steps) {
            list->setProperty("contentY", y);
            settled();
            QVERIFY2(
                qAbs(offset() - y) < 0.5,
                qPrintable(QStringLiteral("moved to %1, the list at %2").arg(y).arg(offset())));
        }
        QVERIFY(selectedInView());
        QTest::keyClick(w.window, Qt::Key_1, Qt::ControlModifier);
        w.settings.setRowStyle(QStringLiteral("twoLines"));
        w.settings.setListTextSize(w.settings.windowTextSize());
    }

    // In One by One the slim list draws Compact rows whatever the style, so a change of row style
    // there gives no row another height and leaves nothing waiting to place the selected row: the
    // window need draw no frame for the change, and the next one, which can be the first step of
    // the person's next scroll, would pull the list back to the selection. Scrolled to its end,
    // away from the selection, the slim list stays there through the change and a frame drawn
    // after it. Rows made up after review's two make the list long enough to leave the selection
    // out of view.
    void aRowStyleChosenInOneByOneLeavesTheSlimListWhereItIs() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        std::vector<subcheck_ffi::EntryView> more;
        for (uint64_t id = 100; id < 200; ++id) {
            more.push_back(rowOfTwelve(subcheck_ffi::EntryKey(subcheck_ffi::EntryKey::kRow{{id}})));
        }
        QVERIFY(w.bridge.findings()->apply(subcheck_ffi::Splice{2, 0, more}));
        QQuickItem *list = w.item("findings");
        QVERIFY(list);
        QTest::keyClick(w.window, Qt::Key_2, Qt::ControlModifier);
        QTRY_VERIFY2(notInOneByOne(w).isEmpty(), qPrintable(notInOneByOne(w)));
        // The switch's own placing of the selected row done first.
        QTRY_VERIFY(!list->property("placing").toBool());
        QTRY_VERIFY(list->property("contentHeight").toReal() > 2 * list->height());
        QCOMPARE(w.bridge.selected(), 0);
        const auto offset = [list] { return list->property("contentY").toReal(); };
        // Whether any of the selected row lies inside the list.
        const auto selectedInView = [&w, list] {
            QQuickItem *row = w.delegate(0);
            if (!row) {
                return false;
            }
            const qreal top = row->mapToItem(list, QPointF(0, 0)).y();
            return top + row->height() > 0 && top < list->height();
        };
        // The list let alone for longer than the window takes to lay a change out and place a
        // row, so that a row placed after it would have moved the list.
        const auto settled = [] { Shown::runUntil([] { return false; }, 300); };
        const qreal end = list->property("originY").toReal() +
                          list->property("contentHeight").toReal() - list->height();
        list->setProperty("contentY", end);
        settled();
        QCOMPARE(offset(), end);
        QVERIFY(!selectedInView());

        QSignalSpy styled(&w.settings, &WindowSettings::rowStyleChanged);
        QSignalSpy laidOut(w.window, &QQuickWindow::afterAnimating);
        w.settings.setRowStyle(QStringLiteral("rich"));
        QCOMPARE(styled.count(), 1);
        // Read before any frame: armed, the list would be placed on the next frame, whenever it
        // came.
        QVERIFY(!list->property("placing").toBool());
        // A frame the change did not ask for, as the person's next scroll would draw.
        w.window->update();
        QTRY_VERIFY(!laidOut.isEmpty());
        settled();
        QVERIFY2(qAbs(offset() - end) < 0.5,
                 qPrintable(QStringLiteral("left at %1, the list at %2").arg(end).arg(offset())));
        QVERIFY(!selectedInView());
        QTest::keyClick(w.window, Qt::Key_1, Qt::ControlModifier);
        w.settings.setRowStyle(QStringLiteral("twoLines"));
    }

    // One by One is two columns: the slim list, as wide as the list's least the first time, and
    // the details panel, which takes the rest of the window and holds the video at its one place,
    // as in List. A drag of the handle between them sizes the slim list, kept for One by One and
    // the next start, and leaves List's columns as they were.
    void oneByOneIsTheSlimListAndTheDetailsPanel() {
        QTemporaryDir kept;
        QVERIFY(kept.isValid());
        {
            Shown w({media()}, kept.path());
            QVERIFY(w.start());
            QTRY_COMPARE(w.rows(), 2);
            QCOMPARE(w.window->size(), QSize(1280, 800));
            QQuickItem *sidebar = w.item("sidebar");
            QQuickItem *listColumn = w.item("listColumn");
            QQuickItem *list = w.item("findings");
            QQuickItem *details = w.item("details");
            auto *container = qobject_cast<QQuickItem *>(w.find("videoContainer"));
            QVERIFY(sidebar && listColumn && list && details && container);
            const auto left = [](QQuickItem *of) { return of->mapToScene(QPointF(0, 0)).x(); };
            const auto right = [](QQuickItem *of) {
                return of->mapToScene(QPointF(of->width(), 0)).x();
            };
            const qreal handle = w.window->property("handleWidth").toReal();
            QCOMPARE(handle, 1.0);
            QTest::keyClick(w.window, Qt::Key_2, Qt::ControlModifier);
            QTRY_VERIFY2(qAbs(listColumn->width() - 260) < 0.5,
                         qPrintable(QString::number(listColumn->width())));
            QTRY_VERIFY2(qAbs(left(details) - (right(listColumn) + handle)) < 0.5,
                         qPrintable(QStringLiteral("the list ends at %1, the details start at %2")
                                        .arg(right(listColumn))
                                        .arg(left(details))));
            QVERIFY2(qAbs(right(details) - w.window->width()) < 0.5,
                     qPrintable(QString::number(right(details))));
            QCOMPARE(container->parentItem(), w.item("videoSlot"));
            QCOMPARE(container->property("window").value<QWindow *>(), w.videoWindow());
            w.drag(listColumn, details, 40);
            QTRY_VERIFY2(qAbs(listColumn->width() - 300) < 0.5,
                         qPrintable(QString::number(listColumn->width())));
            QCOMPARE(w.settings.listWidth(), 300);
            QCOMPARE(w.settings.sidebarWidth(), 220);
            QCOMPARE(w.settings.detailsWidth(), 480);
            QTest::keyClick(w.window, Qt::Key_1, Qt::ControlModifier);
            QTRY_COMPARE(qRound(sidebar->width()), 220);
            QTRY_COMPARE(qRound(details->width()), 480);
            QTRY_COMPARE(qRound(list->width()), 578);
            // Back in One by One, the slim list is as it was left; and so the next start finds it.
            QTest::keyClick(w.window, Qt::Key_2, Qt::ControlModifier);
            QTRY_VERIFY2(qAbs(listColumn->width() - 300) < 0.5,
                         qPrintable(QString::number(listColumn->width())));
        }
        Shown w({media()}, kept.path());
        QVERIFY(w.start());
        QVERIFY(w.window->property("oneByOne").toBool());
        QQuickItem *listColumn = w.item("listColumn");
        QVERIFY(listColumn);
        QTRY_VERIFY2(qAbs(listColumn->width() - 300) < 0.5,
                     qPrintable(QString::number(listColumn->width())));
    }

    // A switch between List and One by One, either way, moves neither the video nor the keys, and
    // asks review nothing: the video's window and its video are the same ones, held or out as they
    // were; an open edit keeps its field, its words and the keys; the Find box keeps its words; the
    // filter and the selection stay; a greyed episode's log stays in the finding's place; and under
    // the fatal end's dialog the video's window stays let go and hidden. An open under way goes on
    // through the switch, its arc showing; and with the video open under a greyed episode's log, a
    // move ends the log, and the video follows to the finding the move lands on.
    void aViewSwitchLeavesTheVideoAndTheKeysWhereTheyAre_data() {
        QTest::addColumn<QString>("before");
        for (const char *before : {"held", "out", "editing", "find words", "filtered", "greyed log",
                                   "fatal", "opening", "greyed log, video open"}) {
            QTest::newRow(before) << QString::fromLatin1(before);
        }
    }
    void aViewSwitchLeavesTheVideoAndTheKeysWhereTheyAre() {
        QFETCH(QString, before);
        const bool fatal = before == "fatal";
        const bool greyed = before.startsWith("greyed log");
        Shown w(greyed ? std::vector<std::string>{clean(), media()}
                       : std::vector<std::string>{media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        if (fatal) {
            QObject *dialog = w.find("fatal");
            QVERIFY(dialog);
            emit w.bridge.eventArrived(
                subcheck_ffi::Event(subcheck_ffi::Event::kEnded{std::string("fatal error"), {}}));
            QTRY_VERIFY(dialog->property("opened").toBool());
        }
        const QPointer<QQuickWindow> video = w.videoWindow();
        const QPointer<QQuickItem> mpv = w.videoItem("video");
        auto *container = qobject_cast<QQuickItem *>(w.find("videoContainer"));
        QQuickItem *details = w.item("details");
        QQuickItem *field = inEdit(w, "editField");
        QQuickItem *findField = w.item("findField");
        QVERIFY(video && mpv && container && details && field && findField);
        // The window the keys are typed in: the pop-out, once it is out, which has them then.
        QWindow *keys = w.window;
        if (before == "out") {
            QVERIFY(QMetaObject::invokeMethod(w.find("popOutVideo"), "trigger"));
            QVERIFY(w.window->property("videoOut").toBool());
            QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(video));
            keys = video;
        } else if (before == "editing") {
            QTest::keyClick(w.window, Qt::Key_E);
            QTRY_VERIFY(field->hasActiveFocus());
            typeIn(w, "x");
        } else if (before == "find words") {
            QTest::keyClick(w.window, Qt::Key_F, Qt::ControlModifier);
            QTRY_VERIFY(findField->hasActiveFocus());
            typeIn(w, "lake");
            QTest::keyClick(w.window, Qt::Key_Escape);
            QVERIFY(!findField->hasActiveFocus());
        } else if (before == "filtered") {
            QTest::keyClick(w.window, Qt::Key_F);
            QTRY_COMPARE(w.find("heading")->property("text").toString(), "To Review · 4");
            QTest::keyClick(w.window, Qt::Key_J);
            QTRY_COMPARE(w.bridge.selected(), 1);
        } else if (before == "opening") {
            // The video is on once review has answered O's Play, as the Open it then hands the
            // player says, which is still under way at the switch.
            QSignalSpy opening(&w.player, &PlayerPort::openingChanged);
            QTest::keyClick(w.window, Qt::Key_O);
            QCOMPARE(w.last(), "Play");
            QTRY_VERIFY(!opening.isEmpty());
        } else if (greyed) {
            if (before == "greyed log, video open") {
                QTest::keyClick(w.window, Qt::Key_O);
                QCOMPARE(w.last(), "Play");
            }
            QTRY_VERIFY(w.item("episode0") && w.item("episode1"));
            QTRY_VERIFY(w.item("nowBlock")->isVisible());
            w.click(w.item("episode0"));
            QTRY_VERIFY(w.bridge.showingEpisode());
        }
        QString typed = QStringLiteral("x");
        // What the switches and the keys between them send, which the end checks.
        QStringList sent;
        const qsizetype from = w.bridge.sent.size();
        for (const bool toOneByOne : {true, false}) {
            const QString layout = toOneByOne ? QStringLiteral("oneByOne") : QStringLiteral("list");
            // Under the fatal end's dialog, which is modal, by the menu's item, as a menu bar
            // outside the window could choose it.
            if (fatal) {
                QVERIFY(QMetaObject::invokeMethod(
                    w.find(toOneByOne ? "layoutOneByOne" : "layoutList"), "trigger"));
            } else {
                QTest::keyClick(keys, toOneByOne ? Qt::Key_2 : Qt::Key_1, Qt::ControlModifier);
            }
            QCOMPARE(w.settings.layout(), layout);
            QCOMPARE(w.window->property("oneByOne").toBool(), toOneByOne);
            QVERIFY(video && mpv);
            QCOMPARE(w.videoWindow(), video.data());
            QCOMPARE(w.videoItem("video"), mpv.data());
            if (before == "held") {
                QCOMPARE(container->property("window").value<QWindow *>(), video.data());
                QVERIFY(video->flags().testFlag(Qt::WindowDoesNotAcceptFocus));
            } else if (before == "out") {
                QCOMPARE(container->property("window").value<QWindow *>(), nullptr);
                QVERIFY(video->isVisible());
                QVERIFY(w.window->property("videoOut").toBool());
                QQuickItem *decisions = w.item("decisions");
                QVERIFY(decisions);
                const auto top = [details, decisions] {
                    return decisions->mapToItem(details, QPointF(0, 0)).y();
                };
                QTRY_VERIFY2(qAbs(top()) < 0.5, qPrintable(QString::number(top())));
            } else if (before == "editing") {
                QVERIFY(field->hasActiveFocus());
                QVERIFY2(field->property("text").toString().endsWith(typed),
                         qPrintable(field->property("text").toString()));
                QVERIFY(w.bridge.editing());
                QVERIFY(w.item("cancelButton")->isVisible());
                QVERIFY(w.item("saveButton")->isVisible());
                const char *next = toOneByOne ? "y" : "z";
                typeIn(w, next);
                typed += QLatin1String(next);
                QVERIFY2(field->property("text").toString().endsWith(typed),
                         qPrintable(field->property("text").toString()));
            } else if (before == "find words") {
                QCOMPARE(findField->property("text").toString(), "lake");
                QVERIFY(!findField->hasActiveFocus());
            } else if (before == "filtered") {
                QCOMPARE(w.bridge.selected(), 1);
                QCOMPARE(w.find("heading")->property("text").toString(), "To Review · 4");
                QVERIFY(w.find("show1")->property("checked").toBool());
            } else if (before == "greyed log") {
                QVERIFY(w.bridge.showingEpisode());
                QQuickItem *log = w.item("episodeLog");
                QVERIFY(log && log->isVisible() && details->isAncestorOf(log));
                QVERIFY(!w.item("nowBlock")->isVisible());
            } else if (fatal) {
                QCOMPARE(container->property("window").value<QWindow *>(), nullptr);
                QVERIFY(!video->isVisible());
            } else if (before == "opening") {
                QCOMPARE(w.since(from), sent);
                if (toOneByOne) {
                    QCOMPARE(container->property("window").value<QWindow *>(), video.data());
                    QTRY_VERIFY(w.bridge.videoLoading());
                }
            } else if (before == "greyed log, video open" && toOneByOne) {
                QTest::qWait(300);
                QCOMPARE(w.since(from), sent);
                QVERIFY(w.bridge.showingEpisode());
                QQuickItem *log = w.item("episodeLog");
                QVERIFY(log && log->isVisible() && details->isAncestorOf(log));
                // A move ends the log, and the finding it lands on opens.
                QTest::keyClick(w.window, Qt::Key_J);
                sent << "Move 1" << "Wake";
                QTRY_COMPARE(w.since(from), sent);
                QTRY_VERIFY(!w.bridge.showingEpisode());
            } else if (before == "greyed log, video open") {
                QCOMPARE(w.since(from), sent);
            }
        }
        // Ended unsaved, so that the run is left as found; the video closed.
        if (before == "editing") {
            QTest::keyClick(w.window, Qt::Key_Escape);
            sent << "CancelEdit";
            QTRY_VERIFY(!w.bridge.editing());
        }
        if (before == "opening" || before == "greyed log, video open") {
            QTest::keyClick(w.window, Qt::Key_O, Qt::ShiftModifier);
            sent << "ClosePlayer";
        }
        QVERIFY(video && mpv);
        QCOMPARE(w.videoWindow(), video.data());
        QCOMPARE(w.videoItem("video"), mpv.data());
        QCOMPARE(w.since(from), sent);
    }

    // One by One's line is larger than List's, to read beside a large video: each block's line is
    // 6 pt over the details size in One by One and 2 pt in List, and its label 2 pt under it in
    // both, each line with room for two lines at its own font. An edit's field takes the line's
    // font in One by One too.
    void oneByOnesLineIsSixPointsAboveTheDetailsSize_data() {
        QTest::addColumn<qreal>("points");
        QTest::newRow("the platform's size") << qreal(0);
        QTest::newRow("14 pt") << qreal(14);
        QTest::newRow("18 pt") << qreal(18);
        QTest::newRow("24 pt") << qreal(24);
    }
    void oneByOnesLineIsSixPointsAboveTheDetailsSize() {
        QFETCH(qreal, points);
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        if (points > 0) {
            w.settings.setDetailsTextSize(points);
        }
        const qreal size = w.settings.detailsTextSize();
        QQuickItem *now = w.item("nowBlock");
        QQuickItem *fixed = w.item("fixedBlock");
        QQuickItem *field = inEdit(w, "editField");
        QVERIFY(now && fixed && field);
        const auto font = [](QQuickItem *block, const char *name) {
            return Shown::item(block, name)->property("font").value<QFont>();
        };
        // What keeps each block's line from `step` over the details size, its label from 2 under
        // it, or its line from room for two lines at its own font, said; nothing once none does.
        const auto offSizes = [&](qreal step) {
            QStringList off;
            for (QQuickItem *block : {now, fixed}) {
                const QFont line = font(block, "blockLine");
                const QFont label = font(block, "blockLabel");
                const qreal room = 2 * std::ceil(QFontMetricsF(line).lineSpacing());
                const qreal tall = Shown::item(block, "blockLine")->height();
                if (line.pointSizeF() != size + step || label.pointSizeF() != size - 2 ||
                    tall < room - 0.5) {
                    off << QStringLiteral("%1: the line %2 pt, %3 tall for %4, the label %5 pt")
                               .arg(block->objectName())
                               .arg(line.pointSizeF())
                               .arg(tall)
                               .arg(room)
                               .arg(label.pointSizeF());
                }
            }
            return off.join(QStringLiteral("; "));
        };
        QTRY_VERIFY2(offSizes(2).isEmpty(), qPrintable(offSizes(2)));
        QTest::keyClick(w.window, Qt::Key_2, Qt::ControlModifier);
        QTRY_VERIFY2(offSizes(6).isEmpty(), qPrintable(offSizes(6)));
        QTRY_VERIFY(w.find("edit")->property("enabled").toBool());
        QTest::keyClick(w.window, Qt::Key_E);
        QTRY_VERIFY(field->hasActiveFocus());
        const QFont typed = field->property("font").value<QFont>();
        QVERIFY2(typed == font(fixed, "blockLine"),
                 qPrintable(QStringLiteral("the field %1 pt, the line %2 pt")
                                .arg(typed.pointSizeF())
                                .arg(font(fixed, "blockLine").pointSizeF())));
        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(!w.bridge.editing());
    }

    // In One by One a row under the line says where the line is in the list, "2 of 6", counting the
    // lines of open rows, between ‹ Previous at its left and Next › at its right, which step
    // through the list as K and J do, a move to a click, two to a double-click, and are greyed at
    // its ends. It lies in the details' view, under the block with the fix and above the banners
    // and Why; its buttons take no focus, and its parts the window's size of text, as the row under
    // the video does; a screen reader is told of the buttons as "Previous" and "Next". List has no
    // such row. The rows opened are closed again, so that the run is left as found.
    void theStepsRowSaysWhereTheLineIsAndStepsThroughTheList() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        // Another size for the details panel, so that the row is seen to take the window's.
        w.settings.setDetailsTextSize(w.settings.windowTextSize() - 2);
        QQuickItem *details = w.item("details");
        QQuickItem *scroll = w.item("detailsScroll");
        QQuickItem *steps = w.item("steps");
        QQuickItem *previous = w.item("previousButton");
        QQuickItem *position = w.item("position");
        QQuickItem *next = w.item("nextButton");
        QQuickItem *fixed = w.item("fixedBlock");
        QQuickItem *banners = w.item("banners");
        QQuickItem *reason = w.item("reason");
        QVERIFY(details && scroll && steps && previous && position && next && fixed && banners &&
                reason);
        QVERIFY(!steps->isVisible());
        QTest::keyClick(w.window, Qt::Key_2, Qt::ControlModifier);
        QTRY_VERIFY(steps->isVisible());
        QTRY_VERIFY2(notInOneByOne(w).isEmpty(), qPrintable(notInOneByOne(w)));
        QVERIFY(details->isAncestorOf(steps));
        QVERIFY(scroll->isAncestorOf(steps));
        layOut(details);
        const auto top = [](QQuickItem *of) { return of->mapToScene(QPointF(0, 0)).y(); };
        QVERIFY2(
            top(steps) >= top(fixed) + fixed->height() - 0.5,
            qPrintable(QStringLiteral("the row starts at %1, the block with the fix ends at %2")
                           .arg(top(steps))
                           .arg(top(fixed) + fixed->height())));
        QVERIFY(reason->isVisible());
        for (QQuickItem *below : {banners, reason}) {
            if (below->isVisible()) {
                QVERIFY2(top(steps) + steps->height() <= top(below) + 0.5,
                         qPrintable(QStringLiteral("the row ends at %1, %2 starts at %3")
                                        .arg(top(steps) + steps->height())
                                        .arg(below->objectName())
                                        .arg(top(below))));
            }
        }
        QCOMPARE(previous->property("text").toString(), "‹ Previous");
        QCOMPARE(next->property("text").toString(), "Next ›");
        for (const auto &[button, said] :
             {std::pair{previous, "Previous"}, std::pair{next, "Next"}}) {
            QCOMPARE(button->property("focusPolicy").value<Qt::FocusPolicy>(), Qt::NoFocus);
            QAccessibleInterface *named = QAccessible::queryAccessibleInterface(button);
            QVERIFY2(named, said);
            QCOMPARE(named->text(QAccessible::Name), QString::fromLatin1(said));
        }
        for (QQuickItem *part : {steps, previous, position, next}) {
            QVERIFY2(part->property("font").value<QFont>().pointSizeF() ==
                         w.settings.windowTextSize(),
                     qPrintable(part->objectName()));
        }
        const auto at = [position] { return position->property("text").toString(); };
        QTRY_COMPARE(at(), "1 of 2");
        QVERIFY(!previous->isEnabled());
        QVERIFY(next->isEnabled());
        QVERIFY(inDetailsView(w, steps));
        qsizetype from = w.bridge.sent.size();
        w.click(next);
        QCOMPARE(w.since(from), QStringList{"Move 1"});
        QTRY_COMPARE(at(), "2 of 2");
        QVERIFY(!next->isEnabled());
        QVERIFY(previous->isEnabled());
        // The lines of the rows opened count, their members among them.
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.rows(), 4);
        QTRY_COMPARE(at(), "2 of 4");
        QTest::keyClick(w.window, Qt::Key_K);
        QTRY_COMPARE(w.bridge.selected(), 0);
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.rows(), 6);
        QTRY_COMPARE(at(), "1 of 6");
        w.click(next);
        QTRY_COMPARE(at(), "2 of 6");
        w.click(next);
        QTRY_COMPARE(at(), "3 of 6");
        QCOMPARE(QString::fromStdString(w.bridge.findings()->at(2)->label), "E02");
        // Two clicks are two moves, as two presses of J are.
        from = w.bridge.sent.size();
        QTest::mouseDClick(w.window, Qt::LeftButton, {}, w.middle(next));
        QCOMPARE(w.since(from), (QStringList{"Move 1", "Move 1"}));
        QTRY_COMPARE(at(), "5 of 6");
        QTest::keyClick(w.window, Qt::Key_End);
        QTRY_COMPARE(at(), "6 of 6");
        QVERIFY(!next->isEnabled());
        QVERIFY(previous->isEnabled());
        // The second row closed from its member, then the first.
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.rows(), 4);
        QTest::keyClick(w.window, Qt::Key_Home);
        QTRY_COMPARE(w.bridge.selected(), 0);
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.rows(), 2);
    }

    // ‹ Previous and Next › wait while an edit is open, as a click beside the field would lose the
    // words typed in it, and while Settings holds review's keys back, as review's keys do: greyed
    // then, and back once each ends. A line with lines before and after it, the first row opened
    // and its first member selected, so that both would step; the row is closed again after.
    void theStepsWaitWhileAnEditOrSettingsIsOpen() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *previous = w.item("previousButton");
        QQuickItem *next = w.item("nextButton");
        QQuickItem *field = inEdit(w, "editField");
        QQuickWindow *sw = w.settingsWindow();
        QVERIFY(previous && next && field && sw);
        QTest::keyClick(w.window, Qt::Key_2, Qt::ControlModifier);
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.rows(), 4);
        QTest::keyClick(w.window, Qt::Key_J);
        QTRY_COMPARE(w.bridge.selected(), 1);
        QTRY_VERIFY(previous->isEnabled() && next->isEnabled());
        QTRY_VERIFY(w.find("edit")->property("enabled").toBool());
        QTest::keyClick(w.window, Qt::Key_E);
        QTRY_VERIFY(field->hasActiveFocus());
        QVERIFY(!previous->isEnabled());
        QVERIFY(!next->isEnabled());
        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(!w.bridge.editing());
        QVERIFY(previous->isEnabled() && next->isEnabled());
        QTest::keyClick(w.window, Qt::Key_Comma, Qt::ControlModifier);
        QTRY_VERIFY(sw->isVisible());
        QVERIFY(!previous->isEnabled());
        QVERIFY(!next->isEnabled());
        QTest::keyClick(sw, Qt::Key_Escape);
        QTRY_VERIFY(!sw->isVisible());
        QVERIFY(previous->isEnabled() && next->isEnabled());
        // The window manager gives the keys back to the window Settings was over, which offscreen
        // has none to do.
        w.window->requestActivate();
        QVERIFY(QTest::qWaitForWindowActive(w.window));
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.rows(), 2);
    }

    // In One by One a greyed episode's log shows in the main area, in the finding's place, the line
    // and the row under it hidden with the finding; a move brings both back.
    void aGreyedEpisodesLogInOneByOneHidesTheLineAndItsRow() {
        Shown w({clean(), media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QTRY_VERIFY(w.item("episode0") && w.item("episode1"));
        QTRY_VERIFY(w.item("nowBlock")->isVisible());
        QQuickItem *details = w.item("details");
        QQuickItem *now = w.item("nowBlock");
        QQuickItem *steps = w.item("steps");
        QQuickItem *log = w.item("episodeLog");
        QVERIFY(details && now && steps && log);
        w.click(w.item("episode0"));
        QTRY_VERIFY(w.bridge.showingEpisode());
        QTest::keyClick(w.window, Qt::Key_2, Qt::ControlModifier);
        QTRY_VERIFY(w.window->property("oneByOne").toBool());
        QTRY_VERIFY(log->isVisible());
        QVERIFY(details->isAncestorOf(log));
        QVERIFY(!now->isVisible());
        QVERIFY(!steps->isVisible());
        QTest::keyClick(w.window, Qt::Key_J);
        QTRY_VERIFY(now->isVisible());
        QTRY_VERIFY(steps->isVisible());
    }

    // Once Show in Video has opened the video, every move of the selection opens the finding it
    // lands on, in List as in One by One: J and K, ‹ Previous where it shows, a click on a row, a
    // decision or an undo that moves review on, and a filter that hides the selected row each send
    // their action, nothing more by review's answer that moves the selection, and then, once the
    // selection has rested, the Wake that review asks for. Before the video is opened, and once it
    // is closed, a move is a move alone. Every decision is taken back, so that the run is left as
    // found.
    void theVideoFollowsEveryMoveOnceOpenedInEitherView_data() {
        QTest::addColumn<bool>("oneByOne");
        QTest::newRow("List") << false;
        QTest::newRow("One by One") << true;
    }
    void theVideoFollowsEveryMoveOnceOpenedInEitherView() {
        QFETCH(bool, oneByOne);
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QObject *heading = w.find("heading");
        QObject *accept = w.find("accept");
        QQuickItem *previous = w.item("previousButton");
        QVERIFY(heading && accept && previous);
        if (oneByOne) {
            QTest::keyClick(w.window, Qt::Key_2, Qt::ControlModifier);
            QTRY_VERIFY2(notInOneByOne(w).isEmpty(), qPrintable(notInOneByOne(w)));
        }

        // Before the video is opened, a move is a move alone.
        qsizetype from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_J);
        QTRY_COMPARE(w.bridge.selected(), 1);
        QString off = notSentAlone(w, from, {"Move 1"});
        QVERIFY2(off.isEmpty(), qPrintable(off));
        from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_K);
        QTRY_COMPARE(w.bridge.selected(), 0);
        off = notSentAlone(w, from, {"Move -1"});
        QVERIFY2(off.isEmpty(), qPrintable(off));
        from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_O);
        QCOMPARE(w.since(from), QStringList{"Play"});

        // What keeps `step` from sending `action` alone by review's answer that moves the
        // selection, then the Wake and nothing more, said; nothing once it does.
        const auto follows = [&w](const std::function<void()> &step, const QString &action) {
            const qsizetype before = w.bridge.sent.size();
            std::optional<QStringList> answered;
            QObject watching;
            QObject::connect(&w.bridge, &SessionBridge::selectionMoved, &watching,
                             [&w, &answered, before] {
                                 if (!answered) {
                                     answered = w.since(before);
                                 }
                             });
            step();
            if (const QString sent = notSentAlone(w, before, {action, "Wake"}); !sent.isEmpty()) {
                return sent;
            }
            if (answered != QStringList{action}) {
                return QStringLiteral("by review's answer that moved the selection, sent %1")
                    .arg(answered ? answered->join(QStringLiteral(" | "))
                                  : QStringLiteral("(no move)"));
            }
            return QString();
        };
        const auto key = [&w](Qt::Key pressed) {
            return [&w, pressed] { QTest::keyClick(w.window, pressed); };
        };
        off = follows(key(Qt::Key_J), "Move 1");
        QVERIFY2(off.isEmpty(), qPrintable("J: " + off));
        QCOMPARE(w.bridge.selected(), 1);
        if (oneByOne) {
            QTRY_VERIFY(previous->isEnabled());
            off = follows([&w, previous] { w.click(previous); }, "Move -1");
            QVERIFY2(off.isEmpty(), qPrintable("‹ Previous: " + off));
        } else {
            off = follows(key(Qt::Key_K), "Move -1");
            QVERIFY2(off.isEmpty(), qPrintable("K: " + off));
        }
        QCOMPARE(w.bridge.selected(), 0);
        QTRY_VERIFY(w.delegate(1));
        off = follows([&w] { w.click(w.delegate(1)); }, selecting(w, 1));
        QVERIFY2(off.isEmpty(), qPrintable("a click on the second row: " + off));
        QCOMPARE(w.bridge.selected(), 1);
        off = follows(key(Qt::Key_K), "Move -1");
        QVERIFY2(off.isEmpty(), qPrintable("K: " + off));
        QCOMPARE(w.bridge.selected(), 0);
        // Review moves on from the decided row, and an undo goes back to it.
        QTRY_VERIFY(accept->property("enabled").toBool());
        off = follows(key(Qt::Key_A), "Accept");
        QVERIFY2(off.isEmpty(), qPrintable("A: " + off));
        QCOMPARE(w.bridge.selected(), 1);
        off = follows(key(Qt::Key_U), "Undo");
        QVERIFY2(off.isEmpty(), qPrintable("U: " + off));
        QCOMPARE(w.bridge.selected(), 0);
        QCOMPARE(w.decision(0), "To review");
        QTRY_VERIFY(accept->property("enabled").toBool());
        off = follows(key(Qt::Key_A), "Accept");
        QVERIFY2(off.isEmpty(), qPrintable("A again: " + off));
        off = follows(key(Qt::Key_K), "Move -1");
        QVERIFY2(off.isEmpty(), qPrintable("K to the accepted row: " + off));
        QCOMPARE(w.decision(0), "Accepted");
        // To Review hides the accepted row, and review selects the other.
        off = follows(key(Qt::Key_F), "SetFilter Pending");
        QVERIFY2(off.isEmpty(), qPrintable("F: " + off));
        QCOMPARE(w.rows(), 1);
        // Back to All, and the decision taken back; what follows on the way is not checked.
        for (const char *after : {"Accepted · 2", "Rejected · 0", "All Findings · 4"}) {
            QTest::keyClick(w.window, Qt::Key_F);
            QTRY_COMPARE(heading->property("text").toString(), after);
        }
        QTest::keyClick(w.window, Qt::Key_U);
        QTRY_COMPARE(w.decision(0), "To review");
        QTRY_COMPARE(w.bridge.selected(), 0);
        untilReviewQuiet(w);

        // Closed, a move is a move alone again.
        from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_O, Qt::ShiftModifier);
        QCOMPARE(w.since(from), QStringList{"ClosePlayer"});
        from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_J);
        QTRY_COMPARE(w.bridge.selected(), 1);
        off = notSentAlone(w, from, {"Move 1"});
        QVERIFY2(off.isEmpty(), qPrintable(off));
        QCOMPARE(w.decision(0), "To review");
        QCOMPARE(w.decision(1), "To review");
    }

    // A switch between List and One by One asks review nothing, whichever way Settings has the
    // video go as rows switch: left where it is, on another row than the selected one, the switch
    // does not bring it to the selection; following, on the selected row, the switch opens nothing
    // again.
    void aViewSwitchLeavesTheVideoWhereItIs() {
        for (const bool follows : {false, true}) {
            const QString choice =
                follows ? QStringLiteral("following") : QStringLiteral("left where it is");
            Shown w({media()});
            w.settings.setVideoFollows(follows);
            QVERIFY(w.start());
            QTRY_COMPARE(w.rows(), 2);
            const qsizetype opened = w.bridge.sent.size();
            QTest::keyClick(w.window, Qt::Key_O);
            QTest::keyClick(w.window, Qt::Key_J);
            QTRY_COMPARE(w.bridge.selected(), 1);
            const QStringList moved =
                follows ? QStringList{"Play", "Move 1", "Wake"} : QStringList{"Play", "Move 1"};
            QString off = notSentAlone(w, opened, moved);
            QVERIFY2(off.isEmpty(), qPrintable(choice + ": " + off));
            const qsizetype from = w.bridge.sent.size();
            QTest::keyClick(w.window, Qt::Key_2, Qt::ControlModifier);
            QTRY_VERIFY2(notInOneByOne(w).isEmpty(), qPrintable(notInOneByOne(w)));
            QTest::keyClick(w.window, Qt::Key_1, Qt::ControlModifier);
            QVERIFY(!w.window->property("oneByOne").toBool());
            off = notSentAlone(w, from, {});
            QVERIFY2(off.isEmpty(), qPrintable(choice + ": " + off));
        }
    }

    // With the video left where it is as rows switch (Settings), a move switches nothing, and
    // Play/Pause goes by the word it shows, which its press tells review: Play, on a video paused
    // on another row's moment, opens the selected row's moment to play; Pause, on one that plays,
    // only pauses it. Offscreen nothing shows, so the bar reads Play until the pane says the video
    // plays. A double-click on a row shows it there, under this choice as under the other.
    void withTheVideoLeftWhereItIsPlaySwitchesAndPauseOnlyPauses() {
        // Each Open review hands the player, in order; declared before the window, whose bridge's
        // handler writes it, so that it outlives it.
        std::vector<subcheck_ffi::PlayerCommand::kOpen> opens;
        Shown w({media()});
        QObject::connect(&w.bridge, &SessionBridge::eventArrived, &w.bridge,
                         [&opens](const subcheck_ffi::Event &event) {
                             const auto *player =
                                 std::get_if<subcheck_ffi::Event::kPlayer>(&event.get_variant());
                             const auto *open =
                                 player ? std::get_if<subcheck_ffi::PlayerCommand::kOpen>(
                                              &player->v1.get_variant())
                                        : nullptr;
                             if (open) {
                                 opens.push_back(*open);
                             }
                         });
        w.settings.setVideoFollows(false);
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        auto *mpv = qobject_cast<MpvItem *>(w.videoItem("video"));
        QQuickItem *bar = w.item("rowBar");
        QVERIFY(mpv && bar);
        QQuickItem *play = Shown::item(bar, "playButton");
        QQuickItem *word = Shown::item(bar, "playWord");
        QVERIFY(play && word);
        const subcheck_ffi::EntryView first = *w.bridge.findings()->at(0);
        const subcheck_ffi::EntryView second = *w.bridge.findings()->at(1);

        QTest::keyClick(w.window, Qt::Key_O);
        QTRY_COMPARE(opens.size(), std::size_t(1));
        qsizetype from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_J);
        QTRY_COMPARE(w.bridge.selected(), 1);
        QTest::qWait(600);
        QCOMPARE(w.since(from), QStringList{"Move 1"});
        QCOMPARE(opens.size(), std::size_t(1));
        QCOMPARE(word->property("text").toString(), "Play");
        from = w.bridge.sent.size();
        w.click(play);
        QCOMPARE(w.since(from), QStringList{"PlayPause Play"});
        QTRY_COMPARE(opens.size(), std::size_t(2));
        // The second row's line, placed as O placed the first's.
        QVERIFY(opens[1].play);
        QCOMPARE(opens[1].moment.file, second.file);
        QCOMPARE(opens[1].moment.start_us - opens[0].moment.start_us,
                 (second.at_ms - first.at_ms) * 1000);

        mpv->heard(QStringLiteral("vo-configured"), true);
        mpv->heard(QStringLiteral("pause"), false);
        QCOMPARE(word->property("text").toString(), "Pause");
        QTest::keyClick(w.window, Qt::Key_K);
        QTRY_COMPARE(w.bridge.selected(), 0);
        from = w.bridge.sent.size();
        w.click(play);
        QCOMPARE(w.since(from), QStringList{"PlayPause Pause"});
        QTest::qWait(600);
        QCOMPARE(opens.size(), std::size_t(2));

        QTRY_VERIFY(w.delegate(0));
        const QString select = selecting(w, 0);
        from = w.bridge.sent.size();
        QTest::mouseDClick(w.window, Qt::LeftButton, {}, w.middle(w.delegate(0)));
        const QStringList sent = w.since(from);
        QVERIFY2(sent.size() >= 2 && sent.first() == select && sent.last() == "Play",
                 qPrintable(sent.join(" | ")));
    }

    // In One by One, a move with the video open onto a finding of another episode loads that
    // episode's file, and the video shows that it loads, as Show in Video does, until Close Video.
    // On a fake mpv in the pane's place, which the test answers as mpv would, and made first, as
    // the window's end stops it; the second file's load is left to land, as on a slow share.
    void aFollowIntoAnotherEpisodeShowsTheArc() {
        FakeMpv fake;
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        auto *mpv = qobject_cast<MpvItem *>(w.videoItem("video"));
        QQuickItem *loading = w.videoItem("videoLoading");
        QVERIFY(mpv && loading);
        w.player.attach(&fake);
        w.player.ready();
        const QString e01 = QString::fromStdString(w.bridge.findings()->at(0)->file);
        QTest::keyClick(w.window, Qt::Key_2, Qt::ControlModifier);
        QTRY_VERIFY2(notInOneByOne(w).isEmpty(), qPrintable(notInOneByOne(w)));
        // The first row's members: E01's finding, then E02's.
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.rows(), 4);
        QCOMPARE(QString::fromStdString(w.bridge.findings()->at(2)->label), "E02");
        const QString e02 = QString::fromStdString(w.bridge.findings()->at(2)->file);
        QTest::keyClick(w.window, Qt::Key_O);
        QTRY_COMPARE(fake.last(), "get path");
        QCOMPARE(answeredUpToTheLoad(fake, w.player, e01), QString());
        w.player.restarted();
        mpv->heard(QStringLiteral("vo-configured"), true);
        QTRY_VERIFY(!w.bridge.videoLoading());

        QTRY_VERIFY(w.delegate(2));
        const QString select = selecting(w, 2);
        const qsizetype from = w.bridge.sent.size();
        w.click(w.delegate(2));
        QTRY_COMPARE(w.since(from), (QStringList{select, "Wake"}));
        QTRY_COMPARE(fake.last(), "get path");
        QCOMPARE(answeredUpToTheLoad(fake, w.player, e02, e01), QString());
        QTRY_VERIFY(w.bridge.videoLoading() && loading->property("running").toBool());
        QVERIFY(w.player.opening());
        QTest::keyClick(w.window, Qt::Key_O, Qt::ShiftModifier);
        QTRY_COMPARE(fake.last(), "get path");
        fake.answer(w.player, e02);
        QCOMPARE(fake.last(), "stop");
        fake.answer(w.player);
        QTRY_VERIFY(!w.bridge.videoLoading());
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.rows(), 2);
    }

    // Keys faster than the settle open only the finding they stop on: with the video open on a
    // fake mpv in the pane's place, J, K and J at once send their moves, then a Wake, and the
    // player is handed one more Open, the moment O opens on the second row. The fake is made first,
    // as the window's end stops it.
    void quickKeysOpenOnlyTheFindingTheyStopOn() {
        FakeMpv fake;
        // Declared before the window, whose bridge's handler writes it, so that it outlives it.
        std::vector<subcheck_ffi::Moment> opens;
        Shown w({media()});
        recordOpens(w, opens);
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        auto *mpv = qobject_cast<MpvItem *>(w.videoItem("video"));
        QVERIFY(mpv);
        w.player.attach(&fake);
        w.player.ready();
        const QString e01 = QString::fromStdString(w.bridge.findings()->at(0)->file);
        QTest::keyClick(w.window, Qt::Key_O);
        QTRY_COMPARE(fake.last(), "get path");
        QCOMPARE(answeredUpToTheLoad(fake, w.player, e01), QString());
        w.player.restarted();
        mpv->heard(QStringLiteral("vo-configured"), true);
        QTRY_VERIFY(!w.bridge.videoLoading());
        QCOMPARE(opens.size(), std::size_t(1));

        const qsizetype from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_J);
        QTest::keyClick(w.window, Qt::Key_K);
        QTest::keyClick(w.window, Qt::Key_J);
        QTRY_COMPARE(opens.size(), std::size_t(2));
        untilReviewQuiet(w);
        // More than one Wake is allowed: review takes one for a time a later key put off as
        // nothing.
        QCOMPARE(withoutWakes(w.since(from)), (QStringList{"Move 1", "Move -1", "Move 1"}));
        QCOMPARE(w.last(), "Wake");
        QCOMPARE(opens.size(), std::size_t(2));
        QCOMPARE(w.bridge.selected(), 1);
        QCOMPARE(notOnTheSelected(w, opens), QString());
    }

    // A move, and then an edit opened before the selection has rested, hold the video while the
    // edit is open, its field with the keys and the words typed in it: the player is handed no
    // Open. Once the edit ends, the video catches up: review asks to be woken, and the player is
    // handed the moment O opens on the row the move landed on.
    void aMoveThenAnEditHoldsTheVideoUntilTheEditEnds() {
        // Declared before the window, whose bridge's handler writes it, so that it outlives it.
        std::vector<subcheck_ffi::Moment> opens;
        Shown w({media()});
        recordOpens(w, opens);
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *field = inEdit(w, "editField");
        QVERIFY(field);
        QTest::keyClick(w.window, Qt::Key_O);
        QCOMPARE(w.last(), "Play");
        QTRY_COMPARE(opens.size(), std::size_t(1));
        QTRY_VERIFY(w.find("edit")->property("enabled").toBool());

        const qsizetype from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_J);
        QTest::keyClick(w.window, Qt::Key_E);
        QTRY_VERIFY(field->hasActiveFocus());
        typeIn(w, "kept");
        QTest::qWait(600);
        // A Wake that went out before review had the Edit is taken as nothing under the edit.
        QCOMPARE(withoutWakes(w.since(from)), (QStringList{"Move 1", "Edit"}));
        QCOMPARE(opens.size(), std::size_t(1));
        QVERIFY(w.bridge.editing());
        QCOMPARE(w.bridge.selected(), 1);
        QVERIFY(field->isVisible());
        QVERIFY(field->hasActiveFocus());
        QVERIFY2(field->property("text").toString().endsWith("kept"),
                 qPrintable(field->property("text").toString()));

        QTest::keyClick(w.window, Qt::Key_Escape);
        QCOMPARE(withoutWakes(w.since(from)), (QStringList{"Move 1", "Edit", "CancelEdit"}));
        QTRY_COMPARE(w.last(), "Wake");
        QTRY_COMPARE(opens.size(), std::size_t(2));
        untilReviewQuiet(w);
        QCOMPARE(opens.size(), std::size_t(2));
        QVERIFY(!w.bridge.editing());
        QCOMPARE(notOnTheSelected(w, opens), QString());
    }

    // In One by One, keys pressed faster than review answers them leave the video on the finding
    // selected, or closed: A then O, where review takes the Play as the A's write is under way and
    // moves on as it lands, follows that move, or opens where the write has moved it; O, J and E,
    // the J's Wake sent once the selection has rested, opens J's finding though the edit opens
    // after it; and O, then Close Video before the O's Open, then O with nothing in the list,
    // which opens nothing, leave the video closed, a move a move alone. The decision is taken
    // back, so that the run is left as found.
    void quickKeysInOneByOneLeaveTheVideoOnTheSelectedFindingOrClosed() {
        // Each Open review hands the player, in order; declared before the window, whose bridge
        // writes it, so that it outlives it.
        std::vector<subcheck_ffi::Moment> opens;
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QObject *accept = w.find("accept");
        QObject *heading = w.find("heading");
        QQuickItem *field = inEdit(w, "editField");
        QVERIFY(accept && heading && field);
        recordOpens(w, opens);
        QTest::keyClick(w.window, Qt::Key_2, Qt::ControlModifier);
        QTRY_VERIFY2(notInOneByOne(w).isEmpty(), qPrintable(notInOneByOne(w)));

        // Review's Wake goes out once the selection the write moved on to has rested, should it
        // take the Play first; or the Play opens the finding the write has moved to.
        QTRY_VERIFY(accept->property("enabled").toBool());
        qsizetype from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_A);
        QTest::keyClick(w.window, Qt::Key_O);
        untilReviewQuiet(w);
        QCOMPARE(w.bridge.selected(), 1);
        const QStringList quick = w.since(from);
        QVERIFY2(quick == (QStringList{"Accept", "Play", "Wake"}) ||
                     quick == (QStringList{"Accept", "Play"}),
                 qPrintable(quick.join(" | ")));
        QCOMPARE(notOnTheSelected(w, opens), QString());
        QTest::keyClick(w.window, Qt::Key_U);
        QTRY_COMPARE(w.decision(0), "To review");
        QTRY_COMPARE(w.bridge.selected(), 0);

        QTest::keyClick(w.window, Qt::Key_O, Qt::ShiftModifier);
        untilReviewQuiet(w);
        from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_O);
        QTest::keyClick(w.window, Qt::Key_J);
        QString off = notSentAlone(w, from, {"Play", "Move 1", "Wake"});
        QVERIFY2(off.isEmpty(), qPrintable(off));
        QTest::keyClick(w.window, Qt::Key_E);
        QTRY_VERIFY(field->hasActiveFocus());
        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(!w.bridge.editing());
        QCOMPARE(w.bridge.selected(), 1);
        QCOMPARE(notOnTheSelected(w, opens), QString());

        QTest::keyClick(w.window, Qt::Key_O, Qt::ShiftModifier);
        untilReviewQuiet(w);
        from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_O);
        QTest::keyClick(w.window, Qt::Key_O, Qt::ShiftModifier);
        for (const char *after : {"To Review · 4", "Accepted · 0", "Rejected · 0"}) {
            QTest::keyClick(w.window, Qt::Key_F);
            QTRY_COMPARE(heading->property("text").toString(), after);
        }
        QCOMPARE(w.bridge.selected(), -1);
        QTest::keyClick(w.window, Qt::Key_O);
        QTest::keyClick(w.window, Qt::Key_F);
        QTRY_COMPARE(heading->property("text").toString(), "All Findings · 4");
        QTRY_VERIFY(w.bridge.selected() >= 0);
        QTest::keyClick(w.window, Qt::Key_J);
        untilReviewQuiet(w);
        QCOMPARE(w.since(from),
                 (QStringList{"Play", "ClosePlayer", "SetFilter Pending", "SetFilter Accepted",
                              "SetFilter Rejected", "Play", "SetFilter All", "Move 1"}));
        QCOMPARE(w.decision(0), "To review");
        QCOMPARE(w.decision(1), "To review");
    }

    // In One by One, the message of a decision that moves review on, and of an undo, stays on the
    // status line while the video follows: the follow's open says neither that it opens nor that it
    // has, though the video moves to the finding review lands on, whose file the player is asked to
    // load; Show in Video's own open says that it has. On a fake mpv in the pane's place, which the
    // test answers as mpv would, and made first, as the window's end stops it. The decision is
    // taken back, so that the run is left as found.
    void aDecisionsOrAnUndosMessageStaysWhileTheVideoFollows() {
        FakeMpv fake;
        int reports = 0;
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        auto *mpv = qobject_cast<MpvItem *>(w.videoItem("video"));
        QObject *accept = w.find("accept");
        QVERIFY(mpv && accept);
        connect(&w.player, &PlayerPort::reported, this,
                [&reports](const subcheck_ffi::PlayerReport &) { ++reports; });
        w.player.attach(&fake);
        w.player.ready();
        QTest::keyClick(w.window, Qt::Key_2, Qt::ControlModifier);
        QTRY_VERIFY2(notInOneByOne(w).isEmpty(), qPrintable(notInOneByOne(w)));
        // The Open the player has been handed answered as mpv would, up to its load of the selected
        // finding's file, which then lands and is reported, and review given a moment to take the
        // report: what went otherwise, said; nothing once it did.
        const auto lands = [&w, &fake, &reports, mpv] {
            const int before = reports;
            if (!QTest::qWaitFor([&fake] { return fake.last() == "get path"; })) {
                return QStringLiteral("no Open asked of the player: %1").arg(fake.last());
            }
            const QString file =
                QString::fromStdString(w.bridge.findings()->at(w.bridge.selected())->file);
            if (const QString off = answeredUpToTheLoad(fake, w.player, file); !off.isEmpty()) {
                return off;
            }
            w.player.restarted();
            mpv->heard(QStringLiteral("vo-configured"), true);
            if (!QTest::qWaitFor([&reports, before] { return reports > before; })) {
                return QStringLiteral("the load of %1 was not reported").arg(file);
            }
            QTest::qWait(300);
            return QString();
        };

        QTest::keyClick(w.window, Qt::Key_O);
        QCOMPARE(w.last(), "Play");
        QCOMPARE(lands(), QString());
        QTRY_COMPARE(w.bridge.statusLine(), "Showing it, paused");

        QTRY_VERIFY(accept->property("enabled").toBool());
        qsizetype from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_A);
        QTRY_VERIFY2(w.bridge.statusLine().startsWith("Accepted "),
                     qPrintable(w.bridge.statusLine()));
        const QString decided = w.bridge.statusLine();
        QCOMPARE(lands(), QString());
        QCOMPARE(w.bridge.statusLine(), decided);
        QCOMPARE(w.since(from), (QStringList{"Accept", "Wake"}));
        QCOMPARE(w.bridge.selected(), 1);

        from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_U);
        QTRY_VERIFY2(w.bridge.statusLine().startsWith("Undone: "),
                     qPrintable(w.bridge.statusLine()));
        const QString undone = w.bridge.statusLine();
        QCOMPARE(lands(), QString());
        QCOMPARE(w.bridge.statusLine(), undone);
        QCOMPARE(w.since(from), (QStringList{"Undo", "Wake"}));
        QCOMPARE(w.bridge.selected(), 0);
        QCOMPARE(w.decision(0), "To review");

        QTest::keyClick(w.window, Qt::Key_O, Qt::ShiftModifier);
        QTRY_COMPARE(fake.last(), "get path");
        fake.answer(w.player, QString::fromStdString(w.bridge.findings()->at(0)->file));
        QCOMPARE(fake.last(), "stop");
        fake.answer(w.player);
        QTRY_COMPARE(w.bridge.statusLine(), "Video closed");
    }

    // In One by One under To Review, the last decision empties the list: review selects nothing,
    // the row under the line hides with the finding, and nothing is opened, though review asks to
    // be woken as the selection's moment goes. Both decisions are taken back, so that the run is
    // left as found.
    void theLastDecisionUnderToReviewOpensNothing() {
        // Declared before the window, whose bridge's handler writes it, so that it outlives it.
        std::vector<subcheck_ffi::Moment> opens;
        Shown w({media()});
        recordOpens(w, opens);
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QObject *heading = w.find("heading");
        QObject *accept = w.find("accept");
        QQuickItem *steps = w.item("steps");
        QVERIFY(heading && accept && steps);
        QTest::keyClick(w.window, Qt::Key_2, Qt::ControlModifier);
        QTRY_VERIFY(steps->isVisible());
        QTest::keyClick(w.window, Qt::Key_F);
        QTRY_COMPARE(heading->property("text").toString(), "To Review · 4");
        QTest::keyClick(w.window, Qt::Key_O);
        QCOMPARE(w.last(), "Play");
        QTRY_VERIFY(accept->property("enabled").toBool());
        qsizetype from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_A);
        const QString off = notSentAlone(w, from, {"Accept", "Wake"});
        QVERIFY2(off.isEmpty(), qPrintable(off));
        QCOMPARE(w.rows(), 1);
        QTRY_VERIFY(accept->property("enabled").toBool());
        untilReviewQuiet(w);
        const std::size_t opened = opens.size();
        from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_A);
        QTRY_COMPARE(w.rows(), 0);
        QTRY_VERIFY(!steps->isVisible());
        QCOMPARE(w.bridge.selected(), -1);
        QTRY_COMPARE(w.since(from), (QStringList{"Accept", "Wake"}));
        untilReviewQuiet(w);
        QCOMPARE(w.since(from), (QStringList{"Accept", "Wake"}));
        QCOMPARE(opens.size(), opened);

        QTest::keyClick(w.window, Qt::Key_U);
        QTRY_COMPARE(w.rows(), 1);
        QTest::keyClick(w.window, Qt::Key_U);
        QTRY_COMPARE(w.rows(), 2);
        for (const char *after : {"Accepted · 0", "Rejected · 0", "All Findings · 4"}) {
            QTest::keyClick(w.window, Qt::Key_F);
            QTRY_COMPARE(heading->property("text").toString(), after);
        }
        untilReviewQuiet(w);
        QTest::keyClick(w.window, Qt::Key_O, Qt::ShiftModifier);
        QCOMPARE(w.last(), "ClosePlayer");
        QTRY_COMPARE(w.decision(0), "To review");
        QCOMPARE(w.decision(1), "To review");
    }

    // In One by One the row under the line and the video above it stay put from one finding to the
    // next and back, at the platform's size of text and the largest, and once a finding is saved
    // with a wording of its own, whose block's label is the longer: the room under the video is
    // counted from what each block can hold, not from what it shows. The decision is undone, so
    // that the run is left as found.
    void theRowUnderTheLineAndTheVideoStayPutFromFindingToFinding_data() {
        QTest::addColumn<qreal>("points");
        QTest::newRow("the platform's size") << qreal(0);
        QTest::newRow("24 pt") << qreal(24);
    }
    void theRowUnderTheLineAndTheVideoStayPutFromFindingToFinding() {
        QFETCH(qreal, points);
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        if (points > 0) {
            w.settings.setDetailsTextSize(points);
        }
        QQuickItem *details = w.item("details");
        QQuickItem *steps = w.item("steps");
        QQuickItem *slot = w.item("videoSlot");
        QQuickItem *field = inEdit(w, "editField");
        QQuickItem *save = w.item("saveButton");
        QVERIFY(details && steps && slot && field && save);
        QTest::keyClick(w.window, Qt::Key_2, Qt::ControlModifier);
        QTRY_VERIFY(steps->isVisible());
        QTRY_VERIFY2(notInOneByOne(w).isEmpty(), qPrintable(notInOneByOne(w)));
        const auto sceneY = [steps] { return steps->mapToScene(QPointF(0, 0)).y(); };
        layOut(details);
        const qreal y = sceneY();
        const qreal tall = slot->height();
        // What has moved since, said; nothing while all is where it was.
        const auto moved = [&] {
            layOut(details);
            QStringList off;
            if (qAbs(sceneY() - y) > 0.5) {
                off << QStringLiteral("the row is at %1, was at %2").arg(sceneY()).arg(y);
            }
            if (qAbs(slot->height() - tall) > 0.5) {
                off << QStringLiteral("the video's place is %1 tall, was %2")
                           .arg(slot->height())
                           .arg(tall);
            }
            return off.join(QStringLiteral("; "));
        };
        const QString first = w.bridge.detail()->place();
        QTest::keyClick(w.window, Qt::Key_J);
        QTRY_VERIFY(w.bridge.detail()->place() != first);
        QVERIFY2(moved().isEmpty(), qPrintable(moved()));
        QTest::keyClick(w.window, Qt::Key_K);
        QTRY_COMPARE(w.bridge.detail()->place(), first);
        QVERIFY2(moved().isEmpty(), qPrintable(moved()));
        QTRY_VERIFY(w.find("edit")->property("enabled").toBool());
        QTest::keyClick(w.window, Qt::Key_E);
        QTRY_VERIFY(field->hasActiveFocus());
        typeIn(w, "x");
        QTRY_VERIFY(save->isVisible());
        w.click(save);
        QTRY_COMPARE(w.decision(0), "Accepted");
        QTRY_COMPARE(w.bridge.selected(), 1);
        QTest::keyClick(w.window, Qt::Key_K);
        QTRY_COMPARE(w.bridge.selected(), 0);
        QTRY_COMPARE(Shown::text(w.item("fixedBlock"), "blockLabel"), "+ With your wording");
        // Read before the undo, checked after, so that a failed check still leaves the run as
        // found.
        const QString off = moved();
        QTest::keyClick(w.window, Qt::Key_U);
        QTRY_COMPARE(w.decision(0), "To review");
        QVERIFY2(off.isEmpty(), qPrintable(off));
    }

    // In One by One the video leaves room under it for the row under the video, the finding's kind,
    // both blocks with their two lines and the row under the line, which then ends above the
    // details' sideways scroll bar; never taller than 16:9 at the panel's width, and never shorter
    // than the window's least size gives it, where the rest scrolls and the row under the video,
    // the video's control bar in it, stays whole in the panel. The room is counted exactly: beyond
    // what is laid out, it holds only what each block's label leaves of the lines it is counted at
    // and what the state's glyph shown leaves of the tallest of them.
    void oneByOnesVideoLeavesRoomForTheLineAndItsRow_data() {
        QTest::addColumn<qreal>("points");
        QTest::addColumn<int>("height");
        for (const auto &[name, points] : {std::pair{"the platform's size", 0.0},
                                           std::pair{"14 pt", 14.0}, std::pair{"24 pt", 24.0}}) {
            for (const int height : {800, 1000}) {
                QTest::addRow("%s, 1280x%d", name, height) << qreal(points) << height;
            }
        }
    }
    void oneByOnesVideoLeavesRoomForTheLineAndItsRow() {
        QFETCH(qreal, points);
        QFETCH(int, height);
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        if (points > 0) {
            w.settings.setWindowTextSize(points);
            w.settings.setDetailsTextSize(points);
        }
        QQuickItem *details = w.item("details");
        QQuickItem *decisions = w.item("decisions");
        QQuickItem *scroll = w.item("detailsScroll");
        QQuickItem *slot = w.item("videoSlot");
        QQuickItem *steps = w.item("steps");
        QQuickItem *now = w.item("nowBlock");
        QQuickItem *fixed = w.item("fixedBlock");
        QQuickItem *sideways = detailsBar(w, Qt::Horizontal);
        QVERIFY(details && decisions && scroll && slot && steps && now && fixed && sideways);
        w.window->resize(1280, height);
        QTest::keyClick(w.window, Qt::Key_2, Qt::ControlModifier);
        QTRY_VERIFY(steps->isVisible());
        detailsView(w)->setProperty("contentY", 0);
        QTRY_VERIFY2(notInOneByOne(w).isEmpty(), qPrintable(notInOneByOne(w)));
        layOut(details);
        const qreal whole = slot->width() * 9 / 16;
        const qreal least = details->property("videoLeastHeight").toReal();
        const qreal room = details->property("roomUnderVideo").toReal();
        const qreal left = details->height() - room;
        const QString sizes = QStringLiteral("the place %1 tall, 16:9 %2, the least %3, "
                                             "the panel %4 tall with room %5 under the video")
                                  .arg(slot->height())
                                  .arg(whole)
                                  .arg(least)
                                  .arg(details->height())
                                  .arg(room);
        QVERIFY2(qAbs(slot->height() - std::max(least, std::min(whole, left))) <= 1,
                 qPrintable(sizes));
        const auto sceneY = [](QQuickItem *of, qreal y) {
            return of->mapToScene(QPointF(0, y)).y();
        };
        const qreal foot = sceneY(steps, steps->height());
        const qreal barTop = sceneY(sideways, 0);
        if (left >= least) {
            QVERIFY2(
                inDetailsView(w, steps) && foot <= barTop + 0.5,
                qPrintable(QStringLiteral("the row ends at %1, the sideways bar starts at %2; %3")
                               .arg(foot)
                               .arg(barTop)
                               .arg(sizes)));
            QVERIFY2(slot->height() <= whole + 0.5, qPrintable(sizes));
        } else {
            QVERIFY2(qAbs(slot->height() - least) <= 1, qPrintable(sizes));
            const qreal top = decisions->mapToItem(details, QPointF(0, 0)).y();
            QVERIFY2(top >= -0.5 && top + decisions->height() <= details->height() + 0.5,
                     qPrintable(QStringLiteral("the row under the video at %1, %2 tall; %3")
                                    .arg(top)
                                    .arg(decisions->height())
                                    .arg(sizes)));
        }
        // How much more room a block is counted than it takes, and the kind's row, counted as tall
        // as the tallest of the state's glyphs, which a font can lack and draw from a taller
        // fallback, and as the badge.
        const auto spare = [](QQuickItem *block) {
            return block->property("leastHeight").toReal() - block->height();
        };
        const qreal kindSpare = std::max(w.item("detailKind")->parentItem()->implicitHeight(),
                                         w.item("stateGlyphs")->implicitHeight()) -
                                w.item("kindRow")->height();
        const qreal slack = spare(now) + spare(fixed) + kindSpare;
        const qreal beyond = room - (foot - sceneY(decisions, 0)) -
                             scroll->property("bottomPadding").toReal() - sideways->height();
        QVERIFY2(qAbs(beyond - slack) <= 1,
                 qPrintable(QStringLiteral("the room holds %1 beyond what is laid out; the blocks "
                                           "are counted %2 and %3 more than they take, the kind's "
                                           "row %4")
                                .arg(beyond)
                                .arg(spare(now))
                                .arg(spare(fixed))
                                .arg(kindSpare)));
        if (points == 0) {
            QVERIFY2(qAbs(spare(now)) < 0.5 && qAbs(spare(fixed)) < 0.5,
                     qPrintable(QStringLiteral("the blocks are counted %1 and %2 more than they "
                                               "take")
                                    .arg(spare(now))
                                    .arg(spare(fixed))));
            QVERIFY2(slot->height() > least, qPrintable(sizes));
        }
        if (slot->height() > least + 0.5 && slot->height() < whole - 0.5) {
            QVERIFY2(qAbs(barTop - foot - slack) <= 1,
                     qPrintable(QStringLiteral("the row ends at %1, the sideways bar starts at %2, "
                                               "the room counted %3 more than is laid out; %4")
                                    .arg(foot)
                                    .arg(barTop)
                                    .arg(slack)
                                    .arg(sizes)));
        }
    }

    // At the window's least size One by One shows what List does there: the row under the video
    // whole and the first line of what is in the subtitles now, at One by One's larger line, under
    // the video at its least height, at each size of the window's text with the details' at the
    // largest. Its least width is List's, so that a switch never resizes the window; its least
    // height no less than List's, as its first line is the larger.
    void oneByOnesLeastSizeShowsTheDecisionsAndTheFirstLine_data() {
        QTest::addColumn<qreal>("points");
        QTest::newRow("the platform's size") << qreal(0);
        QTest::newRow("14 pt") << qreal(14);
        QTest::newRow("18 pt") << qreal(18);
        QTest::newRow("24 pt") << qreal(24);
    }
    void oneByOnesLeastSizeShowsTheDecisionsAndTheFirstLine() {
        QFETCH(qreal, points);
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        if (points > 0) {
            w.settings.setWindowTextSize(points);
        }
        w.settings.setDetailsTextSize(24);
        QQuickItem *details = w.item("details");
        QQuickItem *slot = w.item("videoSlot");
        QQuickItem *steps = w.item("steps");
        QVERIFY(details && slot && steps);
        toTheLeastWidth(w);
        if (QTest::currentTestFailed()) {
            return;
        }
        QTRY_VERIFY2(offAtTheLeast(w).isEmpty(), qPrintable(offAtTheLeast(w)));
        const int leastWidth = w.window->minimumWidth();
        const int leastHeight = w.window->minimumHeight();
        QTest::keyClick(w.window, Qt::Key_2, Qt::ControlModifier);
        QTRY_VERIFY(steps->isVisible());
        QTRY_VERIFY2(notInOneByOne(w).isEmpty(), qPrintable(notInOneByOne(w)));
        QTRY_VERIFY2(offAtTheLeast(w).isEmpty(), qPrintable(offAtTheLeast(w)));
        QCOMPARE(w.window->minimumWidth(), leastWidth);
        QVERIFY2(w.window->minimumHeight() >= leastHeight,
                 qPrintable(QStringLiteral("One by One's least height %1, List's %2")
                                .arg(w.window->minimumHeight())
                                .arg(leastHeight)));
        const qreal least = details->property("videoLeastHeight").toReal();
        QVERIFY2(qAbs(slot->height() - least) <= 1,
                 qPrintable(QStringLiteral("the video's place is %1 tall, its least %2")
                                .arg(slot->height())
                                .arg(least)));
    }

    // The details panel's least width keeps One by One's row under the line whole, in List too, so
    // that a switch never widens the window: ‹ Previous, room for the widest count it keeps and
    // Next ›, with the column's margins, the view's upright scroll bar and its frame, at each size
    // of the window's text, which the row takes. At the panel's least, the last of six lines
    // selected, each part is at least its own width, left to right, none over another or the bar's
    // place. The rows opened are closed again, so that the run is left as found.
    void theDetailsLeastWidthKeepsTheRowUnderTheLineWhole_data() {
        QTest::addColumn<qreal>("points");
        QTest::newRow("the platform's size") << qreal(0);
        QTest::newRow("14 pt") << qreal(14);
        QTest::newRow("18 pt") << qreal(18);
        QTest::newRow("24 pt") << qreal(24);
    }
    void theDetailsLeastWidthKeepsTheRowUnderTheLineWhole() {
        QFETCH(qreal, points);
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        if (points > 0) {
            w.settings.setWindowTextSize(points);
        }
        QQuickItem *details = w.item("details");
        QQuickItem *scroll = w.item("detailsScroll");
        QQuickItem *steps = w.item("steps");
        QQuickItem *previous = w.item("previousButton");
        QQuickItem *position = w.item("position");
        QQuickItem *next = w.item("nextButton");
        QQuickItem *upright = detailsBar(w, Qt::Vertical);
        QVERIFY(details && scroll && steps && previous && position && next && upright);
        const auto room = [steps, scroll, upright] {
            return steps->property("leastWidth").toReal() + 16 + upright->width() +
                   scroll->property("framePadding").toReal();
        };
        QTRY_VERIFY2(details->property("leastWidth").toReal() >= room() - 0.5,
                     qPrintable(QStringLiteral("the panel's least is %1, the row needs %2")
                                    .arg(details->property("leastWidth").toReal())
                                    .arg(room())));
        QTest::keyClick(w.window, Qt::Key_2, Qt::ControlModifier);
        toTheLeastWidth(w);
        if (QTest::currentTestFailed()) {
            return;
        }
        detailsToTheirLeast(w);
        if (QTest::currentTestFailed()) {
            return;
        }
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.rows(), 4);
        QTest::keyClick(w.window, Qt::Key_End);
        QTRY_COMPARE(w.bridge.selected(), 3);
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.rows(), 6);
        QTest::keyClick(w.window, Qt::Key_End);
        QTRY_COMPARE(position->property("text").toString(), "6 of 6");
        layOut(details);
        const auto left = [](QQuickItem *of) { return of->mapToScene(QPointF(0, 0)).x(); };
        const auto right = [&left](QQuickItem *of) { return left(of) + of->width(); };
        QStringList off;
        for (QQuickItem *part : {previous, position, next}) {
            if (part->width() < part->implicitWidth() - 0.5) {
                off << QStringLiteral("%1 is %2 wide of %3")
                           .arg(part->objectName())
                           .arg(part->width())
                           .arg(part->implicitWidth());
            }
        }
        if (left(previous) < left(details) - 0.5 || right(previous) > left(position) + 0.5 ||
            right(position) > left(next) + 0.5 ||
            right(next) > right(details) - upright->width() + 0.5) {
            off << QStringLiteral("‹ Previous %1 to %2, the count %3 to %4, Next › %5 to %6 in a "
                                  "panel %7 to %8 with a bar %9 wide")
                       .arg(left(previous))
                       .arg(right(previous))
                       .arg(left(position))
                       .arg(right(position))
                       .arg(left(next))
                       .arg(right(next))
                       .arg(left(details))
                       .arg(right(details))
                       .arg(upright->width());
        }
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.rows(), 4);
        QTest::keyClick(w.window, Qt::Key_Home);
        QTRY_COMPARE(w.bridge.selected(), 0);
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.rows(), 2);
        QVERIFY2(off.isEmpty(), qPrintable(off.join(QStringLiteral("; "))));
    }

    // In One by One, Pop Out takes the video out as in List: its place goes and the row under the
    // video is the panel's first, the row under the line still there; the pop-out's keys are the
    // window's, J, Ctrl+1 and Ctrl+2 among them, a switch leaving the video out; and Ctrl+W typed
    // in it puts the same window, with the same video, back in its place.
    void popOutAndPopInInOneByOne() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        const QPointer<QQuickWindow> video = w.videoWindow();
        const QPointer<QQuickItem> mpv = w.videoItem("video");
        auto *container = qobject_cast<QQuickItem *>(w.find("videoContainer"));
        QQuickItem *slot = w.item("videoSlot");
        QQuickItem *details = w.item("details");
        QQuickItem *decisions = w.item("decisions");
        QQuickItem *steps = w.item("steps");
        QObject *popOut = w.find("popOutVideo");
        QVERIFY(video && mpv && container && slot && details && decisions && steps && popOut);
        QTest::keyClick(w.window, Qt::Key_2, Qt::ControlModifier);
        QTRY_VERIFY(steps->isVisible());
        QVERIFY(QMetaObject::invokeMethod(popOut, "trigger"));
        QCOMPARE(container->property("window").value<QWindow *>(), nullptr);
        QTRY_VERIFY(!slot->isVisible());
        const auto top = [details, decisions] {
            return decisions->mapToItem(details, QPointF(0, 0)).y();
        };
        QTRY_VERIFY2(qAbs(top()) < 0.5, qPrintable(QString::number(top())));
        QVERIFY(steps->isVisible());
        video->requestActivate();
        QVERIFY(QTest::qWaitForWindowActive(video));
        const qsizetype from = w.bridge.sent.size();
        QTest::keyClick(video, Qt::Key_J);
        QCOMPARE(w.since(from), QStringList{"Move 1"});
        QTest::keyClick(video, Qt::Key_1, Qt::ControlModifier);
        QCOMPARE(w.settings.layout(), "list");
        QVERIFY(w.window->property("videoOut").toBool());
        QTest::keyClick(video, Qt::Key_2, Qt::ControlModifier);
        QCOMPARE(w.settings.layout(), "oneByOne");
        QVERIFY(w.window->property("videoOut").toBool());
        QTest::keyClick(video, Qt::Key_W, Qt::ControlModifier);
        QVERIFY(video && mpv);
        QCOMPARE(container->property("window").value<QWindow *>(), video.data());
        QTRY_VERIFY(slot->isVisible());
        QTRY_VERIFY2(w.videoNotLaidOut().isEmpty(), qPrintable(w.videoNotLaidOut()));
        QCOMPARE(w.videoItem("video"), mpv.data());
    }

    // The video's control bar and the decisions share one line wherever the details panel holds the
    // bar's three groups end to end, the row's gap and the decisions at their widest, whichever
    // pair shows, as the two are one width. At that width the row is one line, and an edit leaves
    // its lines, its height and the decisions' left edge as they were, the bar ending within a
    // pixel of the gap before either pair; a pixel narrower it is two, before, during and after an
    // edit. On one line the shorter of the bar and the decisions stands on a whole pixel, at a size
    // where the two differ in height by an odd number of pixels too. In One by One the line the row
    // gives back goes to the video, where the window's height holds the video between its least and
    // 16:9.
    void theBarAndTheDecisionsShareALineWhereBothFit_data() {
        QTest::addColumn<qreal>("points");
        // The sizes whose one line fits a window no wider than the screen, in One by One, in every
        // font this suite meets.
        QTest::newRow("the platform's size") << qreal(0);
        QTest::newRow("14 pt") << qreal(14);
        QTest::newRow("18 pt") << qreal(18);
        // -1: the first size from the least up to 18 pt at which the bar on one line and the
        // decisions differ in height by an odd number of pixels, read from them, as no size gives
        // that in every font; 18 pt where none does, and the platform's size where the least is
        // above 18 pt.
        QTest::newRow("an odd difference in height") << qreal(-1);
    }
    void theBarAndTheDecisionsShareALineWhereBothFit() {
        QFETCH(qreal, points);
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        if (points > 0) {
            w.settings.setWindowTextSize(points);
        }
        QQuickItem *details = w.item("details");
        QQuickItem *decisions = w.item("decisions");
        QQuickItem *slot = w.item("videoSlot");
        QQuickItem *rowBar = w.item("rowBar");
        QQuickItem *field = inEdit(w, "editField");
        QQuickItem *reject = w.item("rejectButton");
        QQuickItem *accept = w.item("acceptButton");
        QQuickItem *cancel = w.item("cancelButton");
        QQuickItem *save = w.item("saveButton");
        QVERIFY(details && decisions && slot && rowBar && field);
        QVERIFY(reject && accept && cancel && save);
        QQuickItem *decisionRow = Shown::item(decisions, "decisionRow");
        QQuickItem *flow = rowBar->property("contentItem").value<QQuickItem *>();
        const QList<QQuickItem *> groups = flow ? flow->childItems() : QList<QQuickItem *>();
        QQuickItem *popButton = Shown::item(rowBar, "popButton");
        QVERIFY(decisionRow && !groups.isEmpty() && popButton);
        QQuickItem *popGroup = groups.last();
        // Whether the row's buttons have taken the window's size of text, which they take at once;
        // its groups are as wide and as tall as they are at it only once laid out.
        const auto atTheSize = [&w, popButton, save] {
            const qreal points = w.settings.windowTextSize();
            return popButton->property("font").value<QFont>().pointSizeF() == points &&
                   save->property("font").value<QFont>().pointSizeF() == points;
        };
        if (points < 0) {
            // Whether the bar on one line, as tall as its tallest group as it has no paddings in
            // the row, and the decisions differ in height by an odd number of pixels, so that the
            // shorter, centred on the line, would stand on a half pixel.
            const auto theSizeWanted = [&groups, decisionRow] {
                qreal bar = 0;
                for (QQuickItem *group : groups) {
                    bar = qMax(bar, group->implicitHeight());
                }
                const qreal half = (bar - decisionRow->implicitHeight()) / 2;
                return qAbs(half - std::round(half)) > 0.01;
            };
            // The search's last size, in half points: the largest of the rows above.
            constexpr int lastHalves = 36;
            const int firstHalves = w.settings.leastHalfPoints();
            bool found = false;
            for (int halves = firstHalves; halves <= lastHalves; ++halves) {
                w.settings.setWindowTextSize(halves / 2.0);
                QTRY_VERIFY(atTheSize());
                layOut(details);
                if (theSizeWanted()) {
                    found = true;
                    break;
                }
            }
            // Said, so that a by-hand or verbose run in a font with no such size shows that the
            // row never met a half pixel, rather than that it met one and passed; ctest prints
            // nothing of a test that passes.
            if (!found) {
                const QFont font = popButton->property("font").value<QFont>();
                const QString said =
                    firstHalves > lastHalves
                        ? QStringLiteral("no search: the least size, %1 pt, is above %2 pt")
                              .arg(firstHalves / 2.0)
                              .arg(lastHalves / 2.0)
                        : QStringLiteral("no size from %1 pt to %2 pt gives an odd "
                                         "difference in %3")
                              .arg(firstHalves / 2.0)
                              .arg(lastHalves / 2.0)
                              .arg(QFontInfo(font).family());
                qInfo("%s; the row checks whole-pixel tops at %g pt", qPrintable(said),
                      w.settings.windowTextSize());
            }
        }
        QTest::keyClick(w.window, Qt::Key_2, Qt::ControlModifier);
        QTRY_VERIFY2(notInOneByOne(w).isEmpty(), qPrintable(notInOneByOne(w)));
        QTRY_VERIFY(atTheSize());
        layOut(details);
        const auto wide = [](QQuickItem *of) { return std::ceil(of->implicitWidth()); };
        const auto left = [](QQuickItem *of) { return of->mapToScene(QPointF()).x(); };
        const auto right = [&left](QQuickItem *of) { return left(of) + of->width(); };
        const auto oneLine = [decisions] { return decisions->property("oneLine").toBool(); };
        // What the row is, for a wait that ends without it laid out on the lines asked.
        const auto said = [&w, decisions, &oneLine] {
            return QStringLiteral("the row is %1 wide and %2 tall, on %3, where one line takes "
                                  "%4; %5")
                .arg(decisions->width())
                .arg(decisions->height())
                .arg(oneLine() ? "one line" : "two lines")
                .arg(decisions->property("oneLineWidth").toReal())
                .arg(rowNotLaidOut(w));
        };
        const int need = qCeil(decisions->property("oneLineWidth").toReal());
        const qreal gap = decisions->property("gap").toReal();
        QVERIFY2(need > 0 && gap > 0, qPrintable(said()));
        // The two pairs are one width, so that an edit's swap of one for the other moves no edge.
        // With either shown the decisions are at their widest, and the bar ends within a pixel of
        // the gap before them: the need holds no pixel it could do without.
        QCOMPARE(wide(cancel) + wide(save), wide(reject) + wide(accept));
        // What keeps the bar from ending within a pixel of the gap before the decisions, said.
        const auto offTheGap = [&] {
            const qreal between = left(decisionRow) - right(popGroup);
            return between >= gap - 0.5 && between < gap + 1.5
                       ? QString()
                       : QStringLiteral("the bar ends %1 before the decisions, the gap %2")
                             .arg(between)
                             .arg(gap);
        };

        detailsToWidth(w, need);
        if (QTest::currentTestFailed()) {
            return;
        }
        QTRY_VERIFY2(rowNotLaidOut(w).isEmpty() && oneLine(), qPrintable(said()));
        QCOMPARE(qCeil(decisions->property("oneLineWidth").toReal()), need);
        // The window's height moved so that the video lies midway between its least and 16:9: where
        // that is further from each than the row's second line is tall, neither bound holds the
        // video as the row gives its line back or takes it.
        const qreal least = details->property("videoLeastHeight").toReal();
        const qreal midway = (least + slot->width() * 9 / 16) / 2;
        const qreal under = details->height() - details->property("roomUnderVideo").toReal();
        w.window->resize(w.window->width(), w.window->height() + qRound(midway - under));
        QTRY_VERIFY2(qAbs(slot->height() - midway) <= 1 && w.videoNotLaidOut().isEmpty(),
                     qPrintable(QStringLiteral("the place is %1 tall, midway %2, in a window %3 "
                                               "tall; %4")
                                    .arg(slot->height())
                                    .arg(midway)
                                    .arg(w.window->height())
                                    .arg(w.videoNotLaidOut())));
        QTRY_VERIFY2(rowNotLaidOut(w).isEmpty() && oneLine(), qPrintable(said()));
        const qreal rowOne = decisions->height();
        const qreal slotOne = slot->height();
        const qreal wholeOne = slot->width() * 9 / 16;
        // The height the row counts for a width is the one it is laid out at there, on one line
        // as on two.
        const auto counted = [decisions, details] {
            qreal height = 0;
            QMetaObject::invokeMethod(decisions, "heightAt", Q_RETURN_ARG(qreal, height),
                                      Q_ARG(qreal, details->width()));
            return height;
        };
        QVERIFY2(qAbs(counted() - rowOne) <= 0.5,
                 qPrintable(QStringLiteral("counted %1, laid out %2").arg(counted()).arg(rowOne)));
        QVERIFY2(offTheGap().isEmpty(), qPrintable(offTheGap()));
        const qreal pairLeft = left(reject);

        // An edit at the need: still one line and as tall, Cancel and the edit's Accept whole,
        // Cancel where Reject was.
        QTRY_VERIFY(w.find("edit")->property("enabled").toBool());
        QTest::keyClick(w.window, Qt::Key_E);
        QTRY_VERIFY(field->hasActiveFocus());
        QTRY_VERIFY2(rowNotLaidOut(w).isEmpty() && cancel->isVisible() && save->isVisible(),
                     qPrintable(said()));
        QVERIFY2(oneLine() && qAbs(decisions->height() - rowOne) < 0.5, qPrintable(said()));
        QVERIFY2(offTheGap().isEmpty(), qPrintable(offTheGap()));
        QVERIFY2(qAbs(left(cancel) - pairLeft) < 0.5,
                 qPrintable(QStringLiteral("Cancel starts at %1, Reject did at %2")
                                .arg(left(cancel))
                                .arg(pairLeft)));
        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(!w.bridge.editing());

        // A pixel short of it: two lines, and the video shorter by the line the row takes.
        detailsToWidth(w, need - 1);
        if (QTest::currentTestFailed()) {
            return;
        }
        QTRY_VERIFY2(rowNotLaidOut(w).isEmpty() && w.videoNotLaidOut().isEmpty() && !oneLine(),
                     qPrintable(said()));
        const qreal rowTwo = decisions->height();
        QVERIFY2(rowTwo > rowOne, qPrintable(said()));
        QVERIFY2(qAbs(counted() - rowTwo) <= 0.5,
                 qPrintable(QStringLiteral("counted %1, laid out %2").arg(counted()).arg(rowTwo)));
        const qreal wholeTwo = slot->width() * 9 / 16;
        const QString places = QStringLiteral("the place %1 tall on one line and %2 on two, its "
                                              "least %3, 16:9 %4 and %5; the row %6 and %7 tall")
                                   .arg(slotOne)
                                   .arg(slot->height())
                                   .arg(least)
                                   .arg(wholeOne)
                                   .arg(wholeTwo)
                                   .arg(rowOne)
                                   .arg(rowTwo);
        QVERIFY2(slotOne > least && slotOne < wholeOne, qPrintable(places));
        // Where the video midway is more than the row's second line above its least, and a pixel
        // more, as the heights it is read from are rounded, it gives the row that line and stays
        // off both bounds; elsewhere, as where the one-line need is little wider than the panel's
        // least, it gives what it has down to its least, said.
        const qreal given = slotOne - (rowTwo - rowOne);
        if (given > least + 1) {
            QVERIFY2(slot->height() > least && slot->height() < wholeTwo, qPrintable(places));
            QVERIFY2(qAbs((slotOne - slot->height()) - (rowTwo - rowOne)) <= 1, qPrintable(places));
        } else {
            qInfo("the video midway is no more than the row's second line above its least at %g pt",
                  w.settings.windowTextSize());
            QVERIFY2(slot->height() >= least - 0.5 && slot->height() <= std::max(least, given) + 1,
                     qPrintable(places));
        }
        // An edit there: still two lines and as tall.
        QTest::keyClick(w.window, Qt::Key_E);
        QTRY_VERIFY(field->hasActiveFocus());
        QTRY_VERIFY2(rowNotLaidOut(w).isEmpty() && cancel->isVisible() && save->isVisible(),
                     qPrintable(said()));
        QVERIFY2(!oneLine() && qAbs(decisions->height() - rowTwo) < 0.5, qPrintable(said()));
        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(!w.bridge.editing());
        QTRY_VERIFY2(rowNotLaidOut(w).isEmpty() && reject->isVisible() && accept->isVisible(),
                     qPrintable(said()));
        QVERIFY2(!oneLine() && qAbs(decisions->height() - rowTwo) < 0.5, qPrintable(said()));

        // Back at the need: one line, the row and the video as tall as they were on one.
        detailsToWidth(w, need);
        if (QTest::currentTestFailed()) {
            return;
        }
        QTRY_VERIFY2(rowNotLaidOut(w).isEmpty() && w.videoNotLaidOut().isEmpty() && oneLine(),
                     qPrintable(said()));
        QVERIFY2(qAbs(decisions->height() - rowOne) <= 1 && qAbs(slot->height() - slotOne) <= 1,
                 qPrintable(QStringLiteral("the row is %1 tall and the place %2, where they were "
                                           "%3 and %4")
                                .arg(decisions->height())
                                .arg(slot->height())
                                .arg(rowOne)
                                .arg(slotOne)));
    }

    // A resize across the width where the row goes from one line to two, and back, while an edit
    // is open leaves the edit as it was: open, its field with the keys and its words, Cancel and
    // the edit's Accept shown; and moves no decision sideways, the edit's Accept ending as far from
    // the panel's right as Accept did before the edit, and Undo where it was.
    void aResizeAcrossTheLineKeepsAnOpenEditAndTheDecisionsRightEdge() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *details = w.item("details");
        QQuickItem *decisions = w.item("decisions");
        QQuickItem *field = inEdit(w, "editField");
        QQuickItem *accept = w.item("acceptButton");
        QQuickItem *cancel = w.item("cancelButton");
        QQuickItem *save = w.item("saveButton");
        QQuickItem *undo = w.item("undoButton");
        QVERIFY(details && decisions && field && accept && cancel && save && undo);
        QTest::keyClick(w.window, Qt::Key_2, Qt::ControlModifier);
        QTRY_VERIFY2(notInOneByOne(w).isEmpty(), qPrintable(notInOneByOne(w)));
        const int need = qCeil(decisions->property("oneLineWidth").toReal());
        detailsToWidth(w, need);
        if (QTest::currentTestFailed()) {
            return;
        }
        QTRY_VERIFY2(rowNotLaidOut(w).isEmpty(), qPrintable(rowNotLaidOut(w)));
        // How far from the panel's right edge `of`'s left edge is, and its right.
        const auto leftFromRight = [details](QQuickItem *of) {
            return details->width() - of->mapToItem(details, QPointF()).x();
        };
        const auto rightFromRight = [&leftFromRight](QQuickItem *of) {
            return leftFromRight(of) - of->width();
        };
        const qreal acceptFromRight = rightFromRight(accept);
        const qreal undoFromRight = leftFromRight(undo);
        QTRY_VERIFY(w.find("edit")->property("enabled").toBool());
        const qsizetype from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_E);
        QTRY_VERIFY(field->hasActiveFocus());
        typeIn(w, "x");
        for (const int width : {need - 1, need, need - 1}) {
            detailsToWidth(w, width);
            if (QTest::currentTestFailed()) {
                return;
            }
            QTRY_VERIFY2(rowNotLaidOut(w).isEmpty(), qPrintable(rowNotLaidOut(w)));
            QCOMPARE(decisions->property("oneLine").toBool(), width >= need);
            QVERIFY(w.bridge.editing());
            QVERIFY(field->hasActiveFocus());
            QVERIFY(cancel->isVisible() && save->isVisible());
            QVERIFY2(qAbs(rightFromRight(save) - acceptFromRight) < 0.5 &&
                         qAbs(leftFromRight(undo) - undoFromRight) < 0.5,
                     qPrintable(QStringLiteral("at %1 wide the edit's Accept ends %2 from the "
                                               "panel's right, where Accept ended %3, and Undo "
                                               "starts %4 from it, where it started %5")
                                    .arg(width)
                                    .arg(rightFromRight(save))
                                    .arg(acceptFromRight)
                                    .arg(leftFromRight(undo))
                                    .arg(undoFromRight)));
        }
        typeIn(w, "y");
        QVERIFY(field->property("text").toString().endsWith("xy"));
        QTRY_VERIFY(w.since(from) == QStringList{"Edit"});
        QTest::keyClick(w.window, Qt::Key_Escape);
        QCOMPARE(w.since(from), (QStringList{"Edit", "CancelEdit"}));
    }

    // A switch of view lays the row out for the width the panel has in the view it goes to: two
    // lines in List's panel, which is short of the one-line need, and one in One by One where the
    // panel holds it, as it does in a window as large as the screen; an open edit keeping its
    // field and the keys through each switch.
    void aViewSwitchLaysTheRowOutForItsWidth_data() {
        QTest::addColumn<QSize>("size");
        QTest::newRow("1280x800") << QSize(1280, 800);
        QTest::newRow("1920x1080") << QSize(1920, 1080);
    }
    void aViewSwitchLaysTheRowOutForItsWidth() {
        QFETCH(QSize, size);
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *details = w.item("details");
        QQuickItem *decisions = w.item("decisions");
        QQuickItem *field = inEdit(w, "editField");
        QVERIFY(details && decisions && field);
        const auto oneLine = [decisions] { return decisions->property("oneLine").toBool(); };
        const auto need = [decisions] { return decisions->property("oneLineWidth").toReal(); };
        // The panel against the need, for a check that fails.
        const auto widths = [details, &need] {
            return QStringLiteral("the panel is %1 wide, where one line takes %2")
                .arg(details->width())
                .arg(need());
        };
        w.window->resize(size);
        QTRY_VERIFY2(w.window->size() == size && w.videoNotLaidOut().isEmpty() &&
                         rowNotLaidOut(w).isEmpty(),
                     qPrintable(QStringLiteral("the window is %1 wide and %2 tall; %3; %4")
                                    .arg(w.window->width())
                                    .arg(w.window->height())
                                    .arg(w.videoNotLaidOut(), rowNotLaidOut(w))));
        const qreal inList = details->width();
        QVERIFY2(inList < need(), qPrintable(widths()));
        QVERIFY(!oneLine());
        // Laid out in One by One at the window's width, and in List with the panel as wide as it
        // was there.
        const auto laidOut = [&w, details, inList](bool oneByOne) {
            const QString view = oneByOne ? notInOneByOne(w)
                                 : qAbs(details->width() - inList) < 0.5
                                     ? w.videoNotLaidOut()
                                     : QStringLiteral("the panel is %1 wide, in List %2")
                                           .arg(details->width())
                                           .arg(inList);
            const QString row = rowNotLaidOut(w);
            return view.isEmpty() ? row : row.isEmpty() ? view : view + "; " + row;
        };

        QTest::keyClick(w.window, Qt::Key_2, Qt::ControlModifier);
        QTRY_VERIFY2(laidOut(true).isEmpty(), qPrintable(laidOut(true)));
        if (size.width() == 1920) {
            QVERIFY2(details->width() >= need(), qPrintable(widths()));
            QVERIFY(oneLine());
        }
        const bool oneLineInOneByOne = oneLine();
        QTRY_VERIFY(w.find("edit")->property("enabled").toBool());
        const qsizetype from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_E);
        QTRY_VERIFY(field->hasActiveFocus());
        QTRY_VERIFY2(laidOut(true).isEmpty(), qPrintable(laidOut(true)));
        QCOMPARE(oneLine(), oneLineInOneByOne);

        QTest::keyClick(w.window, Qt::Key_1, Qt::ControlModifier);
        QTRY_VERIFY2(laidOut(false).isEmpty(), qPrintable(laidOut(false)));
        QVERIFY(!oneLine());
        QVERIFY(field->hasActiveFocus());

        QTest::keyClick(w.window, Qt::Key_2, Qt::ControlModifier);
        QTRY_VERIFY2(laidOut(true).isEmpty(), qPrintable(laidOut(true)));
        QCOMPARE(oneLine(), oneLineInOneByOne);
        QVERIFY(field->hasActiveFocus());
        QTRY_VERIFY(w.since(from) == QStringList{"Edit"});
        QTest::keyClick(w.window, Qt::Key_Escape);
        QCOMPARE(w.since(from), (QStringList{"Edit", "CancelEdit"}));
    }

    // Pop Out and Pop In where the row is one line move only the bar: out, the row holds the
    // decisions alone, at the panel's top and as tall as they are, their right edge and Undo where
    // they were, and the pop-out's own bar shows; back in, the row is the one line it was, the
    // decisions still where they were.
    void popOutAndPopInAtOneLineMoveOnlyTheBar() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *details = w.item("details");
        QQuickItem *decisions = w.item("decisions");
        QQuickItem *rowBar = w.item("rowBar");
        QQuickItem *undo = w.item("undoButton");
        QObject *popOut = w.find("popOutVideo");
        QVERIFY(details && decisions && rowBar && undo && popOut);
        QQuickItem *decisionRow = Shown::item(decisions, "decisionRow");
        QVERIFY(decisionRow);
        QTest::keyClick(w.window, Qt::Key_2, Qt::ControlModifier);
        QTRY_VERIFY2(notInOneByOne(w).isEmpty(), qPrintable(notInOneByOne(w)));
        detailsToWidth(w, qCeil(decisions->property("oneLineWidth").toReal()));
        if (QTest::currentTestFailed()) {
            return;
        }
        const auto oneLine = [decisions] { return decisions->property("oneLine").toBool(); };
        QTRY_VERIFY2(rowNotLaidOut(w).isEmpty() && oneLine(), qPrintable(rowNotLaidOut(w)));
        const auto left = [details](QQuickItem *of) {
            return of->mapToItem(details, QPointF()).x();
        };
        const auto top = [details, decisions] {
            return decisions->mapToItem(details, QPointF()).y();
        };
        const qreal rowRight = left(decisionRow) + decisionRow->width();
        const qreal undoLeft = left(undo);
        const qreal rowOne = decisions->height();
        // Where the decisions are now against where they were on the one line, said where either
        // moved; nothing where neither did.
        const auto moved = [&] {
            const qreal nowRight = left(decisionRow) + decisionRow->width();
            return qAbs(nowRight - rowRight) < 0.5 && qAbs(left(undo) - undoLeft) < 0.5
                       ? QString()
                       : QStringLiteral("the decisions end at %1 and Undo starts at %2, where "
                                        "they were at %3 and %4")
                             .arg(nowRight)
                             .arg(left(undo))
                             .arg(rowRight)
                             .arg(undoLeft);
        };

        QVERIFY(QMetaObject::invokeMethod(popOut, "trigger"));
        QTRY_VERIFY(!rowBar->isVisible());
        QTRY_VERIFY2(
            rowNotLaidOut(w).isEmpty() && qAbs(top()) < 0.5,
            qPrintable(QStringLiteral("the row is at %1; %2").arg(top()).arg(rowNotLaidOut(w))));
        QVERIFY2(moved().isEmpty(), qPrintable(moved()));
        const qreal alone = decisionRow->height() + decisions->property("topPadding").toReal() +
                            decisions->property("bottomPadding").toReal();
        QVERIFY2(qAbs(decisions->height() - alone) < 0.5,
                 qPrintable(QStringLiteral("the row is %1 tall, the decisions in its paddings %2")
                                .arg(decisions->height())
                                .arg(alone)));
        QVERIFY(w.videoItem("controlBar")->isVisible());

        QVERIFY(QMetaObject::invokeMethod(popOut, "trigger"));
        QTRY_VERIFY(rowBar->isVisible());
        QTRY_VERIFY2(rowNotLaidOut(w).isEmpty() && w.videoNotLaidOut().isEmpty() && oneLine() &&
                         qAbs(decisions->height() - rowOne) < 0.5,
                     qPrintable(QStringLiteral("the row is %1 tall, on one line %2; %3; %4")
                                    .arg(decisions->height())
                                    .arg(rowOne)
                                    .arg(rowNotLaidOut(w), w.videoNotLaidOut())));
        QVERIFY2(moved().isEmpty(), qPrintable(moved()));
    }

    // A drag of one column's edge at a narrow window keeps that column's width and leaves the
    // other's as the person last chose it, though the window squeezes it for now: widened again,
    // each column has its own.
    void aDragAtANarrowWindowLeavesTheOtherColumnsKeptWidth() {
        for (const bool bySidebar : {true, false}) {
            Shown w({media()});
            QVERIFY(w.start());
            QTRY_COMPARE(w.rows(), 2);
            QQuickItem *sidebar = w.item("sidebar");
            QQuickItem *list = w.item("findings");
            QQuickItem *details = w.item("details");
            QVERIFY(sidebar && list && details);
            QTRY_COMPARE(qRound(details->width()), 480);
            // The list gives way first, then the details panel, then the sidebar: at 800 the
            // sidebar is squeezed only once the details panel is at its least width, which leaves
            // no room for the details drag. At 830 the details panel is squeezed but has room to
            // give.
            w.window->resize(bySidebar ? 800 : 830, 800);
            QTRY_COMPARE(qRound(list->width()), 260);
            QTRY_VERIFY(bySidebar ? sidebar->width() < 220 : qRound(sidebar->width()) == 220);
            QTRY_VERIFY(details->width() < 480);
            if (bySidebar) {
                const int dragged = qRound(sidebar->width()) - 10;
                w.drag(sidebar, list, -10);
                QTRY_COMPARE(qRound(sidebar->width()), dragged);
                QCOMPARE(w.settings.sidebarWidth(), dragged);
                QCOMPARE(w.settings.detailsWidth(), 480);
                w.window->resize(1280, 800);
                QTRY_COMPARE(qRound(details->width()), 480);
                QCOMPARE(qRound(sidebar->width()), dragged);
            } else {
                const int dragged = qRound(details->width()) - 5;
                w.drag(list, details, 5);
                QTRY_COMPARE(qRound(details->width()), dragged);
                QCOMPARE(w.settings.detailsWidth(), dragged);
                QCOMPARE(w.settings.sidebarWidth(), 220);
                w.window->resize(1280, 800);
                QTRY_COMPARE(qRound(sidebar->width()), 220);
                QCOMPARE(qRound(details->width()), dragged);
            }
        }
    }

    // The pane holds its player weakly: the same player given again keeps the pane, its command
    // under way still waiting; a player given in another's place takes the pane from it, and the
    // one before lets go, its command under way run again with no mpv, as if it came now; a
    // player that goes first leaves the pane none. Offscreen, the pane's mpv never says it is
    // ready, so the test says so for it, and the pane's mpv has not answered when the player goes.
    void aPaneLetsGoOfAnEarlierPlayerAndOutlivesItsOwn() {
        QQmlEngine engine;
        QQmlComponent component(&engine);
        component.setData("import Subcheck; MpvItem {}", QUrl());
        std::unique_ptr<QObject> made(component.create());
        auto *pane = qobject_cast<MpvItem *>(made.get());
        QVERIFY2(pane, qPrintable(component.errorString()));
        PlayerPort first(std::chrono::seconds(10));
        auto second = std::make_unique<PlayerPort>(std::chrono::seconds(10));
        QStringList reports;
        connect(&first, &PlayerPort::reported, this,
                [&reports](const subcheck_ffi::PlayerReport &r) { reports << said(r); });
        pane->setPlayer(&first);
        first.ready();
        using subcheck_ffi::Playback;
        using subcheck_ffi::PlayerCommand;
        first.run(PlayerCommand(PlayerCommand::kPlayback{Playback(Playback::kSeek{5})}));
        QCOMPARE(reports, QStringList());
        pane->setPlayer(&first);
        QCOMPARE(reports, QStringList());
        pane->setPlayer(second.get());
        QCOMPARE(reports, QStringList{"play failed: no file"});
        QCOMPARE(pane->player(), second.get());
        second.reset();
        QCOMPARE(pane->player(), nullptr);
    }

    void anEmptyRunSaysSo() {
        Shown w({clean()});
        QSignalSpy finished(&w.bridge, &SessionBridge::finished);
        QVERIFY(w.start());
        QObject *empty = w.find("empty");
        QVERIFY(empty);
        QTRY_VERIFY(empty->property("visible").toBool());
        QCOMPARE(empty->property("text").toString(), "No findings in this run");
        QVERIFY(!w.bridge.detail()->shown());
        QTest::keyClick(w.window, Qt::Key_Q);
        QTRY_COMPARE(finished.count(), 1);
        QCOMPARE(w.out.str(), "clean: 0 accepted, 0 rejected, 0 pending\n");
    }

    // A filter that hides every finding is told from a run with none, and the words go with the
    // filter that hid them.
    void aFilterThatHidesEveryFindingSaysSo() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QObject *empty = w.find("empty");
        QVERIFY(empty);
        QVERIFY(!empty->property("visible").toBool());
        w.bridge.setFilter(3);
        QTRY_VERIFY(empty->property("visible").toBool());
        QCOMPARE(empty->property("text").toString(), "No findings under this filter");
        QCOMPARE(w.rows(), 0);
        w.bridge.setFilter(0);
        QTRY_COMPARE(w.rows(), 2);
        QTRY_VERIFY(!empty->property("visible").toBool());
    }

    // While a video shows, its corner says whether it plays or is paused, as mpv says; it takes no
    // click. The pane's first word from mpv is waited for, by a change of mpv's own, so that it
    // cannot land on what the test says for mpv after it.
    void theIndicatorSaysWhetherTheVideoPlaysWhileOneShows() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        auto *video = qobject_cast<MpvItem *>(w.videoItem("video"));
        QQuickItem *indicator = w.videoItem("playIndicator");
        QVERIFY(video && indicator);
        QQuickItem *bars = Shown::item(indicator, "barsMark");
        QQuickItem *triangle = Shown::item(indicator, "triangleMark");
        QVERIFY(bars && triangle);
        QVERIFY(!indicator->isVisible());
        video->MpvAbstractItem::setProperty(QStringLiteral("pause"), true);
        QTRY_VERIFY(video->paused());

        video->heard(QStringLiteral("vo-configured"), true);
        QVERIFY(video->showing());
        QVERIFY(indicator->isVisible());
        QCOMPARE(indicator->mapToItem(video, QPointF(indicator->width(), 0)),
                 QPointF(video->width() - 8, 8));
        for (const bool paused : {true, false, true}) {
            video->heard(QStringLiteral("pause"), paused);
            QCOMPARE(video->paused(), paused);
            QCOMPARE(bars->isVisible(), paused);
            QCOMPARE(triangle->isVisible(), !paused);
            QCOMPARE(indicator->property("said").toString(), paused ? "Paused" : "Playing");
        }
        QCOMPARE(indicator->acceptedMouseButtons(), Qt::NoButton);
        const qsizetype from = w.bridge.sent.size();
        w.click(indicator);
        QCOMPARE(w.since(from), QStringList());

        video->heard(QStringLiteral("vo-configured"), false);
        QVERIFY(!video->showing());
        QVERIFY(!indicator->isVisible());
        // As mpv makes its video output again for the next file.
        video->heard(QStringLiteral("vo-configured"), true);
        QVERIFY(indicator->isVisible());
    }

    // While Show in Video waits, a busy animation is centred on the video, once the wait has lasted
    // 500 ms, so that a quick open shows none; on a backing of the window's colour, which the
    // style's own ink reads on in any palette, as the black of the pane does not in a light one.
    // Neither takes a click, and a screen reader names the animation. Close Video ends both, and
    // so does review's end, each once the 100 ms are up that keep a load which ends as the next
    // starts from blinking. Offscreen, mpv never becomes ready, so the Open waits for the pane as
    // long as the test needs.
    void theLoadingAnimationShowsWhileAShowInVideoWaits() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *video = w.videoItem("video");
        QQuickItem *loading = w.videoItem("videoLoading");
        QQuickItem *backing = w.videoItem("videoLoadingBacking");
        QVERIFY(video && loading && backing);
        QVERIFY(!loading->property("running").toBool());
        QVERIFY(!loading->isVisible());
        QVERIFY(!backing->isVisible());
        // Whether it runs as the player takes the Open; and when it starts to, on a clock started
        // before the key, so that the time is never short of the wait's own.
        QElapsedTimer clock;
        std::optional<bool> atOnce;
        qint64 shownAt = -1;
        QObject watching;
        connect(&w.player, &PlayerPort::openingChanged, &watching, [&] {
            if (w.player.opening() && !atOnce) {
                atOnce = loading->property("running").toBool();
            }
        });
        connect(&w.bridge, &SessionBridge::videoLoadingChanged, &watching, [&] {
            if (w.bridge.videoLoading() && shownAt < 0) {
                shownAt = clock.elapsed();
            }
        });
        clock.start();
        QTest::keyClick(w.window, Qt::Key_O);
        QTRY_VERIFY(atOnce.has_value());
        QVERIFY(!*atOnce);
        QTRY_VERIFY(loading->property("running").toBool());
        QVERIFY2(shownAt >= 500, qPrintable(QString::number(shownAt)));
        QVERIFY(loading->isVisible());
        QVERIFY(backing->isVisible());
        // Each within the half pixel that centring rounds to, so that it draws sharp.
        for (QQuickItem *each : {loading, backing}) {
            const QPointF off =
                each->mapToItem(video, QPointF(each->width() / 2, each->height() / 2)) -
                QPointF(video->width() / 2, video->height() / 2);
            QVERIFY2(qAbs(off.x()) <= 0.5 && qAbs(off.y()) <= 0.5,
                     qPrintable(QStringLiteral("%1 is off by %2, %3")
                                    .arg(each->objectName())
                                    .arg(off.x())
                                    .arg(off.y())));
        }
        // The animation wholly on its backing, with room around it.
        const QRectF on = loading->mapRectToItem(backing, loading->boundingRect());
        QVERIFY2(on.left() > 0 && on.top() > 0 && on.right() < backing->width() &&
                     on.bottom() < backing->height(),
                 qPrintable(QStringLiteral("%1, %2 %3x%4 on %5x%6")
                                .arg(on.x())
                                .arg(on.y())
                                .arg(on.width())
                                .arg(on.height())
                                .arg(backing->width())
                                .arg(backing->height())));
        // The window palette's colour, mostly opaque, so that what is behind shows through too
        // little to take the ink's contrast.
        const QColor window = w.item("details")
                                  ->property("palette")
                                  .value<QObject *>()
                                  ->property("window")
                                  .value<QColor>();
        const QColor drawn = backing->property("color").value<QColor>();
        QCOMPARE(drawn.rgb(), window.rgb());
        QVERIFY2(drawn.alphaF() >= 0.8, qPrintable(QString::number(drawn.alphaF())));
        QAccessibleInterface *named = QAccessible::queryAccessibleInterface(loading);
        QVERIFY(named);
        QCOMPARE(named->text(QAccessible::Name), "Loading video");
        QCOMPARE(loading->acceptedMouseButtons(), Qt::NoButton);
        QCOMPARE(backing->acceptedMouseButtons(), Qt::NoButton);
        const qsizetype from = w.bridge.sent.size();
        w.click(loading);
        QCOMPARE(w.since(from), QStringList());

        QTest::keyClick(w.window, Qt::Key_O, Qt::ShiftModifier);
        QTRY_COMPARE(w.bridge.statusLine(), "Video closed");
        QTRY_VERIFY(!loading->property("running").toBool());
        QVERIFY(!loading->isVisible());
        QVERIFY(!backing->isVisible());

        QSignalSpy finished(&w.bridge, &SessionBridge::finished);
        QTest::keyClick(w.window, Qt::Key_O);
        QTRY_VERIFY(loading->property("running").toBool());
        QVERIFY(backing->isVisible());
        QTest::keyClick(w.window, Qt::Key_Q);
        QTRY_COMPARE(finished.count(), 1);
        QTRY_VERIFY(!loading->property("running").toBool());
        QVERIFY(!backing->isVisible());
    }

    // Show in Video on a finding whose file has gone opens nothing, so nothing loads: no animation,
    // then or once its moment has passed, and the status bar says why.
    void theLoadingAnimationEndsWhenTheFileIsMissing() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *loading = w.videoItem("videoLoading");
        QVERIFY(loading);
        const QString file = QString::fromStdString(media()) + "/typos - E01.mkv";
        const QString away = file + ".away";
        QVERIFY(QFile::rename(file, away));
        // Back however the test ends: every test leaves the run as it found it.
        const auto restore = qScopeGuard([&file, &away] { QFile::rename(away, file); });
        QSignalSpy changed(&w.bridge, &SessionBridge::videoLoadingChanged);
        QTest::keyClick(w.window, Qt::Key_O);
        QTRY_COMPARE(w.bridge.statusLine(), "The file is missing: " + file);
        QTest::qWait(300);
        QVERIFY(!loading->property("running").toBool());
        QVERIFY(!w.player.opening());
        QCOMPARE(changed.count(), 0);
    }

    // The busy animation is Material's arc in every style, the tests' Fusion among them, as it
    // reads as loading in every style; drawn in the window palette's highlight colour. The control
    // is 48 px across, read at a glance over the video with the frame around it still in view, and
    // its arc inside Material's padding.
    void theLoadingArcIsMaterialsInTheHighlightColour() {
        Shown w({media()});
        QVERIFY(w.show());
        QQuickItem *loading = w.videoItem("videoLoading");
        QVERIFY(loading);
        auto *arc = loading->property("contentItem").value<QQuickItem *>();
        QVERIFY(arc);
        // Material's own class, which the instance in its style's QML derives a class from.
        QVERIFY2(arc->inherits("QQuickMaterialBusyIndicator"), arc->metaObject()->className());
        QCOMPARE(arc->property("color").value<QColor>().name(QColor::HexArgb),
                 paletteColour(w, "highlight").name(QColor::HexArgb));
        QVERIFY2(loading->size() == QSizeF(48, 48),
                 qPrintable(QStringLiteral("the control, whose arc Material draws inside its "
                                           "padding, is %1 by %2, not 48 px")
                                .arg(loading->width())
                                .arg(loading->height())));
    }

    // A row of another height takes the highlight's height at once, as a move takes its place.
    void theHighlightTakesARowsSizeAtOnce() {
        Shown w({media()});
        QVERIFY(w.start());
        QCOMPARE(w.find("findings")->property("highlightResizeDuration").toInt(), 0);
        QCOMPARE(w.find("findings")->property("highlightMoveDuration").toInt(), 0);
    }

    // Each column handle is taken within the columns' margins beside its line, over whatever
    // lies beside it, with the resize cursor, and a press there drags the column and clicks
    // nothing under it.
    void aColumnHandleIsTakenWithinTheMarginsBesideItsLine() {
        QStyleHints *hints = QGuiApplication::styleHints();
        const auto restore = qScopeGuard(
            [hints, was = hints->useHoverEffects()] { hints->setUseHoverEffects(was); });
        hints->setUseHoverEffects(true);
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QTRY_VERIFY(w.delegate(0));
        QTRY_VERIFY(w.item("episode0"));
        QList<QQuickItem *> handles;
        const QList<QQuickItem *> parts = w.item("columns")->childItems();
        for (QQuickItem *part : parts) {
            if (part->objectName() == QLatin1String("columnHandle")) {
                handles << part;
            }
        }
        QCOMPARE(handles.size(), 2);
        std::sort(handles.begin(), handles.end(),
                  [](QQuickItem *a, QQuickItem *b) { return a->x() < b->x(); });
        const auto lineOf = [](QQuickItem *handle) {
            return qRound(handle->mapToScene(QPointF(handle->width() / 2, 0)).x());
        };
        const int entry = w.middle(w.item("episode0")).y();
        const int row = w.middle(w.delegate(0)).y();
        // The video's middle, in the main window, which holds the video's window at its place.
        QQuickItem *drawn = w.videoItem("video");
        QVERIFY(drawn);
        const int video = qRound(w.window
                                     ->mapFromGlobal(drawn->mapToGlobal(
                                         QPointF(drawn->width() / 2, drawn->height() / 2)))
                                     .y());
        // The grip stays within the columns' 8 px margins, but for 3 px over the sidebar's
        // scroll bars on the handle beside the sidebar. Offsets are from lineOf, which rounds the
        // line's centre up to the pixel after the handle's x (L = x + 1): the grip spans
        // [x - reach, x + 9), so the last pixel in is L + 7 on the right and L - reach - 1 on
        // the left, and the first pixel out is one past each.
        struct Place {
            QQuickItem *handle;
            int y;
            int in[2];
            int out[2];
        };
        const std::vector<Place> places{{handles[0], entry, {-4, 7}, {-5, 8}},
                                        {handles[0], row, {-4, 7}, {-5, 8}},
                                        {handles[1], row, {-9, 7}, {-10, 8}},
                                        {handles[1], video, {-9, 7}, {-10, 8}}};
        for (const Place &p : places) {
            for (const int off : p.in) {
                QTest::mouseMove(w.window, QPoint(lineOf(p.handle) + off, p.y));
                QTRY_VERIFY(p.handle->property("active").toBool());
                QTRY_COMPARE(w.window->cursor().shape(), Qt::SplitHCursor);
            }
            for (const int off : p.out) {
                QTest::mouseMove(w.window, QPoint(lineOf(p.handle) + off, p.y));
                QTRY_VERIFY(!p.handle->property("active").toBool());
            }
        }

        QQuickItem *sidebar = w.item("sidebar");
        const qreal before = sidebar->width();
        const qsizetype from = w.bridge.sent.size();
        const QPoint at(lineOf(handles[0]) - 2, entry);
        QTest::mouseMove(w.window, at);
        QTest::mousePress(w.window, Qt::LeftButton, {}, at);
        QTest::mouseMove(w.window, at + QPoint(15, 0));
        QTest::mouseMove(w.window, at + QPoint(45, 0));
        QTest::mouseRelease(w.window, Qt::LeftButton, {}, at + QPoint(45, 0));
        QTRY_COMPARE(sidebar->width(), before + 45);
        QCOMPARE(w.since(from), QStringList());

        // Over the video too, on the handle's other side.
        QQuickItem *details = w.item("details");
        const qreal wide = details->width();
        const QPoint onVideo(lineOf(handles[1]) + 7, video);
        QTest::mouseMove(w.window, onVideo);
        QTest::mousePress(w.window, Qt::LeftButton, {}, onVideo);
        QTest::mouseMove(w.window, onVideo + QPoint(15, 0));
        QTest::mouseMove(w.window, onVideo + QPoint(45, 0));
        QTest::mouseRelease(w.window, Qt::LeftButton, {}, onVideo + QPoint(45, 0));
        QTRY_COMPARE(details->width(), wide - 45);
        QCOMPARE(w.since(from), QStringList());

        // And over a finding row, on the first handle's right side.
        const qreal grown = sidebar->width();
        const QPoint onRow(lineOf(handles[0]) + 7, row);
        QTest::mouseMove(w.window, onRow);
        QTest::mousePress(w.window, Qt::LeftButton, {}, onRow);
        QTest::mouseMove(w.window, onRow + QPoint(15, 0));
        QTest::mouseMove(w.window, onRow + QPoint(45, 0));
        QTest::mouseRelease(w.window, Qt::LeftButton, {}, onRow + QPoint(45, 0));
        QTRY_COMPARE(sidebar->width(), grown + 45);
        QCOMPARE(w.since(from), QStringList());
    }

    // The grip leaves the sidebar's scroll bars to them: dragging a list's own bar scrolls it and
    // does not move the column.
    void aSidebarScrollBarIsNotTakenByTheColumnHandle() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        w.bridge.folders()->set(manyReviews());
        QQuickItem *sidebar = w.item("sidebar");
        QQuickItem *reviews = w.item("reviews");
        QVERIFY(sidebar && reviews);
        QTRY_VERIFY(reviews->property("contentHeight").toReal() > reviews->height() + 1);
        QTRY_VERIFY(qAbs(reviews->height() - sidebar->height() / 3) < 1);
        const qreal before = sidebar->width();
        QCOMPARE(reviews->property("contentY").toReal(), 0.0);
        // The bar's thumb, at the top of the right edge of the list.
        const qreal thumb =
            reviews->height() * reviews->height() / reviews->property("contentHeight").toReal();
        const QPointF top = reviews->mapToScene(QPointF(reviews->width() - 4, thumb / 2));
        const QPoint at = top.toPoint();
        QTest::mouseMove(w.window, at);
        QTest::mousePress(w.window, Qt::LeftButton, {}, at);
        QTest::mouseMove(w.window, at + QPoint(0, 10));
        QTest::mouseMove(w.window, at + QPoint(0, 30));
        QTest::mouseRelease(w.window, Qt::LeftButton, {}, at + QPoint(0, 30));
        QTRY_VERIFY(reviews->property("contentY").toReal() > 0);
        QCOMPARE(sidebar->width(), before);
    }

    // A column dragged stretches the video's frame across its changing size until the drag ends,
    // rather than have mpv draw it again at each step. The window's edge dragged, which resizes
    // the window alone, stretches nothing: mpv draws the frame at each size.
    void aColumnDragStretchesTheVideoAndAnEdgeDragDoesNot() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickItem *list = w.item("findings");
        QQuickItem *details = w.item("details");
        auto *video = qobject_cast<MpvItem *>(w.videoItem("video"));
        QVERIFY(list && details && video);
        QVERIFY(!video->stretching());
        QVERIFY(video->textureFollowsItemSize());
        const qreal wide = details->width();
        const QPoint at = w.handle(list, details);
        QTest::mousePress(w.window, Qt::LeftButton, {}, at);
        QTest::mouseMove(w.window, at + QPoint(-15, 0));
        QTest::mouseMove(w.window, at + QPoint(-45, 0));
        QTRY_VERIFY(video->stretching());
        QVERIFY(!video->textureFollowsItemSize());
        QTest::mouseRelease(w.window, Qt::LeftButton, {}, at + QPoint(-45, 0));
        QTRY_VERIFY(!video->stretching());
        QVERIFY(video->textureFollowsItemSize());
        QTRY_COMPARE(details->width(), wide + 45);

        // Narrow enough that the details panel, and the video with it, gives way too.
        QSignalSpy changed(video, &MpvItem::stretchingChanged);
        w.window->resize(830, 800);
        QTRY_VERIFY(video->width() < wide);
        QVERIFY(!video->stretching());
        QCOMPARE(changed.count(), 0);
    }

    // A line across the window, under the menu bar and above the toolbar's words.
    void aLineSitsBetweenTheMenuBarAndTheToolbar() {
        Shown w({media()});
        QVERIFY(w.start());
        QQuickItem *line = w.item("menuLine");
        auto *bar = w.window->property("menuBar").value<QQuickItem *>();
        QVERIFY(line && bar);
        QVERIFY(line->isVisible());
        QCOMPARE(line->height(), 1.0);
        QCOMPARE(line->width(), qreal(w.window->width()));
        QCOMPARE(line->mapToScene(QPointF(0, 0)).y(), bar->height());
        QVERIFY(w.item("title")->mapToScene(QPointF(0, 0)).y() >= bar->height() + 1);
        // The line follows the bar: with none drawn there is no line.
        bar->setVisible(false);
        QVERIFY(!line->isVisible());
        bar->setVisible(true);
        QVERIFY(line->isVisible());
    }

    // The details panel stacks the line as it is now above the line with the fix, each a block: a
    // bar 3 px wide down its left in its side's tone, its right corners rounded, on the window's
    // colour a faint step further from its text's; a label in bold capitals in the same tone, 2 pt
    // below the panel's text; and the line, 2 pt above it. An edited finding's block says the
    // wording is the person's.
    void theDetailsStackTheOldLineAboveTheNewAsBlocks() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        DetailView *detail = w.bridge.detail();
        QTRY_VERIFY(detail->shown());
        QQuickItem *panel = w.item("details");
        QQuickItem *now = Shown::item(panel, "nowBlock");
        QQuickItem *fixed = Shown::item(panel, "fixedBlock");
        QVERIFY(now && fixed);
        const auto top = [](QQuickItem *of) { return of->mapToScene(QPointF(0, 0)).y(); };
        QTRY_VERIFY(now->height() > 0 && top(now) + now->height() < top(fixed));
        QCOMPARE(now->mapToScene(QPointF(0, 0)).x(), fixed->mapToScene(QPointF(0, 0)).x());
        QCOMPARE(now->width(), fixed->width());
        const qreal size = panel->property("font").value<QFont>().pointSizeF();
        const QObject *palette = panel->property("palette").value<QObject *>();
        const QColor window = palette->property("window").value<QColor>();
        const QColor text = palette->property("windowText").value<QColor>();
        const std::vector<std::tuple<QQuickItem *, QColor, QString>> blocks = {
            {now, detail->oldTone(), "− In the subtitles now"},
            {fixed, detail->newTone(), "+ With the fix"}};
        QVERIFY(detail->oldTone() != detail->newTone());
        for (const auto &[block, tone, words] : blocks) {
            QQuickItem *bar = Shown::item(block, "blockBar");
            QQuickItem *label = Shown::item(block, "blockLabel");
            QQuickItem *line = Shown::item(block, "blockLine");
            QVERIFY(bar && label && line);
            QCOMPARE(bar->width(), 3.0);
            QCOMPARE(bar->height(), block->height());
            QCOMPARE(bar->mapToItem(block, QPointF(0, 0)), QPointF(0, 0));
            QCOMPARE(bar->property("color").value<QColor>(), tone);
            QVERIFY(label->mapToItem(block, QPointF(0, 0)).x() > bar->width());
            QCOMPARE(label->property("text").toString(), words);
            QCOMPARE(label->property("color").value<QColor>(), tone);
            const QFont labelFont = label->property("font").value<QFont>();
            QVERIFY(labelFont.bold());
            QCOMPARE(labelFont.capitalization(), QFont::AllUppercase);
            QCOMPARE(labelFont.pointSizeF(), size - 2);
            QCOMPARE(line->property("font").value<QFont>().pointSizeF(), size + 2);
            QVERIFY(top(line) > top(label));
            auto *back = block->property("background").value<QQuickItem *>();
            QVERIFY(back);
            const QString off =
                notAFaintStep(window, text, back->property("color").value<QColor>(), {tone});
            QVERIFY2(off.isEmpty(), qPrintable(off));
            QCOMPARE(back->property("topRightRadius").toReal(), 4.0);
            QCOMPARE(back->property("bottomRightRadius").toReal(), 4.0);
            QCOMPARE(back->property("topLeftRadius").toReal(), 0.0);
            QCOMPARE(back->property("bottomLeftRadius").toReal(), 0.0);
        }
        QCOMPARE(Shown::text(now, "blockLine"), detail->now());
        QCOMPARE(Shown::text(fixed, "blockLine"), detail->fixed());

        subcheck_ffi::Detail edited = everyPartOfAFinding();
        edited.edited = true;
        detail->show(edited);
        QCOMPARE(Shown::text(fixed, "blockLabel"), "+ With your wording");
        QCOMPARE(Shown::text(now, "blockLabel"), "− In the subtitles now");
    }

    // A palette whose alternate base is far from its window's colour, as macOS's dark one gives a
    // mid-grey, or is the window's own, leaves the blocks a faint step from the window's colour all
    // the same, in the details panel and in Settings' sample of them: away from the window's text,
    // with every palette's tones for the window's light or dark reading on them at least as well as
    // on the window, where the window's colour has room for the step, as it has near white, where
    // the clamp takes a part of it; toward the text on a pure white or pure black window, which has
    // none, the tones losing no more than the step.
    void theBlocksStayAFaintStepFromTheWindowWhateverTheAlternateBase_data() {
        QTest::addColumn<QColor>("window");
        QTest::addColumn<QColor>("text");
        QTest::addColumn<QColor>("alternateBase");
        QTest::addColumn<bool>("darkTones");
        QTest::addColumn<bool>("toward");
        QTest::newRow("a dark window, its alternate base a mid-grey")
            << QColor("#1e1e1e") << QColor("#ffffff") << QColor("#8e8e8e") << true << false;
        QTest::newRow("a window near white")
            << QColor("#faf9f8") << QColor("#000000") << QColor("#eae9e8") << false << false;
        QTest::newRow("a pure white window under black text")
            << QColor("#ffffff") << QColor("#000000") << QColor("#ffffff") << false << true;
        QTest::newRow("a pure black window under white text")
            << QColor("#000000") << QColor("#ffffff") << QColor("#000000") << true << true;
    }
    void theBlocksStayAFaintStepFromTheWindowWhateverTheAlternateBase() {
        QFETCH(QColor, window);
        QFETCH(QColor, text);
        QFETCH(QColor, alternateBase);
        QFETCH(bool, darkTones);
        QFETCH(bool, toward);
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QTRY_VERIFY(w.bridge.detail()->shown());
        const auto putBack = qScopeGuard([] { QGuiApplication::setPalette(QPalette()); });
        QPalette far;
        far.setColor(QPalette::Window, window);
        far.setColor(QPalette::WindowText, text);
        far.setColor(QPalette::Base, window);
        far.setColor(QPalette::Text, text);
        far.setColor(QPalette::Button, window);
        far.setColor(QPalette::ButtonText, text);
        far.setColor(QPalette::AlternateBase, alternateBase);
        QGuiApplication::setPalette(far);
        QTRY_COMPARE(paletteColour(w, "alternateBase"), alternateBase);
        // The tones of each block's side, every palette's for the window's light or dark, from
        // words' table rather than from the block: so that each palette's is checked, not only the
        // one in use, and none the block still holds from before the palette changed.
        const auto sideTones = [darkTones](QColor Tones::*side) {
            QList<QColor> each;
            for (const Colours colours : everyColours) {
                each << tones(colours, darkTones).*side;
            }
            return each;
        };
        const std::vector<std::pair<const char *, QColor Tones::*>> blocks = {
            {"nowBlock", &Tones::old},
            {"fixedBlock", &Tones::added},
            {"sampleNow", &Tones::old},
            {"sampleFixed", &Tones::added}};
        for (const auto &[name, side] : blocks) {
            QQuickItem *block = w.item(name) ? w.item(name) : w.settingsItem(name);
            QVERIFY2(block, name);
            const auto colour = [block](const char *role) {
                return block->property("palette")
                    .value<QObject *>()
                    ->property(role)
                    .value<QColor>();
            };
            QTRY_COMPARE(colour("window"), window);
            QTRY_COMPARE(colour("windowText"), text);
            auto *back = block->property("background").value<QQuickItem *>();
            QVERIFY2(back, name);
            const QList<QColor> drawn = sideTones(side);
            const auto off = [&window, &text, &drawn, toward, back] {
                return notAFaintStep(window, text, back->property("color").value<QColor>(), drawn,
                                     toward);
            };
            QTRY_VERIFY2(off().isEmpty(), qPrintable(QStringLiteral("%1: %2").arg(name, off())));
        }
    }

    // The two blocks keep their place from one finding to the next, so that the eye finds them
    // where it left them: each has room for two lines of its text, at the panel's size and at a
    // larger one, and what sets a finding apart, its banners and its mark, comes after them. A line
    // of three pushes the second block down, clear of the first.
    void theFixBlocksKeepTheirPlaceAcrossFindings_data() {
        QTest::addColumn<bool>("larger");
        QTest::newRow("the platform's size") << false;
        QTest::newRow("24 pt") << true;
    }
    void theFixBlocksKeepTheirPlaceAcrossFindings() {
        QFETCH(bool, larger);
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        DetailView *detail = w.bridge.detail();
        QTRY_VERIFY(detail->shown());
        // Review has said what it says of the start, so that none of it replaces a finding shown
        // here.
        QTRY_VERIFY(!w.bridge.episodeLog().isEmpty());
        if (larger) {
            w.settings.setDetailsTextSize(24);
        }
        QQuickItem *panel = w.item("details");
        QQuickItem *now = Shown::item(panel, "nowBlock");
        QQuickItem *fixed = Shown::item(panel, "fixedBlock");
        QQuickItem *mark = Shown::item(panel, "mark");
        QQuickItem *banners = Shown::item(panel, "banners");
        QVERIFY(now && fixed && mark && banners);
        QQuickItem *nowLine = Shown::item(now, "blockLine");
        QQuickItem *fixedLine = Shown::item(fixed, "blockLine");
        QVERIFY(nowLine && fixedLine);

        // `finding` shown and the panel laid out for it, as the window lays out what changed
        // before each frame it draws.
        const auto show = [&w, detail](const subcheck_ffi::Detail &finding) {
            QSignalSpy laidOut(w.window, &QQuickWindow::afterAnimating);
            detail->show(finding);
            return laidOut.wait();
        };
        // `line` and words after it, enough to wrap to `lines` lines of a block's line at its font
        // and width, the last about half full: each line before it wraps at a space, at most a
        // word short of full.
        const auto filling = [nowLine](std::string line, int lines) {
            const QFontMetricsF metrics(nowLine->property("font").value<QFont>());
            while (metrics.horizontalAdvance(QString::fromStdString(line)) <
                   (lines - 0.5) * nowLine->width()) {
                line += " and on";
            }
            return line;
        };
        // Where each block starts in the panel, and how tall it is.
        const auto blocks = [&w, now, fixed] {
            return QList<qreal>{topInDetails(w, now), now->height(), topInDetails(w, fixed),
                                fixed->height()};
        };
        const auto bottom = [&w](QQuickItem *item) {
            return topInDetails(w, item) + item->height();
        };

        subcheck_ffi::Detail plain = everyPartOfAFinding();
        plain.note = std::nullopt;
        plain.checking = std::nullopt;
        plain.truncated = std::nullopt;
        plain.mark = std::nullopt;
        QVERIFY(show(plain));
        QVERIFY(nowLine->implicitWidth() <= nowLine->width());
        QVERIFY(fixedLine->implicitWidth() <= fixedLine->width());
        QVERIFY(!mark->isVisible() && !banners->isVisible());
        const QList<qreal> onOneLine = blocks();
        // How many lines a block's line wraps to, from how tall its text is: Text keeps no count
        // of a rich text's lines.
        const qreal oneLine = nowLine->property("contentHeight").toReal();
        QCOMPARE(fixedLine->property("contentHeight").toReal(), oneLine);
        const auto lineCount = [oneLine](QQuickItem *line) {
            return qRound(line->property("contentHeight").toReal() / oneLine);
        };

        subcheck_ffi::Detail twoLines = plain;
        twoLines.original = filling(plain.original, 2);
        twoLines.wording = filling(plain.wording, 2);
        QVERIFY(show(twoLines));
        QCOMPARE(lineCount(nowLine), 2);
        QCOMPARE(lineCount(fixedLine), 2);
        QCOMPARE(blocks(), onOneLine);

        subcheck_ffi::Detail marked = plain;
        marked.mark = subcheck_ffi::Mark(subcheck_ffi::Mark::kApplied{});
        subcheck_ffi::Detail bannered = plain;
        bannered.note = subcheck_ffi::FileNote::kChanged;
        for (const auto &[finding, apart] :
             {std::pair{marked, mark}, std::pair{bannered, banners}}) {
            QVERIFY(show(finding));
            QVERIFY(apart->isVisible());
            QCOMPARE(blocks(), onOneLine);
            QVERIFY2(topInDetails(w, apart) >= bottom(fixed),
                     qPrintable(QStringLiteral("%1 starts at %2, the fix's block ends at %3")
                                    .arg(apart->objectName())
                                    .arg(topInDetails(w, apart))
                                    .arg(bottom(fixed))));
        }

        subcheck_ffi::Detail threeLines = plain;
        threeLines.original = filling(plain.original, 3);
        QVERIFY(show(threeLines));
        QCOMPARE(lineCount(nowLine), 3);
        QCOMPARE(topInDetails(w, now), onOneLine[0]);
        QVERIFY(topInDetails(w, fixed) > onOneLine[2]);
        QVERIFY(bottom(now) < topInDetails(w, fixed));
    }

    // A palette chosen redraws the rows' coloured parts in each row style, Compact's glyph and
    // change, Two Lines' states, badges and lines, and Rich's tile lines too, and the details'
    // state, badge, blocks and marks, at once, in the palette's tones; and moves nothing: the
    // selected row, the list's scroll and the panel's stay, and review is asked nothing.
    void aPaletteChosenRedrawsTheRowsAndTheDetailsInPlace_data() {
        QTest::addColumn<QString>("style");
        for (const char *style : {"compact", "twoLines", "rich"}) {
            QTest::newRow(style) << QString::fromLatin1(style);
        }
    }
    void aPaletteChosenRedrawsTheRowsAndTheDetailsInPlace() {
        QFETCH(QString, style);
        const auto restore = qScopeGuard([] { useColours(Colours::Default); });
        Shown w({media()});
        w.settings.setRowStyle(style);
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        w.window->resize(w.window->minimumSize());
        QTRY_COMPARE(w.window->height(), 480);
        QTest::keyClick(w.window, Qt::Key_J);
        QTRY_COMPARE(w.bridge.selected(), 1);
        // Rows made up after review's two: enough to scroll the list at these sizes in any font,
        // with room to spare.
        FindingsModel *findings = w.bridge.findings();
        std::vector<subcheck_ffi::EntryView> more;
        for (uint64_t id = 100; id < 160; ++id) {
            more.push_back(rowOfTwelve(subcheck_ffi::EntryKey(subcheck_ffi::EntryKey::kRow{{id}})));
        }
        QVERIFY(findings->apply(subcheck_ffi::Splice{2, 0, more}));
        auto *list = qobject_cast<QQuickItem *>(w.find("findings"));
        QTRY_VERIFY2(list->property("contentHeight").toReal() > list->height() + 100,
                     qPrintable(QStringLiteral("contentHeight %1, height %2")
                                    .arg(list->property("contentHeight").toReal())
                                    .arg(list->height())));
        list->setProperty("contentY", 60);
        auto *scroll = w.item("detailsScroll")->property("contentItem").value<QQuickItem *>();
        QTRY_VERIFY(scroll->property("contentHeight").toReal() - scroll->height() > 40);
        scroll->setProperty("contentY", 40);
        QQuickItem *panel = w.item("details");
        DetailView *detail = w.bridge.detail();
        const qsizetype from = w.bridge.sent.size();

        for (const Colours each : {Colours::Deuteran, Colours::Protan, Colours::Tritan,
                                   Colours::Monochrome, Colours::Default}) {
            w.settings.setColours(coloursKey(each));
            const Tones t = tones(each, dark());
            const QString name = coloursKey(each);
            // Every row the list draws now.
            auto *content = list->property("contentItem").value<QQuickItem *>();
            int drawn = 0;
            const QList<QQuickItem *> rows = content->childItems();
            for (QQuickItem *row : rows) {
                if (!row->property("index").isValid() || !row->isVisible()) {
                    continue;
                }
                ++drawn;
                const int at = row->property("index").toInt();
                const auto says = [findings, at](int role) {
                    return findings->data(findings->index(at), role);
                };
                QCOMPARE(says(FindingsModel::StateToneRole).value<QColor>(), t.pending);
                if (style == "compact") {
                    QQuickItem *glyph = Shown::item(row, "rowGlyph");
                    QVERIFY(glyph);
                    QCOMPARE(glyph->property("color").value<QColor>(), t.pending);
                    const QString change = Shown::text(row, "rowChange");
                    QCOMPARE(change, says(FindingsModel::ChangeRole).toString());
                    QVERIFY2(change.contains(t.old.name()) && change.contains(t.added.name()),
                             qPrintable(name + ": " + change));
                    continue;
                }
                QCOMPARE(Shown::item(row, "rowState")->property("color").value<QColor>(),
                         t.pending);
                QCOMPARE(Shown::item(row, "badge")->property("color").value<QColor>(), t.typoBadge);
                const QString line = Shown::text(row, "rowLine");
                QVERIFY2(line.contains(t.old.name()) && line.contains(t.added.name()),
                         qPrintable(name + ": " + line));
                if (style == "rich") {
                    // The tile is dark in every window, so it takes the palette's dark tones.
                    const QString tile = Shown::text(row, "rowTileLine");
                    QCOMPARE(tile, says(FindingsModel::TileLineRole).toString());
                    QVERIFY2(tile.contains(tones(each, true).old.name()),
                             qPrintable(name + ": " + tile));
                }
            }
            QVERIFY(drawn > 2);
            QCOMPARE(Shown::item(panel, "state")->property("color").value<QColor>(), t.pending);
            QCOMPARE(
                Shown::item(panel, "detailKind")->parentItem()->property("color").value<QColor>(),
                t.typoBadge);
            QQuickItem *now = Shown::item(panel, "nowBlock");
            QQuickItem *fixed = Shown::item(panel, "fixedBlock");
            QCOMPARE(Shown::item(now, "blockBar")->property("color").value<QColor>(), t.old);
            QCOMPARE(Shown::item(fixed, "blockBar")->property("color").value<QColor>(), t.added);
            QCOMPARE(Shown::item(now, "blockLabel")->property("color").value<QColor>(), t.old);
            QCOMPARE(Shown::item(fixed, "blockLabel")->property("color").value<QColor>(), t.added);
            QVERIFY2(Shown::text(now, "blockLine").contains(t.oldTint.name()), qPrintable(name));
            QVERIFY2(Shown::text(fixed, "blockLine").contains(t.addedTint.name()),
                     qPrintable(name));
            QCOMPARE(Shown::text(now, "blockLine"), detail->now());
            QCOMPARE(w.bridge.sample()->oldTone(), t.old);
            QVERIFY(w.bridge.sample()->now().contains(t.oldTint.name()));

            QCOMPARE(w.bridge.selected(), 1);
            QCOMPARE(list->property("currentIndex").toInt(), 1);
            QCOMPARE(list->property("contentY").toReal(), 60.0);
            QCOMPARE(scroll->property("contentY").toReal(), 40.0);
        }
        QCOMPARE(w.since(from), QStringList());
    }

    // Each part's text is the platform's size until it is set: the window's, its menus and dialogs
    // among it, and the Settings window, which takes no font from the window it opens over; the
    // list's, with its heading; and the details panel's. Each set at once, and only its own part
    // changes.
    void eachPartsTextIsThePlatformsSizeUntilSetAndEachIsItsOwn() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QTRY_VERIFY(w.delegate(0));
        QTRY_VERIFY(w.item("episode0"));
        const qreal platform = std::round(QFontInfo(QGuiApplication::font()).pointSizeF() * 2) / 2;
        const auto size = [](QObject *of) {
            return of->property("font").value<QFont>().pointSizeF();
        };
        QQuickItem *panel = w.item("details");
        QQuickItem *rowBar = w.item("rowBar");
        QVERIFY(rowBar);
        const QList<QObject *> windowParts = {w.item("title"),
                                              w.item("rejectButton"),
                                              w.item("acceptButton"),
                                              w.item("cancelButton"),
                                              w.item("saveButton"),
                                              w.item("undoButton"),
                                              w.item("previousButton"),
                                              w.item("position"),
                                              w.item("nextButton"),
                                              w.find("statusLine"),
                                              w.item("episode0"),
                                              w.menu("&File"),
                                              w.settingsWindow(),
                                              Shown::item(rowBar, "playWord"),
                                              Shown::item(rowBar, "clockLabel"),
                                              Shown::item(rowBar, "back5Button"),
                                              Shown::item(rowBar, "popButton")};
        const QList<QObject *> listParts = {w.item("heading"),
                                            Shown::item(w.delegate(0), "rowLine"),
                                            Shown::item(w.delegate(0), "rowState")};
        const QList<QObject *> detailsParts = {Shown::item(panel, "place"),
                                               Shown::item(panel, "technical"),
                                               Shown::item(panel, "nowBlock")};
        // The parts not at their size, each as its name and the size it is.
        const auto offSize = [&](qreal inWindow, qreal inList, qreal inDetails) {
            QStringList off;
            const std::vector<std::pair<const QList<QObject *> *, qreal>> each = {
                {&windowParts, inWindow}, {&listParts, inList}, {&detailsParts, inDetails}};
            for (const auto &[parts, wanted] : each) {
                for (QObject *part : *parts) {
                    if (!part || size(part) != wanted) {
                        off << QStringLiteral("%1 %2")
                                   .arg(part ? part->objectName() : "none")
                                   .arg(part ? size(part) : 0);
                    }
                }
            }
            return off;
        };
        QCOMPARE(offSize(platform, platform, platform), QStringList());
        w.settings.setWindowTextSize(platform + 3);
        QCOMPARE(offSize(platform + 3, platform, platform), QStringList());
        w.settings.setListTextSize(platform + 1);
        QCOMPARE(offSize(platform + 3, platform + 1, platform), QStringList());
        w.settings.setDetailsTextSize(platform + 2.5);
        QCOMPARE(offSize(platform + 3, platform + 1, platform + 2.5), QStringList());
        w.settings.useSystemTextSizes();
        QCOMPARE(offSize(platform, platform, platform), QStringList());
    }

    // A platform font set in pixels still gives each part its size, in points.
    void aPlatformFontSetInPixelsStillSizesEachPart() {
        const auto restore =
            qScopeGuard([was = QGuiApplication::font()] { QGuiApplication::setFont(was); });
        QFont pixels = QGuiApplication::font();
        pixels.setPixelSize(16);
        QGuiApplication::setFont(pixels);
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QTRY_VERIFY(w.delegate(0));
        const auto size = [](QObject *of) {
            return of->property("font").value<QFont>().pointSizeF();
        };
        // 16 pixels at the tests' 96 dots an inch.
        QCOMPARE(size(w.item("title")), 12.0);
        QCOMPARE(size(Shown::item(w.delegate(0), "rowLine")), 12.0);
        QCOMPARE(size(w.item("place")), 12.0);
    }

    // With the details panel's text at 14 pt and the list's at 14 pt, or at the largest, 24 pt, the
    // narrowest window still has room for each column's least width, and in each row style each
    // row's state in view: Compact's glyph whole; the others' glyph and word whole at 14 pt, and at
    // 24 pt, where the line has no room for them beside the badge, the word cut short before the
    // glyph, after the count and the place have given way. Nothing on the first line passes the
    // row's margin.
    void aNarrowWindowWithLargerTextKeepsEveryColumnAndEachRowsState_data() {
        QTest::addColumn<QString>("style");
        QTest::addColumn<qreal>("points");
        for (const char *style : {"compact", "twoLines", "rich"}) {
            for (const qreal points : {14.0, 24.0}) {
                QTest::addRow("%s at %g pt", style, points) << QString::fromLatin1(style) << points;
            }
        }
    }
    void aNarrowWindowWithLargerTextKeepsEveryColumnAndEachRowsState() {
        QFETCH(QString, style);
        QFETCH(qreal, points);
        Shown w({media()});
        w.settings.setRowStyle(style);
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        w.settings.setListTextSize(points);
        w.settings.setDetailsTextSize(14);
        w.window->resize(w.window->minimumSize());
        QTRY_COMPARE(w.window->width(), 762);
        QQuickItem *sidebar = w.item("sidebar");
        QQuickItem *list = w.item("findings");
        QQuickItem *details = w.item("details");
        QTRY_COMPARE(w.item("columns")->width(), 762);
        QTRY_VERIFY(list->width() >= 260 && list->width() <= 280);
        QVERIFY(sidebar->width() >= 160);
        QVERIFY(details->width() >= 340);
        QVERIFY(details->mapToScene(QPointF(details->width(), 0)).x() <= w.window->width() + 0.5);
        for (const int at : {0, 1}) {
            QTRY_VERIFY(w.delegate(at));
            QQuickItem *row = w.delegate(at);
            QQuickItem *state = Shown::item(row, style == "compact" ? "rowGlyph" : "rowState");
            QVERIFY(state);
            QCOMPARE(state->property("font").value<QFont>().pointSizeF(), points);
            // Where `part` ends in the row.
            const auto ends = [row](QQuickItem *part) {
                return part->mapToItem(row, QPointF(part->width(), 0)).x();
            };
            const bool whole = style == "compact" || points < 24;
            const auto fits = [&] {
                if (ends(state) > row->width() - 8 + 0.5) {
                    return false;
                }
                if (whole) {
                    return qRound(state->width()) >= qFloor(state->implicitWidth());
                }
                // The glyph, with the ellipsis after the word's start, in the room the label has
                // past its padding.
                const QString glyph =
                    w.bridge.findings()
                        ->data(w.bridge.findings()->index(at), FindingsModel::GlyphRole)
                        .toString();
                const qreal room = state->width() - state->property("leftPadding").toReal();
                const QFontMetricsF metrics(state->property("font").value<QFont>());
                return state->property("truncated").toBool() &&
                       room >= metrics.horizontalAdvance(glyph + QStringLiteral(" …")) - 0.5;
            };
            QTRY_VERIFY2(fits(), qPrintable(QStringLiteral("the state ends at %1, %2 wide of %3")
                                                .arg(ends(state))
                                                .arg(state->width())
                                                .arg(state->implicitWidth())));
            for (const char *name : {"badge", "rowSeveral", "rowPlace", "rowTile"}) {
                QQuickItem *part = Shown::item(row, name);
                if (part && part->isVisible()) {
                    QVERIFY2(ends(part) <= row->width() - 8 + 0.5,
                             qPrintable(QStringLiteral("%1 ends at %2").arg(name).arg(ends(part))));
                    if (!whole && QLatin1String(name) != "badge" &&
                        QLatin1String(name) != "rowTile") {
                        QVERIFY2(part->width() < 0.5, name);
                    }
                }
            }
        }
        for (const char *name : {"nowBlock", "fixedBlock"}) {
            QQuickItem *block = Shown::item(details, name);
            QVERIFY(block->mapToItem(details, QPointF(block->width(), 0)).x() <= details->width());
        }
    }

    // The toolbar and the Find box in it, and the Controls that carry the list's and the details
    // panel's sizes, leave hover on, so that what is in them still follows the pointer where the
    // platform lets it: the Find box's ‹ and ›, the buttons under the video, the control bar's
    // among them, the list's scroll bar and the details' disclosure.
    void theToolbarAndTheListAndDetailsControlsKeepHoverOn() {
        QStyleHints *hints = QGuiApplication::styleHints();
        const auto restore = qScopeGuard(
            [hints, was = hints->useHoverEffects()] { hints->setUseHoverEffects(was); });
        hints->setUseHoverEffects(true);
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        for (const char *name :
             {"findPrevious", "findNext", "rejectButton", "acceptButton", "cancelButton",
              "saveButton", "undoButton", "playButton", "back5Button", "popButton",
              "previousButton", "nextButton", "findingsScrollBar", "technical"}) {
            QQuickItem *item = w.item(name);
            QVERIFY2(item, name);
            QVERIFY2(item->property("hoverEnabled").toBool(), name);
        }
    }

    // File ▸ Settings… opens Settings, above Close: a dialog's window of its own, titled, modal and
    // transient for the window, which opens with the keys at its contents' size and can grow, and
    // which a click in the window beside it leaves open. Chosen again while it is open, as a menu
    // bar that still offers it could, it stays the one Settings window, with the keys. A choice in
    // it applies at once, so it has no button to confirm or cancel one, and closes as a window
    // does: Escape, Ctrl+W and the title bar's close button each close it and give review its keys
    // back, and none asks review anything; closed, it leaves Ctrl+W to File ▸ Close.
    void settingsOpensFromTheFileMenuAndClosesAsAWindowDoes() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QObject *file = w.menu("&File");
        QVERIFY(file);
        const auto entry = [file](int index) {
            QQuickItem *at = nullptr;
            QMetaObject::invokeMethod(file, "itemAt", Q_RETURN_ARG(QQuickItem *, at),
                                      Q_ARG(int, index));
            return at;
        };
        for (int i = 0; i <= 11; ++i) {
            QVERIFY(entry(i));
        }
        QCOMPARE(entry(0)->property("action").value<QObject *>(), w.find("checkAFolderAction"));
        QCOMPARE(entry(1)->property("action").value<QObject *>(), w.find("openReview"));
        QVERIFY(entry(2)->inherits("QQuickMenuSeparator"));
        QCOMPARE(entry(3)->property("action").value<QObject *>(), w.find("recheckEpisode"));
        QCOMPARE(entry(4)->property("action").value<QObject *>(), w.find("applyFixes"));
        QCOMPARE(entry(5)->property("action").value<QObject *>(), w.find("previewFixes"));
        QCOMPARE(entry(6)->property("action").value<QObject *>(), w.find("cancelJob"));
        QVERIFY(entry(7)->inherits("QQuickMenuSeparator"));
        QCOMPARE(entry(8)->property("action").value<QObject *>(), w.find("settings"));
        QVERIFY(entry(9)->inherits("QQuickMenuSeparator"));
        QCOMPARE(entry(10)->property("action").value<QObject *>(), w.find("close"));
        QCOMPARE(entry(11)->property("action").value<QObject *>(), w.find("quit"));
        QObject *item = w.find("settings");
        QCOMPARE(item->property("text").toString(), "&Settings…");
        QCOMPARE(item->property("shortcut").toString(), "Ctrl+,");
        QQuickWindow *sw = w.settingsWindow();
        QVERIFY(sw);
        QCOMPARE(sw->title(), "Settings");
        QCOMPARE(sw->flags() & Qt::WindowType_Mask, Qt::Dialog);
        QCOMPARE(sw->transientParent(), w.window);
        QCOMPARE(sw->modality(), Qt::ApplicationModal);
        QVERIFY(!sw->isVisible());
        // No footer, and no button shown but the radio buttons and Use the System Size: its
        // sample's blocks, which never edit, keep their edit's buttons hidden.
        QVERIFY(!sw->property("footer").value<QQuickItem *>());
        QStringList buttons;
        const std::function<void(QQuickItem *)> gather = [&buttons, &gather](QQuickItem *in) {
            if (!in->isVisible()) {
                return;
            }
            if (in->inherits("QQuickAbstractButton") && !in->inherits("QQuickRadioButton")) {
                buttons << in->objectName();
            }
            const QList<QQuickItem *> children = in->childItems();
            for (QQuickItem *child : children) {
                gather(child);
            }
        };
        gather(sw->contentItem());
        QCOMPARE(buttons, QStringList{"systemSize"});
        const qsizetype from = w.bridge.sent.size();
        bool first = true;
        for (const QString way : {"Escape", "Ctrl+W", "title bar"}) {
            QVERIFY(QMetaObject::invokeMethod(item, "trigger"));
            QTRY_VERIFY2(sw->isVisible(), qPrintable(way));
            QTRY_COMPARE(QGuiApplication::focusWindow(), sw);
            QCOMPARE(sw->width(), sw->minimumWidth());
            QCOMPARE(sw->height(), sw->minimumHeight());
            QVERIFY2(sw->maximumWidth() > sw->minimumWidth(), qPrintable(way));
            QTest::mouseClick(w.window, Qt::LeftButton, {}, QPoint(4, 4));
            QVERIFY2(sw->isVisible(), qPrintable(way));
            if (first) {
                first = false;
                QVERIFY(QMetaObject::invokeMethod(item, "trigger"));
                QVERIFY(sw->isVisible());
                QTRY_COMPARE(QGuiApplication::focusWindow(), sw);
                QWindowList others;
                const QWindowList windows = QGuiApplication::topLevelWindows();
                for (QWindow *each : windows) {
                    if (each->isVisible() && each != w.window) {
                        others << each;
                    }
                }
                QCOMPARE(others.size(), 1);
                QCOMPARE(others.first(), sw);
            }
            if (way == "Escape") {
                QTest::keyClick(sw, Qt::Key_Escape);
            } else if (way == "Ctrl+W") {
                QTest::keyClick(sw, Qt::Key_W, Qt::ControlModifier);
            } else {
                // What the title bar's close button asks.
                sw->close();
            }
            QTRY_VERIFY2(!sw->isVisible(), qPrintable(way));
            QVERIFY2(w.window->property("keysToReview").toBool(), qPrintable(way));
            QCOMPARE(w.since(from), QStringList());
        }
        // The window manager gives the keys back to the window, which offscreen has none to do.
        // Closed, Settings leaves Ctrl+W to File ▸ Close, which quits.
        w.window->requestActivate();
        QVERIFY(QTest::qWaitForWindowActive(w.window));
        QTest::keyClick(w.window, Qt::Key_W, Qt::ControlModifier);
        QCOMPARE(w.since(from), (QStringList{"Interrupt"}));
    }

    // While Settings is open nothing of the window's reaches review, the quit keys among them, and
    // nothing reaches the video: no key typed into Settings, where a person's keys go and where Qt
    // still matches the window's shortcuts, nor given to the window, and no menu item of review's,
    // chosen as a menu bar outside the window could choose it. Settings' own keys work, Down
    // choosing the next palette at once, and Escape closing it. Closed, the keys are review's
    // again; opened again on another palette, its button has them, so that Down moves on from it.
    void settingsHoldsBackEveryKeyOfReviewsWhileItIsOpen() {
        const auto restore = qScopeGuard([] { useColours(Colours::Default); });
        Shown w({media()});
        QSignalSpy finished(&w.bridge, &SessionBridge::finished);
        QSignalSpy played(&w.player, &PlayerPort::reported);
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QTRY_VERIFY(w.delegate(0));
        QQuickWindow *sw = w.settingsWindow();
        QVERIFY(sw);
        // Every key of every menu item and shortcut the window has, but Settings' own: its menu
        // item's, and those of its window, which is the window's child.
        QList<QKeySequence> keys;
        const QList<QObject *> own = sw->findChildren<QObject *>();
        const QList<QObject *> all = w.window->findChildren<QObject *>();
        for (QObject *each : all) {
            if (own.contains(each)) {
                continue;
            }
            if (each->inherits("QQuickAction") && each->objectName() != "settings") {
                const QKeySequence key(each->property("shortcut").toString());
                if (!key.isEmpty()) {
                    keys << key;
                }
            } else if (each->inherits("QQuickShortcut")) {
                const QVariantList sequences = each->property("sequences").toList();
                for (const QVariant &sequence : sequences) {
                    keys << QKeySequence(sequence.toString());
                }
                const QKeySequence one(each->property("sequence").toString());
                if (!one.isEmpty()) {
                    keys << one;
                }
            }
        }
        for (const QKeySequence &key :
             {QKeySequence("A"), QKeySequence("E"), QKeySequence("Space"), QKeySequence("J"),
              QKeySequence("Q"), QKeySequence("Ctrl+W"), QKeySequence("Ctrl+Q"),
              QKeySequence("Down"), QKeySequence("Ctrl+C"), QKeySequence("Ctrl+F"),
              QKeySequence("Home"), QKeySequence("Shift+G"), QKeySequence("PgDown"),
              QKeySequence("Ctrl+1"), QKeySequence("Ctrl+2")}) {
            QVERIFY2(keys.contains(key), qPrintable(key.toString()));
        }
        // Copy Subtitle Line asks review nothing: what it would copy is held back too.
        QGuiApplication::clipboard()->setText(QStringLiteral("held before Settings"));

        QTest::keyClick(w.window, Qt::Key_Comma, Qt::ControlModifier);
        QTRY_VERIFY(sw->isVisible());
        // Settings has the keys, and in it the palette chosen.
        QTRY_COMPARE(QGuiApplication::focusWindow(), sw);
        QTRY_COMPARE(sw->activeFocusItem(), w.settingsItem("colours0"));
        const qsizetype from = w.bridge.sent.size();
        const QString status = w.bridge.statusLine();
        for (const QKeySequence &key : std::as_const(keys)) {
            // The arrows choose palettes while Settings is open, and Ctrl+W closes it; the presses
            // after the loop prove that none of them reaches a review action either.
            if (key == QKeySequence("Down") || key == QKeySequence("Up") ||
                key == QKeySequence("Left") || key == QKeySequence("Right") ||
                key == QKeySequence("Ctrl+W")) {
                continue;
            }
            for (QQuickWindow *to : {sw, w.window}) {
                const QString sent =
                    key.toString() + (to == sw ? " in Settings" : " in the window");
                QTest::keyClick(to, key[0].key(), key[0].keyboardModifiers());
                QVERIFY2(w.since(from).isEmpty(),
                         qPrintable(sent + ": " + w.since(from).join(" | ")));
                QVERIFY2(sw->isVisible(), qPrintable(sent));
            }
        }
        // Each of review's menu items, chosen as a menu bar outside the window could choose it.
        for (QObject *each : all) {
            if (each->inherits("QQuickAction") && each->objectName() != "settings" &&
                !own.contains(each)) {
                QVERIFY(QMetaObject::invokeMethod(each, "trigger"));
                QVERIFY2(w.since(from).isEmpty(),
                         qPrintable(each->objectName() + ": " + w.since(from).join(" | ")));
            }
        }
        QCOMPARE(w.settings.colours(), "default");
        QTest::qWait(100);
        QCOMPARE(w.since(from), QStringList());
        // Find asks review nothing, so it is seen by its field, which would take the window's keys.
        QVERIFY(!w.item("findField")->hasActiveFocus());
        QCOMPARE(QGuiApplication::clipboard()->text(), "held before Settings");
        QCOMPARE(played.count(), 0);
        QCOMPARE(finished.count(), 0);
        QCOMPARE(w.bridge.statusLine(), status);
        // Given to the window, Ctrl+W is matched, as every key is, against the shortcuts of the
        // windows Qt counts active, whichever window it is given to: Settings, which has the keys,
        // and the window it is over. Close, disabled, sends nothing, and Settings' own Ctrl+W
        // closes it.
        QTest::keyClick(w.window, Qt::Key_W, Qt::ControlModifier);
        QCOMPARE(w.since(from), QStringList());
        QTRY_VERIFY(!sw->isVisible());
        QVERIFY(QMetaObject::invokeMethod(w.find("settings"), "trigger"));
        QTRY_VERIFY(sw->isVisible());
        QTRY_COMPARE(sw->activeFocusItem(), w.settingsItem("colours0"));

        QTest::keyClick(sw, Qt::Key_Down);
        QCOMPARE(w.settings.colours(), "deuteran");
        const Tones deuteran = tones(Colours::Deuteran, dark());
        QCOMPARE(Shown::item(w.delegate(0), "rowState")->property("color").value<QColor>(),
                 deuteran.pending);
        QQuickItem *sample = w.settingsItem("sampleNow");
        QVERIFY(sample);
        QCOMPARE(Shown::item(sample, "blockBar")->property("color").value<QColor>(), deuteran.old);
        QCOMPARE(Shown::text(sample, "blockLine"), w.bridge.sample()->now());
        QCOMPARE(sw->activeFocusItem(), w.settingsItem("colours1"));
        QTest::keyClick(sw, Qt::Key_Up);
        QCOMPARE(w.settings.colours(), "default");
        QCOMPARE(sw->activeFocusItem(), w.settingsItem("colours0"));
        QTest::keyClick(sw, Qt::Key_Right);
        QCOMPARE(w.settings.colours(), "deuteran");
        QCOMPARE(sw->activeFocusItem(), w.settingsItem("colours1"));
        QTest::keyClick(sw, Qt::Key_Left);
        QCOMPARE(w.settings.colours(), "default");
        QCOMPARE(sw->activeFocusItem(), w.settingsItem("colours0"));
        QCOMPARE(w.since(from), QStringList());

        QTest::keyClick(sw, Qt::Key_Escape);
        QTRY_VERIFY(!sw->isVisible());
        // The window manager gives the keys back to the window Settings was over, which offscreen
        // has none to do.
        w.window->requestActivate();
        QVERIFY(QTest::qWaitForWindowActive(w.window));
        QTest::keyClick(w.window, Qt::Key_J);
        QCOMPARE(w.since(from), QStringList{"Move 1"});
        w.settings.setColours(QStringLiteral("protan"));
        QTest::keyClick(w.window, Qt::Key_Comma, Qt::ControlModifier);
        QTRY_VERIFY(sw->isVisible());
        QTRY_COMPARE(sw->activeFocusItem(), w.settingsItem("colours2"));
        QTest::keyClick(sw, Qt::Key_Down);
        QCOMPARE(w.settings.colours(), "tritan");
        QTest::keyClick(sw, Qt::Key_Escape);
        QTRY_VERIFY(!sw->isVisible());
        QCOMPARE(w.settings.layout(), "list");
    }

    // In Settings each part's size steps by half a point and says so in points; a step sets that
    // part's size at once, and the system size puts all three back.
    void settingsSetsEachPartsSizeInHalfPoints() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickWindow *sw = w.settingsWindow();
        QVERIFY(sw);
        QTest::keyClick(w.window, Qt::Key_Comma, Qt::ControlModifier);
        QTRY_VERIFY(sw->isVisible());
        // The keys typed below go where a person's do, to Settings once it has them.
        QTRY_COMPARE(QGuiApplication::focusWindow(), sw);
        const qreal platform = w.settings.windowTextSize();
        const std::vector<std::pair<const char *, std::function<qreal()>>> parts = {
            {"windowSize", [&w] { return w.settings.windowTextSize(); }},
            {"listSize", [&w] { return w.settings.listTextSize(); }},
            {"detailsSize", [&w] { return w.settings.detailsTextSize(); }}};
        for (const auto &[name, kept] : parts) {
            QQuickItem *box = w.settingsItem(name);
            QVERIFY2(box, name);
            QCOMPARE(box->property("value").toInt(), qRound(platform * 2));
            QCOMPARE(box->property("from").toInt(), 12);
            QCOMPARE(box->property("to").toInt(), 48);
            QCOMPARE(box->property("displayText").toString(),
                     WindowSettings::sizeWords(qRound(platform * 2)));
            QVERIFY(QMetaObject::invokeMethod(box, "forceActiveFocus"));
            QTest::keyClick(sw, Qt::Key_Up);
            QCOMPARE(kept(), platform + 0.5);
            QCOMPARE(box->property("displayText").toString(),
                     WindowSettings::sizeWords(qRound(platform * 2) + 1));
        }
        QCOMPARE(w.item("title")->property("font").value<QFont>().pointSizeF(), platform + 0.5);
        w.click(sw, w.settingsItem("systemSize"));
        QCOMPARE(w.settings.windowTextSize(), platform);
        QCOMPARE(w.settings.listTextSize(), platform);
        QCOMPARE(w.settingsItem("detailsSize")->property("value").toInt(), qRound(platform * 2));
    }

    // Each size box is as wide as the style makes a box saying the widest size, and 2 px more. A
    // step of the list's or the details panel's box leaves every width as it is: at every size from
    // the first to the last, with the window's text at the platform's size and at 24 pt, both
    // keep one width, the three boxes share it, and no size shown is cut. A step of the window's
    // own box changes the text all three are drawn in, and so all three widths alike: at each of
    // its sizes the three share one width and none is cut. Stepped by a person's keys from a whole
    // point to a half and back, a box keeps its width; and typed into, it takes no size.
    void aSizeBoxKeepsOneWidthAtEverySize() {
        Shown w({media()});
        const auto restore = qScopeGuard([&w] { w.settings.useSystemTextSizes(); });
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickWindow *sw = w.settingsWindow();
        QVERIFY(sw);
        QVERIFY(QMetaObject::invokeMethod(w.find("settings"), "trigger"));
        QTRY_VERIFY(sw->isVisible());
        QQuickItem *window = w.settingsItem("windowSize");
        QQuickItem *list = w.settingsItem("listSize");
        QQuickItem *details = w.settingsItem("detailsSize");
        QQuickItem *widest = w.settingsItem("widestSize");
        QVERIFY(window && list && details && widest);
        const QList<QQuickItem *> boxes = {window, list, details};
        const int from = window->property("from").toInt();
        const int to = window->property("to").toInt();
        QCOMPARE(from, w.settings.leastHalfPoints());
        QCOMPARE(to, w.settings.mostHalfPoints());
        QCOMPARE(to - from + 1, 37);
        for (QQuickItem *box : boxes) {
            QVERIFY2(!box->property("editable").toBool(), qPrintable(box->objectName()));
        }
        // Whether `box` says `halfPoints`.
        const auto says = [](QQuickItem *box, int halfPoints) {
            auto *shown = box->property("contentItem").value<QQuickItem *>();
            return shown->property("text").toString() == WindowSettings::sizeWords(halfPoints);
        };
        // Whether the layout has given every box the width it asks for.
        const auto settled = [&boxes] {
            return std::all_of(boxes.begin(), boxes.end(), [](QQuickItem *box) {
                return box->width() == box->implicitWidth();
            });
        };
        // The boxes not `wide`, asked or given, not 2 px wider than the box saying the widest
        // size, or whose size is cut, each by its name, its width and what it says.
        const auto off = [&boxes, widest](qreal wide) {
            QStringList odd;
            for (QQuickItem *box : boxes) {
                auto *shown = box->property("contentItem").value<QQuickItem *>();
                if (box->width() != wide || box->implicitWidth() != wide ||
                    box->implicitWidth() != widest->implicitWidth() + 2 ||
                    shown->implicitWidth() > shown->width() + 0.5) {
                    odd << QStringLiteral("%1 %2 %3")
                               .arg(box->objectName())
                               .arg(box->width())
                               .arg(shown->property("text").toString());
                }
            }
            return odd;
        };

        for (const std::optional<qreal> windowText :
             {std::optional<qreal>(), std::optional<qreal>(24.0)}) {
            if (windowText) {
                w.settings.setWindowTextSize(*windowText);
            }
            QTRY_VERIFY(settled());
            const qreal wide = window->width();
            for (int halfPoints = from; halfPoints <= to; ++halfPoints) {
                w.settings.setListTextSize(halfPoints / 2.0);
                w.settings.setDetailsTextSize(halfPoints / 2.0);
                QTRY_VERIFY(says(list, halfPoints) && says(details, halfPoints));
                QTRY_VERIFY(settled());
                QCOMPARE(off(wide), QStringList());
            }
        }
        for (int halfPoints = from; halfPoints <= to; ++halfPoints) {
            w.settings.setWindowTextSize(halfPoints / 2.0);
            QTRY_VERIFY(says(window, halfPoints));
            QTRY_VERIFY(settled());
            QCOMPARE(off(window->width()), QStringList());
        }

        QTRY_COMPARE(QGuiApplication::focusWindow(), sw);
        w.settings.setListTextSize(20);
        QTRY_VERIFY(says(list, 40));
        QTRY_VERIFY(settled());
        const qreal wide = list->width();
        QVERIFY(QMetaObject::invokeMethod(list, "forceActiveFocus"));
        QTRY_VERIFY(list->hasActiveFocus());
        for (const auto &[key, halfPoints] :
             {std::pair(Qt::Key_Up, 41), std::pair(Qt::Key_Down, 40)}) {
            QTest::keyClick(sw, key);
            QTRY_VERIFY(says(list, halfPoints));
            QCOMPARE(w.settings.listTextSize(), halfPoints / 2.0);
            QTRY_VERIFY(settled());
            QCOMPARE(off(wide), QStringList());
        }
        // Its words chosen whole, so that digits typed would take their place were it editable.
        QTest::keyClick(sw, Qt::Key_A, Qt::ControlModifier);
        for (const Qt::Key key : {Qt::Key_1, Qt::Key_2, Qt::Key_Return}) {
            QTest::keyClick(sw, key);
        }
        QTest::qWait(50);
        QCOMPARE(list->property("value").toInt(), 40);
        QCOMPARE(w.settings.listTextSize(), 20.0);
        QVERIFY(says(list, 40));
    }

    // Settings' last section, Video, sits under Use the System Size: a line between it and Text
    // Size, as between Colours and Text Size; its heading, bold and as large as the others; and
    // the label Switching Rows beside its two choices, which each say what they do.
    void theVideoSectionSitsUnderTextSizeWithItsTwoChoices() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickWindow *sw = w.settingsWindow();
        QVERIFY(sw);
        QVERIFY(QMetaObject::invokeMethod(w.find("settings"), "trigger"));
        QTRY_VERIFY(sw->isVisible());
        QList<QQuickItem *> column;
        for (const char *name :
             {"systemSize", "videoSeparator", "videoHeading", "followsOn", "followsOff"}) {
            QQuickItem *each = w.settingsItem(name);
            QVERIFY2(each, name);
            column << each;
        }
        QQuickItem *heading = w.settingsItem("videoHeading");
        QQuickItem *label = w.settingsItem("switchingLabel");
        QQuickItem *on = w.settingsItem("followsOn");
        QQuickItem *off = w.settingsItem("followsOff");
        QVERIFY(label);
        // Each item that starts above the bottom of the one before it, by its name.
        const auto outOfOrder = [&column] {
            QStringList over;
            for (qsizetype at = 1; at < column.size(); ++at) {
                const QQuickItem *upper = column[at - 1];
                const QQuickItem *lower = column[at];
                if (lower->mapToScene(QPointF(0, 0)).y() <
                    upper->mapToScene(QPointF(0, upper->height())).y() - 0.5) {
                    over << lower->objectName();
                }
            }
            return over;
        };
        QTRY_COMPARE(outOfOrder(), QStringList());
        QCOMPARE(heading->property("text").toString(), "Video");
        const QFont headingFont = heading->property("font").value<QFont>();
        QVERIFY(headingFont.bold());
        QCOMPARE(headingFont.pointSizeF(), sw->property("font").value<QFont>().pointSizeF() + 2);
        QCOMPARE(label->property("text").toString(), "Switching rows:");
        QCOMPARE(on->property("text").toString(), "Switches the video");
        QCOMPARE(off->property("text").toString(),
                 "Leaves it; double-click a row to show it there");
        const qreal labelEnd = label->mapToScene(QPointF(label->width(), 0)).x();
        for (QQuickItem *choice : {on, off}) {
            QVERIFY2(labelEnd <= choice->mapToScene(QPointF(0, 0)).x() + 0.5,
                     qPrintable(choice->objectName()));
        }
    }

    // A Video choice applies at once and is kept, as each of Settings' choices is: kept off,
    // Settings opens on Leaves It; a click on Switches the Video sets it on, the palette as it
    // was, and opened again Settings shows it on.
    void theVideoChoiceAppliesAtOnceAndIsKept() {
        QTemporaryDir kept;
        QVERIFY(kept.isValid());
        const QString file = kept.filePath("subcheck-qt.conf");
        QSettings(file, QSettings::IniFormat).setValue("video/follows", false);
        Shown w({media()}, kept.path());
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QObject *open = w.find("settings");
        QVERIFY(open);
        QQuickWindow *sw = w.settingsWindow();
        QVERIFY(sw);
        QVERIFY(QMetaObject::invokeMethod(open, "trigger"));
        QTRY_VERIFY(sw->isVisible());
        QQuickItem *on = w.settingsItem("followsOn");
        QQuickItem *off = w.settingsItem("followsOff");
        QVERIFY(on && off);
        QVERIFY(off->property("checked").toBool());
        QVERIFY(!on->property("checked").toBool());
        w.click(sw, on);
        QVERIFY(w.settings.videoFollows());
        QCOMPARE(QSettings(file, QSettings::IniFormat).value("video/follows").toString(), "true");
        QVERIFY(on->property("checked").toBool());
        QVERIFY(!off->property("checked").toBool());
        QVERIFY(w.settingsItem("colours0")->property("checked").toBool());
        QTRY_COMPARE(QGuiApplication::focusWindow(), sw);
        QTest::keyClick(sw, Qt::Key_Escape);
        QTRY_VERIFY(!sw->isVisible());
        QVERIFY(QMetaObject::invokeMethod(open, "trigger"));
        QTRY_VERIFY(sw->isVisible());
        QVERIFY(on->property("checked").toBool());
        QVERIFY(!off->property("checked").toBool());
    }

    // The Video choices take the keys as the palettes do. Settings still opens with the palette's
    // radio button holding them; Tab from Use the System Size gives them to a choice; and there
    // the arrows choose, Up and Left the first and Down and Right the second, stopping at the
    // ends, each choice kept at once and the keys following it.
    void theVideoChoicesTakeTheKeysAndTheArrows() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickWindow *sw = w.settingsWindow();
        QVERIFY(sw);
        QVERIFY(QMetaObject::invokeMethod(w.find("settings"), "trigger"));
        QTRY_VERIFY(sw->isVisible());
        QTRY_COMPARE(QGuiApplication::focusWindow(), sw);
        QTRY_COMPARE(sw->activeFocusItem(), w.settingsItem("colours0"));
        QQuickItem *system = w.settingsItem("systemSize");
        QQuickItem *on = w.settingsItem("followsOn");
        QQuickItem *off = w.settingsItem("followsOff");
        QVERIFY(system && on && off);
        QVERIFY(QMetaObject::invokeMethod(system, "forceActiveFocus"));
        QTRY_COMPARE(sw->activeFocusItem(), system);
        QTest::keyClick(sw, Qt::Key_Tab);
        QTRY_VERIFY(sw->activeFocusItem() == on || sw->activeFocusItem() == off);
        QVERIFY(w.settings.videoFollows());
        const QString file = w.own.filePath("subcheck-qt.conf");
        for (const auto &[key, follows] :
             {std::pair(Qt::Key_Down, false), std::pair(Qt::Key_Down, false),
              std::pair(Qt::Key_Up, true), std::pair(Qt::Key_Right, false),
              std::pair(Qt::Key_Right, false), std::pair(Qt::Key_Left, true),
              std::pair(Qt::Key_Left, true)}) {
            const QString pressed = QKeySequence(key).toString();
            QTest::keyClick(sw, key);
            QQuickItem *chosen = follows ? on : off;
            QVERIFY2(w.settings.videoFollows() == follows, qPrintable(pressed));
            QCOMPARE(QSettings(file, QSettings::IniFormat).value("video/follows").toString(),
                     follows ? "true" : "false");
            QVERIFY2(chosen->property("checked").toBool(), qPrintable(pressed));
            QCOMPARE(sw->activeFocusItem(), chosen);
        }
        QCOMPARE(w.settings.colours(), "default");
    }

    // Settings' Video choice reaches review as it is made: a click on either choice, and each arrow
    // that changes it, is sent at once, alone. Turned on while the video is open on another row
    // than the selection, the video comes to the selection: review asks to be woken at once, and
    // the player is handed the moment O opens on the selected row.
    void aVideoChoiceInSettingsReachesReviewAtOnce() {
        // Declared before the window, whose bridge's handler writes it, so that it outlives it.
        std::vector<subcheck_ffi::Moment> opens;
        Shown w({media()});
        recordOpens(w, opens);
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QObject *open = w.find("settings");
        QQuickWindow *sw = w.settingsWindow();
        QVERIFY(open && sw);
        QVERIFY(QMetaObject::invokeMethod(open, "trigger"));
        QTRY_VERIFY(sw->isVisible());
        QTRY_COMPARE(QGuiApplication::focusWindow(), sw);
        QQuickItem *on = w.settingsItem("followsOn");
        QQuickItem *off = w.settingsItem("followsOff");
        QVERIFY(on && off);
        qsizetype from = w.bridge.sent.size();
        w.click(sw, off);
        QCOMPARE(w.since(from), QStringList{"SetFollowing off"});
        w.click(sw, on);
        QCOMPARE(w.since(from), (QStringList{"SetFollowing off", "SetFollowing on"}));
        QVERIFY(QMetaObject::invokeMethod(on, "forceActiveFocus"));
        QTRY_COMPARE(sw->activeFocusItem(), on);
        from = w.bridge.sent.size();
        QTest::keyClick(sw, Qt::Key_Down);
        QCOMPARE(w.since(from), QStringList{"SetFollowing off"});
        QTest::keyClick(sw, Qt::Key_Up);
        QCOMPARE(w.since(from), (QStringList{"SetFollowing off", "SetFollowing on"}));

        // Chosen off, the video stays on the first row as the selection moves on.
        w.click(sw, off);
        QTest::keyClick(sw, Qt::Key_Escape);
        QTRY_VERIFY(!sw->isVisible());
        // The window manager gives the keys back to the window Settings was over, which offscreen
        // has none to do.
        w.window->requestActivate();
        QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));
        from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_O);
        QTRY_COMPARE(opens.size(), std::size_t(1));
        QTest::keyClick(w.window, Qt::Key_J);
        QTRY_COMPARE(w.bridge.selected(), 1);
        const QString left = notSentAlone(w, from, {"Play", "Move 1"});
        QVERIFY2(left.isEmpty(), qPrintable(left));

        QVERIFY(QMetaObject::invokeMethod(open, "trigger"));
        QTRY_VERIFY(sw->isVisible());
        from = w.bridge.sent.size();
        w.click(sw, on);
        QTRY_COMPARE(w.since(from), (QStringList{"SetFollowing on", "Wake"}));
        QTRY_COMPARE(opens.size(), std::size_t(2));
        QTRY_COMPARE(QGuiApplication::focusWindow(), sw);
        QTest::keyClick(sw, Qt::Key_Escape);
        QTRY_VERIFY(!sw->isVisible());
        w.window->requestActivate();
        QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));
        QCOMPARE(notOnTheSelected(w, opens), QString());
    }

    // Every setting is in reach at the largest sizes, on a screen shorter than Settings at 24 pt.
    // Raised to 24 pt while Settings is open, its window grows at once, so that no palette's name,
    // size or button is cut short or reaches past its edge, but grows no taller than four fifths
    // of the screen: what that has no room for scrolls into view, the Video section's last choice
    // the last of it. Closed and opened again, it opens at that size. At each size all of it
    // shows, or its window is as tall as it is allowed.
    void everySettingIsInReachAtTheLargestSizes() {
        Shown w({media()});
        const auto restore = qScopeGuard([&w] { w.settings.useSystemTextSizes(); });
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QObject *open = w.find("settings");
        QVERIFY(open);
        QQuickWindow *sw = w.settingsWindow();
        QVERIFY(sw);
        QQuickItem *scroll = w.settingsItem("settingsScroll");
        QVERIFY(scroll);
        // The window at its least size on the shorter of the tests' two screens, and Settings
        // with it, where a window manager would place it, over the window: offscreen has none, and
        // leaves a window where it is put.
        const QList<QScreen *> screens = QGuiApplication::screens();
        QScreen *shorter = *std::min_element(screens.begin(), screens.end(), [](auto *a, auto *b) {
            return a->geometry().height() < b->geometry().height();
        });
        w.window->resize(w.window->minimumSize());
        w.window->setPosition(shorter->availableGeometry().topLeft());
        sw->setScreen(shorter);
        sw->setPosition(shorter->availableGeometry().topLeft());
        QTRY_COMPARE(w.window->screen(), shorter);
        const int allowed = qFloor(0.8 * shorter->geometry().height());
        // The settings cut short or reaching past the window's right edge, each by its name.
        const auto cut = [&w, sw] {
            QStringList off;
            for (const char *name :
                 {"colours0", "colours1", "colours2", "colours3", "colours4", "windowSize",
                  "listSize", "detailsSize", "systemSize", "followsOn", "followsOff"}) {
                QQuickItem *setting = w.settingsItem(name);
                if (!setting) {
                    off << QStringLiteral("no %1").arg(name);
                } else if (setting->width() < setting->implicitWidth() - 0.5 ||
                           setting->mapToScene(QPointF(setting->width(), 0)).x() >
                               sw->width() + 0.5) {
                    off << QString::fromLatin1(name);
                }
            }
            return off;
        };
        const auto allOrAsTallAsAllowed = [sw, scroll, allowed] {
            return scroll->property("contentHeight").toReal() <= scroll->height() + 0.5 ||
                   sw->height() >= allowed;
        };
        // Whether all of `of` is inside the scroll view, as the scene draws them.
        const auto inView = [scroll](QQuickItem *of) {
            const QRectF at = of->mapRectToScene(QRectF(0, 0, of->width(), of->height()));
            const QRectF in =
                scroll->mapRectToScene(QRectF(0, 0, scroll->width(), scroll->height()));
            return at.left() >= in.left() - 0.5 && at.top() >= in.top() - 0.5 &&
                   at.right() <= in.right() + 0.5 && at.bottom() <= in.bottom() + 0.5;
        };

        QVERIFY(QMetaObject::invokeMethod(open, "trigger"));
        QTRY_VERIFY(sw->isVisible());
        QCOMPARE(sw->screen(), shorter);
        QTRY_COMPARE(cut(), QStringList());
        QVERIFY(allOrAsTallAsAllowed());

        w.settings.setWindowTextSize(24);
        w.settings.setListTextSize(24);
        w.settings.setDetailsTextSize(24);
        QTRY_COMPARE(cut(), QStringList());
        QVERIFY2(sw->height() <= allowed,
                 qPrintable(QStringLiteral("%1 tall, %2 allowed").arg(sw->height()).arg(allowed)));
        QVERIFY(allOrAsTallAsAllowed());
        const qreal contentHeight = scroll->property("contentHeight").toReal();
        QVERIFY2(
            contentHeight > scroll->height(),
            qPrintable(
                QStringLiteral("%1 of content in %2").arg(contentHeight).arg(scroll->height())));
        auto *view = scroll->property("contentItem").value<QQuickItem *>();
        QVERIFY(view);
        view->setProperty("contentY", contentHeight - scroll->height());
        QTRY_VERIFY(inView(w.settingsItem("followsOff")));
        QTRY_COMPARE(QGuiApplication::focusWindow(), sw);
        QTest::keyClick(sw, Qt::Key_Escape);
        QTRY_VERIFY(!sw->isVisible());

        QVERIFY(QMetaObject::invokeMethod(open, "trigger"));
        QTRY_VERIFY(sw->isVisible());
        QCOMPARE(sw->screen(), shorter);
        QTRY_COMPARE(cut(), QStringList());
        QVERIFY(allOrAsTallAsAllowed());
    }

    // Made larger and closed, Settings opens again at its contents' size.
    void settingsOpensAgainAtItsContentsSize() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QObject *open = w.find("settings");
        QVERIFY(open);
        QQuickWindow *sw = w.settingsWindow();
        QVERIFY(sw);
        QVERIFY(QMetaObject::invokeMethod(open, "trigger"));
        QTRY_VERIFY(sw->isVisible());
        const QSize least = sw->minimumSize();
        QCOMPARE(sw->size(), least);
        sw->resize(least + QSize(120, 80));
        // Once the window has taken the size, as it takes a person's drag.
        QTRY_COMPARE(sw->contentItem()->size(), QSizeF(least + QSize(120, 80)));
        sw->close();
        QTRY_VERIFY(!sw->isVisible());
        QVERIFY(QMetaObject::invokeMethod(open, "trigger"));
        QTRY_VERIFY(sw->isVisible());
        QCOMPARE(sw->minimumSize(), least);
        QCOMPARE(sw->size(), least);
    }

    // Settings' labels sit level with the first line of what they name, whatever the sizes of the
    // two: Palette with the first palette's name, Sample with the sample's first line, Switching
    // Rows with the first choice's words.
    void settingsLabelsAreLevelWithWhatTheyName() {
        Shown w({media()});
        const auto restore = qScopeGuard([&w] { w.settings.useSystemTextSizes(); });
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QQuickWindow *sw = w.settingsWindow();
        QVERIFY(sw);
        QVERIFY(QMetaObject::invokeMethod(w.find("settings"), "trigger"));
        QTRY_VERIFY(sw->isVisible());
        const auto baseline = [](QQuickItem *of) {
            return of->mapToScene(QPointF(0, of->baselineOffset())).y();
        };
        // How far each label's baseline is from that of the first line of what it names, by the
        // label's name: the first palette's, the sample's label, the first line in it, and the
        // first choice's.
        const auto off = [&w, &baseline] {
            QStringList apart;
            QQuickItem *sample = w.settingsItem("sampleNow");
            const std::vector<std::pair<const char *, QQuickItem *>> pairs = {
                {"paletteLabel", w.settingsItem("colours0")},
                {"sampleLabel", sample ? Shown::item(sample, "blockLabel") : nullptr},
                {"switchingLabel", w.settingsItem("followsOn")}};
            for (const auto &[label, named] : pairs) {
                QQuickItem *beside = w.settingsItem(label);
                if (!beside || !named) {
                    apart << QStringLiteral("%1 or what it names missing").arg(label);
                } else if (qAbs(baseline(beside) - baseline(named)) > 1) {
                    apart << QStringLiteral("%1 %2").arg(label).arg(baseline(beside) -
                                                                    baseline(named));
                }
            }
            return apart;
        };
        QTRY_COMPARE(off(), QStringList());
        w.settings.setDetailsTextSize(24);
        QTRY_COMPARE(off(), QStringList());
        w.settings.setWindowTextSize(24);
        w.settings.setDetailsTextSize(6);
        QTRY_COMPARE(off(), QStringList());
    }

    // Review ending in an error while Settings is open closes Settings, which would otherwise
    // hold the keys from the window the error's dialog is in, and Settings cannot open again over
    // the dialog: the dialog opens, and Escape in the window closes it, which ends the window
    // with 1.
    void aFatalEndClosesSettingsForItsDialog() {
        Shown w({"no-such-run"});
        QSignalSpy finished(&w.bridge, &SessionBridge::finished);
        // Review not started until Settings is open.
        QVERIFY(w.show());
        QQuickWindow *sw = w.settingsWindow();
        QVERIFY(sw);
        QObject *settings = w.find("settings");
        QVERIFY(settings);
        QVERIFY(settings->property("enabled").toBool());
        QVERIFY(QMetaObject::invokeMethod(settings, "trigger"));
        QTRY_VERIFY(sw->isVisible());
        QTRY_COMPARE(QGuiApplication::focusWindow(), sw);
        QObject *fatal = w.find("fatal");
        QVERIFY(fatal);
        QVERIFY(!fatal->property("visible").toBool());
        w.bridge.start();
        QTRY_VERIFY(!sw->isVisible());
        QTRY_VERIFY(fatal->property("opened").toBool());
        QCOMPARE(finished.count(), 0);
        // Chosen now, as a menu bar that still offers it could, Settings stays closed.
        QVERIFY(!settings->property("enabled").toBool());
        QVERIFY(QMetaObject::invokeMethod(settings, "trigger"));
        QVERIFY(!sw->isVisible());
        // The window manager gives the keys back to the window Settings was over, which offscreen
        // has none to do.
        w.window->requestActivate();
        QVERIFY(QTest::qWaitForWindowActive(w.window));
        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_COMPARE(finished.count(), 1);
        QCOMPARE(finished[0][0].toInt(), 1);
    }

    // What Settings chooses is there when the next window over the same settings starts: its rows
    // are drawn in the kept palette and at the kept list size, Settings shows the Video choice
    // kept, and review is told it as it starts, before anything else.
    void whatSettingsChoosesIsThereAtTheNextStart() {
        const auto restore = qScopeGuard([] { useColours(Colours::Default); });
        QTemporaryDir kept;
        QVERIFY(kept.isValid());
        {
            Shown w({media()}, kept.path());
            QVERIFY(w.start());
            QTRY_COMPARE(w.rows(), 2);
            w.settings.setColours(QStringLiteral("protan"));
            w.settings.setListTextSize(14);
            w.settings.setVideoFollows(false);
        }
        // The palette drawn with is the process's, and outlives the window: put back to the
        // default, only the kept file can bring Protan back.
        useColours(Colours::Default);
        Shown w({media()}, kept.path());
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QCOMPARE(w.settings.colours(), "protan");
        QTRY_VERIFY(w.delegate(0));
        QQuickItem *row = w.delegate(0);
        QCOMPARE(Shown::item(row, "rowState")->property("color").value<QColor>(),
                 tones(Colours::Protan, dark()).pending);
        QCOMPARE(Shown::item(row, "rowLine")->property("font").value<QFont>().pointSizeF(), 14.0);
        QVERIFY(!w.settings.videoFollows());
        QQuickItem *off = w.settingsItem("followsOff");
        QVERIFY(off);
        QVERIFY(off->property("checked").toBool());
        QCOMPARE(w.bridge.sent.value(0), "SetFollowing off");
    }

    // Unset, a part's size is the platform's, which follows the desktop's font as it changes.
    void theWindowFollowsThePlatformsFontWhileItsSizeIsUnset() {
        const auto restore =
            qScopeGuard([was = QGuiApplication::font()] { QGuiApplication::setFont(was); });
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QFont larger = QGuiApplication::font();
        const qreal platform = w.settings.windowTextSize();
        larger.setPointSizeF(larger.pointSizeF() + 3);
        QSignalSpy changed(&w.settings, &WindowSettings::textSizesChanged);
        QGuiApplication::setFont(larger);
        QTRY_COMPARE(w.item("title")->property("font").value<QFont>().pointSizeF(), platform + 3);
        // Qt may send the event to each window too, which must not say it again.
        QTest::qWait(50);
        QCOMPARE(changed.count(), 1);
    }

    // Esc and OK each close the dialog, which ends the window with 1; a click beside it does not.
    void aFatalEndShowsItsDialogAndClosingItEndsWithOne() {
        for (const bool byButton : {false, true}) {
            Shown w({"no-such-run"});
            QSignalSpy finished(&w.bridge, &SessionBridge::finished);
            QVERIFY(w.start());
            QObject *dialog = w.find("fatal");
            QVERIFY(dialog);
            QTRY_VERIFY(dialog->property("opened").toBool());
            QCOMPARE(w.err.str(), "subcheck-qt: no run named no-such-run\n");
            QCOMPARE(finished.count(), 0);
            QTest::mouseClick(w.window, Qt::LeftButton, {}, QPoint(4, 4));
            QVERIFY(dialog->property("opened").toBool());
            QCOMPARE(finished.count(), 0);
            if (byButton) {
                auto *footer = dialog->property("footer").value<QQuickItem *>();
                QVERIFY(footer);
                QQuickItem *ok = Shown::button(footer, QStringLiteral("OK"));
                QVERIFY(ok);
                w.click(ok);
            } else {
                QTest::keyClick(w.window, Qt::Key_Escape);
            }
            QTRY_COMPARE(finished.count(), 1);
            QCOMPARE(finished[0][0].toInt(), 1);
        }
    }

    // Review ending in an error takes the video's window from the window while the error's dialog
    // shows, so that nothing of the video draws over the dialog, which the window draws in its
    // scene; and Pop Out waits, as the window has nothing left to show. The same whether review
    // ends before the window's first frame, as main.cpp starts it, with the video's window held,
    // or with it out, when the window takes the keys the pop-out had, so that Esc reaches the
    // dialog.
    void aFatalEndTakesTheVideoOutFromUnderItsDialog() {
        enum class Before { FirstFrame, Held, Out };
        for (const Before before : {Before::FirstFrame, Before::Held, Before::Out}) {
            const char *round = before == Before::FirstFrame ? "before the first frame"
                                : before == Before::Held     ? "held"
                                                             : "out";
            Shown w(before == Before::FirstFrame ? std::vector<std::string>{"no-such-run"}
                                                 : std::vector<std::string>{media()});
            QObject *dialog = w.find("fatal");
            QObject *container = w.find("videoContainer");
            QObject *popOut = w.find("popOutVideo");
            QVERIFY2(dialog && container && popOut, round);
            QVERIFY2(w.start(), round);
            if (before != Before::FirstFrame) {
                QTRY_COMPARE(w.rows(), 2);
                QQuickWindow *video = w.videoWindow();
                QVERIFY2(video, round);
                QTRY_VERIFY2(video->isVisible(), round);
                if (before == Before::Out) {
                    QVERIFY2(QMetaObject::invokeMethod(popOut, "trigger"), round);
                    QVERIFY2(w.window->property("videoOut").toBool(), round);
                    QVERIFY2(video->isVisible(), round);
                    QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(video));
                } else {
                    QCOMPARE(container->property("window").value<QWindow *>(), video);
                }
                emit w.bridge.eventArrived(subcheck_ffi::Event(
                    subcheck_ffi::Event::kEnded{std::string("fatal error"), {}}));
            }
            QTRY_VERIFY2(dialog->property("opened").toBool(), round);
            QVERIFY2(!container->property("window").value<QWindow *>(), round);
            QQuickWindow *video = w.videoWindow();
            QVERIFY2(video, round);
            QVERIFY2(!video->isVisible(), round);
            QVERIFY2(!popOut->property("enabled").toBool(), round);
            QQuickItem *rowBar = w.item("rowBar");
            QQuickItem *rowPop = rowBar ? Shown::item(rowBar, "popButton") : nullptr;
            QVERIFY2(rowPop && !rowPop->isEnabled(), round);
            if (before == Before::Out) {
                QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));
            }
        }
    }

    // Check Episode Again can be triggered from File menu, C shortcut, rowMenu, and sidebar
    // episodeMenu. QuestionDialog opens as Popup.Window with safe focus on Cancel, Escape/Cancel
    // sends Answer no, and Check Again runs the check with Checking… row marks and progress.
    void recheckFlowThroughMenuShortcutRowAndSidebar() {
        IsolatedStore store;
        QVERIFY(store.init());
        QVERIFY(store.copyFixture("typos.mkv", "typos - E01.mkv"));
        QVERIFY(store.copyFixture("typos.mkv", "typos - E02.mkv"));
        QVERIFY(store.scan());

        const auto env = store.isolateEnv();
        Shown w({store.mediaDir()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QTRY_VERIFY(w.item("episode0") && w.item("episode1"));

        QObject *dialog = w.find("questionDialog");
        QVERIFY(dialog);
        QCOMPARE(dialog->property("popupType").toInt(), 1); // Popup.Window
        QCOMPARE(w.item("counts")->property("text").toString(), w.bridge.counts());

        const auto verifyRecheckDialog = [&](const QString &expectedLabel,
                                             const QString &expectedPath) {
            QTRY_VERIFY(dialog->property("opened").toBool());
            QVERIFY(w.bridge.sent.contains("RecheckFile " + expectedPath));
            QQuickItem *heading = dialogItem(w, "questionHeading");
            QQuickItem *body = dialogItem(w, "questionBody");
            QQuickItem *cancel = dialogItem(w, "questionCancel");
            QQuickItem *accept = dialogItem(w, "questionAccept");
            QQuickItem *preview = dialogItem(w, "questionPreview");
            QVERIFY(heading && body && cancel && accept && preview);
            QVERIFY(heading->property("text").toString().startsWith(
                QStringLiteral("Check %1 again with ").arg(expectedLabel)));
            QVERIFY(body->property("text").toString().contains("language model"));
            QCOMPARE(cancel->property("text").toString(), QStringLiteral("Cancel"));
            QCOMPARE(accept->property("text").toString(), QStringLiteral("Check Again"));
            QVERIFY(!preview->isVisible());
            QTRY_VERIFY(cancel->hasActiveFocus());
        };

        // 1. File menu -> Check Episode Again…, dismissed by Escape (Answer no).
        QObject *fileMenu = w.menu("&File");
        QQuickItem *fileRecheck = actionItem(fileMenu, w.find("recheckEpisode"));
        QVERIFY(fileMenu && fileRecheck);
        qsizetype from = w.bridge.sent.size();
        QVERIFY(QMetaObject::invokeMethod(fileMenu, "open"));
        QTRY_VERIFY(fileMenu->property("opened").toBool());
        w.click(fileRecheck);
        QTRY_VERIFY(!fileMenu->property("visible").toBool());
        verifyRecheckDialog("E01", store.mediaPath() + "/typos - E01.mkv");
        if (QTest::currentTestFailed()) {
            return;
        }
        const qsizetype cancelFrom = w.bridge.sent.size();
        QTest::keyClick(dialogItem(w, "questionCancel")->window(), Qt::Key_Escape);
        QTRY_VERIFY(!dialog->property("visible").toBool());
        QCOMPARE(w.since(cancelFrom), QStringList{"Answer no"});
        QCOMPARE(
            w.since(from),
            (QStringList{"RecheckFile " + store.mediaPath() + "/typos - E01.mkv", "Answer no"}));
        w.window->requestActivate();
        QVERIFY(QTest::qWaitForWindowActive(w.window));

        // 2. Shortcut C, dismissed by clicking Cancel.
        from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_C);
        verifyRecheckDialog("E01", store.mediaPath() + "/typos - E01.mkv");
        if (QTest::currentTestFailed()) {
            return;
        }
        w.click(dialogItem(w, "questionCancel"));
        QTRY_VERIFY(!dialog->property("visible").toBool());
        QCOMPARE(
            w.since(from),
            (QStringList{"RecheckFile " + store.mediaPath() + "/typos - E01.mkv", "Answer no"}));
        w.window->requestActivate();
        QVERIFY(QTest::qWaitForWindowActive(w.window));

        // 3. rowMenu -> rowRecheck on row 0, dismissed by Cancel.
        QObject *rMenu = w.find("rowMenu");
        QVERIFY(rMenu);
        w.rightClick(w.delegate(0));
        QTRY_VERIFY(rMenu->property("opened").toBool());
        QQuickItem *rowRecheck = rowMenuItem(w, "rowRecheck");
        QVERIFY(rowRecheck && rowRecheck->property("enabled").toBool());
        from = w.bridge.sent.size();
        w.click(rowRecheck);
        QTRY_VERIFY(!rMenu->property("visible").toBool());
        verifyRecheckDialog("E01", store.mediaPath() + "/typos - E01.mkv");
        if (QTest::currentTestFailed()) {
            return;
        }
        w.click(dialogItem(w, "questionCancel"));
        QTRY_VERIFY(!dialog->property("visible").toBool());
        QCOMPARE(
            w.since(from),
            (QStringList{"RecheckFile " + store.mediaPath() + "/typos - E01.mkv", "Answer no"}));
        w.window->requestActivate();
        QVERIFY(QTest::qWaitForWindowActive(w.window));

        // Expand row 0 so E02's member row (row 2) is visible for Checking… mark verification.
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.rows(), 4);
        QTRY_VERIFY(w.delegate(2));

        // 4. Sidebar episodeMenu -> episodeRecheck on E02, then confirm Check Again while gated so
        // progress, sidebar stage, and Checking… in FindingRow and CompactRow are observed.
        QObject *epMenu = w.find("episodeMenu");
        QVERIFY(epMenu);
        w.rightClick(w.item("episode1"));
        QTRY_VERIFY(epMenu->property("opened").toBool());
        QQuickItem *epRecheck = rowMenuItem(w, "episodeRecheck");
        QVERIFY(epRecheck && epRecheck->property("enabled").toBool());
        store.setGate(true);
        const auto releaseGate = qScopeGuard([&] { store.setGate(false); });
        from = w.bridge.sent.size();
        w.click(epRecheck);
        QTRY_VERIFY(!epMenu->property("visible").toBool());
        verifyRecheckDialog("E02", store.mediaPath() + "/typos - E02.mkv");
        if (QTest::currentTestFailed()) {
            return;
        }
        w.click(dialogItem(w, "questionAccept"));
        QTRY_VERIFY(!dialog->property("visible").toBool());
        QCOMPARE(
            w.since(from),
            (QStringList{"RecheckFile " + store.mediaPath() + "/typos - E02.mkv", "Answer yes"}));

        QTRY_VERIFY(w.bridge.jobRunning());
        QTRY_VERIFY(w.item("counts")->property("text").toString().startsWith("Checking "));
        QTRY_COMPARE(Shown::text(w.item("episode1"), "entrySide"), QStringLiteral("Checking"));
        // FindingRow on member row 2 (E02) shows Checking…, while E01 (row 1) does not.
        QQuickItem *e02Mark = Shown::item(w.delegate(2), "rowMark");
        QQuickItem *e01Mark = Shown::item(w.delegate(1), "rowMark");
        QVERIFY(e02Mark && e01Mark);
        QTRY_COMPARE(e02Mark->property("text").toString(), QStringLiteral("Checking…"));
        QVERIFY(e02Mark->isVisible());
        QVERIFY(!e01Mark->isVisible());
        // Switching to CompactRow also shows Checking… while E02 is still checking.
        w.settings.setRowStyle(QStringLiteral("compact"));
        QTRY_VERIFY(w.delegate(2));
        QQuickItem *compactMark = Shown::item(w.delegate(2), "rowMark");
        QVERIFY(compactMark);
        QCOMPARE(compactMark->property("text").toString(), QStringLiteral("Checking…"));
        QVERIFY(compactMark->isVisible());
        w.settings.setRowStyle(QStringLiteral("twoLines"));

        store.setGate(false);
        QTRY_VERIFY(!w.bridge.jobRunning());
        QTRY_VERIFY(
            w.item("counts")->property("text").toString().startsWith("Checked 1 episode · "));
        QTRY_COMPARE(Shown::text(w.item("episode1"), "entrySide"), QStringLiteral("Checked"));
        QTRY_VERIFY(!Shown::item(w.delegate(2), "rowMark")->isVisible());
    }

    // Preview Fixes via File menu, Shift+D, and the Apply sheet's Preview Only button runs without
    // writing media files or creating .orig backups, and marks toolbar, sidebar, and rows.
    void previewFixesMakesNoMediaWritesAndMarksFindings() {
        IsolatedStore store;
        QVERIFY(store.init());
        QVERIFY(store.copyFixture("typos.mkv"));
        QVERIFY(store.scan());

        const QString mediaFile = store.mediaPath() + "/typos.mkv";
        QFile original(mediaFile);
        QVERIFY(original.open(QIODevice::ReadOnly));
        const QByteArray originalBytes = original.readAll();
        original.close();
        const QDateTime originalMtime = QFileInfo(mediaFile).lastModified();

        const auto env = store.isolateEnv();
        Shown w({store.mediaDir()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);

        QObject *dialog = w.find("questionDialog");
        QVERIFY(dialog);
        QVERIFY(!w.find("previewFixes")->property("enabled").toBool());
        ApplyDoneWatcher applyDone(w);

        // Accept row 0 ("befor") -> patchable ("Would apply").
        QTest::keyClick(w.window, Qt::Key_A);
        QTRY_COMPARE(w.decision(0), "Accepted");
        QVERIFY(w.find("previewFixes")->property("enabled").toBool());

        // 1. Trigger Preview Fixes from File menu directly (no confirmation sheet).
        QObject *fileMenu = w.menu("&File");
        QQuickItem *previewItem = actionItem(fileMenu, w.find("previewFixes"));
        QVERIFY(fileMenu && previewItem);
        qsizetype from = w.bridge.sent.size();
        QVERIFY(QMetaObject::invokeMethod(fileMenu, "open"));
        QTRY_VERIFY(fileMenu->property("opened").toBool());
        w.click(previewItem);
        QTRY_VERIFY(!fileMenu->property("visible").toBool());
        QCOMPARE(w.since(from), QStringList{"RunApply target=current mode=dryRun"});
        QVERIFY(!dialog->property("visible").toBool());

        QTRY_COMPARE(applyDone.count, 1);
        QVERIFY(!w.bridge.jobRunning());
        QTRY_VERIFY(
            w.item("counts")->property("text").toString().startsWith("Preview: 1 would apply · "));
        QCOMPARE(Shown::text(w.item("episode0"), "entrySide"), QStringLiteral("Previewed"));
        QQuickItem *row0Mark = Shown::item(w.delegate(0), "rowMark");
        QVERIFY(row0Mark && row0Mark->isVisible());
        QCOMPARE(row0Mark->property("text").toString(), QStringLiteral("Would apply"));
        w.click(w.delegate(0));
        QTRY_COMPARE(w.bridge.selected(), 0);
        QCOMPARE(w.item("mark")->property("text").toString(),
                 QStringLiteral("The preview would apply it"));

        // 2. Select row 1 ("trough", Song per-letter -> by hand), accept it, and trigger Shift+D.
        w.click(w.delegate(1));
        QTRY_COMPARE(w.bridge.selected(), 1);
        QTest::keyClick(w.window, Qt::Key_A);
        QTRY_COMPARE(w.decision(1), "Accepted");
        from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_D, Qt::ShiftModifier);
        QCOMPARE(w.since(from), QStringList{"RunApply target=current mode=dryRun"});
        QVERIFY(!dialog->property("visible").toBool());

        QTRY_COMPARE(applyDone.count, 2);
        QVERIFY(!w.bridge.jobRunning());
        QTRY_VERIFY(w.item("counts")->property("text").toString().startsWith(
            "Preview: 1 would apply · 1 by hand · "));
        QCOMPARE(Shown::item(w.delegate(1), "rowMark")->property("text").toString(),
                 QStringLiteral("Would be by hand"));

        // 3. Open Apply Fixes (Shift+A), choose Preview (dry run), and click Preview Fixes.
        QObject *applyDialog = w.find("applyDialog");
        QVERIFY(applyDialog);
        from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_A, Qt::ShiftModifier);
        QTRY_VERIFY(applyDialog->property("opened").toBool());
        QQuickItem *previewMode = popupDialogItem(w, "applyDialog", "applyModePreview");
        QQuickItem *applyStart = popupDialogItem(w, "applyDialog", "applyStart");
        QVERIFY(previewMode && applyStart);
        w.click(previewMode);
        QTRY_COMPARE(applyStart->property("text").toString(), QStringLiteral("Preview Fixes"));
        w.click(applyStart);
        QTRY_VERIFY(!applyDialog->property("visible").toBool());
        QCOMPARE(w.since(from), QStringList{"RunApply target=current mode=dryRun"});
        QTRY_COMPARE(applyDone.count, 3);
        QVERIFY(!w.bridge.jobRunning());

        // Media file bytes, mtime, and absence of .orig must hold after every preview path.
        QFile after(mediaFile);
        QVERIFY(after.open(QIODevice::ReadOnly));
        QCOMPARE(after.readAll(), originalBytes);
        QCOMPARE(QFileInfo(mediaFile).lastModified(), originalMtime);
        QVERIFY(!QFile::exists(mediaFile + ".orig"));
    }

    // Apply Fixes stays enabled under To Review / Rejected filters, confirms with fix/episode/.orig
    // counts (plus already-applied count on repeat), cancels cleanly, shows live progress, and
    // records per-episode .orig backups, stages, and row/collapsed marks including By hand.
    void applyFixesConfirmsProgressAndReportsPerEpisodeOutcomes() {
        IsolatedStore store;
        QVERIFY(store.init());
        QVERIFY(store.copyFixture("typos.mkv", "typos - E01.mkv"));
        QVERIFY(store.copyFixture("typos.mkv", "typos - E02.mkv"));
        QVERIFY(store.scan());

        const QString e01File = store.mediaPath() + "/typos - E01.mkv";
        const QString e02File = store.mediaPath() + "/typos - E02.mkv";
        QFile f01(e01File);
        QVERIFY(f01.open(QIODevice::ReadOnly));
        const QByteArray e01Before = f01.readAll();
        f01.close();

        const auto env = store.isolateEnv();
        Shown w({store.mediaDir()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);

        // Expand row 0 ("befor"): accept E01, reject E02. Leave row 1 ("trough") accepted across
        // both episodes (Song per-letter -> By hand on both E01 and E02).
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.rows(), 4);
        w.click(w.delegate(1));
        QTRY_COMPARE(w.bridge.selected(), 1);
        QTest::keyClick(w.window, Qt::Key_A);
        QTRY_COMPARE(w.decision(1), "Accepted");
        untilReviewQuiet(w);
        w.click(w.delegate(2));
        QTRY_COMPARE(w.bridge.selected(), 2);
        QTest::keyClick(w.window, Qt::Key_R);
        QTRY_COMPARE(w.decision(2), "Rejected");
        untilReviewQuiet(w);
        w.click(w.delegate(3));
        QTRY_COMPARE(w.bridge.selected(), 3);
        QTest::keyClick(w.window, Qt::Key_A);
        QTRY_COMPARE(w.decision(3), "Accepted");
        untilReviewQuiet(w);

        // Switch filters to To Review (0 rows) and Rejected (1 row): Apply Fixes stays enabled.
        w.click(w.item("filter1")); // To Review
        QTRY_COMPARE(w.rows(), 0);
        QVERIFY(w.find("applyFixes")->property("enabled").toBool());
        w.click(w.item("filter3")); // Rejected (group + E02 member)
        QTRY_COMPARE(w.rows(), 2);
        QVERIFY(w.find("applyFixes")->property("enabled").toBool());

        // Shift+A opens ApplyDialog with "3 fixes in 2 episodes" summary and safe focus on Cancel.
        QObject *dialog = w.find("applyDialog");
        QVERIFY(dialog);
        ApplyDoneWatcher applyDone(w);
        QTest::keyClick(w.window, Qt::Key_A, Qt::ShiftModifier);
        QTRY_VERIFY(dialog->property("opened").toBool());
        QQuickItem *currentSummary = popupDialogItem(w, "applyDialog", "applyCurrentSummary");
        QQuickItem *cancelBtn = popupDialogItem(w, "applyDialog", "applyCancel");
        QQuickItem *startBtn = popupDialogItem(w, "applyDialog", "applyStart");
        QVERIFY(currentSummary && cancelBtn && startBtn);
        QTRY_VERIFY(cancelBtn->hasActiveFocus());
        QCOMPARE(currentSummary->property("text").toString(),
                 QStringLiteral("3 fixes in 2 episodes"));
        QCOMPARE(startBtn->property("text").toString(), QStringLiteral("Apply Fixes"));
        QVERIFY(startBtn->isEnabled());

        // Cancel writes nothing and makes no .orig.
        w.click(cancelBtn);
        QTRY_VERIFY(!dialog->property("visible").toBool());
        QVERIFY(!QFile::exists(e01File + ".orig"));
        QVERIFY(!QFile::exists(e02File + ".orig"));
        w.window->requestActivate();
        QVERIFY(QTest::qWaitForWindowActive(w.window));

        // Real Apply remuxes with mkvmerge: match core/src/test_support.rs by requiring mkvmerge
        // when SUBCHECK_NEED_MKVMERGE is set (Linux CI / dev/check-gui.sh) and skipping only the
        // remux assertions on environments without it (macOS CI).
        if (QStandardPaths::findExecutable(QStringLiteral("mkvmerge")).isEmpty()) {
            if (!qEnvironmentVariable("SUBCHECK_NEED_MKVMERGE").isEmpty()) {
                QFAIL("mkvmerge not found, and SUBCHECK_NEED_MKVMERGE is set");
            }
            QSKIP("mkvmerge is not on PATH");
        }

        // Trigger Apply Fixes via File menu while still on Rejected filter; observe live progress.
        QStringList subtitles;
        QObject subtitlesGuard;
        QObject::connect(&w.bridge, &SessionBridge::summaryChanged, &subtitlesGuard,
                         [&] { subtitles << w.item("counts")->property("text").toString(); });
        QObject *fileMenu = w.menu("&File");
        QQuickItem *applyItem = actionItem(fileMenu, w.find("applyFixes"));
        QVERIFY(fileMenu && applyItem);
        QVERIFY(QMetaObject::invokeMethod(fileMenu, "open"));
        QTRY_VERIFY(fileMenu->property("opened").toBool());
        w.click(applyItem);
        QTRY_VERIFY(!fileMenu->property("visible").toBool());
        QTRY_VERIFY(dialog->property("opened").toBool());
        w.click(startBtn);
        QTRY_VERIFY(!dialog->property("visible").toBool());
        QTRY_VERIFY_WITH_TIMEOUT(applyDone.count == 1 || !applyDone.failedError.isEmpty(), 30000);
        QVERIFY2(applyDone.failedError.isEmpty(), qPrintable(applyDone.failedError));
        QCOMPARE(applyDone.count, 1);
        QVERIFY(!w.bridge.jobRunning());
        w.window->requestActivate();
        QVERIFY(QTest::qWaitForWindowActive(w.window));
        w.click(w.item("filter0")); // All
        QTRY_COMPARE(w.rows(), 4);

        QVERIFY2(std::any_of(subtitles.begin(), subtitles.end(),
                             [](const QString &s) { return s.startsWith("Applying "); }),
                 qPrintable(subtitles.join(" | ")));
        QVERIFY(w.item("counts")->property("text").toString().startsWith(
            "Applied 1 fix in 1 episode · 2 by hand · "));

        // E01 got a .orig backup equal to original bytes and was modified; E02 has only By hand so
        // it was not touched.
        QVERIFY(QFile::exists(e01File + ".orig"));
        QFile orig(e01File + ".orig");
        QVERIFY(orig.open(QIODevice::ReadOnly));
        QCOMPARE(orig.readAll(), e01Before);
        QFile modified(e01File);
        QVERIFY(modified.open(QIODevice::ReadOnly));
        QVERIFY(modified.readAll() != e01Before);
        QVERIFY(!QFile::exists(e02File + ".orig"));

        QCOMPARE(Shown::text(w.item("episode0"), "entrySide"), QStringLiteral("Applied"));
        QCOMPARE(Shown::text(w.item("episode1"), "entrySide"), QStringLiteral("Applied"));
        QCOMPARE(Shown::item(w.delegate(0), "rowMark")->property("text").toString(),
                 QStringLiteral("Applied 1"));
        QCOMPARE(Shown::item(w.delegate(1), "rowMark")->property("text").toString(),
                 QStringLiteral("Applied"));
        QCOMPARE(Shown::item(w.delegate(3), "rowMark")->property("text").toString(),
                 QStringLiteral("By hand"));

        // Accept E02's "befor" and apply a second time: dialog notes "1 already applied", toolbar
        // reports 1 fixed + 1 already applied + 2 by hand, and both "befor" members show
        // "Applied" (collapsed row 0 rolls up to "Applied").
        w.click(w.delegate(2));
        QTRY_COMPARE(w.bridge.selected(), 2);
        QTest::keyClick(w.window, Qt::Key_A);
        QTRY_COMPARE(w.decision(2), "Accepted");
        untilReviewQuiet(w);
        w.window->requestActivate();
        QVERIFY(QTest::qWaitForWindowActive(w.window));
        QTest::keyClick(w.window, Qt::Key_A, Qt::ShiftModifier);
        QTRY_VERIFY(dialog->property("opened").toBool());
        QCOMPARE(currentSummary->property("text").toString(),
                 QStringLiteral("4 fixes in 2 episodes · 1 already applied"));
        w.click(startBtn);
        QTRY_VERIFY(!dialog->property("visible").toBool());
        QTRY_VERIFY_WITH_TIMEOUT(applyDone.count == 2 || !applyDone.failedError.isEmpty(), 30000);
        QVERIFY2(applyDone.failedError.isEmpty(), qPrintable(applyDone.failedError));
        QCOMPARE(applyDone.count, 2);
        QVERIFY(!w.bridge.jobRunning());

        QVERIFY(QFile::exists(e02File + ".orig"));
        QVERIFY(w.item("counts")->property("text").toString().startsWith(
            "Applied 1 fix in 1 episode · 1 already applied · 2 by hand · "));
        QCOMPARE(Shown::item(w.delegate(0), "rowMark")->property("text").toString(),
                 QStringLiteral("Applied"));
        QCOMPARE(Shown::item(w.delegate(1), "rowMark")->property("text").toString(),
                 QStringLiteral("Applied"));
        QCOMPARE(Shown::item(w.delegate(2), "rowMark")->property("text").toString(),
                 QStringLiteral("Applied"));

        // A Preview afterwards marks both patched rows as "Already applied".
        w.window->requestActivate();
        QVERIFY(QTest::qWaitForWindowActive(w.window));
        QTest::keyClick(w.window, Qt::Key_D, Qt::ShiftModifier);
        QTRY_COMPARE(applyDone.count, 3);
        QVERIFY(!w.bridge.jobRunning());
        QVERIFY(w.item("counts")->property("text").toString().startsWith(
            "Preview: 0 would apply · 2 already applied · 2 by hand · "));
        QCOMPARE(Shown::item(w.delegate(0), "rowMark")->property("text").toString(),
                 QStringLiteral("Already applied"));
        QCOMPARE(Shown::item(w.delegate(1), "rowMark")->property("text").toString(),
                 QStringLiteral("Already applied"));
        QCOMPARE(Shown::item(w.delegate(2), "rowMark")->property("text").toString(),
                 QStringLiteral("Already applied"));
    }

    // Quitting while a job runs opens Stop and Quit, updates progress in place without reopening
    // or bumping questionId, ignores duplicate close clicks, dismisses on Keep Working,
    // auto-closes without Answer no when the job finishes, and stops on Stop and Quit.
    void quitWhileJobRunsAsksKeepsWorkingAutoClosesAndStops() {
        Shown w({media()});
        StandIn standIn(w);
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        standIn.holdQuiet();

        QObject *dialog = w.find("questionDialog");
        QVERIFY(dialog);
        QSignalSpy finished(&w.bridge, &SessionBridge::finished);
        QSignalSpy openedSpy(dialog, SIGNAL(opened()));
        const auto closeBridgeBeforeTeardown = qScopeGuard([&] { w.bridge.holding = false; });

        subcheck_ffi::Summary busy = standIn.last->summary;
        busy.busy = true;
        busy.job = subcheck_ffi::Job(
            subcheck_ffi::Job::kApplying{subcheck_ffi::ApplyKind::kDryRun, 0, 2,
                                         subcheck_ffi::ApplyAt(subcheck_ffi::ApplyAt::kOn{
                                             "E01", subcheck_ffi::ApplyStage::kPlan}),
                                         subcheck_ffi::ApplySummary{}, false});
        standIn.emitChanged(busy);
        QTRY_VERIFY(w.bridge.jobRunning());
        QVERIFY(!w.find("applyFixes")->property("enabled").toBool());

        // Ctrl+Q + duplicate close before Question::Quit arrives sends only one Interrupt.
        qsizetype from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_Q, Qt::ControlModifier);
        QVERIFY(!w.window->close());
        QCOMPARE(w.since(from), QStringList{"Interrupt"});
        QCOMPARE(finished.count(), 0);

        busy.answered = static_cast<uint64_t>(w.bridge.sent.size());
        busy.question = subcheck_ffi::Question(subcheck_ffi::Question::kQuit{subcheck_ffi::Stopping(
            subcheck_ffi::Stopping::kApply{subcheck_ffi::ApplyKind::kDryRun, 0, 2,
                                           subcheck_ffi::ApplyAt(subcheck_ffi::ApplyAt::kOn{
                                               "E01", subcheck_ffi::ApplyStage::kPlan})})});
        standIn.emitChanged(busy);
        QTRY_VERIFY(dialog->property("opened").toBool());
        QCOMPARE(openedSpy.count(), 1);
        QCOMPARE(w.bridge.questionId(), 1);
        QCOMPARE(dialogItem(w, "questionHeading")->property("text").toString(),
                 QStringLiteral("Preview is on E01 (plan), 0 of 2 episodes. Stop it and quit?"));
        QCOMPARE(dialogItem(w, "questionBody")->property("text").toString(),
                 QStringLiteral("Nothing has been written to any file."));
        QCOMPARE(dialogItem(w, "questionCancel")->property("text").toString(),
                 QStringLiteral("Keep Working"));
        QCOMPARE(dialogItem(w, "questionAccept")->property("text").toString(),
                 QStringLiteral("Stop and Quit"));
        QVERIFY(!dialogItem(w, "questionPreview")->isVisible());

        // Duplicate close while open sends nothing and keeps the sheet up.
        from = w.bridge.sent.size();
        QVERIFY(!w.window->close());
        QTest::keyClick(w.window, Qt::Key_Q, Qt::ControlModifier);
        QCOMPARE(w.since(from), QStringList());
        QCOMPARE(finished.count(), 0);
        QVERIFY(dialog->property("opened").toBool());

        // Progress update keeps questionId unchanged and updates heading and toolbar in place.
        busy.job = subcheck_ffi::Job(
            subcheck_ffi::Job::kApplying{subcheck_ffi::ApplyKind::kDryRun, 1, 2,
                                         subcheck_ffi::ApplyAt(subcheck_ffi::ApplyAt::kOn{
                                             "E02", subcheck_ffi::ApplyStage::kRemux}),
                                         subcheck_ffi::ApplySummary{}, false});
        busy.question = subcheck_ffi::Question(subcheck_ffi::Question::kQuit{subcheck_ffi::Stopping(
            subcheck_ffi::Stopping::kApply{subcheck_ffi::ApplyKind::kDryRun, 1, 2,
                                           subcheck_ffi::ApplyAt(subcheck_ffi::ApplyAt::kOn{
                                               "E02", subcheck_ffi::ApplyStage::kRemux})})});
        standIn.emitChanged(busy);
        QTRY_COMPARE(
            dialogItem(w, "questionHeading")->property("text").toString(),
            QStringLiteral("Preview is on E02 (remux), 1 of 2 episodes. Stop it and quit?"));
        QCOMPARE(w.item("counts")->property("text").toString(),
                 QStringLiteral("Previewing 1/2 · E02 (remux)"));
        QCOMPARE(w.bridge.questionId(), 1);
        QCOMPARE(openedSpy.count(), 1);

        // Keep Working sends Answer no and dismisses without stopping the job.
        from = w.bridge.sent.size();
        w.click(dialogItem(w, "questionCancel"));
        QCOMPARE(w.since(from), QStringList{"Answer no"});
        busy.answered = static_cast<uint64_t>(w.bridge.sent.size());
        busy.question.reset();
        standIn.emitChanged(busy);
        QTRY_VERIFY(!dialog->property("visible").toBool());
        QVERIFY(w.bridge.jobRunning());
        QCOMPARE(finished.count(), 0);
        w.window->requestActivate();
        QVERIFY(QTest::qWaitForWindowActive(w.window));

        // Second quit opens questionId 2; job finishing clears Question::Quit without Answer no.
        QVERIFY(!w.window->close());
        busy.answered = static_cast<uint64_t>(w.bridge.sent.size());
        busy.question = subcheck_ffi::Question(subcheck_ffi::Question::kQuit{subcheck_ffi::Stopping(
            subcheck_ffi::Stopping::kApply{subcheck_ffi::ApplyKind::kDryRun, 1, 2,
                                           subcheck_ffi::ApplyAt(subcheck_ffi::ApplyAt::kOn{
                                               "E02", subcheck_ffi::ApplyStage::kSwap})})});
        standIn.emitChanged(busy);
        QTRY_VERIFY(dialog->property("opened").toBool());
        QCOMPARE(w.bridge.questionId(), 2);
        from = w.bridge.sent.size();
        busy.busy = false;
        busy.question.reset();
        busy.job = subcheck_ffi::Job(
            subcheck_ffi::Job::kApplyDone{subcheck_ffi::ApplyKind::kDryRun,
                                          subcheck_ffi::ApplySummary{1, 0, 0, 0, 0, 0},
                                          {},
                                          std::nullopt});
        standIn.emitChanged(busy);
        QTRY_VERIFY(!dialog->property("visible").toBool());
        QCOMPARE(w.since(from), QStringList());
        QCOMPARE(finished.count(), 0);

        // Third quit while running + Stop and Quit sends Interrupt and exits cleanly when Ended
        // arrives.
        busy.busy = true;
        busy.job = subcheck_ffi::Job(
            subcheck_ffi::Job::kApplying{subcheck_ffi::ApplyKind::kApply, 0, 1,
                                         subcheck_ffi::ApplyAt(subcheck_ffi::ApplyAt::kOn{
                                             "E01", subcheck_ffi::ApplyStage::kPlan}),
                                         subcheck_ffi::ApplySummary{}, false});
        standIn.emitChanged(busy);
        QTest::keyClick(w.window, Qt::Key_Q, Qt::ControlModifier);
        busy.answered = static_cast<uint64_t>(w.bridge.sent.size());
        busy.question = subcheck_ffi::Question(subcheck_ffi::Question::kQuit{subcheck_ffi::Stopping(
            subcheck_ffi::Stopping::kApply{subcheck_ffi::ApplyKind::kApply, 0, 1,
                                           subcheck_ffi::ApplyAt(subcheck_ffi::ApplyAt::kOn{
                                               "E01", subcheck_ffi::ApplyStage::kPlan})})});
        standIn.emitChanged(busy);
        QTRY_VERIFY(dialog->property("opened").toBool());
        from = w.bridge.sent.size();
        w.click(dialogItem(w, "questionAccept"));
        QCOMPARE(w.since(from), QStringList{"Interrupt"});
        emit w.bridge.eventArrived(
            subcheck_ffi::Event(subcheck_ffi::Event::kEnded{std::nullopt, {}}));
        QTRY_COMPARE(finished.count(), 1);
        QCOMPARE(finished[0][0].toInt(), 0);
    }

    // Carried Case 1: recheck removing the finding being edited closes the edit field and updates
    // the status line.
    void carriedCase1RecheckHidingEditedRowClosesEditAndShowsStatus() {
        IsolatedStore store;
        QVERIFY(store.init());
        QVERIFY(store.copyFixture("typos.mkv"));
        QVERIFY(store.scan());

        const auto env = store.isolateEnv();
        Shown w({store.mediaDir()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);

        store.setGate(true);
        store.setReply("NONE");
        const auto releaseGate = qScopeGuard([&] { store.setGate(false); });
        QObject *dialog = w.find("questionDialog");
        QQuickItem *field = inEdit(w, "editField");
        QVERIFY(dialog && field);

        QTest::keyClick(w.window, Qt::Key_C);
        QTRY_VERIFY(dialog->property("opened").toBool());
        w.click(dialogItem(w, "questionAccept"));
        QTRY_VERIFY(!dialog->property("visible").toBool());
        QTRY_VERIFY(w.bridge.jobRunning());
        w.window->requestActivate();
        QVERIFY(QTest::qWaitForWindowActive(w.window));

        // Open edit on row 0 while recheck is running; release gate so recheck finishes with NONE.
        QTest::keyClick(w.window, Qt::Key_E);
        QTRY_VERIFY(w.bridge.editing());
        QTRY_VERIFY(field->hasActiveFocus());
        typeIn(w, " more");
        QVERIFY(field->isVisible());

        store.setGate(false);
        QTRY_VERIFY(!w.bridge.jobRunning());
        QTRY_VERIFY(!w.bridge.editing());
        QVERIFY(!field->isVisible());
        QCOMPARE(w.item("statusLine")->property("text").toString(),
                 QStringLiteral("typos was checked again; its finding changed, so the edit ended"));
    }

    // Carried Case 2: splicing rows while rowMenu is open resolves rowCopy, rowShowInFolder, and
    // rowRecheck by stable EntryKey, and disables/drops them if the clicked entry is removed.
    void carriedCase2SplicingWhileRowMenuOpenTargetsStableEntry() {
        Shown w({media()});
        StandIn standIn(w);
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);

        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_COMPARE(w.rows(), 4);
        standIn.holdQuiet();

        QObject *menu = w.find("rowMenu");
        QVERIFY(menu);
        QQuickItem *row2 = w.delegate(2); // E02 "befor"
        QVERIFY(row2);
        const QString expectedLine = text(w.bridge.findings()->at(2)->original);
        const QString expectedFile = text(w.bridge.findings()->at(2)->file);
        subcheck_ffi::EntryView timing =
            rowOfTwelve(subcheck_ffi::EntryKey(subcheck_ffi::EntryKey::kRow{{901}}));
        timing.check = subcheck_ffi::Check::kTiming;
        timing.editable = false;

        // Open rowMenu on E02 (row 2), splice a timing row at 0 (shifting E02 to row 3), copy.
        QClipboard *clipboard = QGuiApplication::clipboard();
        clipboard->clear();
        w.rightClick(row2);
        QTRY_VERIFY(menu->property("opened").toBool());
        standIn.emitChanged(standIn.last->summary, subcheck_ffi::Splice{0, 0, {timing}});
        QTRY_COMPARE(w.rows(), 5);
        QVERIFY(w.bridge.rowMenuValid());
        QVERIFY(rowMenuItem(w, "rowCopy")->property("enabled").toBool());
        w.click(rowMenuItem(w, "rowCopy"));
        QTRY_VERIFY(!menu->property("visible").toBool());
        QCOMPARE(clipboard->text(), expectedLine);
        w.window->requestActivate();
        QVERIFY(QTest::qWaitForWindowActive(w.window));

        // Open rowMenu on E02 (now row 3), splice another row at 0 (shifting to row 4), reveal.
        subcheck_ffi::EntryView timing2 =
            rowOfTwelve(subcheck_ffi::EntryKey(subcheck_ffi::EntryKey::kRow{{902}}));
        timing2.check = subcheck_ffi::Check::kTiming;
        timing2.editable = false;
        w.rightClick(w.delegate(3));
        QTRY_VERIFY(menu->property("opened").toBool());
        standIn.emitChanged(standIn.last->summary, subcheck_ffi::Splice{0, 0, {timing2}});
        QTRY_COMPARE(w.rows(), 6);
        w.click(rowMenuItem(w, "rowShowInFolder"));
        QTRY_VERIFY(!menu->property("visible").toBool());
        QCOMPARE(w.bridge.revealed, QStringList{expectedFile});
        w.window->requestActivate();
        QVERIFY(QTest::qWaitForWindowActive(w.window));

        // Open rowMenu on E02 (now row 4), remove row 0 (shifting to row 3), trigger rowRecheck.
        w.rightClick(w.delegate(4));
        QTRY_VERIFY(menu->property("opened").toBool());
        standIn.emitChanged(standIn.last->summary, subcheck_ffi::Splice{0, 1, {}});
        QTRY_COMPARE(w.rows(), 5);
        const qsizetype recheckFrom = w.bridge.sent.size();
        w.click(rowMenuItem(w, "rowRecheck"));
        QTRY_VERIFY(!menu->property("visible").toBool());
        QCOMPARE(w.since(recheckFrom), QStringList{"RecheckFile " + expectedFile});
        w.window->requestActivate();
        QVERIFY(QTest::qWaitForWindowActive(w.window));

        // Open rowMenu on E02 (now row 3), remove E02 itself while menu is open: items disable and
        // invoking them does nothing.
        w.rightClick(w.delegate(3));
        QTRY_VERIFY(menu->property("opened").toBool());
        standIn.emitChanged(standIn.last->summary, subcheck_ffi::Splice{3, 1, {}});
        QTRY_COMPARE(w.rows(), 4);
        QVERIFY(!w.bridge.rowMenuValid());
        for (const char *name : {"rowCopy", "rowShowInFolder", "rowRecheck"}) {
            QVERIFY2(!rowMenuItem(w, name)->property("enabled").toBool(), name);
        }
        const qsizetype droppedFrom = w.bridge.sent.size();
        clipboard->setText(QStringLiteral("unchanged"));
        w.bridge.rowMenuCopy();
        w.bridge.rowMenuShowInFolder();
        w.bridge.rowMenuRecheck();
        QCOMPARE(w.since(droppedFrom), QStringList());
        QCOMPARE(clipboard->text(), QStringLiteral("unchanged"));
        QCOMPARE(w.bridge.revealed, QStringList{expectedFile});
        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(!menu->property("visible").toBool());
        w.bridge.holding = false;
    }

    // Carried Case 3: Find runs in core order after queued Accept/filter changes and shows "No
    // match" asynchronously, without flashing "No match" when a question consumes Find.
    void carriedCase3FindFollowsSetFilterAndSkipsMissedFlashWhenConsumed() {
        IsolatedStore store;
        QVERIFY(store.init());
        QVERIFY(store.copyFixture("typos.mkv", "typos - E01.mkv"));
        QVERIFY(store.copyFixture("typos.mkv", "typos - E02.mkv"));
        QVERIFY(store.scan());

        const auto env = store.isolateEnv();
        Shown w({store.mediaDir()});
        StandIn standIn(w);
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);

        QQuickItem *noMatch = w.item("noMatch");
        QQuickItem *findField = w.item("findField");
        QVERIFY(noMatch && findField);

        // Queue To Review filter + Accept row 0 ("befor") immediately before Find "befor": core
        // removes row 0 from To Review first, then answers Find with No match.
        w.click(w.item("filter1")); // To Review
        QTest::keyClick(w.window, Qt::Key_A);
        QTest::keyClick(w.window, Qt::Key_F, Qt::ControlModifier);
        QTRY_VERIFY(findField->hasActiveFocus());
        typeIn(w, "befor");
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_VERIFY(noMatch->isVisible());

        // Switching back to All shows both rows; Find "befor" moves selection back to row 0.
        w.click(w.item("filter0"));
        QTRY_COMPARE(w.rows(), 2);
        QTest::keyClick(w.window, Qt::Key_F, Qt::ControlModifier);
        QTRY_VERIFY(findField->hasActiveFocus());
        QTest::keyClick(w.window, Qt::Key_Return);
        QTRY_VERIFY(!noMatch->isVisible());
        QTRY_COMPARE(w.bridge.selected(), 0);
        QTest::keyClick(w.window, Qt::Key_Escape);

        // When a question consumes Find without incrementing last_find.seq, findMissed never emits
        // and noMatch never flashes visible.
        QTest::keyClick(w.window, Qt::Key_U); // restore row 0 to To review
        QTRY_COMPARE(w.decision(0), "To review");
        standIn.holdQuiet();
        QSignalSpy missedSpy(&w.bridge, &SessionBridge::findMissed);
        bool flashed = false;
        QObject flashGuard;
        QObject::connect(&w.bridge, &SessionBridge::summaryChanged, &flashGuard, [&] {
            if (noMatch->isVisible()) {
                flashed = true;
            }
        });

        QTest::keyClick(w.window, Qt::Key_F, Qt::ControlModifier);
        QTRY_VERIFY(findField->hasActiveFocus());
        findField->setProperty("text", QStringLiteral(""));
        typeIn(w, "zzz");
        QTest::keyClick(w.window, Qt::Key_Return);
        QVERIFY(w.bridge.sent.contains("Find zzz"));

        subcheck_ffi::Summary ask = standIn.last->summary;
        ask.question = subcheck_ffi::Question(subcheck_ffi::Question::kRecheck{"E01", "fake-llm"});
        standIn.emitChanged(ask);
        subcheck_ffi::Summary consumed = standIn.last->summary;
        consumed.answered = static_cast<uint64_t>(w.bridge.sent.size());
        standIn.emitChanged(consumed);
        QTRY_VERIFY(!w.find("questionDialog")->property("visible").toBool());
        QCOMPARE(missedSpy.count(), 0);
        QVERIFY(!flashed);
        QVERIFY(!noMatch->isVisible());
        w.bridge.holding = false;
    }

    // Carried Case 4: disclosure clicks (ToggleEntry) and queued rowMenu actions do not act on
    // the previous selection when a question consumes Select.
    void carriedCase4QuestionConsumingSelectDropsToggleEntryAndPendingMenu() {
        Shown w({media()});
        StandIn standIn(w);
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QTRY_COMPARE(w.bridge.selected(), 0);
        standIn.holdQuiet();

        // Disclosure click sends ToggleEntry directly; when consumed by a question, nothing
        // expands.
        QQuickItem *triangle = Shown::item(w.delegate(0), "rowDisclosure");
        QVERIFY(triangle);
        qsizetype from = w.bridge.sent.size();
        w.click(triangle);
        QCOMPARE(w.since(from).size(), 1);
        QVERIFY(w.since(from).first().startsWith("ToggleEntry "));
        subcheck_ffi::Summary ask = standIn.last->summary;
        ask.question = subcheck_ffi::Question(subcheck_ffi::Question::kRecheck{"E01", "fake-llm"});
        standIn.emitChanged(ask);
        QObject *dialog = w.find("questionDialog");
        QVERIFY(dialog);
        QTRY_VERIFY(dialog->property("opened").toBool());
        subcheck_ffi::Summary consumed = standIn.last->summary;
        consumed.answered = static_cast<uint64_t>(w.bridge.sent.size());
        standIn.emitChanged(consumed);
        QTRY_VERIFY(!dialog->property("visible").toBool());
        QCOMPARE(w.rows(), 2);
        QTRY_VERIFY(!QGuiApplication::modalWindow());
        w.window->requestActivate();
        QVERIFY(QTest::qWaitForWindowActive(w.window));
        QTRY_VERIFY(w.item("findings")->hasActiveFocus());
        QTRY_VERIFY(w.delegate(1));

        // Right-clicking row 1 (while row 0 is selected) + clicking Accept queues
        // PendingMenuAction; when a question consumes Select (keeping selected == 0), Accept is
        // never sent.
        QObject *menu = w.find("rowMenu");
        QVERIFY(menu);
        from = w.bridge.sent.size();
        w.rightClick(w.delegate(1));
        QTRY_VERIFY(menu->property("opened").toBool());
        QQuickItem *rowAccept = rowMenuItem(w, "rowAccept");
        QVERIFY(rowAccept && rowAccept->property("enabled").toBool());
        w.click(rowAccept);
        QTRY_VERIFY(!menu->property("visible").toBool());
        QCOMPARE(w.since(from), QStringList{selecting(w, 1)});

        ask = standIn.last->summary;
        ask.question = subcheck_ffi::Question(subcheck_ffi::Question::kRecheck{"E01", "fake-llm"});
        standIn.emitChanged(ask);
        consumed = standIn.last->summary;
        consumed.answered = static_cast<uint64_t>(w.bridge.sent.size());
        consumed.selected = 0;
        standIn.emitChanged(consumed);
        QTRY_VERIFY(!w.find("questionDialog")->property("visible").toBool());
        QCOMPARE(w.since(from), QStringList{selecting(w, 1)});
        QCOMPARE(w.decision(0), "To review");
        QCOMPARE(w.decision(1), "To review");
        w.bridge.holding = false;
    }

    // Carried Case 5: right-clicking a timing (un-editable/non-expandable) or expandable row while
    // another row is selected immediately updates rowMenu items before Select is answered.
    void carriedCase5RightClickUpdatesRowMenuImmediatelyForClickedRow() {
        Shown w({media()});
        StandIn standIn(w);
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        standIn.holdQuiet();

        subcheck_ffi::EntryView timing =
            rowOfTwelve(subcheck_ffi::EntryKey(subcheck_ffi::EntryKey::kRow{{903}}));
        timing.check = subcheck_ffi::Check::kTiming;
        timing.editable = false;
        timing.total = 1;
        timing.track = subcheck_ffi::ListTrack{3, std::string("Full"), std::string("en"), false};
        standIn.emitChanged(standIn.last->summary, subcheck_ffi::Splice{1, 1, {timing}});
        QTRY_VERIFY(w.delegate(1) && Shown::text(w.delegate(1), "rowPlace").contains("Track 3"));

        // Row 0 (editable, total 12) is selected; right-click row 1 (timing) with Select held.
        QObject *menu = w.find("rowMenu");
        QVERIFY(menu);
        QCOMPARE(w.bridge.selected(), 0);
        w.rightClick(w.delegate(1));
        QTRY_VERIFY(menu->property("opened").toBool());
        QVERIFY(w.bridge.rowMenuValid());
        QVERIFY(!rowMenuItem(w, "rowEdit")->property("enabled").toBool());
        QVERIFY(!rowMenuItem(w, "rowCopy")->property("enabled").toBool());
        QVERIFY(!rowMenuItem(w, "rowShowEachEpisode")->property("enabled").toBool());
        QVERIFY(rowMenuItem(w, "rowAccept")->property("enabled").toBool());
        QVERIFY(rowMenuItem(w, "rowRecheck")->property("enabled").toBool());
        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(!menu->property("visible").toBool());

        // Now select timing row 1, then right-click expandable/editable row 0 with Select held.
        subcheck_ffi::Summary onTiming = standIn.last->summary;
        onTiming.selected = 1;
        standIn.emitChanged(onTiming);
        QTRY_COMPARE(w.bridge.selected(), 1);
        w.rightClick(w.delegate(0));
        QTRY_VERIFY(menu->property("opened").toBool());
        QVERIFY(rowMenuItem(w, "rowEdit")->property("enabled").toBool());
        QVERIFY(rowMenuItem(w, "rowCopy")->property("enabled").toBool());
        QVERIFY(rowMenuItem(w, "rowShowEachEpisode")->property("enabled").toBool());
        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(!menu->property("visible").toBool());
        w.bridge.holding = false;
    }

    // Carried Case 6: a delayed decision/reword/undo write arriving after a newer edit opens does
    // not clear the text typed into editField (both via StandIn and real core Reword -> Move ->
    // Edit).
    void carriedCase6DelayedWriteDoesNotClearNewerEditText() {
        {
            Shown w({media()});
            StandIn standIn(w);
            QVERIFY(w.start());
            QTRY_COMPARE(w.rows(), 2);
            standIn.holdQuiet();

            const auto count0 = static_cast<uint64_t>(w.bridge.sent.size());
            QTest::keyClick(w.window, Qt::Key_A); // count0 + 1
            QTest::keyClick(w.window, Qt::Key_E); // count0 + 2 (editAt)
            QCOMPARE(w.since(static_cast<qsizetype>(count0)), (QStringList{"Accept", "Edit"}));

            // Answer the Edit open first, then let user type into editField.
            subcheck_ffi::Summary opened = standIn.last->summary;
            opened.answered = count0 + 2;
            opened.edit = subcheck_ffi::Editing{w.bridge.findings()->at(0)->key,
                                                std::string("We should leave before it rains.")};
            standIn.emitChanged(opened);
            QQuickItem *field = inEdit(w, "editField");
            QVERIFY(field);
            QTRY_VERIFY(w.bridge.editing());
            QTRY_VERIFY(field->hasActiveFocus());
            typeIn(w, " today");
            const QString typed = QStringLiteral("We should leave before it rains. today");
            QCOMPARE(field->property("text").toString(), typed);

            // Delayed Accept change (core preserved summary.edit via Case 6 guard, answered =
            // count0 + 1 < editAt) must not reopen edit or wipe the edit field's typed text.
            subcheck_ffi::Summary staleAccept = opened;
            staleAccept.answered = count0 + 1;
            staleAccept.accepted += 1;
            staleAccept.pending -= 1;
            standIn.emitChanged(staleAccept);
            QTest::qWait(50);
            QVERIFY(w.bridge.editing());
            QVERIFY(field->isVisible());
            QCOMPARE(field->property("text").toString(), typed);
            w.bridge.holding = false;
        }
        {
            IsolatedStore store;
            QVERIFY(store.init());
            QVERIFY(store.copyFixture("typos.mkv"));
            QVERIFY(store.scan());
            const auto env = store.isolateEnv();
            Shown w({store.mediaDir()});
            QVERIFY(w.start());
            QTRY_COMPARE(w.rows(), 2);

            // Edit row 0, submit Reword, immediately CancelEdit + move to row 1 + open Edit on
            // row 1 and type while Reword's DB write completes asynchronously.
            QTest::keyClick(w.window, Qt::Key_E);
            QQuickItem *field = inEdit(w, "editField");
            QVERIFY(field);
            QTRY_VERIFY(w.bridge.editing());
            QTRY_VERIFY(field->hasActiveFocus());
            typeIn(w, " soon");
            QTest::keyClick(w.window, Qt::Key_Return);
            w.bridge.cancelEdit();
            w.bridge.move(1);
            w.bridge.edit();
            QTRY_COMPARE(w.bridge.selected(), 1);
            QTRY_VERIFY(w.bridge.editing());
            QTRY_COMPARE(field->property("text").toString(), QStringLiteral("go through it"));
            QTRY_VERIFY(field->hasActiveFocus());
            typeIn(w, " cleanly");
            const QString expected = QStringLiteral("go through it cleanly");
            QCOMPARE(field->property("text").toString(), expected);
            untilReviewQuiet(w);
            QVERIFY(w.bridge.editing());
            QVERIFY(field->isVisible());
            QCOMPARE(field->property("text").toString(), expected);
            QTest::keyClick(w.window, Qt::Key_Escape);
            QTRY_VERIFY(!w.bridge.editing());
        }
    }

    // QuestionDialog blocks keysToReview, disables Settings…, closes open rowMenu and episodeMenu,
    // restores focus to findings list on close, preserves window.minimumWidth at 24 pt text, and
    // keeps its own 24 pt buttons and labels inside the dialog without overlap or clipping.
    void questionDialogModalInteractionAndLargeTextLayout() {
        IsolatedStore store;
        QVERIFY(store.init());
        QVERIFY(store.copyFixture("typos.mkv"));
        QVERIFY(store.scan());

        const auto env = store.isolateEnv();
        Shown w({store.mediaDir()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);

        const int minBefore = w.window->minimumWidth();
        w.settings.setWindowTextSize(24);
        QTRY_VERIFY(w.window->minimumWidth() > minBefore);
        toTheLeastWidth(w);
        if (QTest::currentTestFailed()) {
            return;
        }
        const int minWidthAt24 = w.window->minimumWidth();

        // Accept row 0 so Apply Fixes (the widest 3-button sheet) is available.
        QTest::keyClick(w.window, Qt::Key_A);
        QTRY_COMPARE(w.decision(0), "Accepted");

        QObject *dialog = w.find("questionDialog");
        QObject *rMenu = w.find("rowMenu");
        QObject *epMenu = w.find("episodeMenu");
        QObject *settingsAction = w.find("settings");
        QQuickItem *findField = w.item("findField");
        QQuickItem *list = w.item("findings");
        QVERIFY(dialog && rMenu && epMenu && settingsAction && findField && list);

        // 1. Open rowMenu, then invoke applyFixes() directly: QuestionDialog closes rowMenu.
        w.rightClick(w.delegate(0));
        QTRY_VERIFY(rMenu->property("opened").toBool());
        w.bridge.applyFixes();
        QTRY_VERIFY(dialog->property("opened").toBool());
        QTRY_VERIFY(!rMenu->property("visible").toBool());

        // Verify modal blocks keysToReview, disables Settings…, and leaves minimumWidth unchanged.
        QVERIFY(!w.window->property("keysToReview").toBool());
        QVERIFY(!settingsAction->property("enabled").toBool());
        QCOMPARE(w.window->minimumWidth(), minWidthAt24);
        const qsizetype blockedFrom = w.bridge.sent.size();
        for (const Qt::Key key :
             {Qt::Key_A, Qt::Key_R, Qt::Key_X, Qt::Key_J, Qt::Key_K, Qt::Key_C}) {
            QTest::keyClick(w.window, key);
        }
        QTest::keyClick(w.window, Qt::Key_F, Qt::ControlModifier);
        QTest::qWait(50);
        QCOMPARE(w.since(blockedFrom), QStringList());

        // Check 24 pt layout of the 3-button Apply Fixes sheet.
        QQuickItem *cancel = dialogItem(w, "questionCancel");
        QQuickItem *preview = dialogItem(w, "questionPreview");
        QQuickItem *accept = dialogItem(w, "questionAccept");
        QQuickItem *heading = dialogItem(w, "questionHeading");
        QQuickItem *body = dialogItem(w, "questionBody");
        QVERIFY(cancel && preview && accept && heading && body);
        QVERIFY(cancel->isVisible() && preview->isVisible() && accept->isVisible());
        const qreal dialogWidth = dialog->property("width").toReal();
        const qreal dialogHeight = dialog->property("height").toReal();
        for (QQuickItem *btn : {cancel, preview, accept}) {
            QVERIFY2(btn->implicitWidth() <= btn->width() + 0.5,
                     qPrintable(QStringLiteral("%1 squeezed: implicitWidth=%2 width=%3 "
                                               "(dialogWidth=%4)")
                                    .arg(btn->objectName())
                                    .arg(btn->implicitWidth())
                                    .arg(btn->width())
                                    .arg(dialogWidth)));
        }
        QQuickItem *footer = dialog->property("footer").value<QQuickItem *>();
        QVERIFY(footer);
        const QPointF cancelPos = cancel->mapToItem(footer, QPointF(0, 0));
        const QPointF previewPos = preview->mapToItem(footer, QPointF(0, 0));
        const QPointF acceptPos = accept->mapToItem(footer, QPointF(0, 0));
        QVERIFY(cancelPos.x() >= -0.5);
        QVERIFY(cancelPos.x() + cancel->width() <= previewPos.x() + 0.5);
        QVERIFY(previewPos.x() + preview->width() <= acceptPos.x() + 0.5);
        QVERIFY(acceptPos.x() + accept->width() <= footer->width() + 0.5);
        QVERIFY(dialogHeight <= w.window->height());

        w.click(cancel);
        QTRY_VERIFY(!dialog->property("visible").toBool());
        w.window->requestActivate();
        QVERIFY(QTest::qWaitForWindowActive(w.window));

        // 2. Open episodeMenu, then invoke applyFixes() directly: QuestionDialog closes
        // episodeMenu.
        QTRY_VERIFY(w.item("episode0"));
        w.rightClick(w.item("episode0"));
        QTRY_VERIFY(epMenu->property("opened").toBool());
        w.bridge.applyFixes();
        QTRY_VERIFY(dialog->property("opened").toBool());
        QTRY_VERIFY(!epMenu->property("visible").toBool());
        w.click(dialogItem(w, "questionCancel"));
        QTRY_VERIFY(!dialog->property("visible").toBool());
        w.window->requestActivate();
        QVERIFY(QTest::qWaitForWindowActive(w.window));

        // 3. Focus in FindBox before opening QuestionDialog is released and restored to findings
        // list on close.
        QTest::keyClick(w.window, Qt::Key_F, Qt::ControlModifier);
        QTRY_VERIFY(findField->hasActiveFocus());
        w.bridge.applyFixes();
        QTRY_VERIFY(dialog->property("opened").toBool());
        w.click(dialogItem(w, "questionCancel"));
        QTRY_VERIFY(!dialog->property("visible").toBool());
        QTRY_VERIFY(!findField->hasActiveFocus());
        QTRY_VERIFY(list->hasActiveFocus());
        QCOMPARE(w.window->minimumWidth(), minWidthAt24);
    }

    // Simulating macOS NSMenu ordering (closed fires before triggered): queued item handlers
    // still act on the clicked row before the deferred close clears menuKey, and reopening rowMenu
    // before the deferred callback runs does not clear the new menuKey.
    void rowMenuClosedBeforeTriggeredActsOnClickedRowAndOpenSeqGuardsReopen() {
        Shown w({media()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QCOMPARE(w.bridge.selected(), 0);

        QObject *menu = w.find("rowMenu");
        QQuickItem *rowAccept = rowMenuItem(w, "rowAccept");
        QQuickItem *rowCopy = rowMenuItem(w, "rowCopy");
        QVERIFY(menu && rowAccept && rowCopy);

        // 1. Open rowMenu on row 1, close menu (firing closed() before triggered()), then trigger
        // rowAccept before Qt.callLater runs: row 1 is accepted, then deferred close clears
        // menuKey.
        w.rightClick(w.delegate(1));
        QTRY_VERIFY(menu->property("opened").toBool());
        QVERIFY(w.bridge.rowMenuValid());
        QVERIFY(QMetaObject::invokeMethod(menu, "close"));
        QVERIFY(!menu->property("opened").toBool());
        QVERIFY(rowAccept->property("enabled").toBool());
        QVERIFY(QMetaObject::invokeMethod(rowAccept, "triggered"));
        QTRY_COMPARE(w.decision(1), "Accepted");
        QCOMPARE(w.decision(0), "To review");
        QTRY_VERIFY(!w.bridge.rowMenuValid());

        // 2. Close rowMenu and reopen it on row 0 before the deferred callback executes: the older
        // callback's openSeq check leaves the reopened menu active and targeted at row 0.
        w.rightClick(w.delegate(1));
        QTRY_VERIFY(menu->property("opened").toBool());
        QVERIFY(w.bridge.rowMenuValid());
        const int seqBefore = menu->property("openSeq").toInt();
        QVERIFY(QMetaObject::invokeMethod(menu, "close"));
        QQuickItem *row0 = w.delegate(0);
        QVERIFY(row0);
        const QPointF at(row0->width() / 2.0, row0->height() / 2.0);
        QVERIFY(QMetaObject::invokeMethod(menu, "openFor", Q_ARG(int, 0), Q_ARG(QQuickItem *, row0),
                                          Q_ARG(QPointF, at)));
        QCOMPARE(menu->property("openSeq").toInt(), seqBefore + 1);
        QVERIFY(menu->property("opened").toBool());
        QVERIFY(w.bridge.rowMenuValid());
        QTest::qWait(50);
        QVERIFY(menu->property("opened").toBool());
        QVERIFY(w.bridge.rowMenuValid());
        QClipboard *clipboard = QGuiApplication::clipboard();
        clipboard->clear();
        w.click(rowCopy);
        QTRY_VERIFY(!menu->property("visible").toBool());
        QCOMPARE(clipboard->text(), text(w.bridge.findings()->at(0)->original));
        QTRY_VERIFY(!w.bridge.rowMenuValid());
    }

    // Dismissing QuestionDialog while bridge.editing is true reactivates the parent window without
    // calling restoreFocus() and stealing focus away from editField.
    void questionDialogReactivatesWindowWhileEditingWithoutStealingEditFocus() {
        Shown w({media()});
        StandIn standIn(w);
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);

        QTest::keyClick(w.window, Qt::Key_E);
        QQuickItem *field = inEdit(w, "editField");
        QVERIFY(field);
        QTRY_VERIFY(w.bridge.editing());
        QTRY_VERIFY(field->hasActiveFocus());
        QVERIFY(w.window->isActive());

        standIn.holdQuiet();
        subcheck_ffi::Summary ask = standIn.last->summary;
        ask.busy = true;
        ask.question = subcheck_ffi::Question(subcheck_ffi::Question::kQuit{
            subcheck_ffi::Stopping(subcheck_ffi::Stopping::kScan{0, 1, 0})});
        standIn.emitChanged(ask);

        QObject *dialog = w.find("questionDialog");
        QVERIFY(dialog);
        QTRY_VERIFY(dialog->property("opened").toBool());

        w.click(dialogItem(w, "questionCancel"));
        QTRY_VERIFY(!dialog->property("visible").toBool());
        QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));
        QTRY_VERIFY(w.window->isActive());
        QVERIFY(w.bridge.editing());
        QVERIFY(field->hasActiveFocus());
        w.bridge.holding = false;
    }

    // Footer hides jobProgress and cancelJobButton when idle (preserving footer height and
    // window.minimumHeight), drives determinate/indeterminate progress across scan and apply
    // jobs, sends Action::kCancelJob from both the footer button and File ▸ Cancel Job, and updates
    // button text/enablement and recheck actions while cancelling.
    void footerShowsJobProgressAndCancelJobButtonAndMenu() {
        Shown w({media()});
        StandIn standIn(w);
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        QTRY_VERIFY(w.item("episode1"));
        standIn.holdQuiet();
        const auto releaseHolding = qScopeGuard([&] { w.bridge.holding = false; });

        QQuickItem *statusBar = qobject_cast<QQuickItem *>(w.find("statusBar"));
        QQuickItem *statusLine = qobject_cast<QQuickItem *>(w.find("statusLine"));
        QQuickItem *jobProgress = w.item("jobProgress");
        QQuickItem *cancelJobButton = w.item("cancelJobButton");
        QQuickItem *list = w.item("findings");
        QObject *cancelAction = w.find("cancelJob");
        QObject *recheckAction = w.find("recheckEpisode");
        QObject *epMenu = w.find("episodeMenu");
        QObject *rMenu = w.find("rowMenu");
        QVERIFY(statusBar && statusLine && jobProgress && cancelJobButton && list && cancelAction &&
                recheckAction && epMenu && rMenu);

        // Idle baseline: progress and cancel button hidden, File ▸ Cancel Job disabled.
        QVERIFY(!jobProgress->isVisible());
        QVERIFY(!cancelJobButton->isVisible());
        QVERIFY(!cancelAction->property("enabled").toBool());
        QCOMPARE(cancelJobButton->property("focusPolicy").toInt(), int(Qt::NoFocus));
        const qreal idleFooterHeight = statusBar->height();
        const int idleMinHeight = w.window->minimumHeight();
        const subcheck_ffi::Spent emptySpent{0, 0, 0, 0, 0, 0.0};

        // Single-episode scan Asking 2/5 -> determinate 0.4.
        subcheck_ffi::Summary busy = standIn.last->summary;
        busy.busy = true;
        busy.job = subcheck_ffi::Job(subcheck_ffi::Job::kScanning{
            "r1",
            true,
            0,
            1,
            0,
            0,
            {subcheck_ffi::UnderWay{"E01",
                                    subcheck_ffi::Checking(subcheck_ffi::Checking::kAsking{2, 5})}},
            emptySpent,
            false});
        standIn.emitChanged(busy);
        QTRY_VERIFY(jobProgress->isVisible());
        QVERIFY(cancelJobButton->isVisible());
        QVERIFY(!jobProgress->property("indeterminate").toBool());
        QCOMPARE(jobProgress->property("value").toReal(), 0.4);
        QCOMPARE(cancelJobButton->property("text").toString(), QStringLiteral("Cancel Job"));
        QVERIFY(cancelJobButton->isEnabled());
        QVERIFY(cancelAction->property("enabled").toBool());
        QVERIFY(recheckAction->property("enabled").toBool());

        // Multi-episode scan 1/4 -> determinate 0.25.
        busy.job = subcheck_ffi::Job(
            subcheck_ffi::Job::kScanning{"r1", false, 1, 4, 0, 2, {}, emptySpent, false});
        standIn.emitChanged(busy);
        QTRY_COMPARE(jobProgress->property("value").toReal(), 0.25);
        QVERIFY(!jobProgress->property("indeterminate").toBool());

        // Open episodeMenu and rowMenu before preparing / scan cancelling transitions.
        w.rightClick(w.item("episode1"));
        QTRY_VERIFY(epMenu->property("opened").toBool());
        QQuickItem *epRecheck = rowMenuItem(w, "episodeRecheck");
        QVERIFY(epRecheck && epRecheck->property("enabled").toBool());

        // PreparingScan disables episodeRecheck and Check Episode Again….
        busy.job = subcheck_ffi::Job(subcheck_ffi::Job::kPreparingScan{
            subcheck_ffi::PrepareStage(subcheck_ffi::PrepareStage::kScanningFolders{}), false});
        standIn.emitChanged(busy);
        QTRY_VERIFY(!epRecheck->property("enabled").toBool());
        QVERIFY(!recheckAction->property("enabled").toBool());

        // Scan cancelling: Cancel Job reads "Cancelling…" and disables along with File ▸ Cancel
        // Job, Check Episode Again…, and episodeRecheck.
        busy.job = subcheck_ffi::Job(
            subcheck_ffi::Job::kScanning{"r1", false, 1, 4, 0, 2, {}, emptySpent, true});
        standIn.emitChanged(busy);
        QTRY_COMPARE(cancelJobButton->property("text").toString(), QStringLiteral("Cancelling…"));
        QVERIFY(!cancelJobButton->isEnabled());
        QVERIFY(!cancelAction->property("enabled").toBool());
        QVERIFY(!recheckAction->property("enabled").toBool());
        QVERIFY(!epRecheck->property("enabled").toBool());
        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(!epMenu->property("visible").toBool());

        w.rightClick(w.delegate(0));
        QTRY_VERIFY(rMenu->property("opened").toBool());
        QQuickItem *rRecheck = rowMenuItem(w, "rowRecheck");
        QVERIFY(rRecheck && !rRecheck->property("enabled").toBool());
        QTest::keyClick(w.window, Qt::Key_Escape);
        QTRY_VERIFY(!rMenu->property("visible").toBool());
        w.window->requestActivate();
        QVERIFY(QTest::qWaitForWindowActive(w.window));

        // Apply queued=1 -> indeterminate; clicking Cancel Job sends CancelJob and leaves focus on
        // the findings list.
        busy.job = subcheck_ffi::Job(
            subcheck_ffi::Job::kApplying{subcheck_ffi::ApplyKind::kApply, 0, 1,
                                         subcheck_ffi::ApplyAt(subcheck_ffi::ApplyAt::kOn{
                                             "E01", subcheck_ffi::ApplyStage::kRemux}),
                                         subcheck_ffi::ApplySummary{}, false});
        standIn.emitChanged(busy);
        QTRY_VERIFY(jobProgress->property("indeterminate").toBool());
        QCOMPARE(cancelJobButton->property("text").toString(), QStringLiteral("Cancel Job"));
        QVERIFY(cancelJobButton->isEnabled());
        QVERIFY(cancelAction->property("enabled").toBool());
        QVERIFY(QMetaObject::invokeMethod(list, "forceActiveFocus"));
        QTRY_VERIFY(list->hasActiveFocus());
        qsizetype from = w.bridge.sent.size();
        w.click(cancelJobButton);
        QCOMPARE(w.since(from), QStringList{"CancelJob"});
        QVERIFY(list->hasActiveFocus());

        // Apply queued=3, done=1 -> determinate 1/3; File ▸ Cancel Job sends CancelJob.
        busy.job = subcheck_ffi::Job(
            subcheck_ffi::Job::kApplying{subcheck_ffi::ApplyKind::kDryRun, 1, 3,
                                         subcheck_ffi::ApplyAt(subcheck_ffi::ApplyAt::kOn{
                                             "E02", subcheck_ffi::ApplyStage::kPlan}),
                                         subcheck_ffi::ApplySummary{}, false});
        standIn.emitChanged(busy);
        QTRY_VERIFY(!jobProgress->property("indeterminate").toBool());
        QVERIFY(qAbs(jobProgress->property("value").toReal() - (1.0 / 3.0)) < 1e-6);
        QObject *fileMenu = w.menu("&File");
        QQuickItem *cancelMenuItem = actionItem(fileMenu, cancelAction);
        QVERIFY(fileMenu && cancelMenuItem);
        from = w.bridge.sent.size();
        QVERIFY(QMetaObject::invokeMethod(fileMenu, "open"));
        QTRY_VERIFY(fileMenu->property("opened").toBool());
        w.click(cancelMenuItem);
        QTRY_VERIFY(!fileMenu->property("visible").toBool());
        QCOMPARE(w.since(from), QStringList{"CancelJob"});

        // Apply cancelling disables button/menu/recheck and shows "Cancelling…".
        busy.job = subcheck_ffi::Job(
            subcheck_ffi::Job::kApplying{subcheck_ffi::ApplyKind::kDryRun, 1, 3,
                                         subcheck_ffi::ApplyAt(subcheck_ffi::ApplyAt::kOn{
                                             "E02", subcheck_ffi::ApplyStage::kPlan}),
                                         subcheck_ffi::ApplySummary{}, true});
        standIn.emitChanged(busy);
        QTRY_COMPARE(cancelJobButton->property("text").toString(), QStringLiteral("Cancelling…"));
        QVERIFY(!cancelJobButton->isEnabled());
        QVERIFY(!cancelAction->property("enabled").toBool());
        QVERIFY(!recheckAction->property("enabled").toBool());

        // Job ends -> footer collapses back to exact idle height and minimumHeight.
        busy.busy = false;
        busy.job = subcheck_ffi::Job(
            subcheck_ffi::Job::kApplyCancelled{subcheck_ffi::ApplyKind::kDryRun,
                                               subcheck_ffi::ApplySummary{1, 0, 0, 0, 0, 0},
                                               {},
                                               std::nullopt});
        standIn.emitChanged(busy);
        QTRY_VERIFY(!jobProgress->isVisible());
        QVERIFY(!cancelJobButton->isVisible());
        QVERIFY(!cancelAction->property("enabled").toBool());
        QTRY_COMPARE(statusBar->height(), idleFooterHeight);
        QCOMPARE(w.window->minimumHeight(), idleMinHeight);
    }

    // File ▸ Open Review… (Ctrl+O) works in One by One (where the sidebar hides), pre-selects
    // openRow(), navigates with Up/Down, cancels on Escape/Cancel, confirms with Return/Open/
    // double-click, disables while editing or jobRunning, and shows an empty state when empty.
    void openReviewDialogOpensFolderByKeyboardAndWorksInOneByOne() {
        Shown w({media()});
        StandIn standIn(w);
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        standIn.holdQuiet();
        const auto releaseHolding = qScopeGuard([&] { w.bridge.holding = false; });

        const std::vector<subcheck_ffi::FolderView> folders = {
            {"/m/Show A", "Show A", 5, false},
            {"/m/Show B", "Show B", 2, true},
            {"/m/Show C", "Show C", 0, false},
        };
        standIn.emitChanged(standIn.last->summary, std::nullopt, std::nullopt, std::nullopt,
                            std::nullopt, folders);
        QTRY_COMPARE(w.bridge.folders()->rowCount(), 3);
        QCOMPARE(w.bridge.folders()->openRow(), 1);

        // Switch to One by One (Ctrl+2) where the sidebar is hidden.
        QTest::keyClick(w.window, Qt::Key_2, Qt::ControlModifier);
        QTRY_VERIFY(w.window->property("oneByOne").toBool());
        QVERIFY(!w.item("sidebar")->isVisible());

        QObject *dialog = w.find("openReviewDialog");
        QObject *openReviewAction = w.find("openReview");
        QQuickItem *findings = w.item("findings");
        QVERIFY(dialog && openReviewAction && findings);
        QCOMPARE(dialog->property("popupType").toInt(), 1); // Popup.Window
        QVERIFY(openReviewAction->property("enabled").toBool());

        // Ctrl+O opens OpenReviewDialog pre-selected at openRow() (1), navigates Up/Down, Escape
        // cancels without sending OpenFolder, and restores focus to findings list.
        qsizetype from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_O, Qt::ControlModifier);
        QTRY_VERIFY(dialog->property("opened").toBool());
        QVERIFY(!w.window->property("keysToReview").toBool());
        QQuickItem *reviewList = popupDialogItem(w, "openReviewDialog", "openReviewList");
        QQuickItem *openBtn = popupDialogItem(w, "openReviewDialog", "openReviewOpen");
        QQuickItem *cancelBtn = popupDialogItem(w, "openReviewDialog", "openReviewCancel");
        QQuickItem *emptyLabel = popupDialogItem(w, "openReviewDialog", "openReviewEmpty");
        QVERIFY(reviewList && openBtn && cancelBtn && emptyLabel);
        QCOMPARE(reviewList->property("count").toInt(), 3);
        QCOMPARE(reviewList->property("currentIndex").toInt(), 1);
        QTRY_VERIFY(reviewList->hasActiveFocus());
        QVERIFY(reviewList->property("activeFocusOnTab").toBool());
        QVERIFY(openBtn->isEnabled());
        QVERIFY(!emptyLabel->isVisible());

        // Tab moves from the review list to Cancel, and Shift+Tab returns focus to the list.
        QTest::keyClick(reviewList->window(), Qt::Key_Tab);
        QTRY_VERIFY(cancelBtn->hasActiveFocus());
        QTest::keyClick(cancelBtn->window(), Qt::Key_Backtab, Qt::ShiftModifier);
        QTRY_VERIFY(reviewList->hasActiveFocus());

        QTest::keyClick(reviewList->window(), Qt::Key_Up);
        QCOMPARE(reviewList->property("currentIndex").toInt(), 0);
        QTest::keyClick(reviewList->window(), Qt::Key_Down);
        QTest::keyClick(reviewList->window(), Qt::Key_Down);
        QCOMPARE(reviewList->property("currentIndex").toInt(), 2);
        QTest::keyClick(reviewList->window(), Qt::Key_Escape);
        QTRY_VERIFY(!dialog->property("visible").toBool());
        QCOMPARE(w.since(from), QStringList());
        w.window->requestActivate();
        QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));
        QTRY_VERIFY(findings->hasActiveFocus());

        // Reopen with Ctrl+O, move to row 2, confirm with Return -> sends OpenFolder /m/Show C.
        from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_O, Qt::ControlModifier);
        QTRY_VERIFY(dialog->property("opened").toBool());
        QCOMPARE(reviewList->property("currentIndex").toInt(), 1);
        QTRY_VERIFY(reviewList->hasActiveFocus());
        QTest::keyClick(reviewList->window(), Qt::Key_Down);
        QCOMPARE(reviewList->property("currentIndex").toInt(), 2);
        QTest::keyClick(reviewList->window(), Qt::Key_Return);
        QTRY_VERIFY(!dialog->property("visible").toBool());
        QCOMPARE(w.since(from), QStringList{"OpenFolder /m/Show C"});
        w.window->requestActivate();
        QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));
        QTRY_VERIFY(findings->hasActiveFocus());

        // Open via File ▸ Open Review…, navigate Up to row 0, click Open button -> OpenFolder.
        QObject *fileMenu = w.menu("&File");
        QQuickItem *openMenuItem = actionItem(fileMenu, openReviewAction);
        QVERIFY(fileMenu && openMenuItem);
        from = w.bridge.sent.size();
        QVERIFY(QMetaObject::invokeMethod(fileMenu, "open"));
        QTRY_VERIFY(fileMenu->property("opened").toBool());
        w.click(openMenuItem);
        QTRY_VERIFY(!fileMenu->property("visible").toBool());
        QTRY_VERIFY(dialog->property("opened").toBool());
        QTRY_VERIFY(reviewList->hasActiveFocus());
        QTest::keyClick(reviewList->window(), Qt::Key_Up);
        QCOMPARE(reviewList->property("currentIndex").toInt(), 0);
        w.click(openBtn);
        QTRY_VERIFY(!dialog->property("visible").toBool());
        QCOMPARE(w.since(from), QStringList{"OpenFolder /m/Show A"});
        w.window->requestActivate();
        QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));

        // Double-click row 2 -> sends OpenFolder /m/Show C and closes.
        from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_O, Qt::ControlModifier);
        QTRY_VERIFY(dialog->property("opened").toBool());
        QQuickItem *row2 = openReviewDelegate(w, 2);
        QVERIFY(row2);
        QTest::mouseDClick(row2->window(), Qt::LeftButton, {}, w.middle(row2));
        QTRY_VERIFY(!dialog->property("visible").toBool());
        QCOMPARE(w.since(from), QStringList{"OpenFolder /m/Show C"});
        w.window->requestActivate();
        QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));

        // Clicking Cancel closes without switching.
        from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_O, Qt::ControlModifier);
        QTRY_VERIFY(dialog->property("opened").toBool());
        w.click(cancelBtn);
        QTRY_VERIFY(!dialog->property("visible").toBool());
        QCOMPARE(w.since(from), QStringList());
        w.window->requestActivate();
        QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));

        // File ▸ Open Review… is disabled while bridge.editing is true.
        subcheck_ffi::Summary editing = standIn.last->summary;
        editing.edit = subcheck_ffi::Editing{w.bridge.findings()->at(0)->key, "before"};
        standIn.emitChanged(editing);
        QTRY_VERIFY(w.bridge.editing());
        QVERIFY(!openReviewAction->property("enabled").toBool());
        QTest::keyClick(w.window, Qt::Key_O, Qt::ControlModifier);
        QTest::qWait(50);
        QVERIFY(!dialog->property("visible").toBool());
        standIn.emitChanged(standIn.last->summary);
        QTRY_VERIFY(!w.bridge.editing());

        // File ▸ Open Review… is disabled while bridge.jobRunning is true.
        subcheck_ffi::Summary busy = standIn.last->summary;
        busy.busy = true;
        standIn.emitChanged(busy);
        QTRY_VERIFY(w.bridge.jobRunning());
        QVERIFY(!openReviewAction->property("enabled").toBool());
        QTest::keyClick(w.window, Qt::Key_O, Qt::ControlModifier);
        QTest::qWait(50);
        QVERIFY(!dialog->property("visible").toBool());
        standIn.emitChanged(standIn.last->summary);
        QTRY_VERIFY(!w.bridge.jobRunning());

        // Empty folder list shows empty state and disables Open button.
        standIn.emitChanged(standIn.last->summary, std::nullopt, std::nullopt, std::nullopt,
                            std::nullopt, std::vector<subcheck_ffi::FolderView>{});
        QTRY_COMPARE(w.bridge.folders()->rowCount(), 0);
        QTest::keyClick(w.window, Qt::Key_O, Qt::ControlModifier);
        QTRY_VERIFY(dialog->property("opened").toBool());
        QVERIFY(emptyLabel->isVisible());
        QVERIFY(!reviewList->property("activeFocusOnTab").toBool());
        QVERIFY(!openBtn->isEnabled());
        QTest::keyClick(cancelBtn->window(), Qt::Key_Escape);
        QTRY_VERIFY(!dialog->property("visible").toBool());
    }

    // Help menu opens Keyboard Shortcuts (and ?) with native shortcut text and Help ▸ LLM Costs
    // with empty state followed by live updates when Summary::spent changes.
    void helpMenuOpensShortcutsAndLlmCostsDialogs() {
        Shown w({media()});
        StandIn standIn(w);
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        standIn.holdQuiet();
        const auto releaseHolding = qScopeGuard([&] { w.bridge.holding = false; });

        QObject *helpMenu = w.menu("&Help");
        QObject *shortcutsAction = w.find("keyboardShortcuts");
        QObject *costsAction = w.find("llmCosts");
        QObject *shortcutsDialog = w.find("shortcutsDialog");
        QObject *costsDialog = w.find("llmCostsDialog");
        QQuickItem *findings = w.item("findings");
        QVERIFY(helpMenu && shortcutsAction && costsAction && shortcutsDialog && costsDialog &&
                findings);
        QCOMPARE(shortcutsDialog->property("popupType").toInt(), 1);
        QCOMPARE(costsDialog->property("popupType").toInt(), 1);

        // Press ? -> opens shortcutsDialog, keysToReview false, Close focused, native shortcuts
        // shown; Escape closes and restores focus to findings list.
        QTest::keyClick(w.window, Qt::Key_Question);
        QTRY_VERIFY(shortcutsDialog->property("opened").toBool());
        QVERIFY(!w.window->property("keysToReview").toBool());
        QQuickItem *shortcutsClose = popupDialogItem(w, "shortcutsDialog", "shortcutsClose");
        QQuickItem *shortcutsBody = popupDialogItem(w, "shortcutsDialog", "shortcutsBody");
        QVERIFY(shortcutsClose && shortcutsBody);
        QTRY_VERIFY(shortcutsClose->hasActiveFocus());

        const QStringList shortcutTexts = Shown::lines(shortcutsBody);
        for (const QString &expected : {
                 QStringLiteral("Navigation"),
                 QStringLiteral("Decisions & Editing"),
                 QStringLiteral("Video"),
                 QStringLiteral("Reviews, View & Jobs"),
                 w.bridge.nativeShortcut(QStringLiteral("Return")),
                 w.bridge.nativeShortcut(QStringLiteral("Ctrl+N")),
                 QStringLiteral("Check a Folder…"),
                 w.bridge.nativeShortcut(QStringLiteral("Ctrl+O")),
                 w.bridge.nativeShortcut(QStringLiteral("Shift+A")),
                 QStringLiteral("?"),
             }) {
            QVERIFY2(shortcutTexts.contains(expected), qPrintable(expected));
        }

        QTest::keyClick(shortcutsClose->window(), Qt::Key_Escape);
        QTRY_VERIFY(!shortcutsDialog->property("visible").toBool());
        QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));
        QTRY_VERIFY(findings->hasActiveFocus());

        // Trigger Help ▸ Keyboard Shortcuts from menu bar, then close via Close button.
        QQuickItem *shortcutsItem = actionItem(helpMenu, shortcutsAction);
        QVERIFY(shortcutsItem);
        QVERIFY(QMetaObject::invokeMethod(helpMenu, "open"));
        QTRY_VERIFY(helpMenu->property("opened").toBool());
        w.click(shortcutsItem);
        QTRY_VERIFY(!helpMenu->property("visible").toBool());
        QTRY_VERIFY(shortcutsDialog->property("opened").toBool());
        w.click(shortcutsClose);
        QTRY_VERIFY(!shortcutsDialog->property("visible").toBool());
        QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));
        QTRY_VERIFY(findings->hasActiveFocus());

        // Trigger Help ▸ LLM Costs with empty spent -> shows empty state; emit Summary with spent
        // populated -> updates reactively while open.
        QQuickItem *costsItem = actionItem(helpMenu, costsAction);
        QVERIFY(costsItem);
        QVERIFY(QMetaObject::invokeMethod(helpMenu, "open"));
        QTRY_VERIFY(helpMenu->property("opened").toBool());
        w.click(costsItem);
        QTRY_VERIFY(!helpMenu->property("visible").toBool());
        QTRY_VERIFY(costsDialog->property("opened").toBool());
        QVERIFY(!w.window->property("keysToReview").toBool());

        QQuickItem *costsTitle = popupDialogItem(w, "llmCostsDialog", "llmCostsTitle");
        QQuickItem *costsBody = popupDialogItem(w, "llmCostsDialog", "llmCostsBody");
        QQuickItem *costsEmpty = popupDialogItem(w, "llmCostsDialog", "llmCostsEmpty");
        QQuickItem *costsClose = popupDialogItem(w, "llmCostsDialog", "llmCostsClose");
        QVERIFY(costsTitle && costsBody && costsEmpty && costsClose);
        QTRY_VERIFY(costsClose->hasActiveFocus());
        QCOMPARE(costsTitle->property("text").toString(), w.bridge.title());
        QVERIFY(costsEmpty->isVisible());
        QCOMPARE(costsEmpty->property("text").toString(),
                 QStringLiteral("No LLM usage recorded for this review."));

        subcheck_ffi::Summary withSpent = standIn.last->summary;
        withSpent.spent = subcheck_ffi::Spent{3, 1, 12500, 340, 2, 0.042};
        standIn.emitChanged(withSpent);
        QTRY_VERIFY(!costsEmpty->isVisible());
        QStringList visibleCostLines;
        for (QQuickItem *child : costsBody->childItems()) {
            if (child->isVisible() && child->property("text").isValid()) {
                visibleCostLines << child->property("text").toString();
            }
        }
        QCOMPARE(visibleCostLines,
                 (QStringList{"3 calls (1 reported no usage)", "12.5k in / 340 out tokens",
                              "at least $0.042 at API prices"}));

        QTest::keyClick(costsClose->window(), Qt::Key_Return);
        QTRY_VERIFY(!costsDialog->property("visible").toBool());
        QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));
        QTRY_VERIFY(findings->hasActiveFocus());
    }

    // Local dialogs hold QuestionDialog and lineBreakDialog, block keysToReview and Settings…,
    // preserve editField focus when editing, close on fatal, fit cleanly at 24 pt on a narrow
    // window (including footer progress + Cancel Job), and leave idle minimumHeight unchanged.
    void localDialogsHoldQuestionsCloseOnFatalAndFitAt24Pt() {
        {
            Shown w({media()});
            StandIn standIn(w);
            QVERIFY(w.start());
            QTRY_COMPARE(w.rows(), 2);
            standIn.holdQuiet();
            const auto releaseHolding = qScopeGuard([&] { w.bridge.holding = false; });

            QObject *shortcutsDialog = w.find("shortcutsDialog");
            QObject *openReviewDialog = w.find("openReviewDialog");
            QObject *costsDialog = w.find("llmCostsDialog");
            QObject *applyDialog = w.find("applyDialog");
            QObject *applyCommandsDialog = w.find("applyCommandsDialog");
            QObject *questionDialog = w.find("questionDialog");
            QObject *lineBreakDialog = w.find("lineBreakDialog");
            QObject *settingsAction = w.find("settings");
            QQuickItem *findField = w.item("findField");
            QQuickItem *findings = w.item("findings");
            QQuickItem *statusBar = qobject_cast<QQuickItem *>(w.find("statusBar"));
            QQuickItem *statusLine = qobject_cast<QQuickItem *>(w.find("statusLine"));
            QQuickItem *jobProgress = w.item("jobProgress");
            QQuickItem *cancelJobButton = w.item("cancelJobButton");
            QQuickItem *viewCommandsButton = w.item("viewCommandsButton");
            QVERIFY(shortcutsDialog && openReviewDialog && costsDialog && applyDialog &&
                    applyCommandsDialog && questionDialog && lineBreakDialog && settingsAction &&
                    findField && findings && statusBar && statusLine && jobProgress &&
                    cancelJobButton && viewCommandsButton);

            // Populate folders and LLM spent for dialog layout and interaction checks.
            std::vector<subcheck_ffi::FolderView> folders = manyReviews(3);
            folders[0].open = true;
            subcheck_ffi::Summary base = standIn.last->summary;
            base.spent = subcheck_ffi::Spent{5, 2, 999'500, 31'240, 3, 3.21};
            standIn.emitChanged(base, std::nullopt, std::nullopt, std::nullopt, std::nullopt,
                                folders);
            QTRY_COMPARE(w.bridge.folders()->rowCount(), 30);
            QTRY_COMPARE(w.bridge.spentLines().size(), 3);

            // Focus FindBox, verify ? types into FindBox rather than hijacking input, then open
            // shortcutsDialog via Help ▸ Keyboard Shortcuts -> blocks keysToReview and Settings…,
            // holds both QuestionDialog and lineBreakDialog until closed, then restores focus to
            // findings list (releasing FindBox) once all held dialogs close.
            QTest::keyClick(w.window, Qt::Key_F, Qt::ControlModifier);
            QTRY_VERIFY(findField->hasActiveFocus());
            QTest::keyClick(w.window, Qt::Key_Question);
            QCOMPARE(findField->property("text").toString(), QStringLiteral("?"));
            QVERIFY(!shortcutsDialog->property("visible").toBool());
            findField->setProperty("text", QStringLiteral(""));
            QVERIFY(QMetaObject::invokeMethod(w.find("keyboardShortcuts"), "trigger"));
            QTRY_VERIFY(shortcutsDialog->property("opened").toBool());
            QVERIFY(!w.window->property("keysToReview").toBool());
            QVERIFY(!settingsAction->property("enabled").toBool());

            const qsizetype blockedFrom = w.bridge.sent.size();
            for (const Qt::Key key : {Qt::Key_A, Qt::Key_J, Qt::Key_K}) {
                QTest::keyClick(w.window, key);
            }
            QTest::keyClick(w.window, Qt::Key_F, Qt::ControlModifier);
            QTest::qWait(50);
            QCOMPARE(w.since(blockedFrom), QStringList());

            subcheck_ffi::Summary held = base;
            held.question =
                subcheck_ffi::Question(subcheck_ffi::Question::kRecheck{"E01", "fake-llm"});
            held.line_break_preview = subcheck_ffi::LineBreakPreview{9, {"Row 1"}, {"Row-1"}, 1, 1};
            standIn.emitChanged(held);
            QTest::qWait(50);
            QVERIFY(!questionDialog->property("visible").toBool());
            QVERIFY(!lineBreakDialog->property("visible").toBool());

            QTest::keyClick(popupDialogItem(w, "shortcutsDialog", "shortcutsClose")->window(),
                            Qt::Key_Escape);
            QTRY_VERIFY(!shortcutsDialog->property("visible").toBool());
            QTRY_VERIFY(questionDialog->property("opened").toBool());
            QVERIFY(!lineBreakDialog->property("visible").toBool());

            w.click(dialogItem(w, "questionCancel"));
            QTRY_VERIFY(!questionDialog->property("visible").toBool());
            QVERIFY(!lineBreakDialog->property("visible").toBool());

            held.question.reset();
            standIn.emitChanged(held);
            QTRY_VERIFY(lineBreakDialog->property("opened").toBool());

            held.line_break_preview.reset();
            standIn.emitChanged(held);
            QTRY_VERIFY(!lineBreakDialog->property("visible").toBool());
            QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));
            QTRY_VERIFY(!findField->hasActiveFocus());
            QTRY_VERIFY(findings->hasActiveFocus());

            // OpenReviewDialog, LlmCostsDialog, and ApplyDialog also hold QuestionDialog and
            // disable Settings….
            for (const auto &[trigger, name, focusItem] :
                 {std::tuple{std::function<void()>{[&w] {
                                 QVERIFY(
                                     QMetaObject::invokeMethod(w.find("openReview"), "trigger"));
                             }},
                             "openReviewDialog", "openReviewList"},
                  std::tuple{std::function<void()>{[&w] {
                                 QVERIFY(QMetaObject::invokeMethod(w.find("llmCosts"), "trigger"));
                             }},
                             "llmCostsDialog", "llmCostsClose"},
                  std::tuple{std::function<void()>{[&w] {
                                 QVERIFY(
                                     QMetaObject::invokeMethod(w.find("applyFixes"), "trigger"));
                             }},
                             "applyDialog", "applyCancel"}}) {
                trigger();
                QObject *local = w.find(name);
                QTRY_VERIFY2(local->property("opened").toBool(), name);
                QVERIFY(!w.window->property("keysToReview").toBool());
                QVERIFY(!settingsAction->property("enabled").toBool());
                subcheck_ffi::Summary ask = base;
                ask.question =
                    subcheck_ffi::Question(subcheck_ffi::Question::kRecheck{"E01", "fake-llm"});
                standIn.emitChanged(ask);
                QTest::qWait(50);
                QVERIFY(!questionDialog->property("visible").toBool());
                QTest::keyClick(popupDialogItem(w, name, focusItem)->window(), Qt::Key_Escape);
                QTRY_VERIFY(!local->property("visible").toBool());
                QTRY_VERIFY(questionDialog->property("opened").toBool());
                standIn.emitChanged(base);
                QTRY_VERIFY(!questionDialog->property("visible").toBool());
                w.window->requestActivate();
                QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));
            }

            // Dismissing a local dialog while bridge.editing is true reactivates the main window
            // without stealing active focus from editField.
            subcheck_ffi::Summary editing = base;
            editing.edit = subcheck_ffi::Editing{w.bridge.findings()->at(0)->key, "before"};
            standIn.emitChanged(editing);
            QQuickItem *field = inEdit(w, "editField");
            QVERIFY(field);
            QTRY_VERIFY(w.bridge.editing());
            QTRY_VERIFY(field->hasActiveFocus());
            QVERIFY(QMetaObject::invokeMethod(w.find("llmCosts"), "trigger"));
            QTRY_VERIFY(costsDialog->property("opened").toBool());
            w.click(popupDialogItem(w, "llmCostsDialog", "llmCostsClose"));
            QTRY_VERIFY(!costsDialog->property("visible").toBool());
            QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));
            QTRY_VERIFY(w.window->isActive());
            QVERIFY(w.bridge.editing());
            QVERIFY(field->hasActiveFocus());
            standIn.emitChanged(base);
            QTRY_VERIFY(!w.bridge.editing());
            QTRY_VERIFY(!field->hasActiveFocus());

            // At 24 pt text on the narrowest/shortest window, all three dialogs fit within window
            // bounds without clipped buttons, shortcutsDialog scrolls with Up/Down, footer job
            // progress + Cancel Job fits cleanly, and idle minimumHeight stays unchanged.
            const int minBefore24 = w.window->minimumWidth();
            QSignalSpy laidOut24(w.window, &QQuickWindow::afterAnimating);
            w.settings.setWindowTextSize(24);
            QTRY_VERIFY(!laidOut24.isEmpty());
            QTRY_VERIFY(w.window->minimumWidth() > minBefore24);
            toTheLeastWidth(w);
            if (QTest::currentTestFailed()) {
                return;
            }
            QTRY_VERIFY2(offAtTheLeast(w).isEmpty(), qPrintable(offAtTheLeast(w)));
            QTRY_COMPARE(statusBar->height(), statusLine->implicitHeight());
            const int idleWidth24 = w.window->minimumWidth();
            const int idleHeight24 = w.window->minimumHeight();
            const qreal idleFooter24 = statusBar->height();

            // 1. OpenReviewDialog at 24 pt.
            QTest::keyClick(w.window, Qt::Key_O, Qt::ControlModifier);
            QTRY_VERIFY(openReviewDialog->property("opened").toBool());
            verifyPopupDialogFits(w, "openReviewDialog", {"openReviewCancel", "openReviewOpen"});
            if (QTest::currentTestFailed()) {
                return;
            }
            QQuickItem *openList = popupDialogItem(w, "openReviewDialog", "openReviewList");
            QVERIFY(openList);
            QTRY_VERIFY(openList->hasActiveFocus());
            QTest::keyClick(openList->window(), Qt::Key_Escape);
            QTRY_VERIFY(!openReviewDialog->property("visible").toBool());
            w.window->requestActivate();
            QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));

            // 2. ShortcutsDialog at 24 pt (scrollable via Up/Down).
            QTest::keyClick(w.window, Qt::Key_Question);
            QTRY_VERIFY(shortcutsDialog->property("opened").toBool());
            verifyPopupDialogFits(w, "shortcutsDialog", {"shortcutsClose"});
            if (QTest::currentTestFailed()) {
                return;
            }
            QQuickItem *shortcutsScroll = popupDialogItem(w, "shortcutsDialog", "shortcutsScroll");
            QQuickItem *shortcutsBar = popupDialogItem(w, "shortcutsDialog", "shortcutsScrollBar");
            QQuickItem *shortcutsClose = popupDialogItem(w, "shortcutsDialog", "shortcutsClose");
            QVERIFY(shortcutsScroll && shortcutsBar && shortcutsClose);
            QTRY_VERIFY(shortcutsScroll->property("contentHeight").toReal() >
                        shortcutsScroll->height());
            QCOMPARE(shortcutsBar->property("position").toReal(), 0.0);
            QTest::keyClick(shortcutsClose->window(), Qt::Key_Down);
            QTRY_VERIFY(shortcutsBar->property("position").toReal() > 0.0);
            QTest::keyClick(shortcutsClose->window(), Qt::Key_Up);
            QTRY_COMPARE(shortcutsBar->property("position").toReal(), 0.0);
            QTest::keyClick(shortcutsClose->window(), Qt::Key_Escape);
            QTRY_VERIFY(!shortcutsDialog->property("visible").toBool());
            w.window->requestActivate();
            QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));

            // 3. LlmCostsDialog at 24 pt.
            QVERIFY(QMetaObject::invokeMethod(w.find("llmCosts"), "trigger"));
            QTRY_VERIFY(costsDialog->property("opened").toBool());
            verifyPopupDialogFits(w, "llmCostsDialog", {"llmCostsClose"});
            if (QTest::currentTestFailed()) {
                return;
            }
            QQuickItem *costsClose = popupDialogItem(w, "llmCostsDialog", "llmCostsClose");
            QVERIFY(costsClose);
            QTRY_VERIFY(costsClose->hasActiveFocus());
            QTest::keyClick(costsClose->window(), Qt::Key_Escape);
            QTRY_VERIFY(!costsDialog->property("visible").toBool());
            w.window->requestActivate();
            QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));

            // 3b. ApplyDialog at 24 pt (including Export tracks only row).
            QVERIFY(QMetaObject::invokeMethod(w.find("applyFixes"), "trigger"));
            QTRY_VERIFY(applyDialog->property("opened").toBool());
            verifyPopupDialogFits(w, "applyDialog", {"applyCancel", "applyStart"});
            if (QTest::currentTestFailed()) {
                return;
            }
            w.click(popupDialogItem(w, "applyDialog", "applyModeTracksOnly"));
            verifyPopupDialogFits(w, "applyDialog", {"applyCancel", "applyStart"});
            if (QTest::currentTestFailed()) {
                return;
            }
            QQuickItem *applyCancel = popupDialogItem(w, "applyDialog", "applyCancel");
            QTest::keyClick(applyCancel->window(), Qt::Key_Escape);
            QTRY_VERIFY(!applyDialog->property("visible").toBool());
            w.window->requestActivate();
            QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));

            // 3c. Footer View Commands… button + ApplyCommandsDialog at 24 pt.
            subcheck_ffi::Summary withCmds = base;
            withCmds.job = subcheck_ffi::Job(subcheck_ffi::Job::kApplyDone{
                subcheck_ffi::ApplyKind::kTracksOnly,
                subcheck_ffi::ApplySummary{1, 0, 0, 0, 0, 0},
                {"mkvmerge -o '/tmp/very/long/path/to/output.mkv' '/tmp/input.mkv'"},
                "subcheck apply Show --check"});
            standIn.emitChanged(withCmds);
            QTRY_VERIFY(viewCommandsButton->isVisible());
            QTRY_VERIFY(viewCommandsButton->implicitWidth() <= viewCommandsButton->width() + 0.5);
            w.click(viewCommandsButton);
            QTRY_VERIFY(applyCommandsDialog->property("opened").toBool());
            verifyPopupDialogFits(w, "applyCommandsDialog",
                                  {"applyCommandsCopyAll", "applyCommandsClose"});
            if (QTest::currentTestFailed()) {
                return;
            }
            QTest::keyClick(
                popupDialogItem(w, "applyCommandsDialog", "applyCommandsClose")->window(),
                Qt::Key_Escape);
            QTRY_VERIFY(!applyCommandsDialog->property("visible").toBool());
            w.window->requestActivate();
            QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));
            standIn.emitChanged(base);
            QTRY_VERIFY(!viewCommandsButton->isVisible());
            QTRY_COMPARE(statusBar->height(), idleFooter24);

            // 3d. ExtractDialog at 24 pt.
            QObject *extractDialog = w.find("extractDialog");
            QVERIFY(extractDialog);
            QVERIFY(QMetaObject::invokeMethod(w.find("extractSubtitleAction"), "trigger"));
            QTRY_VERIFY(extractDialog->property("opened").toBool());
            verifyPopupDialogFits(w, "extractDialog", {"extractClose", "extractStart"});
            if (QTest::currentTestFailed()) {
                return;
            }
            QQuickItem *extractClose = popupDialogItem(w, "extractDialog", "extractClose");
            QVERIFY(extractClose);
            QTRY_VERIFY(extractClose->hasActiveFocus());
            QTest::keyClick(extractClose->window(), Qt::Key_Escape);
            QTRY_VERIFY(!extractDialog->property("visible").toBool());
            w.window->requestActivate();
            QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));

            // 4. Footer job progress + Cancel Job at 24 pt on the narrowest window.
            subcheck_ffi::Summary busy24 = base;
            busy24.busy = true;
            busy24.job = subcheck_ffi::Job(
                subcheck_ffi::Job::kScanning{"r1", false, 1, 4, 0, 2, {}, base.spent, false});
            standIn.emitChanged(busy24);
            QTRY_VERIFY(jobProgress->isVisible());
            QVERIFY(cancelJobButton->isVisible());
            QTRY_VERIFY(cancelJobButton->implicitWidth() <= cancelJobButton->width() + 0.5);
            QCOMPARE(w.window->minimumWidth(), idleWidth24);
            const auto footerLayoutError = [&]() -> QString {
                const QPointF statusPos = statusLine->mapToItem(statusBar, QPointF(0, 0));
                const QPointF progressPos = jobProgress->mapToItem(statusBar, QPointF(0, 0));
                const QPointF cancelPos = cancelJobButton->mapToItem(statusBar, QPointF(0, 0));
                if (statusPos.x() < -0.5) {
                    return QStringLiteral("statusLine x=%1").arg(statusPos.x());
                }
                if (statusPos.x() + statusLine->width() > progressPos.x() + 0.5) {
                    return QStringLiteral("statusLine overlaps jobProgress");
                }
                if (progressPos.x() + jobProgress->width() > cancelPos.x() + 0.5) {
                    return QStringLiteral("jobProgress overlaps cancelJobButton");
                }
                if (cancelPos.x() + cancelJobButton->width() > statusBar->width() + 0.5) {
                    return QStringLiteral("cancelJobButton clipped at %1 > %2")
                        .arg(cancelPos.x() + cancelJobButton->width())
                        .arg(statusBar->width());
                }
                return {};
            };
            QTRY_VERIFY2(footerLayoutError().isEmpty(), qPrintable(footerLayoutError()));

            standIn.emitChanged(base);
            QTRY_VERIFY(!jobProgress->isVisible());
            QTRY_COMPARE(statusBar->height(), idleFooter24);
            QCOMPARE(w.window->minimumHeight(), idleHeight24);
            // OpenReviewDialog, ShortcutsDialog, and LlmCostsDialog close open menus on
            // aboutToShow.
            QObject *rMenu = w.find("rowMenu");
            QObject *epMenu = w.find("episodeMenu");
            QVERIFY(rMenu && epMenu);
            w.rightClick(w.delegate(0));
            QTRY_VERIFY(rMenu->property("opened").toBool());
            QVERIFY(QMetaObject::invokeMethod(w.find("keyboardShortcuts"), "trigger"));
            QTRY_VERIFY(shortcutsDialog->property("opened").toBool());
            QTRY_VERIFY(!rMenu->property("visible").toBool());
            QTRY_VERIFY(shortcutsClose->hasActiveFocus());
            QTest::keyClick(shortcutsClose->window(), Qt::Key_Escape);
            QTRY_VERIFY(!shortcutsDialog->property("visible").toBool());
            w.window->requestActivate();
            QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));

            QTRY_VERIFY(w.item("episode0"));
            w.rightClick(w.item("episode0"));
            QTRY_VERIFY(epMenu->property("opened").toBool());
            QVERIFY(QMetaObject::invokeMethod(w.find("openReview"), "trigger"));
            QTRY_VERIFY(openReviewDialog->property("opened").toBool());
            QTRY_VERIFY(!epMenu->property("visible").toBool());
            QTRY_VERIFY(openList->hasActiveFocus());
            QTest::keyClick(openList->window(), Qt::Key_Escape);
            QTRY_VERIFY(!openReviewDialog->property("visible").toBool());
            w.window->requestActivate();
            QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));
        }

        // Fatal error closes any open local dialog and shows the fatal dialog.
        for (const char *name :
             {"openReviewDialog", "checkFolderDialog", "shortcutsDialog", "llmCostsDialog",
              "applyDialog", "applyCommandsDialog", "extractDialog"}) {
            Shown w({media()});
            QVERIFY(w.start());
            QTRY_COMPARE(w.rows(), 2);
            QObject *local = w.find(name);
            QObject *fatalDialog = w.find("fatal");
            QVERIFY(local && fatalDialog);
            if (qstrcmp(name, "openReviewDialog") == 0) {
                QVERIFY(QMetaObject::invokeMethod(w.find("openReview"), "trigger"));
            } else if (qstrcmp(name, "checkFolderDialog") == 0) {
                QVERIFY(QMetaObject::invokeMethod(w.find("checkAFolderAction"), "trigger"));
            } else if (qstrcmp(name, "shortcutsDialog") == 0) {
                QVERIFY(QMetaObject::invokeMethod(w.find("keyboardShortcuts"), "trigger"));
            } else if (qstrcmp(name, "llmCostsDialog") == 0) {
                QVERIFY(QMetaObject::invokeMethod(w.find("llmCosts"), "trigger"));
            } else if (qstrcmp(name, "applyDialog") == 0) {
                QVERIFY(QMetaObject::invokeMethod(w.find("applyFixes"), "trigger"));
            } else if (qstrcmp(name, "extractDialog") == 0) {
                QVERIFY(QMetaObject::invokeMethod(w.find("extractSubtitleAction"), "trigger"));
            } else {
                QVERIFY(QMetaObject::invokeMethod(local, "openSheet"));
            }
            QTRY_VERIFY2(local->property("opened").toBool(), name);
            emit w.bridge.eventArrived(
                subcheck_ffi::Event(subcheck_ffi::Event::kEnded{std::string("fatal failure"), {}}));
            QTRY_VERIFY2(fatalDialog->property("opened").toBool(), name);
            QTRY_VERIFY2(!local->property("visible").toBool(), name);
        }
    }

    // Launching against an empty store shows the welcome panel, keeps the embedded video window
    // hidden, enables Check a Folder…, disables review-only controls, and quits cleanly.
    void emptyStoreShowsWelcomeAndHidesVideo() {
        IsolatedStore store;
        QVERIFY(store.init());
        const auto env = store.isolateEnv();

        Shown w({});
        QSignalSpy finished(&w.bridge, &SessionBridge::finished);
        QVERIFY(w.start());
        QTRY_VERIFY(w.bridge.canStartScan());

        QVERIFY(!w.bridge.hasReview());
        QCOMPARE(w.bridge.title(), QStringLiteral("Subcheck"));
        QQuickItem *emptyWelcome = w.item("emptyWelcome");
        QQuickItem *welcomeCheck = w.item("welcomeCheckFolder");
        QQuickItem *sidebarCheck = w.item("checkAFolder");
        QQuickItem *listColumn = w.item("listColumn");
        QQuickItem *details = w.item("details");
        QQuickItem *findBox = w.item("findBox");
        QObject *checkAction = w.find("checkAFolderAction");
        QObject *recheckAction = w.find("recheckEpisode");
        QObject *applyAction = w.find("applyFixes");
        QObject *previewAction = w.find("previewFixes");
        QObject *findAction = w.find("find");
        QObject *undoAction = w.find("undo");
        QObject *layoutList = w.find("layoutList");
        QObject *layoutOneByOne = w.find("layoutOneByOne");
        QObject *switchView = w.find("switchView");
        QObject *popOut = w.find("popOutVideo");
        QObject *container = w.find("videoContainer");
        QQuickWindow *video = w.videoWindow();
        QVERIFY(emptyWelcome && welcomeCheck && sidebarCheck && listColumn && details && findBox &&
                checkAction && recheckAction && applyAction && previewAction && findAction &&
                undoAction && layoutList && layoutOneByOne && switchView && popOut && container &&
                video);

        QVERIFY(emptyWelcome->isVisible());
        QCOMPARE(listColumn->opacity(), 0.0);
        QVERIFY(!listColumn->isEnabled());
        QCOMPARE(details->opacity(), 0.0);
        QVERIFY(!details->isEnabled());
        QVERIFY(!video->isVisible());
        QVERIFY(!container->property("window").value<QWindow *>());
        QVERIFY(!w.window->property("canPopOut").toBool());

        QVERIFY(welcomeCheck->isVisible() && welcomeCheck->isEnabled());
        QVERIFY(sidebarCheck->isVisible() && sidebarCheck->isEnabled());
        QVERIFY(checkAction->property("enabled").toBool());

        QVERIFY(!recheckAction->property("enabled").toBool());
        QVERIFY(applyAction->property("enabled").toBool());
        QVERIFY(!previewAction->property("enabled").toBool());
        QVERIFY(!findBox->isEnabled());
        QVERIFY(!findAction->property("enabled").toBool());
        QVERIFY(!undoAction->property("enabled").toBool());
        QVERIFY(!layoutList->property("enabled").toBool());
        QVERIFY(!layoutOneByOne->property("enabled").toBool());
        QVERIFY(!switchView->property("enabled").toBool());
        QVERIFY(!popOut->property("enabled").toBool());
        QQuickItem *filter0 = w.item("filter0");
        QVERIFY(filter0);
        QVERIFY(!filter0->isEnabled());
        QVERIFY(!filter0->property("highlighted").toBool());

        QTest::keyClick(w.window, Qt::Key_Q, Qt::ControlModifier);
        QTRY_COMPARE(finished.count(), 1);
        QCOMPARE(finished[0][0].toInt(), 0);
        QCOMPARE(w.out.str(), "");
        QCOMPARE(w.err.str(), "");
    }

    // CheckFolderDialog opens via Ctrl+N and the welcome button, surfaces config.toml parse errors
    // while keeping presets available, loads configured LLM entries, gates Start Check on paths and
    // non-empty Ollama model names, deduplicates added paths, and transitions an empty window into
    // a live folder review with streamed findings.
    void checkFolderDialogValidatesAndStartsLiveScan() {
        IsolatedStore store;
        QVERIFY(store.init());
        const QString showDir = store.root.filePath("LiveShow");
        QVERIFY(QDir().mkpath(showDir));
        const QString fixture =
            QStringLiteral(QT_TESTCASE_SOURCEDIR "/../../core/tests/fixtures/typos.mkv");
        QVERIFY(QFile::copy(fixture, showDir + "/LiveShow - E01.mkv"));

        // Start with broken config.toml to verify inline configError reporting.
        {
            QFile cfg(store.configPath());
            QVERIFY(cfg.open(QIODevice::WriteOnly | QIODevice::Truncate));
            cfg.write("default = [\n");
        }
        const auto env = store.isolateEnv();

        Shown w({});
        QVERIFY(w.start());
        QTRY_VERIFY(w.bridge.canStartScan());

        QObject *dialog = w.find("checkFolderDialog");
        QVERIFY(dialog);
        QCOMPARE(dialog->property("popupType").toInt(), 1); // Popup.Window

        // Open via Ctrl+N: broken config.toml displays configErrorLabel and still lists presets.
        QTest::keyClick(w.window, Qt::Key_N, Qt::ControlModifier);
        QTRY_VERIFY(dialog->property("opened").toBool());
        QQuickItem *pathList = popupDialogItem(w, "checkFolderDialog", "checkFolderPathList");
        QQuickItem *addFolderBtn = popupDialogItem(w, "checkFolderDialog", "addFolderButton");
        QQuickItem *addFilesBtn = popupDialogItem(w, "checkFolderDialog", "addFilesButton");
        QQuickItem *llmCombo = popupDialogItem(w, "checkFolderDialog", "llmCombo");
        QQuickItem *ollamaField = popupDialogItem(w, "checkFolderDialog", "ollamaModelField");
        QQuickItem *configErr = popupDialogItem(w, "checkFolderDialog", "configErrorLabel");
        QQuickItem *langsField = popupDialogItem(w, "checkFolderDialog", "langsField");
        QQuickItem *forceCheck = popupDialogItem(w, "checkFolderDialog", "forceCheck");
        QQuickItem *cancelBtn = popupDialogItem(w, "checkFolderDialog", "checkFolderCancel");
        QQuickItem *startBtn = popupDialogItem(w, "checkFolderDialog", "checkFolderStart");
        QVERIFY(pathList && addFolderBtn && addFilesBtn && llmCombo && ollamaField && configErr &&
                langsField && forceCheck && cancelBtn && startBtn);

        QVERIFY(configErr->isVisible());
        QVERIFY(!configErr->property("text").toString().isEmpty());
        QVERIFY(llmCombo->property("count").toInt() >= 3); // claude, gpt, Ollama model…
        QCOMPARE(langsField->property("text").toString(), QStringLiteral("eng"));
        QVERIFY(!forceCheck->property("checked").toBool());
        QVERIFY(!startBtn->isEnabled());

        w.click(cancelBtn);
        QTRY_VERIFY(!dialog->property("visible").toBool());
        w.window->requestActivate();
        QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));

        // Write a valid config.toml with the local fake LLM script as default.
        {
            QFile cfg(store.configPath());
            QVERIFY(cfg.open(QIODevice::WriteOnly | QIODevice::Truncate));
            const QByteArray toml =
                QByteArrayLiteral("default = \"fake\"\n\n[llm.fake]\ncommand = \"'") +
                store.llmScript().toUtf8() + QByteArrayLiteral("'\"\n");
            QCOMPARE(cfg.write(toml), toml.size());
        }

        // Open via welcomeCheckFolder button.
        QQuickItem *welcomeCheck = w.item("welcomeCheckFolder");
        QVERIFY(welcomeCheck);
        w.click(welcomeCheck);
        QTRY_VERIFY(dialog->property("opened").toBool());
        QVERIFY(!configErr->isVisible());
        QCOMPARE(llmCombo->property("count").toInt(), 4); // fake, claude, gpt, Ollama model…
        QCOMPARE(llmCombo->property("currentIndex").toInt(), 0);
        QVERIFY(llmCombo->property("currentText").toString().startsWith("fake"));
        QVERIFY(!ollamaField->isVisible());
        QVERIFY(!startBtn->isEnabled());

        // Deduplicate paths added via addPaths and preserve leading/trailing spaces verbatim.
        const QString spacedPath = QStringLiteral("  /tmp/ show with spaces /  ");
        const QStringList duplicatePaths{showDir, showDir, QString(), spacedPath};
        QVERIFY(QMetaObject::invokeMethod(dialog, "addPaths", Q_ARG(QStringList, duplicatePaths)));
        QCOMPARE(pathList->property("count").toInt(), 2);
        QCOMPARE(dialog->property("paths").toStringList(), (QStringList{showDir, spacedPath}));
        QVERIFY(QMetaObject::invokeMethod(dialog, "removePath", Q_ARG(int, 1)));
        QCOMPARE(pathList->property("count").toInt(), 1);
        QCOMPARE(dialog->property("paths").toStringList(), QStringList{showDir});
        QVERIFY(startBtn->isEnabled());

        // Selecting Ollama model… reveals ollamaModelField and requires a non-empty model name.
        const int ollamaIndex = llmCombo->property("count").toInt() - 1;
        llmCombo->setProperty("currentIndex", ollamaIndex);
        QTRY_VERIFY(ollamaField->isVisible());
        QVERIFY(!startBtn->isEnabled());
        ollamaField->setProperty("text", QStringLiteral("   "));
        QVERIFY(!startBtn->isEnabled());
        ollamaField->setProperty("text", QStringLiteral("qwen2.5:14b"));
        QVERIFY(startBtn->isEnabled());

        // Switch back to configured fake LLM and start the live scan.
        llmCombo->setProperty("currentIndex", 0);
        QTRY_VERIFY(!ollamaField->isVisible());
        QVERIFY(startBtn->isEnabled());

        w.click(startBtn);
        QTRY_VERIFY(!dialog->property("visible").toBool());
        QTRY_VERIFY_WITH_TIMEOUT(w.bridge.hasReview() && !w.bridge.jobRunning() && w.rows() == 2,
                                 15000);

        QVERIFY(!w.item("emptyWelcome")->isVisible());
        QCOMPARE(w.item("listColumn")->opacity(), 1.0);
        QVERIFY(w.item("listColumn")->isEnabled());
        QCOMPARE(w.item("details")->opacity(), 1.0);
        QVERIFY(w.item("details")->isEnabled());
        QCOMPARE(w.bridge.title(), QStringLiteral("LiveShow"));
        QCOMPARE(w.bridge.folders()->rowCount(), 1);
        QCOMPARE(w.bridge.folders()->openRow(), 0);
        QTRY_VERIFY(w.item("review0") && w.item("review0")->property("highlighted").toBool());
        QVERIFY(w.item("findBox")->isEnabled());
        QVERIFY(w.find("recheckEpisode")->property("enabled").toBool());

        QSignalSpy finished(&w.bridge, &SessionBridge::finished);
        w.bridge.quit();
        QTRY_COMPARE(finished.count(), 1);
        QCOMPARE(finished[0][0].toInt(), 0);
    }

    // Scanning an empty folder keeps the current view and reports "No MKV files found."; scanning
    // an already-checked folder opens its folder view and reports "All 1 file is already checked.".
    void checkFolderAlreadyCheckedAndEmptyFolder() {
        IsolatedStore store;
        QVERIFY(store.init());
        const QString showA = store.root.filePath("ShowA");
        const QString showB = store.root.filePath("ShowB");
        const QString emptyDir = store.root.filePath("EmptyFolder");
        QVERIFY(QDir().mkpath(showA) && QDir().mkpath(showB) && QDir().mkpath(emptyDir));
        const QString fixture =
            QStringLiteral(QT_TESTCASE_SOURCEDIR "/../../core/tests/fixtures/typos.mkv");
        QVERIFY(QFile::copy(fixture, showA + "/ShowA - E01.mkv"));
        QVERIFY(QFile::copy(fixture, showB + "/ShowB - E01.mkv"));
        {
            QFile cfg(store.configPath());
            QVERIFY(cfg.open(QIODevice::WriteOnly | QIODevice::Truncate));
            const QByteArray toml =
                QByteArrayLiteral("default = \"fake\"\n\n[llm.fake]\ncommand = \"'") +
                store.llmScript().toUtf8() + QByteArrayLiteral("'\"\n");
            QCOMPARE(cfg.write(toml), toml.size());
        }
        QVERIFY(store.scan(showA, QStringLiteral("fake")));
        QVERIFY(store.scan(showB, QStringLiteral("fake")));

        const auto env = store.isolateEnv();
        Shown w({showA.toStdString()});
        QVERIFY(w.start());
        QTRY_VERIFY(w.bridge.hasReview() && w.rows() == 2);
        QCOMPARE(w.bridge.title(), QStringLiteral("ShowA"));

        QObject *dialog = w.find("checkFolderDialog");
        QQuickItem *sidebarCheck = w.item("checkAFolder");
        QVERIFY(dialog && sidebarCheck);
        // Wait for the sidebar's reviews list to finish laying out before clicking below it.
        QTRY_VERIFY(w.item("review1") && sidebarCheck->isEnabled());

        // 1. Empty folder keeps ShowA open and reports "No MKV files found.".
        w.click(sidebarCheck);
        QTRY_VERIFY(dialog->property("opened").toBool());
        QQuickItem *startBtn = popupDialogItem(w, "checkFolderDialog", "checkFolderStart");
        QVERIFY(startBtn);
        const QStringList emptyPaths{emptyDir};
        QVERIFY(QMetaObject::invokeMethod(dialog, "addPaths", Q_ARG(QStringList, emptyPaths)));
        QVERIFY(startBtn->isEnabled());
        w.click(startBtn);
        QTRY_VERIFY(!dialog->property("visible").toBool());
        QTRY_COMPARE_WITH_TIMEOUT(w.bridge.statusLine(), QStringLiteral("No MKV files found."),
                                  10000);
        QVERIFY(!w.bridge.jobRunning());
        QCOMPARE(w.bridge.title(), QStringLiteral("ShowA"));
        w.window->requestActivate();
        QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));

        // 2. Already-checked ShowB switches to ShowB's folder view with its cached status message.
        w.click(sidebarCheck);
        QTRY_VERIFY(dialog->property("opened").toBool());
        const QStringList showBPaths{showB};
        QVERIFY(QMetaObject::invokeMethod(dialog, "addPaths", Q_ARG(QStringList, showBPaths)));
        QVERIFY(startBtn->isEnabled());
        w.click(startBtn);
        QTRY_VERIFY(!dialog->property("visible").toBool());
        QTRY_COMPARE_WITH_TIMEOUT(w.bridge.title(), QStringLiteral("ShowB"), 10000);
        QTRY_COMPARE(w.bridge.statusLine(), QStringLiteral("All 1 file is already checked."));
        QVERIFY(!w.bridge.jobRunning());
        QCOMPARE(w.rows(), 2);

        QSignalSpy finished(&w.bridge, &SessionBridge::finished);
        w.bridge.quit();
        QTRY_COMPARE(finished.count(), 1);
        QCOMPARE(finished[0][0].toInt(), 0);
    }

    // ApplyDialog resets mode to Apply fixes on reopen, discards unsaved flag toggles on Cancel,
    // visually forces Full Check on when Keep .orig backups is unchecked without clobbering the
    // stored applyFullCheck preference, persists preferences on submit, and validates TracksOnly
    // export directory.
    void applyDialogModeOptionsPersistenceAndCancelDiscard() {
        IsolatedStore store;
        QVERIFY(store.init());
        QVERIFY(store.copyFixture("typos.mkv"));
        QVERIFY(store.scan());

        const auto env = store.isolateEnv();
        Shown w({store.mediaDir()});
        StandIn standIn(w);
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);

        QObject *dialog = w.find("applyDialog");
        QQuickItem *findings = w.item("findings");
        QVERIFY(dialog && findings);
        QCOMPARE(dialog->property("popupType").toInt(), 1); // Popup.Window
        ApplyDoneWatcher applyDone(w);

        // 0. With 0 accepted fixes, Current review shows "No accepted fixes in this review" and
        // applyStart is disabled.
        QTest::keyClick(w.window, Qt::Key_A, Qt::ShiftModifier);
        QTRY_VERIFY(dialog->property("opened").toBool());
        QQuickItem *currentSummary0 = popupDialogItem(w, "applyDialog", "applyCurrentSummary");
        QQuickItem *startBtn0 = popupDialogItem(w, "applyDialog", "applyStart");
        QQuickItem *cancelBtn0 = popupDialogItem(w, "applyDialog", "applyCancel");
        QVERIFY(currentSummary0 && startBtn0 && cancelBtn0);
        QCOMPARE(currentSummary0->property("text").toString(),
                 QStringLiteral("No accepted fixes in this review"));
        QVERIFY(!startBtn0->isEnabled());
        w.click(cancelBtn0);
        QTRY_VERIFY(!dialog->property("visible").toBool());
        w.window->requestActivate();
        QVERIFY(QTest::qWaitForWindowActive(w.window));

        // Accept row 0 ("befor") so Current review has an accepted fix and applyStart is enabled.
        QTest::keyClick(w.window, Qt::Key_A);
        QTRY_COMPARE(w.decision(0), "Accepted");

        // 1. Open ApplyDialog: defaults to Current target, Apply fixes mode, keepBackup=true,
        // fullCheck=false, karaoke=false, focus on Cancel.
        QTest::keyClick(w.window, Qt::Key_A, Qt::ShiftModifier);
        QTRY_VERIFY(dialog->property("opened").toBool());
        QVERIFY(!w.window->property("keysToReview").toBool());

        QQuickItem *targetCurrent = popupDialogItem(w, "applyDialog", "applyTargetCurrent");
        QQuickItem *targetFolder = popupDialogItem(w, "applyDialog", "applyTargetFolder");
        QQuickItem *targetFolderPath = popupDialogItem(w, "applyDialog", "applyTargetFolderPath");
        QQuickItem *currentSummary = popupDialogItem(w, "applyDialog", "applyCurrentSummary");
        QQuickItem *modeApply = popupDialogItem(w, "applyDialog", "applyModeApply");
        QQuickItem *modePreview = popupDialogItem(w, "applyDialog", "applyModePreview");
        QQuickItem *modeTracksOnly = popupDialogItem(w, "applyDialog", "applyModeTracksOnly");
        QQuickItem *modeCheck = popupDialogItem(w, "applyDialog", "applyModeCheck");
        QQuickItem *tracksDirField = popupDialogItem(w, "applyDialog", "applyTracksDirField");
        QQuickItem *keepBackupCheck = popupDialogItem(w, "applyDialog", "applyKeepBackupCheck");
        QQuickItem *fullCheck = popupDialogItem(w, "applyDialog", "applyFullCheck");
        QQuickItem *fullRequiredNote = popupDialogItem(w, "applyDialog", "applyFullRequiredNote");
        QQuickItem *karaokeCheck = popupDialogItem(w, "applyDialog", "applyKaraokeCheck");
        QQuickItem *cancelBtn = popupDialogItem(w, "applyDialog", "applyCancel");
        QQuickItem *startBtn = popupDialogItem(w, "applyDialog", "applyStart");
        QVERIFY(targetCurrent && targetFolder && targetFolderPath && currentSummary && modeApply &&
                modePreview && modeTracksOnly && modeCheck && tracksDirField && keepBackupCheck &&
                fullCheck && fullRequiredNote && karaokeCheck && cancelBtn && startBtn);

        QVERIFY(targetCurrent->isVisible() && targetCurrent->property("checked").toBool());
        QCOMPARE(currentSummary->property("text").toString(), QStringLiteral("1 fix in 1 episode"));
        QVERIFY(modeApply->property("checked").toBool());
        QVERIFY(keepBackupCheck->isEnabled() && keepBackupCheck->property("checked").toBool());
        QVERIFY(fullCheck->isEnabled() && !fullCheck->property("checked").toBool());
        QVERIFY(!fullRequiredNote->isVisible());
        QVERIFY(karaokeCheck->isEnabled() && !karaokeCheck->property("checked").toBool());
        QCOMPARE(startBtn->property("text").toString(), QStringLiteral("Apply Fixes"));
        QVERIFY(startBtn->isEnabled());
        QTRY_VERIFY(cancelBtn->hasActiveFocus());

        // 2. Uncheck Keep .orig backups -> Full Check visually checked + disabled with required
        // note; check Fix karaoke; switch to Check remuxes -> Full Check returns to false + enabled
        // and note hides; then Cancel discards all unsaved edits.
        w.click(keepBackupCheck);
        QVERIFY(!keepBackupCheck->property("checked").toBool());
        QTRY_VERIFY(fullCheck->property("checked").toBool());
        QVERIFY(!fullCheck->isEnabled());
        QVERIFY(fullRequiredNote->isVisible());
        QCOMPARE(fullRequiredNote->property("text").toString(),
                 QStringLiteral("Required when backups are off"));

        w.click(karaokeCheck);
        QVERIFY(karaokeCheck->property("checked").toBool());

        w.click(modeCheck);
        QVERIFY(modeCheck->property("checked").toBool());
        QVERIFY(!keepBackupCheck->isEnabled());
        QVERIFY(fullCheck->isEnabled() && !fullCheck->property("checked").toBool());
        QVERIFY(!fullRequiredNote->isVisible());
        QCOMPARE(startBtn->property("text").toString(), QStringLiteral("Check Remuxes"));

        w.click(targetFolder);
        targetFolderPath->setProperty("text", store.root.filePath("unsaved-folder"));

        w.click(cancelBtn);
        QTRY_VERIFY(!dialog->property("visible").toBool());
        QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));
        QTRY_VERIFY(findings->hasActiveFocus());
        QVERIFY(w.settings.applyKeepBackup());
        QVERIFY(!w.settings.applyFullCheck());
        QVERIFY(!w.settings.applyKaraoke());

        // 3. Reopen -> target resets to Current, unsaved folder path clears, mode resets to Apply
        // fixes, and checkboxes reload from WindowSettings.
        QTest::keyClick(w.window, Qt::Key_A, Qt::ShiftModifier);
        QTRY_VERIFY(dialog->property("opened").toBool());
        QVERIFY(targetCurrent->property("checked").toBool());
        QCOMPARE(targetFolderPath->property("text").toString(), QString());
        QVERIFY(modeApply->property("checked").toBool());
        QVERIFY(keepBackupCheck->property("checked").toBool());
        QVERIFY(fullCheck->isEnabled() && !fullCheck->property("checked").toBool());
        QVERIFY(!fullRequiredNote->isVisible());
        QVERIFY(!karaokeCheck->property("checked").toBool());

        // 4. TracksOnly disables applyStart when export dir is empty and enables it once set.
        w.click(modeTracksOnly);
        QVERIFY(tracksDirField->isVisible());
        QCOMPARE(tracksDirField->property("text").toString(), QString());
        QCOMPARE(startBtn->property("text").toString(), QStringLiteral("Export Tracks"));
        QVERIFY(!startBtn->isEnabled());
        tracksDirField->setProperty("text", store.root.filePath("tracks-out"));
        QVERIFY(startBtn->isEnabled());
        tracksDirField->setProperty("text", QString());
        QVERIFY(!startBtn->isEnabled());

        // 5. Switch back to Apply fixes, uncheck Keep .orig backups, check Fix karaoke, switch to
        // Check and back (confirming userFullCheck stays false), then switch to Preview and submit.
        w.click(modeApply);
        w.click(keepBackupCheck);
        QVERIFY(fullCheck->property("checked").toBool() && !fullCheck->isEnabled());
        w.click(karaokeCheck);
        w.click(modeCheck);
        QVERIFY(!fullCheck->property("checked").toBool() && fullCheck->isEnabled());
        w.click(modeApply);
        QVERIFY(fullCheck->property("checked").toBool() && !fullCheck->isEnabled());

        w.click(modePreview);
        QCOMPARE(startBtn->property("text").toString(), QStringLiteral("Preview Fixes"));
        QVERIFY(startBtn->isEnabled());
        const qsizetype from = w.bridge.sent.size();
        w.click(startBtn);
        QTRY_VERIFY(!dialog->property("visible").toBool());
        QCOMPARE(w.since(from), QStringList{"RunApply target=current mode=dryRun karaoke"});
        QTRY_COMPARE(applyDone.count, 1);

        // Submitting preserved user's stored applyFullCheck == false while saving keepBackup=false
        // and karaoke=true!
        QVERIFY(!w.settings.applyKeepBackup());
        QVERIFY(!w.settings.applyFullCheck());
        QVERIFY(w.settings.applyKaraoke());

        // 6. Next open resets mode to Apply fixes with remembered flags (keepBackup=false forces
        // fullCheck display on, and re-enabling keepBackup drops fullCheck back to false).
        w.window->requestActivate();
        QVERIFY(QTest::qWaitForWindowActive(w.window));
        QTest::keyClick(w.window, Qt::Key_A, Qt::ShiftModifier);
        QTRY_VERIFY(dialog->property("opened").toBool());
        QVERIFY(modeApply->property("checked").toBool());
        QVERIFY(!keepBackupCheck->property("checked").toBool());
        QVERIFY(fullCheck->property("checked").toBool() && !fullCheck->isEnabled());
        QVERIFY(fullRequiredNote->isVisible());
        QVERIFY(karaokeCheck->property("checked").toBool());
        w.click(keepBackupCheck);
        QVERIFY(fullCheck->isEnabled() && !fullCheck->property("checked").toBool());
        QVERIFY(!fullRequiredNote->isVisible());

        // 7. Explicitly check fullCheck while backups are kept, submit Preview ->
        // settings.applyFullCheck() == true is persisted and remembered on next reopen.
        w.click(fullCheck);
        QVERIFY(fullCheck->property("checked").toBool());
        w.click(modePreview);
        const qsizetype fromPreview2 = w.bridge.sent.size();
        w.click(startBtn);
        QTRY_VERIFY(!dialog->property("visible").toBool());
        QCOMPARE(w.since(fromPreview2), QStringList{"RunApply target=current mode=dryRun karaoke"});
        QTRY_COMPARE(applyDone.count, 2);
        QVERIFY(w.settings.applyKeepBackup());
        QVERIFY(w.settings.applyFullCheck());
        QVERIFY(w.settings.applyKaraoke());

        w.window->requestActivate();
        QVERIFY(QTest::qWaitForWindowActive(w.window));
        QTest::keyClick(w.window, Qt::Key_A, Qt::ShiftModifier);
        QTRY_VERIFY(dialog->property("opened").toBool());
        QVERIFY(modeApply->property("checked").toBool());
        QVERIFY(fullCheck->property("checked").toBool() && fullCheck->isEnabled());

        // 8. Check remuxes mode sends full=true when fullCheck is checked, and when
        // !hasReview && bridge.folders.rowCount() > 0, ApplyDialog defaults to Stored review.
        standIn.holdQuiet();
        const auto releaseHolding = qScopeGuard([&] { w.bridge.holding = false; });
        w.click(modeCheck);
        const qsizetype fromCheck = w.bridge.sent.size();
        w.click(startBtn);
        QTRY_VERIFY(!dialog->property("visible").toBool());
        QCOMPARE(w.since(fromCheck),
                 QStringList{"RunApply target=current mode=check full=true karaoke"});

        subcheck_ffi::Summary noReview = standIn.last->summary;
        noReview.has_review = false;
        standIn.emitChanged(noReview, std::nullopt, std::nullopt, std::nullopt, std::nullopt,
                            manyReviews(1));
        QTRY_VERIFY(!w.bridge.hasReview());
        QTRY_VERIFY(w.bridge.folders()->rowCount() > 0);
        w.window->requestActivate();
        QVERIFY(QTest::qWaitForWindowActive(w.window));
        QTest::keyClick(w.window, Qt::Key_A, Qt::ShiftModifier);
        QTRY_VERIFY(dialog->property("opened").toBool());
        QQuickItem *targetReview = popupDialogItem(w, "applyDialog", "applyTargetReview");
        QVERIFY(targetReview);
        QVERIFY(!targetCurrent->isVisible());
        QVERIFY(targetReview->isVisible() && targetReview->property("checked").toBool());
        w.click(cancelBtn);
        QTRY_VERIFY(!dialog->property("visible").toBool());
    }

    // End-to-end standalone Apply: opening on ShowB (newest), targeting ShowA in ApplyDialog with
    // Export tracks only + Fix karaoke switches the window to ShowA, writes exported track files,
    // shows View Commands… -> ApplyCommandsDialog with mkvmerge commands, check hint, and Copy All;
    // also verifies empty-store launch defaults to Folder on disk and leaves empty welcome intact
    // on an unscanned folder.
    void standaloneApplyTracksOnlySwitchesSeriesAndShowsCommands() {
        // 1. Seed ShowA with both typo ("befor") and karaoke ("trough") accepted, then ShowB.
        {
            IsolatedStore store;
            QVERIFY(store.init());
            const QString showA = store.root.filePath("ShowA");
            const QString showB = store.root.filePath("ShowB");
            const QString exportDir = store.root.filePath("exported");
            QVERIFY(QDir().mkpath(showA) && QDir().mkpath(showB));
            const QString fixture =
                QStringLiteral(QT_TESTCASE_SOURCEDIR "/../../core/tests/fixtures/typos.mkv");
            QVERIFY(QFile::copy(fixture, showA + "/ShowA - E01.mkv"));
            QVERIFY(QFile::copy(fixture, showB + "/ShowB - E01.mkv"));
            {
                QFile cfg(store.configPath());
                QVERIFY(cfg.open(QIODevice::WriteOnly | QIODevice::Truncate));
                const QByteArray toml =
                    QByteArrayLiteral("default = \"fake\"\n\n[llm.fake]\ncommand = \"'") +
                    store.llmScript().toUtf8() + QByteArrayLiteral("'\"\n");
                QCOMPARE(cfg.write(toml), toml.size());
            }
            QVERIFY(store.scan(showA, QStringLiteral("fake")));

            const auto env = store.isolateEnv();
            {
                std::ostringstream out;
                std::ostringstream err;
                PlayerPort player{std::chrono::milliseconds(100)};
                SessionBridge seeder({showA.toStdString()}, player, out, err,
                                     std::chrono::seconds(1));
                seeder.start();
                QTRY_VERIFY_WITH_TIMEOUT(seeder.hasReview() && seeder.findings()->rowCount() == 2,
                                         10000);
                seeder.select(0);
                QTRY_COMPARE(seeder.selected(), 0);
                seeder.accept();
                QTRY_COMPARE(seeder.applyFixesCount(), 1);
                seeder.select(1);
                QTRY_COMPARE(seeder.selected(), 1);
                seeder.accept();
                QTRY_COMPARE(seeder.applyFixesCount(), 2);
                QSignalSpy seedDone(&seeder, &SessionBridge::finished);
                seeder.quit();
                QTRY_COMPARE(seedDone.count(), 1);
                QCOMPARE(seedDone[0][0].toInt(), 0);
            }
            QVERIFY(store.scan(showB, QStringLiteral("fake")));

            Shown w({});
            QVERIFY(w.start());
            QTRY_VERIFY(w.bridge.hasReview() && w.rows() == 2);
            QCOMPARE(w.bridge.title(), QStringLiteral("ShowB"));
            QCOMPARE(w.bridge.folders()->rowCount(), 2);

            QQuickItem *viewCmdBtn = w.item("viewCommandsButton");
            QVERIFY(viewCmdBtn);
            QVERIFY(!viewCmdBtn->isVisible());

            QObject *applyDialog = w.find("applyDialog");
            QObject *cmdsDialog = w.find("applyCommandsDialog");
            QVERIFY(applyDialog && cmdsDialog);
            QCOMPARE(cmdsDialog->property("popupType").toInt(), 1); // Popup.Window
            ApplyDoneWatcher applyDone(w);

            QTest::keyClick(w.window, Qt::Key_A, Qt::ShiftModifier);
            QTRY_VERIFY(applyDialog->property("opened").toBool());

            QQuickItem *targetReview = popupDialogItem(w, "applyDialog", "applyTargetReview");
            QQuickItem *reviewCombo = popupDialogItem(w, "applyDialog", "applyTargetReviewCombo");
            QQuickItem *modeTracksOnly = popupDialogItem(w, "applyDialog", "applyModeTracksOnly");
            QQuickItem *tracksDirField = popupDialogItem(w, "applyDialog", "applyTracksDirField");
            QQuickItem *karaokeCheck = popupDialogItem(w, "applyDialog", "applyKaraokeCheck");
            QQuickItem *startBtn = popupDialogItem(w, "applyDialog", "applyStart");
            QVERIFY(targetReview && reviewCombo && modeTracksOnly && tracksDirField &&
                    karaokeCheck && startBtn);

            int showAIndex = -1;
            for (int i = 0; i < w.bridge.folders()->rowCount(); ++i) {
                const QModelIndex idx = w.bridge.folders()->index(i);
                if (w.bridge.folders()->data(idx, FoldersModel::NameRole).toString() == "ShowA") {
                    showAIndex = i;
                    break;
                }
            }
            QVERIFY(showAIndex >= 0);

            w.click(targetReview);
            reviewCombo->setProperty("currentIndex", showAIndex);
            w.click(modeTracksOnly);
            QVERIFY(!startBtn->isEnabled());
            tracksDirField->setProperty("text", exportDir);
            QVERIFY(startBtn->isEnabled());
            w.click(karaokeCheck);
            QVERIFY(karaokeCheck->property("checked").toBool());

            w.click(startBtn);
            QTRY_VERIFY(!applyDialog->property("visible").toBool());
            QTRY_VERIFY_WITH_TIMEOUT(applyDone.count == 1 && !w.bridge.jobRunning(), 15000);
            QVERIFY2(applyDone.failedError.isEmpty(), qPrintable(applyDone.failedError));

            QCOMPARE(w.bridge.title(), QStringLiteral("ShowA"));
            QVERIFY(w.bridge.hasReview());
            QCOMPARE(w.rows(), 2);
            QCOMPARE(w.settings.lastTracksDir(), exportDir);
            QVERIFY(!QDir(exportDir).entryList(QDir::Files).isEmpty());
            QTRY_VERIFY(viewCmdBtn->isVisible() && viewCmdBtn->isEnabled());
            QVERIFY(!w.bridge.applyCommands().isEmpty());
            QVERIFY(w.bridge.applyCheckHint().contains("--check"));

            // Open ApplyCommandsDialog, inspect commands + hint, test Copy All & reopen reset.
            w.click(viewCmdBtn);
            QTRY_VERIFY(cmdsDialog->property("opened").toBool());
            QVERIFY(!w.window->property("keysToReview").toBool());

            QQuickItem *cmdsText = popupDialogItem(w, "applyCommandsDialog", "applyCommandsText");
            QQuickItem *cmdsHint = popupDialogItem(w, "applyCommandsDialog", "applyCommandsHint");
            QQuickItem *cmdsCopied =
                popupDialogItem(w, "applyCommandsDialog", "applyCommandsCopied");
            QQuickItem *cmdsCopyAll =
                popupDialogItem(w, "applyCommandsDialog", "applyCommandsCopyAll");
            QQuickItem *cmdsClose = popupDialogItem(w, "applyCommandsDialog", "applyCommandsClose");
            QVERIFY(cmdsText && cmdsHint && cmdsCopied && cmdsCopyAll && cmdsClose);
            QVERIFY(cmdsText->property("text").toString().contains("mkvmerge "));
            QVERIFY(cmdsHint->property("text").toString().contains(w.bridge.applyCheckHint()));
            QVERIFY(cmdsHint->property("text").toString().contains("Check remuxes"));
            QVERIFY(!cmdsCopied->isVisible());

            QClipboard *clipboard = QGuiApplication::clipboard();
            clipboard->clear();
            w.click(cmdsCopyAll);
            QTRY_VERIFY(cmdsCopied->isVisible());
            QCOMPARE(clipboard->text(), w.bridge.applyCommands().join("\n"));

            w.click(cmdsClose);
            QTRY_VERIFY(!cmdsDialog->property("visible").toBool());
            QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));
            QTRY_VERIFY(w.item("findings")->hasActiveFocus());

            // Reopening resets transient "Copied" label.
            w.click(viewCmdBtn);
            QTRY_VERIFY(cmdsDialog->property("opened").toBool());
            QVERIFY(!cmdsCopied->isVisible());
            QTest::keyClick(cmdsClose->window(), Qt::Key_Escape);
            QTRY_VERIFY(!cmdsDialog->property("visible").toBool());

            QSignalSpy finished(&w.bridge, &SessionBridge::finished);
            w.bridge.quit();
            QTRY_COMPARE(finished.count(), 1);
            QCOMPARE(finished[0][0].toInt(), 0);
        }

        // 2. Empty store defaults ApplyDialog to Folder on disk and keeps welcome intact on error.
        {
            IsolatedStore emptyStore;
            QVERIFY(emptyStore.init());
            const QString unscannedDir = emptyStore.root.filePath("Unscanned");
            QVERIFY(QDir().mkpath(unscannedDir));
            const QString fixture =
                QStringLiteral(QT_TESTCASE_SOURCEDIR "/../../core/tests/fixtures/typos.mkv");
            QVERIFY(QFile::copy(fixture, unscannedDir + "/Unscanned - E01.mkv"));
            const auto env = emptyStore.isolateEnv();

            Shown w({});
            QVERIFY(w.start());
            QTRY_VERIFY(w.bridge.canOpenApply());
            QVERIFY(!w.bridge.hasReview());
            QVERIFY(w.item("emptyWelcome")->isVisible());

            QObject *applyDialog = w.find("applyDialog");
            QVERIFY(applyDialog);
            QTest::keyClick(w.window, Qt::Key_A, Qt::ShiftModifier);
            QTRY_VERIFY(applyDialog->property("opened").toBool());

            QQuickItem *targetCurrent = popupDialogItem(w, "applyDialog", "applyTargetCurrent");
            QQuickItem *targetReview = popupDialogItem(w, "applyDialog", "applyTargetReview");
            QQuickItem *targetFolder = popupDialogItem(w, "applyDialog", "applyTargetFolder");
            QQuickItem *targetPath = popupDialogItem(w, "applyDialog", "applyTargetFolderPath");
            QQuickItem *startBtn = popupDialogItem(w, "applyDialog", "applyStart");
            QVERIFY(targetCurrent && targetReview && targetFolder && targetPath && startBtn);

            QVERIFY(!targetCurrent->isVisible());
            QVERIFY(!targetReview->isVisible());
            QVERIFY(targetFolder->isVisible() && targetFolder->property("checked").toBool());
            QCOMPARE(targetPath->property("text").toString(), QString());
            QVERIFY(!startBtn->isEnabled());

            targetPath->setProperty("text", unscannedDir);
            QVERIFY(startBtn->isEnabled());
            w.click(startBtn);
            QTRY_VERIFY(!applyDialog->property("visible").toBool());
            QTRY_VERIFY_WITH_TIMEOUT(!w.bridge.jobRunning() &&
                                         w.bridge.statusLine().startsWith("Could not apply: "),
                                     10000);
            QVERIFY(!w.bridge.hasReview());
            QVERIFY(w.item("emptyWelcome")->isVisible());

            QSignalSpy finished(&w.bridge, &SessionBridge::finished);
            w.bridge.quit();
            QTRY_COMPARE(finished.count(), 1);
            QCOMPARE(finished[0][0].toInt(), 0);
        }
    }

    // Shift+D Preview Fixes sends Action::kRunApply in DryRun mode with the remembered applyKaraoke
    // setting.
    void previewFixesShortcutRespectsRememberedKaraoke() {
        IsolatedStore store;
        QVERIFY(store.init());
        QVERIFY(store.copyFixture("typos.mkv"));
        QVERIFY(store.scan());

        const auto env = store.isolateEnv();
        Shown w({store.mediaDir()});
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);

        // Accept row 1 ("trough", Song per-letter karaoke).
        w.click(w.delegate(1));
        QTRY_COMPARE(w.bridge.selected(), 1);
        QTest::keyClick(w.window, Qt::Key_A);
        QTRY_COMPARE(w.decision(1), "Accepted");

        ApplyDoneWatcher applyDone(w);
        w.settings.setApplyKaraoke(true);
        const qsizetype from = w.bridge.sent.size();
        QTest::keyClick(w.window, Qt::Key_D, Qt::ShiftModifier);
        QCOMPARE(w.since(from), QStringList{"RunApply target=current mode=dryRun karaoke"});
        QTRY_COMPARE(applyDone.count, 1);
        QVERIFY(
            w.item("counts")->property("text").toString().startsWith("Preview: 1 would apply · "));

        QSignalSpy finished(&w.bridge, &SessionBridge::finished);
        w.bridge.quit();
        QTRY_COMPARE(finished.count(), 1);
        QCOMPARE(finished[0][0].toInt(), 0);
    }

    // Retime detail panel renders summary and flagged cues, dispatches PlayRetimeCue and
    // ToggleRetimeSkip while keeping Skip bound to core's authoritative skipped state, disables
    // conflicting cues, disables skip checkboxes during a mutating apply (but not DryRun), and
    // disables all skip checkboxes once applied (locked).
    void retimeDetailsPanelPlaysAndSkipsFlaggedCuesAndDisablesConflictsOrApplied() {
        Shown w({media()});
        StandIn standIn(w);
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        w.window->resize(1400, 1000);
        QTRY_VERIFY(w.window->height() >= 950);

        standIn.holdQuiet();
        const auto releaseHolding = qScopeGuard([&] { w.bridge.holding = false; });
        QQuickItem *panel = w.item("details");
        QVERIFY(panel);
        DetailView *detail = w.bridge.detail();
        QVERIFY(detail);

        subcheck_ffi::Detail finding{
            .file = "/m/S1/E03.mkv",
            .label = "E03",
            .group = std::nullopt,
            .at_ms = std::nullopt,
            .track = subcheck_ffi::Track{2, 1, "English Full", "en"},
            .more = 0,
            .note = std::nullopt,
            .checking = std::nullopt,
            .truncated = std::nullopt,
            .state = subcheck_ffi::State::kPending,
            .edited = false,
            .mark = std::nullopt,
            .original = "English Full (10 cues)",
            .wording = "Retime 10 cues (median +120 ms)",
            .original_changed = subcheck_ffi::Span{0, 0},
            .wording_changed = subcheck_ffi::Span{0, 0},
            .reason = "ASR retime",
            .kind = subcheck_ffi::Kind(subcheck_ffi::Kind::kLine{{}, {}}),
        };
        subcheck_ffi::RetimeDetail rd{
            .track_name = "English Full",
            .paired_tracks = {"English Plain"},
            .audio_track = 1,
            .audio_name = "English Dub",
            .audio_language = "eng",
            .total_cues = 10,
            .word_match_pct = 91,
            .has_vad = true,
            .median_move_ms = 120,
            .p90_move_ms = 540,
            .max_move_ms = 1400,
            .vad_confirmed = 6,
            .word_only = 2,
            .gap_filled = 1,
            .shifted = 1,
            .sound = 0,
            .skipped_count = 0,
            .untouched_blocks = 0,
            .locked = false,
            .flagged =
                {
                    subcheck_ffi::FlaggedCue{
                        .cue_index = 2,
                        .old_start_ms = 3'000,
                        .new_start_ms = 4'200,
                        .move_ms = 1'200,
                        .duration_ms = 1'500,
                        .class_ = subcheck_ffi::PlacementClass::kWordOnly,
                        .reason = "large move (+1200 ms)",
                        .text = "Hold on!",
                        .skipped = false,
                        .skip_conflict = std::nullopt,
                    },
                    subcheck_ffi::FlaggedCue{
                        .cue_index = 5,
                        .old_start_ms = 9'000,
                        .new_start_ms = 8'100,
                        .move_ms = -900,
                        .duration_ms = 350,
                        .class_ = subcheck_ffi::PlacementClass::kGapFilled,
                        .reason = "gap-filled, short (350 ms)",
                        .text = "Run!",
                        .skipped = false,
                        .skip_conflict = "cue #6 start (9000 ms) crosses cue #5 start (9100 ms)",
                    },
                },
            .opens = subcheck_ffi::RetimeMoment{2, 4'200, 1},
        };
        finding.kind = subcheck_ffi::Kind(subcheck_ffi::Kind::kRetime{rd});
        detail->show(finding);

        QQuickItem *retimeSection = Shown::item(panel, "retimeSection");
        QVERIFY(retimeSection);
        QTRY_VERIFY(retimeSection->isVisible());

        QQuickItem *play0 = Shown::item(panel, "retimePlayButton0");
        QQuickItem *play1 = Shown::item(panel, "retimePlayButton1");
        QQuickItem *skip0 = Shown::item(panel, "retimeSkipCheck0");
        QQuickItem *skip1 = Shown::item(panel, "retimeSkipCheck1");
        QVERIFY(play0 && play1 && skip0 && skip1);
        QVERIFY(Shown::runUntil([&] {
            return play0->width() > 0 && play1->width() > 0 &&
                   play1->mapToScene({}).y() > play0->mapToScene({}).y() + 1.0 &&
                   skip0->mapToScene({}).x() > play0->mapToScene({}).x() + 1.0;
        }));
        QVERIFY(play0->isEnabled());
        QVERIFY(skip0->isEnabled());
        QVERIFY(!skip0->property("checked").toBool());
        QVERIFY(!skip1->isEnabled());
        QObject *skipTip1 = skip1->parentItem()->findChild<QObject *>("retimeSkipToolTip1");
        QVERIFY(skipTip1);
        QCOMPARE(skipTip1->property("text").toString(),
                 QStringLiteral("cue #6 start (9000 ms) crosses cue #5 start (9100 ms)"));

        const qsizetype before = w.bridge.sent.size();
        w.click(play0);
        w.click(skip0);
        QCOMPARE(w.bridge.sent.mid(before), (QStringList{"PlayRetimeCue 2", "ToggleRetimeSkip 2"}));
        // Skip stays authoritatively bound to core's modelData.skipped while action is held.
        QVERIFY(!skip0->property("checked").toBool());

        // Core answers with skipped == true on cue 2.
        rd.skipped_count = 1;
        rd.flagged[0].skipped = true;
        finding.kind = subcheck_ffi::Kind(subcheck_ffi::Kind::kRetime{rd});
        detail->show(finding);
        QTRY_VERIFY(Shown::item(panel, "retimeSkipCheck0")->property("checked").toBool());

        // Preparing a mutating Apply disables skip checkboxes and explains why in the tooltip.
        subcheck_ffi::Summary busy = standIn.last->summary;
        busy.busy = true;
        busy.job = subcheck_ffi::Job(
            subcheck_ffi::Job::kPreparingApply{subcheck_ffi::ApplyKind::kApply, false});
        standIn.emitChanged(busy);
        QTRY_VERIFY(w.bridge.jobPreparing());
        QTRY_VERIFY(!Shown::item(panel, "retimeSkipCheck0")->isEnabled());
        QObject *skipTip0 = Shown::item(panel, "retimeSkipCheck0")
                                ->parentItem()
                                ->findChild<QObject *>("retimeSkipToolTip0");
        QVERIFY(skipTip0);
        QCOMPARE(skipTip0->property("text").toString(),
                 QStringLiteral("Fixes are still being applied"));

        // Non-mutating DryRun re-enables skip checkboxes.
        busy.job = subcheck_ffi::Job(
            subcheck_ffi::Job::kApplying{subcheck_ffi::ApplyKind::kDryRun, 0, 1,
                                         subcheck_ffi::ApplyAt(subcheck_ffi::ApplyAt::kOn{
                                             "E03", subcheck_ffi::ApplyStage::kPlan}),
                                         subcheck_ffi::ApplySummary{}, false});
        standIn.emitChanged(busy);
        QTRY_VERIFY(!w.bridge.jobPreparing());
        QTRY_VERIFY(Shown::item(panel, "retimeSkipCheck0")->isEnabled());
        QCOMPARE(skipTip0->property("text").toString(), QString());

        // Active mutating Apply disables skip checkboxes again from an enabled state.
        busy.job = subcheck_ffi::Job(
            subcheck_ffi::Job::kApplying{subcheck_ffi::ApplyKind::kApply, 0, 1,
                                         subcheck_ffi::ApplyAt(subcheck_ffi::ApplyAt::kOn{
                                             "E03", subcheck_ffi::ApplyStage::kRemux}),
                                         subcheck_ffi::ApplySummary{}, false});
        standIn.emitChanged(busy);
        QTRY_VERIFY(!Shown::item(panel, "retimeSkipCheck0")->isEnabled());
        QCOMPARE(skipTip0->property("text").toString(),
                 QStringLiteral("Fixes are still being applied"));

        // Idle again re-enables skip checkboxes, then locked (already applied) disables all.
        busy.busy = false;
        busy.job.reset();
        standIn.emitChanged(busy);
        QTRY_VERIFY(!w.bridge.jobRunning());
        QTRY_VERIFY(Shown::item(panel, "retimeSkipCheck0")->isEnabled());
        rd.locked = true;
        rd.flagged[1].skip_conflict = std::nullopt;
        finding.kind = subcheck_ffi::Kind(subcheck_ffi::Kind::kRetime{rd});
        detail->show(finding);
        QTRY_VERIFY(!Shown::item(panel, "retimeSkipCheck0")->isEnabled());
        QVERIFY(!Shown::item(panel, "retimeSkipCheck1")->isEnabled());
    }

    // CheckFolderDialog hides ASR checkboxes when [asr] is absent, initializes them from
    // loadScanConfig when configured, disables LLM controls under ASR-only (allowing start even
    // with an Ollama default), and forwards asrEnabled and asrOnly to startScan.
    void checkFolderDialogShowsAsrControlsOnlyWhenConfiguredAndSupportsAsrOnly() {
        IsolatedStore store;
        QVERIFY(store.init());
        const QString showDir = store.root.filePath("AsrDialogShow");
        QVERIFY(QDir().mkpath(showDir));
        {
            QFile cfg(store.configPath());
            QVERIFY(cfg.open(QIODevice::WriteOnly | QIODevice::Truncate));
            cfg.write("default = \"claude\"\n");
        }
        const auto env = store.isolateEnv();

        Shown w({});
        QVERIFY(w.start());
        QTRY_VERIFY(w.bridge.canStartScan());
        w.bridge.holding = true;

        QObject *dialog = w.find("checkFolderDialog");
        QVERIFY(dialog);

        // 1. Without [asr], asrCheck and asrOnlyCheck stay hidden.
        QTest::keyClick(w.window, Qt::Key_N, Qt::ControlModifier);
        QTRY_VERIFY(dialog->property("opened").toBool());
        QQuickItem *asrCheck = popupDialogItem(w, "checkFolderDialog", "asrCheck");
        QQuickItem *asrOnlyCheck = popupDialogItem(w, "checkFolderDialog", "asrOnlyCheck");
        QQuickItem *llmCombo = popupDialogItem(w, "checkFolderDialog", "llmCombo");
        QQuickItem *ollamaField = popupDialogItem(w, "checkFolderDialog", "ollamaModelField");
        QQuickItem *startBtn = popupDialogItem(w, "checkFolderDialog", "checkFolderStart");
        QQuickItem *cancelBtn = popupDialogItem(w, "checkFolderDialog", "checkFolderCancel");
        QVERIFY(asrCheck && asrOnlyCheck && llmCombo && ollamaField && startBtn && cancelBtn);
        QVERIFY(!asrCheck->isVisible());
        QVERIFY(!asrOnlyCheck->isVisible());
        w.click(cancelBtn);
        QTRY_VERIFY(!dialog->property("visible").toBool());
        w.window->requestActivate();
        QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));

        // 2. With [asr] configured and enabled (and an Ollama default):
        {
            QFile cfg(store.configPath());
            QVERIFY(cfg.open(QIODevice::WriteOnly | QIODevice::Truncate));
            cfg.write("default = \"ollama:qwen2.5:14b\"\n\n[asr]\ncommand = \"echo\"\n");
        }
        QTest::keyClick(w.window, Qt::Key_N, Qt::ControlModifier);
        QTRY_VERIFY(dialog->property("opened").toBool());
        QVERIFY(asrCheck->isVisible());
        QVERIFY(asrOnlyCheck->isVisible());
        QVERIFY(asrCheck->property("checked").toBool());
        QVERIFY(!asrOnlyCheck->property("checked").toBool());
        QVERIFY(llmCombo->isEnabled());
        QVERIFY(ollamaField->isVisible());
        QVERIFY(ollamaField->isEnabled());
        QCOMPARE(ollamaField->property("text").toString(), QStringLiteral("qwen2.5:14b"));

        const QStringList paths{showDir};
        QVERIFY(QMetaObject::invokeMethod(dialog, "addPaths", Q_ARG(QStringList, paths)));
        // Clearing the Ollama model blocks Start until ASR-only is checked.
        ollamaField->setProperty("text", QString());
        QVERIFY(!startBtn->isEnabled());

        // Unchecking ASR and then toggling ASR-only shows ASR checked while disabled and restores
        // the unchecked preference when ASR-only is unchecked again.
        w.click(asrCheck);
        QTRY_VERIFY(!asrCheck->property("checked").toBool());

        w.click(asrOnlyCheck);
        QTRY_VERIFY(asrOnlyCheck->property("checked").toBool());
        QVERIFY(!llmCombo->isEnabled());
        QVERIFY(!ollamaField->isEnabled());
        QVERIFY(!asrCheck->isEnabled());
        QVERIFY(asrCheck->property("checked").toBool());
        QVERIFY(startBtn->isEnabled());

        w.click(asrOnlyCheck);
        QTRY_VERIFY(!asrOnlyCheck->property("checked").toBool());
        QVERIFY(asrCheck->isEnabled());
        QVERIFY(!asrCheck->property("checked").toBool());

        w.click(asrOnlyCheck);
        QTRY_VERIFY(asrOnlyCheck->property("checked").toBool());
        QVERIFY(!asrCheck->isEnabled());
        QVERIFY(asrCheck->property("checked").toBool());

        const qsizetype before = w.bridge.sent.size();
        w.click(startBtn);
        QTRY_VERIFY(!dialog->property("visible").toBool());
        QCOMPARE(w.bridge.sent.mid(before),
                 QStringList{QStringLiteral("StartScan paths=[%1] llm=<default> langs=[eng] asr "
                                            "asr_only")
                                 .arg(showDir)});
    }

    // Tools menu sits between Video and Help, stays enabled on empty launch and during active jobs,
    // disables Extract Subtitle Track while editing, and disables both on fatal.
    void toolsMenuEnabledOnEmptyLaunch() {
        {
            IsolatedStore store;
            QVERIFY(store.init());
            const auto env = store.isolateEnv();

            Shown w({});
            QVERIFY(w.start());
            QTRY_VERIFY(w.bridge.canStartScan());
            QVERIFY(!w.bridge.hasReview());

            QObject *toolsMenu = w.menu("&Tools");
            QObject *checkTiming = w.find("checkTimingAction");
            QObject *extractSub = w.find("extractSubtitleAction");
            QVERIFY(toolsMenu && checkTiming && extractSub);

            QCOMPARE(w.barEntry(4)->property("text").toString(), QStringLiteral("Vi&deo"));
            QCOMPARE(w.barEntry(5)->property("text").toString(), QStringLiteral("&Tools"));
            QCOMPARE(w.barEntry(6)->property("text").toString(), QStringLiteral("&Help"));

            QVERIFY(checkTiming->property("enabled").toBool());
            QVERIFY(extractSub->property("enabled").toBool());

            QSignalSpy finished(&w.bridge, &SessionBridge::finished);
            w.bridge.quit();
            QTRY_COMPARE(finished.count(), 1);
            QCOMPARE(finished[0][0].toInt(), 0);
        }

        // During an active job both stay enabled; while editing, Extract disables; on fatal both
        // disable.
        {
            Shown w({media()});
            StandIn standIn(w);
            QVERIFY(w.start());
            QTRY_COMPARE(w.rows(), 2);
            standIn.holdQuiet();
            const auto releaseHolding = qScopeGuard([&] { w.bridge.holding = false; });

            QObject *checkTiming = w.find("checkTimingAction");
            QObject *extractSub = w.find("extractSubtitleAction");
            QVERIFY(checkTiming && extractSub);
            QVERIFY(checkTiming->property("enabled").toBool());
            QVERIFY(extractSub->property("enabled").toBool());

            subcheck_ffi::Summary busy = standIn.last->summary;
            busy.busy = true;
            busy.job = subcheck_ffi::Job(
                subcheck_ffi::Job::kScanning{"r1", false, 0, 2, 0, 0, {}, busy.spent, false});
            standIn.emitChanged(busy);
            QTRY_VERIFY(w.bridge.jobRunning());
            QVERIFY(checkTiming->property("enabled").toBool());
            QVERIFY(extractSub->property("enabled").toBool());

            subcheck_ffi::Summary editing = busy;
            editing.edit = subcheck_ffi::Editing{w.bridge.findings()->at(0)->key, "before"};
            standIn.emitChanged(editing);
            QTRY_VERIFY(w.bridge.editing());
            QVERIFY(checkTiming->property("enabled").toBool());
            QVERIFY(!extractSub->property("enabled").toBool());

            emit w.bridge.eventArrived(
                subcheck_ffi::Event(subcheck_ffi::Event::kEnded{std::string("fatal error"), {}}));
            QTRY_VERIFY(!w.bridge.fatal().isEmpty());
            QVERIFY(!checkTiming->property("enabled").toBool());
            QVERIFY(!extractSub->property("enabled").toBool());
        }
    }

    // Check Timing… seeds targets from currentReviewPaths(), runs against timing.mkv and audio.mkv,
    // updates the Master-Detail inspector on J/K stepping, reconciles selection onto an issue row
    // when Issues only hides audio.mkv and clean tracks, and exports commands/text.
    void timingReportWindowSeedsAndInspects() {
        IsolatedStore store;
        QVERIFY(store.init());
        QVERIFY(store.copyFixture("typos.mkv"));
        QVERIFY(store.scan());

        const auto env = store.isolateEnv();
        Shown w({store.mediaDir()});
        QVERIFY(w.start());
        QTRY_VERIFY(w.bridge.hasReview() && w.rows() == 2);
        QCOMPARE(w.bridge.currentReviewPaths(), QStringList{store.mediaPath()});

        QObject *checkTiming = w.find("checkTimingAction");
        QQuickWindow *timingWin = qobject_cast<QQuickWindow *>(w.find("timingWindow"));
        QVERIFY(checkTiming && timingWin);
        QVERIFY(!timingWin->isVisible());

        QVERIFY(QMetaObject::invokeMethod(checkTiming, "trigger"));
        QTRY_VERIFY(timingWin->isVisible());
        QVERIFY(QTest::qWaitForWindowExposed(timingWin));
        timingWin->requestActivate();
        QVERIFY(QTest::qWaitForWindowActive(timingWin));
        QCOMPARE(timingWin->modality(), Qt::NonModal);
        QVERIFY(!w.window->property("localDialogOpen").toBool());
        QVERIFY(w.window->property("keysToReview").toBool());

        QObject *timingBridge = timingWin->findChild<QObject *>("timingBridge");
        QQuickItem *optionsLoader = Shown::item(timingWin->contentItem(), "reportOptionsLoader");
        QVERIFY(timingBridge && optionsLoader);
        QQuickItem *optionsItem = optionsLoader->property("item").value<QQuickItem *>();
        QVERIFY(optionsItem);
        QTRY_VERIFY(optionsItem->implicitWidth() > 0);
        QTRY_VERIFY(optionsLoader->width() >= optionsItem->implicitWidth() - 0.5);
        QCOMPARE(timingBridge->property("targets").toStringList(), QStringList{store.mediaPath()});

        // Replace seeded targets with timing.mkv and audio.mkv (0 text subtitle tracks).
        const QString fixturesDir =
            QDir::cleanPath(QStringLiteral(QT_TESTCASE_SOURCEDIR "/../../core/tests/fixtures"));
        const QString timingMkv = fixturesDir + "/timing.mkv";
        const QString audioMkv = fixturesDir + "/audio.mkv";

        QQuickItem *clearBtn = Shown::item(timingWin->contentItem(), "reportClearTargets");
        QQuickItem *runBtn = Shown::item(timingWin->contentItem(), "reportRunButton");
        QQuickItem *allFilter = Shown::item(timingWin->contentItem(), "reportFilterAll");
        QQuickItem *issuesFilter = Shown::item(timingWin->contentItem(), "reportFilterIssues");
        QQuickItem *copyAllSync = Shown::item(timingWin->contentItem(), "reportCopyCommands");
        QQuickItem *copyTextBtn = Shown::item(timingWin->contentItem(), "reportCopyText");
        QQuickItem *saveReportBtn = Shown::item(timingWin->contentItem(), "reportSaveReport");
        QObject *savePicker = timingWin->findChild<QObject *>("reportSavePicker");
        QQuickItem *copiedLabel = Shown::item(timingWin->contentItem(), "reportCopiedLabel");
        QQuickItem *reportList = Shown::item(timingWin->contentItem(), "reportList");
        QVERIFY(clearBtn && runBtn && allFilter && issuesFilter && copyAllSync && copyTextBtn &&
                saveReportBtn && savePicker && copiedLabel && reportList);

        w.click(timingWin, clearBtn);
        QCOMPARE(timingBridge->property("targets").toStringList(), QStringList{});
        QVERIFY(!runBtn->isEnabled());

        const QStringList nextTargets{timingMkv, audioMkv};
        QVERIFY(
            QMetaObject::invokeMethod(timingBridge, "setTargets", Q_ARG(QStringList, nextTargets)));
        QCOMPARE(timingBridge->property("targets").toStringList(), nextTargets);
        QVERIFY(runBtn->isEnabled());

        w.click(timingWin, runBtn);
        QTRY_VERIFY_WITH_TIMEOUT(!timingBridge->property("running").toBool() &&
                                     timingBridge->property("fileCount").toInt() == 2,
                                 10000);
        // 2 headers + 1 empty-file row (audio.mkv) + 4 tracks (timing.mkv) = 7 rows.
        QCOMPARE(reportList->property("count").toInt(), 7);
        QCOMPARE(timingBridge->property("selectedRow").toInt(), 1);
        QCOMPARE(timingBridge->property("selectedDetail").toMap().value("isEmptyFile").toBool(),
                 true);

        // Step with J/K through audio.mkv -> timing.mkv track 1 (inSync) -> track 2 (shifted).
        reportList->forceActiveFocus();
        QTest::keyClick(timingWin, Qt::Key_J);
        QTRY_COMPARE(timingBridge->property("selectedDetail").toMap().value("trackId").toInt(), 1);
        QCOMPARE(timingBridge->property("selectedDetail").toMap().value("verdictKind").toString(),
                 QStringLiteral("inSync"));
        QQuickItem *inspectorTitle = Shown::item(timingWin->contentItem(), "timingInspectorTitle");
        QQuickItem *inspectorVerdict =
            Shown::item(timingWin->contentItem(), "timingInspectorVerdict");
        QQuickItem *styleTable = Shown::item(timingWin->contentItem(), "timingStyleTable");
        QVERIFY(inspectorTitle && inspectorVerdict && styleTable);
        QVERIFY(inspectorTitle->property("text").toString().contains("Track 1"));
        QCOMPARE(inspectorVerdict->property("text").toString(), QStringLiteral("in sync"));
        QVERIFY(styleTable->isVisible());

        QTest::keyClick(timingWin, Qt::Key_J);
        QTRY_COMPARE(timingBridge->property("selectedDetail").toMap().value("trackId").toInt(), 2);
        QCOMPARE(timingBridge->property("selectedDetail").toMap().value("verdictKind").toString(),
                 QStringLiteral("shifted"));
        QQuickItem *syncBox = Shown::item(timingWin->contentItem(), "timingSyncBox");
        QQuickItem *syncCmd = Shown::item(timingWin->contentItem(), "timingSyncCommand");
        QQuickItem *copySyncBtn = Shown::item(timingWin->contentItem(), "timingCopySync");
        QVERIFY(syncBox && syncCmd && copySyncBtn);
        QTRY_VERIFY(syncBox->isVisible());
        QCOMPARE(syncCmd->property("text").toString(), QStringLiteral("mkvmerge --sync 2:-500"));

        QClipboard *clipboard = QGuiApplication::clipboard();
        clipboard->clear();
        w.click(timingWin, copySyncBtn);
        QCOMPARE(clipboard->text(), QStringLiteral("mkvmerge --sync 2:-500"));

        // Step back with K to clean track 1 (inSync).
        QTest::keyClick(timingWin, Qt::Key_K);
        QTRY_COMPARE(timingBridge->property("selectedDetail").toMap().value("trackId").toInt(), 1);
        QCOMPARE(timingBridge->property("selectedDetail").toMap().value("verdictKind").toString(),
                 QStringLiteral("inSync"));

        // Toggling Issues only while clean track 1 is selected hides audio.mkv and moves selection
        // cleanly onto the first remaining issue row (track 2).
        w.click(timingWin, issuesFilter);
        QTRY_VERIFY(timingBridge->property("issuesOnly").toBool());
        QVERIFY(!allFilter->property("checked").toBool());
        QVERIFY(issuesFilter->property("checked").toBool());
        QCOMPARE(reportList->property("count").toInt(), 3); // header + track 2 + track 4
        QCOMPARE(timingBridge->property("selectedRow").toInt(), 1);
        QCOMPARE(timingBridge->property("selectedDetail").toMap().value("trackId").toInt(), 2);
        QCOMPARE(timingBridge->property("selectedDetail").toMap().value("verdictKind").toString(),
                 QStringLiteral("shifted"));

        // Programmatic issuesOnly updates keep both filter buttons synchronized.
        timingBridge->setProperty("issuesOnly", false);
        QTRY_VERIFY(!timingBridge->property("issuesOnly").toBool());
        QVERIFY(allFilter->property("checked").toBool());
        QVERIFY(!issuesFilter->property("checked").toBool());
        timingBridge->setProperty("issuesOnly", true);
        QTRY_VERIFY(timingBridge->property("issuesOnly").toBool());
        QVERIFY(!allFilter->property("checked").toBool());
        QVERIFY(issuesFilter->property("checked").toBool());

        // Copy All --sync & Copy Text.
        clipboard->clear();
        w.click(timingWin, copyAllSync);
        QTRY_VERIFY(copiedLabel->isVisible());
        QCOMPARE(clipboard->text(),
                 QStringLiteral("# timing.mkv\nmkvmerge --sync 2:-500\nmkvmerge --sync 4:-500"));

        clipboard->clear();
        w.click(timingWin, copyTextBtn);
        QVERIFY(clipboard->text().contains("timing.mkv"));
        QVERIFY(clipboard->text().contains("audio.mkv"));
        QVERIFY(clipboard->text().contains("no text subtitle tracks to check"));

        // Save Report… pre-fills savePicker.selectedFile from defaultReportFilename
        // ("timing-report.txt"), and saveReport writes the verbose report file.
        w.click(timingWin, saveReportBtn);
        QTRY_VERIFY(savePicker->property("visible").toBool());
        const QUrl prefilledSave = savePicker->property("selectedFile").toUrl();
        QVERIFY(prefilledSave.isLocalFile());
        QCOMPARE(prefilledSave.fileName(), QStringLiteral("timing-report.txt"));
        QCOMPARE(QFileInfo(prefilledSave.toLocalFile()).absolutePath(),
                 QFileInfo(w.settings.lastToolFolderUrl().toLocalFile()).absoluteFilePath());
        QVERIFY(QMetaObject::invokeMethod(savePicker, "close"));
        QTRY_VERIFY(!savePicker->property("visible").toBool());

        // optionsLoader.width expands to accommodate optionsContent at 24 pt windowTextSize, and
        // styleTable becomes horizontally scrollable instead of clipping at minimum window width.
        const int savedWidth = timingWin->width();
        timingWin->setWidth(760);
        w.settings.setWindowTextSize(24);
        QTRY_VERIFY(optionsItem->implicitWidth() > 260);
        QTRY_VERIFY(optionsLoader->width() >= optionsItem->implicitWidth() - 0.5);
        QTRY_VERIFY(optionsItem->width() >= optionsItem->implicitWidth() - 0.5);
        QQuickItem *styleTableFlick = Shown::item(timingWin->contentItem(), "timingStyleFlick");
        QQuickItem *styleTableScroll = Shown::item(timingWin->contentItem(), "timingStyleScroll");
        QVERIFY(styleTableFlick && styleTableScroll);
        QTRY_VERIFY(styleTable->property("implicitWidth").toReal() > styleTableFlick->width());
        QCOMPARE(styleTableFlick->property("contentWidth").toReal(),
                 styleTable->property("implicitWidth").toReal());
        QVERIFY(styleTable->width() >= styleTable->property("implicitWidth").toReal() - 0.5);
        QVERIFY(styleTableScroll->isVisible());
        styleTableFlick->setProperty("contentX", 32.0);
        QCOMPARE(styleTableFlick->property("contentX").toReal(), 32.0);
        w.settings.useSystemTextSizes();
        timingWin->setWidth(savedWidth);
        QTRY_COMPARE(timingWin->width(), savedWidth);

        QTemporaryDir outDir;
        QVERIFY(outDir.isValid());
        const QString savedPath = outDir.filePath("timing.txt");
        bool ok = false;
        QVERIFY(QMetaObject::invokeMethod(timingBridge, "saveReport", Q_RETURN_ARG(bool, ok),
                                          Q_ARG(QUrl, QUrl::fromLocalFile(savedPath))));
        QVERIFY(ok);
        QVERIFY(QFileInfo::exists(savedPath));

        // Truncated MKVs wrap warning text inside Frame padding, and long unsupported verdicts
        // elide cleanly inside VerdictPill while keeping the full message in the inspector.
        const QString truncTiming =
            outDir.filePath("truncated-episode-with-a-long-filename-for-frame-wrap-check.mkv");
        QVERIFY(QFile::copy(timingMkv, truncTiming));
        {
            QFile tf(truncTiming);
            QVERIFY(tf.open(QIODevice::ReadWrite));
            QVERIFY(tf.resize(tf.size() - 1));
        }
        const QString multiMkv = outDir.filePath("multi.mkv");
        QVERIFY(QFile::copy(fixturesDir + "/multi.mkv", multiMkv));
        const QStringList diagTargets{truncTiming, multiMkv};
        timingBridge->setProperty("issuesOnly", false);
        QVERIFY(
            QMetaObject::invokeMethod(timingBridge, "setTargets", Q_ARG(QStringList, diagTargets)));
        w.click(timingWin, runBtn);
        QTRY_VERIFY_WITH_TIMEOUT(!timingBridge->property("running").toBool() &&
                                     timingBridge->property("fileCount").toInt() == 2,
                                 10000);

        bool sawTruncated = false;
        bool sawUnsupported = false;
        for (int step = 0; step < 12 && (!sawTruncated || !sawUnsupported); ++step) {
            const QVariantMap detail = timingBridge->property("selectedDetail").toMap();
            if (!sawTruncated && !detail.value("truncatedWarning").toString().isEmpty()) {
                sawTruncated = true;
                QQuickItem *inspScroll =
                    Shown::item(timingWin->contentItem(), "reportInspectorScroll");
                QQuickItem *truncFrame =
                    Shown::item(timingWin->contentItem(), "timingTruncatedFrame");
                QQuickItem *truncLabel =
                    Shown::item(timingWin->contentItem(), "timingTruncatedLabel");
                QVERIFY(inspScroll && truncFrame && truncLabel);
                QTRY_VERIFY(truncFrame->isVisible());
                auto verifyTruncatedFits = [&] {
                    const qreal availW = truncFrame->property("availableWidth").toReal();
                    const qreal availH = truncFrame->property("availableHeight").toReal();
                    return truncFrame->width() > 0.0 &&
                           truncFrame->width() <= inspScroll->width() + 0.5 &&
                           truncLabel->width() <= availW + 0.5 &&
                           truncLabel->height() <= availH + 0.5 &&
                           truncLabel->property("contentWidth").toReal() <= availW + 0.5 &&
                           truncLabel->property("contentHeight").toReal() <= availH + 0.5 &&
                           truncLabel->property("lineCount").toInt() > 1;
                };
                QTRY_VERIFY(verifyTruncatedFits());

                // Narrow to minimumWidth so wrapped truncation text reflows cleanly inside Frame.
                const QSize wideSize = timingWin->size();
                QVERIFY(wideSize.width() > 760);
                timingWin->resize(760, wideSize.height());
                QTRY_COMPARE(timingWin->width(), 760);
                QTRY_VERIFY(verifyTruncatedFits());
                timingWin->resize(wideSize);
                QTRY_COMPARE(timingWin->width(), wideSize.width());
                QTRY_VERIFY(verifyTruncatedFits());
            }
            if (!sawUnsupported &&
                detail.value("verdictKind").toString() == QStringLiteral("unsupported")) {
                sawUnsupported = true;
                const int multiTrack3Row = timingBridge->property("selectedRow").toInt();
                const QByteArray multiRowName =
                    QStringLiteral("timingRow%1").arg(multiTrack3Row).toUtf8();
                QQuickItem *multiRow = nullptr;
                QTRY_VERIFY((multiRow = Shown::item(timingWin->contentItem(),
                                                    multiRowName.constData())) != nullptr);
                QQuickItem *rowLabel = Shown::item(multiRow, "timingRowLabel");
                QQuickItem *rowPill = Shown::item(multiRow, "timingVerdictPill");
                QQuickItem *rowPillText = Shown::item(multiRow, "timingVerdictText");
                QVERIFY(rowLabel && rowPill && rowPillText);
                QTRY_VERIFY(rowPillText->property("truncated").toBool());
                QVERIFY(rowPillText->x() >= 4.5);
                QVERIFY(rowPillText->x() + rowPillText->width() <= rowPill->width() - 4.5);
                QVERIFY(rowLabel->mapToItem(multiRow, QPointF(rowLabel->width(), 0)).x() <=
                        rowPill->mapToItem(multiRow, QPointF(0, 0)).x() + 0.5);

                QQuickItem *inspPill = Shown::item(timingWin->contentItem(), "timingInspectorPill");
                QQuickItem *inspDetail =
                    Shown::item(timingWin->contentItem(), "timingInspectorDetail");
                QVERIFY(inspPill && inspDetail);
                QCOMPARE(inspectorVerdict->property("text").toString(),
                         QStringLiteral("unsupported"));
                QVERIFY(inspectorVerdict->x() >= 4.5);
                QVERIFY(inspectorVerdict->x() + inspectorVerdict->width() <=
                        inspPill->width() - 4.5);
                QVERIFY(inspectorTitle->width() > inspPill->width());
                QVERIFY(
                    inspectorTitle
                        ->mapToItem(timingWin->contentItem(), QPointF(inspectorTitle->width(), 0))
                        .x() <=
                    inspPill->mapToItem(timingWin->contentItem(), QPointF(0, 0)).x() + 0.5);
                QVERIFY(inspDetail->isVisible());
                QCOMPARE(inspDetail->property("text").toString(),
                         QStringLiteral("unsupported: only 2 video keyframes in the Cues"));
            }
            if (!sawTruncated || !sawUnsupported) {
                QVERIFY(QMetaObject::invokeMethod(timingBridge, "stepSelection", Q_ARG(int, 1)));
            }
        }
        QVERIFY(sawTruncated);
        QVERIFY(sawUnsupported);

        // Closing timingWindow directly leaves main window open.
        QSignalSpy finished(&w.bridge, &SessionBridge::finished);
        timingWin->close();
        QTRY_VERIFY(!timingWin->isVisible());
        QCOMPARE(finished.count(), 0);
        QVERIFY(w.window->isVisible());

        w.bridge.quit();
        QTRY_COMPARE(finished.count(), 1);
        QCOMPARE(finished[0][0].toInt(), 0);
    }

    // Extract Subtitle Track… pre-fills from currentEpisodePath(), switches to multi.mkv, updates
    // default output path on track change, extracts to temp path, and blocks overwrite until
    // checkbox is enabled.
    void extractDialogInspectsAndExtracts() {
        IsolatedStore store;
        QVERIFY(store.init());
        QVERIFY(store.copyFixture("typos.mkv"));
        QVERIFY(store.scan());

        const auto env = store.isolateEnv();
        Shown w({store.mediaDir()});
        QVERIFY(w.start());
        QTRY_VERIFY(w.bridge.hasReview() && w.rows() == 2);
        const QString expectedEp = w.bridge.currentEpisodePath();
        QVERIFY(!expectedEp.isEmpty());

        QObject *extractAction = w.find("extractSubtitleAction");
        QObject *dialog = w.find("extractDialog");
        QVERIFY(extractAction && dialog);
        QCOMPARE(dialog->property("popupType").toInt(), 1); // Popup.Window

        QVERIFY(QMetaObject::invokeMethod(extractAction, "trigger"));
        QTRY_VERIFY(dialog->property("opened").toBool());
        QVERIFY(w.window->property("localDialogOpen").toBool());
        QVERIFY(!w.window->property("keysToReview").toBool());

        QObject *extractBridge = dialog->findChild<QObject *>("extractBridge");
        QQuickItem *sourceField = popupDialogItem(w, "extractDialog", "extractSourceField");
        QQuickItem *trackList = popupDialogItem(w, "extractDialog", "extractTrackList");
        QQuickItem *outputField = popupDialogItem(w, "extractDialog", "extractOutputField");
        QQuickItem *overwriteCheck = popupDialogItem(w, "extractDialog", "extractOverwriteCheck");
        QQuickItem *statusLabel = popupDialogItem(w, "extractDialog", "extractStatus");
        QQuickItem *closeBtn = popupDialogItem(w, "extractDialog", "extractClose");
        QQuickItem *extractBtn = popupDialogItem(w, "extractDialog", "extractStart");
        QVERIFY(extractBridge && sourceField && trackList && outputField && overwriteCheck &&
                statusLabel && closeBtn && extractBtn);

        QCOMPARE(sourceField->property("text").toString(), expectedEp);
        QTRY_VERIFY(!extractBridge->property("inspecting").toBool());

        // Switch source to multi.mkv and verify 3 tracks + default output beside multi.mkv.
        const QString fixturesDir =
            QDir::cleanPath(QStringLiteral(QT_TESTCASE_SOURCEDIR "/../../core/tests/fixtures"));
        const QString multiMkv = fixturesDir + "/multi.mkv";
        QVERIFY(
            QMetaObject::invokeMethod(extractBridge, "setSourceFile", Q_ARG(QString, multiMkv)));
        QTRY_VERIFY(!extractBridge->property("inspecting").toBool());
        QCOMPARE(sourceField->property("text").toString(), multiMkv);
        QCOMPARE(trackList->property("count").toInt(), 3);
        QCOMPARE(extractBridge->property("selectedTrackIndex").toInt(), 0);
        QCOMPARE(outputField->property("text").toString(), fixturesDir + "/multi.track1.ass");

        QQuickItem *track1 = popupDialogItem(w, "extractDialog", "extractTrackItem1");
        QVERIFY(track1);
        w.click(track1);
        QCOMPARE(extractBridge->property("selectedTrackIndex").toInt(), 1);
        QCOMPARE(outputField->property("text").toString(), fixturesDir + "/multi.track2.ass");

        // Typing spaces into outputField preserves user input while keeping bridge path trimmed
        // (regression check: two-way sync must not strip trailing spaces mid-typing).
        QTemporaryDir outDir;
        QVERIFY(outDir.isValid());
        outputField->setProperty("text", outDir.path() + "/");
        outputField->forceActiveFocus();
        QTRY_VERIFY(outputField->hasActiveFocus());
        QTest::keyClick(outputField->window(), Qt::Key_End);
        for (const char ch : std::string_view("Episode ")) {
            QTest::keyClick(outputField->window(), ch);
        }
        QTRY_COMPARE(outputField->property("text").toString(), outDir.path() + "/Episode ");
        QCOMPARE(outputField->property("cursorPosition").toInt(),
                 (outDir.path() + "/Episode ").size());
        QCOMPARE(extractBridge->property("outputPath").toString(), outDir.path() + "/Episode");
        for (const char ch : std::string_view("01.ass")) {
            QTest::keyClick(outputField->window(), ch);
        }
        const QString outPath = outDir.filePath("Episode 01.ass");
        QCOMPARE(outputField->property("text").toString(), outPath);
        QCOMPARE(extractBridge->property("outputPath").toString(), outPath);
        QVERIFY(extractBridge->property("outputCustomized").toBool());
        QVERIFY(!overwriteCheck->isVisible());
        QVERIFY(extractBtn->isEnabled());

        w.click(extractBtn);
        QTRY_VERIFY_WITH_TIMEOUT(
            !extractBridge->property("extracting").toBool() && QFileInfo::exists(outPath), 10000);
        QVERIFY(statusLabel->property("text").toString().contains("Extracted"));
        QVERIFY(!extractBridge->property("statusIsError").toBool());

        // Overwrite guard: output exists -> checkbox becomes visible and Extract blocks until
        // checked.
        QTRY_VERIFY(overwriteCheck->isVisible());
        QVERIFY(!overwriteCheck->property("checked").toBool());
        QVERIFY(!extractBtn->isEnabled());

        // Direct extract() call without overwrite also blocks with error status.
        QVERIFY(QMetaObject::invokeMethod(extractBridge, "extract"));
        QVERIFY(extractBridge->property("statusIsError").toBool());

        w.click(overwriteCheck);
        QTRY_VERIFY(overwriteCheck->property("checked").toBool());
        QVERIFY(extractBtn->isEnabled());
        QTRY_VERIFY(extractBtn->window() &&
                    extractBtn->mapToScene(QPointF(0, extractBtn->height())).y() <=
                        extractBtn->window()->height() + 0.5);
        w.click(extractBtn);
        QTRY_VERIFY_WITH_TIMEOUT(!extractBridge->property("extracting").toBool() &&
                                     !extractBridge->property("statusIsError").toBool(),
                                 10000);
        QVERIFY(statusLabel->property("text").toString().contains("Extracted"));

        // Programmatic source/track changes still update outputField.text even when outputField
        // holds active focus.
        outputField->forceActiveFocus();
        QTRY_VERIFY(outputField->hasActiveFocus());
        QVERIFY(
            QMetaObject::invokeMethod(extractBridge, "setSourceFile", Q_ARG(QString, multiMkv)));
        QTRY_VERIFY(!extractBridge->property("inspecting").toBool());
        QCOMPARE(outputField->property("text").toString(), fixturesDir + "/multi.track1.ass");
        QVERIFY(QMetaObject::invokeMethod(extractBridge, "selectTrack", Q_ARG(int, 1)));
        QCOMPARE(outputField->property("text").toString(), fixturesDir + "/multi.track2.ass");
        QQuickItem *reloadedTrack2 = popupDialogItem(w, "extractDialog", "extractTrackItem2");
        QVERIFY(reloadedTrack2);
        w.click(reloadedTrack2);
        QCOMPARE(outputField->property("text").toString(), fixturesDir + "/multi.track3.srt");

        // Save As… seeds outputPicker.selectedFile from current outputPath and clears stale paths
        // after switching tracks/MKVs or emptying the output field.
        QQuickItem *saveAsBtn = popupDialogItem(w, "extractDialog", "extractOutputBrowse");
        QObject *outputPicker = dialog->findChild<QObject *>("extractOutputPicker");
        QVERIFY(saveAsBtn && outputPicker);
        outputPicker->setProperty("selectedFile", QUrl::fromLocalFile(outPath));
        w.click(saveAsBtn);
        QTRY_VERIFY(outputPicker->property("visible").toBool());
        QCOMPARE(outputPicker->property("selectedFile").toUrl().toLocalFile(),
                 fixturesDir + "/multi.track3.srt");
        QVERIFY(QMetaObject::invokeMethod(outputPicker, "close"));
        QTRY_VERIFY(!outputPicker->property("visible").toBool());

        outputField->setProperty("text", QString());
        QCOMPARE(extractBridge->property("outputPath").toString(), QString());
        w.click(saveAsBtn);
        QTRY_VERIFY(outputPicker->property("visible").toBool());
        QVERIFY(outputPicker->property("selectedFile").toUrl().isEmpty());
        QVERIFY(QMetaObject::invokeMethod(outputPicker, "close"));
        QTRY_VERIFY(!outputPicker->property("visible").toBool());

        w.click(closeBtn);
        QTRY_VERIFY(!dialog->property("visible").toBool());
        QTRY_COMPARE(QGuiApplication::focusWindow(), static_cast<QWindow *>(w.window));
        QTRY_VERIFY(w.item("findings")->hasActiveFocus());

        QSignalSpy finished(&w.bridge, &SessionBridge::finished);
        w.bridge.quit();
        QTRY_COMPARE(finished.count(), 1);
        QCOMPARE(finished[0][0].toInt(), 0);
    }

    // Quit confirmation Keep Working leaves TimingReportWindow open and running; closing
    // TimingReportWindow directly cancels active timing check without quitting main window;
    // normal exit (finished) and fatal errors close TimingReportWindow cleanly.
    void timingWindowSurvivesQuitCancelAndClosesOnExit() {
        QTemporaryDir manyDir;
        QVERIFY(manyDir.isValid());
        const QString timingSrc = QDir::cleanPath(
            QStringLiteral(QT_TESTCASE_SOURCEDIR "/../../core/tests/fixtures/timing.mkv"));
        QStringList manyTargets;
        for (int i = 0; i < 200; ++i) {
            const QString link =
                manyDir.filePath(QStringLiteral("ep_%1.mkv").arg(i, 3, 10, QChar('0')));
            QVERIFY(QFile::link(timingSrc, link));
            manyTargets << link;
        }

        Shown w({media()});
        StandIn standIn(w);
        QVERIFY(w.start());
        QTRY_COMPARE(w.rows(), 2);
        standIn.holdQuiet();
        const auto releaseHolding = qScopeGuard([&] { w.bridge.holding = false; });

        QObject *checkTiming = w.find("checkTimingAction");
        QQuickWindow *timingWin = qobject_cast<QQuickWindow *>(w.find("timingWindow"));
        QObject *questionDialog = w.find("questionDialog");
        QVERIFY(checkTiming && timingWin && questionDialog);

        QVERIFY(QMetaObject::invokeMethod(checkTiming, "trigger"));
        QTRY_VERIFY(timingWin->isVisible());
        QObject *timingBridge = timingWin->findChild<QObject *>("timingBridge");
        QVERIFY(timingBridge);

        // Start a 200-file timing run so it is actively running while main has an active job.
        QVERIFY(
            QMetaObject::invokeMethod(timingBridge, "setTargets", Q_ARG(QStringList, manyTargets)));
        QVERIFY(QMetaObject::invokeMethod(timingBridge, "start"));
        QTRY_VERIFY(timingBridge->property("running").toBool());

        subcheck_ffi::Summary busy = standIn.last->summary;
        busy.busy = true;
        busy.job = subcheck_ffi::Job(
            subcheck_ffi::Job::kApplying{subcheck_ffi::ApplyKind::kDryRun, 0, 2,
                                         subcheck_ffi::ApplyAt(subcheck_ffi::ApplyAt::kOn{
                                             "E01", subcheck_ffi::ApplyStage::kPlan}),
                                         subcheck_ffi::ApplySummary{}, false});
        standIn.emitChanged(busy);
        QTRY_VERIFY(w.bridge.jobRunning());

        // Closing main opens Quit confirmation sheet without closing TimingReportWindow.
        QSignalSpy finished(&w.bridge, &SessionBridge::finished);
        QVERIFY(!w.window->close());
        busy.answered = static_cast<uint64_t>(w.bridge.sent.size());
        busy.question = subcheck_ffi::Question(subcheck_ffi::Question::kQuit{subcheck_ffi::Stopping(
            subcheck_ffi::Stopping::kApply{subcheck_ffi::ApplyKind::kDryRun, 0, 2,
                                           subcheck_ffi::ApplyAt(subcheck_ffi::ApplyAt::kOn{
                                               "E01", subcheck_ffi::ApplyStage::kPlan})})});
        standIn.emitChanged(busy);
        QTRY_VERIFY(questionDialog->property("opened").toBool());
        QVERIFY(timingWin->isVisible());

        // Answering Keep Working leaves TimingReportWindow open.
        w.click(dialogItem(w, "questionCancel"));
        busy.answered = static_cast<uint64_t>(w.bridge.sent.size());
        busy.question.reset();
        standIn.emitChanged(busy);
        QTRY_VERIFY(!questionDialog->property("visible").toBool());
        QVERIFY(timingWin->isVisible());
        QCOMPARE(finished.count(), 0);

        // Closing TimingReportWindow directly cancels an active run without quitting main window.
        if (!timingBridge->property("running").toBool()) {
            QVERIFY(QMetaObject::invokeMethod(timingBridge, "start"));
            QTRY_VERIFY(timingBridge->property("running").toBool());
        }
        timingWin->close();
        QTRY_VERIFY(!timingWin->isVisible());
        QTRY_VERIFY(!timingBridge->property("running").toBool());
        QVERIFY(timingBridge->property("statusText").toString().startsWith("Cancelled") ||
                timingBridge->property("doneCount").toInt() < manyTargets.size());
        QCOMPARE(finished.count(), 0);
        QVERIFY(w.window->isVisible());

        // Reopen TimingReportWindow and start another run, then quit main -> TimingReportWindow
        // closes cleanly when finished arrives.
        QVERIFY(QMetaObject::invokeMethod(checkTiming, "trigger"));
        QTRY_VERIFY(timingWin->isVisible());
        QVERIFY(QMetaObject::invokeMethod(timingBridge, "start"));
        QTRY_VERIFY(timingBridge->property("running").toBool());

        w.window->requestActivate();
        QVERIFY(QTest::qWaitForWindowActive(w.window));
        QTest::keyClick(w.window, Qt::Key_Q, Qt::ControlModifier);
        busy.answered = static_cast<uint64_t>(w.bridge.sent.size());
        busy.question = subcheck_ffi::Question(subcheck_ffi::Question::kQuit{subcheck_ffi::Stopping(
            subcheck_ffi::Stopping::kApply{subcheck_ffi::ApplyKind::kDryRun, 0, 2,
                                           subcheck_ffi::ApplyAt(subcheck_ffi::ApplyAt::kOn{
                                               "E01", subcheck_ffi::ApplyStage::kPlan})})});
        standIn.emitChanged(busy);
        QTRY_VERIFY(questionDialog->property("opened").toBool());
        w.click(dialogItem(w, "questionAccept"));
        emit w.bridge.eventArrived(
            subcheck_ffi::Event(subcheck_ffi::Event::kEnded{std::nullopt, {}}));
        QTRY_COMPARE(finished.count(), 1);
        QCOMPARE(finished[0][0].toInt(), 0);
        QTRY_VERIFY(!timingWin->isVisible());
        QTRY_VERIFY(!timingBridge->property("running").toBool());

        // Fatal error also closes an open TimingReportWindow cleanly.
        {
            Shown wFatal({media()});
            QVERIFY(wFatal.start());
            QTRY_COMPARE(wFatal.rows(), 2);
            QQuickWindow *fatalTimingWin =
                qobject_cast<QQuickWindow *>(wFatal.find("timingWindow"));
            QVERIFY(fatalTimingWin);
            QVERIFY(QMetaObject::invokeMethod(wFatal.find("checkTimingAction"), "trigger"));
            QTRY_VERIFY(fatalTimingWin->isVisible());
            emit wFatal.bridge.eventArrived(
                subcheck_ffi::Event(subcheck_ffi::Event::kEnded{std::string("fatal failure"), {}}));
            QTRY_VERIFY(!fatalTimingWin->isVisible());
        }
    }
};

SUBCHECK_OFFSCREEN_TEST_MAIN(WindowTest)
#include "window_test.moc"
