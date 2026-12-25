// Unit tests for ToolVideoBridge against PlayerPort + FakeMpv: same-file Load->Seek,
// failure/close Load reset, playback & audio track switching, and flicker-free showsPlay /
// debounced LoadingFlag tracking.
#include "fake_mpv.h"
#include "offscreen_main.h"
#include "player_port.h"
#include "tool_video_bridge.h"

#include <QQmlComponent>
#include <QQmlEngine>
#include <QSignalSpy>
#include <QTest>
#include <QVariantList>
#include <QVariantMap>
#include <QtQml/QQmlExtensionPlugin>

#include <chrono>
#include <cstdint>
#include <memory>
#include <optional>
#include <stdexcept>
#include <string>

Q_IMPORT_QML_PLUGIN(SubcheckPlugin)

using namespace std::chrono_literals;

namespace {

const QString unavailable = QStringLiteral("property unavailable");

QVariantList sampleAudioChoices() {
    return {
        QVariantMap{{QStringLiteral("aid"), 1}, {QStringLiteral("label"), QStringLiteral("Eng")}},
        QVariantMap{{QStringLiteral("aid"), 2}, {QStringLiteral("label"), QStringLiteral("Jpn")}},
    };
}

void answerWhere(FakeMpv &mpv, PlayerPort &player, bool paused, double timePos) {
    QCOMPARE(mpv.last(), QStringLiteral("get pause"));
    mpv.answer(player, paused);
    QCOMPARE(mpv.last(), QStringLiteral("get time-pos"));
    mpv.answer(player, timePos);
}

class ThrowingPreviewBridge : public ToolVideoBridge {
public:
    using ToolVideoBridge::ToolVideoBridge;
    bool throws = false;

protected:
    subcheck_ffi::PlayerCommand previewCommand(const std::string &file, int64_t atMs,
                                               bool exactFrame, std::optional<uint64_t> sid,
                                               std::optional<uint64_t> aid, bool play,
                                               bool forcePause, bool sameFile) const override {
        if (throws) {
            throw std::runtime_error("preview panicked");
        }
        return ToolVideoBridge::previewCommand(file, atMs, exactFrame, sid, aid, play, forcePause,
                                               sameFile);
    }
};

} // namespace

