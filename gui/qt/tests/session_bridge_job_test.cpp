// The bridge during a job, on real sessions: a dry run of the run seeded for the test, stalled on
// its file, made a FIFO no one writes to, as on a stalled mount. Review's end during a job ends the
// process's groups, after which no session opens in it, so CMake runs each test in a process of
// its own, on a run seeded afresh at its start (tests/seeded.cmake): typos.mkv, two rows of one
// finding each.
#include "offscreen_main.h"
#include "session_bridge.h"
#include "told.h"

#include <QClipboard>
#include <QDir>
#include <QFile>
#include <QGuiApplication>
#include <QRegularExpression>
#include <QSignalSpy>
#include <QTemporaryDir>
#include <QTest>

#include <chrono>
#include <memory>
#include <optional>
#include <sstream>
#include <string>
#include <sys/stat.h>
#include <vector>

using namespace subcheck_ffi;

namespace {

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

// The seeded run's folder: the session's selector.
std::string media() { return qEnvironmentVariable("SUBCHECK_TEST_MEDIA").toStdString(); }

// A bridge on the seeded run, its end's text in `out` and `err`, and what its session last said
// of the job and the pane, and the first question it asked; the same short wait after a quit as
// the bridge's other tests. On the heap, so that a test can let it go before the rest.
struct Opened {
    std::ostringstream out;
    std::ostringstream err;
    PlayerPort player{std::chrono::milliseconds(100)};
    std::unique_ptr<SessionBridge> bridge = std::make_unique<SessionBridge>(
        std::vector<std::string>{media()}, player, out, err, std::chrono::seconds(1));
    std::optional<Job> job;
    std::optional<Pane> pane;
    std::optional<Question> asked;

    Opened() {
        QObject::connect(
            bridge.get(), &SessionBridge::eventArrived, bridge.get(), [this](const Event &e) {
                if (const auto *change = std::get_if<Event::kChanged>(&e.get_variant())) {
                    job = change->summary.job;
                    pane = change->summary.pane;
                    if (!asked) {
                        asked = change->summary.question;
                    }
                }
            });
    }

    // The first finding accepted, its file made a FIFO, and a dry run started, on that file. It
    // returns once a step after the dry run's on its file has been said: review records a step's
    // outro, which a close says, only after the step's change is on the stream, and takes the next
    // input only once it has, so the outro then says where the dry run is. Null then; else which
    // of its steps failed, for the test's failure to name.
    const char *stalled() {
        bridge->start();
        if (!QTest::qWaitFor([&] { return bridge->findings()->rowCount() == 2; })) {
            return "the run's two rows never came";
        }
        bridge->send(Action(Action::kAccept{}));
        FindingsModel *list = bridge->findings();
        if (!QTest::qWaitFor([&] {
                return list->data(list->index(0), FindingsModel::StateWordRole) == "Accepted";
            })) {
            return "the first finding was never accepted";
        }
        const QString file = QString::fromStdString(media()) + "/typos.mkv";
        if (!QFile::remove(file) || mkfifo(QFile::encodeName(file).constData(), 0600) != 0) {
            return "typos.mkv was not made a FIFO";
        }
        bridge->send(Action(Action::kApply{true}));
        if (!QTest::qWaitFor([&] {
                const auto *applying =
                    job ? std::get_if<Job::kApplying>(&job->get_variant()) : nullptr;
                const auto *on =
                    applying ? std::get_if<ApplyAt::kOn>(&applying->at.get_variant()) : nullptr;
                return on && on->file == "typos" && on->stage == ApplyStage::kPlan;
            })) {
            return "the dry run never reached typos.mkv's plan";
        }
        bridge->send(Action(Action::kShowPane{Pane::kFiles}));
        if (!QTest::qWaitFor([&] { return pane == Pane::kFiles; })) {
            return "the files pane never came";
        }
        return nullptr;
    }
};

// That `err` ends on how to finish the dry run.
void saysHowToFinish(const std::string &err) {
    QVERIFY2(err.find("dry run stopped on typos (plan), 0/1 files done:\n") != std::string::npos,
             err.c_str());
    QVERIFY2(err.ends_with(" --dry-run\n") &&
                 err.find("\nFinish it with: subcheck apply ") != std::string::npos,
             err.c_str());
}

} // namespace

