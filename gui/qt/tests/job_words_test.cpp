// The window's words for confirmation sheets, job progress/outcomes, and row marks, with no
// session: values made up and unlike each other, so that a word from the wrong field shows.
#include "job_words.h"

#include <QTest>

#include <limits>
#include <string>
#include <utility>
#include <vector>

using namespace subcheck_ffi;

namespace {

Spent emptySpent() { return Spent{0, 0, 0, 0, 0, 0.0}; }

ApplySummary emptyApplySummary() { return ApplySummary{0, 0, 0, 0, 0, 0}; }

} // namespace

class JobWordsTest : public QObject {
    Q_OBJECT

private slots:
    void applyQuestionWords() {
        const QuestionWords one = questionWords(Question(Question::kApply{1, 1, 0}));
        QCOMPARE(one.kind, "apply");
        QCOMPARE(one.title, "Apply Fixes");
        QCOMPARE(one.heading, "Apply 1 fix to 1 episode?");
        QCOMPARE(one.body, "Originals are kept beside the modified files (.orig).\n"
                           "You can keep reviewing while this runs.");
        QCOMPARE(one.acceptLabel, "Apply Fixes");
        QCOMPARE(one.cancelLabel, "Cancel");
        QCOMPARE(one.canPreview, true);

        const QuestionWords singularApplied = questionWords(Question(Question::kApply{3, 2, 1}));
        QCOMPARE(singularApplied.heading, "Apply 3 fixes to 2 episodes?");
        QCOMPARE(singularApplied.body, "Originals are kept beside the modified files (.orig).\n"
                                       "1 of these is already in its file.\n"
                                       "You can keep reviewing while this runs.");
        QCOMPARE(singularApplied.canPreview, true);

        const QuestionWords pluralApplied = questionWords(Question(Question::kApply{4, 2, 2}));
        QCOMPARE(pluralApplied.heading, "Apply 4 fixes to 2 episodes?");
        QCOMPARE(pluralApplied.body, "Originals are kept beside the modified files (.orig).\n"
                                     "2 of these are already in their files.\n"
                                     "You can keep reviewing while this runs.");
    }

    void recheckQuestionWords() {
        const QuestionWords q = questionWords(Question(Question::kRecheck{"E03", "claude"}));
        QCOMPARE(q.kind, "recheck");
        QCOMPARE(q.title, "Check Episode Again");
        QCOMPARE(q.heading, "Check E03 again with claude?");
        QCOMPARE(q.body, "This calls the language model, which can cost money. "
                         "You can keep reviewing while it runs.");
        QCOMPARE(q.acceptLabel, "Check Again");
        QCOMPARE(q.cancelLabel, "Cancel");
        QCOMPARE(q.canPreview, false);

        const QuestionWords asr = questionWords(Question(Question::kRecheck{"E03", "asr"}));
        QCOMPARE(asr.kind, "recheck");
        QCOMPARE(asr.title, "Check Episode Again");
        QCOMPARE(asr.heading, "Check E03 again with asr?");
        QCOMPARE(asr.body, "This runs ASR retiming again. You can keep reviewing while it runs.");
        QCOMPARE(asr.acceptLabel, "Check Again");
        QCOMPARE(asr.cancelLabel, "Cancel");
        QCOMPARE(asr.canPreview, false);

        // `%1` / `%2` in untrusted label/backend stays literal.
        const QuestionWords pct = questionWords(Question(Question::kRecheck{"E%2", "llm%1"}));
        QCOMPARE(pct.heading, "Check E%2 again with llm%1?");
    }