class ToolVideoBridgeTest : public QObject {
    Q_OBJECT

private slots:
    // File A -> Load, File A -> Seek, File B fails (kOpenFailed and late kFailed) -> File A must
    // Load (not stale Seek), closePreview() -> File A must Load, and double-open before shows.
    void openPreviewLoadsThenSeeksSameFileAndReloadsAfterFailureOrClose() {
        PlayerPort player(50ms, 500ms, 500ms);
        FakeMpv mpv;
        ToolVideoBridge bridge(player);
        int reportCount = 0;
        connect(&player, &PlayerPort::reported, &bridge,
                [&](const subcheck_ffi::PlayerReport &) { ++reportCount; });

        QCOMPARE(bridge.player(), &player);
        QVERIFY(!bridge.hasFile());
        QVERIFY(!bridge.showing());
        QVERIFY(bridge.paused());
        QVERIFY(bridge.showsPlay());
        QVERIFY(!bridge.videoLoading());
        QVERIFY(bridge.titleText().isEmpty());
        QVERIFY(bridge.errorText().isEmpty());
        QVERIFY(bridge.audioChoices().isEmpty());
        QCOMPARE(bridge.currentAid(), 0);

        player.attach(&mpv);
        player.ready();

        // Empty file path is ignored safely.
        bridge.openPreview(QString(), 0, true, 0, 0, false, true, QStringLiteral("ignored"), {});
        QVERIFY(!bridge.hasFile());
        QCOMPARE(mpv.requests.size(), 0u);

        // 1. First open on File A issues How::kLoad with exact-frame timestamp and sid.
        bridge.openPreview(QStringLiteral("/m/a.mkv"), 1234, true, 2, 0, false, true,
                           QStringLiteral("a.mkv · Track 2"), {});
        QVERIFY(bridge.hasFile());
        QCOMPARE(bridge.titleText(), QStringLiteral("a.mkv · Track 2"));
        QCOMPARE(bridge.currentAid(), 0);
        QVERIFY(bridge.audioChoices().isEmpty());
        QCOMPARE(mpv.last(), QStringLiteral("get path"));
        mpv.answer(player, {}, unavailable);
        QCOMPARE(mpv.last(), QStringLiteral("set pause yes"));
        mpv.answer(player);
        QCOMPARE(mpv.last(), QStringLiteral("loadfile /m/a.mkv replace -1 "
                                            "start=0:00:01.234000,sid=2,sub-visibility=yes,"
                                            "hr-seek=yes,rebase-start-time=no,pause=yes"));
        mpv.answer(player);
        player.restarted();
        QVERIFY(bridge.showing());
        QVERIFY(bridge.paused());
        QVERIFY(bridge.errorText().isEmpty());

        // 2. Second open on File A issues How::kSeek with line-start offset, sid, aid, and play.
        const QVariantList choices = sampleAudioChoices();
        bridge.openPreview(QStringLiteral("/m/a.mkv"), 5000, false, 3, 1, true, false,
                           QStringLiteral("a.mkv · Track 0"), choices);
        QCOMPARE(bridge.titleText(), QStringLiteral("a.mkv · Track 0"));
        QCOMPARE(bridge.audioChoices(), choices);
        QCOMPARE(bridge.currentAid(), 1);
        QCOMPARE(mpv.last(), QStringLiteral("get path"));
        mpv.answer(player, QStringLiteral("/m/a.mkv"));
        QCOMPARE(mpv.last(), QStringLiteral("get pause"));
        mpv.answer(player, true);
        QCOMPARE(mpv.last(), QStringLiteral("set pause yes"));
        mpv.answer(player);
        QCOMPARE(mpv.last(), QStringLiteral("set sid 3"));
        mpv.answer(player);
        QCOMPARE(mpv.last(), QStringLiteral("set aid 1"));
        mpv.answer(player);
        QCOMPARE(mpv.last(), QStringLiteral("set sub-visibility yes"));
        mpv.answer(player);
        QCOMPARE(mpv.last(), QStringLiteral("seek 0:00:05.004500 absolute+exact"));
        mpv.answer(player);
        player.restarted();
        QCOMPARE(mpv.last(), QStringLiteral("set pause no"));
        mpv.answer(player);
        QVERIFY(bridge.showing());
        QVERIFY(!bridge.paused());

        // 3. Open File B -> CouldNotOpen (kOpenFailed) sets errorText and clears loadedFile_.
        bridge.openPreview(QStringLiteral("/m/b.mkv"), 1000, true, 0, 2, true, false,
                           QStringLiteral("b.mkv"), choices);
        QCOMPARE(mpv.last(), QStringLiteral("get path"));
        mpv.answer(player, QStringLiteral("/m/a.mkv"));
        QCOMPARE(mpv.last(), QStringLiteral("get pause"));
        mpv.answer(player, false);
        QCOMPARE(mpv.last(), QStringLiteral("set pause yes"));
        mpv.answer(player);
        QCOMPARE(mpv.last(), QStringLiteral("loadfile /m/b.mkv replace -1 "
                                            "start=0:00:01.000000,aid=2,sub-visibility=yes,"
                                            "hr-seek=yes,rebase-start-time=no,pause=no"));
        mpv.answer(player);
        player.ended(PlayerPort::End::Failed);
        QVERIFY(!bridge.errorText().isEmpty());
        QVERIFY(bridge.errorText().contains(QStringLiteral("/m/b.mkv")));
        QVERIFY(!bridge.showing());
        QVERIFY(bridge.paused());
        QVERIFY(!bridge.hasFile());

        // Reopen File A: even if mpv still answers path == /m/a.mkv, ToolVideoBridge must issue
        // How::kLoad rather than How::kSeek.
        bridge.openPreview(QStringLiteral("/m/a.mkv"), 2000, true, 2, 0, false, true,
                           QStringLiteral("a.mkv · Track 2"), {});
        QVERIFY(bridge.errorText().isEmpty());
        QVERIFY(bridge.hasFile());
        QCOMPARE(mpv.last(), QStringLiteral("get path"));
        mpv.answer(player, QStringLiteral("/m/a.mkv"));
        QCOMPARE(mpv.last(), QStringLiteral("get pause"));
        mpv.answer(player, true);
        QCOMPARE(mpv.last(), QStringLiteral("set pause yes"));
        mpv.answer(player);
        QVERIFY2(mpv.last().startsWith(QStringLiteral("loadfile /m/a.mkv replace -1 ")),
                 qPrintable(mpv.last()));
        mpv.answer(player);
        player.restarted();
        QVERIFY(bridge.showing());

        // 4. Open File B -> late settle (kOpened) then End::Failed (kFailed) -> reopen File A
        //    must still issue How::kLoad rather than How::kSeek.
        const int beforeLate = reportCount;
        bridge.openPreview(QStringLiteral("/m/b.mkv"), 1000, true, 1, 0, false, true,
                           QStringLiteral("b.mkv"), {});
        QCOMPARE(mpv.last(), QStringLiteral("get path"));
        mpv.answer(player, QStringLiteral("/m/a.mkv"));
        QCOMPARE(mpv.last(), QStringLiteral("get pause"));
        mpv.answer(player, true);
        QCOMPARE(mpv.last(), QStringLiteral("set pause yes"));
        mpv.answer(player);
        QVERIFY(mpv.last().startsWith(QStringLiteral("loadfile /m/b.mkv replace -1 ")));
        mpv.answer(player);
        QTRY_COMPARE_WITH_TIMEOUT(reportCount, beforeLate + 1, 500);
        player.ended(PlayerPort::End::Failed);
        QVERIFY(!bridge.errorText().isEmpty());
        QVERIFY(bridge.errorText().contains(QStringLiteral("/m/b.mkv")));
        QVERIFY(!bridge.showing());
        QVERIFY(!bridge.hasFile());

        bridge.openPreview(QStringLiteral("/m/a.mkv"), 2500, true, 2, 0, false, true,
                           QStringLiteral("a.mkv"), {});
        QCOMPARE(mpv.last(), QStringLiteral("get path"));
        mpv.answer(player, QStringLiteral("/m/a.mkv"));
        QCOMPARE(mpv.last(), QStringLiteral("get pause"));
        mpv.answer(player, true);
        QCOMPARE(mpv.last(), QStringLiteral("set pause yes"));
        mpv.answer(player);
        QVERIFY2(mpv.last().startsWith(QStringLiteral("loadfile /m/a.mkv replace -1 ")),
                 qPrintable(mpv.last()));
        mpv.answer(player);
        player.restarted();
        QVERIFY(bridge.showing());

        // 5. closePreview() clears state and sends PlayerCommand::kClose; next open on File A
        // loads.
        bridge.openPreview(QStringLiteral("/m/a.mkv"), 2500, true, 2, 1, false, true,
                           QStringLiteral("a.mkv"), choices);
        QCOMPARE(mpv.last(), QStringLiteral("get path"));
        mpv.answer(player, QStringLiteral("/m/a.mkv"));
        QCOMPARE(mpv.last(), QStringLiteral("get pause"));
        mpv.answer(player, true);
        QCOMPARE(mpv.last(), QStringLiteral("set pause yes"));
        mpv.answer(player);
        QCOMPARE(mpv.last(), QStringLiteral("set sid 2"));
        mpv.answer(player);
        QCOMPARE(mpv.last(), QStringLiteral("set aid 1"));
        mpv.answer(player);
        QCOMPARE(mpv.last(), QStringLiteral("set sub-visibility yes"));
        mpv.answer(player);
        QCOMPARE(mpv.last(), QStringLiteral("seek 0:00:02.500000 absolute+exact"));
        mpv.answer(player);
        player.restarted();

        bridge.closePreview();
        QVERIFY(!bridge.hasFile());
        QVERIFY(bridge.errorText().isEmpty());
        QVERIFY(bridge.audioChoices().isEmpty());
        QCOMPARE(bridge.currentAid(), 0);
        QVERIFY(!bridge.showing());
        QVERIFY(bridge.paused());
        QCOMPARE(mpv.last(), QStringLiteral("get path"));
        mpv.answer(player, QStringLiteral("/m/a.mkv"));
        QCOMPARE(mpv.last(), QStringLiteral("stop"));
        mpv.answer(player);

        // Reopen File A after closePreview(): must issue How::kLoad even if path is /m/a.mkv.
        bridge.openPreview(QStringLiteral("/m/a.mkv"), 1000, true, 2, 0, false, true,
                           QStringLiteral("a.mkv"), {});
        QCOMPARE(mpv.last(), QStringLiteral("get path"));
        mpv.answer(player, QStringLiteral("/m/a.mkv"));
        QCOMPARE(mpv.last(), QStringLiteral("get pause"));
        mpv.answer(player, true);
        QCOMPARE(mpv.last(), QStringLiteral("set pause yes"));
        mpv.answer(player);
        QVERIFY2(mpv.last().startsWith(QStringLiteral("loadfile /m/a.mkv replace -1 ")),
                 qPrintable(mpv.last()));

        // 6. Calling openPreview for File A again before first shows arrives seeks once the first
        //    load lands instead of reloading a second time.
        bridge.openPreview(QStringLiteral("/m/a.mkv"), 3000, true, 2, 0, false, true,
                           QStringLiteral("a.mkv"), {});
        mpv.answer(player);
        player.restarted();
        QCOMPARE(mpv.last(), QStringLiteral("get path"));
        mpv.answer(player, QStringLiteral("/m/a.mkv"));
        QCOMPARE(mpv.last(), QStringLiteral("get pause"));
        mpv.answer(player, true);
        QCOMPARE(mpv.last(), QStringLiteral("set pause yes"));
        mpv.answer(player);
        QCOMPARE(mpv.last(), QStringLiteral("set sid 2"));
        mpv.answer(player);
        QCOMPARE(mpv.last(), QStringLiteral("set sub-visibility yes"));
        mpv.answer(player);
        QCOMPARE(mpv.last(), QStringLiteral("seek 0:00:03.000000 absolute+exact"));
        mpv.answer(player);
        player.restarted();
        QVERIFY(bridge.showing());

        // 7. Calling closePreview() while an Open is in flight ignores the stale shows() that
        //    arrives before kClose executes, and subsequent reopen still issues How::kLoad.
        bridge.openPreview(QStringLiteral("/m/b.mkv"), 1000, true, 1, 0, false, true,
                           QStringLiteral("b.mkv"), {});
        QCOMPARE(mpv.last(), QStringLiteral("get path"));
        mpv.answer(player, QStringLiteral("/m/a.mkv"));
        QCOMPARE(mpv.last(), QStringLiteral("get pause"));
        mpv.answer(player, true);
        QCOMPARE(mpv.last(), QStringLiteral("set pause yes"));
        mpv.answer(player);
        QVERIFY(mpv.last().startsWith(QStringLiteral("loadfile /m/b.mkv replace -1 ")));
        bridge.closePreview();
        QVERIFY(!bridge.hasFile());
        mpv.answer(player);
        player.restarted();
        QVERIFY(!bridge.showing());
        QCOMPARE(mpv.last(), QStringLiteral("get path"));
        mpv.answer(player, QStringLiteral("/m/b.mkv"));
        QCOMPARE(mpv.last(), QStringLiteral("stop"));
        mpv.answer(player);
        bridge.openPreview(QStringLiteral("/m/b.mkv"), 1000, true, 1, 0, false, true,
                           QStringLiteral("b.mkv"), {});
        QCOMPARE(mpv.last(), QStringLiteral("get path"));
        mpv.answer(player, QStringLiteral("/m/b.mkv"));
        QCOMPARE(mpv.last(), QStringLiteral("get pause"));
        mpv.answer(player, true);
        QCOMPARE(mpv.last(), QStringLiteral("set pause yes"));
        mpv.answer(player);
        QVERIFY2(mpv.last().startsWith(QStringLiteral("loadfile /m/b.mkv replace -1 ")),
                 qPrintable(mpv.last()));
    }