class SessionBridgeJobTest : public QObject {
    Q_OBJECT

private slots:
    void initTestCase() {
        // A test decides a finding and makes a file of the run a FIFO, so its store and folder
        // may only be those CMake made for it in the build directory the test is built with: any
        // other, a folder of the user's say, fails the test here with nothing touched.
        const QString media = qEnvironmentVariable("SUBCHECK_TEST_MEDIA");
        const QRegularExpression ours("^" + QRegularExpression::escape(SUBCHECK_BUILD_DIR) +
                                      "/seeded-[A-Za-z]+/media$");
        QVERIFY2(ours.match(media).hasMatch() &&
                     qEnvironmentVariable("SUBCHECK_DB") == media.chopped(5) + "subcheck.db",
                 "run through ctest, on a run CMake seeds in " SUBCHECK_BUILD_DIR);
    }

    // The window's quit asks first during a job without stopping it, ignores duplicate close
    // clicks, lets Keep Working resume, and stops + prints resume instructions on Stop and Quit.
    void quittingDuringADryRunAsksFirstAndCanKeepWorkingOrStop() {
        Opened o;
        QSignalSpy finished(o.bridge.get(), &SessionBridge::finished);
        QSignalSpy question(o.bridge.get(), &SessionBridge::questionChanged);
        const char *stuck = o.stalled();
        QVERIFY2(!stuck, stuck);
        QVERIFY(o.bridge->jobRunning());
        QVERIFY(o.bridge->jobApplying());
        QVERIFY(!o.bridge->jobCancelling());
        QVERIFY(o.bridge->jobProgressIndeterminate());
        QCOMPARE(o.bridge->jobProgressValue(), 0.0);
        QVERIFY(!o.bridge->canApply());
        QVERIFY(!o.bridge->canRecheck());
        QCOMPARE(o.bridge->questionKind(), "");
        QCOMPARE(o.bridge->questionId(), 0);
        QCOMPARE(o.bridge->toolbarSubtitle(), "Previewing 0/1 · typos (plan)");

        // First quit asks; a duplicate quit while asking or open does not stop the job.
        o.bridge->quit();
        o.bridge->quit();
        QTRY_COMPARE(o.bridge->questionKind(), "quit");
        QCOMPARE(question.count(), 1);
        QCOMPARE(finished.count(), 0);
        QCOMPARE(o.bridge->questionId(), 1);
        QCOMPARE(o.bridge->questionTitle(), "Stop and Quit");
        QCOMPARE(o.bridge->questionHeading(),
                 "Preview is on typos (plan), 0 of 1 episode. Stop it and quit?");
        QCOMPARE(o.bridge->questionBody(), "Nothing has been written to any file.");
        QCOMPARE(o.bridge->questionAcceptLabel(), "Stop and Quit");
        QCOMPARE(o.bridge->questionCancelLabel(), "Keep Working");
        QVERIFY(!o.bridge->questionCanPreview());
        o.bridge->quit();
        QTest::qWait(200);
        QCOMPARE(finished.count(), 0);
        QCOMPARE(o.bridge->questionKind(), "quit");

        // Keep Working clears the question and the dry run keeps running.
        o.bridge->answerQuestion(false);
        QTRY_COMPARE(o.bridge->questionKind(), "");
        QCOMPARE(question.count(), 2);
        QCOMPARE(finished.count(), 0);
        QVERIFY(o.bridge->jobRunning());

        // Second quit re-opens the sheet; Stop and Quit stops it cleanly.
        o.bridge->quit();
        QTRY_COMPARE(o.bridge->questionKind(), "quit");
        QCOMPARE(question.count(), 3);
        QCOMPARE(o.bridge->questionId(), 2);
        QCOMPARE(finished.count(), 0);
        o.bridge->answerQuestion(true);
        QTRY_COMPARE(finished.count(), 1);
        QCOMPARE(finished[0][0].toInt(), 0);
        saysHowToFinish(o.err.str());
        QCOMPARE(o.out.str(), "media: 1 accepted, 0 rejected, 1 pending\n");
    }

