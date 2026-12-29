#include "session_bridge.h"

#include "overloaded.h"
#include "reveal.h"
#include "status_words.h"
#include "words.h"

#include <QClipboard>
#include <QDateTime>
#include <QDir>
#include <QFileInfo>
#include <QGuiApplication>
#include <QKeySequence>
#include <QRegularExpression>
#include <QSet>

#include <algorithm>
#include <chrono>
#include <exception>
#include <limits>
#include <tuple>
#include <utility>
#include <variant>

using namespace subcheck_ffi;

namespace {

QStringList toQStringList(const std::vector<std::string> &rows) {
    QStringList result;
    result.reserve(static_cast<qsizetype>(rows.size()));
    for (const std::string &row : rows) {
        result << text(row);
    }
    return result;
}

// What an error that gives no reason says. A failure is known by its text alone: the dialog, the
// one way out of a failed review, shows only with text, and quit and dismiss look for it.
const char *const noReason = "review ended on an error that gave no reason";

// Whether two keys name one entry of the list: the same row, or the same member of a row.
bool sameEntry(const std::optional<EntryKey> &a, const std::optional<EntryKey> &b) {
    if (!a || !b) {
        return !a && !b;
    }
    const auto *rowA = std::get_if<EntryKey::kRow>(&a->get_variant());
    const auto *rowB = std::get_if<EntryKey::kRow>(&b->get_variant());
    if (rowA || rowB) {
        return rowA && rowB && rowA->v1 == rowB->v1;
    }
    return std::get<EntryKey::kMember>(a->get_variant()).v1 ==
           std::get<EntryKey::kMember>(b->get_variant()).v1;
}

bool sameQuestionWords(const QuestionWords &a, const QuestionWords &b) {
    return std::tie(a.kind, a.title, a.heading, a.body, a.acceptLabel, a.cancelLabel,
                    a.canPreview) ==
           std::tie(b.kind, b.title, b.heading, b.body, b.acceptLabel, b.cancelLabel, b.canPreview);
}

// What is left until `at`, in whole ms since the Unix epoch, on the clock review reads: none once
// it has passed, and at most what a timer can wait, as a clock set back can put `at` far off.
int msUntil(int64_t at) {
    const qint64 left = at - QDateTime::currentMSecsSinceEpoch();
    return static_cast<int>(std::clamp<qint64>(left, 0, std::numeric_limits<int>::max()));
}

// The Settings window's sample: a word taken out and a longer one put in, as a typo's fix is.
Detail sampleFinding() {
    return Detail{
        .file = {},
        .label = {},
        .group = std::nullopt,
        .at_ms = std::nullopt,
        .track = std::nullopt,
        .more = 0,
        .note = std::nullopt,
        .checking = std::nullopt,
        .truncated = std::nullopt,
        .state = State::kPending,
        .edited = false,
        .mark = std::nullopt,
        .original = "We should of left before it got dark.",
        .wording = "We should have left before it got dark.",
        .original_changed = Span{10, 12},
        .wording_changed = Span{10, 14},
        .reason = {},
        .kind = Kind(Kind::kLine{{}, {}}),
    };
}

struct JobProgress {
    bool cancelling = false;
    bool indeterminate = false;
    double value = 0.0;
};

double clampedRatio(uint64_t num, uint64_t den) {
    // Callers ensure den > 0.
    return std::clamp(static_cast<double>(num) / static_cast<double>(den), 0.0, 1.0);
}

JobProgress jobProgress(const std::optional<Job> &job, bool busy) {
    if (!job) {
        return {false, busy, 0.0};
    }
    return std::visit(
        Overloaded{
            [](const Job::kPreparingScan &p) -> JobProgress { return {p.cancelling, true, 0.0}; },
            [](const Job::kPreparingApply &p) -> JobProgress { return {p.cancelling, true, 0.0}; },
            [](const Job::kScanning &s) -> JobProgress {
                if (s.queued == 1 && s.under_way.size() == 1) {
                    if (const auto *asking =
                            std::get_if<Checking::kAsking>(&s.under_way[0].stage.get_variant());
                        asking && asking->chunks > 0) {
                        return {s.cancelling, false,
                                clampedRatio(asking->answered, asking->chunks)};
                    }
                }
                if (s.queued > 1) {
                    return {s.cancelling, false, clampedRatio(s.done, s.queued)};
                }
                return {s.cancelling, true, 0.0};
            },
            [](const Job::kApplying &a) -> JobProgress {
                if (a.queued > 1) {
                    return {a.cancelling, false, clampedRatio(a.done, a.queued)};
                }
                return {a.cancelling, true, 0.0};
            },
            [](const auto &) -> JobProgress { return {false, false, 0.0}; },
        },
        job->get_variant());
}

struct ApplyExport {
    QStringList commands;
    QString checkHint;
};

ApplyExport applyExport(const std::optional<Job> &job) {
    if (!job) {
        return {};
    }
    const auto extract = [](const std::vector<std::string> &commands,
                            const std::optional<std::string> &checkHint) -> ApplyExport {
        if (commands.empty()) {
            return {};
        }
        QStringList out;
        out.reserve(static_cast<qsizetype>(commands.size()));
        for (const std::string &cmd : commands) {
            out << text(cmd);
        }
        return {std::move(out), checkHint ? text(*checkHint) : QString()};
    };
    return std::visit(
        Overloaded{
            [&](const Job::kApplyDone &d) { return extract(d.commands, d.check_hint); },
            [&](const Job::kApplyCancelled &c) { return extract(c.commands, c.check_hint); },
            [](const auto &) -> ApplyExport { return {}; },
        },
        job->get_variant());
}

std::optional<ApplyTarget> parseApplyTarget(const QString &targetKind, const QString &targetPath) {
    if (targetKind == QLatin1String("current")) {
        return ApplyTarget(ApplyTarget::kCurrent{});
    }
    if (targetKind == QLatin1String("folder")) {
        return ApplyTarget(ApplyTarget::kFolder{targetPath.toStdString()});
    }
    if (targetKind == QLatin1String("path")) {
        std::vector<std::string> paths;
        if (!targetPath.trimmed().isEmpty()) {
            paths.push_back(targetPath.toStdString());
        }
        return ApplyTarget(ApplyTarget::kPaths{std::move(paths)});
    }
    return std::nullopt;
}

std::optional<ApplyMode> parseApplyMode(const QString &mode, bool keepBackup, bool fullCheck,
                                        const QString &tracksDir) {
    if (mode == QLatin1String("apply")) {
        return ApplyMode(ApplyMode::kApply{keepBackup, fullCheck});
    }
    if (mode == QLatin1String("dryRun")) {
        return ApplyMode(ApplyMode::kDryRun{});
    }
    if (mode == QLatin1String("tracksOnly")) {
        return ApplyMode(ApplyMode::kTracksOnly{tracksDir.toStdString()});
    }
    if (mode == QLatin1String("check")) {
        return ApplyMode(ApplyMode::kCheck{fullCheck});
    }
    return std::nullopt;
}

} // namespace