    void quitScanQuestionWords() {
        const QuestionWords plain =
            questionWords(Question(Question::kQuit{Stopping(Stopping::kScan{1, 3, 0})}));
        QCOMPARE(plain.kind, "quit");
        QCOMPARE(plain.title, "Stop and Quit");
        QCOMPARE(plain.heading, "A check is on 1 of 3 episodes. Stop it and quit?");
        QCOMPARE(plain.body,
                 "Any work already saved is kept; unfinished episodes are left as they were.");
        QCOMPARE(plain.acceptLabel, "Stop and Quit");
        QCOMPARE(plain.cancelLabel, "Keep Working");
        QCOMPARE(plain.canPreview, false);

        const QuestionWords single =
            questionWords(Question(Question::kQuit{Stopping(Stopping::kScan{0, 1, 0})}));
        QCOMPARE(single.heading, "A check is on 0 of 1 episode. Stop it and quit?");

        const QuestionWords queued =
            questionWords(Question(Question::kQuit{Stopping(Stopping::kScan{1, 3, 2})}));
        QCOMPARE(queued.heading,
                 "A check is on 1 of 3 episodes; 2 more queued to check again. Stop it and quit?");

        const QuestionWords starting =
            questionWords(Question(Question::kQuit{Stopping(Stopping::kScan{0, 0, 0})}));
        QCOMPARE(starting.heading, "A check is starting. Stop it and quit?");
    }

    void quitApplyQuestionWords() {
        const struct StageCase {
            ApplyStage stage;
            QString word;
        } stages[] = {
            {ApplyStage::kPlan, "plan"},
            {ApplyStage::kRemux, "remux"},
            {ApplyStage::kCheck, "check"},
            {ApplyStage::kSwap, "swap"},
        };
        const struct KindCase {
            ApplyKind kind;
            QString noun;
            QString body;
        } kinds[] = {
            {ApplyKind::kApply, QStringLiteral("Apply"),
             QStringLiteral("The episode under way is left as it was; finished episodes stay "
                            "applied.")},
            {ApplyKind::kDryRun, QStringLiteral("Preview"),
             QStringLiteral("Nothing has been written to any file.")},
            {ApplyKind::kTracksOnly, QStringLiteral("Export"),
             QStringLiteral("Already exported tracks stay on disk; original files are untouched.")},
            {ApplyKind::kCheck, QStringLiteral("Check"),
             QStringLiteral("Nothing has been written to any file.")},
        };
        for (const KindCase &k : kinds) {
            for (const StageCase &s : stages) {
                const QuestionWords q = questionWords(Question(Question::kQuit{Stopping(
                    Stopping::kApply{k.kind, 1, 4, ApplyAt(ApplyAt::kOn{"E03", s.stage})})}));
                QCOMPARE(q.kind, "quit");
                QCOMPARE(q.title, "Stop and Quit");
                QCOMPARE(q.heading,
                         QStringLiteral("%1 is on E03 (%2), 1 of 4 episodes. Stop it and quit?")
                             .arg(k.noun, s.word));
                QCOMPARE(q.body, k.body);
                QCOMPARE(q.acceptLabel, "Stop and Quit");
                QCOMPARE(q.cancelLabel, "Keep Working");
                QCOMPARE(q.canPreview, false);
            }

            const QuestionWords before = questionWords(Question(Question::kQuit{
                Stopping(Stopping::kApply{k.kind, 1, 1, ApplyAt(ApplyAt::kBefore{"E04"})})}));
            QCOMPARE(
                before.heading,
                QStringLiteral("%1 is before E04, 1 of 1 episode. Stop it and quit?").arg(k.noun));

            const QuestionWords finishing = questionWords(Question(Question::kQuit{
                Stopping(Stopping::kApply{k.kind, 4, 4, ApplyAt(ApplyAt::kFinishing{})})}));
            QCOMPARE(
                finishing.heading,
                QStringLiteral("%1 is finishing, 4 of 4 episodes. Stop it and quit?").arg(k.noun));

            const QuestionWords starting = questionWords(Question(Question::kQuit{
                Stopping(Stopping::kApply{k.kind, 0, 0, ApplyAt(ApplyAt::kStarting{})})}));
            QCOMPARE(starting.heading,
                     QStringLiteral("%1 is starting. Stop it and quit?").arg(k.noun));
        }

        // `%1`/`%4` in file label stays literal.
        const QuestionWords pct = questionWords(Question(Question::kQuit{Stopping(Stopping::kApply{
            ApplyKind::kApply, 1, 4, ApplyAt(ApplyAt::kOn{"E%4", ApplyStage::kRemux})})}));
        QCOMPARE(pct.heading, "Apply is on E%4 (remux), 1 of 4 episodes. Stop it and quit?");
    }