    // A failure lets review go: the close ends the job, and its end, which the bridge no longer
    // applies, still says how to finish the job, before the failure's words.
    void aFailureDuringADryRunStillSaysHowToFinishIt() {
        Opened o;
        QSignalSpy fatal(o.bridge.get(), &SessionBridge::fatalChanged);
        const char *stuck = o.stalled();
        QVERIFY2(!stuck, stuck);
        emit o.bridge->eventArrived(
            Event(Event::kChanged{Splice{3, 1, {}}, Summary{}, {}, {}, {}, {}}));
        QTRY_COMPARE(fatal.count(), 1);
        const std::string err = o.err.str();
        const std::string why = "subcheck-qt: the list is out of step with review\n";
        QVERIFY2(err.ends_with(why), err.c_str());
        saysHowToFinish(err.substr(0, err.size() - why.size()));
        QCOMPARE(o.out.str(), "");
    }

    // The session's events kept from the bridge, as from a core thread that cannot answer: the
    // quit gives up after its wait, and the end it lets go of still says how to finish the job,
    // before the give-up's words.
    void aGiveUpDuringADryRunStillSaysHowToFinishIt() {
        Opened o;
        QSignalSpy finished(o.bridge.get(), &SessionBridge::finished);
        const char *stuck = o.stalled();
        QVERIFY2(!stuck, stuck);
        QVERIFY(QObject::disconnect(o.bridge.get(), &SessionBridge::eventArrived, o.bridge.get(),
                                    nullptr));
        o.bridge->quit();
        QTRY_COMPARE_WITH_TIMEOUT(finished.count(), 1, 3000);
        QCOMPARE(finished[0][0].toInt(), 1);
        const std::string err = o.err.str();
        const std::string why =
            "subcheck-qt: review had not ended 1 s after quitting, so it was closed\n";
        QVERIFY2(err.ends_with(why), err.c_str());
        saysHowToFinish(err.substr(0, err.size() - why.size()));
        QCOMPARE(o.out.str(), "");
    }

    // A bridge let go of during the job, as by a window torn down without its quit: its close
    // ends the job, and its end still says how to finish it.
    void aBridgeLetGoOfDuringADryRunStillSaysHowToFinishIt() {
        Opened o;
        const char *stuck = o.stalled();
        QVERIFY2(!stuck, stuck);
        o.bridge.reset();
        saysHowToFinish(o.err.str());
        QCOMPARE(o.out.str(), "");
    }

    // Cancelling an active dry run sends Action::kCancelJob, marks jobCancelling true, updates the
    // toolbar subtitle, and disables recheck while keeping the job running until it stops.
    void cancellingADryRunSetsCancellingAndDisablesRecheck() {
        Opened o;
        const char *stuck = o.stalled();
        QVERIFY2(!stuck, stuck);
        QVERIFY(o.bridge->jobRunning());
        QVERIFY(!o.bridge->jobCancelling());
        QVERIFY(o.bridge->jobProgressIndeterminate());
        QCOMPARE(o.bridge->jobProgressValue(), 0.0);

        QSignalSpy summaryChanged(o.bridge.get(), &SessionBridge::summaryChanged);
        o.bridge->cancelJob();
        QTRY_VERIFY(o.bridge->jobCancelling());
        QVERIFY(summaryChanged.count() >= 1);
        QVERIFY2(o.bridge->toolbarSubtitle().startsWith("Cancelling preview…"),
                 qPrintable(o.bridge->toolbarSubtitle()));
        QVERIFY(!o.bridge->canRecheck());
        QVERIFY(o.bridge->jobRunning());
        QVERIFY(o.bridge->jobProgressIndeterminate());
        QCOMPARE(o.bridge->jobProgressValue(), 0.0);
    }

