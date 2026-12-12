// The details panel's words for each part of review's `Detail`, with no session: values made up
// and unlike each other, so that a word taken from the wrong field shows.
#include "detail_view.h"
#include "offscreen_main.h"
#include "words.h"

#include <QScopeGuard>
#include <QSignalSpy>
#include <QTest>

#include <utility>
#include <vector>

using namespace subcheck_ffi;

namespace {

// A line finding in E03, as review would send one selected.
Detail line() {
    return Detail{
        .file = "/m/S1/E03.mkv",
        .label = "E03",
        .group = std::nullopt,
        .at_ms = 754'450,
        .track = Track{3, 2, "Full", "en"},
        .more = 2,
        .note = std::nullopt,
        .checking = std::nullopt,
        .truncated = std::nullopt,
        .state = State::kAccepted,
        .edited = false,
        .mark = std::nullopt,
        .original = "𝄞 Your going <there> & back",
        .wording = "𝄞 You're going <there> & back",
        .original_changed = Span{3, 7},
        .wording_changed = Span{3, 9},
        .reason = "your for you're",
        .kind = Kind(Kind::kLine{{"First before", "Second before"}, {"After"}}),
    };
}

} // namespace

class DetailViewTest : public QObject {
    Q_OBJECT

private slots:
    void nothingSelectedShowsNothing() {
        DetailView view;
        QSignalSpy changed(&view, &DetailView::changed);
        view.show(line());
        view.show(std::nullopt);
        QCOMPARE(changed.count(), 2);
        QVERIFY(!view.shown());
        QCOMPARE(view.file(), "");
        QCOMPARE(view.kind(), "");
        QCOMPARE(view.place(), "");
        QCOMPARE(view.now(), "");
        QCOMPARE(view.technical(), QStringList());
        QCOMPARE(view.before(), QStringList());
        QVERIFY(!view.edited());
        QVERIFY(!view.isRetime());
        QVERIFY(!view.retimeLocked());
        QCOMPARE(view.retimeSummary(), QStringList());
        QCOMPARE(view.retimeFlagged(), QVariantList());
    }

    void aLineFindingIsItsKindPlaceStateChangeReasonAndNeighbours() {
        DetailView view;
        view.show(line());
        QVERIFY(view.shown());
        QCOMPARE(view.file(), "/m/S1/E03.mkv");
        QCOMPARE(view.kind(), "Typo");
        QCOMPARE(view.kindTone(), kindTone(Check::kLlm));
        QCOMPARE(view.place(), "E03 · 12:34");
        QCOMPARE(view.glyph(), "✓");
        QCOMPARE(view.stateWord(), "Accepted");
        QCOMPARE(view.stateTone(), stateLook(State::kAccepted, false).tone);
        QCOMPARE(view.now(),
                 marked("𝄞 Your going <there> & back", Span{3, 7}, true, Marking::InPanel));
        QVERIFY(view.now().contains("<s>Your</s>"));
        QVERIFY(view.now().contains("&lt;there&gt; &amp; back"));
        QCOMPARE(view.fixed(),
                 marked("𝄞 You're going <there> & back", Span{3, 9}, false, Marking::InPanel));
        QVERIFY(view.fixed().contains(">You&#39;re<") || view.fixed().contains(">You're<"));
        QCOMPARE(view.reason(), "your for you're");
        QCOMPARE(view.before(), (QStringList{"First before", "Second before"}));
        QCOMPARE(view.after(), QStringList{"After"});
        QCOMPARE(view.timing(), QStringList());
        QCOMPARE(view.episodes(), "");
        QCOMPARE(view.banners(), QStringList());
        QCOMPARE(view.mark(), "");
        QCOMPARE(view.technical(),
                 (QStringList{"File: /m/S1/E03.mkv", "Track 3, sid 2: Full (en)",
                              "Starts at 0:12:34.450", "Also in 2 other places"}));
    }

    // The glyphs the panel counts its kind row by are those of every decision, one each, whichever
    // finding is selected, or none.
    void theGlyphsAreEveryDecisionsGlyph() {
        DetailView view;
        const QStringList glyphs = view.glyphs();
        QStringList each;
        for (const State state : {State::kPending, State::kAccepted, State::kRejected}) {
            Detail d = line();
            d.state = state;
            view.show(d);
            each << view.glyph();
            QCOMPARE(view.glyphs(), glyphs);
        }
        QCOMPARE(glyphs, each);
    }