    void scanningJobSummaries() {
        const std::vector<std::pair<Job, QString>> cases = {
            {Job(Job::kScanning{"r1", false, 0, 0, 0, 0, {}, emptySpent(), false}), "Checking…"},
            {Job(Job::kScanning{"r1",
                                false,
                                0,
                                1,
                                0,
                                0,
                                {UnderWay{"E02", Checking(Checking::kReading{})}},
                                emptySpent(),
                                false}),
             "Checking E02 (reading) · 0 findings"},
            {Job(Job::kScanning{"r1",
                                false,
                                0,
                                1,
                                0,
                                1,
                                {UnderWay{"E01", Checking(Checking::kQueued{})}},
                                emptySpent(),
                                false}),
             "Checking E01 (queued) · 1 finding"},
            {Job(Job::kScanning{"r1",
                                false,
                                1,
                                3,
                                0,
                                2,
                                {UnderWay{"E02", Checking(Checking::kAsking{2, 4})}},
                                emptySpent(),
                                false}),
             "Checking 1/3 · E02 (asking 2/4) · 2 findings"},
            {Job(Job::kScanning{"r1",
                                true,
                                2,
                                4,
                                1,
                                3,
                                {UnderWay{"E03", Checking(Checking::kReading{})},
                                 UnderWay{"E04", Checking(Checking::kQueued{})}},
                                emptySpent(),
                                false}),
             "Checking 2/4 · E03 (reading), E04 (queued) · 3 findings · 1 failed"},
        };
        for (const auto &[job, expected] : cases) {
            QCOMPARE(jobSummary(job), expected);
        }
    }

    void aScansWaitComesAfterHowFarItIs() {
        const Wait wait(Wait::kAsking{"srv%1: HTTP 429, waiting 2s to ask again"});
        QCOMPARE(
            jobSummary(Job(Job::kScanning{"r1", false, 0, 0, 0, 0, {}, emptySpent(), false}), wait),
            "Checking… · srv%1: HTTP 429, waiting 2s to ask again · 0 findings");
        const std::vector<UnderWay> reading{UnderWay{"E03", Checking(Checking::kReading{})}};
        QCOMPARE(
            jobSummary(Job(Job::kScanning{"r1", false, 0, 1, 0, 1, reading, emptySpent(), false}),
                       wait),
            "Checking E03 (reading) · srv%1: HTTP 429, waiting 2s to ask again · 1 finding");
        QCOMPARE(
            jobSummary(Job(Job::kScanning{"r1", false, 2, 4, 1, 3, reading, emptySpent(), false}),
                       wait),
            "Checking 2/4 · srv%1: HTTP 429, waiting 2s to ask again · 3 findings · 1 failed");
        QCOMPARE(
            jobSummary(Job(Job::kScanning{"r1", false, 2, 4, 1, 3, reading, emptySpent(), true}),
                       wait),
            "Canceling check… · 2/4");
    }