    // Starting a scan from an empty session transitions hasReview false -> true, streams findings,
    // drives jobRunning true -> false, and populates the sidebar folders.
    void startScanFromEmptySessionTransitionsToReview() {
        QTemporaryDir dir;
        QVERIFY(dir.isValid());
        const QString showDir = dir.filePath("Show");
        QVERIFY(QDir().mkpath(showDir));
        QVERIFY(QFile::copy(QStringLiteral(SUBCHECK_REPO_ROOT "/core/tests/fixtures/typos.mkv"),
                            showDir + "/Show - E01.mkv"));
        const QString cfgPath = dir.filePath("config.toml");
        {
            QFile f(cfgPath);
            QVERIFY(f.open(QIODevice::WriteOnly | QIODevice::Truncate));
            f.write("[llm.fake]\ncommand = \"'" SUBCHECK_REPO_ROOT "/core/tests/fake-llm.sh'\"\n");
        }
        const ScopedEnv dbEnv("SUBCHECK_DB", dir.filePath("subcheck.db").toUtf8());
        const ScopedEnv stateEnv("XDG_STATE_HOME", dir.filePath("state").toUtf8());
        const ScopedEnv cfgEnv("SUBCHECK_CONFIG", cfgPath.toUtf8());

        std::ostringstream out;
        std::ostringstream err;
        PlayerPort player{std::chrono::milliseconds(100)};
        SessionBridge bridge({}, player, out, err, std::chrono::seconds(1));

        bool sawJobRunning = false;
        QObject::connect(&bridge, &SessionBridge::summaryChanged, &bridge, [&] {
            if (bridge.jobRunning()) {
                sawJobRunning = true;
            }
        });

        bridge.start();
        QTRY_VERIFY(bridge.canStartScan());
        QVERIFY(!bridge.hasReview());
        QCOMPARE(bridge.folders()->rowCount(), 0);

        bridge.startScan({showDir}, "fake", "eng", false);
        QTRY_VERIFY_WITH_TIMEOUT(bridge.hasReview() && !bridge.jobRunning() &&
                                     bridge.findings()->rowCount() == 2,
                                 15000);
        QVERIFY(sawJobRunning);
        QVERIFY(bridge.canStartScan());
        QCOMPARE(bridge.folders()->rowCount(), 1);
        QCOMPARE(bridge.folders()->data(bridge.folders()->index(0), FoldersModel::NameRole),
                 "Show");
        QCOMPARE(bridge.folders()->data(bridge.folders()->index(0), FoldersModel::CountRole), 2);
        QCOMPARE(bridge.folders()->data(bridge.folders()->index(0), FoldersModel::OpenRole), true);

        QSignalSpy finished(&bridge, &SessionBridge::finished);
        bridge.quit();
        QTRY_COMPARE(finished.count(), 1);
        QCOMPARE(finished[0][0].toInt(), 0);
    }