SessionBridge::SessionBridge(std::vector<std::string> selector, PlayerPort &player,
                             std::ostream &out, std::ostream &err, std::chrono::milliseconds wait,
                             QObject *parent)
    : QObject(parent), selector(std::move(selector)), port(player), out(out), err(err) {
    connect(&port, &PlayerPort::reported, this, &SessionBridge::report);
    // The end's release ends any Open, and with it the animation.
    connect(&port, &PlayerPort::openingChanged, this, &SessionBridge::noteWait);
    connect(&port, &PlayerPort::landsPlayingChanged, this, &SessionBridge::noteWait);
    connect(&port, &PlayerPort::shows, this, [this](const std::string &file) {
        if (!videoClosed) {
            nameVideo(QString::fromStdString(files.labelOf(file).value_or(std::string())));
        }
    });
    connect(&loading, &LoadingFlag::shownChanged, this, &SessionBridge::videoLoadingChanged);
    // Queued: each event the pump reads is applied on this object's thread, in the pump's order.
    connect(this, &SessionBridge::eventArrived, this, &SessionBridge::apply, Qt::QueuedConnection);
    // Precise, as a coarse timer may fire early, before review has had the whole wait.
    quitWait.setTimerType(Qt::PreciseTimer);
    quitWait.setSingleShot(true);
    quitWait.setInterval(wait);
    connect(&quitWait, &QTimer::timeout, this, &SessionBridge::giveUp);
    // Precise, as a coarse timer may end early, which only sets it again for the rest.
    wake.setTimerType(Qt::PreciseTimer);
    wake.setSingleShot(true);
    connect(&wake, &QTimer::timeout, this, &SessionBridge::wakeReview);
    example.show(sampleFinding());
}

SessionBridge::~SessionBridge() {
    if (std::optional<Event::kEnded> end = letGo()) {
        say(*end);
    }
}

// Every call into the session can throw: a contract mismatch at the first, a Rust panic, or text
// that is not UTF-8. Nothing may throw through Qt's event loop, so a throw ends review as a fatal
// end does.
template <typename Call> void SessionBridge::guarded(Call call) {
    try {
        call();
    } catch (const std::exception &e) {
        fail(e.what());
    }
}

void SessionBridge::start() {
    // The window offers no apply yet, nor a way to ask for karaoke's re-spacing.
    guarded([this] { session = Session::open(selector, false); });
    if (!session) {
        return;
    }
    wokeFor.reset();
    relay = std::make_shared<Relay>();
    relay->to = this;
    // The pump reads a session it holds itself, never the bridge's, which letGo lets go of, and
    // hands what it reads on through the relay. A throw is a Rust panic, which ends review as a
    // fatal end does.
    pump.reset(QThread::create([relay = relay, session = session] {
        const auto pass = [&relay](const Event &e) {
            const std::lock_guard<std::mutex> held(relay->lock);
            if (const auto *end = std::get_if<Event::kEnded>(&e.get_variant())) {
                relay->end = *end;
            }
            if (relay->to) {
                emit relay->to->eventArrived(e);
            }
        };
        try {
            while (std::optional<Event> e = session->next_event()) {
                pass(*e);
            }
        } catch (const std::exception &e) {
            pass(Event(Event::kEnded{std::string(e.what()), {}}));
        }
    }));
    pump->start();
    // Review's first action: whether the video follows, which review has not been told.
    send(Action(Action::kSetFollowing{follows}));
}

void SessionBridge::setLaunchNote(const QString &note) { launchNote = note; }

FindingsModel *SessionBridge::findings() { return &list; }

FoldersModel *SessionBridge::folders() { return &reviews; }

FiltersModel *SessionBridge::filters() { return &shows; }

EpisodeOrder *SessionBridge::episodes() { return &order; }

DetailView *SessionBridge::detail() { return &details; }

DetailView *SessionBridge::sample() { return &example; }

PlayerPort *SessionBridge::player() { return &port; }

QString SessionBridge::title() const {
    if (!opened) {
        return QStringLiteral("subcheck");
    }
    return summary.has_review ? text(summary.title) : QStringLiteral("Subcheck");
}

QString SessionBridge::counts() const {
    if (!hasReview()) {
        return {};
    }
    return QStringLiteral("%1 to review · %2 accepted · %3 rejected")
        .arg(summary.pending)
        .arg(summary.accepted)
        .arg(summary.rejected);
}

QString SessionBridge::heading() const { return hasReview() ? shows.heading() : QString(); }

QString SessionBridge::switchLabel() const {
    return summary.of_paths ? QStringLiteral("Show Newest Check") : QStringLiteral("Show Folders");
}

QString SessionBridge::statusLine() const {
    // Until the end comes, which can take the whole wait, so that the window says why it stays.
    if (quitting) {
        return QStringLiteral("Quitting: waiting for review to end");
    }
    if (!opened) {
        return QStringLiteral("Opening…");
    }
    return summary.status ? statusWords(*summary.status) : QString();
}

int SessionBridge::selected() const {
    return summary.selected ? static_cast<int>(*summary.selected) : -1;
}

QString SessionBridge::emptyWords() const {
    if (!hasReview() || list.rowCount() > 0) {
        return {};
    }
    // Review's counts are the whole view's, whatever the filter shows.
    return summary.pending + summary.accepted + summary.rejected == 0
               ? QStringLiteral("No findings in this run")
               : QStringLiteral("No findings under this filter");
}

bool SessionBridge::canExpand() const {
    const EntryView *entry = list.at(selected());
    return entry && (entry->is_member || entry->total > 1);
}

bool SessionBridge::expanded() const {
    const EntryView *entry = list.at(selected());
    return entry && (entry->is_member || entry->expanded);
}

bool SessionBridge::editing() const { return summary.edit.has_value(); }

QString SessionBridge::editWording() const {
    return summary.edit ? QString::fromStdString(summary.edit->wording) : QString();
}

bool SessionBridge::canEdit() const {
    const EntryView *entry = list.at(selected());
    return entry && entry->editable;
}

bool SessionBridge::canPreviewLineBreak() const {
    return summary.can_preview_line_break && lineBreakFindingVisible();
}

QString SessionBridge::lineBreakPreviewId() const {
    return summary.line_break_preview && lineBreakFindingVisible()
               ? QString::number(summary.line_break_preview->id)
               : QString();
}

QStringList SessionBridge::lineBreakSourceRows() const {
    return summary.line_break_preview ? toQStringList(summary.line_break_preview->source_rows)
                                      : QStringList();
}

QStringList SessionBridge::lineBreakResultRows() const {
    return summary.line_break_preview ? toQStringList(summary.line_break_preview->result_rows)
                                      : QStringList();
}

QString SessionBridge::lineBreakCoverage() const {
    if (!summary.line_break_preview) {
        return {};
    }
    const auto &preview = *summary.line_break_preview;
    const QString events =
        (preview.events == 1 ? tr("%1 event") : tr("%1 events")).arg(preview.events);
    const QString tracks =
        (preview.tracks == 1 ? tr("%1 track") : tr("%1 tracks")).arg(preview.tracks);
    return tr("%1 across %2").arg(events, tracks);
}

bool SessionBridge::canCopy() const { return canCopyAt(selected()); }

QString SessionBridge::episodeName() const {
    // An episode with no findings, clicked, has no finding to be beside: its view shows what the
    // click asked for, until it ends as the header's showingEpisode says. Else review sends the
    // logs of the file selected, which stays where a click on an episode left it while the finding
    // selected moves on: beside a finding of another episode, they are not its. A row of several
    // is each of its episodes', and its members name them as the list does.
    if (showsQuietEpisode()) {
        return QString::fromStdString(*files.labelOf(quiet->path));
    }
    if (showsHeldEpisode()) {
        return QString::fromStdString(*files.labelOf(heldEpisode->path));
    }
    return liveEpisodeName();
}