    void playbackAndAudioTrackSwitchingSendExpectedCommands() {
        PlayerPort player(10s, 10s, 10s);
        FakeMpv mpv;
        ToolVideoBridge bridge(player);
        player.attach(&mpv);
        player.ready();

        // Ignored safely when !hasFile.
        bridge.togglePlayPause();
        bridge.seekBy(-5);
        bridge.seekBy(1);
        bridge.stepFrame(-1);
        bridge.stepFrame(1);
        bridge.stepFrame(0);
        bridge.selectAudioTrack(2);
        bridge.selectAudioTrack(0);
        QCOMPARE(mpv.requests.size(), 0u);
        QCOMPARE(bridge.currentAid(), 0);
        QVERIFY(bridge.errorText().isEmpty());

        bridge.openPreview(QStringLiteral("/m/a.mkv"), 1000, true, 1, 1, false, true,
                           QStringLiteral("a.mkv"), sampleAudioChoices());
        QCOMPARE(mpv.last(), QStringLiteral("get path"));
        mpv.answer(player, {}, unavailable);
        QCOMPARE(mpv.last(), QStringLiteral("set pause yes"));
        mpv.answer(player);
        QVERIFY(mpv.last().startsWith(QStringLiteral("loadfile /m/a.mkv replace -1 ")));
        mpv.answer(player);
        player.restarted();
        QCOMPARE(bridge.currentAid(), 1);
        QVERIFY(bridge.paused());

        // togglePlayPause -> cycle pause.
        bridge.togglePlayPause();
        QCOMPARE(mpv.last(), QStringLiteral("get time-pos"));
        mpv.answer(player, 1.0);
        QCOMPARE(mpv.last(), QStringLiteral("cycle pause"));
        mpv.answer(player);
        answerWhere(mpv, player, false, 1.0);
        QVERIFY(!bridge.paused());
        QVERIFY(!bridge.showsPlay());

        // seekBy(-5) and seekBy(1).
        bridge.seekBy(-5);
        QCOMPARE(mpv.last(), QStringLiteral("get time-pos"));
        mpv.answer(player, 1.0);
        QCOMPARE(mpv.last(), QStringLiteral("seek -5 relative+exact"));
        mpv.answer(player);
        player.restarted();
        answerWhere(mpv, player, false, 0.0);

        bridge.seekBy(1);
        QCOMPARE(mpv.last(), QStringLiteral("get time-pos"));
        mpv.answer(player, 0.0);
        QCOMPARE(mpv.last(), QStringLiteral("seek 1 relative+exact"));
        mpv.answer(player);
        player.restarted();
        answerWhere(mpv, player, false, 1.0);

        // stepFrame(-1), stepFrame(1), and stepFrame(0).
        bridge.stepFrame(-1);
        QCOMPARE(mpv.last(), QStringLiteral("get time-pos"));
        mpv.answer(player, 1.0);
        QCOMPARE(mpv.last(), QStringLiteral("frame-back-step"));
        mpv.answer(player);
        player.restarted();
        answerWhere(mpv, player, true, 0.96);
        QVERIFY(bridge.paused());

        bridge.stepFrame(1);
        QCOMPARE(mpv.last(), QStringLiteral("get time-pos"));
        mpv.answer(player, 0.96);
        QCOMPARE(mpv.last(), QStringLiteral("frame-step"));
        mpv.answer(player);
        player.moved();
        answerWhere(mpv, player, true, 1.0);

        const std::size_t beforeZeroStep = mpv.requests.size();
        bridge.stepFrame(0);
        bridge.selectAudioTrack(0);
        bridge.selectAudioTrack(-3);
        bridge.selectAudioTrack(1);
        QCOMPARE(mpv.requests.size(), beforeZeroStep);
        QCOMPARE(bridge.currentAid(), 1);

        // selectAudioTrack(2) updates currentAid, sends set aid 2, and keeps 2 after kPlayed.
        QSignalSpy aidSpy(&bridge, &ToolVideoBridge::currentAidChanged);
        bridge.selectAudioTrack(2);
        QCOMPARE(bridge.currentAid(), 2);
        QCOMPARE(aidSpy.count(), 1);
        QCOMPARE(mpv.last(), QStringLiteral("get time-pos"));
        mpv.answer(player, 1.0);
        QCOMPARE(mpv.last(), QStringLiteral("set aid 2"));
        mpv.answer(player);
        answerWhere(mpv, player, true, 1.0);
        QCOMPARE(bridge.currentAid(), 2);
        QCOMPARE(aidSpy.count(), 1);

        // Selecting the already-active aid is a no-op.
        const std::size_t beforeSameAid = mpv.requests.size();
        bridge.selectAudioTrack(2);
        QCOMPARE(mpv.requests.size(), beforeSameAid);
        QCOMPARE(aidSpy.count(), 1);

        // Refused kSetAudio rolls currentAid back to the previous track and emits
        // currentAidChanged.
        bridge.selectAudioTrack(99);
        QCOMPARE(bridge.currentAid(), 99);
        QCOMPARE(aidSpy.count(), 2);
        QCOMPARE(mpv.last(), QStringLiteral("get time-pos"));
        mpv.answer(player, 1.0);
        QCOMPARE(mpv.last(), QStringLiteral("set aid 99"));
        mpv.answer(player, {}, QStringLiteral("invalid value"));
        QVERIFY(bridge.errorText().contains(QStringLiteral("invalid value")));
        QCOMPARE(bridge.currentAid(), 2);
        QCOMPARE(aidSpy.count(), 3);

        // Back-to-back switches preserve the first unconfirmed aid until confirmed or rolled back.
        bridge.selectAudioTrack(3);
        bridge.selectAudioTrack(99);
        QCOMPARE(bridge.currentAid(), 99);
        QCOMPARE(aidSpy.count(), 5);
        QCOMPARE(mpv.last(), QStringLiteral("get time-pos"));
        mpv.answer(player, 1.0);
        QCOMPARE(mpv.last(), QStringLiteral("set aid 3"));
        mpv.answer(player, {}, QStringLiteral("invalid value"));
        QCOMPARE(bridge.currentAid(), 2);
        QCOMPARE(aidSpy.count(), 6);
        QCOMPARE(mpv.last(), QStringLiteral("get time-pos"));
        mpv.answer(player, 1.0);
        QCOMPARE(mpv.last(), QStringLiteral("set aid 99"));
        mpv.answer(player, {}, QStringLiteral("invalid value"));
        QCOMPARE(bridge.currentAid(), 2);
        QCOMPARE(aidSpy.count(), 6);

        // Failed non-audio playback does not alter currentAid or emit currentAidChanged.
        bridge.seekBy(1);
        QVERIFY(bridge.errorText().isEmpty());
        QCOMPARE(mpv.last(), QStringLiteral("get time-pos"));
        mpv.answer(player, {}, QStringLiteral("seek refused"));
        QVERIFY(bridge.errorText().contains(QStringLiteral("seek refused")));
        QCOMPARE(bridge.currentAid(), 2);
        QCOMPARE(aidSpy.count(), 6);

        // Successful playback clears errorText and leaves currentAid unchanged.
        bridge.seekBy(1);
        QVERIFY(bridge.errorText().isEmpty());
        QCOMPARE(mpv.last(), QStringLiteral("get time-pos"));
        mpv.answer(player, 1.0);
        QCOMPARE(mpv.last(), QStringLiteral("seek 1 relative+exact"));
        mpv.answer(player);
        player.restarted();
        answerWhere(mpv, player, true, 2.0);
        QCOMPARE(bridge.currentAid(), 2);

        // Selecting an audio track while openPreview is in flight still rolls back if set aid
        // fails after kOpened, or if the open itself fails.
        bridge.openPreview(QStringLiteral("/m/a.mkv"), 1000, true, 1, 1, false, true,
                           QStringLiteral("a.mkv"), sampleAudioChoices());
        bridge.selectAudioTrack(99);
        QCOMPARE(bridge.currentAid(), 99);
        QCOMPARE(mpv.last(), QStringLiteral("get path"));
        mpv.answer(player, QStringLiteral("/m/a.mkv"));
        QCOMPARE(mpv.last(), QStringLiteral("get pause"));
        mpv.answer(player, true);
        QCOMPARE(mpv.last(), QStringLiteral("set pause yes"));
        mpv.answer(player);
        QCOMPARE(mpv.last(), QStringLiteral("set sid 1"));
        mpv.answer(player);
        QCOMPARE(mpv.last(), QStringLiteral("set aid 1"));
        mpv.answer(player);
        QCOMPARE(mpv.last(), QStringLiteral("set sub-visibility yes"));
        mpv.answer(player);
        QCOMPARE(mpv.last(), QStringLiteral("seek 0:00:01.000000 absolute+exact"));
        mpv.answer(player);
        player.restarted();
        QCOMPARE(mpv.last(), QStringLiteral("get time-pos"));
        mpv.answer(player, 1.0);
        QCOMPARE(mpv.last(), QStringLiteral("set aid 99"));
        mpv.answer(player, {}, QStringLiteral("invalid value"));
        QCOMPARE(bridge.currentAid(), 1);

        bridge.openPreview(QStringLiteral("/m/missing.mkv"), 1000, true, 1, 1, false, true,
                           QStringLiteral("missing.mkv"), sampleAudioChoices());
        bridge.selectAudioTrack(2);
        QCOMPARE(bridge.currentAid(), 2);
        QCOMPARE(mpv.last(), QStringLiteral("get path"));
        mpv.answer(player, QStringLiteral("/m/a.mkv"));
        QCOMPARE(mpv.last(), QStringLiteral("get pause"));
        mpv.answer(player, true);
        QCOMPARE(mpv.last(), QStringLiteral("set pause yes"));
        mpv.answer(player);
        QVERIFY(mpv.last().startsWith(QStringLiteral("loadfile /m/missing.mkv replace -1 ")));
        mpv.answer(player);
        player.ended(PlayerPort::End::Failed);
        QVERIFY(!bridge.hasFile());
        QCOMPARE(bridge.currentAid(), 1);
        QVERIFY(bridge.errorText().contains(QStringLiteral("/m/missing.mkv")));
        QCOMPARE(mpv.last(), QStringLiteral("get time-pos"));
        mpv.answer(player, {}, unavailable);
        QCOMPARE(mpv.last(), QStringLiteral("get path"));
        mpv.answer(player, {}, unavailable);
        QCOMPARE(bridge.currentAid(), 1);

        // Reopen File A, then verify kPlayFailed with kNoFile clears hasFile and display state.
        bridge.openPreview(QStringLiteral("/m/a.mkv"), 1000, true, 1, 2, false, true,
                           QStringLiteral("a.mkv"), sampleAudioChoices());
        QCOMPARE(mpv.last(), QStringLiteral("get path"));
        mpv.answer(player, {}, unavailable);
        QCOMPARE(mpv.last(), QStringLiteral("set pause yes"));
        mpv.answer(player);
        QVERIFY(mpv.last().startsWith(QStringLiteral("loadfile /m/a.mkv replace -1 ")));
        mpv.answer(player);
        player.restarted();

        // kPlayFailed with kNoFile clears hasFile and display state cleanly.
        bridge.seekBy(1);
        QCOMPARE(mpv.last(), QStringLiteral("get time-pos"));
        mpv.answer(player, {}, unavailable);
        QCOMPARE(mpv.last(), QStringLiteral("get path"));
        mpv.answer(player, {}, unavailable);
        QVERIFY(!bridge.hasFile());
        QVERIFY(!bridge.showing());
        QVERIFY(bridge.paused());
        QVERIFY(!bridge.errorText().isEmpty());

        // release() stops mpv and clears file state.
        bridge.release();
        QCOMPARE(mpv.last(), QStringLiteral("stop"));
        QVERIFY(!bridge.hasFile());
        QVERIFY(!bridge.showing());
        QVERIFY(bridge.paused());
    }