    void preparingScanSummaries() {
        QCOMPARE(
            jobSummary(Job(Job::kPreparingScan{PrepareStage(PrepareStage::kStarting{}), false})),
            "Starting check…");
        QCOMPARE(jobSummary(Job(
                     Job::kPreparingScan{PrepareStage(PrepareStage::kScanningFolders{}), false})),
                 "Scanning folders…");
        QCOMPARE(jobSummary(Job(Job::kPreparingScan{
                     PrepareStage(PrepareStage::kWaiting{
                         Wait(Wait::kKeyCommand{"local: waiting for its key command"})}),
                     false})),
                 "local: waiting for its key command");
        QCOMPARE(jobSummary(
                     Job(Job::kPreparingScan{PrepareStage(PrepareStage::kWaiting{Wait(Wait::kAsking{
                                                 "srv: asking http://h/v1 what it serves"})}),
                                             false})),
                 "srv: asking http://h/v1 what it serves");
        QCOMPARE(jobSummary(Job(Job::kPreparingScan{
                     PrepareStage(PrepareStage::kWaiting{
                         Wait(Wait::kLoading{"loading qwen into Ollama at http://h"})}),
                     false})),
                 "loading qwen into Ollama at http://h");
        QCOMPARE(jobSummary(Job(Job::kPreparingScan{PrepareStage(PrepareStage::kWaiting{Wait(
                                                        Wait::kAsking{"srv%1: asking http://h"})}),
                                                    false})),
                 "srv%1: asking http://h");
        QCOMPARE(
            jobSummary(Job(Job::kPreparingScan{PrepareStage(PrepareStage::kStarting{}), true})),
            "Canceling check…");
        QCOMPARE(jobSummary(Job(
                     Job::kPreparingScan{PrepareStage(PrepareStage::kScanningFolders{}), true})),
                 "Canceling check…");
        QCOMPARE(jobSummary(Job(Job::kPreparingScan{
                     PrepareStage(PrepareStage::kWaiting{
                         Wait(Wait::kLoading{"loading qwen into Ollama at http://h"})}),
                     true})),
                 "Canceling check…");
    }

    void scanDoneAndFailedSummaries() {
        const auto scanSummary = [](uint64_t checked, uint64_t failed, uint64_t findings) {
            return ScanSummary{"r1", 3, checked, failed, 0, findings, 0, emptySpent(), {}};
        };
        QCOMPARE(jobSummary(Job(Job::kScanDone{false, scanSummary(0, 0, 0)})),
                 "Check finished · 0 episodes");
        QCOMPARE(jobSummary(Job(Job::kScanDone{false, scanSummary(0, 2, 0)})),
                 "Check finished · 2 failed");
        QCOMPARE(jobSummary(Job(Job::kScanDone{false, scanSummary(1, 0, 2)})),
                 "Checked 1 episode · 2 findings");
        QCOMPARE(jobSummary(Job(Job::kScanDone{true, scanSummary(3, 1, 1)})),
                 "Checked 3 episodes · 1 finding · 1 failed");
        QCOMPARE(jobSummary(Job(Job::kScanFailed{"r1", false, "no API key %1"})),
                 "Check failed: no API key %1");
    }

    void preparingApplySummaries() {
        for (const ApplyKind kind :
             {ApplyKind::kApply, ApplyKind::kDryRun, ApplyKind::kTracksOnly, ApplyKind::kCheck}) {
            QCOMPARE(jobSummary(Job(Job::kPreparingApply{kind, false})), "Loading folder…");
            QCOMPARE(jobSummary(Job(Job::kPreparingApply{kind, true})), "Canceling…");
        }
    }

