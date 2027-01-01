// The bridge on real sessions over the run seeded for it: two copies of typos.mkv, so two rows of
// two members each, four findings pending. The tests share the run in turn, so each leaves it as
// it found it.
#include "fake_mpv.h"
#include "key_names.h"
#include "offscreen_main.h"
#include "session_bridge.h"
#include "told.h"
#include "words.h"

#include <QClipboard>
#include <QDateTime>
#include <QDir>
#include <QElapsedTimer>
#include <QFile>
#include <QFileInfo>
#include <QGuiApplication>
#include <QKeySequence>
#include <QSignalSpy>
#include <QTemporaryDir>
#include <QTest>
#include <QUrl>
#include <QVariantMap>

#include <chrono>
#include <functional>
#include <limits>
#include <optional>
#include <sstream>
#include <stdexcept>
#include <string>
#include <tuple>
#include <utility>
#include <variant>
#include <vector>

using namespace subcheck_ffi;

namespace {

// The seeded run's folder: the session's selector.
std::string media() { return qEnvironmentVariable("SUBCHECK_TEST_MEDIA").toStdString(); }

// The folder of the run with no findings.
std::string clean() { return qEnvironmentVariable("SUBCHECK_TEST_CLEAN").toStdString(); }

const QString counts = "4 to review · 0 accepted · 0 rejected";

// The window's moments for the arc over the video, as the bridge's flag has them: shown once a wait
// has lasted the first, gone once it has been over for the second. What a busy machine may add to
// either before a test sees the change. A wait past the hide moment, in which the arc is to stay,
// short of the player's limit for an answer from mpv, past which an Open unanswered fails. When a
// test's check of the file answers: halfway through the first moment, so that the check not yet
// having answered when the arc shows and the arc's showing timed from the press (not from the
// answer) each get the same room.
constexpr int arcShows = 500;
constexpr int arcGoes = 100;
constexpr int slack = 1000;
constexpr int pastHiding = 300;
constexpr int checkAnswers = arcShows / 2;

// Where the row at `row` is, and whether a row of several, as its first line says them.
QString place(SessionBridge &bridge, int row) {
    FindingsModel *list = bridge.findings();
    if (row >= list->rowCount()) {
        return {};
    }
    const QString several = list->data(list->index(row), FindingsModel::SeveralRole).toString();
    const QString where = list->data(list->index(row), FindingsModel::PlaceRole).toString();
    return several.isEmpty() ? where : several + " " + where;
}

QString decision(SessionBridge &bridge, int row) {
    FindingsModel *list = bridge.findings();
    return list->data(list->index(row), FindingsModel::StateWordRole).toString();
}

// Which episodes the sidebar marks as the selected finding's.
QStringList current(SessionBridge &bridge) {
    EpisodeOrder *files = bridge.episodes();
    QStringList marked;
    for (int row = 0; row < files->rowCount(); ++row) {
        const QModelIndex at = files->index(row, 0);
        if (files->data(at, EpisodesModel::CurrentRole).toBool()) {
            marked << files->data(at, EpisodesModel::LabelRole).toString();
        }
    }
    return marked;
}

// Restores an environment variable (unsetting it if it was unset before) on scope exit.
struct ScopedEnv {
    const char *name;
    bool had;
    QByteArray prev;

    ScopedEnv(const char *var, const QByteArray &next)
        : name(var), had(qEnvironmentVariableIsSet(var)), prev(qgetenv(var)) {
        qputenv(name, next);
    }
    ~ScopedEnv() {
        if (had) {
            qputenv(name, prev);
        } else {
            qunsetenv(name);
        }
    }
    ScopedEnv(const ScopedEnv &) = delete;
    ScopedEnv &operator=(const ScopedEnv &) = delete;
};

// A bridge on `selector`, its end's text in `out` and `err`, the actions it sent in `bridge.sent`,
// and its player, which has no mpv until a test gives it one. A short wait after a quit, so that
// the give-up's test does not wait long: the store is the test's own, so no lock held elsewhere
// slows review's end in the others.
struct Opened {
    std::ostringstream out;
    std::ostringstream err;
    PlayerPort player{std::chrono::milliseconds(100)};
    Telling bridge;

    explicit Opened(std::vector<std::string> selector)
        : bridge(std::move(selector), player, out, err, std::chrono::seconds(1)) {}
};

// A bridge whose session's close throws, as a Rust panic in close would, before closing it: the
// test closes it later, so that the pump, let go of, reads an end only once the bridge has let go.
class ThrowingClose : public SessionBridge {
public:
    using SessionBridge::SessionBridge;

    // The session the throwing close was given, which the pump still holds.
    Session *unclosed = nullptr;

protected:
    void closeSession(Session &session) override {
        unclosed = &session;
        throw std::runtime_error("close panicked");
    }
};

// Waits until review has gone quiet, with no event of its for a while: every change it had to send
// for what it was asked has come, and every action the bridge sends on a change of its with it.
void untilQuiet(SessionBridge &bridge) {
    QSignalSpy arrived(&bridge, &SessionBridge::eventArrived);
    for (qsizetype before = -1; before != arrived.count();) {
        before = arrived.count();
        QTest::qWait(300);
    }
}

// Each moment review hands the player an Open of, in order, kept in `opens` from `bridge`'s
// events: connected before the session starts, so that none is missed.
void recordOpens(SessionBridge &bridge, std::vector<Moment> &opens) {
    QObject::connect(&bridge, &SessionBridge::eventArrived, &bridge, [&opens](const Event &e) {
        const auto *player = std::get_if<Event::kPlayer>(&e.get_variant());
        const auto *open =
            player ? std::get_if<PlayerCommand::kOpen>(&player->v1.get_variant()) : nullptr;
        if (open) {
            opens.push_back(open->moment);
        }
    });
}

// `sent` but for its Wakes. Besides the Wake that opens, one review takes as nothing can go out
// when review is slow between two inputs: one for a time that a later input has since put off.
QStringList withoutWakes(QStringList sent) {
    sent.removeAll(QStringLiteral("Wake"));
    return sent;
}

// A moment as words, to compare and to say: its file, where it starts and its subtitle track.
QString momentWords(const Moment &moment) {
    return QStringLiteral("%1 at %2 µs, track %3")
        .arg(QString::fromStdString(moment.file))
        .arg(moment.start_us)
        .arg(moment.sid ? QString::number(*moment.sid) : QStringLiteral("unset"));
}

// A bridge on the run with no findings and the seeded one, whose review a test stands in for once
// it has gone quiet: each change stood in for is review's last with the count, the file and the
// selection the test gives it.
struct StandIn {
    // Review's first change, and its last before it was held, with the count of any answer alone
    // after it. Declared before the bridge, which writes them, so that they outlive it.
    std::optional<Event::kChanged> first;
    std::optional<Event::kChanged> last;
    std::ostringstream out;
    std::ostringstream err;
    PlayerPort player{std::chrono::milliseconds(100)};
    Holding bridge;

    StandIn() : bridge({clean(), media()}, player, out, err, std::chrono::seconds(1)) {
        QObject::connect(&bridge, &SessionBridge::eventArrived, &bridge, [this](const Event &e) {
            if (bridge.holding) {
                return;
            }
            if (const auto *answer = std::get_if<Event::kAnswered>(&e.get_variant());
                answer && last) {
                last->summary.answered = answer->answered;
            }
            const auto *change = std::get_if<Event::kChanged>(&e.get_variant());
            if (change) {
                if (!first) {
                    first = *change;
                }
                last = *change;
            }
        });
    }

    // Holds review from now on, once it has gone quiet, with no event of its for a while, so that
    // none lands among the changes stood in for.
    void holdOnceQuiet() {
        untilQuiet(bridge);
        bridge.holding = true;
    }

    // Review's change that answers the action counted `answered`, with the file and the entry
    // selected at those rows of the lists the bridge holds, and with `files`, `logs` and `detail`.
    void answer(uint64_t answered, uint64_t file, uint64_t selected,
                std::optional<FilesSplice> files = std::nullopt,
                std::optional<LogsNow> logs = std::nullopt,
                std::optional<DetailNow> detail = std::nullopt) {
        Summary summary = last->summary;
        summary.answered = answered;
        summary.file_selected = file;
        summary.selected = selected;
        emit bridge.eventArrived(
            Event(Event::kChanged{std::nullopt, summary, std::move(detail), std::move(files),
                                  std::move(logs), std::nullopt}));
    }

    // Review's answer alone to the action counted `answered`, as it says one that changed nothing
    // the window shows.
    void answerAlone(uint64_t answered) {
        emit bridge.eventArrived(Event(Event::kAnswered{answered}));
    }

    // Review's change as it last sent it, but for whether Show in Video waits for its file's check,
    // whether the player's Open follows the change, and whether a Space is held for the video.
    void stamping(bool waiting, bool openFollows = false, bool held = false) {
        Summary summary = last->summary;
        summary.stamping = waiting;
        summary.open_follows = openFollows;
        summary.held = held;
        emit bridge.eventArrived(Event(Event::kChanged{std::nullopt, summary, std::nullopt,
                                                       std::nullopt, std::nullopt, std::nullopt}));
    }

    // Review's change as it last sent it, but for whether a video of review's is open.
    void videoOpen(bool open) {
        Summary summary = last->summary;
        summary.video_open = open;
        emit bridge.eventArrived(Event(Event::kChanged{std::nullopt, summary, std::nullopt,
                                                       std::nullopt, std::nullopt, std::nullopt}));
    }

    // Review's change as it last sent it, but for when it asks to be woken, in whole ms since the
    // Unix epoch.
    void wakeAt(std::optional<int64_t> at) {
        Summary summary = last->summary;
        summary.wake_ms = at;
        emit bridge.eventArrived(Event(Event::kChanged{std::nullopt, summary, std::nullopt,
                                                       std::nullopt, std::nullopt, std::nullopt}));
    }

    // Review's Open of a made-up moment, which the player runs on the test's mpv, to land playing
    // with `play`.
    void open(bool play = false) {
        emit bridge.eventArrived(Event(Event::kPlayer{PlayerCommand(PlayerCommand::kOpen{
            Moment{"/m/a.mkv", 0, std::nullopt, std::nullopt}, How::kLoad, {}, play, false})}));
    }

    // Review's Close, which the player runs at once with no mpv ready, or after what it has under
    // way.
    void closed() {
        emit bridge.eventArrived(Event(Event::kPlayer{PlayerCommand(PlayerCommand::kClose{})}));
    }

    // Keeps the player's reports from review, which is held: each would have review send a change
    // of its own among those stood in for.
    void keepReports() { QObject::disconnect(&player, &PlayerPort::reported, &bridge, nullptr); }
};

struct EpisodeSwitchStart {
    QString e01Path;
    QString e02Path;
    QStringList e01Log;
    DetailNow e02Detail;
    uint64_t count = 0;
};

// Positions `s` on E01's ungrouped member row (not shared with E02) with E01's log visible and
// captures E02's ungrouped member detail before holding review.
bool startUngroupedEpisodeSwitch(StandIn &s, EpisodeSwitchStart &out) {
    s.bridge.start();
    if (!QTest::qWaitFor([&] { return s.bridge.findings()->rowCount() == 2; })) {
        return false;
    }
    s.bridge.openEpisode(1);
    if (!QTest::qWaitFor([&] { return s.bridge.episodeName() == QLatin1String("E01"); })) {
        return false;
    }
    s.bridge.toggle();
    if (!QTest::qWaitFor([&] { return s.bridge.findings()->rowCount() == 4; })) {
        return false;
    }
    s.bridge.move(2);
    if (!QTest::qWaitFor([&] {
            return s.bridge.selected() == 2 && s.last && s.last->detail && s.last->detail->detail &&
                   s.last->detail->detail->label == "E02" && !s.last->detail->detail->group;
        })) {
        return false;
    }
    out.e02Detail = *s.last->detail;
    s.bridge.move(-1);
    if (!QTest::qWaitFor([&] { return s.bridge.selected() == 1; })) {
        return false;
    }
    s.holdOnceQuiet();
    if (!s.first || !s.first->files || s.first->files->inserted.size() != 3) {
        return false;
    }
    out.e01Path = QString::fromStdString(s.first->files->inserted[1].path);
    out.e02Path = QString::fromStdString(s.first->files->inserted[2].path);
    out.e01Log = s.bridge.episodeLog();
    out.count = static_cast<uint64_t>(s.bridge.sent.size());
    return !out.e01Log.isEmpty() && s.bridge.episodeName() == QLatin1String("E01") &&
           s.bridge.currentEpisodePath() == out.e01Path;
}

} // namespace

class SessionBridgeTest : public QObject {
    Q_OBJECT

private slots:
    void initTestCase() {
        // A test decides findings in whatever store it opens: without CTest's environment, that
        // would be the user's own.
        QVERIFY2(qEnvironmentVariableIsSet("SUBCHECK_DB") &&
                     qEnvironmentVariableIsSet("SUBCHECK_TEST_MEDIA"),
                 "run through ctest, which seeds a store of the test's own");
    }

    void theFirstEventFillsTheList() {
        Opened o({media()});
        QCOMPARE(o.bridge.statusLine(), "Opening…");
        QCOMPARE(o.bridge.title(), "subcheck");
        QCOMPARE(o.bridge.counts(), "");
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        QCOMPARE(o.bridge.selected(), 0);
        QCOMPARE(place(o.bridge, 0), "In 2 places E01 · 0:01");
        QCOMPARE(o.bridge.statusLine(), "");
        QCOMPARE(o.bridge.counts(), counts);
        QCOMPARE(o.bridge.heading(), "All Findings · 4");
        QCOMPARE(o.bridge.title(), "media");
        QCOMPARE(o.bridge.emptyWords(), "");
    }

    // The sidebar's three lists and the details panel come with the first change: the store's
    // reviews, newest first, the one shown open; the filters' counts, all shown; the view's
    // episodes, the selected finding's marked; and that finding's details.
    void theFirstEventFillsTheSidebarAndTheDetails() {
        Opened o({media()});
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        FoldersModel *reviews = o.bridge.folders();
        QCOMPARE(reviews->rowCount(), 2);
        QCOMPARE(reviews->data(reviews->index(0), FoldersModel::NameRole).toString(), "clean");
        QCOMPARE(reviews->data(reviews->index(1), FoldersModel::NameRole).toString(), "media");
        QCOMPARE(reviews->data(reviews->index(1), FoldersModel::CountRole).toInt(), 4);
        QCOMPARE(reviews->data(reviews->index(1), FoldersModel::OpenRole).toBool(), true);
        QCOMPARE(reviews->data(reviews->index(0), FoldersModel::OpenRole).toBool(), false);
        FiltersModel *filters = o.bridge.filters();
        QCOMPARE(filters->data(filters->index(1), FiltersModel::CountRole).toInt(), 4);
        QCOMPARE(filters->data(filters->index(0), FiltersModel::CurrentRole).toBool(), true);
        QCOMPARE(o.bridge.episodes()->rowCount(), 2);
        QCOMPARE(current(o.bridge), QStringList{"E01"});
        QVERIFY(o.bridge.detail()->shown());
        QCOMPARE(o.bridge.detail()->place(), "E01 · 0:01");
        QCOMPARE(o.bridge.detail()->episodes(), "In 2 places: E01, E02");
        // A folder's view is of paths: the View menu's item opens the newest check.
        QCOMPARE(o.bridge.switchLabel(), "Show Newest Check");
        QCOMPARE(o.bridge.sent, QStringList{"SetFollowing on"});
    }

    // A move at either end selects the row it is on, which lets a message go. A click sends a
    // Select of its row's key, an EntryKey made in C++ for Rust.
    void aMoveStopsAtEitherEndAndAClickSelectsItsRow() {
        Opened o({media()});
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        o.bridge.move(1);
        QTRY_COMPARE(o.bridge.selected(), 1);
        o.bridge.undo();
        QTRY_COMPARE(o.bridge.statusLine(), "Nothing to undo");
        o.bridge.move(1);
        QTRY_COMPARE(o.bridge.statusLine(), "");
        QCOMPARE(o.bridge.selected(), 1);
        o.bridge.move(-1);
        QTRY_COMPARE(o.bridge.selected(), 0);
        o.bridge.undo();
        QTRY_COMPARE(o.bridge.statusLine(), "Nothing to undo");
        o.bridge.move(-1);
        QTRY_COMPARE(o.bridge.statusLine(), "");
        QCOMPARE(o.bridge.selected(), 0);
        // A click: on a row, it selects it; outside the list there is no key to send, so a message
        // stays until a move lets it go.
        o.bridge.select(1);
        QTRY_COMPARE(o.bridge.selected(), 1);
        o.bridge.undo();
        QTRY_COMPARE(o.bridge.statusLine(), "Nothing to undo");
        o.bridge.select(2);
        o.bridge.select(-1);
        QTest::qWait(100);
        QCOMPARE(o.bridge.statusLine(), "Nothing to undo");
        o.bridge.move(0);
        QTRY_COMPARE(o.bridge.statusLine(), "");
        QCOMPARE(o.bridge.selected(), 1);
    }