    void showsPlayAndLoadingFollowPlayerPortAndLandingPause() {
        PlayerPort player(10s, 10s, 10s);
        FakeMpv mpv;
        ToolVideoBridge bridge(player);
        player.attach(&mpv);
        player.ready();

        QSignalSpy showsPlaySpy(&bridge, &ToolVideoBridge::showsPlayChanged);
        QSignalSpy loadingSpy(&bridge, &ToolVideoBridge::videoLoadingChanged);
        QSignalSpy pausedSpy(&bridge, &ToolVideoBridge::pausedChanged);
        QSignalSpy showingSpy(&bridge, &ToolVideoBridge::showingChanged);

        QVERIFY(bridge.showsPlay());
        QVERIFY(!bridge.videoLoading());

        // Quick open landing playing: showsPlay switches to false immediately and stays false with
        // no flicker when pauseAtLanding(false), shows, kOpened, and openingChanged arrive;
        // videoLoading stays false because the open settles well under 500 ms.
        bridge.openPreview(QStringLiteral("/m/a.mkv"), 1000, true, 0, 1, true, false,
                           QStringLiteral("a.mkv"), {});
        QCOMPARE(bridge.showsPlay(), false);
        QCOMPARE(showsPlaySpy.count(), 1);
        QVERIFY(!bridge.videoLoading());

        QCOMPARE(mpv.last(), QStringLiteral("get path"));
        mpv.answer(player, {}, unavailable);
        QCOMPARE(mpv.last(), QStringLiteral("set pause yes"));
        mpv.answer(player);
        QVERIFY(mpv.last().startsWith(QStringLiteral("loadfile /m/a.mkv replace -1 ")));
        mpv.answer(player);
        player.restarted();

        QCOMPARE(bridge.showsPlay(), false);
        QCOMPARE(showsPlaySpy.count(), 1);
        QCOMPARE(showingSpy.count(), 1);
        QCOMPARE(pausedSpy.count(), 1);
        QCOMPARE(loadingSpy.count(), 0);
        QVERIFY(bridge.showing());
        QVERIFY(!bridge.paused());

        // Forced-pause open while playing: showsPlay flips to true immediately, debounced
        // LoadingFlag turns on after 500 ms, lands paused without flicker, then hides after 100 ms.
        bridge.openPreview(QStringLiteral("/m/a.mkv"), 2000, true, 1, 0, true, true,
                           QStringLiteral("a.mkv"), {});
        QCOMPARE(bridge.showsPlay(), true);
        QCOMPARE(showsPlaySpy.count(), 2);
        QTRY_VERIFY_WITH_TIMEOUT(bridge.videoLoading(), 1500);
        QCOMPARE(loadingSpy.count(), 1);

        QCOMPARE(mpv.last(), QStringLiteral("get path"));
        mpv.answer(player, QStringLiteral("/m/a.mkv"));
        QCOMPARE(mpv.last(), QStringLiteral("get pause"));
        mpv.answer(player, false);
        QCOMPARE(mpv.last(), QStringLiteral("set pause yes"));
        mpv.answer(player);
        QCOMPARE(mpv.last(), QStringLiteral("set sid 1"));
        mpv.answer(player);
        QCOMPARE(mpv.last(), QStringLiteral("set sub-visibility yes"));
        mpv.answer(player);
        QCOMPARE(mpv.last(), QStringLiteral("seek 0:00:02.000000 absolute+exact"));
        mpv.answer(player);
        player.restarted();

        QCOMPARE(bridge.paused(), true);
        QCOMPARE(bridge.showsPlay(), true);
        QCOMPARE(showsPlaySpy.count(), 2);
        QTRY_VERIFY_WITH_TIMEOUT(!bridge.videoLoading(), 1000);
        QCOMPARE(loadingSpy.count(), 2);

        // setVideoState mirrors MpvItem showing/paused without duplicate emissions.
        bridge.setVideoState(true, false);
        QCOMPARE(bridge.showing(), true);
        QCOMPARE(bridge.paused(), false);
        QCOMPARE(bridge.showsPlay(), false);
        const qsizetype beforeDup = showsPlaySpy.count();
        bridge.setVideoState(true, false);
        QCOMPARE(showsPlaySpy.count(), beforeDup);

        bridge.setVideoState(false, false);
        QCOMPARE(bridge.showing(), false);
        QCOMPARE(bridge.showsPlay(), true);

        bridge.setVideoState(true, true);
        QCOMPARE(bridge.showing(), true);
        QCOMPARE(bridge.paused(), true);
        QCOMPARE(bridge.showsPlay(), true);
    }