    void applyingAndApplyDoneAndFailedSummaries() {
        QCOMPARE(
            jobSummary(Job(Job::kApplying{ApplyKind::kApply, 0, 0, ApplyAt(ApplyAt::kStarting{}),
                                          emptyApplySummary(), false})),
            "Applying…");
        QCOMPARE(
            jobSummary(Job(Job::kApplying{ApplyKind::kDryRun, 0, 0, ApplyAt(ApplyAt::kStarting{}),
                                          emptyApplySummary(), false})),
            "Previewing…");
        QCOMPARE(jobSummary(
                     Job(Job::kApplying{ApplyKind::kTracksOnly, 0, 0, ApplyAt(ApplyAt::kStarting{}),
                                        emptyApplySummary(), false})),
                 "Exporting…");
        QCOMPARE(
            jobSummary(Job(Job::kApplying{ApplyKind::kCheck, 0, 0, ApplyAt(ApplyAt::kStarting{}),
                                          emptyApplySummary(), false})),
            "Checking…");
        QCOMPARE(
            jobSummary(Job(Job::kApplying{ApplyKind::kApply, 0, 2, ApplyAt(ApplyAt::kStarting{}),
                                          emptyApplySummary(), false})),
            "Applying 0/2 · starting");
        QCOMPARE(jobSummary(Job(Job::kApplying{ApplyKind::kApply, 1, 2,
                                               ApplyAt(ApplyAt::kOn{"E01", ApplyStage::kRemux}),
                                               emptyApplySummary(), false})),
                 "Applying 1/2 · E01 (remux)");
        QCOMPARE(jobSummary(Job(Job::kApplying{ApplyKind::kDryRun, 1, 2,
                                               ApplyAt(ApplyAt::kOn{"E01", ApplyStage::kPlan}),
                                               emptyApplySummary(), false})),
                 "Previewing 1/2 · E01 (plan)");
        QCOMPARE(jobSummary(Job(Job::kApplying{ApplyKind::kTracksOnly, 1, 2,
                                               ApplyAt(ApplyAt::kOn{"E01", ApplyStage::kPlan}),
                                               ApplySummary{2, 0, 0, 0, 0, 0}, false})),
                 "Exporting 1/2 · E01 (plan) · 2 exported");
        QCOMPARE(jobSummary(Job(Job::kApplying{ApplyKind::kCheck, 1, 2,
                                               ApplyAt(ApplyAt::kOn{"E01", ApplyStage::kCheck}),
                                               ApplySummary{3, 1, 0, 0, 0, 0}, false})),
                 "Checking 1/2 · E01 (check) · 3 verified · 1 already applied");
        QCOMPARE(jobSummary(Job(Job::kApplying{ApplyKind::kApply, 1, 3,
                                               ApplyAt(ApplyAt::kOn{"E02", ApplyStage::kCheck}),
                                               ApplySummary{2, 1, 0, 0, 1, 0}, false})),
                 "Applying 1/3 · E02 (check) · 2 applied · 1 already applied");
        QCOMPARE(jobSummary(
                     Job(Job::kApplying{ApplyKind::kDryRun, 1, 3, ApplyAt(ApplyAt::kBefore{"E03"}),
                                        ApplySummary{2, 0, 1, 0, 0, 0}, false})),
                 "Previewing 1/3 · before E03 · 2 would apply · 1 by hand");
        QCOMPARE(
            jobSummary(Job(Job::kApplying{ApplyKind::kApply, 2, 2, ApplyAt(ApplyAt::kFinishing{}),
                                          ApplySummary{1, 0, 0, 1, 1, 1}, false})),
            "Applying 2/2 · finishing · 1 applied · 1 not found · 1 failed");

        // ApplyDone (real)
        QCOMPARE(jobSummary(Job(Job::kApplyDone{
                     ApplyKind::kApply, ApplySummary{3, 0, 0, 0, 2, 0}, {}, std::nullopt})),
                 "Applied 3 fixes in 2 episodes");
        QCOMPARE(jobSummary(Job(Job::kApplyDone{
                     ApplyKind::kApply, ApplySummary{1, 2, 3, 4, 1, 5}, {}, std::nullopt})),
                 "Applied 1 fix in 1 episode · 2 already applied · 3 by hand · 4 not found · "
                 "5 failed");
        QCOMPARE(jobSummary(Job(Job::kApplyDone{
                     ApplyKind::kApply, ApplySummary{0, 0, 2, 0, 0, 0}, {}, std::nullopt})),
                 "No fixes written · 2 by hand");
        QCOMPARE(jobSummary(Job(Job::kApplyDone{
                     ApplyKind::kApply, ApplySummary{0, 2, 0, 0, 0, 0}, {}, std::nullopt})),
                 "No fixes written · 2 already applied");

        // ApplyDone (dry run)
        QCOMPARE(jobSummary(Job(Job::kApplyDone{
                     ApplyKind::kDryRun, ApplySummary{3, 0, 0, 0, 0, 0}, {}, std::nullopt})),
                 "Preview: 3 would apply");
        QCOMPARE(jobSummary(Job(Job::kApplyDone{
                     ApplyKind::kDryRun, ApplySummary{2, 1, 3, 1, 0, 2}, {}, std::nullopt})),
                 "Preview: 2 would apply · 1 already applied · 3 by hand · 1 not found · 2 failed");
        QCOMPARE(jobSummary(Job(Job::kApplyDone{
                     ApplyKind::kDryRun, ApplySummary{0, 2, 0, 0, 0, 0}, {}, std::nullopt})),
                 "Preview: 0 would apply · 2 already applied");

        // ApplyDone (tracks only)
        QCOMPARE(jobSummary(Job(Job::kApplyDone{ApplyKind::kTracksOnly,
                                                ApplySummary{3, 1, 0, 0, 0, 0},
                                                {"mkvmerge -o out.mkv in.mkv"},
                                                "subcheck apply r --check"})),
                 "Exported 3 fixes · 1 already applied");
        QCOMPARE(jobSummary(Job(Job::kApplyDone{
                     ApplyKind::kTracksOnly, ApplySummary{1, 0, 0, 0, 0, 0}, {}, std::nullopt})),
                 "Exported 1 fix");
        QCOMPARE(jobSummary(Job(Job::kApplyDone{
                     ApplyKind::kTracksOnly, ApplySummary{0, 2, 1, 0, 0, 0}, {}, std::nullopt})),
                 "No tracks exported · 2 already applied · 1 by hand");

        // ApplyDone (check)
        QCOMPARE(jobSummary(Job(Job::kApplyDone{
                     ApplyKind::kCheck, ApplySummary{3, 0, 0, 0, 0, 1}, {}, std::nullopt})),
                 "Verified 3 fixes · 1 failed");
        QCOMPARE(jobSummary(Job(Job::kApplyDone{
                     ApplyKind::kCheck, ApplySummary{1, 0, 0, 0, 0, 0}, {}, std::nullopt})),
                 "Verified 1 fix");
        QCOMPARE(jobSummary(Job(Job::kApplyDone{
                     ApplyKind::kCheck, ApplySummary{0, 1, 0, 0, 0, 0}, {}, std::nullopt})),
                 "No fixes verified · 1 already applied");

        // ApplyFailed
        QCOMPARE(jobSummary(Job(Job::kApplyFailed{ApplyKind::kApply, "mkvmerge failed %1"})),
                 "Apply failed: mkvmerge failed %1");
        QCOMPARE(jobSummary(Job(Job::kApplyFailed{ApplyKind::kDryRun, "disk full %2"})),
                 "Preview failed: disk full %2");
        QCOMPARE(jobSummary(Job(Job::kApplyFailed{ApplyKind::kTracksOnly, "bad dir %1"})),
                 "Export failed: bad dir %1");
        QCOMPARE(jobSummary(Job(Job::kApplyFailed{ApplyKind::kCheck, "missing remux %1"})),
                 "Check failed: missing remux %1");
    }