    // Moves sent before review has answered the one before: each moves on from where review's
    // selection is by then, as the terminal's do, not from the summary the bridge last applied.
    void movesSentFasterThanReviewAnswersAddUp() {
        Opened o({media()});
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        o.bridge.toggle();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 4);
        o.bridge.move(1);
        QTRY_COMPARE(o.bridge.selected(), 1);
        o.bridge.move(1);
        o.bridge.move(1);
        QTRY_COMPARE(o.bridge.selected(), 3);
    }

    // An accept moves on to the next pending entry; a move sent before review has answered it
    // starts from there, so that the next action acts where the terminal's would. The selection
    // is read once the move's answer is in, which lets the accept's message go; and the accept is
    // undone before it is checked, so that the run is left as found.
    void aMoveSentBeforeAnAcceptIsAnsweredStartsWhereItMovedOn() {
        Opened o({media()});
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        o.bridge.move(1);
        QTRY_COMPARE(o.bridge.selected(), 1);
        o.bridge.toggle();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 4);
        o.bridge.move(-1);
        QTRY_COMPARE(o.bridge.selected(), 0);
        o.bridge.accept();
        o.bridge.move(1);
        QTRY_COMPARE(o.bridge.counts(), "2 to review · 2 accepted · 0 rejected");
        QTRY_COMPARE(o.bridge.statusLine(), "");
        const int landed = o.bridge.selected();
        o.bridge.undo();
        QTRY_COMPARE(decision(o.bridge, 0), "To review");
        QCOMPARE(landed, 2);
    }

    void aToggleExpandsARowAndCollapsesIt() {
        Opened o({media()});
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        o.bridge.toggle();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 4);
        QCOMPARE(place(o.bridge, 1), "E01 · 0:01");
        QCOMPARE(place(o.bridge, 2), "E02 · 0:01");
        o.bridge.move(2);
        QTRY_COMPARE(o.bridge.selected(), 2);
        // From a member, it collapses its row, which it selects.
        o.bridge.toggle();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        QCOMPARE(o.bridge.selected(), 0);
        QCOMPARE(place(o.bridge, 0), "In 2 places E01 · 0:01");
    }

    // What Finding ▸ Show Each Episode says of the selected entry: whether it opens and closes, a
    // row of several or one of its members, and whether it is open, which a member always is. A
    // row's triangle selects its row, then toggles it; outside the list there is no row to toggle.
    void theSelectedRowSaysWhetherItOpensAndIsOpen() {
        Opened o({media()});
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        QVERIFY(o.bridge.canExpand());
        QVERIFY(!o.bridge.expanded());
        o.bridge.toggle();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 4);
        QVERIFY(o.bridge.canExpand());
        QVERIFY(o.bridge.expanded());
        o.bridge.move(1);
        QTRY_COMPARE(o.bridge.selected(), 1);
        QCOMPARE(place(o.bridge, 1), "E01 · 0:01");
        QVERIFY(o.bridge.canExpand());
        QVERIFY(o.bridge.expanded());
        o.bridge.toggle();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        QCOMPARE(o.bridge.selected(), 0);
        QVERIFY(o.bridge.canExpand());
        QVERIFY(!o.bridge.expanded());

        const QString toggleSecond =
            told(Action(Action::kToggleEntry{o.bridge.findings()->at(1)->key}));
        qsizetype from = o.bridge.sent.size();
        o.bridge.toggleRow(1);
        QCOMPARE(o.bridge.sent.mid(from), QStringList{toggleSecond});
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 4);
        QCOMPARE(o.bridge.selected(), 1);
        QVERIFY(o.bridge.expanded());
        o.bridge.toggleRow(1);
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        QVERIFY(!o.bridge.expanded());
        from = o.bridge.sent.size();
        o.bridge.toggleRow(-1);
        o.bridge.toggleRow(2);
        QCOMPARE(o.bridge.sent.mid(from), QStringList());
    }

    // An edit is review's: whether one is open and the wording it opened with are what review's
    // last change says, and it opens once, at the change that first has it, so that the window sets
    // the field's text once per edit. A change while it is open opens nothing: review's message, or
    // the same edit with its entry renamed, as a re-check renames it. Moving off the edit ends it,
    // as review ends it then. The decision the last edit makes is undone, so that the run is left
    // as found.
    void theEditAndItsWordingComeFromReviewAndOpenOncePerEdit() {
        Opened o({media()});
        std::optional<Event::kChanged> last;
        QObject::connect(
            &o.bridge, &SessionBridge::eventArrived, &o.bridge, [&last](const Event &e) {
                if (const auto *change = std::get_if<Event::kChanged>(&e.get_variant())) {
                    last = *change;
                }
            });
        QSignalSpy opened(&o.bridge, &SessionBridge::editOpened);
        const auto wordingAt = [&o](int row) {
            const EntryView *entry = o.bridge.findings()->at(row);
            return entry ? QString::fromStdString(entry->wording) : QStringLiteral("(no row)");
        };
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        QVERIFY(!o.bridge.editing());
        QCOMPARE(o.bridge.editWording(), "");
        QVERIFY(o.bridge.canEdit());

        o.bridge.edit();
        QTRY_VERIFY(o.bridge.editing());
        QVERIFY(!o.bridge.editWording().isEmpty());
        QCOMPARE(o.bridge.editWording(), wordingAt(0));
        QCOMPARE(opened.count(), 1);
        o.bridge.undo();
        QTRY_COMPARE(o.bridge.statusLine(), "Nothing to undo");
        QVERIFY(o.bridge.editing());
        QCOMPARE(opened.count(), 1);
        o.bridge.cancelEdit();
        QTRY_VERIFY(!o.bridge.editing());
        QCOMPARE(o.bridge.editWording(), "");

        o.bridge.edit();
        QTRY_COMPARE(opened.count(), 2);
        o.bridge.move(1);
        QTRY_COMPARE(o.bridge.selected(), 1);
        QVERIFY(!o.bridge.editing());
        o.bridge.edit();
        QTRY_COMPARE(opened.count(), 3);
        QVERIFY(o.bridge.editing());
        QCOMPARE(o.bridge.editWording(), wordingAt(1));

        // Review's last change again, its edit's entry under other IDs, the same wording.
        QTRY_VERIFY(last && last->summary.edit);
        Summary renamed = last->summary;
        renamed.edit->entry = EntryKey(EntryKey::kRow{{9001, 9002}});
        QSignalSpy changed(&o.bridge, &SessionBridge::summaryChanged);
        emit o.bridge.eventArrived(Event(Event::kChanged{
            std::nullopt, renamed, std::nullopt, std::nullopt, std::nullopt, std::nullopt}));
        QTRY_VERIFY(changed.count() > 0);
        QVERIFY(o.bridge.editing());
        QCOMPARE(o.bridge.editWording(), wordingAt(1));
        QCOMPARE(opened.count(), 3);

        o.bridge.reword("Fixed.");
        QTRY_VERIFY(!o.bridge.editing());
        QTRY_COMPARE(decision(o.bridge, 1), "Accepted");
        QCOMPARE(opened.count(), 3);
        o.bridge.undo();
        QTRY_COMPARE(decision(o.bridge, 1), "To review");
    }

    // Review answers an Edit at the first change or answer alone whose count reaches it, after the
    // edit that change opens, and whether or not it opens one: under a question, which the Edit
    // only lets go, none opens. A job's change before then answers nothing. Review is held back,
    // and its changes stood in for, once it asks.
    void anEditIsAnsweredAtTheCountThatReachesIt() {
        StandIn s;
        QStringList heard;
        QObject::connect(&s.bridge, &SessionBridge::editOpened, &s.bridge,
                         [&heard] { heard << "opened"; });
        QObject::connect(&s.bridge, &SessionBridge::editAnswered, &s.bridge,
                         [&heard] { heard << "answered"; });
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.bridge.edit();
        QTRY_COMPARE(heard, (QStringList{"opened", "answered"}));
        s.bridge.cancelEdit();
        QTRY_VERIFY(!s.bridge.editing());
        // Recheck asks. The window has no way to ask it yet, so the test sends it.
        s.bridge.send(Action(Action::kRecheck{}));
        QTRY_VERIFY(s.last && s.last->summary.question);
        s.holdOnceQuiet();
        QCOMPARE(heard, (QStringList{"opened", "answered"}));
        heard.clear();
        QSignalSpy changed(&s.bridge, &SessionBridge::summaryChanged);
        const auto count = static_cast<uint64_t>(s.bridge.sent.size());
        s.bridge.edit();
        // A job's change: no action since the question.
        s.answer(count, 0, 0);
        QTRY_COMPARE(changed.count(), 1);
        QCOMPARE(heard, QStringList());
        // The Edit's answer: review only let the question go.
        s.last->summary.question.reset();
        s.answer(count + 1, 0, 0);
        QTRY_COMPARE(heard, QStringList{"answered"});
        QVERIFY(!s.bridge.editing());
        // An Edit answered alone, as review answers an action that changes nothing it shows.
        s.bridge.edit();
        s.answerAlone(count + 2);
        QTRY_COMPARE(heard, (QStringList{"answered", "answered"}));
        QVERIFY(!s.bridge.editing());
    }

    // Copy Subtitle Line puts the selected row's line on the clipboard, as its file has it, and
    // asks review nothing. A timing fix's row, a track's timing rather than a line, has no line to
    // copy, nor has a row outside the list: the clipboard keeps what it held.
    void copyLinePutsTheRowsLineOnTheClipboard() {
        Opened o({media()});
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        QClipboard *clipboard = QGuiApplication::clipboard();
        clipboard->clear();
        const int at = o.bridge.selected();
        QVERIFY(o.bridge.canCopy());
        QVERIFY(o.bridge.canCopyAt(at));
        const QString line = text(o.bridge.findings()->at(at)->original);
        QVERIFY(!line.isEmpty());
        o.bridge.copyLine(at);
        QCOMPARE(clipboard->text(), line);

        // A timing row made up in the selected row's place, with words of its own, drawn as
        // review's next change would.
        EntryView timing = *o.bridge.findings()->at(at);
        timing.check = Check::kTiming;
        timing.original = "a timing row's own words";
        QVERIFY(o.bridge.findings()->apply(Splice{static_cast<uint64_t>(at), 1, {timing}}));
        emit o.bridge.summaryChanged();
        QVERIFY(!o.bridge.canCopy());
        QVERIFY(!o.bridge.canCopyAt(at));
        o.bridge.copyLine(at);
        QCOMPARE(clipboard->text(), line);
        QVERIFY(!o.bridge.canCopyAt(-1));
        QVERIFY(!o.bridge.canCopyAt(o.bridge.findings()->rowCount()));
        o.bridge.copyLine(-1);
        o.bridge.copyLine(o.bridge.findings()->rowCount());
        QCOMPARE(clipboard->text(), line);
        QCOMPARE(o.bridge.sent, QStringList{"SetFollowing on"});
    }

    // Copy Subtitle Line and Show File in Folder chosen from the right-click menu of another row,
    // before review has answered the click's Select: each takes the row clicked, not the one review
    // still has selected. The second row is opened, so that its member in the second copy is a
    // row whose line and file are both unlike the first row's.
    void copyAndShowInFolderReadTheRowGivenNotTheSelection() {
        StandIn s;
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.bridge.toggleRow(1);
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 4);
        s.bridge.select(0);
        QTRY_COMPARE(s.bridge.selected(), 0);
        s.holdOnceQuiet();
        const EntryView *selected = s.bridge.findings()->at(0);
        const EntryView *clicked = s.bridge.findings()->at(3);
        QVERIFY(selected && clicked);
        QVERIFY(clicked->original != selected->original);
        QVERIFY(clicked->file != selected->file);

        s.bridge.select(3);
        QCOMPARE(s.bridge.selected(), 0);
        s.bridge.copyLine(3);
        QCOMPARE(QGuiApplication::clipboard()->text(), text(clicked->original));
        s.bridge.showInFolder(3);
        QCOMPARE(s.bridge.revealed, QStringList{text(clicked->file)});
    }

    // Show File in Folder shows the file of the row it is given, as review names it, and asks
    // review nothing; outside the list there is no file, and nothing is shown.
    void showInFolderRevealsTheRowsOwnFile() {
        Opened o({media()});
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        const QString file = text(o.bridge.findings()->at(1)->file);
        QVERIFY2(QFileInfo::exists(file), qPrintable(file));
        o.bridge.showInFolder(1);
        QCOMPARE(o.bridge.revealed, QStringList{file});
        o.bridge.showInFolder(-1);
        o.bridge.showInFolder(o.bridge.findings()->rowCount());
        QCOMPARE(o.bridge.revealed, QStringList{file});
        QCOMPARE(o.bridge.sent, QStringList{"SetFollowing on"});
    }

    // Find sends Action::kFind to core and emits findMissed from summary.last_find.seq; whitespace
    // alone sends nothing, and repeated misses still emit findMissed(true).
    void findNextSendsCoreFindAndEmitsFindMissedFromSeq() {
        Opened o({media()});
        QSignalSpy missed(&o.bridge, &SessionBridge::findMissed);
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        QCOMPARE(o.bridge.selected(), 0);
        o.bridge.findNext("   \t ", false);
        QTest::qWait(50);
        QCOMPARE(o.bridge.sent, QStringList{"SetFollowing on"});
        QCOMPARE(missed.count(), 0);

        const QString label = text(o.bridge.findings()->at(1)->label);
        o.bridge.findNext(" " + label + " ", false);
        QCOMPARE(o.bridge.sent, (QStringList{"SetFollowing on", "Find " + label}));
        QTRY_COMPARE(o.bridge.selected(), 1);
        QTRY_COMPARE(missed.count(), 1);
        QCOMPARE(missed[0][0].toBool(), false);

        o.bridge.findNext(label, true);
        QCOMPARE(o.bridge.sent,
                 (QStringList{"SetFollowing on", "Find " + label, "Find back " + label}));
        QTRY_COMPARE(o.bridge.selected(), 0);
        QTRY_COMPARE(missed.count(), 2);
        QCOMPARE(missed[1][0].toBool(), false);

        o.bridge.findNext("no such words", false);
        o.bridge.findNext("no such words", true);
        QCOMPARE(o.bridge.sent,
                 (QStringList{"SetFollowing on", "Find " + label, "Find back " + label,
                              "Find no such words", "Find back no such words"}));
        QTRY_COMPARE(missed.count(), 4);
        QCOMPARE(missed[2][0].toBool(), true);
        QCOMPARE(missed[3][0].toBool(), true);
        QCOMPARE(o.bridge.selected(), 0);
    }

    // Fast core Finds advance sequentially on review, non-find changes with the same last_find.seq
    // do not re-emit findMissed, and an open question consuming Find leaves findMissed silent.
    void fastFindsAdvanceAndIgnoreNonFindOrQuestionConsumedChanges() {
        StandIn s;
        QSignalSpy missed(&s.bridge, &SessionBridge::findMissed);
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.bridge.toggleRow(0);
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 4);
        s.bridge.select(3);
        QTRY_COMPARE(s.bridge.selected(), 3);

        // Two consecutive fast finds advance 3 -> 0 -> 1 on real review.
        s.bridge.findNext("befor", false);
        s.bridge.findNext("befor", false);
        QTRY_COMPARE(s.bridge.selected(), 1);
        QTRY_COMPARE(missed.count(), 2);
        QCOMPARE(missed[0][0].toBool(), false);
        QCOMPARE(missed[1][0].toBool(), false);

        s.holdOnceQuiet();
        missed.clear();
        const auto count = static_cast<uint64_t>(s.bridge.sent.size());
        QVERIFY(s.last && s.last->summary.file_selected);
        const uint64_t file = *s.last->summary.file_selected;

        // Same seq re-emitted on an unrelated change (move/job tick) does not re-emit findMissed.
        QSignalSpy changed(&s.bridge, &SessionBridge::summaryChanged);
        s.answer(count, file, 1);
        QTRY_COMPARE(changed.count(), 1);
        QCOMPARE(missed.count(), 0);

        // Open question consumes Find without advancing seq -> no findMissed.
        s.last->summary.question = Question(Question::kRecheck{"Other", "claude"});
        s.answer(count, file, 1);
        s.bridge.findNext("no match", false);
        s.last->summary.question.reset();
        s.answer(count + 1, file, 1);
        QTRY_COMPARE(changed.count(), 3);
        QCOMPARE(missed.count(), 0);

        // Advancing seq with matched=false emits findMissed(true), and repeated seq=next+1 emits
        // again.
        const uint64_t seq = s.last->summary.last_find ? s.last->summary.last_find->seq : 0;
        s.last->summary.last_find = FindOutcome{seq + 1, false};
        s.answer(count + 1, file, 1);
        QTRY_COMPARE(missed.count(), 1);
        QCOMPARE(missed[0][0].toBool(), true);
        s.last->summary.last_find = FindOutcome{seq + 2, true};
        s.answer(count + 1, file, 0);
        QTRY_COMPARE(missed.count(), 2);
        QCOMPARE(missed[1][0].toBool(), false);
    }

    // What a dry run says of a finding shows in its details. The accept is undone before the words
    // are checked, so that the run is left as found; the dry run has ended by then, so that the
    // bridge's close ends no job's groups, which would end them for every test after this.
    void aDryRunsMarkShowsInTheDetails() {
        Opened o({media()});
        std::optional<Job> job;
        QObject::connect(
            &o.bridge, &SessionBridge::eventArrived, &o.bridge, [&job](const Event &e) {
                if (const auto *change = std::get_if<Event::kChanged>(&e.get_variant())) {
                    job = change->summary.job;
                }
            });
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        o.bridge.toggle();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 4);
        o.bridge.move(1);
        QTRY_COMPARE(o.bridge.selected(), 1);
        o.bridge.accept();
        QTRY_COMPARE(decision(o.bridge, 1), "Accepted");
        o.bridge.send(Action(Action::kApply{true}));
        QTRY_VERIFY(job && std::holds_alternative<Job::kApplyDone>(job->get_variant()));
        // The accept moved on: back to the finding it decided.
        o.bridge.move(-1);
        QTRY_COMPARE(o.bridge.selected(), 1);
        const QString mark = o.bridge.detail()->mark();
        o.bridge.undo();
        QTRY_COMPARE(decision(o.bridge, 1), "To review");
        QCOMPARE(mark, "The preview would apply it");
    }

    void aDecisionShowsAndItsUndoPutsItBack() {
        Opened o({media()});
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        o.bridge.accept();
        QTRY_COMPARE(decision(o.bridge, 0), "Accepted");
        QCOMPARE(o.bridge.statusLine(), "Accepted 2 findings");
        QCOMPARE(o.bridge.selected(), 1);
        o.bridge.reject();
        QTRY_COMPARE(decision(o.bridge, 1), "Rejected");
        o.bridge.undo();
        QTRY_COMPARE(decision(o.bridge, 1), "To review");
        o.bridge.undo();
        QTRY_COMPARE(decision(o.bridge, 0), "To review");
        // Any action lets a message go, and the counts show again.
        o.bridge.move(0);
        QTRY_COMPARE(o.bridge.statusLine(), "");
    }

    void quittingPrintsTheCountsAndEndsWithZero() {
        Opened o({media()});
        QSignalSpy finished(&o.bridge, &SessionBridge::finished);
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        o.bridge.quit();
        QTRY_COMPARE(finished.count(), 1);
        QCOMPARE(finished[0][0].toInt(), 0);
        QCOMPARE(o.out.str(), "media: 0 accepted, 0 rejected, 4 pending\n");
        QCOMPARE(o.err.str(), "");
        // Once let go, what the pump read is dropped, and an action goes nowhere.
        emit o.bridge.eventArrived(
            Event(Event::kChanged{Splice{0, 2, {}}, Summary{}, {}, {}, {}, {}}));
        o.bridge.accept();
        QCoreApplication::sendPostedEvents();
        QCOMPARE(o.bridge.findings()->rowCount(), 2);
        // The end stopped the give-up's timer: past its second, nothing more is said.
        QTest::qWait(1200);
        QCOMPARE(finished.count(), 1);
        QCOMPARE(o.err.str(), "");
    }

    // A run with no findings opens to an empty list, which the window says, and nothing to move to.
    void anEmptyRunSaysSo() {
        Opened o({clean()});
        QSignalSpy finished(&o.bridge, &SessionBridge::finished);
        o.bridge.start();
        QTRY_COMPARE(o.bridge.emptyWords(), "No findings in this run");
        QCOMPARE(o.bridge.findings()->rowCount(), 0);
        QCOMPARE(o.bridge.selected(), -1);
        QCOMPARE(o.bridge.counts(), "0 to review · 0 accepted · 0 rejected");
        QCOMPARE(o.bridge.title(), "clean");
        o.bridge.move(1);
        o.bridge.quit();
        QTRY_COMPARE(finished.count(), 1);
        QCOMPARE(finished[0][0].toInt(), 0);
        QCOMPARE(o.out.str(), "clean: 0 accepted, 0 rejected, 0 pending\n");
    }

    // A filter that hides every finding says so, as the run still has them, and the way back to a
    // filter that shows them lets the words go.
    void aFilterThatHidesEveryFindingIsNotAnEmptyRun() {
        Opened o({media()});
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        QCOMPARE(o.bridge.emptyWords(), "");
        o.bridge.setFilter(3);
        QTRY_COMPARE(o.bridge.heading(), "Rejected · 0");
        QCOMPARE(o.bridge.findings()->rowCount(), 0);
        QCOMPARE(o.bridge.emptyWords(), "No findings under this filter");
        o.bridge.setFilter(0);
        QTRY_COMPARE(o.bridge.heading(), "All Findings · 4");
        QCOMPARE(o.bridge.findings()->rowCount(), 2);
        QCOMPARE(o.bridge.emptyWords(), "");
    }

    // Made up, to show where each part goes: an end that stops a job, whose outro says how to
    // finish it, ends the process's groups, so session_bridge_job_test has its own.
    void anEndsOutroGoesToStderrAndTheCountsToStdout() {
        Opened o({media()});
        QSignalSpy finished(&o.bridge, &SessionBridge::finished);
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        emit o.bridge.eventArrived(Event(Event::kEnded{std::nullopt, {"one", "two"}}));
        QTRY_COMPARE(finished.count(), 1);
        QCOMPARE(finished[0][0].toInt(), 0);
        QCOMPARE(o.err.str(), "one\ntwo\n");
        QCOMPARE(o.out.str(), "media: 0 accepted, 0 rejected, 4 pending\n");
    }

    // No selector, as the app given no arguments has: review opens the newest run's folders, the
    // run with no findings, which the seed made last.
    void noSelectorOpensTheNewestRunsFolders() {
        Opened o({});
        o.bridge.start();
        QTRY_COMPARE(o.bridge.title(), "clean");
        QCOMPARE(o.bridge.emptyWords(), "No findings in this run");
    }

    void aRunThatIsNotThereIsAFatalEnd() {
        Opened o({"no-such-run"});
        QSignalSpy finished(&o.bridge, &SessionBridge::finished);
        QSignalSpy fatal(&o.bridge, &SessionBridge::fatalChanged);
        o.bridge.start();
        QTRY_COMPARE(fatal.count(), 1);
        QCOMPARE(o.bridge.fatal(), "no run named no-such-run");
        QCOMPARE(o.err.str(), "subcheck-qt: no run named no-such-run\n");
        QCOMPARE(o.out.str(), "");
        // The dialog's to close: the window stays until it is.
        QCOMPARE(finished.count(), 0);
        o.bridge.quit();
        QCOMPARE(finished.count(), 1);
        QCOMPARE(finished[0][0].toInt(), 1);
        o.bridge.dismiss();
        QCOMPARE(finished.count(), 1);
    }

    // The shell read's failure, kept for the dialog: a Finder launch has no stderr to read it on.
    void aFatalEndCarriesTheLaunchNote() {
        Opened o({"no-such-run"});
        const QString note =
            "could not read the login shell's environment: /bin/zsh gave none within 5 s";
        o.bridge.setLaunchNote(note);
        QSignalSpy fatal(&o.bridge, &SessionBridge::fatalChanged);
        o.bridge.start();
        QTRY_COMPARE(fatal.count(), 1);
        QCOMPARE(o.bridge.fatal(), "no run named no-such-run\n\n" + note);
        QCOMPARE(o.err.str(), "subcheck-qt: no run named no-such-run\n");
    }

    // An error that gives no reason still has words for its dialog, which is the way out: closing
    // the window closes it, and ends with 1. The error is made up, as no real one is empty.
    void aFatalEndWithNoReasonStillShowsItsDialog() {
        Opened o({media()});
        QSignalSpy finished(&o.bridge, &SessionBridge::finished);
        QSignalSpy fatal(&o.bridge, &SessionBridge::fatalChanged);
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        emit o.bridge.eventArrived(Event(Event::kEnded{std::string(), {}}));
        QTRY_COMPARE(fatal.count(), 1);
        QVERIFY(!o.bridge.fatal().isEmpty());
        QCOMPARE(o.err.str(), "subcheck-qt: " + o.bridge.fatal().toStdString() + "\n");
        QCOMPARE(finished.count(), 0);
        o.bridge.quit();
        QCOMPARE(finished.count(), 1);
        QCOMPARE(finished[0][0].toInt(), 1);
    }

    // The session's events kept from the bridge, so that review's end never reaches it, as it
    // would not from a stalled core thread: the bridge waits the second it was given, not much
    // more, then closes the session and ends the window anyway.
    void anEndThatDoesNotComeWithinASecondIsGivenUp() {
        Opened o({media()});
        QSignalSpy finished(&o.bridge, &SessionBridge::finished);
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        QVERIFY(disconnect(&o.bridge, &SessionBridge::eventArrived, &o.bridge, nullptr));
        QElapsedTimer waited;
        qint64 endedAt = -1;
        connect(&o.bridge, &SessionBridge::finished, this, [&] { endedAt = waited.elapsed(); });
        QSignalSpy shown(&o.bridge, &SessionBridge::summaryChanged);
        waited.start();
        o.bridge.quit();
        // The window says why it stays while it waits.
        QCOMPARE(shown.count(), 1);
        QCOMPARE(o.bridge.statusLine(), "Quitting: waiting for review to end");
        // A second quit, while the first waits, does not put the give-up off.
        QTest::qWait(600);
        o.bridge.quit();
        QTRY_COMPARE_WITH_TIMEOUT(finished.count(), 1, 3000);
        QVERIFY2(endedAt >= 1000 && endedAt < 1500, qPrintable(QString::number(endedAt)));
        QCOMPARE(finished[0][0].toInt(), 1);
        QCOMPARE(o.err.str(),
                 "subcheck-qt: review had not ended 1 s after quitting, so it was closed\n");
        QCOMPARE(o.out.str(), "");
    }

    // Show in Video opens the selected line's moment through review and the player to mpv, on its
    // first frame (core's target, 4.5 ms past the line's start at 1 s), with its subtitle track,
    // loaded paused, as mpv has no file open; each of the video's own asks mpv its command; Close
    // Video closes. What the player reports is review's status message.
    void theVideosAsksReachMpvAndItsReportsTheStatusLine() {
        // Before the bridge, which stops it as it goes.
        FakeMpv mpv;
        Opened o({media()});
        o.player.attach(&mpv);
        o.player.ready();
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        o.bridge.play();
        QTRY_COMPARE(mpv.last(), "get path");
        mpv.answer(o.player, {}, "property unavailable");
        QCOMPARE(mpv.last(), "set pause yes");
        mpv.answer(o.player);
        QCOMPARE(mpv.last(), QString("loadfile %1/typos - E01.mkv replace -1 "
                                     "start=0:00:01.004500,sid=1,sub-visibility=yes,hr-seek=yes,"
                                     "rebase-start-time=no,pause=yes")
                                 .arg(QString::fromStdString(media())));
        mpv.answer(o.player);
        o.player.restarted();
        QTRY_COMPARE(o.bridge.statusLine(), "Showing it, paused");

        const std::vector<std::pair<std::function<void()>, QString>> asks = {
            {[&] { o.bridge.pause(); }, "cycle pause"},
            {[&] { o.bridge.seek(-5); }, "seek -5 relative+exact"},
            {[&] { o.bridge.seek(5); }, "seek 5 relative+exact"},
            {[&] { o.bridge.seek(-1); }, "seek -1 relative+exact"},
            {[&] { o.bridge.seek(1); }, "seek 1 relative+exact"},
            {[&] { o.bridge.previousFrame(); }, "frame-back-step"},
            {[&] { o.bridge.nextFrame(); }, "frame-step"},
        };
        for (const auto &[ask, command] : asks) {
            const std::size_t before = mpv.requests.size();
            ask();
            QTRY_VERIFY(mpv.requests.size() > before);
            QCOMPARE(mpv.last(), "get time-pos");
            mpv.answer(o.player, 2.0);
            QCOMPARE(mpv.last(), command);
            mpv.answer(o.player);
            // Both are said, as one or the other lands each of these moves (a frame step, which
            // starts no playback again, on the position alone) and this test does not care which;
            // what lands the move ends its wait, and a pause is read at once.
            o.player.restarted();
            o.player.moved();
            QCOMPARE(mpv.last(), "get pause");
            mpv.answer(o.player, true);
            mpv.answer(o.player, 2.5);
            QTRY_COMPARE(o.bridge.statusLine(), "Paused at 0:00:02.500");
            // Any action lets a message go.
            o.bridge.move(0);
            QTRY_COMPARE(o.bridge.statusLine(), "");
        }

        o.bridge.closePlayer();
        QTRY_COMPARE(mpv.last(), "get path");
        mpv.answer(o.player, QString::fromStdString(media()) + "/typos - E01.mkv");
        QCOMPARE(mpv.last(), "stop");
        mpv.answer(o.player);
        QTRY_COMPARE(o.bridge.statusLine(), "Video closed");
    }

    // Accept, Reject, Back to Undecided, Undo and Close Video each leave the status line as it was
    // until their own answer says what they did, so that nothing blank or older shows between:
    // every line said before an action's message is the line as the action went out. Following is
    // off, so that no follow of the selection comes between. The decisions left are undone, so that
    // the run is left as found.
    void theStatusLineKeepsItsMessageUntilEachActionsOwnComes() {
        // Before the bridge, which stops it as it goes.
        FakeMpv mpv;
        // The line at each change. Declared before the bridge, which the handler below writes it
        // from, so that it outlives it.
        QStringList said;
        Opened o({media()});
        o.player.attach(&mpv);
        o.player.ready();
        o.bridge.setFollowing(false);
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        o.bridge.play();
        QTRY_COMPARE(mpv.last(), "get path");
        mpv.answer(o.player, {}, "property unavailable");
        QCOMPARE(mpv.last(), "set pause yes");
        mpv.answer(o.player);
        QVERIFY2(mpv.last().startsWith("loadfile "), qPrintable(mpv.last()));
        mpv.answer(o.player);
        o.player.restarted();
        QTRY_COMPARE(o.bridge.statusLine(), "Showing it, paused");
        connect(&o.bridge, &SessionBridge::summaryChanged, &o.bridge,
                [&] { said << o.bridge.statusLine(); });
        // A line said before the first `message` that is not `before`, the line as its action went
        // out, or is blank; nothing once there is none.
        const auto notKept = [&said](const QString &before, const QString &message) {
            for (qsizetype at = 0; at < said.indexOf(message); ++at) {
                if (said[at] != before || said[at].isEmpty()) {
                    return QStringLiteral("\"%1\" before \"%2\", which went out over \"%3\"")
                        .arg(said[at], message, before);
                }
            }
            return QString();
        };

        const std::vector<std::pair<std::function<void()>, QString>> decisions = {
            {[&o] { o.bridge.accept(); }, "Accepted 2 findings"},
            {[&o] { o.bridge.reject(); }, "Rejected 2 findings"},
            {[&o] { o.bridge.clear(); }, "2 findings back to undecided"},
            {[&o] { o.bridge.undo(); }, "Undone: 2 findings in E01, E02"},
        };
        for (const auto &[decide, message] : decisions) {
            const QString before = o.bridge.statusLine();
            said.clear();
            decide();
            QTRY_VERIFY2(said.contains(message), qPrintable(said.join(" | ")));
            QVERIFY2(notKept(before, message).isEmpty(), qPrintable(notKept(before, message)));
        }
        // Close Video, which mpv answers as it does with a file open.
        const QString before = o.bridge.statusLine();
        said.clear();
        o.bridge.closePlayer();
        QTRY_COMPARE(mpv.last(), "get path");
        mpv.answer(o.player, QString::fromStdString(media()) + "/typos - E01.mkv");
        QCOMPARE(mpv.last(), "stop");
        mpv.answer(o.player);
        QTRY_VERIFY2(said.contains("Video closed"), qPrintable(said.join(" | ")));
        QVERIFY2(notKept(before, "Video closed").isEmpty(),
                 qPrintable(notKept(before, "Video closed")));

        o.bridge.undo();
        QTRY_COMPARE(decision(o.bridge, 1), "To review");
        o.bridge.undo();
        QTRY_COMPARE(decision(o.bridge, 0), "To review");
    }

    // Play/Pause with no video open opens the selected line's moment to play: from the press, the
    // video waits and will land playing, said at once, while review checks the file and then while
    // the player opens it, which loads it playing; once it plays, nothing waits.
    void aPlayPausePressWithNoVideoOpensTheSelectedMomentPlaying() {
        // Before the bridge, which stops it as it goes.
        FakeMpv mpv;
        Opened o({media()});
        o.player.attach(&mpv);
        o.player.ready();
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        QVERIFY(!o.bridge.videoWaits());
        QVERIFY(!o.bridge.opensPlaying());
        o.bridge.pause();
        QTRY_VERIFY(o.bridge.videoWaits() && o.bridge.opensPlaying());
        QTRY_COMPARE(mpv.last(), "get path");
        QVERIFY(o.bridge.videoWaits() && o.bridge.opensPlaying());
        mpv.answer(o.player, {}, "property unavailable");
        QCOMPARE(mpv.last(), "set pause yes");
        mpv.answer(o.player);
        QCOMPARE(mpv.last(), QString("loadfile %1/typos - E01.mkv replace -1 "
                                     "start=0:00:01.004500,sid=1,sub-visibility=yes,hr-seek=yes,"
                                     "rebase-start-time=no,pause=no")
                                 .arg(QString::fromStdString(media())));
        mpv.answer(o.player);
        QVERIFY(o.bridge.videoWaits() && o.bridge.opensPlaying());
        o.player.restarted();
        QVERIFY(!o.bridge.videoWaits());
        QVERIFY(!o.bridge.opensPlaying());
        QTRY_COMPARE(o.bridge.statusLine(), "Playing");
    }

    // Review's end stops the video, as the terminal's quit closes its mpv; what the player says
    // after goes nowhere.
    void theEndStopsThePlayer() {
        // Before the bridge, which stops it as it goes.
        FakeMpv mpv;
        Opened o({media()});
        o.player.attach(&mpv);
        o.player.ready();
        QSignalSpy finished(&o.bridge, &SessionBridge::finished);
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        o.bridge.quit();
        QTRY_COMPARE(finished.count(), 1);
        QCOMPARE(mpv.last(), "stop");
        emit o.player.reported(PlayerReport(PlayerReport::kClosed{std::nullopt}));
        QCOMPARE(o.err.str(), "");
    }

    // The window's setting reaches review as review starts, its first action, and at each change
    // after: before the session opens there is no review to tell, and the same setting again is no
    // change. It is on until set.
    void theKeptSettingIsSentAsReviewStartsAndAtEachChange() {
        Opened o({media()});
        QSignalSpy following(&o.bridge, &SessionBridge::followingChanged);
        QVERIFY(o.bridge.following());
        o.bridge.setFollowing(false);
        QVERIFY(!o.bridge.following());
        QCOMPARE(following.count(), 1);
        QCOMPARE(o.bridge.sent, QStringList());
        o.bridge.start();
        QCOMPARE(o.bridge.sent, QStringList{"SetFollowing off"});
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        o.bridge.setFollowing(true);
        QCOMPARE(o.bridge.sent, (QStringList{"SetFollowing off", "SetFollowing on"}));
        QCOMPARE(following.count(), 2);
        o.bridge.setFollowing(true);
        QCOMPARE(o.bridge.sent, (QStringList{"SetFollowing off", "SetFollowing on"}));
        QCOMPARE(following.count(), 2);
    }

    // The wait for review's wake ends at its time or after it, never in the part of a ms before it,
    // where review would take the Wake as nothing.
    void theWaitForAWakeNeverEndsBeforeItsTime_data() {
        QTest::addColumn<qint64>("usToGo");
        QTest::addColumn<int>("wait");
        constexpr qint64 hour = 3'600'000'000;
        QTest::newRow("a ms and a half to go") << qint64(1500) << 2;
        QTest::newRow("a ms to go") << qint64(1000) << 1;
        QTest::newRow("over half a ms to go") << qint64(700) << 1;
        QTest::newRow("under half a ms to go") << qint64(300) << 1;
        QTest::newRow("a microsecond to go") << qint64(1) << 1;
        QTest::newRow("due") << qint64(0) << 0;
        QTest::newRow("a microsecond past") << qint64(-1) << 0;
        QTest::newRow("an hour past") << -hour << 0;
        QTest::newRow("further off than a timer waits")
            << 1000 * hour << std::numeric_limits<int>::max();
    }
    void theWaitForAWakeNeverEndsBeforeItsTime() {
        QFETCH(const qint64, usToGo);
        QFETCH(const int, wait);
        const std::chrono::milliseconds due(1'764'950'400'250);
        const std::chrono::system_clock::time_point now(due - std::chrono::microseconds(usToGo));
        QCOMPARE(SessionBridge::msUntil(due.count(), now), wait);
    }

    // Review's wake goes out at the time its change asks for, on the clock review reads: not before
    // it, once at it, and at once for a time already past; a change that asks for none before the
    // time stops it. "Not before" is checked only while the clock is still short of the time, as a
    // busy machine may run the test past it. Review is held back, and its changes stood in for,
    // once it has gone quiet.
    void theWakeGoesOutAtTheTimeReviewAsks() {
        StandIn s;
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.holdOnceQuiet();
        const qsizetype from = s.bridge.sent.size();
        const qint64 due = QDateTime::currentMSecsSinceEpoch() + 300;
        s.wakeAt(due);
        QTest::qWait(150);
        const QStringList early = s.bridge.sent.mid(from);
        if (QDateTime::currentMSecsSinceEpoch() < due) {
            QCOMPARE(early, QStringList());
        }
        QTRY_COMPARE(s.bridge.sent.mid(from), QStringList{"Wake"});
        QTest::qWait(300);
        QCOMPARE(s.bridge.sent.mid(from), QStringList{"Wake"});

        s.wakeAt(QDateTime::currentMSecsSinceEpoch() - 1000);
        QTRY_COMPARE(s.bridge.sent.mid(from), (QStringList{"Wake", "Wake"}));

        s.wakeAt(QDateTime::currentMSecsSinceEpoch() + 300);
        s.wakeAt(std::nullopt);
        QTest::qWait(600);
        QCOMPARE(s.bridge.sent.mid(from), (QStringList{"Wake", "Wake"}));
    }

    // Review's wake goes once for each time it asks for: a change that asks again for the time a
    // Wake has gone for, as one review sends before it has taken that Wake, sends nothing more; a
    // later time goes once due. Review is held back, and its changes stood in for, once it has gone
    // quiet.
    void aWakeGoesOnceForEachTimeReviewAsks() {
        StandIn s;
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.holdOnceQuiet();
        const qsizetype from = s.bridge.sent.size();
        const qint64 past = QDateTime::currentMSecsSinceEpoch() - 1000;
        s.wakeAt(past);
        QTRY_COMPARE(s.bridge.sent.mid(from), QStringList{"Wake"});
        s.wakeAt(past);
        QTest::qWait(300);
        QCOMPARE(s.bridge.sent.mid(from), QStringList{"Wake"});
        s.wakeAt(QDateTime::currentMSecsSinceEpoch() + 200);
        QTRY_COMPARE(s.bridge.sent.mid(from), (QStringList{"Wake", "Wake"}));
    }

    // A wake asked for later takes the place of one asked for earlier, as a newer move starts the
    // settle again: nothing goes out at the earlier time, and one Wake at the later. The earlier
    // time is checked only while the clock is still short of the later one. Review is held back,
    // and its changes stood in for, once it has gone quiet.
    void aLaterWakeTakesTheEarliersPlace() {
        StandIn s;
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.holdOnceQuiet();
        const qsizetype from = s.bridge.sent.size();
        const qint64 now = QDateTime::currentMSecsSinceEpoch();
        s.wakeAt(now + 200);
        s.wakeAt(now + 400);
        QTest::qWait(300);
        const QStringList early = s.bridge.sent.mid(from);
        if (QDateTime::currentMSecsSinceEpoch() < now + 400) {
            QCOMPARE(early, QStringList());
        }
        QTRY_COMPARE(s.bridge.sent.mid(from), QStringList{"Wake"});
        QTest::qWait(300);
        QCOMPARE(s.bridge.sent.mid(from), QStringList{"Wake"});
    }

    // No wake goes out while a greyed episode's log shows in the finding's place, where the follow
    // would open a finding not in view, as Show in Video waits there; the answer that ends the view
    // sends the wake review still asks for. Nor once the window is quitting, with nothing left to
    // show the video in. The view is the selected episode's, clicked; review is held back, and its
    // changes and answers stood in for, once the view shows.
    void noWakeGoesOutWhileAGreyedEpisodesLogShowsOrOnceQuitting() {
        StandIn s;
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.bridge.openEpisode(0);
        QTRY_VERIFY(s.bridge.showingEpisode());
        s.holdOnceQuiet();
        const qsizetype from = s.bridge.sent.size();
        const auto count = static_cast<uint64_t>(from);
        const auto past = [] { return QDateTime::currentMSecsSinceEpoch() - 1000; };
        s.wakeAt(past());
        QTest::qWait(300);
        QVERIFY(s.bridge.showingEpisode());
        QCOMPARE(s.bridge.sent.mid(from), QStringList());

        // A move at the first finding stays where it is, which review answers alone: the view ends,
        // and review's last change still asks to be woken.
        QCOMPARE(s.bridge.selected(), 0);
        s.bridge.move(-1);
        s.answerAlone(count + 1);
        QTRY_VERIFY(!s.bridge.showingEpisode());
        QTRY_COMPARE(s.bridge.sent.mid(from), (QStringList{"Move -1", "Wake"}));

        s.bridge.quit();
        s.wakeAt(past());
        QTest::qWait(300);
        QCOMPARE(s.bridge.sent.mid(from), (QStringList{"Move -1", "Wake", "Interrupt"}));
    }

    // With the video open, a move is answered alone, and the video follows once the selection has
    // rested, at the wake review asks for: the next Open is the moment of the row the move landed
    // on, as a Play there opens it.
    void aMoveWithTheVideoOpenIsFollowedOnceTheSelectionRests() {
        // Declared before the bridge, whose handler writes it, so that it outlives it.
        std::vector<Moment> opens;
        Opened o({media()});
        recordOpens(o.bridge, opens);
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        const qsizetype from = o.bridge.sent.size();
        o.bridge.play();
        QTRY_COMPARE(opens.size(), std::size_t(1));
        // What the bridge had sent by review's answer that moved the selection.
        std::optional<QStringList> answered;
        connect(&o.bridge, &SessionBridge::detailsMoved, &o.bridge, [&o, &answered, from] {
            if (!answered) {
                answered = o.bridge.sent.mid(from);
            }
        });
        o.bridge.move(1);
        QTRY_COMPARE(o.bridge.selected(), 1);
        QCOMPARE(answered.value_or(QStringList{"(no move)"}), (QStringList{"Play", "Move 1"}));
        QTRY_COMPARE(o.bridge.sent.mid(from), (QStringList{"Play", "Move 1", "Wake"}));
        QTRY_COMPARE(opens.size(), std::size_t(2));
        o.bridge.play();
        QTRY_COMPARE(opens.size(), std::size_t(3));
        QCOMPARE(momentWords(opens[1]), momentWords(opens[2]));
        QVERIFY(momentWords(opens[0]) != momentWords(opens[1]));
    }

    // Moves faster than the settle open only the moment of the row the last one lands on: a Wake
    // after the moves, and one Open after Show in Video's, of that row's moment, as a Play there
    // opens it.
    void quickMovesOpenOnlyTheLastRowsMoment() {
        // Declared before the bridge, whose handler writes it, so that it outlives it.
        std::vector<Moment> opens;
        Opened o({media()});
        recordOpens(o.bridge, opens);
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        const qsizetype from = o.bridge.sent.size();
        o.bridge.play();
        QTRY_COMPARE(opens.size(), std::size_t(1));
        o.bridge.move(1);
        o.bridge.move(-1);
        o.bridge.move(1);
        QTRY_COMPARE(opens.size(), std::size_t(2));
        untilQuiet(o.bridge);
        // More than one Wake is allowed: review takes one for a time a later move put off as
        // nothing.
        QCOMPARE(withoutWakes(o.bridge.sent.mid(from)),
                 (QStringList{"Play", "Move 1", "Move -1", "Move 1"}));
        QCOMPARE(o.bridge.sent.last(), "Wake");
        QCOMPARE(opens.size(), std::size_t(2));
        QCOMPARE(o.bridge.selected(), 1);
        o.bridge.play();
        QTRY_COMPARE(opens.size(), std::size_t(3));
        QCOMPARE(momentWords(opens[1]), momentWords(opens[2]));
    }

    // While review waits for Show in Video's check of its file, before the player has heard of an
    // Open, the video shows that it loads: once the wait has lasted the window's moment, and not
    // before; and it stops a moment after review's change that ends the wait, with no Open under
    // way. The clock starts before each change, so that the time it gives is never short of the
    // flag's own. Review is held back, and its changes stood in for, once it has gone quiet.
    void theArcShowsWhileReviewWaitsForTheFileCheck() {
        // Declared before the stand-in, whose bridge the handler below writes them from, so that
        // they outlive it.
        QElapsedTimer clock;
        qint64 changedAt = -1;
        StandIn s;
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.holdOnceQuiet();
        QSignalSpy changed(&s.bridge, &SessionBridge::videoLoadingChanged);
        connect(&s.bridge, &SessionBridge::videoLoadingChanged, this,
                [&] { changedAt = clock.elapsed(); });

        clock.start();
        s.stamping(true);
        QTRY_VERIFY_WITH_TIMEOUT(s.bridge.videoLoading(), arcShows + slack);
        QVERIFY2(changedAt >= arcShows, qPrintable(QString::number(changedAt)));
        QVERIFY(!s.player.opening());
        clock.start();
        s.stamping(false);
        QTRY_VERIFY_WITH_TIMEOUT(!s.bridge.videoLoading(), arcGoes + slack);
        QVERIFY2(changedAt >= arcGoes, qPrintable(QString::number(changedAt)));
        QCOMPARE(changed.count(), 2);
    }

    // The change that ends review's check of the file says no Space is held, as the Open it says
    // follows carries the Space as its play: until the player has that Open, the video still waits
    // and will land as the Space held while the check waited, with no change said between. Review
    // is held back, and its changes stood in for, once it has gone quiet.
    void opensPlayingKeepsTheHeldSpaceUntilThePlayerHasTheOpen_data() {
        QTest::addColumn<bool>("held");
        QTest::newRow("a Space held") << true;
        QTest::newRow("none held") << false;
    }
    void opensPlayingKeepsTheHeldSpaceUntilThePlayerHasTheOpen() {
        QFETCH(bool, held);
        StandIn s;
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.holdOnceQuiet();
        QSignalSpy summaries(&s.bridge, &SessionBridge::summaryChanged);
        QSignalSpy changed(&s.bridge, &SessionBridge::opensPlayingChanged);
        QVERIFY(!s.bridge.opensPlaying());
        const qsizetype said = held ? 1 : 0;

        s.stamping(true, false, held);
        QTRY_COMPARE(summaries.count(), 1);
        QVERIFY(s.bridge.videoWaits());
        QCOMPARE(s.bridge.opensPlaying(), held);
        QCOMPARE(changed.count(), said);

        s.stamping(false, true, false);
        QTRY_COMPARE(summaries.count(), 2);
        QVERIFY(s.bridge.videoWaits());
        QCOMPARE(s.bridge.opensPlaying(), held);
        QCOMPARE(changed.count(), said);

        s.open(held);
        QTRY_VERIFY(s.player.opening());
        QVERIFY(s.bridge.videoWaits());
        QCOMPARE(s.bridge.opensPlaying(), held);
        QCOMPARE(changed.count(), said);
    }

    // The Open that review's check sends reads whether mpv plays as the Open the player still runs
    // leaves it: while that one will land playing, so will the video, with no Space held, from the
    // check's wait through to the player's having the Open, with no change said between. Review is
    // held back, and its changes stood in for, once it has gone quiet.
    void opensPlayingCountsTheOpenThePlayerStillRuns() {
        // Before the stand-in, whose bridge stops it as it goes.
        FakeMpv mpv;
        StandIn s;
        s.player.attach(&mpv);
        s.player.ready();
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.holdOnceQuiet();
        s.keepReports();
        QSignalSpy summaries(&s.bridge, &SessionBridge::summaryChanged);
        QSignalSpy changed(&s.bridge, &SessionBridge::opensPlayingChanged);
        QVERIFY(!s.bridge.opensPlaying());

        s.open();
        QTRY_COMPARE(mpv.last(), "get path");
        mpv.answer(s.player, QStringLiteral("/m/a.mkv"));
        QCOMPARE(mpv.last(), "get pause");
        mpv.answer(s.player, false);
        QVERIFY(s.player.landsPlaying());
        QVERIFY(s.bridge.opensPlaying());
        QCOMPARE(changed.count(), 1);

        s.stamping(true);
        QTRY_COMPARE(summaries.count(), 1);
        QVERIFY(s.bridge.videoWaits());
        QVERIFY(s.bridge.opensPlaying());
        QCOMPARE(changed.count(), 1);

        s.stamping(false, true);
        QTRY_COMPARE(summaries.count(), 2);
        QVERIFY(s.bridge.opensPlaying());
        QCOMPARE(changed.count(), 1);

        s.open();
        QVERIFY(s.bridge.opensPlaying());
        QCOMPARE(changed.count(), 1);
    }

    // A Space review held for an Open still to come goes once review says neither that it waits on
    // a file's check nor that an Open follows: that Open is not coming, and one review later says
    // follows carries no Space. Review is held back, and its changes stood in for, once it has gone
    // quiet.
    void heldForOpenGoesWithAChangeThatNeitherWaitsNorSaysAnOpenFollows() {
        StandIn s;
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.holdOnceQuiet();
        QSignalSpy summaries(&s.bridge, &SessionBridge::summaryChanged);
        s.stamping(true, false, true);
        QTRY_COMPARE(summaries.count(), 1);
        QVERIFY(s.bridge.opensPlaying());
        s.stamping(false, false, false);
        s.stamping(false, true, false);
        QTRY_COMPARE(summaries.count(), 3);
        QVERIFY(s.bridge.videoWaits());
        QVERIFY(!s.bridge.opensPlaying());
    }

    // Play/Pause's word is what a click does: Play while the video is paused, or shows nothing that
    // could play, and Pause while it plays; while Show in Video waits, what a click does to how the
    // video will land: Pause while it will land playing, as with a Space review holds for it, or an
    // Open the player has that lands playing. Said once for each change of word, and not for the
    // same state again. Review is held back, and its changes stood in for, once it has gone quiet.
    void showsPlayIsWhatAClickDoes_data() {
        QTest::addColumn<bool>("paused");
        QTest::addColumn<bool>("checkWaits");
        QTest::addColumn<bool>("held");
        QTest::addColumn<bool>("openPlaying");
        QTest::addColumn<bool>("play");
        QTest::newRow("no wait, paused") << true << false << false << false << true;
        QTest::newRow("no wait, playing") << false << false << false << false << false;
        QTest::newRow("the check waits with a Space held")
            << true << true << true << false << false;
        QTest::newRow("the check waits with none, paused")
            << true << true << false << false << true;
        QTest::newRow("the player's Open landing playing")
            << true << false << false << true << false;
    }
    void showsPlayIsWhatAClickDoes() {
        QFETCH(bool, paused);
        QFETCH(bool, checkWaits);
        QFETCH(bool, held);
        QFETCH(bool, openPlaying);
        QFETCH(bool, play);
        StandIn s;
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.holdOnceQuiet();
        QVERIFY(s.bridge.videoPaused());
        QVERIFY(s.bridge.showsPlay());
        QSignalSpy summaries(&s.bridge, &SessionBridge::summaryChanged);
        QSignalSpy said(&s.bridge, &SessionBridge::showsPlayChanged);
        const qsizetype changes = play ? 0 : 1;
        for (int pass = 1; pass <= 2; ++pass) {
            s.bridge.setVideoPaused(paused);
            if (checkWaits) {
                s.stamping(true, false, held);
                QTRY_COMPARE(summaries.count(), pass);
            }
            if (openPlaying && pass == 1) {
                s.open(true);
                QTRY_VERIFY(s.player.opening());
            }
            QCOMPARE(s.bridge.showsPlay(), play);
            QCOMPARE(s.bridge.property("showsPlay").toBool(), play);
            QCOMPARE(said.count(), changes);
        }
    }

    // Review's end ends the arc, though its last change had a check of the file waiting: nothing is
    // left to answer the check, and no arc spins under the fatal end's dialog. The end is made up,
    // with review held back once it has gone quiet.
    void theArcEndsWithReview() {
        StandIn s;
        QSignalSpy fatal(&s.bridge, &SessionBridge::fatalChanged);
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.holdOnceQuiet();
        s.stamping(true);
        QTRY_VERIFY(s.bridge.videoLoading());
        emit s.bridge.eventArrived(Event(Event::kEnded{std::string("the store went away"), {}}));
        QTRY_COMPARE(fatal.count(), 1);
        QVERIFY(!s.player.opening());
        QTRY_VERIFY_WITH_TIMEOUT(!s.bridge.videoLoading(), arcGoes + slack);
    }

    // From review's check of the file into the player's Open, the arc shows as one, never gone
    // between. The change that ends the check's wait says that the Open follows; and once an Open
    // runs, a change with no check waiting and none to follow leaves the arc up, so the change
    // heard after the Open does too. Review is held back, and its changes stood in for, once it has
    // gone quiet.
    void theArcStaysUpFromTheCheckIntoTheLoad() {
        for (const bool openFirst : {false, true}) {
            const char *order =
                openFirst ? "the Open, then the change" : "the change, then the Open";
            // Before the stand-in, whose bridge stops it as it goes.
            FakeMpv mpv;
            StandIn s;
            s.player.attach(&mpv);
            s.player.ready();
            s.bridge.start();
            QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
            s.holdOnceQuiet();
            QSignalSpy changed(&s.bridge, &SessionBridge::videoLoadingChanged);
            s.stamping(true);
            QTRY_VERIFY2(s.bridge.videoLoading(), order);
            if (openFirst) {
                s.open();
                s.stamping(false);
            } else {
                s.stamping(false, true);
                s.open();
            }
            QTRY_COMPARE(mpv.last(), "get path");
            QTest::qWait(pastHiding);
            QVERIFY2(s.player.opening(), order);
            QVERIFY2(s.bridge.videoLoading(), order);
            QVERIFY2(changed.count() == 1, order);
        }
    }

    // Review's check of the file answers before the arc has shown, with the change that says the
    // Open follows, and the Open stays under way: the arc shows a moment after the press, as for
    // one wait, not a moment after the Open. The clock starts before the press, and the answer's
    // time is taken before its change is sent, so that neither time is short. Review is held back,
    // and its changes stood in for, once it has gone quiet.
    void theArcShowsAMomentAfterThePressThoughTheCheckAnswersFirst() {
        // Declared before the stand-in, whose bridge the handler below writes them from, so that
        // they outlive it; the mpv before the stand-in too, whose bridge stops it as it goes.
        QElapsedTimer clock;
        qint64 shownAt = -1;
        FakeMpv mpv;
        StandIn s;
        s.player.attach(&mpv);
        s.player.ready();
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.holdOnceQuiet();
        QSignalSpy changed(&s.bridge, &SessionBridge::videoLoadingChanged);
        connect(&s.bridge, &SessionBridge::videoLoadingChanged, this,
                [&] { shownAt = clock.elapsed(); });

        clock.start();
        s.stamping(true);
        QTest::qWait(checkAnswers);
        const qint64 answeredAt = clock.elapsed();
        QVERIFY2(!s.bridge.videoLoading(), qPrintable(QString("loading at %1 ms").arg(answeredAt)));
        s.stamping(false, true);
        s.open();
        QTRY_VERIFY_WITH_TIMEOUT(s.bridge.videoLoading(), arcShows + slack);
        QVERIFY(s.player.opening());
        QVERIFY2(shownAt >= arcShows, qPrintable(QString::number(shownAt)));
        QVERIFY2(shownAt - answeredAt < arcShows,
                 qPrintable(QString("shown %1 ms, answered %2 ms").arg(shownAt).arg(answeredAt)));
        QCOMPARE(changed.count(), 1);
    }

    // The same, but the change that ends the check's wait does not say that an Open follows: the
    // wait ends there, and the Open after it waits a moment of its own, the arc shown a moment
    // after the Open and not after the press. Review's word that the Open follows is what carries
    // the press's wait into it. The answer's time is taken before its change is sent, so that the
    // time from it is never short of the flag's own.
    void anOpenNotSaidToFollowWaitsAMomentOfItsOwn() {
        // Declared before the stand-in, as above.
        QElapsedTimer clock;
        qint64 shownAt = -1;
        FakeMpv mpv;
        StandIn s;
        s.player.attach(&mpv);
        s.player.ready();
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.holdOnceQuiet();
        QSignalSpy changed(&s.bridge, &SessionBridge::videoLoadingChanged);
        connect(&s.bridge, &SessionBridge::videoLoadingChanged, this,
                [&] { shownAt = clock.elapsed(); });

        clock.start();
        s.stamping(true);
        QTest::qWait(checkAnswers);
        const qint64 answeredAt = clock.elapsed();
        QVERIFY2(!s.bridge.videoLoading(), qPrintable(QString("loading at %1 ms").arg(answeredAt)));
        s.stamping(false);
        s.open();
        QTRY_VERIFY_WITH_TIMEOUT(s.bridge.videoLoading(), arcShows + slack);
        QVERIFY(s.player.opening());
        QVERIFY2(shownAt - answeredAt >= arcShows,
                 qPrintable(QString("shown %1 ms, answered %2 ms").arg(shownAt).arg(answeredAt)));
        QCOMPARE(changed.count(), 1);
    }

    // The change that said an Open follows is used up by the Open: once the player has it and
    // finishes it, with no change of review's after, the arc goes, though the change's flag is
    // still the last the bridge heard. Review is held back, and its changes stood in for, once it
    // has gone quiet.
    void theArcGoesWhenTheOpenItWasToldOfFinishes() {
        FakeMpv mpv;
        StandIn s;
        s.player.attach(&mpv);
        s.player.ready();
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.holdOnceQuiet();
        s.stamping(true);
        QTRY_VERIFY_WITH_TIMEOUT(s.bridge.videoLoading(), arcShows + slack);
        // The player's report would make real review answer with a change of its own, which ends
        // the flag's use; the case is that none comes.
        QObject::disconnect(&s.player, &PlayerPort::reported, &s.bridge, nullptr);
        s.stamping(false, true);
        s.open();
        QTRY_COMPARE(mpv.last(), "get path");
        QVERIFY(s.bridge.videoLoading());
        mpv.answer(s.player, {}, "property unavailable");
        mpv.answer(s.player);
        s.player.restarted();
        QTRY_VERIFY(!s.player.opening());
        QTRY_VERIFY_WITH_TIMEOUT(!s.bridge.videoLoading(), arcGoes + slack);
    }

    // A quit under a question, here `Recheck`'s: review ends at once, as no job runs, where a
    // `Quit` would only let the question go and the window would wait out the give-up.
    void quittingUnderAQuestionEndsReviewAtOnce() {
        Opened o({media()});
        QSignalSpy finished(&o.bridge, &SessionBridge::finished);
        bool asked = false;
        connect(&o.bridge, &SessionBridge::eventArrived, &o.bridge, [&asked](const Event &e) {
            if (const auto *change = std::get_if<Event::kChanged>(&e.get_variant())) {
                asked = change->summary.question.has_value();
            }
        });
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        o.bridge.send(Action(Action::kShowPane{Pane::kFiles}));
        o.bridge.send(Action(Action::kSelectFile{media() + "/typos - E01.mkv"}));
        o.bridge.send(Action(Action::kRecheck{}));
        QTRY_VERIFY(asked);
        o.bridge.quit();
        QTRY_COMPARE(finished.count(), 1);
        QCOMPARE(finished[0][0].toInt(), 0);
        QCOMPARE(o.out.str(), "media: 0 accepted, 0 rejected, 4 pending\n");
        QCOMPARE(o.err.str(), "");
    }

    // A close that throws: the pump is let go of, not joined, and what it reads after, close's
    // end here, reaches nothing of the bridge, which could be gone by then.
    void whatThePumpReadsAfterACloseThatThrewReachesNothing() {
        std::ostringstream out;
        std::ostringstream err;
        PlayerPort player{std::chrono::milliseconds(100)};
        ThrowingClose bridge({media()}, player, out, err, std::chrono::seconds(1));
        QSignalSpy fatal(&bridge, &SessionBridge::fatalChanged);
        bridge.start();
        QTRY_COMPARE(bridge.findings()->rowCount(), 2);
        QSignalSpy arrived(&bridge, &SessionBridge::eventArrived);
        // Out of step: review is let go of, as a failure lets it go.
        emit bridge.eventArrived(
            Event(Event::kChanged{Splice{3, 1, {}}, Summary{}, {}, {}, {}, {}}));
        QTRY_COMPARE(fatal.count(), 1);
        QCOMPARE(bridge.fatal(), "the list is out of step with review");
        // The stream ended now: given the time its end takes to come, it does not, and the made-up
        // change is all that arrived.
        QVERIFY(bridge.unclosed);
        bridge.unclosed->close();
        QTest::qWait(500);
        QCOMPARE(arrived.count(), 1);
    }

    // The episode marked in the sidebar is the selected finding's, as the selection moves from
    // one episode's finding to another's; and a move sends no file selection of its own, which
    // would let a decision's message go as the selection crossed into the next episode.
    void theEpisodeMarkedFollowsTheFindingAndAMoveSelectsNoFile() {
        Opened o({media()});
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        o.bridge.toggle();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 4);
        QCOMPARE(current(o.bridge), QStringList{"E01"});
        o.bridge.move(2);
        QTRY_COMPARE(o.bridge.selected(), 2);
        QCOMPARE(current(o.bridge), QStringList{"E02"});
        o.bridge.move(-1);
        QTRY_COMPARE(current(o.bridge), QStringList{"E01"});
        // The accept moves on into E02: its message stays, and E02 is marked.
        o.bridge.accept();
        QTRY_COMPARE(o.bridge.selected(), 2);
        QCOMPARE(o.bridge.statusLine(), "Accepted 1 finding");
        QCOMPARE(current(o.bridge), QStringList{"E02"});
        o.bridge.undo();
        QTRY_COMPARE(decision(o.bridge, 1), "To review");
        QCOMPARE(o.bridge.sent,
                 (QStringList{"SetFollowing on", "Toggle", "Move 2", "Move -1", "Accept", "Undo"}));
    }

    // A click on an episode selects its file, then its first finding, whose row of several here
    // is both episodes': the episode clicked is marked, and what the check said of it shows,
    // beside that row and not beside a finding of the other episode alone, where that one is
    // marked. The first episode is the one selected as the view opens, beside the first row.
    void aClickOnAnEpisodeSelectsItThenItsFirstFinding() {
        Opened o({media()});
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        QCOMPARE(o.bridge.episodeName(), "E01");
        o.bridge.toggle();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 4);
        o.bridge.move(3);
        QTRY_COMPARE(o.bridge.selected(), 3);
        QCOMPARE(current(o.bridge), QStringList{"E01"});
        o.bridge.openEpisode(1);
        QTRY_COMPARE(o.bridge.selected(), 0);
        QCOMPARE(o.bridge.episodeName(), "E02");
        QCOMPARE(o.bridge.episodeLog(), QStringList{"4 lines, 2 findings"} +
                                            QStringList{"    track 0 English Full: cues"});
        // The row is E01's and E02's: the episode clicked stays marked.
        QCOMPARE(current(o.bridge), QStringList{"E02"});
        o.bridge.move(1);
        QTRY_COMPARE(o.bridge.selected(), 1);
        QCOMPARE(o.bridge.episodeName(), "");
        QCOMPARE(o.bridge.episodeLog(), QStringList());
        QCOMPARE(current(o.bridge), QStringList{"E01"});
        o.bridge.move(1);
        QTRY_COMPARE(o.bridge.episodeName(), "E02");
        QCOMPARE(current(o.bridge), QStringList{"E02"});
        o.bridge.openEpisode(2);
        o.bridge.openEpisode(-1);
        QCOMPARE(o.bridge.sent,
                 (QStringList{"SetFollowing on", "Toggle", "Move 3",
                              "SelectFile " + QString::fromStdString(media()) + "/typos - E02.mkv",
                              "ShowFileFindings", "Move 1", "Move 1"}));
    }

    // As a view opens, review's file is its first episode's. A click on that episode when the check
    // found nothing in it names that file again, which changes nothing of review's but its count:
    // what the check said of it shows with review's answer, the episode marked, and is scrolled to
    // again with a second click's. It goes once another finding is selected.
    void aClickOnTheSelectedEpisodeWithNoFindingsShowsItsLogWithReviewsAnswer() {
        Opened o({clean(), media()});
        QSignalSpy shown(&o.bridge, &SessionBridge::episodeShown);
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        EpisodeOrder *files = o.bridge.episodes();
        const QString label = files->data(files->index(0, 0), EpisodesModel::LabelRole).toString();
        QVERIFY(files->data(files->index(0, 0), EpisodesModel::NoFindingsRole).toBool());
        QCOMPARE(o.bridge.episodeName(), QString());
        QCOMPARE(current(o.bridge), QStringList{"E01"});

        o.bridge.openEpisode(0);
        const QString file = QString::fromStdString(clean()) + "/typos.mkv";
        QCOMPARE(o.bridge.sent, (QStringList{"SetFollowing on", "SelectFile " + file}));
        QCOMPARE(o.bridge.episodeName(), QString());
        QTRY_COMPARE(o.bridge.episodeName(), label);
        QVERIFY(!o.bridge.episodeLog().isEmpty());
        QCOMPARE(current(o.bridge), QStringList{label});
        QCOMPARE(shown.count(), 1);
        o.bridge.openEpisode(0);
        QTRY_COMPARE(shown.count(), 2);
        QCOMPARE(o.bridge.episodeName(), label);

        o.bridge.move(1);
        QTRY_COMPARE(o.bridge.selected(), 1);
        QCOMPARE(o.bridge.episodeName(), QString());
        QCOMPARE(o.bridge.episodeLog(), QStringList());
        QCOMPARE(current(o.bridge), QStringList{"E01"});
        QCOMPARE(shown.count(), 2);
        QCOMPARE(o.bridge.sent, (QStringList{"SetFollowing on", "SelectFile " + file,
                                             "SelectFile " + file, "Move 1"}));
    }

    // On a greyed episode's view, here the selected episode's, clicked, Play/Pause waits while no
    // video is open, and sends nothing: a press would open the finding review still has selected,
    // which is not in view, as Show in Video would. With a video open it pauses and plays it. Off
    // the view it acts with no video open, which opens one. Review is held back, and its changes
    // stood in for, once the view shows.
    void playPauseWaitsOnAGreyedEpisodeWithNoVideo() {
        StandIn s;
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        QVERIFY(s.bridge.canPlayPause());
        s.bridge.openEpisode(0);
        QTRY_VERIFY(s.bridge.showingEpisode());
        QVERIFY(!s.bridge.canPlayPause());
        QVERIFY(!s.bridge.property("canPlayPause").toBool());
        const qsizetype from = s.bridge.sent.size();
        s.bridge.pause();
        QCOMPARE(s.bridge.sent.size(), from);

        s.holdOnceQuiet();
        const auto count = static_cast<uint64_t>(s.bridge.sent.size());
        QSignalSpy changed(&s.bridge, &SessionBridge::summaryChanged);
        s.videoOpen(true);
        QTRY_COMPARE(changed.count(), 1);
        QVERIFY(s.bridge.showingEpisode());
        QVERIFY(s.bridge.canPlayPause());
        s.bridge.pause();
        QCOMPARE(s.bridge.sent.mid(from), QStringList{"PlayPause Play, may not open"});

        // The answer to it, with another file selected, as a move away leaves it, and no video
        // open: the view ends.
        QVERIFY(s.last && s.last->summary.file_selected && s.last->summary.selected);
        QVERIFY(!s.last->summary.video_open);
        const uint64_t other = *s.last->summary.file_selected == 0 ? 1 : 0;
        s.answer(count + 1, other, *s.last->summary.selected);
        QTRY_COMPARE(changed.count(), 2);
        QVERIFY(!s.bridge.showingEpisode());
        QVERIFY(s.bridge.canPlayPause());
        s.bridge.pause();
        QCOMPARE(s.bridge.sent.mid(from),
                 (QStringList{"PlayPause Play, may not open", "PlayPause Play"}));
    }

    // A press of Play/Pause tells review the word the button shows, Play or Pause, and whether it
    // may open a finding: not on a greyed episode's view, where it acts only with a video open, and
    // with none sends nothing. Review is held back, and its changes stood in for, once the view
    // shows.
    void aPlayPausePressCarriesTheWordShownAndWhetherItMayOpen() {
        StandIn s;
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.bridge.openEpisode(0);
        QTRY_VERIFY(s.bridge.showingEpisode());
        s.holdOnceQuiet();
        const qsizetype from = s.bridge.sent.size();
        const auto count = static_cast<uint64_t>(from);
        QVERIFY(!s.bridge.canPlayPause());
        s.bridge.pause();
        QCOMPARE(s.bridge.sent.mid(from), QStringList());

        QSignalSpy changed(&s.bridge, &SessionBridge::summaryChanged);
        s.videoOpen(true);
        QTRY_COMPARE(changed.count(), 1);
        QVERIFY(s.bridge.showingEpisode());
        s.bridge.setVideoPaused(false);
        s.bridge.pause();
        QCOMPARE(s.bridge.sent.mid(from), QStringList{"PlayPause Pause, may not open"});

        // The answer to it, with another file selected, as a move away leaves it: off the view, a
        // press may open.
        QVERIFY(s.last && s.last->summary.file_selected && s.last->summary.selected);
        const uint64_t other = *s.last->summary.file_selected == 0 ? 1 : 0;
        s.answer(count + 1, other, *s.last->summary.selected);
        QTRY_COMPARE(changed.count(), 2);
        QVERIFY(!s.bridge.showingEpisode());
        s.bridge.setVideoPaused(true);
        s.bridge.pause();
        s.bridge.setVideoPaused(false);
        s.bridge.pause();
        QCOMPARE(s.bridge.sent.mid(from), (QStringList{"PlayPause Pause, may not open",
                                                       "PlayPause Play", "PlayPause Pause"}));
    }

    // A Play/Pause press on a greyed episode's view, with a video open, ends the view at review's
    // answer when review then has the video's row selected: the row the press moved to, or with no
    // move the row review kept. With no row of the video's in the list, the answer leaves the view,
    // and the next action that ends it still ends it. Review is held back, and its changes stood
    // in for, once the view shows.
    void aPressOnAGreyedEpisodesLogEndsItOnTheVideosRow() {
        StandIn s;
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.bridge.openEpisode(0);
        QTRY_VERIFY(s.bridge.showingEpisode());
        s.holdOnceQuiet();
        QVERIFY(s.last && s.last->summary.file_selected == std::optional<uint64_t>(0));
        QCOMPARE(s.bridge.selected(), 0);
        auto count = static_cast<uint64_t>(s.bridge.sent.size());
        QSignalSpy changed(&s.bridge, &SessionBridge::summaryChanged);
        // Review's change that answers the action counted `at`, the greyed episode's file and the
        // entry at `row` selected, once the bridge has taken it.
        const auto answer = [&s, &changed](uint64_t at, uint64_t row) {
            const qsizetype before = changed.count();
            s.answer(at, 0, row);
            return QTest::qWaitFor([&changed, before] { return changed.count() > before; });
        };
        const QString press = "PlayPause Play, may not open";

        // The video opened for the row review did not keep: the press's answer selects that row.
        s.last->summary.video_open = true;
        s.last->summary.video_row = 1;
        QVERIFY(answer(count, 0));
        QVERIFY(s.bridge.showingEpisode());
        s.bridge.pause();
        QCOMPARE(s.bridge.sent.last(), press);
        QVERIFY(answer(++count, 1));
        QVERIFY(!s.bridge.showingEpisode());

        // The video's row the one review kept: the answer moves nothing, and ends the view.
        s.bridge.openEpisode(0);
        QVERIFY(answer(++count, 1));
        QVERIFY(s.bridge.showingEpisode());
        s.bridge.pause();
        QCOMPARE(s.bridge.sent.last(), press);
        QVERIFY(answer(++count, 1));
        QVERIFY(!s.bridge.showingEpisode());

        // No row of the video's in the list: the answer leaves the view, which a move then ends.
        s.last->summary.video_row.reset();
        s.bridge.openEpisode(0);
        QVERIFY(answer(++count, 1));
        QVERIFY(s.bridge.showingEpisode());
        s.bridge.pause();
        QCOMPARE(s.bridge.sent.last(), press);
        QVERIFY(answer(++count, 1));
        QVERIFY(s.bridge.showingEpisode());
        s.bridge.move(1);
        QVERIFY(answer(++count, 1));
        QVERIFY(!s.bridge.showingEpisode());
    }

    // A press on a greyed episode's view sent before review has answered a click on another greyed
    // episode leaves that click's change be: the click's answer shows its episode, and the press's
    // then leaves it, or, selecting the video's row, another finding than the one review kept, ends
    // it. Review is held back, and its changes stood in for; the second greyed episode is made up.
    void aPressBeforeAGreyedClicksAnswerLeavesTheClickItsEpisode() {
        StandIn s;
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.holdOnceQuiet();
        QVERIFY(s.first && s.first->files && !s.first->files->inserted.empty());
        QVERIFY(s.last->summary.file_selected == std::optional<uint64_t>(0));
        QCOMPARE(s.bridge.selected(), 0);
        const QString label = QString::fromStdString(s.first->files->inserted[0].label);
        FileView other = s.first->files->inserted[0];
        other.path = clean() + "/other.mkv";
        other.label = "Other";
        const auto count = static_cast<uint64_t>(s.bridge.sent.size());
        QSignalSpy changed(&s.bridge, &SessionBridge::summaryChanged);
        // Review's change that answers the action counted `at`, with the file at `file` and the
        // entry at `row` selected, and with `files` and `logs`, once the bridge has taken it.
        const auto answer = [&s, &changed](uint64_t at, uint64_t file, uint64_t row,
                                           std::optional<FilesSplice> files = std::nullopt,
                                           std::optional<LogsNow> logs = std::nullopt) {
            const qsizetype before = changed.count();
            s.answer(at, file, row, std::move(files), std::move(logs));
            return QTest::qWaitFor([&changed, before] { return changed.count() > before; });
        };
        const QString press = "PlayPause Play, may not open";
        // The made-up episode after the first, and a video open, opened for no row the list shows;
        // then the first greyed episode's view.
        s.last->summary.video_open = true;
        QVERIFY(answer(count, 0, 0, FilesSplice{1, 0, {other}}));
        QCOMPARE(s.bridge.episodes()->rowCount(), 4);
        s.bridge.openEpisode(0);
        QVERIFY(answer(count + 1, 0, 0));
        QVERIFY(s.bridge.showingEpisode());
        QCOMPARE(s.bridge.episodeName(), label);

        // No row of the video's: the press's answer, which moves nothing, leaves the click's
        // episode shown.
        s.bridge.openEpisode(1);
        s.bridge.pause();
        QCOMPARE(s.bridge.sent.last(), press);
        QVERIFY(answer(count + 2, 1, 0, std::nullopt, LogsNow{FileLogs{{"Other's log"}, {}}}));
        QVERIFY(s.bridge.showingEpisode());
        QCOMPARE(s.bridge.episodeName(), "Other");
        QVERIFY(answer(count + 3, 1, 0));
        QVERIFY(s.bridge.showingEpisode());
        QCOMPARE(s.bridge.episodeName(), "Other");
        QCOMPARE(s.bridge.episodeLog(), QStringList{"Other's log"});

        // The video opened for the second row: the click's answer shows its episode, and the
        // press's, which selects that row, ends the view there.
        s.last->summary.video_row = 1;
        s.bridge.openEpisode(0);
        s.bridge.pause();
        QCOMPARE(s.bridge.sent.last(), press);
        QVERIFY(answer(count + 4, 0, 0, std::nullopt, LogsNow{FileLogs{{"Its log"}, {}}}));
        QVERIFY(s.bridge.showingEpisode());
        QCOMPARE(s.bridge.episodeName(), label);
        QCOMPARE(s.bridge.episodeLog(), QStringList{"Its log"});
        QVERIFY(answer(count + 5, 0, 1));
        QVERIFY(!s.bridge.showingEpisode());
        QCOMPARE(s.bridge.selected(), 1);
    }

    // On real review, the video open for the first row and the second selected, a press on a greyed
    // episode's view selects the first row again, where the view ends, and plays or pauses the
    // video. Following is off, so that the move to the second row opens nothing.
    void aPressOnAGreyedEpisodesLogSelectsTheVideosRowAndPlays() {
        // Before the bridge, which stops it as it goes.
        FakeMpv mpv;
        Opened o({clean(), media()});
        o.player.attach(&mpv);
        o.player.ready();
        o.bridge.setFollowing(false);
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        o.bridge.play();
        QTRY_COMPARE(mpv.last(), "get path");
        mpv.answer(o.player, {}, "property unavailable");
        QCOMPARE(mpv.last(), "set pause yes");
        mpv.answer(o.player);
        QVERIFY2(mpv.last().startsWith("loadfile "), qPrintable(mpv.last()));
        mpv.answer(o.player);
        o.player.restarted();
        QTRY_COMPARE(o.bridge.statusLine(), "Showing it, paused");
        o.bridge.move(1);
        QTRY_COMPARE(o.bridge.selected(), 1);
        o.bridge.openEpisode(0);
        QTRY_VERIFY(o.bridge.showingEpisode());

        const std::size_t before = mpv.requests.size();
        o.bridge.pause();
        QTRY_VERIFY(mpv.requests.size() > before);
        QCOMPARE(mpv.last(), "get time-pos");
        mpv.answer(o.player, 2.0);
        QCOMPARE(mpv.last(), "cycle pause");
        mpv.answer(o.player);
        o.player.restarted();
        o.player.moved();
        QCOMPARE(mpv.last(), "get pause");
        mpv.answer(o.player, true);
        mpv.answer(o.player, 2.5);
        QTRY_VERIFY(!o.bridge.showingEpisode());
        QCOMPARE(o.bridge.selected(), 0);
    }

    // A click on an episode the check found nothing in, here from another episode's file, shows its
    // view with review's answer to the click; a move ends it with its own.
    void showingEpisodeFollowsAClickOnAGreyedEpisode() {
        Opened o({clean(), media()});
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        QVERIFY(!o.bridge.showingEpisode());
        o.bridge.openEpisode(1);
        QTRY_COMPARE(o.bridge.episodeName(), "E01");
        QVERIFY(!o.bridge.showingEpisode());
        o.bridge.openEpisode(0);
        QVERIFY(!o.bridge.showingEpisode());
        QTRY_VERIFY(o.bridge.showingEpisode());
        QVERIFY(o.bridge.property("showingEpisode").toBool());
        o.bridge.move(1);
        QTRY_COMPARE(o.bridge.selected(), 1);
        QVERIFY(!o.bridge.showingEpisode());
    }

    // A click on another row while a greyed episode's view shows ends the view with review's
    // answer to its select, the change that carries the select's count, and nothing is said before
    // it: the panel goes from the log straight to the finding clicked, with no moment of the
    // finding review still had selected.
    void theViewEndsAtTheAnswerToTheActionThatEndsIt() {
        // Declared before the bridge, which the handler below writes it from, so that it outlives
        // it.
        QList<std::tuple<uint64_t, bool, int, qsizetype>> seen;
        Opened o({clean(), media()});
        QSignalSpy changed(&o.bridge, &SessionBridge::summaryChanged);
        // Each change once applied: its count, what the bridge then shows, and how often the bridge
        // has said so.
        connect(&o.bridge, &SessionBridge::eventArrived, &o.bridge, [&](const Event &e) {
            if (const auto *change = std::get_if<Event::kChanged>(&e.get_variant())) {
                seen << std::tuple{change->summary.answered, o.bridge.showingEpisode(),
                                   o.bridge.selected(), changed.count()};
            }
        });
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        o.bridge.openEpisode(0);
        QTRY_VERIFY(o.bridge.showingEpisode());
        QCOMPARE(o.bridge.selected(), 0);

        seen.clear();
        changed.clear();
        o.bridge.select(1);
        QVERIFY2(o.bridge.sent.last().startsWith("Select row "), qPrintable(o.bridge.sent.last()));
        // Each action the bridge sent counts, the select last.
        const auto select = static_cast<uint64_t>(o.bridge.sent.size());
        QVERIFY(o.bridge.showingEpisode());
        QCOMPARE(changed.count(), 0);
        QTRY_VERIFY(!seen.isEmpty());
        QCOMPARE(seen.first(), (std::tuple<uint64_t, bool, int, qsizetype>{select, false, 1, 1}));
        QCOMPARE(o.bridge.episodeName(), QString());
        QCOMPARE(current(o.bridge), QStringList{"E01"});
    }

    // A move on at the last finding moves nothing in review, and still ends the view, with review's
    // answer, which comes alone as nothing else changed: the finding is back, and its episode
    // marked again.
    void aNoOpActionStillEndsTheView() {
        Opened o({clean(), media()});
        QList<uint64_t> alone;
        connect(&o.bridge, &SessionBridge::eventArrived, &o.bridge, [&alone](const Event &e) {
            if (const auto *answer = std::get_if<Event::kAnswered>(&e.get_variant())) {
                alone << answer->answered;
            }
        });
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        o.bridge.move(1);
        QTRY_COMPARE(o.bridge.selected(), 1);
        o.bridge.openEpisode(0);
        QTRY_VERIFY(o.bridge.showingEpisode());
        alone.clear();
        o.bridge.move(1);
        QVERIFY(o.bridge.showingEpisode());
        QTRY_VERIFY(!o.bridge.showingEpisode());
        QTRY_COMPARE(alone, QList<uint64_t>{static_cast<uint64_t>(o.bridge.sent.size())});
        QCOMPARE(o.bridge.selected(), 1);
        QCOMPARE(o.bridge.episodeName(), QString());
        QCOMPARE(current(o.bridge), QStringList{"E01"});
    }

    // A select of the entry already selected moves nothing in review, and still ends the view, with
    // review's answer, which changes nothing else: the finding's episode is marked again, and no
    // log shows, as the file review has selected is still the one clicked.
    void selectingTheRowAlreadySelectedEndsTheEpisodesView() {
        Opened o({clean(), media()});
        QSignalSpy changed(&o.bridge, &SessionBridge::summaryChanged);
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        o.bridge.openEpisode(1);
        QTRY_COMPARE(o.bridge.episodeName(), "E01");
        o.bridge.openEpisode(0);
        QTRY_VERIFY(o.bridge.showingEpisode());
        const QString label = o.bridge.episodeName();
        QCOMPARE(current(o.bridge), QStringList{label});

        const qsizetype from = o.bridge.sent.size();
        changed.clear();
        o.bridge.select(o.bridge.selected());
        const QStringList sent = o.bridge.sent.mid(from);
        QVERIFY2(sent.size() == 1 && sent.first().startsWith("Select row "),
                 qPrintable(sent.join(" | ")));
        QCOMPARE(changed.count(), 0);
        QVERIFY(o.bridge.showingEpisode());
        QTRY_COMPARE(changed.count(), 1);
        QVERIFY(!o.bridge.showingEpisode());
        QCOMPARE(o.bridge.episodeName(), QString());
        QCOMPARE(o.bridge.episodeLog(), QStringList());
        QCOMPARE(current(o.bridge), QStringList{"E01"});
        QCOMPARE(o.bridge.selected(), 0);
    }

    // An undo can leave the selection where it is, and with no decision to take back review only
    // says so: the view ends with that answer.
    void undoEndsTheEpisodesView() {
        Opened o({clean(), media()});
        QSignalSpy changed(&o.bridge, &SessionBridge::summaryChanged);
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        o.bridge.openEpisode(1);
        QTRY_COMPARE(o.bridge.episodeName(), "E01");
        o.bridge.openEpisode(0);
        QTRY_VERIFY(o.bridge.showingEpisode());

        const qsizetype from = o.bridge.sent.size();
        changed.clear();
        o.bridge.undo();
        QCOMPARE(o.bridge.sent.mid(from), QStringList{"Undo"});
        QCOMPARE(changed.count(), 0);
        QVERIFY(o.bridge.showingEpisode());
        QTRY_COMPARE(o.bridge.statusLine(), "Nothing to undo");
        QVERIFY(!o.bridge.showingEpisode());
        QCOMPARE(o.bridge.episodeName(), QString());
        QCOMPARE(current(o.bridge), QStringList{"E01"});
        QCOMPARE(o.bridge.selected(), 0);
    }

    // Undo on a greyed episode's view ends it at the change that carries Undo's message, which
    // selects the row it took back: never at Undo's first answer, which a save follows and which
    // still has the finding review kept selected, so that finding never shows between the log and
    // the row.
    void undoOnAGreyedEpisodesLogEndsItOnTheRowItTookBack() {
        // Declared before the bridge, which the handler below writes it from, so that it outlives
        // it.
        QList<std::tuple<bool, int, QString>> seen;
        Opened o({clean(), media()});
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        o.bridge.accept();
        QTRY_COMPARE(o.bridge.statusLine(), "Accepted 2 findings");
        QCOMPARE(o.bridge.selected(), 1);
        o.bridge.openEpisode(0);
        QTRY_VERIFY(o.bridge.showingEpisode());
        connect(&o.bridge, &SessionBridge::summaryChanged, &o.bridge, [&] {
            seen << std::tuple{o.bridge.showingEpisode(), o.bridge.selected(),
                               o.bridge.statusLine()};
        });

        o.bridge.undo();
        QTRY_VERIFY(!o.bridge.showingEpisode());
        for (const auto &[showing, selected, line] : seen) {
            QVERIFY2(showing || selected != 1,
                     qPrintable("the view ended on the second row, the line \"" + line + "\""));
        }
        QCOMPARE(seen.last(),
                 (std::tuple<bool, int, QString>{false, 0, "Undone: 2 findings in E01, E02"}));
        QCOMPARE(decision(o.bridge, 0), "To review");
    }

    // A change that says a save follows it is not the answer that changes a greyed episode's view,
    // though its count reaches the action's: the save's answer, the next change, is. Review is held
    // back, and its changes stood in for, once the view shows.
    void aViewChangeWaitsOutAChangeThatSaysASaveFollows() {
        StandIn s;
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.bridge.openEpisode(0);
        QTRY_VERIFY(s.bridge.showingEpisode());
        s.holdOnceQuiet();
        QVERIFY(s.last && s.last->summary.file_selected && s.last->summary.selected);
        const uint64_t file = *s.last->summary.file_selected;
        const uint64_t selected = *s.last->summary.selected;
        const auto count = static_cast<uint64_t>(s.bridge.sent.size());
        QSignalSpy changed(&s.bridge, &SessionBridge::summaryChanged);

        s.bridge.undo();
        s.last->summary.saving = true;
        s.answer(count + 1, file, selected);
        QTRY_COMPARE(changed.count(), 1);
        QVERIFY(s.bridge.showingEpisode());
        s.last->summary.saving = false;
        s.answer(count + 1, file, selected);
        QTRY_COMPARE(changed.count(), 2);
        QVERIFY(!s.bridge.showingEpisode());
    }

    // A move, or a step to another episode, that review cannot make changes nothing there but its
    // count, and still ends a greyed episode's view, with review's answer: the move on at the last
    // finding; the step to the next episode, which goes nowhere either; and here the step back,
    // which finds no other episode before it. Review answers the last two with a refusal.
    void everyMoveEndsTheEpisodesView() {
        Opened o({clean(), media()});
        QSignalSpy changed(&o.bridge, &SessionBridge::summaryChanged);
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        o.bridge.move(1);
        QTRY_COMPARE(o.bridge.selected(), 1);
        const std::vector<std::tuple<QString, std::function<void()>, QString>> moves = {
            {"Move 1", [&o] { o.bridge.move(1); }, QString()},
            {"NextFile", [&o] { o.bridge.nextEpisode(); }, "This is the last episode"},
            {"PreviousFile", [&o] { o.bridge.previousEpisode(); }, "This is the first episode"},
        };
        for (const auto &[action, call, said] : moves) {
            // Review's file is still the one with no findings: the view shows with the click's
            // answer, which lets the last refusal go.
            o.bridge.openEpisode(0);
            QTRY_VERIFY2(o.bridge.showingEpisode(), qPrintable(action));
            QCOMPARE(o.bridge.statusLine(), QString());
            const qsizetype from = o.bridge.sent.size();
            changed.clear();
            call();
            QCOMPARE(o.bridge.sent.mid(from), QStringList{action});
            QCOMPARE(changed.count(), 0);
            QVERIFY2(o.bridge.showingEpisode(), qPrintable(action));
            QTRY_VERIFY2(!o.bridge.showingEpisode(), qPrintable(action));
            QCOMPARE(changed.count(), 1);
            QCOMPARE(o.bridge.statusLine(), said);
            QCOMPARE(o.bridge.episodeName(), QString());
            QCOMPARE(current(o.bridge), QStringList{"E01"});
            QCOMPARE(o.bridge.selected(), 1);
        }
    }

    // A click on a greyed episode while review has yet to answer an ask that ends the view takes
    // that end's place: the view stays through the ask's answer, though it selects another
    // finding, and shows again with the click's, scrolled to.
    void aGreyedClickCancelsAPendingEnd() {
        // Declared before the bridge, which the handler below writes it from, so that it outlives
        // it.
        QList<bool> seen;
        Opened o({clean(), media()});
        QSignalSpy shown(&o.bridge, &SessionBridge::episodeShown);
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        o.bridge.openEpisode(0);
        QTRY_COMPARE(shown.count(), 1);
        QVERIFY(o.bridge.showingEpisode());
        connect(&o.bridge, &SessionBridge::summaryChanged, &o.bridge,
                [&] { seen << o.bridge.showingEpisode(); });

        o.bridge.move(1);
        o.bridge.openEpisode(0);
        QVERIFY(o.bridge.showingEpisode());
        QTRY_COMPARE(shown.count(), 2);
        QCOMPARE(o.bridge.selected(), 1);
        QCOMPARE(seen, (QList<bool>{true, true}));
        QVERIFY(o.bridge.showingEpisode());
    }

    // A click on a greyed episode that review has yet to take: a change answering an action sent
    // before it, which selects another finding, leaves it be, and its episode shows once review
    // answers the click's `SelectFile`. Review is held back, and its changes stood in for, once
    // E01's file is selected, so that the click changes review's file.
    void aStaleChangeDoesNotEndANewerClicksView() {
        StandIn s;
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.bridge.openEpisode(1);
        QTRY_COMPARE(s.bridge.episodeName(), "E01");
        s.holdOnceQuiet();
        const auto count = static_cast<uint64_t>(s.bridge.sent.size());
        QVERIFY(s.last && s.last->summary.answered == count);
        EpisodeOrder *files = s.bridge.episodes();
        const QString label = files->data(files->index(0, 0), EpisodesModel::LabelRole).toString();

        s.bridge.cycleFilter();
        s.bridge.openEpisode(0);
        QCOMPARE(s.bridge.sent.size(), qsizetype(count + 2));
        // The filter's answer, which selects the second row.
        s.answer(count + 1, 1, 1);
        QTRY_COMPARE(s.bridge.selected(), 1);
        QVERIFY(!s.bridge.showingEpisode());
        // The click's.
        s.answer(count + 2, 0, 1, std::nullopt, LogsNow{FileLogs{{"Its log"}, {}}});
        QTRY_VERIFY(s.bridge.showingEpisode());
        QCOMPARE(s.bridge.episodeName(), label);
        QCOMPARE(s.bridge.episodeLog(), QStringList{"Its log"});
        QCOMPARE(current(s.bridge), QStringList{label});
        QCOMPARE(s.bridge.selected(), 1);
    }

    // A click's answer that leaves another file selected shows no log, then or with a later change
    // of review's that has the clicked file selected after all: the view shows what review's answer
    // to the click has. That answer comes alone, as nothing else changed, so nothing is said for
    // it: the later change, said once, is taken after it.
    void aClickAnsweredWithAnotherFileShowsNothing() {
        StandIn s;
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.bridge.openEpisode(1);
        QTRY_COMPARE(s.bridge.episodeName(), "E01");
        s.holdOnceQuiet();
        const auto count = static_cast<uint64_t>(s.bridge.sent.size());
        QSignalSpy changed(&s.bridge, &SessionBridge::summaryChanged);
        QSignalSpy shown(&s.bridge, &SessionBridge::episodeShown);

        s.bridge.openEpisode(0);
        s.answerAlone(count + 1);
        s.answer(count + 1, 0, 0, std::nullopt, LogsNow{FileLogs{{"Its log"}, {}}});
        QTRY_COMPARE(changed.count(), 1);
        QVERIFY(!s.bridge.showingEpisode());
        QCOMPARE(s.bridge.episodeLog(), QStringList());
        QCOMPARE(shown.count(), 0);
    }

    // A click on an episode with findings while a greyed episode's view shows sends two actions,
    // its file and then its first finding. The view holds through review's answer to the first,
    // which has the new file selected and the finding selected before, and ends with the answer to
    // the second, on that episode's first finding. Review is held back, and its changes stood in
    // for, so that the first answer comes alone.
    void aClickOnAnEpisodeWithFindingsEndsTheViewAtItsLastAnswer() {
        // Declared before the stand-in, whose bridge the handler below writes it from, so that it
        // outlives it.
        QList<std::pair<bool, QString>> seen;
        StandIn s;
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.bridge.move(1);
        QTRY_COMPARE(s.bridge.selected(), 1);
        s.holdOnceQuiet();
        QVERIFY(s.first && s.first->detail && s.first->files);
        QCOMPARE(s.first->files->inserted.size(), std::size_t(3));
        const QString label = QString::fromStdString(s.first->files->inserted[0].label);
        const QString e02 = QString::fromStdString(s.first->files->inserted[2].path);
        const auto count = static_cast<uint64_t>(s.bridge.sent.size());
        s.bridge.openEpisode(0);
        s.answer(count + 1, 0, 1);
        QTRY_VERIFY(s.bridge.showingEpisode());
        const QStringList log = s.bridge.episodeLog();
        QVERIFY(!log.isEmpty());
        connect(&s.bridge, &SessionBridge::summaryChanged, &s.bridge,
                [&] { seen << std::pair{s.bridge.showingEpisode(), s.bridge.episodeName()}; });

        s.bridge.openEpisode(2);
        QCOMPARE(s.bridge.sent.mid(s.bridge.sent.size() - 2),
                 (QStringList{"SelectFile " + e02, "ShowFileFindings"}));
        // `SelectFile`'s answer: E02's file and log, and the finding selected before.
        s.answer(count + 2, 2, 1, std::nullopt, LogsNow{FileLogs{{"E02's log"}, {}}});
        QTRY_COMPARE(seen.size(), 1);
        QCOMPARE(seen.last(), (std::pair<bool, QString>{true, label}));
        QCOMPARE(s.bridge.episodeLog(), log);
        QCOMPARE(current(s.bridge), QStringList{label});
        // `ShowFileFindings`': the first row, E01's and E02's, with its detail.
        s.answer(count + 3, 2, 0, std::nullopt, std::nullopt, s.first->detail);
        QTRY_COMPARE(seen.size(), 2);
        QCOMPARE(seen.last(), (std::pair<bool, QString>{false, "E02"}));
        QCOMPARE(s.bridge.selected(), 0);
        QCOMPARE(s.bridge.detail()->place(), "E01 · 0:01");
        QCOMPARE(s.bridge.episodeLog(), QStringList{"E02's log"});
        QCOMPARE(current(s.bridge), QStringList{"E02"});
    }

    // Clicking another episode with findings holds the previous episode's log and sidebar
    // highlight across `SelectFile`'s answer until `ShowFileFindings` lands on the clicked
    // episode's finding.
    void aClickOnAnotherEpisodeWithFindingsHoldsThePreviousLogBetweenAnswers() {
        StandIn s;
        EpisodeSwitchStart start;
        QVERIFY(startUngroupedEpisodeSwitch(s, start));
        QSignalSpy changed(&s.bridge, &SessionBridge::summaryChanged);

        s.bridge.openEpisode(2);
        QCOMPARE(s.bridge.sent.mid(s.bridge.sent.size() - 2),
                 (QStringList{"SelectFile " + start.e02Path, "ShowFileFindings"}));

        // Answer 1 (`SelectFile E02`): `file_selected` and `logs` are E02's while `details` is
        // still on E01; E01's log and highlight hold.
        s.answer(start.count + 1, 2, 1, std::nullopt, LogsNow{FileLogs{{"E02's log"}, {}}});
        QTRY_COMPARE(changed.count(), 1);
        QVERIFY(!s.bridge.showingEpisode());
        QCOMPARE(s.bridge.episodeName(), QStringLiteral("E01"));
        QCOMPARE(s.bridge.episodeLog(), start.e01Log);
        QCOMPARE(s.bridge.currentEpisodePath(), start.e01Path);
        QCOMPARE(current(s.bridge), QStringList{"E01"});

        // Answer 2 (`ShowFileFindings`): `details` moves to E02, showing E02's log and highlight.
        s.answer(start.count + 2, 2, 2, std::nullopt, std::nullopt, start.e02Detail);
        QTRY_COMPARE(changed.count(), 2);
        QVERIFY(!s.bridge.showingEpisode());
        QCOMPARE(s.bridge.episodeName(), QStringLiteral("E02"));
        QCOMPARE(s.bridge.episodeLog(), QStringList{"E02's log"});
        QCOMPARE(s.bridge.currentEpisodePath(), start.e02Path);
        QCOMPARE(current(s.bridge), QStringList{"E02"});
    }

    // When `ShowFileFindings` cannot switch to the clicked episode (filtered out with
    // `NoFindingsShown`, or consumed as `Event::Answered`), Answer 2 clears the held log and
    // highlight and notifies QML via `summaryChanged`.
    void aClickOnAnEpisodeWhoseFindingsAreFilteredOutClearsTheHeldLogAtSecondAnswer() {
        // Subcase 1: `ShowFileFindings` leaves `details` on E01 with `Refusal::NoFindingsShown`.
        {
            StandIn s;
            EpisodeSwitchStart start;
            QVERIFY(startUngroupedEpisodeSwitch(s, start));
            QSignalSpy changed(&s.bridge, &SessionBridge::summaryChanged);

            s.bridge.openEpisode(2);
            s.answer(start.count + 1, 2, 1, std::nullopt, LogsNow{FileLogs{{"E02's log"}, {}}});
            QTRY_COMPARE(changed.count(), 1);
            QCOMPARE(s.bridge.episodeName(), QStringLiteral("E01"));
            QCOMPARE(s.bridge.episodeLog(), start.e01Log);

            changed.clear();
            s.last->summary.status =
                Status(Status::kRefused{Refusal(Refusal::kNoFindingsShown{"E02"})});
            s.answer(start.count + 2, 2, 1);
            QTRY_COMPARE(changed.count(), 1);
            QCOMPARE(s.bridge.episodeName(), QString());
            QCOMPARE(s.bridge.episodeLog(), QStringList());
            QCOMPARE(s.bridge.currentEpisodePath(), start.e01Path);
            QCOMPARE(current(s.bridge), QStringList{"E01"});
            QCOMPARE(s.bridge.statusLine(), QStringLiteral("No findings of E02 are shown"));
        }

        // Subcase 2: `ShowFileFindings` finishes with `Event::Answered` alone while holding E02 on
        // a grouped row shared with E01 (`details.file()` is E01).
        {
            StandIn s;
            s.bridge.start();
            QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
            s.bridge.openEpisode(2);
            QTRY_COMPARE(s.bridge.episodeName(), QStringLiteral("E02"));
            s.holdOnceQuiet();
            QVERIFY(s.first && s.first->files && s.first->files->inserted.size() == 3);
            const QString e01Path = QString::fromStdString(s.first->files->inserted[1].path);
            const QString e02Path = QString::fromStdString(s.first->files->inserted[2].path);
            FileView e03 = s.first->files->inserted[2];
            e03.path = media() + "/typos - E03.mkv";
            e03.label = "E03";
            const auto count = static_cast<uint64_t>(s.bridge.sent.size());
            s.answer(count, 2, 0, FilesSplice{3, 0, {e03}});
            QTRY_COMPARE(s.bridge.episodes()->rowCount(), 4);
            const QStringList e02Log = s.bridge.episodeLog();
            QVERIFY(!e02Log.isEmpty());
            QCOMPARE(s.bridge.currentEpisodePath(), e02Path);

            QSignalSpy changed(&s.bridge, &SessionBridge::summaryChanged);
            s.bridge.openEpisode(3);
            s.answer(count + 1, 3, 0, std::nullopt, LogsNow{FileLogs{{"E03's log"}, {}}});
            QTRY_COMPARE(changed.count(), 1);
            QCOMPARE(s.bridge.episodeName(), QStringLiteral("E02"));
            QCOMPARE(s.bridge.episodeLog(), e02Log);
            QCOMPARE(s.bridge.currentEpisodePath(), e02Path);
            QCOMPARE(current(s.bridge), QStringList{"E02"});

            changed.clear();
            s.answerAlone(count + 2);
            QTRY_COMPARE(changed.count(), 1);
            QCOMPARE(s.bridge.episodeName(), QString());
            QCOMPARE(s.bridge.episodeLog(), QStringList());
            QCOMPARE(s.bridge.currentEpisodePath(), e01Path);
            QCOMPARE(current(s.bridge), QStringList{"E01"});
        }
    }

    // Rapid clicks B then C queue four actions; Answer 1 holds A, Answer 2 moves live to B (not
    // stale A), Answer 3 holds B across C's `SelectFile`, and Answer 4 moves live to C.
    void rapidEpisodeClicksAdvanceHeldLogAcrossIntermediateShows() {
        StandIn s;
        EpisodeSwitchStart start;
        QVERIFY(startUngroupedEpisodeSwitch(s, start));
        FileView e03 = s.first->files->inserted[2];
        e03.path = media() + "/typos - E03.mkv";
        e03.label = "E03";
        DetailNow e03Detail = start.e02Detail;
        e03Detail.detail->file = e03.path;
        e03Detail.detail->label = "E03";

        s.answer(start.count, 1, 1, FilesSplice{3, 0, {e03}});
        QTRY_COMPARE(s.bridge.episodes()->rowCount(), 4);
        QSignalSpy changed(&s.bridge, &SessionBridge::summaryChanged);

        s.bridge.openEpisode(2);
        s.bridge.openEpisode(3);
        QCOMPARE(
            s.bridge.sent.mid(s.bridge.sent.size() - 4),
            (QStringList{"SelectFile " + start.e02Path, "ShowFileFindings",
                         "SelectFile " + QString::fromStdString(e03.path), "ShowFileFindings"}));

        // Answer 1 (`SelectFile B`): holds A (`E01`).
        s.answer(start.count + 1, 2, 1, std::nullopt,
                 LogsNow{FileLogs{{"E02's log"}, {"E02 apply"}}});
        QTRY_COMPARE(changed.count(), 1);
        QCOMPARE(s.bridge.episodeName(), QStringLiteral("E01"));
        QCOMPARE(s.bridge.episodeLog(), start.e01Log);
        QCOMPARE(s.bridge.currentEpisodePath(), start.e01Path);
        QCOMPARE(current(s.bridge), QStringList{"E01"});

        // Answer 2 (`ShowFileFindings` for B): `details` moves to B, so B shows (not stale A).
        s.answer(start.count + 2, 2, 2, std::nullopt, std::nullopt, start.e02Detail);
        QTRY_COMPARE(changed.count(), 2);
        QCOMPARE(s.bridge.episodeName(), QStringLiteral("E02"));
        QCOMPARE(s.bridge.episodeLog(), (QStringList{"E02's log", "", "E02 apply"}));
        QCOMPARE(s.bridge.currentEpisodePath(), start.e02Path);
        QCOMPARE(current(s.bridge), QStringList{"E02"});

        // Answer 3 (`SelectFile C`): holds B (`E02`) until C's `ShowFileFindings`.
        s.answer(start.count + 3, 3, 2, std::nullopt, LogsNow{FileLogs{{"E03's log"}, {}}});
        QTRY_COMPARE(changed.count(), 3);
        QCOMPARE(s.bridge.episodeName(), QStringLiteral("E02"));
        QCOMPARE(s.bridge.episodeLog(), (QStringList{"E02's log", "", "E02 apply"}));
        QCOMPARE(s.bridge.currentEpisodePath(), start.e02Path);
        QCOMPARE(current(s.bridge), QStringList{"E02"});

        // Answer 4 (`ShowFileFindings` for C): `details` moves to C, showing C.
        s.answer(start.count + 4, 3, 2, std::nullopt, std::nullopt, e03Detail);
        QTRY_COMPARE(changed.count(), 4);
        QCOMPARE(s.bridge.episodeName(), QStringLiteral("E03"));
        QCOMPARE(s.bridge.episodeLog(), QStringList{"E03's log"});
        QCOMPARE(s.bridge.currentEpisodePath(), QString::fromStdString(e03.path));
        QCOMPARE(current(s.bridge), QStringList{"E03"});
    }

    // A change of review's own after a greyed click's answer, as a job's is, carries the click's
    // count: one that selects another finding ends the view.
    void aJobsMoveAfterTheClicksAnswerEndsTheView() {
        StandIn s;
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.holdOnceQuiet();
        const auto count = static_cast<uint64_t>(s.bridge.sent.size());
        s.bridge.openEpisode(0);
        s.answer(count + 1, 0, 0);
        QTRY_VERIFY(s.bridge.showingEpisode());
        // No action of the window's since the click, and another finding selected.
        s.answer(count + 1, 0, 1);
        QTRY_COMPARE(s.bridge.selected(), 1);
        QTRY_VERIFY(!s.bridge.showingEpisode());
        QCOMPARE(s.bridge.episodeName(), QString());
    }

    // Review's answer to a later ask, here Switch View's, that has another file selected and the
    // same finding ends a greyed episode's view: the log shown is no longer review's file's.
    void anotherFileSelectedEndsTheView() {
        StandIn s;
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.holdOnceQuiet();
        const auto count = static_cast<uint64_t>(s.bridge.sent.size());
        s.bridge.openEpisode(0);
        s.answer(count + 1, 0, 0);
        QTRY_VERIFY(s.bridge.showingEpisode());
        s.bridge.switchView();
        s.answer(count + 2, 1, 0);
        QTRY_VERIFY(!s.bridge.showingEpisode());
        QCOMPARE(s.bridge.selected(), 0);
        QCOMPARE(current(s.bridge), QStringList{"E01"});
    }

    // A greyed click the bridge sends while it still holds a question review has let go, at a key
    // whose answer has yet to come: review takes the click as any other, and its answer, with the
    // file clicked selected, shows the episode.
    void aGreyedClickAfterAQuestionWasLetGoShowsAtItsAnswer() {
        StandIn s;
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.bridge.openEpisode(1);
        QTRY_COMPARE(s.bridge.episodeName(), "E01");
        // Recheck asks first. The window has no way to ask it yet, so the test sends it.
        s.bridge.send(Action(Action::kRecheck{}));
        QTRY_VERIFY(s.last && s.last->summary.question);
        s.holdOnceQuiet();
        const auto count = static_cast<uint64_t>(s.bridge.sent.size());
        s.bridge.cycleFilter();
        s.bridge.openEpisode(0);
        s.last->summary.question.reset();
        // The filter key's answer, which let the question go; then the click's.
        s.answer(count + 1, 1, 0);
        s.answer(count + 2, 0, 0, std::nullopt, LogsNow{FileLogs{{"Its log"}, {}}});
        QTRY_VERIFY(s.bridge.showingEpisode());
        QCOMPARE(s.bridge.episodeLog(), QStringList{"Its log"});
    }

    // A greyed click review takes while it asks only lets the question go, and shows nothing, even
    // with the file clicked already review's, as it is as the view opens.
    void aGreyedClickReviewTakesWhileAskingShowsNothing() {
        StandIn s;
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.bridge.send(Action(Action::kRecheck{}));
        QTRY_VERIFY(s.last && s.last->summary.question);
        s.holdOnceQuiet();
        const auto count = static_cast<uint64_t>(s.bridge.sent.size());
        QSignalSpy changed(&s.bridge, &SessionBridge::summaryChanged);
        s.bridge.openEpisode(0);
        s.last->summary.question.reset();
        s.answer(count + 1, 0, 0);
        QTRY_COMPARE(changed.count(), 1);
        QVERIFY(!s.bridge.showingEpisode());
        QCOMPARE(s.bridge.episodeName(), QString());
    }

    // A greyed click review takes while it asks only lets the question go, and the view stays as it
    // was before the click: a job's change meanwhile, which answers an action sent after the shown
    // view's click and selects another finding, ends that view once the click's answer says review
    // was asking. Review is held back, and its changes stood in for, once it asks; the second
    // greyed episode is made up.
    void aClickReviewTakesWhileAskingLeavesAJobsMoveToEndTheView() {
        StandIn s;
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        // Review's file as the view opens is the greyed episode's: its view shows with the answer.
        s.bridge.openEpisode(0);
        QTRY_VERIFY(s.bridge.showingEpisode());
        // Recheck asks. The window has no way to ask it yet, so the test sends it.
        s.bridge.send(Action(Action::kRecheck{}));
        QTRY_VERIFY(s.last && s.last->summary.question);
        s.holdOnceQuiet();
        QVERIFY(s.bridge.showingEpisode());
        QVERIFY(s.first && s.first->files && !s.first->files->inserted.empty());
        FileView other = s.first->files->inserted[0];
        other.path = clean() + "/other.mkv";
        other.label = "Other";
        const auto count = static_cast<uint64_t>(s.bridge.sent.size());
        s.answer(count, 0, 0, FilesSplice{1, 0, {other}});
        QTRY_COMPARE(s.bridge.episodes()->rowCount(), 4);

        s.bridge.openEpisode(1);
        // A job's change: no action since the question, another finding selected. The view holds
        // while the click's answer is awaited.
        s.answer(count, 0, 1);
        QTRY_COMPARE(s.bridge.selected(), 1);
        QVERIFY(s.bridge.showingEpisode());
        // The click's answer: review only let the question go, its file still the first's.
        s.last->summary.question.reset();
        s.answer(count + 1, 0, 1);
        QTRY_VERIFY(!s.bridge.showingEpisode());
        QCOMPARE(s.bridge.episodeName(), QString());
    }

    // Two greyed clicks, the second taken while review asks: review answered the first before the
    // question came, so once the second's answer says review was asking, the first's view, put
    // back, shows. Review is held back, and its changes stood in for; the second greyed episode is
    // made up.
    void aClickReviewTakesWhileAskingPutsBackTheClickBefore() {
        StandIn s;
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.holdOnceQuiet();
        QVERIFY(s.first && s.first->files && !s.first->files->inserted.empty());
        FileView other = s.first->files->inserted[0];
        other.path = clean() + "/other.mkv";
        other.label = "Other";
        const auto count = static_cast<uint64_t>(s.bridge.sent.size());
        s.answer(count, 0, 0, FilesSplice{1, 0, {other}});
        QTRY_COMPARE(s.bridge.episodes()->rowCount(), 4);
        QSignalSpy shown(&s.bridge, &SessionBridge::episodeShown);

        s.bridge.openEpisode(1);
        s.bridge.openEpisode(0);
        // The first click's answer, with its file and log; then a job's change that asks.
        s.answer(count + 1, 1, 0, std::nullopt, LogsNow{FileLogs{{"Other's log"}, {}}});
        s.last->summary.question = Question(Question::kRecheck{"Other", "claude"});
        s.answer(count + 1, 1, 0);
        // The second click's answer: review only let the question go.
        s.last->summary.question.reset();
        s.answer(count + 2, 1, 0);
        QTRY_VERIFY(s.bridge.showingEpisode());
        QCOMPARE(s.bridge.episodeName(), "Other");
        QCOMPARE(s.bridge.episodeLog(), QStringList{"Other's log"});
        QCOMPARE(shown.count(), 1);
    }

    // A greyed click review takes while it asks puts back the press's change it came after, which
    // ends the view, as at the press's own answer, only with the video's row selected: with no row
    // of the video's in the list, the press only played or paused, and the log stays. Review is
    // held back, and its changes stood in for; the second greyed episode is made up.
    void aPressPutBackByAClickTakenWhileAskingEndsTheViewOnlyOnTheVideosRow() {
        StandIn s;
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.holdOnceQuiet();
        QVERIFY(s.first && s.first->files && !s.first->files->inserted.empty());
        QVERIFY(s.last->summary.file_selected == std::optional<uint64_t>(0));
        const QString label = QString::fromStdString(s.first->files->inserted[0].label);
        FileView other = s.first->files->inserted[0];
        other.path = clean() + "/other.mkv";
        other.label = "Other";
        auto count = static_cast<uint64_t>(s.bridge.sent.size());
        QSignalSpy changed(&s.bridge, &SessionBridge::summaryChanged);
        // Review's change that answers the action counted `at`, the first greyed episode's file
        // and the first row selected, with `files` and `logs`, once the bridge has taken it.
        const auto answer = [&s, &changed](uint64_t at,
                                           std::optional<FilesSplice> files = std::nullopt,
                                           std::optional<LogsNow> logs = std::nullopt) {
            const qsizetype before = changed.count();
            s.answer(at, 0, 0, std::move(files), std::move(logs));
            return QTest::qWaitFor([&changed, before] { return changed.count() > before; });
        };
        // The press, then a job's change that asks before review has taken it, then a click on the
        // second episode, and the click's answer: review only let the question go.
        const auto pressThenClickWhileAsking = [&s, &answer, &count] {
            s.bridge.pause();
            QCOMPARE(s.bridge.sent.last(), "PlayPause Play, may not open");
            s.last->summary.question = Question(Question::kRecheck{"Other", "claude"});
            QVERIFY(answer(count));
            QVERIFY(s.bridge.showingEpisode());
            s.bridge.openEpisode(1);
            s.last->summary.question.reset();
            count += 2;
            QVERIFY(answer(count));
        };
        // The made-up episode after the first, and a video open; then the first greyed episode's
        // view.
        s.last->summary.video_open = true;
        QVERIFY(answer(count, FilesSplice{1, 0, {other}}));
        QCOMPARE(s.bridge.episodes()->rowCount(), 4);
        s.bridge.openEpisode(0);
        QVERIFY(answer(++count, std::nullopt, LogsNow{FileLogs{{"Its log"}, {}}}));
        QVERIFY(s.bridge.showingEpisode());

        // No row of the video's in the list: the log stays.
        pressThenClickWhileAsking();
        if (QTest::currentTestFailed()) {
            return;
        }
        QVERIFY(s.bridge.showingEpisode());
        QCOMPARE(s.bridge.episodeName(), label);
        QCOMPARE(s.bridge.episodeLog(), QStringList{"Its log"});

        // The video's row selected: the view ends.
        s.last->summary.video_row = 0;
        pressThenClickWhileAsking();
        if (QTest::currentTestFailed()) {
            return;
        }
        QVERIFY(!s.bridge.showingEpisode());
    }

    // A greyed click review takes while it asks puts back what it set aside, and its answer then
    // settles the view as if the click had not been sent: another finding selected in that answer,
    // as a job's move would, ends the view, whether the press's change put back is dropped, with no
    // row of the video's in the list, or nothing was put back. Review is held back, and its changes
    // stood in for; the second greyed episode is made up.
    void aMoveInTheAnswerToAClickTakenWhileAskingEndsTheView() {
        StandIn s;
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.holdOnceQuiet();
        QVERIFY(s.first && s.first->files && !s.first->files->inserted.empty());
        QVERIFY(s.last->summary.file_selected == std::optional<uint64_t>(0));
        FileView other = s.first->files->inserted[0];
        other.path = clean() + "/other.mkv";
        other.label = "Other";
        QSignalSpy changed(&s.bridge, &SessionBridge::summaryChanged);
        // Review's change that answers the actions it has been sent, `held` of the last held back,
        // with the first greyed episode's file and the entry at `row` selected, and with `files`
        // and `logs`, once the bridge has taken it.
        const auto answer = [&s, &changed](uint64_t held, uint64_t row,
                                           std::optional<FilesSplice> files = std::nullopt,
                                           std::optional<LogsNow> logs = std::nullopt) {
            const qsizetype before = changed.count();
            const auto sent = static_cast<uint64_t>(s.bridge.sent.size());
            s.answer(sent - held, 0, row, std::move(files), std::move(logs));
            return QTest::qWaitFor([&changed, before] { return changed.count() > before; });
        };
        // The first greyed episode's view, the first row selected.
        const auto showFirst = [&s, &answer] {
            s.bridge.openEpisode(0);
            QVERIFY(answer(0, 0, std::nullopt, LogsNow{FileLogs{{"Its log"}, {}}}));
            QVERIFY(s.bridge.showingEpisode());
        };
        // After `held` actions held back, a job's change that asks; then a click on the second
        // episode, and the click's answer, which has the second row selected: review only let the
        // question go.
        const auto clickWhileAskingAndMove = [&s, &answer](uint64_t held) {
            s.last->summary.question = Question(Question::kRecheck{"Other", "claude"});
            QVERIFY(answer(held, 0));
            QVERIFY(s.bridge.showingEpisode());
            s.bridge.openEpisode(1);
            s.last->summary.question.reset();
            QVERIFY(answer(0, 1));
        };
        // The made-up episode after the first, and a video open, opened for no row the list shows.
        s.last->summary.video_open = true;
        QVERIFY(answer(0, 0, FilesSplice{1, 0, {other}}));
        QCOMPARE(s.bridge.episodes()->rowCount(), 4);

        // The press's change put back, and dropped.
        showFirst();
        if (QTest::currentTestFailed()) {
            return;
        }
        s.bridge.pause();
        QCOMPARE(s.bridge.sent.last(), "PlayPause Play, may not open");
        clickWhileAskingAndMove(1);
        if (QTest::currentTestFailed()) {
            return;
        }
        QVERIFY(!s.bridge.showingEpisode());
        QCOMPARE(s.bridge.selected(), 1);

        // Nothing put back.
        showFirst();
        if (QTest::currentTestFailed()) {
            return;
        }
        clickWhileAskingAndMove(0);
        if (QTest::currentTestFailed()) {
            return;
        }
        QVERIFY(!s.bridge.showingEpisode());
        QCOMPARE(s.bridge.selected(), 1);
    }

    // A playback key's answer changes nothing the window shows, and comes alone: nothing is said
    // for it and nothing drawn again. The move after it is said, once, after the answer was taken.
    void aPlaybackKeysAnswerAloneSaysNothing() {
        StandIn s;
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.holdOnceQuiet();
        const auto count = static_cast<uint64_t>(s.bridge.sent.size());
        QSignalSpy changed(&s.bridge, &SessionBridge::summaryChanged);
        QSignalSpy filters(s.bridge.filters(), &QAbstractItemModel::dataChanged);
        s.bridge.pause();
        s.answerAlone(count + 1);
        s.bridge.move(1);
        s.answer(count + 2, 0, 1);
        QTRY_COMPARE(changed.count(), 1);
        QCOMPARE(s.bridge.selected(), 1);
        QCOMPARE(filters.count(), 1);
        QCOMPARE(s.bridge.sent.mid(s.bridge.sent.size() - 2),
                 (QStringList{"PlayPause Play", "Move 1"}));
    }

    // A click on a second episode with no findings, while the first's view shows, keeps the first
    // shown until review answers it: a change answering an earlier action, which still has the
    // first's file selected, changes nothing shown; the second's log shows with the click's
    // answer, and is scrolled to. Review is held back, and its changes stood in for, as the seeded
    // run has one episode with no findings: the second is made up.
    void aSecondGreyedClickKeepsTheFirstShownUntilItsAnswer() {
        // Declared before the stand-in, whose bridge the handler below writes it from, so that it
        // outlives it.
        QList<std::pair<bool, QString>> seen;
        StandIn s;
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.holdOnceQuiet();
        QVERIFY(s.first && s.first->files && !s.first->files->inserted.empty());
        QVERIFY(s.last->summary.file_selected == std::optional<uint64_t>(0));
        const QString label = QString::fromStdString(s.first->files->inserted[0].label);
        const QString path = QString::fromStdString(s.first->files->inserted[0].path);
        FileView other = s.first->files->inserted[0];
        other.path = clean() + "/other.mkv";
        other.label = "Other";
        const auto count = static_cast<uint64_t>(s.bridge.sent.size());
        // The made-up episode, after the first, in a change that answers no action of its own.
        s.answer(count, 0, 0, FilesSplice{1, 0, {other}});
        QTRY_COMPARE(s.bridge.episodes()->rowCount(), 4);
        QVERIFY(s.bridge.episodes()
                    ->data(s.bridge.episodes()->index(1, 0), EpisodesModel::NoFindingsRole)
                    .toBool());
        QSignalSpy shown(&s.bridge, &SessionBridge::episodeShown);
        connect(&s.bridge, &SessionBridge::summaryChanged, &s.bridge,
                [&] { seen << std::pair{s.bridge.showingEpisode(), s.bridge.episodeName()}; });

        s.bridge.openEpisode(0);
        QCOMPARE(seen.size(), 0);
        s.answer(count + 1, 0, 0);
        QTRY_COMPARE(seen.size(), 1);
        QCOMPARE(seen.last(), (std::pair<bool, QString>{true, label}));
        QCOMPARE(shown.count(), 1);
        QCOMPARE(current(s.bridge), QStringList{label});

        s.bridge.openEpisode(1);
        QCOMPARE(s.bridge.sent.mid(s.bridge.sent.size() - 2),
                 (QStringList{"SelectFile " + path,
                              "SelectFile " + QString::fromStdString(other.path)}));
        QCOMPARE(seen.size(), 1);
        // A change answering the first click, as a job's after it would, here one that adds to the
        // first's log: the first stays shown, its log as review now has it.
        s.answer(count + 1, 0, 0, std::nullopt, LogsNow{FileLogs{{"More of its log"}, {}}});
        QTRY_COMPARE(seen.size(), 2);
        QCOMPARE(seen.last(), (std::pair<bool, QString>{true, label}));
        QCOMPARE(s.bridge.episodeLog(), QStringList{"More of its log"});
        QCOMPARE(current(s.bridge), QStringList{label});
        QCOMPARE(shown.count(), 1);

        s.answer(count + 2, 1, 0, std::nullopt, LogsNow{FileLogs{{"Other's log"}, {}}});
        QTRY_COMPARE(seen.size(), 3);
        QCOMPARE(seen.last(), (std::pair<bool, QString>{true, "Other"}));
        QCOMPARE(s.bridge.episodeLog(), QStringList{"Other's log"});
        QCOMPARE(current(s.bridge), QStringList{"Other"});
        QCOMPARE(shown.count(), 2);
    }

    // Under a question, review only lets it go, whatever else is asked, and keeps the finding
    // selected. A select, a move, a step to another episode and an undo each still end a greyed
    // episode's view, with that answer, whatever the bridge last heard of a question: the finding
    // review keeps then shows, which is where the view would end without the question.
    void underAQuestionAMoveOrUndoStillEndsTheEpisodesView() {
        Opened o({clean(), media()});
        bool asked = false;
        connect(&o.bridge, &SessionBridge::eventArrived, &o.bridge, [&asked](const Event &e) {
            if (const auto *change = std::get_if<Event::kChanged>(&e.get_variant())) {
                asked = change->summary.question.has_value();
            }
        });
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        const std::vector<std::pair<QString, std::function<void()>>> asks = {
            {"Select", [&o] { o.bridge.select(o.bridge.selected()); }},
            {"Undo", [&o] { o.bridge.undo(); }},
            {"Move 1", [&o] { o.bridge.move(1); }},
            {"NextFile", [&o] { o.bridge.nextEpisode(); }},
            {"PreviousFile", [&o] { o.bridge.previousEpisode(); }},
        };
        for (const auto &[action, call] : asks) {
            // Review's file is still the one with no findings: the view shows with the click's
            // answer.
            o.bridge.openEpisode(0);
            QTRY_VERIFY2(o.bridge.showingEpisode(), qPrintable(action));
            // Recheck asks first. The window has no way to ask it yet, so the test sends it.
            o.bridge.send(Action(Action::kRecheck{}));
            QTRY_VERIFY2(asked, qPrintable(action));
            call();
            QVERIFY2(o.bridge.sent.last().startsWith(action), qPrintable(o.bridge.sent.last()));
            QVERIFY2(o.bridge.showingEpisode(), qPrintable(action));
            QTRY_VERIFY2(!asked, qPrintable(action));
            QVERIFY2(!o.bridge.showingEpisode(), qPrintable(action));
            QCOMPARE(o.bridge.episodeName(), QString());
            QCOMPARE(current(o.bridge), QStringList{"E01"});
            QCOMPARE(o.bridge.selected(), 0);
        }
    }

    // Another finding shown is said, a row's or a member's; a row expanded where it is, still the
    // entry selected, is not, nor is a move from a row to its first member, whose finding it shows.
    void anotherFindingShownIsSaidAndTheSameOneIsNot() {
        Opened o({media()});
        QSignalSpy moved(&o.bridge, &SessionBridge::detailsMoved);
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        QTRY_COMPARE(o.bridge.selected(), 0);
        QCOMPARE(moved.count(), 1);
        o.bridge.move(1);
        QTRY_COMPARE(o.bridge.selected(), 1);
        QCOMPARE(moved.count(), 2);
        o.bridge.toggle();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 4);
        QCOMPARE(moved.count(), 2);
        o.bridge.move(1);
        QTRY_COMPARE(o.bridge.selected(), 2);
        QCOMPARE(moved.count(), 2);
        o.bridge.move(1);
        QTRY_COMPARE(o.bridge.selected(), 3);
        QCOMPARE(moved.count(), 3);
    }

    // Each filter from the sidebar's list, by its row; the next steps through them in the list's
    // order, the first after the last; the list's heading names the one shown.
    void theFiltersAreSetByTheirRowAndTheNextGoesInTheirOrder() {
        Opened o({media()});
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        o.bridge.setFilter(2);
        QTRY_COMPARE(o.bridge.heading(), "Accepted · 0");
        QCOMPARE(o.bridge.findings()->rowCount(), 0);
        o.bridge.cycleFilter();
        QTRY_COMPARE(o.bridge.heading(), "Rejected · 0");
        o.bridge.cycleFilter();
        QTRY_COMPARE(o.bridge.heading(), "All Findings · 4");
        o.bridge.cycleFilter();
        QTRY_COMPARE(o.bridge.heading(), "To Review · 4");
        o.bridge.setFilter(4);
        o.bridge.setFilter(0);
        QTRY_COMPARE(o.bridge.heading(), "All Findings · 4");
        QCOMPARE(o.bridge.sent,
                 (QStringList{"SetFollowing on", "SetFilter Accepted", "SetFilter Rejected",
                              "SetFilter All", "SetFilter Pending", "SetFilter All"}));
    }

    // A review from the sidebar opens in place of the one shown, which the list then marks; the
    // View menu's words follow the kind of view shown.
    void aReviewOpensFromTheSidebarAndTheViewSwitchesBetweenACheckAndItsFolders() {
        Opened o({media()});
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        FoldersModel *reviews = o.bridge.folders();
        o.bridge.openFolder(0);
        QTRY_COMPARE(o.bridge.title(), "clean");
        QTRY_VERIFY(reviews->data(reviews->index(0), FoldersModel::OpenRole).toBool());
        QVERIFY(!reviews->data(reviews->index(1), FoldersModel::OpenRole).toBool());
        QCOMPARE(o.bridge.emptyWords(), "No findings in this run");
        o.bridge.openFolder(1);
        QTRY_COMPARE(o.bridge.title(), "media");
        QCOMPARE(o.bridge.switchLabel(), "Show Newest Check");
        o.bridge.switchView();
        QTRY_COMPARE(o.bridge.switchLabel(), "Show Folders");
        QVERIFY(!reviews->data(reviews->index(1), FoldersModel::OpenRole).toBool());
        o.bridge.switchView();
        QTRY_COMPARE(o.bridge.switchLabel(), "Show Newest Check");
        o.bridge.openFolder(2);
        const QString media = QString::fromStdString(::media());
        QCOMPARE(o.bridge.sent,
                 (QStringList{"SetFollowing on", "OpenFolder " + QFileInfo(media).path() + "/clean",
                              "OpenFolder " + media, "SwitchView", "SwitchView"}));
    }

    // Every row here holds both episodes, so from the first row there is none before and none
    // after; a clear with nothing decided says so.
    void theEpisodesStepAndAClearPutsBackWhatIsDecided() {
        Opened o({media()});
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        o.bridge.previousEpisode();
        QTRY_COMPARE(o.bridge.statusLine(), "This is the first episode");
        o.bridge.nextEpisode();
        QTRY_COMPARE(o.bridge.statusLine(), "This is the last episode");
        o.bridge.clear();
        QTRY_COMPARE(o.bridge.statusLine(), "Nothing to put back: none of it is decided");
        o.bridge.reject();
        QTRY_COMPARE(decision(o.bridge, 0), "Rejected");
        o.bridge.move(-1);
        QTRY_COMPARE(o.bridge.selected(), 0);
        o.bridge.clear();
        QTRY_COMPARE(decision(o.bridge, 0), "To review");
        QCOMPARE(o.bridge.statusLine(), "2 findings back to undecided");
        QCOMPARE(o.bridge.sent, (QStringList{"SetFollowing on", "PreviousFile", "NextFile", "Clear",
                                             "Reject", "Move -1", "Clear"}));
    }

    void anEpisodesSpliceThatDoesNotFitIsAFatalEnd() {
        Opened o({media()});
        QSignalSpy fatal(&o.bridge, &SessionBridge::fatalChanged);
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        emit o.bridge.eventArrived(
            Event(Event::kChanged{std::nullopt, Summary{}, {}, FilesSplice{5, 1, {}}, {}, {}}));
        QTRY_COMPARE(fatal.count(), 1);
        QCOMPARE(o.bridge.fatal(), "the episodes are out of step with review");
        QCOMPARE(o.bridge.episodes()->rowCount(), 2);
    }

    void aSpliceThatDoesNotFitIsAFatalEnd() {
        Opened o({media()});
        QSignalSpy fatal(&o.bridge, &SessionBridge::fatalChanged);
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        emit o.bridge.eventArrived(
            Event(Event::kChanged{Splice{3, 1, {}}, Summary{}, {}, {}, {}, {}}));
        QTRY_COMPARE(fatal.count(), 1);
        QCOMPARE(o.bridge.fatal(), "the list is out of step with review");
        QCOMPARE(o.bridge.findings()->rowCount(), 2);
    }

    // The Settings window's sample is there before any session: a word taken out and a longer one
    // put in, each marked as the details panel marks a change.
    void theSampleIsAChangeOfOneWordForAnother() {
        Opened o({media()});
        DetailView *sample = o.bridge.sample();
        QVERIFY(sample->shown());
        QVERIFY(sample != o.bridge.detail());
        QCOMPARE(sample->now(), marked("We should of left before it got dark.", Span{10, 12}, true,
                                       Marking::InPanel));
        QCOMPARE(sample->fixed(), marked("We should have left before it got dark.", Span{10, 14},
                                         false, Marking::InPanel));
        QVERIFY(sample->now().contains("<s>of</s>"));
        QVERIFY(sample->fixed().contains("<b>have</b>"));
    }

    // A recolour redraws, in place, everything drawn in the palette's colours: the list's rows, the
    // details and the sample; and moves nothing, so the selection stays.
    void aRecolourRedrawsTheListTheDetailsAndTheSampleInPlace() {
        Opened o({media()});
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        QSignalSpy rows(o.bridge.findings(), &QAbstractItemModel::dataChanged);
        QSignalSpy detail(o.bridge.detail(), &DetailView::changed);
        QSignalSpy sample(o.bridge.sample(), &DetailView::changed);
        QSignalSpy moved(&o.bridge, &SessionBridge::detailsMoved);
        o.bridge.recolour();
        QCOMPARE(rows.count(), 1);
        QCOMPARE(detail.count(), 1);
        QCOMPARE(sample.count(), 1);
        QCOMPARE(moved.count(), 0);
        QCOMPARE(o.bridge.selected(), 0);
        QCOMPARE(o.bridge.sent, QStringList{"SetFollowing on"});
    }

    // Question properties increment questionId on open or kind-switch, keep questionId unchanged
    // across live Question::Quit progress ticks, and previewFromApplyQuestion dismisses the
    // Apply question then sends a dry run.
    void questionPropertiesTrackOpenKindSwitchAndPreviewFromApply() {
        StandIn s;
        QSignalSpy changed(&s.bridge, &SessionBridge::questionChanged);
        QCOMPARE(s.bridge.questionKind(), "");
        QCOMPARE(s.bridge.questionId(), 0);
        QCOMPARE(s.bridge.questionTitle(), "");
        QCOMPARE(s.bridge.questionHeading(), "");
        QCOMPARE(s.bridge.questionBody(), "");
        QCOMPARE(s.bridge.questionAcceptLabel(), "");
        QCOMPARE(s.bridge.questionCancelLabel(), "");
        QVERIFY(!s.bridge.questionCanPreview());

        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.holdOnceQuiet();
        QVERIFY(s.last && s.last->summary.file_selected);
        const auto count = static_cast<uint64_t>(s.bridge.sent.size());
        const uint64_t file = *s.last->summary.file_selected;

        s.last->summary.question = Question(Question::kApply{3, 2, 1});
        s.answer(count, file, 0);
        QTRY_COMPARE(changed.count(), 1);
        QCOMPARE(s.bridge.questionKind(), "apply");
        QCOMPARE(s.bridge.questionId(), 1);
        QCOMPARE(s.bridge.questionTitle(), "Apply Fixes");
        QCOMPARE(s.bridge.questionHeading(), "Apply 3 fixes to 2 episodes?");
        QVERIFY(s.bridge.questionBody().contains("1 of these is already in its file."));
        QCOMPARE(s.bridge.questionAcceptLabel(), "Apply Fixes");
        QCOMPARE(s.bridge.questionCancelLabel(), "Cancel");
        QVERIFY(s.bridge.questionCanPreview());

        // Switching kind bumps questionId.
        s.last->summary.question = Question(Question::kQuit{Stopping(Stopping::kScan{1, 3, 0})});
        s.answer(count, file, 0);
        QTRY_COMPARE(changed.count(), 2);
        QCOMPARE(s.bridge.questionKind(), "quit");
        QCOMPARE(s.bridge.questionId(), 2);
        QCOMPARE(s.bridge.questionHeading(), "A check is on 1 of 3 episodes. Stop it and quit?");
        QCOMPARE(s.bridge.questionAcceptLabel(), "Stop and Quit");
        QCOMPARE(s.bridge.questionCancelLabel(), "Keep Working");
        QVERIFY(!s.bridge.questionCanPreview());

        // Live Quit progress tick updates heading in place without changing questionId.
        s.last->summary.question = Question(Question::kQuit{Stopping(Stopping::kScan{2, 3, 0})});
        s.answer(count, file, 0);
        QTRY_COMPARE(changed.count(), 3);
        QCOMPARE(s.bridge.questionId(), 2);
        QCOMPARE(s.bridge.questionHeading(), "A check is on 2 of 3 episodes. Stop it and quit?");

        // Identical Quit tick does not emit questionChanged again.
        s.answer(count, file, 0);
        QTest::qWait(50);
        QCOMPARE(changed.count(), 3);

        // Clearing question empties fields and keeps questionId until the next open.
        s.last->summary.question.reset();
        s.answer(count, file, 0);
        QTRY_COMPARE(changed.count(), 4);
        QCOMPARE(s.bridge.questionKind(), "");
        QCOMPARE(s.bridge.questionId(), 2);
        QVERIFY(!s.bridge.questionCanPreview());

        // previewFromApplyQuestion sends Answer no then Apply dry.
        const qsizetype from = s.bridge.sent.size();
        s.bridge.previewFromApplyQuestion();
        QCOMPARE(s.bridge.sent.mid(from), (QStringList{"Answer no", "Apply dry"}));

        // Real session: applyFixes opens Apply sheet, previewFromApplyQuestion runs dry run
        // cleanly.
        Opened o({media()});
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        QVERIFY(!o.bridge.canApply());
        o.bridge.accept();
        QTRY_COMPARE(decision(o.bridge, 0), "Accepted");
        QVERIFY(o.bridge.canApply());
        o.bridge.applyFixes();
        QTRY_COMPARE(o.bridge.questionKind(), "apply");
        QCOMPARE(o.bridge.questionId(), 1);
        QVERIFY(o.bridge.questionCanPreview());
        o.bridge.previewFromApplyQuestion();
        QTRY_COMPARE(o.bridge.questionKind(), "");
        QTRY_VERIFY(o.bridge.jobText().startsWith("Preview: "));
        o.bridge.move(-1);
        o.bridge.undo();
        QTRY_COMPARE(decision(o.bridge, 0), "To review");
    }

    // Confirming Stop and Quit sends Action::kInterrupt (not Answer yes), so even if the job ended
    // right before the click, review exits cleanly with status 0 instead of stalling.
    void answerQuestionTrueOnQuitSendsInterruptAndHandlesLateJobEnd() {
        Opened o({media()});
        QSignalSpy finished(&o.bridge, &SessionBridge::finished);
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);

        // Simulate a Question::Quit left in the UI right after core already finished the job.
        Summary stale{};
        stale.has_review = true;
        stale.title = "media";
        stale.selected = 0;
        stale.pending = 4;
        stale.busy = true;
        stale.question = Question(Question::kQuit{Stopping(Stopping::kScan{1, 1, 0})});
        emit o.bridge.eventArrived(Event(Event::kChanged{
            std::nullopt, stale, std::nullopt, std::nullopt, std::nullopt, std::nullopt}));
        QTRY_COMPARE(o.bridge.questionKind(), "quit");

        const qsizetype from = o.bridge.sent.size();
        o.bridge.answerQuestion(true);
        QCOMPARE(o.bridge.sent.mid(from), QStringList{"Interrupt"});
        QCOMPARE(o.bridge.statusLine(), "Quitting: waiting for review to end");
        QTRY_COMPARE(finished.count(), 1);
        QCOMPARE(finished[0][0].toInt(), 0);
        QCOMPARE(o.out.str(), "media: 0 accepted, 0 rejected, 4 pending\n");
    }

    // While quitting, a stale pre-Interrupt Question::Quit tick does not cancel quitting, whereas
    // an Interrupt reply with Question::Quit (idle quit race or a new job starting) resets
    // quitting, stops quitWait, and re-opens Stop and Quit.
    void idleQuitRaceGuardAndAnswerQuestionQuitRaces() {
        StandIn s;
        QSignalSpy finished(&s.bridge, &SessionBridge::finished);
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.holdOnceQuiet();
        QVERIFY(s.last && s.last->summary.file_selected);
        const uint64_t file = *s.last->summary.file_selected;
        auto count = static_cast<uint64_t>(s.bridge.sent.size());

        // Idle quit() sets quitting and starts quitWait; a job starting before Interrupt arrives
        // replies with Question::Quit, clearing quitting and stopping quitWait.
        QVERIFY(!s.bridge.jobRunning());
        s.bridge.quit();
        QCOMPARE(s.bridge.statusLine(), "Quitting: waiting for review to end");
        QCOMPARE(s.bridge.sent.last(), "Interrupt");
        QTest::qWait(150);
        s.last->summary.busy = true;
        s.last->summary.question = Question(Question::kQuit{Stopping(Stopping::kScan{0, 1, 0})});
        s.answer(++count, file, 0);
        QTRY_COMPARE(s.bridge.questionKind(), "quit");
        QCOMPARE(s.bridge.questionId(), 1);
        QVERIFY(s.bridge.statusLine() != "Quitting: waiting for review to end");
        QVERIFY(s.bridge.jobRunning());
        QTest::qWait(950);
        QCOMPARE(finished.count(), 0);
        QCOMPARE(s.err.str(), "");

        // Confirming Stop and Quit ignores stale pre-Interrupt ticks (answered < stopQuitAt),
        // while a post-Interrupt Question::Quit re-opens with a bumped questionId.
        s.bridge.answerQuestion(true);
        QCOMPARE(s.bridge.statusLine(), "Quitting: waiting for review to end");
        s.bridge.quit();               // ignored while quitting
        s.bridge.answerQuestion(true); // ignored while already quitting
        QCOMPARE(s.bridge.sent.last(), "Interrupt");
        s.last->summary.question = Question(Question::kQuit{Stopping(Stopping::kScan{1, 1, 0})});
        s.answer(count, file, 0); // stale tick before stopQuitAt
        QTest::qWait(50);
        QCOMPARE(s.bridge.statusLine(), "Quitting: waiting for review to end");
        QCOMPARE(s.bridge.questionId(), 1);

        s.answer(++count, file, 0); // post-Interrupt Question::Quit (new job started)
        QTRY_COMPARE(s.bridge.questionId(), 2);
        QCOMPARE(s.bridge.questionKind(), "quit");
        QVERIFY(s.bridge.statusLine() != "Quitting: waiting for review to end");
        QTest::qWait(1100);
        QCOMPARE(finished.count(), 0);
    }

    // recheckCurrent targets the highlighted episode (greyed episode, selected file, or selected
    // finding's file), recheckPath/recheckEpisode send RecheckFile, and toolbarSubtitle shows
    // counts, jobText while running, and jobText · counts once done.
    void recheckTargetsAndToolbarSubtitleFollowJobState() {
        Opened o({clean(), media()});
        QCOMPARE(o.bridge.toolbarSubtitle(), "");
        QCOMPARE(o.bridge.jobText(), "");
        QVERIFY(!o.bridge.canRecheck());
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        QCOMPARE(o.bridge.toolbarSubtitle(), counts);
        QVERIFY(o.bridge.canRecheck());
        QVERIFY(!o.bridge.canApply());

        const QString cleanFile = QString::fromStdString(clean()) + "/typos.mkv";
        const QString e01File = QString::fromStdString(media()) + "/typos - E01.mkv";
        const QString e02File = QString::fromStdString(media()) + "/typos - E02.mkv";

        // 1. Default selected finding's file (E01).
        qsizetype from = o.bridge.sent.size();
        o.bridge.recheckCurrent();
        QCOMPARE(o.bridge.sent.mid(from), QStringList{"RecheckFile " + e01File});
        QTRY_COMPARE(o.bridge.questionKind(), "recheck");
        o.bridge.answerQuestion(false);
        QTRY_COMPARE(o.bridge.questionKind(), "");

        // 2. Clicked episode on multi-episode row (E02 selected via sidebar while detail is E01).
        o.bridge.openEpisode(2);
        QTRY_COMPARE(o.bridge.episodeName(), "E02");
        from = o.bridge.sent.size();
        o.bridge.recheckCurrent();
        QCOMPARE(o.bridge.sent.mid(from), QStringList{"RecheckFile " + e02File});
        QTRY_COMPARE(o.bridge.questionKind(), "recheck");
        o.bridge.answerQuestion(false);
        QTRY_COMPARE(o.bridge.questionKind(), "");

        // 3. Greyed episode view (clean).
        o.bridge.openEpisode(0);
        QTRY_VERIFY(o.bridge.showingEpisode());
        from = o.bridge.sent.size();
        o.bridge.recheckCurrent();
        QCOMPARE(o.bridge.sent.mid(from), QStringList{"RecheckFile " + cleanFile});
        QTRY_COMPARE(o.bridge.questionKind(), "recheck");
        o.bridge.answerQuestion(false);
        QTRY_COMPARE(o.bridge.questionKind(), "");

        // Direct recheckEpisode maps through EpisodeOrder (and ignores out-of-bounds), plus
        // toggleRow ends the quiet view cleanly.
        o.bridge.episodes()->setNoFindingsLast(true);
        from = o.bridge.sent.size();
        o.bridge.recheckEpisode(2); // clean moved to bottom when noFindingsLast=true
        o.bridge.recheckEpisode(-1);
        o.bridge.recheckEpisode(99);
        QCOMPARE(o.bridge.sent.mid(from), QStringList{"RecheckFile " + cleanFile});
        QTRY_COMPARE(o.bridge.questionKind(), "recheck");
        o.bridge.toggleRow(0);
        QTRY_VERIFY(!o.bridge.showingEpisode());
        QTRY_COMPARE(o.bridge.questionKind(), "");

        // Empty run with no findings has no currentEpisodePath -> canRecheck is false.
        Opened empty({clean()});
        empty.bridge.start();
        QTRY_COMPARE(empty.bridge.emptyWords(), "No findings in this run");
        QVERIFY(!empty.bridge.canRecheck());
        const qsizetype emptyFrom = empty.bridge.sent.size();
        empty.bridge.recheckCurrent();
        QCOMPARE(empty.bridge.sent.mid(emptyFrom), QStringList());

        // Job properties and toolbarSubtitle across Scanning -> ScanDone -> Applying.
        StandIn s;
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.holdOnceQuiet();
        QVERIFY(s.last && s.last->summary.file_selected);
        const uint64_t file = *s.last->summary.file_selected;
        const auto count = static_cast<uint64_t>(s.bridge.sent.size());

        const Spent emptySpent{0, 0, 0, 0, 0, 0.0};
        s.last->summary.busy = true;
        s.last->summary.accepted = 1;
        s.last->summary.job = Job(Job::kScanning{"r1",
                                                 true,
                                                 0,
                                                 1,
                                                 0,
                                                 0,
                                                 {UnderWay{"E01", Checking(Checking::kReading{})}},
                                                 emptySpent,
                                                 false});
        s.answer(count, file, 0);
        QTRY_VERIFY(s.bridge.jobRunning());
        QVERIFY(!s.bridge.jobApplying());
        QVERIFY(s.bridge.canRecheck());
        QVERIFY(!s.bridge.canApply());
        QCOMPARE(s.bridge.jobText(), "Checking E01 (reading) · 0 findings");
        QCOMPARE(s.bridge.toolbarSubtitle(), "Checking E01 (reading) · 0 findings");

        // A wait that starts and ends with the job itself unchanged.
        s.last->summary.waiting = Wait(Wait::kAsking{"srv: HTTP 429, waiting 4s to ask again"});
        s.answer(count, file, 0);
        QTRY_COMPARE(
            s.bridge.toolbarSubtitle(),
            "Checking E01 (reading) · srv: HTTP 429, waiting 4s to ask again · 0 findings");
        QCOMPARE(s.bridge.jobText(), s.bridge.toolbarSubtitle());
        s.last->summary.waiting = std::nullopt;
        s.answer(count, file, 0);
        QTRY_COMPARE(s.bridge.toolbarSubtitle(), "Checking E01 (reading) · 0 findings");

        s.last->summary.busy = false;
        s.last->summary.job =
            Job(Job::kScanDone{true, ScanSummary{"r1", 1, 1, 0, 0, 2, 0, emptySpent, {}}});
        s.answer(count, file, 0);
        QTRY_VERIFY(!s.bridge.jobRunning());
        QVERIFY(s.bridge.canRecheck());
        QVERIFY(s.bridge.canApply());
        QCOMPARE(s.bridge.jobText(), "Checked 1 episode · 2 findings");
        QCOMPARE(s.bridge.toolbarSubtitle(),
                 "Checked 1 episode · 2 findings · " + s.bridge.counts());

        s.last->summary.busy = true;
        s.last->summary.job = Job(Job::kApplying{ApplyKind::kApply, 0, 1,
                                                 ApplyAt(ApplyAt::kOn{"E01", ApplyStage::kRemux}),
                                                 ApplySummary{}, false});
        s.answer(count, file, 0);
        QTRY_VERIFY(s.bridge.jobApplying());
        QVERIFY(!s.bridge.canRecheck());
        QVERIFY(!s.bridge.canApply());

        // Preview Fixes invokable.
        const qsizetype previewFrom = s.bridge.sent.size();
        s.bridge.previewFixes();
        s.bridge.previewFixes(true);
        QCOMPARE(s.bridge.sent.mid(previewFrom),
                 (QStringList{"RunApply target=current mode=dryRun",
                              "RunApply target=current mode=dryRun karaoke"}));
    }

    // Keyed rowMenu exposes clicked-row properties immediately before Select answers, resolves
    // local and atomic actions by stable EntryKey across splices, queues selection-based actions
    // until menuSelectAt, and drops them when a question consumes Select or the entry disappears.
    void openRowMenuTargetsClickedRowByKeyAcrossSplicesAndQuestions() {
        StandIn s;
        QSignalSpy menuChanged(&s.bridge, &SessionBridge::rowMenuChanged);
        QVERIFY(!s.bridge.rowMenuValid());
        QVERIFY(!s.bridge.rowMenuCanDecide());
        QVERIFY(!s.bridge.rowMenuCanEdit());
        QVERIFY(!s.bridge.rowMenuCanExpand());
        QVERIFY(!s.bridge.rowMenuExpanded());
        QVERIFY(!s.bridge.rowMenuCanCopy());
        QVERIFY(!s.bridge.rowMenuCanRecheck());

        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.bridge.toggleRow(0);
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 4);
        s.holdOnceQuiet();
        QVERIFY(s.last && s.last->summary.file_selected);
        const uint64_t file = *s.last->summary.file_selected;
        auto count = static_cast<uint64_t>(s.bridge.sent.size());

        QSignalSpy summaryChanged(&s.bridge, &SessionBridge::summaryChanged);
        const auto syncAnswer = [&](uint64_t answered, uint64_t row) {
            const qsizetype before = summaryChanged.count();
            s.answer(answered, file, row);
            return QTest::qWaitFor([&] { return summaryChanged.count() > before; });
        };

        // Make row 3 a non-editable timing finding while row 0 (selected) stays editable/copyable.
        EntryView timing = *s.bridge.findings()->at(3);
        timing.check = Check::kTiming;
        timing.editable = false;
        timing.total = 1;
        timing.is_member = false;
        timing.original = "timing row text";
        s.bridge.findings()->apply(Splice{3, 1, {timing}});

        // Opening rowMenu on row 3 exposes row 3's properties immediately (before Select answers).
        menuChanged.clear();
        s.bridge.openRowMenu(3);
        QCOMPARE(menuChanged.count(), 1);
        QCOMPARE(s.bridge.selected(), 0);
        QVERIFY(s.bridge.rowMenuValid());
        QVERIFY(s.bridge.rowMenuCanDecide());
        QVERIFY(!s.bridge.rowMenuCanEdit());
        QVERIFY(!s.bridge.rowMenuCanExpand());
        QVERIFY(!s.bridge.rowMenuExpanded());
        QVERIFY(!s.bridge.rowMenuCanCopy());
        QVERIFY(s.bridge.rowMenuCanRecheck());
        QVERIFY(syncAnswer(++count, 3));

        // Open rowMenu on member row 2 (E02), then splice a new row at index 0 shifting it to
        // row 3.
        const EntryView member2 = *s.bridge.findings()->at(2);
        const QString toggleMember2 = told(Action(Action::kToggleEntry{member2.key}));
        s.bridge.openRowMenu(2);
        QVERIFY(syncAnswer(++count, 2));
        QVERIFY(s.bridge.rowMenuValid());
        QVERIFY(s.bridge.rowMenuCanEdit());
        QVERIFY(s.bridge.rowMenuCanExpand());
        QVERIFY(s.bridge.rowMenuExpanded());
        QVERIFY(s.bridge.rowMenuCanCopy());

        EntryView prepended = *s.bridge.findings()->at(0);
        prepended.key = EntryKey(EntryKey::kRow{{888}});
        prepended.original = "prepended line";
        prepended.file = "/other/ep99.mkv";
        s.last->summary.selected = 3;
        emit s.bridge.eventArrived(
            Event(Event::kChanged{Splice{0, 0, {prepended}}, s.last->summary, {}, {}, {}, {}}));
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 5);
        QCOMPARE(s.bridge.findings()->rowOf(member2.key), 3);

        QClipboard *clipboard = QGuiApplication::clipboard();
        clipboard->clear();
        s.bridge.rowMenuCopy();
        QCOMPARE(clipboard->text(), text(member2.original));
        const qsizetype revealedBefore = s.bridge.revealed.size();
        s.bridge.rowMenuShowInFolder();
        QCOMPARE(s.bridge.revealed.mid(revealedBefore), QStringList{text(member2.file)});
        const qsizetype sentBefore = s.bridge.sent.size();
        s.bridge.rowMenuRecheck();
        s.bridge.rowMenuToggle();
        QCOMPARE(s.bridge.sent.mid(sentBefore),
                 (QStringList{"RecheckFile " + text(member2.file), toggleMember2}));
        count += 2;

        // Queued rowMenuAccept fires once Select answers (even after closeRowMenu hides the UI).
        s.bridge.openRowMenu(1);
        const uint64_t selectCount = ++count;
        const qsizetype beforeAccept = s.bridge.sent.size();
        s.bridge.rowMenuAccept();
        s.bridge.closeRowMenu();
        QVERIFY(!s.bridge.rowMenuValid());
        QCOMPARE(s.bridge.sent.mid(beforeAccept), QStringList());
        QVERIFY(syncAnswer(selectCount, 1));
        QCOMPARE(s.bridge.sent.mid(beforeAccept), QStringList{"Accept"});
        ++count;

        // Queued rowMenuReject fires even if Select answers via Event::kAnswered alone.
        s.bridge.openRowMenu(1);
        const uint64_t aloneCount = ++count;
        const qsizetype beforeReject = s.bridge.sent.size();
        s.bridge.rowMenuReject();
        s.answerAlone(aloneCount);
        QTRY_COMPARE(s.bridge.sent.mid(beforeReject), QStringList{"Reject"});
        ++count;

        // Queued rowMenuEdit sets editAt so editAnswered fires when Edit answers.
        QSignalSpy editAnswered(&s.bridge, &SessionBridge::editAnswered);
        s.bridge.openRowMenu(1);
        const uint64_t editSelect = ++count;
        s.bridge.rowMenuEdit();
        QVERIFY(syncAnswer(editSelect, 1));
        QCOMPARE(s.bridge.sent.last(), "Edit");
        s.answerAlone(++count);
        QTRY_COMPARE(editAnswered.count(), 1);

        // Immediate dispatch after menuSelectAt already answered (rowMenuClear / rowMenuPlay).
        s.bridge.openRowMenu(1);
        QVERIFY(syncAnswer(++count, 1));
        const qsizetype immediateFrom = s.bridge.sent.size();
        s.bridge.rowMenuClear();
        s.bridge.rowMenuPlay();
        QCOMPARE(s.bridge.sent.mid(immediateFrom), (QStringList{"Clear", "Play"}));
        count += 2;

        // Dropped when a question consumes Select before menuSelectAt, or when row disappears.
        s.bridge.openRowMenu(2);
        const uint64_t questionSelect = ++count;
        const qsizetype droppedFrom = s.bridge.sent.size();
        s.bridge.rowMenuAccept();
        s.last->summary.question = Question(Question::kRecheck{"Other", "claude"});
        QVERIFY(syncAnswer(count - 1, 1)); // question arrives before Select answers
        s.last->summary.question.reset();
        QVERIFY(syncAnswer(questionSelect, 1)); // Select consumed question, selection stayed at 1
        QCOMPARE(s.bridge.sent.mid(droppedFrom), QStringList());

        // Also dropped after menuSelectAt if Select had already been consumed (selectedEntry !=
        // key).
        s.bridge.rowMenuAccept();
        QCOMPARE(s.bridge.sent.mid(droppedFrom), QStringList());

        // Dropped when the clicked entry is spliced out before menuSelectAt.
        s.bridge.openRowMenu(0); // prepended row
        const uint64_t missingSelect = ++count;
        const qsizetype missingFrom = s.bridge.sent.size();
        s.bridge.rowMenuClear();
        s.last->summary.answered = missingSelect;
        s.last->summary.selected = 0;
        emit s.bridge.eventArrived(
            Event(Event::kChanged{Splice{0, 1, {}}, s.last->summary, {}, {}, {}, {}}));
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 4);
        QVERIFY(!s.bridge.rowMenuValid());
        s.bridge.rowMenuCopy();
        s.bridge.rowMenuShowInFolder();
        s.bridge.rowMenuRecheck();
        QCOMPARE(s.bridge.sent.mid(missingFrom), QStringList());

        // Cancelled when move() intervenes before menuSelectAt.
        s.bridge.openRowMenu(2);
        const uint64_t cancelledSelect = ++count;
        s.bridge.rowMenuPlay();
        s.bridge.move(1);
        ++count;
        const qsizetype afterMove = s.bridge.sent.size();
        QVERIFY(syncAnswer(cancelledSelect, 2));
        QCOMPARE(s.bridge.sent.mid(afterMove), QStringList());

        // Editing / quitting disables rowMenu decisions and recheck.
        s.bridge.openRowMenu(2);
        QVERIFY(s.bridge.rowMenuCanDecide());
        QVERIFY(s.bridge.rowMenuCanRecheck());
        s.last->summary.edit = Editing{member2.key, "edited"};
        QVERIFY(syncAnswer(++count, 2));
        QVERIFY(!s.bridge.rowMenuCanDecide());
        QVERIFY(!s.bridge.rowMenuCanEdit());
        QVERIFY(!s.bridge.rowMenuCanRecheck());
        QVERIFY(s.bridge.rowMenuCanExpand());
        s.bridge.quit();
        QVERIFY(!s.bridge.rowMenuCanExpand());

        // Invalid openRowMenu clears menu target; closeRowMenu / actions when closed are no-ops.
        s.bridge.openRowMenu(-1);
        QVERIFY(!s.bridge.rowMenuValid());
        s.bridge.closeRowMenu();
        s.bridge.rowMenuAccept();
    }

    // findNext matching the already-selected finding ends a greyed episode's log view even though
    // selection did not move, while a findNext miss preserves showingEpisode().
    void findNextMatchingAlreadySelectedRowEndsShowingEpisodeWhileMissPreservesIt() {
        Opened o({clean(), media()});
        QSignalSpy missed(&o.bridge, &SessionBridge::findMissed);
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        QCOMPARE(o.bridge.selected(), 0);
        const QString row0Word = text(o.bridge.findings()->at(0)->original);
        QVERIFY(row0Word != text(o.bridge.findings()->at(1)->original));

        o.bridge.openEpisode(0);
        QTRY_VERIFY(o.bridge.showingEpisode());
        QCOMPARE(o.bridge.selected(), 0);

        // Track summaryChanged emissions to verify miss never flickers showingEpisode() off.
        QList<bool> shownStates;
        connect(&o.bridge, &SessionBridge::summaryChanged, &o.bridge,
                [&] { shownStates << o.bridge.showingEpisode(); });

        o.bridge.findNext("no such words", false);
        QTRY_COMPARE(missed.count(), 1);
        QCOMPARE(missed[0][0].toBool(), true);
        QVERIFY(o.bridge.showingEpisode());
        QCOMPARE(o.bridge.selected(), 0);
        QVERIFY(!shownStates.contains(false));

        o.bridge.findNext(row0Word, false);
        QTRY_VERIFY(!o.bridge.showingEpisode());
        QTRY_COMPARE(missed.count(), 2);
        QCOMPARE(missed[1][0].toBool(), false);
        QCOMPARE(o.bridge.selected(), 0);
        QCOMPARE(o.bridge.episodeName(), QString());
        QCOMPARE(current(o.bridge), QStringList{"E01"});
    }

    // quit() and conflicting user actions cancel queued pendingMenu actions, trigger/settle
    // ignore menu actions while quitting or quitAskAt is active, and non-Quit questions arriving
    // while quitting do not surface in questionKind.
    void quitCancelsPendingMenuAndSuppressesNonQuitQuestionsWhileQuitting() {
        // 1. Conflicting direct action invokables clear pendingMenu.
        {
            StandIn s;
            s.bridge.start();
            QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
            s.holdOnceQuiet();
            QVERIFY(s.last && s.last->summary.file_selected);
            const uint64_t file = *s.last->summary.file_selected;
            auto count = static_cast<uint64_t>(s.bridge.sent.size());

            s.bridge.openRowMenu(1);
            const uint64_t selectAt = ++count;
            s.bridge.rowMenuAccept(); // queued pendingMenu
            const qsizetype beforeToggle = s.bridge.sent.size();
            s.bridge.toggle(); // must cancel pendingMenu
            ++count;
            QCOMPARE(s.bridge.sent.mid(beforeToggle), QStringList{"Toggle"});
            s.answer(selectAt, file, 1);
            QTRY_COMPARE(s.bridge.selected(), 1);
            QTest::qWait(50);
            QCOMPARE(s.bridge.sent.mid(beforeToggle), QStringList{"Toggle"});
        }

        // 2. Idle quit() cancels queued pendingMenu so nothing follows Interrupt, blocks new
        // menu triggers while quitting, and suppresses non-Quit questions arriving while quitting.
        {
            StandIn s;
            QSignalSpy questionSpy(&s.bridge, &SessionBridge::questionChanged);
            s.bridge.start();
            QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
            s.holdOnceQuiet();
            QVERIFY(s.last && s.last->summary.file_selected);
            const uint64_t file = *s.last->summary.file_selected;
            auto count = static_cast<uint64_t>(s.bridge.sent.size());

            s.bridge.openRowMenu(1);
            const uint64_t selectAt = ++count;
            s.bridge.rowMenuAccept(); // queued pendingMenu
            const qsizetype beforeQuit = s.bridge.sent.size();
            s.bridge.quit();
            ++count;
            QCOMPARE(s.bridge.sent.mid(beforeQuit), QStringList{"Interrupt"});
            QCOMPARE(s.bridge.statusLine(), "Quitting: waiting for review to end");

            // Triggering menu actions while quitting is blocked and leaves sent unchanged.
            s.bridge.rowMenuPlay();
            s.bridge.rowMenuAccept();
            QCOMPARE(s.bridge.sent.mid(beforeQuit), QStringList{"Interrupt"});

            // Even when Select answers, the cancelled Accept must never be sent.
            s.answer(selectAt, file, 1);
            QTRY_COMPARE(s.bridge.selected(), 1);
            QTest::qWait(50);
            QCOMPARE(s.bridge.sent.mid(beforeQuit), QStringList{"Interrupt"});

            // Non-Quit question arriving while quitting must not surface.
            s.last->summary.question = Question(Question::kApply{2, 1, 0});
            s.answer(count, file, 1);
            QTest::qWait(50);
            QCOMPARE(s.bridge.questionKind(), "");
            QCOMPARE(s.bridge.questionId(), 0);
            QCOMPARE(questionSpy.count(), 0);

            s.last->summary.question = Question(Question::kRecheck{"E01", "claude"});
            s.answer(count, file, 1);
            QTest::qWait(50);
            QCOMPARE(s.bridge.questionKind(), "");
            QCOMPARE(s.bridge.questionId(), 0);
            QCOMPARE(questionSpy.count(), 0);
        }

        // 3. Busy quit() (quitAskAt set) cancels queued pendingMenu and blocks menu triggers.
        {
            StandIn s;
            s.bridge.start();
            QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
            s.holdOnceQuiet();
            QVERIFY(s.last && s.last->summary.file_selected);
            const uint64_t file = *s.last->summary.file_selected;
            auto count = static_cast<uint64_t>(s.bridge.sent.size());

            s.last->summary.busy = true;
            s.answer(count, file, 0);
            QTRY_VERIFY(s.bridge.jobRunning());

            s.bridge.openRowMenu(1);
            const uint64_t selectAt = ++count;
            s.bridge.rowMenuAccept();
            const qsizetype beforeQuit = s.bridge.sent.size();
            s.bridge.quit();
            ++count;
            QCOMPARE(s.bridge.sent.mid(beforeQuit), QStringList{"Interrupt"});
            s.bridge.rowMenuAccept();
            QCOMPARE(s.bridge.sent.mid(beforeQuit), QStringList{"Interrupt"});

            s.answer(selectAt, file, 1);
            QTRY_COMPARE(s.bridge.selected(), 1);
            QTest::qWait(50);
            QCOMPARE(s.bridge.sent.mid(beforeQuit), QStringList{"Interrupt"});
        }

        // 4. Idle quit() while a non-Quit question is already open clears questionKind cleanly.
        {
            StandIn s;
            s.bridge.start();
            QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
            s.holdOnceQuiet();
            QVERIFY(s.last && s.last->summary.file_selected);
            const uint64_t file = *s.last->summary.file_selected;
            const auto count = static_cast<uint64_t>(s.bridge.sent.size());

            s.last->summary.question = Question(Question::kApply{2, 1, 0});
            s.answer(count, file, 0);
            QTRY_COMPARE(s.bridge.questionKind(), "apply");

            QSignalSpy questionSpy(&s.bridge, &SessionBridge::questionChanged);
            s.bridge.quit();
            QCOMPARE(s.bridge.questionKind(), "");
            QCOMPARE(questionSpy.count(), 1);
            QCOMPARE(s.bridge.sent.last(), "Interrupt");
        }
    }

    // Job progress properties track scan/apply determinate fractions and indeterminate states,
    // jobCancelling disables canRecheck and rowMenuCanRecheck with rowMenuChanged, spentLines
    // reflects summary.spent, cancelJob guards !session and quitting, and nativeShortcut respects
    // KeyNames.
    void jobProgressCancelSpentLinesAndNativeShortcut() {
        StandIn s;
        QVERIFY(!s.bridge.jobCancelling());
        QVERIFY(!s.bridge.jobProgressIndeterminate());
        QCOMPARE(s.bridge.jobProgressValue(), 0.0);
        QCOMPARE(s.bridge.spentLines(), QStringList{});

        // cancelJob before start() is a no-op.
        s.bridge.cancelJob();
        QCOMPARE(s.bridge.sent, QStringList{});

        // nativeShortcut uses QKeySequence::NativeText and KeyNames when installed.
        {
            const KeyNames keyNames;
#ifdef Q_OS_MACOS
            QCOMPARE(s.bridge.nativeShortcut("Return"), "↵");
#else
            QCOMPARE(s.bridge.nativeShortcut("Return"), "⏎");
#endif
            QCOMPARE(s.bridge.nativeShortcut("Ctrl+O"),
                     QKeySequence(QStringLiteral("Ctrl+O")).toString(QKeySequence::NativeText));
        }

        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.holdOnceQuiet();
        QVERIFY(s.last && s.last->summary.file_selected);
        const uint64_t file = *s.last->summary.file_selected;
        const auto count = static_cast<uint64_t>(s.bridge.sent.size());
        const Spent emptySpent{0, 0, 0, 0, 0, 0.0};

        QSignalSpy summaryChanged(&s.bridge, &SessionBridge::summaryChanged);
        const auto applySummary = [&](const Summary &next) {
            const qsizetype before = summaryChanged.count();
            s.last->summary = next;
            s.answer(count, file, 0);
            return QTest::qWaitFor([&] { return summaryChanged.count() > before; });
        };

        s.bridge.openRowMenu(0);
        QVERIFY(s.bridge.rowMenuValid());
        QVERIFY(s.bridge.rowMenuCanRecheck());
        QSignalSpy rowMenuChanged(&s.bridge, &SessionBridge::rowMenuChanged);

        // Busy without job detail is indeterminate.
        Summary next = s.last->summary;
        next.busy = true;
        next.job.reset();
        QVERIFY(applySummary(next));
        QVERIFY(s.bridge.jobProgressIndeterminate());
        QCOMPARE(s.bridge.jobProgressValue(), 0.0);

        // Single-episode scan Reading -> indeterminate.
        next.job = Job(Job::kScanning{"r1",
                                      true,
                                      0,
                                      1,
                                      0,
                                      0,
                                      {UnderWay{"E01", Checking(Checking::kReading{})}},
                                      emptySpent,
                                      false});
        QVERIFY(applySummary(next));
        QVERIFY(!s.bridge.jobCancelling());
        QVERIFY(s.bridge.jobProgressIndeterminate());
        QCOMPARE(s.bridge.jobProgressValue(), 0.0);
        QVERIFY(s.bridge.canRecheck());
        QVERIFY(s.bridge.rowMenuCanRecheck());

        // Single-episode scan Asking with zero chunks -> indeterminate.
        next.job = Job(Job::kScanning{"r1",
                                      true,
                                      0,
                                      1,
                                      0,
                                      0,
                                      {UnderWay{"E01", Checking(Checking::kAsking{0, 0})}},
                                      emptySpent,
                                      false});
        QVERIFY(applySummary(next));
        QVERIFY(s.bridge.jobProgressIndeterminate());
        QCOMPARE(s.bridge.jobProgressValue(), 0.0);

        // Single-episode scan Asking {2, 5} -> determinate 0.4.
        next.job = Job(Job::kScanning{"r1",
                                      true,
                                      0,
                                      1,
                                      0,
                                      0,
                                      {UnderWay{"E01", Checking(Checking::kAsking{2, 5})}},
                                      emptySpent,
                                      false});
        QVERIFY(applySummary(next));
        QVERIFY(!s.bridge.jobProgressIndeterminate());
        QCOMPARE(s.bridge.jobProgressValue(), 0.4);

        // Multi-episode scan (queued: 4, done: 1) -> determinate 0.25.
        next.job = Job(Job::kScanning{"r1", false, 1, 4, 0, 2, {}, emptySpent, false});
        QVERIFY(applySummary(next));
        QVERIFY(!s.bridge.jobProgressIndeterminate());
        QCOMPARE(s.bridge.jobProgressValue(), 0.25);
        QVERIFY(s.bridge.canRecheck());
        QVERIFY(s.bridge.rowMenuCanRecheck());

        // Cancelling scan disables canRecheck and rowMenuCanRecheck (emitting rowMenuChanged).
        rowMenuChanged.clear();
        next.job = Job(Job::kScanning{"r1", false, 1, 4, 0, 2, {}, emptySpent, true});
        QVERIFY(applySummary(next));
        QVERIFY(s.bridge.jobCancelling());
        QVERIFY(rowMenuChanged.count() >= 1);
        QVERIFY(!s.bridge.canRecheck());
        QVERIFY(!s.bridge.rowMenuCanRecheck());
        QVERIFY(!s.bridge.jobProgressIndeterminate());
        QCOMPARE(s.bridge.jobProgressValue(), 0.25);

        // Clamped above 1.0 when done exceeds queued.
        next.job = Job(Job::kScanning{"r1", false, 5, 4, 0, 2, {}, emptySpent, true});
        QVERIFY(applySummary(next));
        QCOMPARE(s.bridge.jobProgressValue(), 1.0);

        // ScanCancelled resets running/cancelling/progress and re-enables recheck.
        next.busy = false;
        next.job =
            Job(Job::kScanCancelled{true, ScanSummary{"r1", 4, 1, 0, 0, 2, 0, emptySpent, {}}});
        QVERIFY(applySummary(next));
        QVERIFY(!s.bridge.jobRunning());
        QVERIFY(!s.bridge.jobCancelling());
        QVERIFY(!s.bridge.jobProgressIndeterminate());
        QCOMPARE(s.bridge.jobProgressValue(), 0.0);
        QVERIFY(s.bridge.canRecheck());
        QVERIFY(s.bridge.rowMenuCanRecheck());
        QVERIFY(s.bridge.toolbarSubtitle().startsWith("Check canceled"));

        // Single-episode apply (queued: 1, done: 0) -> indeterminate.
        QVERIFY(!s.bridge.jobMutatingApply());
        next.busy = true;
        next.job = Job(Job::kPreparingApply{ApplyKind::kApply, false});
        QVERIFY(applySummary(next));
        QVERIFY(s.bridge.jobApplying());
        QVERIFY(s.bridge.jobMutatingApply());
        next.job = Job(Job::kApplying{ApplyKind::kApply, 0, 1,
                                      ApplyAt(ApplyAt::kOn{"E01", ApplyStage::kRemux}),
                                      ApplySummary{}, false});
        QVERIFY(applySummary(next));
        QVERIFY(s.bridge.jobMutatingApply());
        QVERIFY(s.bridge.jobProgressIndeterminate());
        QCOMPARE(s.bridge.jobProgressValue(), 0.0);
        QVERIFY(!s.bridge.jobCancelling());

        // Multi-episode apply (queued: 3, done: 2) -> determinate 2.0 / 3.0.
        next.job = Job(Job::kApplying{ApplyKind::kApply, 2, 3,
                                      ApplyAt(ApplyAt::kOn{"E03", ApplyStage::kPlan}),
                                      ApplySummary{}, false});
        QVERIFY(applySummary(next));
        QVERIFY(!s.bridge.jobProgressIndeterminate());
        QCOMPARE(s.bridge.jobProgressValue(), 2.0 / 3.0);
        QVERIFY(!s.bridge.jobCancelling());

        // Cancelling apply sets jobCancelling and keeps progress.
        next.job = Job(Job::kApplying{ApplyKind::kDryRun, 2, 3,
                                      ApplyAt(ApplyAt::kOn{"E03", ApplyStage::kPlan}),
                                      ApplySummary{}, true});
        QVERIFY(applySummary(next));
        QVERIFY(!s.bridge.jobMutatingApply());
        QVERIFY(s.bridge.jobCancelling());
        QVERIFY(!s.bridge.canRecheck());
        QVERIFY(!s.bridge.rowMenuCanRecheck());
        QCOMPARE(s.bridge.jobProgressValue(), 2.0 / 3.0);

        // ApplyCancelled clears cancelling/progress and re-enables recheck.
        next.busy = false;
        next.job = Job(Job::kApplyCancelled{
            ApplyKind::kDryRun, ApplySummary{1, 0, 0, 0, 0, 0}, {}, std::nullopt});
        QVERIFY(applySummary(next));
        QVERIFY(!s.bridge.jobRunning());
        QVERIFY(!s.bridge.jobApplying());
        QVERIFY(!s.bridge.jobCancelling());
        QVERIFY(!s.bridge.jobProgressIndeterminate());
        QCOMPARE(s.bridge.jobProgressValue(), 0.0);
        QVERIFY(s.bridge.canRecheck());
        QVERIFY(s.bridge.rowMenuCanRecheck());
        QVERIFY(s.bridge.toolbarSubtitle().startsWith("Preview canceled"));

        // spentLines reflects summary.spent.
        QCOMPARE(s.bridge.spentLines(), QStringList{});
        next.spent = Spent{2, 0, 1500, 250, 2, 0.015};
        QVERIFY(applySummary(next));
        QCOMPARE(s.bridge.spentLines(),
                 (QStringList{"2 calls", "1.50k in / 250 out tokens", "$0.015 at API prices"}));

        // cancelJob sends CancelJob while active, and becomes a no-op once quitting.
        const qsizetype beforeCancel = s.bridge.sent.size();
        s.bridge.cancelJob();
        QCOMPARE(s.bridge.sent.mid(beforeCancel), QStringList{"CancelJob"});
        s.bridge.quit();
        const qsizetype afterQuit = s.bridge.sent.size();
        s.bridge.cancelJob();
        QCOMPARE(s.bridge.sent.mid(afterQuit), QStringList{});
    }

    void emptyStoreSessionHasNoReviewAndQuitsCleanly() {
        QTemporaryDir dir;
        QVERIFY(dir.isValid());
        const ScopedEnv dbEnv("SUBCHECK_DB", dir.filePath("subcheck.db").toUtf8());
        const ScopedEnv stateEnv("XDG_STATE_HOME", dir.filePath("state").toUtf8());

        Opened o({});
        QVERIFY(!o.bridge.hasReview());
        QVERIFY(!o.bridge.canStartScan());
        QVERIFY(!o.bridge.canOpenApply());
        QVERIFY(!o.bridge.canPlayPause());
        QCOMPARE(o.bridge.title(), "subcheck");

        QSignalSpy finished(&o.bridge, &SessionBridge::finished);
        o.bridge.start();
        QTRY_VERIFY(o.bridge.canStartScan());
        QVERIFY(!o.bridge.hasReview());
        QVERIFY(o.bridge.canOpenApply());
        QCOMPARE(o.bridge.applyFixesCount(), 0);
        QCOMPARE(o.bridge.applyFilesCount(), 0);
        QCOMPARE(o.bridge.applyAlreadyCount(), 0);
        QCOMPARE(o.bridge.applyCommands(), QStringList{});
        QCOMPARE(o.bridge.applyCheckHint(), "");
        QCOMPARE(o.bridge.title(), "Subcheck");
        QCOMPARE(o.bridge.counts(), "");
        QCOMPARE(o.bridge.heading(), "");
        QCOMPARE(o.bridge.emptyWords(), "");
        QCOMPARE(o.bridge.toolbarSubtitle(), "");
        QCOMPARE(o.bridge.statusLine(), "");
        QVERIFY(!o.bridge.canRecheck());
        QVERIFY(!o.bridge.canApply());
        QVERIFY(!o.bridge.canPlayPause());
        QVERIFY(!o.bridge.canEdit());
        QVERIFY(!o.bridge.canExpand());
        QVERIFY(!o.bridge.canCopy());
        QCOMPARE(o.bridge.findings()->rowCount(), 0);
        QCOMPARE(o.bridge.folders()->rowCount(), 0);

        o.bridge.quit();
        QTRY_COMPARE(finished.count(), 1);
        QCOMPARE(finished[0][0].toInt(), 0);
        QCOMPARE(o.out.str(), "");
        QCOMPARE(o.err.str(), "");
    }

    void loadScanConfigAndUrlHelpers() {
        QTemporaryDir dir;
        QVERIFY(dir.isValid());
        const QString cfgPath = dir.filePath("config.toml");
        const ScopedEnv cfgEnv("SUBCHECK_CONFIG", cfgPath.toUtf8());

        {
            QFile f(cfgPath);
            QVERIFY(f.open(QIODevice::WriteOnly | QIODevice::Truncate));
            f.write("default = \"local\"\n\n"
                    "[llm.local]\ncommand = \"echo\"\n\n"
                    "[llm.extra]\ncommand = \"echo\"\n");
        }

        Opened o({media()});
        const QVariantMap valid = o.bridge.loadScanConfig();
        QCOMPARE(valid.value("entries").toStringList(), (QStringList{"extra", "local"}));
        QCOMPARE(valid.value("defaultLlm").toString(), "local");
        QCOMPARE(valid.value("presets").toStringList(), (QStringList{"claude", "gpt"}));
        QCOMPARE(valid.value("configError").toString(), "");
        QCOMPARE(valid.value("asrConfigured").toBool(), false);
        QCOMPARE(valid.value("asrEnabled").toBool(), false);

        {
            QFile f(cfgPath);
            QVERIFY(f.open(QIODevice::WriteOnly | QIODevice::Truncate));
            f.write("default = \"local\"\n\n"
                    "[llm.local]\ncommand = \"echo\"\n\n"
                    "[asr]\ncommand = \"echo\"\n");
        }
        const QVariantMap withAsr = o.bridge.loadScanConfig();
        QCOMPARE(withAsr.value("configError").toString(), "");
        QCOMPARE(withAsr.value("asrConfigured").toBool(), true);
        QCOMPARE(withAsr.value("asrEnabled").toBool(), true);

        {
            QFile f(cfgPath);
            QVERIFY(f.open(QIODevice::WriteOnly | QIODevice::Truncate));
            f.write("default = \"local\"\n\n"
                    "[llm.local]\ncommand = \"echo\"\n\n"
                    "[asr]\nenabled = false\ncommand = \"echo\"\n");
        }
        const QVariantMap asrDisabled = o.bridge.loadScanConfig();
        QCOMPARE(asrDisabled.value("configError").toString(), "");
        QCOMPARE(asrDisabled.value("asrConfigured").toBool(), true);
        QCOMPARE(asrDisabled.value("asrEnabled").toBool(), false);

        {
            QFile f(cfgPath);
            QVERIFY(f.open(QIODevice::WriteOnly | QIODevice::Truncate));
            f.write("not valid toml = [\n");
        }
        const QVariantMap invalid = o.bridge.loadScanConfig();
        QVERIFY(!invalid.value("configError").toString().isEmpty());
        QCOMPARE(invalid.value("defaultLlm").toString(), "claude");
        QCOMPARE(invalid.value("presets").toStringList(), (QStringList{"claude", "gpt"}));
        QCOMPARE(invalid.value("asrConfigured").toBool(), false);
        QCOMPARE(invalid.value("asrEnabled").toBool(), false);

        QCOMPARE(o.bridge.urlToLocalPath(QUrl::fromLocalFile("/tmp/show folder/ep 01.mkv")),
                 "/tmp/show folder/ep 01.mkv");
        QCOMPARE(o.bridge.urlToLocalPath(QUrl("file:///tmp/a%20b/")), "/tmp/a b");
        QCOMPARE(o.bridge.urlToLocalPath(QUrl("https://example.com/file.mkv")), "");
        QCOMPARE(o.bridge.urlToLocalPath(QUrl()), "");
        const QList<QUrl> urls{
            QUrl::fromLocalFile("/tmp/one"),
            QUrl("https://example.com/skip"),
            QUrl("file:///tmp/two%20folder/"),
            QUrl(),
        };
        QCOMPARE(o.bridge.urlsToLocalPaths(urls), (QStringList{"/tmp/one", "/tmp/two folder"}));
        QCOMPARE(o.bridge.localPathToUrl("  /tmp/show folder/ep #1.ass "),
                 QUrl::fromLocalFile("/tmp/show folder/ep #1.ass"));
        QCOMPARE(o.bridge.urlToLocalPath(o.bridge.localPathToUrl("/tmp/show folder/ep #1.ass")),
                 "/tmp/show folder/ep #1.ass");
        QCOMPARE(o.bridge.localPathToUrl("   "), QUrl());
    }

    void preparingScanProgressAndCapabilities() {
        StandIn s;
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.holdOnceQuiet();
        QVERIFY(s.bridge.hasReview());
        QVERIFY(s.bridge.canStartScan());
        QVERIFY(s.last && s.last->summary.file_selected);
        const uint64_t file = *s.last->summary.file_selected;
        const auto count = static_cast<uint64_t>(s.bridge.sent.size());

        QSignalSpy summaryChanged(&s.bridge, &SessionBridge::summaryChanged);
        const auto applySummary = [&](const Summary &next) {
            const qsizetype before = summaryChanged.count();
            s.last->summary = next;
            s.answer(count, file, 0);
            return QTest::qWaitFor([&] { return summaryChanged.count() > before; });
        };

        s.bridge.openRowMenu(0);
        QVERIFY(s.bridge.rowMenuCanRecheck());
        QVERIFY(!s.bridge.jobPreparing());

        Summary next = s.last->summary;
        next.busy = true;
        next.job = Job(Job::kPreparingScan{PrepareStage(PrepareStage::kScanningFolders{}), false});
        QVERIFY(applySummary(next));
        QVERIFY(s.bridge.jobRunning());
        QVERIFY(s.bridge.jobPreparing());
        QVERIFY(!s.bridge.jobCancelling());
        QVERIFY(s.bridge.jobProgressIndeterminate());
        QCOMPARE(s.bridge.jobProgressValue(), 0.0);
        QVERIFY(!s.bridge.canRecheck());
        QVERIFY(!s.bridge.rowMenuCanRecheck());
        QVERIFY(!s.bridge.canStartScan());
        QCOMPARE(s.bridge.toolbarSubtitle(), "Scanning folders…");

        next.job = Job(Job::kPreparingScan{PrepareStage(PrepareStage::kStarting{}), true});
        QVERIFY(applySummary(next));
        QVERIFY(s.bridge.jobPreparing());
        QVERIFY(s.bridge.jobCancelling());
        QVERIFY(s.bridge.jobProgressIndeterminate());
        QCOMPARE(s.bridge.toolbarSubtitle(), "Canceling check…");

        next.job =
            Job(Job::kScanning{"r1", false, 0, 2, 0, 0, {}, Spent{0, 0, 0, 0, 0, 0.0}, false});
        QVERIFY(applySummary(next));
        QVERIFY(!s.bridge.jobPreparing());
        QVERIFY(s.bridge.canRecheck());
        QVERIFY(s.bridge.rowMenuCanRecheck());

        // On an empty review (!has_review), toolbarSubtitle shows jobText only while busy.
        next.has_review = false;
        next.job = Job(Job::kPreparingScan{PrepareStage(PrepareStage::kStarting{}), false});
        QVERIFY(applySummary(next));
        QVERIFY(!s.bridge.hasReview());
        QVERIFY(s.bridge.jobPreparing());
        QCOMPARE(s.bridge.toolbarSubtitle(), "Starting check…");

        next.busy = false;
        next.job.reset();
        QVERIFY(applySummary(next));
        QVERIFY(!s.bridge.jobPreparing());
        QCOMPARE(s.bridge.toolbarSubtitle(), "");
        QVERIFY(s.bridge.canStartScan());
    }

    void startScanIgnoresEmptyPathsAndNormalizesBlankLlmAndLangs() {
        Opened o({media()});
        o.bridge.startScan({}, "claude", "eng", false);
        o.bridge.startScan({""}, "claude", "eng", false);
        QCOMPARE(o.bridge.sent, QStringList{});

        o.bridge.startScan({"/tmp/show"}, "  ", "", false);
        o.bridge.startScan({"/tmp/show"}, "claude", "eng", false, true, false);
        o.bridge.startScan({"/tmp/show"}, "", "eng", true, true, true);
        QCOMPARE(o.bridge.sent,
                 (QStringList{
                     "StartScan paths=[/tmp/show] llm=<default> langs=[]",
                     "StartScan paths=[/tmp/show] llm=claude langs=[eng] asr",
                     "StartScan paths=[/tmp/show] llm=<default> langs=[eng] force asr asr_only",
                 }));
    }

    void playRetimeCueAndToggleRetimeSkipSendActions() {
        Opened o({media()});
        o.bridge.start();
        QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
        const qsizetype before = o.bridge.sent.size();

        o.bridge.playRetimeCue(-1);
        o.bridge.toggleRetimeSkip(-2);
        QCOMPARE(o.bridge.sent.mid(before), QStringList{});

        o.bridge.playRetimeCue(3);
        o.bridge.toggleRetimeSkip(3);
        QCOMPARE(o.bridge.sent.mid(before), (QStringList{"PlayRetimeCue 3", "ToggleRetimeSkip 3"}));

        QClipboard *clipboard = QGuiApplication::clipboard();
        clipboard->setText("keep-me");
        const int at = o.bridge.selected();
        QVERIFY(o.bridge.canCopyAt(at));

        EntryView asr = *o.bridge.findings()->at(at);
        asr.check = Check::kAsr;
        asr.original = "asr retime summary text";
        QVERIFY(o.bridge.findings()->apply(Splice{static_cast<uint64_t>(at), 1, {asr}}));
        QVERIFY(!o.bridge.canCopy());
        QVERIFY(!o.bridge.canCopyAt(at));
        o.bridge.copyLine(at);
        QCOMPARE(clipboard->text(), "keep-me");

        o.bridge.openRowMenu(at);
        QVERIFY(o.bridge.rowMenuValid());
        QVERIFY(!o.bridge.rowMenuCanCopy());
        o.bridge.rowMenuCopy();
        QCOMPARE(clipboard->text(), "keep-me");
    }

    void runApplyPreparingCountsCommandsAndCopyText() {
        StandIn s;
        s.bridge.start();
        QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
        s.holdOnceQuiet();
        QVERIFY(s.last && s.last->summary.file_selected);
        const uint64_t file = *s.last->summary.file_selected;
        const auto count = static_cast<uint64_t>(s.bridge.sent.size());

        QVERIFY(s.bridge.canOpenApply());
        QVERIFY(!s.bridge.canApply());

        // runApply dispatches every targetKind/mode combination and ignores invalid ones.
        const qsizetype beforeRun = s.bridge.sent.size();
        s.bridge.runApply("current", "", "apply", false, true, "", true);
        s.bridge.runApply("folder", "/m/Show", "tracksOnly", true, false, "/tmp/out", false);
        s.bridge.runApply("path", "/m/Show/E01.mkv", "check", true, true, "", false);
        s.bridge.runApply("path", "   ", "dryRun", true, false, "", false);
        s.bridge.runApply("unknown", "/m/Show", "apply", true, false, "", false);
        s.bridge.runApply("current", "", "unknown", true, false, "", false);
        QCOMPARE(s.bridge.sent.mid(beforeRun),
                 (QStringList{
                     "RunApply target=current mode=apply backup=false full=true karaoke",
                     "RunApply target=folder=/m/Show mode=tracksOnly dir=/tmp/out",
                     "RunApply target=paths=[/m/Show/E01.mkv] mode=check full=true",
                     "RunApply target=paths=[] mode=dryRun",
                 }));

        QSignalSpy summaryChanged(&s.bridge, &SessionBridge::summaryChanged);
        const auto applySummary = [&](const Summary &next) {
            const qsizetype before = summaryChanged.count();
            s.last->summary = next;
            s.answer(count, file, 0);
            return QTest::qWaitFor([&] { return summaryChanged.count() > before; });
        };

        // Apply counts track Summary.{accepted, apply_files, apply_already}.
        Summary next = s.last->summary;
        next.accepted = 5;
        next.apply_files = 3;
        next.apply_already = 2;
        QVERIFY(applySummary(next));
        QCOMPARE(s.bridge.applyFixesCount(), 5);
        QCOMPARE(s.bridge.applyFilesCount(), 3);
        QCOMPARE(s.bridge.applyAlreadyCount(), 2);

        // Editing disables canOpenApply.
        next.edit = Editing{s.bridge.findings()->at(0)->key, "wording"};
        QVERIFY(applySummary(next));
        QVERIFY(!s.bridge.canOpenApply());
        next.edit.reset();
        QVERIFY(applySummary(next));
        QVERIFY(s.bridge.canOpenApply());

        // PreparingApply sets jobPreparing, jobApplying, jobProgressIndeterminate, and disables
        // canOpenApply / canRecheck / rowMenuCanRecheck.
        s.bridge.openRowMenu(0);
        QVERIFY(s.bridge.rowMenuCanRecheck());
        next.busy = true;
        next.job = Job(Job::kPreparingApply{ApplyKind::kTracksOnly, false});
        QVERIFY(applySummary(next));
        QVERIFY(s.bridge.jobRunning());
        QVERIFY(s.bridge.jobPreparing());
        QVERIFY(s.bridge.jobApplying());
        QVERIFY(!s.bridge.jobMutatingApply());
        QVERIFY(!s.bridge.jobCancelling());
        QVERIFY(s.bridge.jobProgressIndeterminate());
        QCOMPARE(s.bridge.jobProgressValue(), 0.0);
        QVERIFY(!s.bridge.canOpenApply());
        QVERIFY(!s.bridge.canRecheck());
        QVERIFY(!s.bridge.rowMenuCanRecheck());
        QCOMPARE(s.bridge.toolbarSubtitle(), "Loading folder…");

        next.job = Job(Job::kPreparingApply{ApplyKind::kTracksOnly, true});
        QVERIFY(applySummary(next));
        QVERIFY(s.bridge.jobCancelling());
        QCOMPARE(s.bridge.toolbarSubtitle(), "Canceling…");

        // ApplyDone with commands populates applyCommands and applyCheckHint.
        next.busy = false;
        next.job = Job(Job::kApplyDone{ApplyKind::kTracksOnly,
                                       ApplySummary{2, 0, 0, 0, 0, 0},
                                       {"mkvmerge -o a.mkv", "mkvmerge -o b.mkv"},
                                       "subcheck apply r --check"});
        QVERIFY(applySummary(next));
        QVERIFY(!s.bridge.jobPreparing());
        QVERIFY(!s.bridge.jobApplying());
        QVERIFY(s.bridge.canOpenApply());
        QCOMPARE(s.bridge.applyCommands(), (QStringList{"mkvmerge -o a.mkv", "mkvmerge -o b.mkv"}));
        QCOMPARE(s.bridge.applyCheckHint(), "subcheck apply r --check");

        // ApplyCancelled with commands also exposes them; empty commands clears both even if hint
        // were set.
        next.job = Job(Job::kApplyCancelled{ApplyKind::kTracksOnly,
                                            ApplySummary{1, 0, 0, 0, 0, 0},
                                            {"mkvmerge -o a.mkv"},
                                            "subcheck apply r --check --karaoke"});
        QVERIFY(applySummary(next));
        QCOMPARE(s.bridge.applyCommands(), QStringList{"mkvmerge -o a.mkv"});
        QCOMPARE(s.bridge.applyCheckHint(), "subcheck apply r --check --karaoke");

        next.job = Job(Job::kApplyDone{
            ApplyKind::kTracksOnly, ApplySummary{0, 1, 0, 0, 0, 0}, {}, "should stay hidden"});
        QVERIFY(applySummary(next));
        QCOMPARE(s.bridge.applyCommands(), QStringList{});
        QCOMPARE(s.bridge.applyCheckHint(), "");

        // Starting another job clears commands and hint automatically.
        next.job = Job(Job::kApplyDone{ApplyKind::kTracksOnly,
                                       ApplySummary{1, 0, 0, 0, 0, 0},
                                       {"mkvmerge -o a.mkv"},
                                       "subcheck apply r --check"});
        QVERIFY(applySummary(next));
        QCOMPARE(s.bridge.applyCommands().size(), 1);
        next.busy = true;
        next.job = Job(Job::kApplying{ApplyKind::kCheck, 0, 1, ApplyAt(ApplyAt::kStarting{}),
                                      ApplySummary{}, false});
        QVERIFY(applySummary(next));
        QVERIFY(!s.bridge.jobMutatingApply());
        QCOMPARE(s.bridge.applyCommands(), QStringList{});
        QCOMPARE(s.bridge.applyCheckHint(), "");

        // copyText writes plain text to clipboard.
        QClipboard *clipboard = QGuiApplication::clipboard();
        clipboard->clear();
        s.bridge.copyText("mkvmerge -o a.mkv\nmkvmerge -o b.mkv");
        QCOMPARE(clipboard->text(), "mkvmerge -o a.mkv\nmkvmerge -o b.mkv");

        // Quitting disables canOpenApply.
        next.busy = false;
        next.job.reset();
        QVERIFY(applySummary(next));
        QVERIFY(s.bridge.canOpenApply());
        s.bridge.quit();
        QVERIFY(!s.bridge.canOpenApply());
    }

    void currentReviewPathsAndCurrentEpisodePathTrackActiveView() {
        const QString cleanFile = QString::fromStdString(clean()) + "/typos.mkv";
        const QString e01File = QString::fromStdString(media()) + "/typos - E01.mkv";
        const QString e02File = QString::fromStdString(media()) + "/typos - E02.mkv";

        // 1. Empty store launch: !hasReview -> empty paths and empty episode path.
        {
            QTemporaryDir dir;
            QVERIFY(dir.isValid());
            const ScopedEnv dbEnv("SUBCHECK_DB", dir.filePath("subcheck.db").toUtf8());
            const ScopedEnv stateEnv("XDG_STATE_HOME", dir.filePath("state").toUtf8());

            Opened empty({});
            QCOMPARE(empty.bridge.currentReviewPaths(), QStringList{});
            QCOMPARE(empty.bridge.currentEpisodePath(), QString());

            empty.bridge.start();
            QTRY_VERIFY(empty.bridge.canStartScan());
            QVERIFY(!empty.bridge.hasReview());
            QCOMPARE(empty.bridge.currentReviewPaths(), QStringList{});
            QCOMPARE(empty.bridge.currentEpisodePath(), QString());
        }

        // 2. Folder view -> exact view_paths; switchView to single-run (of_paths == false) ->
        //    EpisodesModel paths; single-file OpenView -> that 1 file path.
        {
            Opened o({media()});
            QCOMPARE(o.bridge.currentReviewPaths(), QStringList{});
            QCOMPARE(o.bridge.currentEpisodePath(), QString());

            o.bridge.start();
            QTRY_COMPARE(o.bridge.findings()->rowCount(), 2);
            QVERIFY(o.bridge.hasReview());
            QCOMPARE(o.bridge.currentReviewPaths(), QStringList{QString::fromStdString(media())});
            QCOMPARE(o.bridge.currentEpisodePath(), e01File);

            o.bridge.switchView();
            QTRY_COMPARE(o.bridge.switchLabel(), "Show Folders");
            QCOMPARE(o.bridge.currentReviewPaths(), (QStringList{e01File, e02File}));
            QCOMPARE(o.bridge.currentEpisodePath(), e01File);

            o.bridge.switchView();
            QTRY_COMPARE(o.bridge.switchLabel(), "Show Newest Check");
            QCOMPARE(o.bridge.currentReviewPaths(), QStringList{QString::fromStdString(media())});

            o.bridge.send(Action(Action::kOpenView{{e02File.toStdString()}}));
            QTRY_COMPARE(o.bridge.episodes()->rowCount(), 1);
            QCOMPARE(o.bridge.currentReviewPaths(), QStringList{e02File});
            QCOMPARE(o.bridge.currentEpisodePath(), e02File);
        }

        // 3. Multi-folder view + episode marking across multi-episode rows and greyed episodes.
        {
            Opened multi({clean(), media()});
            multi.bridge.start();
            QTRY_COMPARE(multi.bridge.findings()->rowCount(), 2);
            QCOMPARE(
                multi.bridge.currentReviewPaths(),
                (QStringList{QString::fromStdString(clean()), QString::fromStdString(media())}));
            QCOMPARE(multi.bridge.currentEpisodePath(), e01File);

            multi.bridge.openEpisode(2);
            QTRY_COMPARE(multi.bridge.episodeName(), "E02");
            QCOMPARE(multi.bridge.currentEpisodePath(), e02File);

            multi.bridge.openEpisode(0);
            QTRY_VERIFY(multi.bridge.showingEpisode());
            QCOMPARE(multi.bridge.currentEpisodePath(), cleanFile);
        }

        // 4. Clean run with no findings: empty episode path until a greyed episode is clicked.
        {
            Opened emptyRun({clean()});
            emptyRun.bridge.start();
            QTRY_COMPARE(emptyRun.bridge.emptyWords(), "No findings in this run");
            QCOMPARE(emptyRun.bridge.currentReviewPaths(),
                     QStringList{QString::fromStdString(clean())});
            QCOMPARE(emptyRun.bridge.currentEpisodePath(), QString());

            emptyRun.bridge.openEpisode(0);
            QTRY_VERIFY(emptyRun.bridge.showingEpisode());
            QCOMPARE(emptyRun.bridge.currentEpisodePath(), cleanFile);
        }

        // 5. Transitioning !hasReview clears both currentReviewPaths and currentEpisodePath.
        {
            StandIn s;
            s.bridge.start();
            QTRY_COMPARE(s.bridge.findings()->rowCount(), 2);
            s.holdOnceQuiet();
            QVERIFY(s.last && s.last->summary.file_selected);
            QCOMPARE(s.bridge.currentEpisodePath(), e01File);

            const uint64_t file = *s.last->summary.file_selected;
            const auto count = static_cast<uint64_t>(s.bridge.sent.size());
            Summary next = s.last->summary;
            next.has_review = false;
            next.view_paths.clear();
            s.last->summary = next;
            s.answer(count, file, 0);
            QTRY_VERIFY(!s.bridge.hasReview());
            QCOMPARE(s.bridge.currentReviewPaths(), QStringList{});
            QCOMPARE(s.bridge.currentEpisodePath(), QString());
        }
    }

    void filterDroppableScanPathsAndScanDirForPath() {
        QTemporaryDir root;
        QVERIFY(root.isValid());

        const QString showDir = root.filePath("Show A");
        const QString dotTxtDir = root.filePath("Folder.txt");
        QVERIFY(QDir().mkpath(showDir));
        QVERIFY(QDir().mkpath(dotTxtDir));

        const QString mkvLower = root.filePath("ep01.mkv");
        const QString mkvUpper = showDir + "/EP02.MKV";
        const QString mkvMixed = showDir + "/ep03.Mkv";
        const QString srtFile = root.filePath("ep01.srt");
        const QString assFile = root.filePath("ep01.ass");
        const QString txtFile = root.filePath("notes.txt");
        const QString mp4File = root.filePath("ep01.mp4");
        const QString bakFile = root.filePath("ep01.mkv.bak");
        const QString missingMkv = root.filePath("missing.mkv");
        const QString missingDir = root.filePath("missing-dir");

        for (const QString &file :
             {mkvLower, mkvUpper, mkvMixed, srtFile, assFile, txtFile, mp4File, bakFile}) {
            QFile f(file);
            QVERIFY(f.open(QIODevice::WriteOnly));
            f.write("x");
        }

        Opened o({media()});
        const QList<QUrl> urls{
            QUrl(),
            QUrl("https://example.com/remote.mkv"),
            QUrl::fromLocalFile(srtFile),
            QUrl::fromLocalFile(showDir + "/"),
            QUrl::fromLocalFile(assFile),
            QUrl::fromLocalFile(mkvLower),
            QUrl::fromLocalFile(txtFile),
            QUrl::fromLocalFile(showDir),
            QUrl::fromLocalFile(showDir + "/."),
            QUrl::fromLocalFile(mkvUpper),
            QUrl::fromLocalFile(mp4File),
            QUrl::fromLocalFile(bakFile),
            QUrl::fromLocalFile(missingMkv),
            QUrl::fromLocalFile(missingDir),
            QUrl::fromLocalFile(mkvLower),
            QUrl::fromLocalFile(dotTxtDir),
            QUrl::fromLocalFile(mkvMixed),
        };
        QCOMPARE(o.bridge.filterDroppableScanPaths(urls),
                 (QStringList{QDir::cleanPath(showDir), QDir::cleanPath(mkvLower),
                              QDir::cleanPath(mkvUpper), QDir::cleanPath(dotTxtDir),
                              QDir::cleanPath(mkvMixed)}));

        QCOMPARE(o.bridge.filterDroppableScanPaths({QUrl::fromLocalFile(txtFile),
                                                    QUrl::fromLocalFile(missingMkv),
                                                    QUrl("https://example.com/a.mkv"), QUrl()}),
                 QStringList{});

        QCOMPARE(o.bridge.scanDirForPath(showDir + "/"), QDir::cleanPath(showDir));
        QCOMPARE(o.bridge.scanDirForPath(showDir), QDir::cleanPath(showDir));
        QCOMPARE(o.bridge.scanDirForPath(mkvUpper), QDir::cleanPath(showDir));
        QCOMPARE(o.bridge.scanDirForPath(mkvLower), QDir::cleanPath(root.path()));
        QCOMPARE(o.bridge.scanDirForPath(missingMkv), QString());
        QCOMPARE(o.bridge.scanDirForPath(QString()), QString());
    }
};

SUBCHECK_OFFSCREEN_TEST_MAIN(SessionBridgeTest)
#include "session_bridge_test.moc"