    // startScan splits "eng, und  jpn" cleanly and lets blank langs default to "eng" in core.
    void startScanSplitsLangsAndDefaultsBlankToEng() {
        QTemporaryDir dir;
        QVERIFY(dir.isValid());
        const QString showDir = dir.filePath("LangShow");
        QVERIFY(QDir().mkpath(showDir));
        QVERIFY(QFile::copy(QStringLiteral(SUBCHECK_REPO_ROOT "/core/tests/fixtures/typos.mkv"),
                            showDir + "/LangShow - E01.mkv"));
        const QString cfgPath = dir.filePath("config.toml");
        {
            QFile f(cfgPath);
            QVERIFY(f.open(QIODevice::WriteOnly | QIODevice::Truncate));
            f.write("[llm.fake]\ncommand = \"'" SUBCHECK_REPO_ROOT "/core/tests/fake-llm.sh'\"\n");
        }
        const ScopedEnv dbEnv("SUBCHECK_DB", dir.filePath("subcheck.db").toUtf8());
        const ScopedEnv stateEnv("XDG_STATE_HOME", dir.filePath("state").toUtf8());
        const ScopedEnv cfgEnv("SUBCHECK_CONFIG", cfgPath.toUtf8());

        std::ostringstream out;
        std::ostringstream err;
        PlayerPort player{std::chrono::milliseconds(100)};
        Telling bridge({}, player, out, err, std::chrono::seconds(1));

        bridge.start();
        QTRY_VERIFY(bridge.canStartScan());

        bridge.startScan({showDir}, "fake", "eng, und  jpn", false);
        QCOMPARE(
            bridge.sent.last(),
            QStringLiteral("StartScan paths=[%1] llm=fake langs=[eng, und, jpn]").arg(showDir));
        QTRY_VERIFY_WITH_TIMEOUT(bridge.hasReview() && !bridge.jobRunning() &&
                                     bridge.findings()->rowCount() == 2,
                                 15000);

        // Blank langsText passes empty langs; core defaults it to ["eng"] and re-scans the English
        // track when force is true.
        bool sawSecondRun = false;
        QObject::connect(&bridge, &SessionBridge::summaryChanged, &bridge, [&] {
            if (bridge.jobRunning()) {
                sawSecondRun = true;
            }
        });
        bridge.startScan({showDir}, "fake", " ,  ", true);
        QCOMPARE(bridge.sent.last(),
                 QStringLiteral("StartScan paths=[%1] llm=fake langs=[] force").arg(showDir));
        QTRY_VERIFY_WITH_TIMEOUT(
            sawSecondRun && !bridge.jobRunning() && bridge.findings()->rowCount() == 2, 15000);

        QSignalSpy finished(&bridge, &SessionBridge::finished);
        bridge.quit();
        QTRY_COMPARE(finished.count(), 1);
        QCOMPARE(finished[0][0].toInt(), 0);
    }