    void entryMarksTextFormatsEmptyUniformPartialAndMixed() {
        QCOMPARE(entryMarksText({}, 1), "");

        const struct UniformCase {
            MarkKind kind;
            QString text;
        } uniforms[] = {
            {MarkKind::kApplied, "Applied"},
            {MarkKind::kWouldApply, "Would apply"},
            {MarkKind::kByHand, "By hand"},
            {MarkKind::kAlreadyApplied, "Already applied"},
            {MarkKind::kWouldBeByHand, "Would be by hand"},
            {MarkKind::kNotFound, "Not found"},
            {MarkKind::kWouldNotBeFound, "Would not be found"},
            {MarkKind::kFailed, "Failed"},
            {MarkKind::kWouldFail, "Would fail"},
        };
        for (const UniformCase &u : uniforms) {
            QCOMPARE(entryMarksText({MarkCount{u.kind, 1}}, 1), u.text);
            QCOMPARE(entryMarksText({MarkCount{u.kind, 3}}, 3), u.text);
        }

        // Partial group (only some shown members marked)
        QCOMPARE(entryMarksText({MarkCount{MarkKind::kApplied, 2}}, 3), "Applied 2");

        // Mixed group
        QCOMPARE(
            entryMarksText({MarkCount{MarkKind::kApplied, 2}, MarkCount{MarkKind::kByHand, 1}}, 3),
            "Applied 2 · By hand 1");
    }