QString SessionBridge::liveEpisodeName() const {
    if (!logs || !summary.file_selected) {
        return {};
    }
    const std::optional<std::string> label =
        files.labelAt(static_cast<int>(*summary.file_selected));
    return label && details.isOf(*label) ? QString::fromStdString(*label) : QString();
}

QStringList SessionBridge::episodeLog() const {
    if (episodeName().isEmpty()) {
        return {};
    }
    const FileLogs &of = showsQuietEpisode()  ? quiet->logs
                         : showsHeldEpisode() ? heldEpisode->logs
                                              : *logs;
    QStringList said;
    for (const std::string &line : of.log) {
        said << QString::fromStdString(line);
    }
    if (!of.apply_log.empty()) {
        said << QString();
        for (const std::string &line : of.apply_log) {
            said << QString::fromStdString(line);
        }
    }
    return said;
}

bool SessionBridge::showingEpisode() const { return showsQuietEpisode(); }

QString SessionBridge::fatal() const { return fatalText; }

bool SessionBridge::videoLoading() const { return loading.shown(); }

bool SessionBridge::videoWaits() const { return waitingForVideo(); }

bool SessionBridge::opensPlaying() const {
    if (!waitingForVideo()) {
        return false;
    }
    // The port knows nothing of the Open review sends once its check answers until it is handed
    // over; that Open reads whether mpv plays as the Opens the port still runs leave mpv, so it
    // lands playing if they do, whatever review held for it.
    const bool held = summary.stamping ? summary.held : openFollows && heldForOpen;
    return held || port.landsPlaying();
}

bool SessionBridge::videoPaused() const { return videoIsPaused; }

void SessionBridge::setVideoPaused(bool paused) {
    if (paused == videoIsPaused) {
        return;
    }
    videoIsPaused = paused;
    emit videoPausedChanged();
    noteWait();
}

bool SessionBridge::showsPlay() const {
    return videoWaits() ? videoIsPaused && !opensPlaying() : videoIsPaused;
}

bool SessionBridge::canPlayPause() const {
    return hasReview() && (!showsQuietEpisode() || summary.video_open);
}

QString SessionBridge::videoLabel() const { return videoName; }

bool SessionBridge::following() const { return follows; }

void SessionBridge::setFollowing(bool on) {
    if (on == follows) {
        return;
    }
    follows = on;
    emit followingChanged();
    // Before the session opens, start() tells review.
    if (session) {
        send(Action(Action::kSetFollowing{on}));
    }
}

QString SessionBridge::questionKind() const { return currentQuestion.kind; }

int SessionBridge::questionId() const { return currentQuestionId; }

QString SessionBridge::questionTitle() const { return currentQuestion.title; }

QString SessionBridge::questionHeading() const { return currentQuestion.heading; }

QString SessionBridge::questionBody() const { return currentQuestion.body; }

QString SessionBridge::questionAcceptLabel() const { return currentQuestion.acceptLabel; }

QString SessionBridge::questionCancelLabel() const { return currentQuestion.cancelLabel; }

bool SessionBridge::questionCanPreview() const { return currentQuestion.canPreview; }

bool SessionBridge::jobRunning() const { return summary.busy; }

bool SessionBridge::hasReview() const { return opened && summary.has_review; }

bool SessionBridge::canStartScan() const {
    return !quitting && opened && !editing() && !summary.busy && fatalText.isEmpty();
}

bool SessionBridge::jobApplying() const {
    return summary.job &&
           (std::holds_alternative<Job::kPreparingApply>(summary.job->get_variant()) ||
            std::holds_alternative<Job::kApplying>(summary.job->get_variant()));
}

bool SessionBridge::jobMutatingApply() const {
    if (!summary.job) {
        return false;
    }
    return std::visit(Overloaded{
                          [](const Job::kPreparingApply &p) { return p.kind == ApplyKind::kApply; },
                          [](const Job::kApplying &a) { return a.kind == ApplyKind::kApply; },
                          [](const auto &) { return false; },
                      },
                      summary.job->get_variant());
}

bool SessionBridge::jobPreparing() const {
    return summary.job &&
           (std::holds_alternative<Job::kPreparingScan>(summary.job->get_variant()) ||
            std::holds_alternative<Job::kPreparingApply>(summary.job->get_variant()));
}

bool SessionBridge::jobCancelling() const {
    return jobProgress(summary.job, summary.busy).cancelling;
}

bool SessionBridge::jobProgressIndeterminate() const {
    return jobProgress(summary.job, summary.busy).indeterminate;
}

double SessionBridge::jobProgressValue() const {
    return jobProgress(summary.job, summary.busy).value;
}

QString SessionBridge::jobText() const {
    return summary.job ? jobSummary(*summary.job) : QString();
}

QStringList SessionBridge::spentLines() const { return ::spentLines(summary.spent); }

QString SessionBridge::toolbarSubtitle() const {
    if (!opened) {
        return {};
    }
    if (!hasReview()) {
        return jobRunning() ? jobText() : QString();
    }
    const QString job = jobText();
    if (jobRunning()) {
        return job;
    }
    if (!job.isEmpty()) {
        return QStringLiteral("%1 · %2").arg(job, counts());
    }
    return counts();
}

bool SessionBridge::canRecheck() const {
    return hasReview() && !quitting && !editing() && !jobApplying() && !jobPreparing() &&
           !jobCancelling() && !activeEpisodePath().empty();
}

bool SessionBridge::canApply() const {
    return hasReview() && !quitting && !editing() && !summary.busy && summary.accepted > 0;
}

bool SessionBridge::canOpenApply() const {
    return !quitting && opened && !editing() && !summary.busy && fatalText.isEmpty();
}

int SessionBridge::applyFixesCount() const {
    return hasReview() ? static_cast<int>(summary.accepted) : 0;
}

int SessionBridge::applyFilesCount() const {
    return hasReview() ? static_cast<int>(summary.apply_files) : 0;
}

int SessionBridge::applyAlreadyCount() const {
    return hasReview() ? static_cast<int>(summary.apply_already) : 0;
}

QStringList SessionBridge::applyCommands() const { return applyExport(summary.job).commands; }

QString SessionBridge::applyCheckHint() const { return applyExport(summary.job).checkHint; }

bool SessionBridge::rowMenuValid() const { return menuEntry() != nullptr; }

bool SessionBridge::rowMenuCanDecide() const {
    return menuEntry() != nullptr && !editing() && !quitting;
}

bool SessionBridge::rowMenuCanEdit() const {
    const EntryView *entry = menuEntry();
    return entry != nullptr && !editing() && !quitting && entry->editable;
}

bool SessionBridge::rowMenuCanExpand() const {
    const EntryView *entry = menuEntry();
    return entry != nullptr && !quitting && (entry->is_member || entry->total > 1);
}

bool SessionBridge::rowMenuExpanded() const {
    const EntryView *entry = menuEntry();
    return entry != nullptr && (entry->is_member || entry->expanded);
}

bool SessionBridge::rowMenuCanCopy() const {
    const EntryView *entry = menuEntry();
    return entry != nullptr && entry->check == Check::kLlm;
}

bool SessionBridge::rowMenuCanRecheck() const {
    return menuEntry() != nullptr && !editing() && !quitting && !jobApplying() && !jobPreparing() &&
           !jobCancelling();
}