    // Empty store allows opening Apply (`canOpenApply` true while `canApply` false); standalone
    // `runApply` in `tracksOnly` mode populates `hasReview`, emits `mkvmerge` commands and check
    // hint, and `copyText` writes to the clipboard.
    void standaloneTracksOnlyFromEmptyStorePopulatesReviewEmitsCommandsAndCopies() {
        QTemporaryDir dir;
        QVERIFY(dir.isValid());
        const QString showDir = dir.filePath("Show");
        const QString exportDir = dir.filePath("exported");
        QVERIFY(QDir().mkpath(showDir));
        QVERIFY(QFile::copy(QStringLiteral(SUBCHECK_REPO_ROOT "/core/tests/fixtures/typos.mkv"),
                            showDir + "/Show - E01.mkv"));
        const QString cfgPath = dir.filePath("config.toml");
        {
            QFile f(cfgPath);
            QVERIFY(f.open(QIODevice::WriteOnly | QIODevice::Truncate));
            f.write("[llm.fake]\ncommand = \"'" SUBCHECK_REPO_ROOT "/core/tests/fake-llm.sh'\"\n");
        }
        const ScopedEnv dbEnv("SUBCHECK_DB", dir.filePath("subcheck.db").toUtf8());
        const ScopedEnv stateEnv("XDG_STATE_HOME", dir.filePath("state").toUtf8());
        const ScopedEnv cfgEnv("SUBCHECK_CONFIG", cfgPath.toUtf8());

        std::ostringstream out;
        std::ostringstream err;
        PlayerPort player{std::chrono::milliseconds(100)};
        SessionBridge bridge({}, player, out, err, std::chrono::seconds(1));

        bridge.start();
        QTRY_VERIFY(bridge.canStartScan());
        QVERIFY(!bridge.hasReview());
        QVERIFY(bridge.canOpenApply());
        QVERIFY(!bridge.canApply());
        QCOMPARE(bridge.applyFixesCount(), 0);
        QCOMPARE(bridge.applyFilesCount(), 0);
        QCOMPARE(bridge.applyAlreadyCount(), 0);

        // Scan and accept the patchable "befor" finding through a separate idle session.
        {
            std::ostringstream seedOut;
            std::ostringstream seedErr;
            PlayerPort seedPlayer{std::chrono::milliseconds(100)};
            SessionBridge seeder({}, seedPlayer, seedOut, seedErr, std::chrono::seconds(1));
            seeder.start();
            QTRY_VERIFY(seeder.canStartScan());
            seeder.startScan({showDir}, "fake", "eng", false);
            QTRY_VERIFY_WITH_TIMEOUT(seeder.hasReview() && !seeder.jobRunning() &&
                                         seeder.findings()->rowCount() == 2,
                                     15000);
            int targetRow = -1;
            for (int r = 0; r < seeder.findings()->rowCount(); ++r) {
                const EntryView *entry = seeder.findings()->at(r);
                if (entry && entry->original.find("befor") != std::string::npos) {
                    targetRow = r;
                    break;
                }
            }
            QVERIFY(targetRow >= 0);
            seeder.select(targetRow);
            QTRY_COMPARE(seeder.selected(), targetRow);
            seeder.accept();
            QTRY_COMPARE(seeder.applyFixesCount(), 1);
            QSignalSpy seedFinished(&seeder, &SessionBridge::finished);
            seeder.quit();
            QTRY_COMPARE(seedFinished.count(), 1);
            QCOMPARE(seedFinished[0][0].toInt(), 0);
        }

        bool sawPreparing = false;
        bool sawRunning = false;
        QObject::connect(&bridge, &SessionBridge::summaryChanged, &bridge, [&] {
            if (bridge.jobPreparing() && bridge.jobApplying()) {
                sawPreparing = true;
            }
            if (bridge.jobRunning()) {
                sawRunning = true;
            }
        });

        bridge.runApply("folder", showDir, "tracksOnly", true, false, exportDir, false);
        QTRY_VERIFY_WITH_TIMEOUT(bridge.hasReview() && !bridge.jobRunning() &&
                                     bridge.findings()->rowCount() == 2,
                                 15000);
        QVERIFY(sawPreparing);
        QVERIFY(sawRunning);
        QCOMPARE(bridge.applyFixesCount(), 1);
        QCOMPARE(bridge.applyFilesCount(), 1);
        QCOMPARE(bridge.applyAlreadyCount(), 0);
        QCOMPARE(bridge.applyCommands().size(), 1);
        QVERIFY2(bridge.applyCommands()[0].startsWith("mkvmerge "),
                 qPrintable(bridge.applyCommands()[0]));
        QVERIFY2(bridge.applyCheckHint().startsWith("subcheck apply ") &&
                     bridge.applyCheckHint().endsWith(" --check"),
                 qPrintable(bridge.applyCheckHint()));
        QVERIFY(bridge.jobText().startsWith("Exported 1 fix"));

        QClipboard *clipboard = QGuiApplication::clipboard();
        clipboard->clear();
        const QString allCmds = bridge.applyCommands().join("\n");
        bridge.copyText(allCmds);
        QCOMPARE(clipboard->text(), allCmds);

        QSignalSpy finished(&bridge, &SessionBridge::finished);
        bridge.quit();
        QTRY_COMPARE(finished.count(), 1);
        QCOMPARE(finished[0][0].toInt(), 0);
    }