    void cancellingJobSummaryWords() {
        QCOMPARE(jobSummary(Job(Job::kScanning{"r1", true, 0, 1, 0, 0, {}, emptySpent(), true})),
                 "Canceling check…");
        QCOMPARE(jobSummary(Job(Job::kScanning{
                     "r1",
                     false,
                     1,
                     3,
                     0,
                     2,
                     {UnderWay{"E02", Checking(Checking::kReading{})}},
                     emptySpent(),
                     true,
                 })),
                 "Canceling check… · 1/3");
        QCOMPARE(
            jobSummary(Job(Job::kApplying{ApplyKind::kApply, 0, 0, ApplyAt(ApplyAt::kStarting{}),
                                          emptyApplySummary(), true})),
            "Canceling apply…");
        QCOMPARE(
            jobSummary(Job(Job::kApplying{ApplyKind::kApply, 1, 3, ApplyAt(ApplyAt::kBefore{"E02"}),
                                          emptyApplySummary(), true})),
            "Canceling apply… · 1/3");
        QCOMPARE(
            jobSummary(Job(Job::kApplying{ApplyKind::kDryRun, 0, 0, ApplyAt(ApplyAt::kStarting{}),
                                          emptyApplySummary(), true})),
            "Canceling preview…");
        QCOMPARE(
            jobSummary(Job(Job::kApplying{ApplyKind::kDryRun, 1, 2, ApplyAt(ApplyAt::kFinishing{}),
                                          emptyApplySummary(), true})),
            "Canceling preview… · 1/2");
        QCOMPARE(jobSummary(
                     Job(Job::kApplying{ApplyKind::kTracksOnly, 0, 0, ApplyAt(ApplyAt::kStarting{}),
                                        emptyApplySummary(), true})),
                 "Canceling export…");
        QCOMPARE(jobSummary(Job(Job::kApplying{ApplyKind::kTracksOnly, 1, 3,
                                               ApplyAt(ApplyAt::kBefore{"E02"}),
                                               emptyApplySummary(), true})),
                 "Canceling export… · 1/3");
        QCOMPARE(
            jobSummary(Job(Job::kApplying{ApplyKind::kCheck, 0, 0, ApplyAt(ApplyAt::kStarting{}),
                                          emptyApplySummary(), true})),
            "Canceling check…");
        QCOMPARE(
            jobSummary(Job(Job::kApplying{ApplyKind::kCheck, 1, 2, ApplyAt(ApplyAt::kFinishing{}),
                                          emptyApplySummary(), true})),
            "Canceling check… · 1/2");
    }