void SessionBridge::select(int row) {
    // The core owns the selection: the list's moves wait for the summary that follows.
    if (std::optional<EntryKey> key = list.keyAt(row)) {
        pendingMenu.reset();
        send(Action(Action::kSelect{*key}));
        leaveQuietEpisode();
    }
}

void SessionBridge::move(int by) {
    // Review works out where a move lands, from its own selection: a move asked for before it has
    // answered the one before still moves on from where that one landed.
    pendingMenu.reset();
    send(Action(Action::kMove{by}));
    leaveQuietEpisode();
}

void SessionBridge::toggle() {
    pendingMenu.reset();
    send(Action(Action::kToggle{}));
}

void SessionBridge::toggleRow(int row) {
    if (std::optional<EntryKey> key = list.keyAt(row)) {
        pendingMenu.reset();
        send(Action(Action::kToggleEntry{*key}));
        leaveQuietEpisode();
    }
}

void SessionBridge::accept() {
    pendingMenu.reset();
    send(Action(Action::kAccept{}));
}

void SessionBridge::reject() {
    pendingMenu.reset();
    send(Action(Action::kReject{}));
}

void SessionBridge::clear() {
    pendingMenu.reset();
    send(Action(Action::kClear{}));
}

void SessionBridge::undo() {
    pendingMenu.reset();
    send(Action(Action::kUndo{}));
    leaveQuietEpisode();
}

void SessionBridge::edit() {
    pendingMenu.reset();
    send(Action(Action::kEdit{}));
    editAt = asked;
}

void SessionBridge::reword(const QString &wording) {
    pendingMenu.reset();
    send(Action(Action::kReword{wording.toStdString()}));
}

void SessionBridge::cancelEdit() {
    pendingMenu.reset();
    send(Action(Action::kCancelEdit{}));
}

void SessionBridge::previewLineBreak() {
    if (canPreviewLineBreak()) {
        pendingMenu.reset();
        send(Action(Action::kPreviewLineBreak{}));
    }
}

void SessionBridge::useLineBreak(const QString &preview) {
    bool ok = false;
    const uint64_t id = preview.toULongLong(&ok, 10);
    if (ok && preview == lineBreakPreviewId()) {
        pendingMenu.reset();
        send(Action(Action::kUseLineBreak{id}));
    }
}

void SessionBridge::cancelLineBreak(const QString &preview) {
    bool ok = false;
    const uint64_t id = preview.toULongLong(&ok, 10);
    if (ok && preview == lineBreakPreviewId()) {
        pendingMenu.reset();
        send(Action(Action::kCancelLineBreak{id}));
    }
}

void SessionBridge::recheckCurrent() {
    const std::string path = activeEpisodePath();
    if (!path.empty()) {
        pendingMenu.reset();
        send(Action(Action::kRecheckFile{path}));
    }
}

void SessionBridge::recheckEpisode(int row) {
    const std::optional<int> at = order.sourceRow(row);
    if (const std::optional<std::string> path = at ? files.pathAt(*at) : std::nullopt) {
        recheckPath(QString::fromStdString(*path));
    }
}

void SessionBridge::recheckPath(const QString &path) {
    if (!path.isEmpty()) {
        pendingMenu.reset();
        send(Action(Action::kRecheckFile{path.toStdString()}));
    }
}

void SessionBridge::applyFixes() {
    pendingMenu.reset();
    send(Action(Action::kApply{false}));
}

void SessionBridge::runApply(const QString &targetKind, const QString &targetPath,
                             const QString &mode, bool keepBackup, bool fullCheck,
                             const QString &tracksDir, bool karaoke) {
    std::optional<ApplyTarget> target = parseApplyTarget(targetKind, targetPath);
    std::optional<ApplyMode> applyMode = parseApplyMode(mode, keepBackup, fullCheck, tracksDir);
    if (!target || !applyMode) {
        return;
    }
    pendingMenu.reset();
    send(Action(
        Action::kRunApply{ApplyRequest{std::move(*target), std::move(*applyMode), karaoke}}));
}

void SessionBridge::previewFixes(bool karaoke) {
    pendingMenu.reset();
    send(Action(Action::kRunApply{ApplyRequest{ApplyTarget(ApplyTarget::kCurrent{}),
                                               ApplyMode(ApplyMode::kDryRun{}), karaoke}}));
}

void SessionBridge::copyText(const QString &text) { QGuiApplication::clipboard()->setText(text); }

QVariantMap SessionBridge::loadScanConfig() const {
    try {
        const ScanConfig cfg = scan_config();
        QStringList entries;
        entries.reserve(static_cast<qsizetype>(cfg.entries.size()));
        for (const std::string &entry : cfg.entries) {
            entries << text(entry);
        }
        QStringList presets;
        presets.reserve(static_cast<qsizetype>(cfg.presets.size()));
        for (const std::string &preset : cfg.presets) {
            presets << text(preset);
        }
        return {
            {QStringLiteral("entries"), entries},
            {QStringLiteral("defaultLlm"), text(cfg.default_llm)},
            {QStringLiteral("presets"), presets},
            {QStringLiteral("configError"), cfg.config_error ? text(*cfg.config_error) : QString()},
            {QStringLiteral("asrConfigured"), cfg.asr_configured},
            {QStringLiteral("asrEnabled"), cfg.asr_enabled},
        };
    } catch (const std::exception &e) {
        return {
            {QStringLiteral("entries"), QStringList{}},
            {QStringLiteral("defaultLlm"), QString()},
            {QStringLiteral("presets"), QStringList{}},
            {QStringLiteral("configError"), QString::fromUtf8(e.what())},
            {QStringLiteral("asrConfigured"), false},
            {QStringLiteral("asrEnabled"), false},
        };
    }
}

void SessionBridge::startScan(const QStringList &paths, const QString &llm,
                              const QString &langsText, bool force, bool asrEnabled, bool asrOnly) {
    std::vector<std::string> reqPaths;
    reqPaths.reserve(static_cast<size_t>(paths.size()));
    for (const QString &path : paths) {
        if (!path.isEmpty()) {
            reqPaths.push_back(path.toStdString());
        }
    }
    if (reqPaths.empty()) {
        return;
    }
    const QString trimmedLlm = llm.trimmed();
    std::optional<std::string> reqLlm;
    if (!trimmedLlm.isEmpty()) {
        reqLlm = trimmedLlm.toStdString();
    }
    static const QRegularExpression langSep(QStringLiteral("[,\\s]+"));
    const QStringList splitLangs = langsText.split(langSep, Qt::SkipEmptyParts);
    std::vector<std::string> reqLangs;
    reqLangs.reserve(static_cast<size_t>(splitLangs.size()));
    for (const QString &lang : splitLangs) {
        reqLangs.push_back(lang.toStdString());
    }
    pendingMenu.reset();
    send(Action(Action::kStartScan{ScanRequest{std::move(reqPaths), std::move(reqLlm),
                                               std::move(reqLangs), force, asrEnabled, asrOnly}}));
}

QString SessionBridge::urlToLocalPath(const QUrl &url) const {
    if (!url.isLocalFile()) {
        return {};
    }
    const QString local = url.toLocalFile();
    return local.isEmpty() ? QString() : QDir::cleanPath(local);
}

QUrl SessionBridge::localPathToUrl(const QString &path) const {
    const QString trimmed = path.trimmed();
    return trimmed.isEmpty() ? QUrl() : QUrl::fromLocalFile(QDir::cleanPath(trimmed));
}