    // A TracksOnly run with 0 exported fixes emits empty applyCommands and empty applyCheckHint,
    // and previewFixes(true) dispatches Action::kRunApply with DryRun and karaoke: true.
    void tracksOnlyWithZeroExportedFixesHasEmptyCommandsAndPreviewRespectsKaraoke() {
        QTemporaryDir dir;
        QVERIFY(dir.isValid());
        const QString showDir = dir.filePath("Show");
        const QString exportDir = dir.filePath("exported");
        QVERIFY(QDir().mkpath(showDir));
        QVERIFY(QFile::copy(QStringLiteral(SUBCHECK_REPO_ROOT "/core/tests/fixtures/typos.mkv"),
                            showDir + "/Show - E01.mkv"));
        const QString cfgPath = dir.filePath("config.toml");
        {
            QFile f(cfgPath);
            QVERIFY(f.open(QIODevice::WriteOnly | QIODevice::Truncate));
            f.write("[llm.fake]\ncommand = \"'" SUBCHECK_REPO_ROOT "/core/tests/fake-llm.sh'\"\n");
        }
        const ScopedEnv dbEnv("SUBCHECK_DB", dir.filePath("subcheck.db").toUtf8());
        const ScopedEnv stateEnv("XDG_STATE_HOME", dir.filePath("state").toUtf8());
        const ScopedEnv cfgEnv("SUBCHECK_CONFIG", cfgPath.toUtf8());

        std::ostringstream out;
        std::ostringstream err;
        PlayerPort player{std::chrono::milliseconds(100)};
        Telling bridge({}, player, out, err, std::chrono::seconds(1));

        bridge.start();
        QTRY_VERIFY(bridge.canStartScan());
        QVERIFY(!bridge.hasReview());
        QVERIFY(bridge.canOpenApply());

        // Accept only the per-letter karaoke "trough" finding, which is ByHand when karaoke=false.
        {
            std::ostringstream seedOut;
            std::ostringstream seedErr;
            PlayerPort seedPlayer{std::chrono::milliseconds(100)};
            SessionBridge seeder({}, seedPlayer, seedOut, seedErr, std::chrono::seconds(1));
            seeder.start();
            QTRY_VERIFY(seeder.canStartScan());
            seeder.startScan({showDir}, "fake", "eng", false);
            QTRY_VERIFY_WITH_TIMEOUT(seeder.hasReview() && !seeder.jobRunning() &&
                                         seeder.findings()->rowCount() == 2,
                                     15000);
            int karaokeRow = -1;
            for (int r = 0; r < seeder.findings()->rowCount(); ++r) {
                const EntryView *entry = seeder.findings()->at(r);
                if (entry && entry->original.find("trough") != std::string::npos) {
                    karaokeRow = r;
                    break;
                }
            }
            QVERIFY(karaokeRow >= 0);
            seeder.select(karaokeRow);
            QTRY_COMPARE(seeder.selected(), karaokeRow);
            seeder.accept();
            QTRY_COMPARE(seeder.applyFixesCount(), 1);
            QSignalSpy seedFinished(&seeder, &SessionBridge::finished);
            seeder.quit();
            QTRY_COMPARE(seedFinished.count(), 1);
            QCOMPARE(seedFinished[0][0].toInt(), 0);
        }

        bridge.runApply("folder", showDir, "tracksOnly", true, false, exportDir, false);
        QTRY_VERIFY_WITH_TIMEOUT(bridge.hasReview() && !bridge.jobRunning() &&
                                     bridge.jobText().startsWith("No tracks exported"),
                                 15000);
        QVERIFY(bridge.jobText().contains("1 by hand"));
        QCOMPARE(bridge.applyCommands(), QStringList{});
        QCOMPARE(bridge.applyCheckHint(), QString());

        const qsizetype beforePreview = bridge.sent.size();
        bridge.previewFixes(true);
        QCOMPARE(bridge.sent.mid(beforePreview),
                 QStringList{"RunApply target=current mode=dryRun karaoke"});
        QTRY_VERIFY_WITH_TIMEOUT(
            !bridge.jobRunning() && bridge.jobText().startsWith("Preview: 1 would apply"), 15000);

        QSignalSpy finished(&bridge, &SessionBridge::finished);
        bridge.quit();
        QTRY_COMPARE(finished.count(), 1);
        QCOMPARE(finished[0][0].toInt(), 0);
    }