    void cancelledJobSummaryWords() {
        const auto scanSummary = [](uint64_t checked, uint64_t failed, uint64_t findings) {
            return ScanSummary{"r1", 3, checked, failed, 0, findings, 0, emptySpent(), {}};
        };
        QCOMPARE(jobSummary(Job(Job::kScanCancelled{false, scanSummary(0, 0, 0)})),
                 "Check canceled");
        QCOMPARE(jobSummary(Job(Job::kScanCancelled{false, scanSummary(0, 2, 0)})),
                 "Check canceled · 2 failed");
        QCOMPARE(jobSummary(Job(Job::kScanCancelled{false, scanSummary(2, 0, 3)})),
                 "Check canceled · Checked 2 episodes · 3 findings");
        QCOMPARE(jobSummary(Job(Job::kScanCancelled{true, scanSummary(1, 1, 0)})),
                 "Check canceled · Checked 1 episode · 0 findings · 1 failed");
        QCOMPARE(jobSummary(Job(Job::kApplyCancelled{
                     ApplyKind::kApply, emptyApplySummary(), {}, std::nullopt})),
                 "Apply canceled");
        QCOMPARE(jobSummary(Job(Job::kApplyCancelled{
                     ApplyKind::kApply, ApplySummary{2, 0, 1, 0, 1, 0}, {}, std::nullopt})),
                 "Apply canceled · Applied 2 fixes in 1 episode · 1 by hand");
        QCOMPARE(jobSummary(Job(Job::kApplyCancelled{
                     ApplyKind::kDryRun, emptyApplySummary(), {}, std::nullopt})),
                 "Preview canceled");
        QCOMPARE(jobSummary(Job(Job::kApplyCancelled{
                     ApplyKind::kDryRun, ApplySummary{3, 1, 0, 0, 0, 0}, {}, std::nullopt})),
                 "Preview canceled · 3 would apply · 1 already applied");
        QCOMPARE(jobSummary(Job(Job::kApplyCancelled{
                     ApplyKind::kTracksOnly, emptyApplySummary(), {}, std::nullopt})),
                 "Export canceled");
        QCOMPARE(jobSummary(Job(Job::kApplyCancelled{
                     ApplyKind::kTracksOnly, ApplySummary{2, 0, 1, 0, 0, 0}, {}, std::nullopt})),
                 "Export canceled · Exported 2 fixes · 1 by hand");
        QCOMPARE(jobSummary(Job(Job::kApplyCancelled{
                     ApplyKind::kCheck, emptyApplySummary(), {}, std::nullopt})),
                 "Check canceled");
        QCOMPARE(jobSummary(Job(Job::kApplyCancelled{
                     ApplyKind::kCheck, ApplySummary{3, 0, 0, 1, 0, 0}, {}, std::nullopt})),
                 "Check canceled · Verified 3 fixes · 1 not found");
    }

    void spentLinesFormatting() {
        QCOMPARE(spentLines(emptySpent()), QStringList{});
        QCOMPARE(spentLines(Spent{1, 0, 980, 42, 1, 0.0025}),
                 (QStringList{"1 call", "980 in / 42 out tokens", "$0.0025 at API prices"}));
        QCOMPARE(spentLines(Spent{4, 4, 0, 0, 0, 0.0}),
                 (QStringList{"4 calls (none reported usage)"}));
        QCOMPARE(spentLines(Spent{5, 2, 999'500, 31'240, 3, 3.21}),
                 (QStringList{"5 calls (2 reported no usage)", "1.00M in / 31.2k out tokens",
                              "at least $3.21 at API prices"}));
        QCOMPARE(spentLines(Spent{1, 0, 1'234'000'000, 1, 1, 0.0}),
                 (QStringList{"1 call", "1.23G in / 1 out tokens", "$0.00 at API prices"}));
        QCOMPARE(spentLines(Spent{1, 0, 1, 1, 1, 1e-9}),
                 (QStringList{"1 call", "1 in / 1 out tokens", "<$0.000001 at API prices"}));
        QCOMPARE(spentLines(Spent{1, 0, 1, 1, 1, 0.10}),
                 (QStringList{"1 call", "1 in / 1 out tokens", "$0.10 at API prices"}));
        QCOMPARE(spentLines(Spent{1, 0, 1, 1, 1, 0.013}),
                 (QStringList{"1 call", "1 in / 1 out tokens", "$0.013 at API prices"}));
        QCOMPARE(spentLines(Spent{1, 0, 99'950, 999'499, 1, 0.0999}),
                 (QStringList{"1 call", "100k in / 999k out tokens", "$0.10 at API prices"}));
        QCOMPARE(spentLines(Spent{1, 0, std::numeric_limits<uint64_t>::max(), 1, 1, 0.00999}),
                 (QStringList{"1 call", "18446744074G in / 1 out tokens", "$0.010 at API prices"}));
        QCOMPARE(spentLines(Spent{1, 0, 1, 1, 1, 0.000003}),
                 (QStringList{"1 call", "1 in / 1 out tokens", "$0.000003 at API prices"}));
    }
};

QTEST_GUILESS_MAIN(JobWordsTest)
#include "job_words_test.moc"