QStringList SessionBridge::urlsToLocalPaths(const QList<QUrl> &urls) const {
    QStringList paths;
    paths.reserve(urls.size());
    for (const QUrl &url : urls) {
        const QString path = urlToLocalPath(url);
        if (!path.isEmpty()) {
            paths << path;
        }
    }
    return paths;
}

QStringList SessionBridge::filterDroppableScanPaths(const QList<QUrl> &urls) const {
    QStringList paths;
    QSet<QString> seen;
    paths.reserve(urls.size());
    for (const QUrl &url : urls) {
        const QString path = urlToLocalPath(url);
        if (path.isEmpty() || seen.contains(path)) {
            continue;
        }
        const QFileInfo info(path);
        const bool droppable =
            info.isDir() || (info.isFile() &&
                             info.suffix().compare(QLatin1String("mkv"), Qt::CaseInsensitive) == 0);
        if (droppable) {
            seen.insert(path);
            paths << path;
        }
    }
    return paths;
}

QString SessionBridge::scanDirForPath(const QString &path) const {
    if (path.isEmpty()) {
        return {};
    }
    const QString cleaned = QDir::cleanPath(path);
    const QFileInfo info(cleaned);
    if (info.isDir()) {
        return cleaned;
    }
    return info.isFile() ? QDir::cleanPath(info.absolutePath()) : QString();
}

QStringList SessionBridge::currentReviewPaths() const {
    if (!hasReview()) {
        return {};
    }
    return toQStringList(summary.view_paths.empty() ? files.allPaths() : summary.view_paths);
}

QString SessionBridge::currentEpisodePath() const { return text(activeEpisodePath()); }

void SessionBridge::cancelJob() {
    if (!session || quitting) {
        return;
    }
    pendingMenu.reset();
    send(Action(Action::kCancelJob{}));
}

void SessionBridge::answerQuestion(bool yes) {
    pendingMenu.reset();
    if (yes && summary.question &&
        std::holds_alternative<Question::kQuit>(summary.question->get_variant())) {
        if (!session || quitting) {
            return;
        }
        quitting = true;
        quitAskAt.reset();
        emit summaryChanged();
        emit lineBreakActionsChanged();
        if (menuKey) {
            emit rowMenuChanged();
        }
        send(Action(Action::kInterrupt{}));
        if (session) {
            stopQuitAt = asked;
            quitWait.start();
        }
        return;
    }
    send(Action(Action::kAnswer{yes}));
}

void SessionBridge::previewFromApplyQuestion() {
    pendingMenu.reset();
    send(Action(Action::kAnswer{false}));
    send(Action(Action::kApply{true}));
}

void SessionBridge::openRowMenu(int row) {
    pendingMenu.reset();
    const EntryView *entry = list.at(row);
    if (!entry) {
        const bool hadMenu = menuKey.has_value();
        menuKey.reset();
        menuSelectAt = 0;
        if (hadMenu) {
            emit rowMenuChanged();
        }
        return;
    }
    menuKey = entry->key;
    send(Action(Action::kSelect{*menuKey}));
    leaveQuietEpisode();
    menuSelectAt = asked;
    emit rowMenuChanged();
}

void SessionBridge::closeRowMenu() {
    if (!menuKey) {
        return;
    }
    menuKey.reset();
    menuSelectAt = 0;
    emit rowMenuChanged();
}

void SessionBridge::rowMenuAccept() { triggerMenuAction(Action(Action::kAccept{})); }

void SessionBridge::rowMenuReject() { triggerMenuAction(Action(Action::kReject{})); }

void SessionBridge::rowMenuEdit() { triggerMenuAction(Action(Action::kEdit{})); }

void SessionBridge::rowMenuClear() { triggerMenuAction(Action(Action::kClear{})); }

void SessionBridge::rowMenuPlay() { triggerMenuAction(Action(Action::kPlay{})); }

void SessionBridge::rowMenuToggle() {
    if (menuKey) {
        send(Action(Action::kToggleEntry{*menuKey}));
    }
}

void SessionBridge::rowMenuCopy() {
    const EntryView *entry = menuEntry();
    if (entry && entry->check == Check::kLlm) {
        copyText(text(entry->original));
    }
}

void SessionBridge::rowMenuShowInFolder() {
    if (const EntryView *entry = menuEntry()) {
        reveal(text(entry->file));
    }
}

void SessionBridge::rowMenuRecheck() {
    if (const EntryView *entry = menuEntry()) {
        send(Action(Action::kRecheckFile{entry->file}));
    }
}

bool SessionBridge::canCopyAt(int row) const {
    const EntryView *entry = list.at(row);
    return entry && entry->check == Check::kLlm;
}

void SessionBridge::copyLine(int row) {
    if (canCopyAt(row)) {
        copyText(text(list.at(row)->original));
    }
}

void SessionBridge::showInFolder(int row) {
    if (const EntryView *entry = list.at(row)) {
        reveal(text(entry->file));
    }
}

void SessionBridge::findNext(const QString &words, bool back) {
    const QString trimmed = words.trimmed();
    if (trimmed.isEmpty()) {
        return;
    }
    pendingMenu.reset();
    send(Action(Action::kFind{trimmed.toStdString(), back}));
}

void SessionBridge::play() {
    pendingMenu.reset();
    send(Action(Action::kPlay{}));
}

void SessionBridge::playRetimeCue(int cueIndex) {
    if (cueIndex < 0) {
        return;
    }
    pendingMenu.reset();
    send(Action(Action::kPlayRetimeCue{static_cast<uint64_t>(cueIndex)}));
}

void SessionBridge::toggleRetimeSkip(int cueIndex) {
    if (cueIndex < 0) {
        return;
    }
    pendingMenu.reset();
    send(Action(Action::kToggleRetimeSkip{static_cast<uint64_t>(cueIndex)}));
}

void SessionBridge::closePlayer() {
    pendingMenu.reset();
    send(Action(Action::kClosePlayer{}));
}

void SessionBridge::pause() {
    if (!canPlayPause()) {
        return;
    }
    pendingMenu.reset();
    const bool greyed = showsQuietEpisode();
    send(Action(Action::kPlayPause{showsPlay(), !greyed}));
    // On the greyed view, where canPlayPause means a video is open, review's answer goes back to
    // the video's row where it can; the view ends there, and only there (ViewChange::toVideoRow).
    // A change still awaited, a greyed click's or an end's, stays, as review answers it first: in
    // its place the press's would lose a click's episode. The press's answer, after it, ends the
    // view should it select another finding, as any change after the click does.
    if (greyed && !viewChange) {
        viewChange = ViewChange{asked, std::nullopt, true};
    }
}

void SessionBridge::seek(int seconds) { playback(Playback(Playback::kSeek{seconds})); }

void SessionBridge::nextFrame() { playback(Playback(Playback::kNextFrame{})); }

void SessionBridge::previousFrame() { playback(Playback(Playback::kPreviousFrame{})); }

void SessionBridge::setFilter(int row) {
    if (std::optional<Filter> filter = shows.filterAt(row)) {
        pendingMenu.reset();
        send(Action(Action::kSetFilter{*filter}));
    }
}

void SessionBridge::cycleFilter() {
    pendingMenu.reset();
    send(Action(Action::kSetFilter{shows.next()}));
}

void SessionBridge::nextEpisode() {
    pendingMenu.reset();
    send(Action(Action::kNextFile{}));
    leaveQuietEpisode();
}