    void lateCallbacksAndReportsAfterClosePreviewAreIgnored() {
        PlayerPort player(10s, 10s, 10s);
        FakeMpv mpv;
        ToolVideoBridge bridge(player);
        player.attach(&mpv);
        player.ready();

        auto verifyClosedInvariants = [&] {
            QVERIFY(!bridge.hasFile());
            QVERIFY(!bridge.showing());
            QVERIFY(bridge.paused());
            QVERIFY(bridge.showsPlay());
            QVERIFY(bridge.errorText().isEmpty());
        };

        // setVideoState before any openPreview is ignored.
        bridge.setVideoState(true, false);
        verifyClosedInvariants();

        // 1. Late kOpened, shows, and pauseAtLanding(false) after closePreview are ignored.
        bridge.openPreview(QStringLiteral("/m/a.mkv"), 1000, true, 1, 0, true, false,
                           QStringLiteral("a.mkv"), {});
        QCOMPARE(mpv.last(), QStringLiteral("get path"));
        mpv.answer(player, {}, unavailable);
        QCOMPARE(mpv.last(), QStringLiteral("set pause yes"));
        mpv.answer(player);
        QVERIFY(mpv.last().startsWith(QStringLiteral("loadfile /m/a.mkv replace -1 ")));
        bridge.closePreview();
        verifyClosedInvariants();
        mpv.answer(player);
        player.restarted();
        verifyClosedInvariants();
        QCOMPARE(mpv.last(), QStringLiteral("get path"));
        mpv.answer(player, QStringLiteral("/m/a.mkv"));
        QCOMPARE(mpv.last(), QStringLiteral("stop"));
        mpv.answer(player);
        verifyClosedInvariants();

        // 2. Late kOpenFailed after closePreview is ignored.
        bridge.openPreview(QStringLiteral("/m/b.mkv"), 1000, true, 1, 0, true, false,
                           QStringLiteral("b.mkv"), {});
        QCOMPARE(mpv.last(), QStringLiteral("get path"));
        mpv.answer(player, {}, unavailable);
        QCOMPARE(mpv.last(), QStringLiteral("set pause yes"));
        mpv.answer(player);
        QVERIFY(mpv.last().startsWith(QStringLiteral("loadfile /m/b.mkv replace -1 ")));
        bridge.closePreview();
        mpv.answer(player);
        player.ended(PlayerPort::End::Failed);
        verifyClosedInvariants();
        QCOMPARE(mpv.last(), QStringLiteral("get path"));
        mpv.answer(player, {}, unavailable);
        QCOMPARE(mpv.last(), QStringLiteral("stop"));
        mpv.answer(player);
        verifyClosedInvariants();

        // 3. Late kPlayed (with paused == false) after closePreview is ignored.
        bridge.openPreview(QStringLiteral("/m/a.mkv"), 1000, true, 1, 0, false, true,
                           QStringLiteral("a.mkv"), {});
        QCOMPARE(mpv.last(), QStringLiteral("get path"));
        mpv.answer(player, {}, unavailable);
        QCOMPARE(mpv.last(), QStringLiteral("set pause yes"));
        mpv.answer(player);
        QVERIFY(mpv.last().startsWith(QStringLiteral("loadfile /m/a.mkv replace -1 ")));
        mpv.answer(player);
        player.restarted();
        QVERIFY(bridge.showing());

        bridge.seekBy(1);
        QCOMPARE(mpv.last(), QStringLiteral("get time-pos"));
        mpv.answer(player, 1.0);
        QCOMPARE(mpv.last(), QStringLiteral("seek 1 relative+exact"));
        bridge.closePreview();
        verifyClosedInvariants();
        mpv.answer(player);
        player.restarted();
        answerWhere(mpv, player, false, 2.0);
        verifyClosedInvariants();
        QCOMPARE(mpv.last(), QStringLiteral("get path"));
        mpv.answer(player, QStringLiteral("/m/a.mkv"));
        QCOMPARE(mpv.last(), QStringLiteral("stop"));
        mpv.answer(player);
        verifyClosedInvariants();

        // 4. Late kPlayFailed after closePreview is ignored.
        bridge.openPreview(QStringLiteral("/m/a.mkv"), 1000, true, 1, 0, false, true,
                           QStringLiteral("a.mkv"), {});
        QCOMPARE(mpv.last(), QStringLiteral("get path"));
        mpv.answer(player, QStringLiteral("/m/a.mkv"));
        QCOMPARE(mpv.last(), QStringLiteral("get pause"));
        mpv.answer(player, true);
        QCOMPARE(mpv.last(), QStringLiteral("set pause yes"));
        mpv.answer(player);
        QVERIFY(mpv.last().startsWith(QStringLiteral("loadfile /m/a.mkv replace -1 ")));
        mpv.answer(player);
        player.restarted();

        bridge.seekBy(1);
        QCOMPARE(mpv.last(), QStringLiteral("get time-pos"));
        bridge.closePreview();
        mpv.answer(player, {}, QStringLiteral("seek failed"));
        verifyClosedInvariants();
        QCOMPARE(mpv.last(), QStringLiteral("get path"));
        mpv.answer(player, QStringLiteral("/m/a.mkv"));
        QCOMPARE(mpv.last(), QStringLiteral("stop"));
        mpv.answer(player);
        verifyClosedInvariants();

        // 5. Late setVideoState(true, false) and PlayerReport::kFailed after closePreview are
        //    ignored.
        bridge.setVideoState(true, false);
        verifyClosedInvariants();
        emit player.reported(subcheck_ffi::PlayerReport(subcheck_ffi::PlayerReport::kFailed{
            subcheck_ffi::PlayerError(subcheck_ffi::PlayerError::kCouldNotOpen{"/m/a.mkv"})}));
        verifyClosedInvariants();
    }