    void aTimingFindingIsItsStretchesAndWhereItOpens() {
        Detail d = line();
        d.at_ms = std::nullopt;
        d.track = Track{4, 3, std::nullopt, ""};
        d.more = 0;
        d.state = State::kRejected;
        d.kind = Kind(Kind::kTiming{
            {{2, std::nullopt, 60'000}, {0, 60'000, 120'500}, {-1, 120'500, std::nullopt}},
            {{1'000, 2'000}, {3'000, 4'000}},
            TimingMoment{2'500, 3, true}});
        DetailView view;
        view.show(d);
        QCOMPARE(view.kind(), "Timing");
        QCOMPARE(view.kindTone(), kindTone(Check::kTiming));
        QCOMPARE(view.place(), "E03");
        QCOMPARE(view.stateWord(), "Rejected");
        QCOMPARE(view.before(), QStringList());
        QCOMPARE(view.timing(),
                 (QStringList{"2 frames late, from the start to 0:01:00.000",
                              "In sync, from 0:01:00.000 to 0:02:00.500",
                              "1 frame early, from 0:02:00.500 to the end",
                              "2 lines stay where they are",
                              "Show in Video opens it at 0:00:02.500, on the frame that shows the "
                              "error"}));
        QCOMPARE(view.technical(), (QStringList{"File: /m/S1/E03.mkv", "Track 4, sid 3"}));
        d.kind = Kind(Kind::kTiming{
            {{1, std::nullopt, std::nullopt}}, {}, TimingMoment{9'000, std::nullopt, false}});
        view.show(d);
        QCOMPARE(view.timing(),
                 (QStringList{"1 frame late, from the start to the end",
                              "Show in Video opens it at 0:00:09.000, on the first line of a "
                              "stretch that moves"}));
        d.kind =
            Kind(Kind::kTiming{{{1, std::nullopt, std::nullopt}}, {{1'000, 2'000}}, std::nullopt});
        view.show(d);
        QCOMPARE(view.timing(), (QStringList{"1 frame late, from the start to the end",
                                             "1 line stays where it is"}));
    }

    void aRowOfSeveralNamesItsEpisodesAndHowManyTheFilterHides() {
        Detail d = line();
        d.group = Group{
            {{"E01", std::nullopt}, {"E02", Fix(Fix::kShift{-3})}, {"E04", Fix(Fix::kPartial{})}},
            5};
        DetailView view;
        view.show(d);
        // The count is the row's: the places the filter hides are among them.
        QCOMPARE(view.episodes(),
                 "In 8 places: E01, E02 (3 frames early), E04 (partly off); 5 more the filter "
                 "hides");
        d.group = Group{{{"E01", Fix(Fix::kShift{1})}}, 0};
        view.show(d);
        QCOMPARE(view.episodes(), "In 1 place: E01 (1 frame late)");
        d.group = Group{{{"E01", std::nullopt}}, 1};
        view.show(d);
        QCOMPARE(view.episodes(), "In 2 places: E01; 1 more the filter hides");
        // One typo twice in an episode is two places of one episode.
        d.group = Group{{{"E01", std::nullopt}, {"E01", std::nullopt}, {"E02", std::nullopt}}, 0};
        view.show(d);
        QCOMPARE(view.episodes(), "In 3 places: E01, E01, E02");
    }

    // The episodes the list calls by these names are the finding's own, or its row's members'.
    void anEpisodeIsTheFindingsOrOneOfItsRows() {
        DetailView view;
        QVERIFY(!view.isOf("E03"));
        Detail d = line();
        view.show(d);
        QVERIFY(view.isOf("E03"));
        QVERIFY(!view.isOf("E04"));
        d.group = Group{{{"E03", std::nullopt}, {"E04", std::nullopt}}, 1};
        view.show(d);
        QVERIFY(view.isOf("E04"));
        QVERIFY(!view.isOf("E05"));
        QVERIFY(!view.isOf(""));
    }

    void whatSetsItsFileApartIsABanner() {
        Detail d = line();
        d.note = FileNote::kChanged;
        d.checking = Checking(Checking::kAsking{1, 4});
        d.truncated = Truncated{2'000'000, 1'000'000};
        DetailView view;
        view.show(d);
        QCOMPARE(view.banners(),
                 (QStringList{"This episode changed since it was checked", "Being checked again",
                              "Checked from a copy cut short: 976.6 KiB of 1.9 "
                              "MiB"}));
        d.note = FileNote::kMissing;
        d.checking = Checking(Checking::kQueued{});
        d.truncated = std::nullopt;
        view.show(d);
        QCOMPARE(view.banners(),
                 (QStringList{"This episode's file is missing", "Waiting to be checked again"}));
    }

    void eachMarkOfApplysHasItsWords() {
        const std::vector<std::pair<Mark, QString>> said = {
            {Mark(Mark::kByHand{"styled line"}), "Left for a fix by hand: styled line"},
            {Mark(Mark::kNotFound{}), "Not found in the file"},
            {Mark(Mark::kWouldApply{}), "The preview would apply it"},
            {Mark(Mark::kAlreadyApplied{}), "The preview found it in the file already"},
            {Mark(Mark::kWouldBeByHand{"karaoke"}),
             "The preview would leave it for a fix by hand: karaoke"},
            {Mark(Mark::kWouldNotBeFound{}), "The preview would not find it in the file"},
            {Mark(Mark::kFailed{"mkvmerge said no"}), "Applying it failed: mkvmerge said no"},
            {Mark(Mark::kWouldFail{"no space"}), "The preview failed: no space"},
            {Mark(Mark::kApplied{}), "Applied: the fix is in the file"},
        };
        DetailView view;
        Detail d = line();
        for (const auto &[mark, words] : said) {
            d.mark = mark;
            view.show(d);
            QCOMPARE(view.mark(), words);
        }
        d.edited = true;
        view.show(d);
        QVERIFY(view.edited());
    }

    void retimeDetailExposesSummaryBreakdownFlaggedCuesAndLock() {
        Detail d = line();
        d.at_ms = std::nullopt;
        d.track = Track{2, 1, "English Full", "en"};
        d.more = 0;
        d.state = State::kPending;
        RetimeDetail rd{
            .track_name = "English Full",
            .paired_tracks = {"English Plain"},
            .audio_track = 1,
            .audio_name = "English Dub",
            .audio_language = "eng",
            .total_cues = 12,
            .word_match_pct = 92,
            .has_vad = true,
            .median_move_ms = 140,
            .p90_move_ms = 620,
            .max_move_ms = 1850,
            .vad_confirmed = 7,
            .word_only = 2,
            .gap_filled = 1,
            .shifted = 1,
            .sound = 1,
            .skipped_count = 1,
            .untouched_blocks = 0,
            .locked = false,
            .flagged =
                {
                    FlaggedCue{
                        .cue_index = 1,
                        .old_start_ms = 4'000,
                        .new_start_ms = 5'250,
                        .move_ms = 1'250,
                        .duration_ms = 1'500,
                        .class_ = PlacementClass::kWordOnly,
                        .reason = "large move (+1250 ms)",
                        .text = "Wait for me!",
                        .skipped = true,
                        .skip_conflict = std::nullopt,
                    },
                    FlaggedCue{
                        .cue_index = 4,
                        .old_start_ms = 12'000,
                        .new_start_ms = 11'300,
                        .move_ms = -700,
                        .duration_ms = 380,
                        .class_ = PlacementClass::kGapFilled,
                        .reason = "gap-filled, short (380 ms)",
                        .text = "Go!",
                        .skipped = false,
                        .skip_conflict = "cue #5 start (12000 ms) crosses cue #4 start (12100 ms)",
                    },
                },
            .opens = RetimeMoment{1, 4'000, 1},
        };
        d.kind = Kind(Kind::kRetime{rd});

        DetailView view;
        view.show(d);
        QCOMPARE(view.kind(), "Retime");
        QCOMPARE(view.kindTone(), kindTone(Check::kAsr));
        QVERIFY(view.isRetime());
        QVERIFY(!view.retimeLocked());
        QCOMPARE(view.timing(), QStringList());
        QCOMPARE(view.before(), QStringList());
        QCOMPARE(view.after(), QStringList());
        QCOMPARE(
            view.retimeSummary(),
            (QStringList{
                "Paired tracks: English Plain",
                "92% word match · VAD · 12 cues",
                "Moves: median 140 ms · p90 620 ms · max 1850 ms",
                "Cues: 7 VAD-confirmed, 2 word-only, 1 gap-filled, 1 shifted, 1 sound · 1 skipped",
            }));
        const QVariantList flagged = view.retimeFlagged();
        QCOMPARE(flagged.size(), 2);
        const QVariantMap first = flagged[0].toMap();
        QCOMPARE(first.value("cueIndex").toInt(), 1);
        QCOMPARE(first.value("cueNumber").toInt(), 2);
        QCOMPARE(first.value("time").toString(), "0:00:04.000 → 0:00:05.250 (+1250 ms)");
        QCOMPARE(first.value("reason").toString(), "large move (+1250 ms)");
        QCOMPARE(first.value("text").toString(), "Wait for me!");
        QCOMPARE(first.value("skipped").toBool(), true);
        QCOMPARE(first.value("skipConflict").toString(), "");
        const QVariantMap second = flagged[1].toMap();
        QCOMPARE(second.value("cueIndex").toInt(), 4);
        QCOMPARE(second.value("cueNumber").toInt(), 5);
        QCOMPARE(second.value("time").toString(), "0:00:12.000 → 0:00:11.300 (-700 ms)");
        QCOMPARE(second.value("reason").toString(), "gap-filled, short (380 ms)");
        QCOMPARE(second.value("text").toString(), "Go!");
        QCOMPARE(second.value("skipped").toBool(), false);
        QCOMPARE(second.value("skipConflict").toString(),
                 "cue #5 start (12000 ms) crosses cue #4 start (12100 ms)");
        QCOMPARE(view.technical(),
                 (QStringList{"File: /m/S1/E03.mkv", "Track 2, sid 1: English Full (en)",
                              "Audio track 1: English Dub (eng)", "Paired tracks: English Plain"}));

        // Locked state and no-flagged-cues fallback with opens + no VAD.
        rd.locked = true;
        rd.has_vad = false;
        rd.skipped_count = 0;
        rd.paired_tracks.clear();
        rd.flagged.clear();
        rd.audio_name.clear();
        rd.audio_language.clear();
        d.kind = Kind(Kind::kRetime{rd});
        view.show(d);
        QVERIFY(view.isRetime());
        QVERIFY(view.retimeLocked());
        QCOMPARE(view.retimeFlagged(), QVariantList());
        QCOMPARE(view.retimeSummary(),
                 (QStringList{
                     "92% word match · no VAD · 12 cues",
                     "Moves: median 140 ms · p90 620 ms · max 1850 ms",
                     "Cues: 7 VAD-confirmed, 2 word-only, 1 gap-filled, 1 shifted, 1 sound",
                     "Already applied; restore .orig or recheck to change skips",
                     "Show in Video opens it at 0:00:04.000, on cue #2",
                 }));
        QCOMPARE(view.technical(),
                 (QStringList{"File: /m/S1/E03.mkv", "Track 2, sid 1: English Full (en)",
                              "Audio track 1"}));

        rd.untouched_blocks = 14;
        d.kind = Kind(Kind::kRetime{rd});
        view.show(d);
        QCOMPARE(view.retimeSummary(),
                 (QStringList{
                     "92% word match · no VAD · 12 cues",
                     "Moves: median 140 ms · p90 620 ms · max 1850 ms",
                     "Cues: 7 VAD-confirmed, 2 word-only, 1 gap-filled, 1 shifted, 1 sound · 14 "
                     "non-dialogue untouched",
                     "Already applied; restore .orig or recheck to change skips",
                     "Show in Video opens it at 0:00:04.000, on cue #2",
                 }));
    }

    // The tones the panel's blocks are drawn in are the palette's for taken out and put in, the
    // one in use, with a finding or none.
    void theBlocksTonesAreThePalettesInUse() {
        const auto restore = qScopeGuard([] { useColours(Colours::Default); });
        DetailView view;
        for (const Colours each : everyColours) {
            useColours(each);
            QCOMPARE(view.oldTone(), tones(each, dark()).old);
            QCOMPARE(view.newTone(), tones(each, dark()).added);
            view.show(line());
            QCOMPARE(view.oldTone(), tones(each, dark()).old);
            QCOMPARE(view.newTone(), tones(each, dark()).added);
            view.show(std::nullopt);
        }
    }
};

SUBCHECK_OFFSCREEN_TEST_MAIN(DetailViewTest)
#include "detail_view_test.moc"