    // ASR-only scan skips an offline default LLM server, runs the stub ASR check, and records
    // scans.backend == "asr".
    void startScanAsrOnlySkipsOfflineLlmAndRunsAsrCheck() {
        QTemporaryDir dir;
        QVERIFY(dir.isValid());
        const QString showDir = dir.filePath("AsrShow");
        QVERIFY(QDir().mkpath(showDir));
        QVERIFY(QFile::copy(QStringLiteral(SUBCHECK_REPO_ROOT "/core/tests/fixtures/typos.mkv"),
                            showDir + "/AsrShow - E01.mkv"));

        const QString fakeFfmpeg = dir.filePath("fake-ffmpeg.sh");
        {
            QFile f(fakeFfmpeg);
            QVERIFY(f.open(QIODevice::WriteOnly | QIODevice::Truncate));
            f.write("#!/bin/sh\nexit 0\n");
            QVERIFY(f.setPermissions(QFileDevice::ReadOwner | QFileDevice::WriteOwner |
                                     QFileDevice::ExeOwner));
        }
        const QString fakeAsr = dir.filePath("fake-asr.sh");
        {
            QFile f(fakeAsr);
            QVERIFY(f.open(QIODevice::WriteOnly | QIODevice::Truncate));
            f.write("#!/bin/sh\nprintf '{\"words\":[],\"speech\":[]}\\n'\n");
            QVERIFY(f.setPermissions(QFileDevice::ReadOwner | QFileDevice::WriteOwner |
                                     QFileDevice::ExeOwner));
        }

        const QString cfgPath = dir.filePath("config.toml");
        {
            QFile f(cfgPath);
            QVERIFY(f.open(QIODevice::WriteOnly | QIODevice::Truncate));
            const QByteArray toml =
                QByteArrayLiteral(
                    "default = \"srv\"\n\n[llm.srv]\nurl = \"http://127.0.0.1:1/v1\"\n"
                    "model = \"m\"\n\n[asr]\ncommand = \"'") +
                fakeAsr.toUtf8() + QByteArrayLiteral("'\"\nffmpeg = \"") + fakeFfmpeg.toUtf8() +
                QByteArrayLiteral("\"\n");
            QCOMPARE(f.write(toml), toml.size());
        }
        const ScopedEnv dbEnv("SUBCHECK_DB", dir.filePath("subcheck.db").toUtf8());
        const ScopedEnv stateEnv("XDG_STATE_HOME", dir.filePath("state").toUtf8());
        const ScopedEnv cfgEnv("SUBCHECK_CONFIG", cfgPath.toUtf8());

        std::ostringstream out;
        std::ostringstream err;
        PlayerPort player{std::chrono::milliseconds(100)};
        Telling bridge({}, player, out, err, std::chrono::seconds(1));

        bool sawJobRunning = false;
        QObject::connect(&bridge, &SessionBridge::summaryChanged, &bridge, [&] {
            if (bridge.jobRunning()) {
                sawJobRunning = true;
            }
        });

        bridge.start();
        QTRY_VERIFY(bridge.canStartScan());

        bridge.startScan({showDir}, "", "eng", false, true, true);
        QCOMPARE(bridge.sent.last(),
                 QStringLiteral("StartScan paths=[%1] llm=<default> langs=[eng] asr asr_only")
                     .arg(showDir));
        QTRY_VERIFY_WITH_TIMEOUT(bridge.hasReview() && !bridge.jobRunning(), 15000);
        QVERIFY(sawJobRunning);
        QCOMPARE(bridge.fatal(), "");
        QVERIFY2(bridge.toolbarSubtitle().contains("Checked 1 episode"),
                 qPrintable(bridge.toolbarSubtitle()));

        // Verify the recorded scan backend in SQLite is "asr" via recheckEpisode's lookup.
        bridge.recheckEpisode(0);
        QTRY_COMPARE(bridge.questionKind(), "recheck");
        QCOMPARE(bridge.questionHeading(), "Check E01 again with asr?");
        bridge.answerQuestion(false);
        QTRY_COMPARE(bridge.questionKind(), "");

        QSignalSpy finished(&bridge, &SessionBridge::finished);
        bridge.quit();
        QTRY_COMPARE(finished.count(), 1);
        QCOMPARE(finished[0][0].toInt(), 0);
    }
};

SUBCHECK_OFFSCREEN_TEST_MAIN(SessionBridgeJobTest)
#include "session_bridge_job_test.moc"