    // A preview whose command throws says so and leaves the open one as it was, instead of throwing
    // through the caller; the next one that can be asked for clears the error.
    void openPreviewThatThrowsKeepsTheOpenPreviewAndSaysWhy() {
        PlayerPort player(50ms, 500ms, 500ms);
        FakeMpv mpv;
        ThrowingPreviewBridge bridge(player);
        player.attach(&mpv);
        player.ready();

        const QVariantList choices = sampleAudioChoices();
        bridge.openPreview(QStringLiteral("/m/a.mkv"), 1000, true, 0, 1, false, true,
                           QStringLiteral("a.mkv"), choices);
        mpv.answer(player, {}, unavailable);
        mpv.answer(player);
        mpv.answer(player);
        player.restarted();
        QVERIFY(bridge.showing());
        const size_t asked = mpv.requests.size();

        bridge.throws = true;
        bridge.openPreview(QStringLiteral("/m/b.mkv"), 2000, true, 0, 2, true, false,
                           QStringLiteral("b.mkv"), {});
        QCOMPARE(bridge.errorText(), QStringLiteral("preview panicked"));
        QCOMPARE(bridge.titleText(), QStringLiteral("a.mkv"));
        QCOMPARE(bridge.audioChoices(), choices);
        QCOMPARE(bridge.currentAid(), 1);
        QVERIFY(bridge.hasFile());
        QVERIFY(bridge.showing());
        QCOMPARE(mpv.requests.size(), asked);

        bridge.throws = false;
        bridge.openPreview(QStringLiteral("/m/b.mkv"), 2000, true, 0, 2, true, false,
                           QStringLiteral("b.mkv"), {});
        QVERIFY(bridge.errorText().isEmpty());
        QCOMPARE(bridge.titleText(), QStringLiteral("b.mkv"));
        QVERIFY(mpv.requests.size() > asked);
    }

    void qmlTypeRegistersAsUncreatableSubcheckElement() {
        PlayerPort player(10s, 10s, 10s);
        ToolVideoBridge bridge(player);

        QQmlEngine engine;
        QQmlComponent component(&engine);
        component.setData(
            R"qml(
                import QtQuick
                import Subcheck

                Item {
                    required property ToolVideoBridge toolVideo
                    property bool readyHasFile: toolVideo.hasFile
                    property bool readyShowsPlay: toolVideo.showsPlay
                }
            )qml",
            QUrl(QStringLiteral("qrc:/test_tool_video_bridge.qml")));
        QVERIFY2(component.isReady(), qPrintable(component.errorString()));

        std::unique_ptr<QObject> obj(component.createWithInitialProperties(
            {{QStringLiteral("toolVideo"), QVariant::fromValue(&bridge)}}));
        QVERIFY(obj != nullptr);
        QCOMPARE(obj->property("readyHasFile").toBool(), false);
        QCOMPARE(obj->property("readyShowsPlay").toBool(), true);
    }
};

SUBCHECK_OFFSCREEN_TEST_MAIN(ToolVideoBridgeTest)
#include "tool_video_bridge_test.moc"