void SessionBridge::previousEpisode() {
    pendingMenu.reset();
    send(Action(Action::kPreviousFile{}));
    leaveQuietEpisode();
}

void SessionBridge::switchView() {
    pendingMenu.reset();
    send(Action(Action::kSwitchView{}));
}

void SessionBridge::openFolder(int row) {
    if (std::optional<std::string> path = reviews.pathAt(row)) {
        pendingMenu.reset();
        send(Action(Action::kOpenFolder{*path}));
    }
}

void SessionBridge::openEpisode(int row) {
    const std::optional<int> at = order.sourceRow(row);
    const std::optional<std::string> path = at ? files.pathAt(*at) : std::nullopt;
    if (!path) {
        return;
    }
    pendingMenu.reset();
    if (!files.hasNoFindingsAt(*at)) {
        send(Action(Action::kSelectFile{*path}));
        send(Action(Action::kShowFileFindings{}));
        episodeSwitchUntil = asked;
        leaveQuietEpisode();
        return;
    }
    send(Action(Action::kSelectFile{*path}));
    // Its view shows with review's answer to this click, and not before: a change of review's that
    // comes first answers an action sent before the click, and has the file selected before it.
    // The answer tells too whether review was asking as it took the click, whatever the bridge last
    // heard of a question: then it only let the question go, and the view stays as it was.
    beforeClick = BeforeClick{lastClick, viewChange};
    lastClick = asked;
    viewChange = ViewChange{asked, path};
    emit lineBreakActionsChanged();
}

void SessionBridge::playback(Playback playback) {
    pendingMenu.reset();
    send(Action(Action::kPlayback{std::move(playback)}));
}

void SessionBridge::quit() {
    // With the fatal end's dialog up, closing the window is closing the dialog.
    if (!fatalText.isEmpty()) {
        dismiss();
        return;
    }
    if (!session || quitting) {
        return;
    }
    const bool askingQuit = summary.question && std::holds_alternative<Question::kQuit>(
                                                    summary.question->get_variant());
    if (askingQuit || quitAskAt) {
        return;
    }
    pendingMenu.reset();
    if (summary.busy) {
        // One `Interrupt` asks to stop the job without force-stopping it on duplicate clicks.
        send(Action(Action::kInterrupt{}));
        if (session) {
            quitAskAt = asked;
            quitWait.start();
        }
        return;
    }
    quitting = true;
    const bool questionCleared = updateQuestion(nullptr, false);
    emit summaryChanged();
    emit lineBreakActionsChanged();
    if (questionCleared) {
        emit questionChanged();
    }
    if (menuKey) {
        emit rowMenuChanged();
    }
    // One `Interrupt` quits when idle and bypasses any non-Quit question cleanly.
    send(Action(Action::kInterrupt{}));
    // A send that threw has ended review as a fatal end, whose dialog waits for the person.
    if (session) {
        quitWait.start();
    }
}

void SessionBridge::dismiss() {
    if (!fatalText.isEmpty()) {
        finish(1);
    }
}

void SessionBridge::recolour() {
    list.recolour();
    emit details.changed();
    emit example.changed();
}

QString SessionBridge::nativeShortcut(const QString &sequence) const {
    return QKeySequence(sequence).toString(QKeySequence::NativeText);
}

void SessionBridge::apply(const Event &event) {
    // What the pump read after the session was let go, as `close` warns of.
    if (!session) {
        return;
    }
    std::visit(Overloaded{
                   [this](const Event::kChanged &change) { changed(change); },
                   [this](const Event::kAnswered &answer) { answered(answer.answered); },
                   [this](const Event::kPlayer &player) { handOver(player.v1); },
                   [this](const Event::kEnded &end) { ended(end); },
               },
               event.get_variant());
}

void SessionBridge::changed(const Event::kChanged &change) {
    // Capture the live episode before `files`, `logs`, `summary`, and `details` advance so
    // `SelectFile`'s intermediate answer can hold it while awaiting `ShowFileFindings`.
    std::optional<HeldEpisode> prev;
    if (episodeSwitchUntil && hasReview() && !showsQuietEpisode() && logs &&
        !liveEpisodeName().isEmpty()) {
        if (const std::optional<std::string> file = selectedFile()) {
            prev = HeldEpisode{*file, *logs};
        }
    }
    if (change.rows && !list.apply(*change.rows)) {
        fail("the list is out of step with review");
        return;
    }
    if (change.files && !files.apply(*change.files)) {
        fail("the episodes are out of step with review");
        return;
    }
    if (change.folders) {
        reviews.set(*change.folders);
    }
    if (change.detail) {
        details.show(change.detail->detail);
    }
    if (change.logs) {
        logs = change.logs->logs;
    }
    // Whether review was asking as it took the action this change answers, and whether an edit was
    // open: the change before says.
    const bool asking = summary.question.has_value();
    const bool wasEditing = summary.edit.has_value();
    summary = change.summary;
    if (quitAskAt && summary.answered >= *quitAskAt) {
        quitWait.stop();
        quitAskAt.reset();
    }
    const bool hasQuitQuestion = summary.question && std::holds_alternative<Question::kQuit>(
                                                         summary.question->get_variant());
    bool staleStopTick = false;
    bool reopenedQuitFromStop = false;
    if (quitting && hasQuitQuestion) {
        if (!stopQuitAt || summary.answered >= *stopQuitAt) {
            reopenedQuitFromStop = stopQuitAt.has_value();
            quitting = false;
            stopQuitAt.reset();
            quitWait.stop();
        } else {
            staleStopTick = true;
        }
    }
    const Question *shownQuestion =
        (!quitting || hasQuitQuestion) && summary.question ? &*summary.question : nullptr;
    const bool questionUpdated =
        !staleStopTick && updateQuestion(shownQuestion, reopenedQuitFromStop);
    const bool editAnswer = answersEdit();
    openFollows = summary.open_follows;
    if (summary.stamping) {
        heldForOpen = summary.held;
    } else if (!openFollows) {
        heldForOpen = false;
    }
    noteWait();
    shows.show(summary);
    opened = true;
    std::optional<bool> findResult;
    if (summary.last_find && summary.last_find->seq > lastFindSeq) {
        lastFindSeq = summary.last_find->seq;
        findResult = summary.last_find->matched;
    }
    const std::optional<EntryKey> entry =
        summary.selected ? list.keyAt(static_cast<int>(*summary.selected)) : std::nullopt;
    const bool moved = !sameEntry(selectedEntry, entry);
    selectedEntry = entry;
    const bool shown = settleView(moved || findResult.value_or(false), asking).shown;
    if (!hasReview() || !episodeSwitchUntil || summary.answered >= *episodeSwitchUntil) {
        episodeSwitchUntil.reset();
        heldEpisode.reset();
    } else if (showsQuietEpisode() || !liveEpisodeName().isEmpty()) {
        heldEpisode.reset();
    } else if (!(heldEpisode && showsHeldEpisode())) {
        const std::optional<std::string> label = prev ? files.labelOf(prev->path) : std::nullopt;
        if (prev && label && details.isOf(*label)) {
            heldEpisode = std::move(prev);
        } else {
            heldEpisode.reset();
        }
    }
    markEpisode();
    if (summary.question) {
        pendingMenu.reset();
    }
    emit summaryChanged();
    emit lineBreakActionsChanged();
    if (questionUpdated) {
        emit questionChanged();
    }
    if (menuKey) {
        emit rowMenuChanged();
    }
    settleDetails();
    if (summary.edit && !wasEditing) {
        emit editOpened();
    }
    if (editAnswer) {
        emit editAnswered();
    }
    if (shown) {
        emit episodeShown();
    }
    if (findResult) {
        emit findMissed(!*findResult);
    }
    setWake();
    settleMenuAction(asking);
}

void SessionBridge::answered(uint64_t count) {
    // The summary as last sent stands, with this count: review asked, or did not, as it said then.
    const bool asking = summary.question.has_value();
    const bool lineBreakWasVisible = lineBreakFindingVisible();
    summary.answered = count;
    if (quitAskAt && summary.answered >= *quitAskAt) {
        quitWait.stop();
        quitAskAt.reset();
    }
    bool clearedHeld = false;
    if (episodeSwitchUntil && summary.answered >= *episodeSwitchUntil) {
        episodeSwitchUntil.reset();
        if (heldEpisode) {
            heldEpisode.reset();
            clearedHeld = true;
        }
    }
    const Settled view = settleView(false, asking);
    if (view.changed || clearedHeld) {
        markEpisode();
        emit summaryChanged();
        settleDetails();
        if (view.shown) {
            emit episodeShown();
        }
        if (view.changed) {
            // The wake waits out a greyed episode's view, so the view's end sets it again.
            setWake();
        }
    }
    if (lineBreakWasVisible != lineBreakFindingVisible()) {
        emit lineBreakActionsChanged();
    }
    if (answersEdit()) {
        emit editAnswered();
    }
    settleMenuAction(asking);
}

void SessionBridge::settleDetails() {
    const DetailsOf now = showsQuietEpisode() ? DetailsOf{quiet->path} : DetailsOf{summary.finding};
    if (now == detailsOf || (editing() && !showsQuietEpisode())) {
        return;
    }
    detailsOf = now;
    emit detailsMoved();
}

bool SessionBridge::answersEdit() {
    if (!editAt || summary.answered < *editAt) {
        return false;
    }
    editAt.reset();
    return true;
}

SessionBridge::Settled SessionBridge::settleView(bool moved, bool asking) {
    // Review's answer to the last action that changes a greyed episode's view: the view as that
    // action leaves it, a click's episode shown and scrolled to, or none. The answer is the first
    // change or answer alone that reaches the action's count and that no save follows: a save's
    // answer, the next change, carries what the action did, as an undo's message and the row it
    // took back, and the view ended at the first would show the finding review kept until the save
    // had answered. A press's answer ends the view only with the video's row selected: review goes
    // there on the press where it can, and where it cannot, with no row of the video's in the list
    // or an edit or a question open, the press only plays or pauses and the log stays; its change
    // is dropped then, and its answer settles the view as any other change does. A click's answer
    // that leaves another file selected shows none. Another finding selected ends the view too, but
    // not in a change that answers an action sent before the last greyed click: that click's view
    // would end before it had shown. A click review took while it asked only let the question go:
    // what it put aside is put back, and the answer settles the view as if the click had not been
    // sent: a press's change put back by the rule of its own answer, and another finding selected
    // in the answer ending the view as in any change. Another finding selected meanwhile, in a
    // change that would have ended the view but for the click, ends it now. While the view shows,
    // its logs follow review's for its file, which a check can add to; once review has another file
    // selected, with no answer awaited that changes the view, it ends.
    const std::optional<std::string> file = selectedFile();
    const auto held = [this] {
        return quiet ? std::optional<std::string>(quiet->path) : std::nullopt;
    };
    const std::optional<std::string> before = held();
    const auto isDue = [this] {
        return viewChange && summary.answered >= viewChange->at && !summary.saving;
    };
    // A click taken while review asked only let the question go: what it put aside takes its
    // place, and the answer settles below as if the click had not been sent.
    bool movedAside = false;
    if (isDue() && viewChange->path && asking) {
        std::optional<BeforeClick> aside = std::exchange(beforeClick, std::nullopt);
        if (aside) {
            lastClick = aside->lastClick;
            viewChange = std::move(aside->viewChange);
            movedAside = aside->moved;
        } else {
            viewChange.reset();
        }
    }
    bool shown = false;
    bool due = isDue();
    if (due && viewChange->toVideoRow &&
        !(summary.video_row && summary.video_row == summary.selected)) {
        viewChange.reset();
        due = false;
    }
    if (due) {
        const std::optional<std::string> path = std::move(viewChange->path);
        viewChange.reset();
        beforeClick.reset();
        shown = showView(path, file);
    } else if (moved && summary.answered >= lastClick) {
        quiet.reset();
    } else if (moved && beforeClick && summary.answered >= beforeClick->lastClick) {
        beforeClick->moved = true;
    }
    if (movedAside) {
        quiet.reset();
        shown = false;
    }
    if (quiet && logs && file == quiet->path) {
        quiet->logs = *logs;
    }
    if (quiet && !viewChange && file != quiet->path) {
        quiet.reset();
    }
    return Settled{.changed = shown || before != held(), .shown = shown};
}

bool SessionBridge::showView(const std::optional<std::string> &path,
                             const std::optional<std::string> &file) {
    quiet.reset();
    if (path && logs && file == path) {
        quiet = QuietView{*path, *logs};
    }
    return showsQuietEpisode();
}

std::string SessionBridge::activeEpisodePath() const {
    if (!hasReview()) {
        return {};
    }
    // The greyed episode whose view shows; or the previous episode held across `SelectFile` while
    // awaiting `ShowFileFindings`; or the one last clicked while it is the selected finding's or
    // one of its row's, so that a click on an episode whose first finding is in a row of several
    // marks it; else the selected finding's own. Each is the episode the details panel shows.
    if (showsQuietEpisode()) {
        return quiet->path;
    }
    if (showsHeldEpisode()) {
        return heldEpisode->path;
    }
    if (!liveEpisodeName().isEmpty()) {
        if (const std::optional<std::string> file = selectedFile()) {
            return *file;
        }
    }
    return details.file();
}

void SessionBridge::markEpisode() { files.follow(activeEpisodePath()); }

bool SessionBridge::updateQuestion(const Question *question, bool forceNewId) {
    const QuestionWords next = question ? questionWords(*question) : QuestionWords{};
    const bool kindChanged = !next.kind.isEmpty() && next.kind != currentQuestion.kind;
    const bool wordsChanged = !sameQuestionWords(next, currentQuestion);
    if (kindChanged || (forceNewId && !next.kind.isEmpty())) {
        ++currentQuestionId;
    }
    currentQuestion = next;
    return kindChanged || wordsChanged || (forceNewId && !next.kind.isEmpty());
}

const EntryView *SessionBridge::menuEntry() const {
    return menuKey ? list.byKey(*menuKey) : nullptr;
}

void SessionBridge::sendMenuAction(Action action) {
    const bool isEdit = std::holds_alternative<Action::kEdit>(action.get_variant());
    send(std::move(action));
    if (isEdit) {
        editAt = asked;
    }
}

void SessionBridge::triggerMenuAction(Action action) {
    if (!menuKey) {
        return;
    }
    if (quitting || quitAskAt) {
        pendingMenu.reset();
        return;
    }
    if (summary.answered >= menuSelectAt) {
        if (!summary.question && sameEntry(selectedEntry, menuKey)) {
            sendMenuAction(std::move(action));
        }
        return;
    }
    if (!summary.question) {
        pendingMenu = PendingMenuAction{menuSelectAt, *menuKey, std::move(action)};
    }
}

void SessionBridge::settleMenuAction(bool asking) {
    if (!pendingMenu) {
        return;
    }
    if (quitting || quitAskAt) {
        pendingMenu.reset();
        return;
    }
    if (summary.answered < pendingMenu->at) {
        return;
    }
    PendingMenuAction pending = std::move(*pendingMenu);
    pendingMenu.reset();
    if (!asking && !summary.question && sameEntry(selectedEntry, pending.key)) {
        sendMenuAction(std::move(pending.action));
    }
}

bool SessionBridge::showsQuietEpisode() const {
    return quiet && files.labelOf(quiet->path) && (viewChange || selectedFile() == quiet->path);
}

bool SessionBridge::showsHeldEpisode() const {
    if (showsQuietEpisode() || !heldEpisode) {
        return false;
    }
    const std::optional<std::string> label = files.labelOf(heldEpisode->path);
    return label && details.isOf(*label);
}

bool SessionBridge::lineBreakFindingVisible() const {
    // A reply queued before a quiet-episode click can arrive before the log is shown.
    return !quitting && details.shown() && !editing() && !showsQuietEpisode() &&
           summary.answered >= lastClick;
}

std::optional<std::string> SessionBridge::selectedFile() const {
    return summary.file_selected ? files.pathAt(static_cast<int>(*summary.file_selected))
                                 : std::nullopt;
}

void SessionBridge::leaveQuietEpisode() {
    viewChange = ViewChange{asked, std::nullopt};
    beforeClick.reset();
}

void SessionBridge::handOver(const PlayerCommand &command) {
    // An Open is what the change's open_follows told of, so the port's own count of it takes over
    // from here; no other command is. The Open's file is named once the port says it shows, as
    // mpv shows the file before it until then; a Close ends the name at once, and for good until
    // the next Open: an Open the port still runs ahead of the Close, or a load of one that was
    // late, can show its file after the hand-over, until the Close's stop ends it.
    if (std::holds_alternative<PlayerCommand::kOpen>(command.get_variant())) {
        openFollows = false;
        heldForOpen = false;
        videoClosed = false;
    } else if (std::holds_alternative<PlayerCommand::kClose>(command.get_variant())) {
        videoClosed = true;
        nameVideo(QString());
    }
    port.run(command);
    noteWait();
}

void SessionBridge::nameVideo(const QString &name) {
    if (name != videoName) {
        videoName = name;
        emit videoLabelChanged();
    }
}

void SessionBridge::setWake() {
    if (summary.wake_ms && summary.wake_ms != wokeFor) {
        wake.start(msUntil(*summary.wake_ms));
    } else {
        wake.stop();
    }
}

void SessionBridge::wakeReview() {
    if (!summary.wake_ms || quitting || showsQuietEpisode()) {
        return;
    }
    if (const int left = msUntil(*summary.wake_ms); left > 0) {
        wake.start(left);
        return;
    }
    wokeFor = summary.wake_ms;
    send(Action(Action::kWake{}));
}

bool SessionBridge::waitingForVideo() const {
    return (session && (summary.stamping || openFollows)) || port.opening();
}

void SessionBridge::noteWait() {
    loading.set(waitingForVideo());
    if (videoWaits() != saidWaits) {
        saidWaits = !saidWaits;
        emit videoWaitsChanged();
    }
    if (opensPlaying() != saidOpensPlaying) {
        saidOpensPlaying = !saidOpensPlaying;
        emit opensPlayingChanged();
    }
    if (showsPlay() != saidShowsPlay) {
        saidShowsPlay = !saidShowsPlay;
        emit showsPlayChanged();
    }
}

void SessionBridge::ended(const Event::kEnded &end) {
    letGo();
    // As the terminal: what is left to say of the jobs on stderr; then the error, on stderr, or
    // the decisions' counts, on stdout.
    say(end);
    if (end.fatal) {
        fail(*end.fatal);
        return;
    }
    if (summary.has_review) {
        out << summary.title << ": " << summary.accepted << " accepted, " << summary.rejected
            << " rejected, " << summary.pending << " pending\n";
        out.flush();
    }
    finish(0);
}

void SessionBridge::send(Action action) {
    if (session) {
        ++asked;
        guarded([&] { session->send(std::move(action)); });
    }
}

// The player reports in its own time: after review has ended, to no one.
void SessionBridge::report(PlayerReport report) {
    if (session) {
        guarded([&] { session->report(std::move(report)); });
    }
}

void SessionBridge::fail(const std::string &why) {
    if (std::optional<Event::kEnded> end = letGo()) {
        say(*end);
    }
    const std::string said = why.empty() ? std::string(noReason) : why;
    err << "subcheck-qt: " << said << '\n';
    err.flush();
    fatalText = QString::fromStdString(said);
    if (!launchNote.isEmpty()) {
        fatalText += QStringLiteral("\n\n") + launchNote;
    }
    emit fatalChanged();
    emit summaryChanged();
}

void SessionBridge::giveUp() {
    if (std::optional<Event::kEnded> end = letGo()) {
        say(*end);
    }
    err << "subcheck-qt: review had not ended "
        << std::chrono::duration<double>(quitWait.intervalAsDuration()).count()
        << " s after quitting, so it was closed\n";
    err.flush();
    finish(1);
}

void SessionBridge::closeSession(Session &session) { session.close(); }

void SessionBridge::reveal(const QString &file) { revealFile(file, platformReveal()); }

bool SessionBridge::reviewBusy() const {
    return wake.isActive() || (session && (summary.answered < asked || summary.saving));
}

// On every way out: close, so that the pump's wait ends whatever the core thread is doing; join
// the pump; then let go. A pump left waiting would hold the session and its core thread for good.
// Returns the stream's last end, which the pump keeps: close's own, whose outro says how to finish
// a job the close stopped, or review's, should it have come first. None with no session, or after
// a close that threw.
std::optional<Event::kEnded> SessionBridge::letGo() {
    quitWait.stop();
    wake.stop();
    wokeFor.reset();
    quitAskAt.reset();
    stopQuitAt.reset();
    pendingMenu.reset();
    port.release();
    if (!session) {
        return std::nullopt;
    }
    std::optional<Event::kEnded> end;
    try {
        closeSession(*session);
        if (pump) {
            pump->wait();
            pump.reset();
        }
        end = std::move(relay->end);
    } catch (const std::exception &) {
        // Close's generated call throws only on a Rust panic, or on a contract mismatch, which
        // open, the first call, would have met. The stream might then never end, so the pump is
        // let go of, neither joined, which could wait for good, nor destroyed running, which
        // aborts; and the relay no longer hands it on to this bridge, which may be gone by then.
        {
            const std::lock_guard<std::mutex> held(relay->lock);
            relay->to = nullptr;
        }
        static_cast<void>(pump.release());
    }
    session.reset();
    // No check of review's is answered once review is let go, so the arc ends with it, even under
    // the fatal end's dialog.
    noteWait();
    return end;
}

// An end's outro, on stderr, as the terminal says it: what the jobs came to, and how to finish one
// the end stopped.
void SessionBridge::say(const Event::kEnded &end) {
    for (const std::string &line : end.outro) {
        err << line << '\n';
    }
    err.flush();
}

void SessionBridge::finish(int status) {
    if (!done) {
        done = true;
        emit finished(status);
    }
}
