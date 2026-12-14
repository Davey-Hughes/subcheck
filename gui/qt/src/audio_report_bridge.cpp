#include "audio_report_bridge.h"

#include "words.h"

#include <QStringList>
#include <QVariantList>
#include <QVariantMap>

#include <cstdint>
#include <utility>
#include <variant>

using namespace subcheck_ffi;

namespace {

QString verdictKindString(AudioVerdictKind kind) {
    switch (kind) {
    case AudioVerdictKind::kReference:
        return QStringLiteral("reference");
    case AudioVerdictKind::kInSync:
        return QStringLiteral("inSync");
    case AudioVerdictKind::kFollowsOff:
        return QStringLiteral("followsOff");
    case AudioVerdictKind::kOff:
        return QStringLiteral("off");
    case AudioVerdictKind::kDrifts:
        return QStringLiteral("drifts");
    case AudioVerdictKind::kMatched:
        return QStringLiteral("matched");
    case AudioVerdictKind::kAlone:
        return QStringLiteral("alone");
    case AudioVerdictKind::kTooQuiet:
        return QStringLiteral("tooQuiet");
    }
    return {};
}

QVariantList mapPairWindows(const std::vector<AudioPairWindows> &pairs) {
    QVariantList out;
    out.reserve(static_cast<qsizetype>(pairs.size()));
    for (const AudioPairWindows &pair : pairs) {
        QVariantList windows;
        windows.reserve(static_cast<qsizetype>(pair.windows.size()));
        for (const AudioWindowLag &w : pair.windows) {
            windows << QVariantMap{
                {QStringLiteral("time"), text(w.time)},
                {QStringLiteral("startMs"), static_cast<qlonglong>(w.start_ms)},
                {QStringLiteral("lagMs"), w.lag_ms ? text(*w.lag_ms) : QString()},
                {QStringLiteral("score"), w.score ? text(*w.score) : QString()},
                {QStringLiteral("status"), text(w.status)},
            };
        }
        out << QVariantMap{
            {QStringLiteral("trackA"), static_cast<int>(pair.track_a)},
            {QStringLiteral("trackB"), static_cast<int>(pair.track_b)},
            {QStringLiteral("aidA"), static_cast<int>(pair.aid_a)},
            {QStringLiteral("aidB"), static_cast<int>(pair.aid_b)},
            {QStringLiteral("labelA"), text(pair.label_a)},
            {QStringLiteral("labelB"), text(pair.label_b)},
            {QStringLiteral("heading"), text(pair.heading)},
            {QStringLiteral("windows"), windows},
        };
    }
    return out;
}

ToolTrackEntry toToolTrack(const AudioTrackReport &track, const QStringList &unclearWindows) {
    return ToolTrackEntry{
        .trackId = static_cast<int>(track.track_id),
        .trackName = text(track.track_name),
        .verdictKind = verdictKindString(track.verdict_kind),
        .verdictLabel = text(track.verdict_label),
        .isIssue = track.is_issue,
        .syncCommand = track.sync_command ? text(*track.sync_command) : QString(),
        .detail = QString(),
        .detailFields =
            {
                {QStringLiteral("aid"), static_cast<int>(track.aid)},
                {QStringLiteral("referenceTrackId"),
                 track.reference_track_id ? static_cast<int>(*track.reference_track_id) : -1},
                {QStringLiteral("altSyncCommand"),
                 track.alt_sync_command ? text(*track.alt_sync_command) : QString()},
                {QStringLiteral("adviceNote"),
                 track.advice_note ? text(*track.advice_note) : QString()},
                {QStringLiteral("languageNote"),
                 track.language_note ? text(*track.language_note) : QString()},
                {QStringLiteral("unclearWindows"), unclearWindows},
                {QStringLiteral("pairWindows"), mapPairWindows(track.pair_windows)},
            },
    };
}

} // namespace

AudioReportBridge::AudioReportBridge(QObject *parent) : ToolReportBridge(parent) {}

AudioReportBridge::~AudioReportBridge() {
    // Stop active runs before AudioReportBridge members tear down so overridden closeToolRun hooks
    // never dispatch after derived destruction.
    closeRun();
}

int AudioReportBridge::offCount() const { return offCount_; }

int AudioReportBridge::followsOffCount() const { return followsOffCount_; }

int AudioReportBridge::driftsCount() const { return driftsCount_; }

int AudioReportBridge::tooQuietCount() const { return tooQuietCount_; }

int AudioReportBridge::inSyncCount() const { return inSyncCount_; }

int AudioReportBridge::referenceCount() const { return referenceCount_; }

int AudioReportBridge::aloneCount() const { return aloneCount_; }

ToolRequest AudioReportBridge::buildRequest(const std::vector<std::string> &paths) const {
    return ToolRequest(ToolRequest::kAudio{paths});
}

void AudioReportBridge::resetToolState() {
    offCount_ = 0;
    followsOffCount_ = 0;
    driftsCount_ = 0;
    tooQuietCount_ = 0;
    inSyncCount_ = 0;
    referenceCount_ = 0;
    aloneCount_ = 0;
    audioFiles_.clear();
}

void AudioReportBridge::handleToolEvent(const ToolEvent &event) {
    const auto *fileEvent = std::get_if<ToolEvent::kAudioFile>(&event.get_variant());
    if (!fileEvent) {
        return;
    }

    const AudioFileReport &report = fileEvent->report;
    audioFiles_.push_back(report);

    ToolFileEntry entry;
    entry.path = text(report.path);
    entry.label = text(report.label);
    entry.truncatedWarning = report.truncated_warning ? text(*report.truncated_warning) : QString();
    if (report.error) {
        entry.errorText =
            report.error->empty() ? QStringLiteral("Unknown error") : text(*report.error);
    }
    entry.emptyBadge = QStringLiteral("0 tracks");
    entry.emptyLabel = QStringLiteral("no audio tracks");
    entry.emptyDetail = QStringLiteral("no audio tracks");
    if (report.empty_reason) {
        const QString reason = text(*report.empty_reason);
        entry.emptyDetail = reason;
        if (reason.startsWith(QStringLiteral("one audio track"))) {
            entry.emptyBadge = QStringLiteral("1 track");
            entry.emptyLabel = QStringLiteral("1 audio track");
        }
    }
    entry.renderedText = text(report.rendered_text);
    entry.renderedVerboseText = text(report.rendered_verbose_text);

    if (!report.error.has_value()) {
        entry.tracks.reserve(report.tracks.size());
        for (const AudioTrackReport &track : report.tracks) {
            switch (track.verdict_kind) {
            case AudioVerdictKind::kReference:
                ++referenceCount_;
                break;
            case AudioVerdictKind::kInSync:
                ++inSyncCount_;
                break;
            case AudioVerdictKind::kFollowsOff:
                ++followsOffCount_;
                break;
            case AudioVerdictKind::kOff:
                ++offCount_;
                break;
            case AudioVerdictKind::kDrifts:
                ++driftsCount_;
                break;
            case AudioVerdictKind::kTooQuiet:
                ++tooQuietCount_;
                break;
            case AudioVerdictKind::kAlone:
                ++aloneCount_;
                break;
            case AudioVerdictKind::kMatched:
                break;
            }
            entry.tracks.push_back(toToolTrack(track, toQStringList(track.unclear_windows)));
        }
    }

    recordFileResult(fileEvent->done, fileEvent->total, std::move(entry));
}

QString AudioReportBridge::buildSummaryText() const {
    QStringList parts;
    if (fileCount() > 0 || errorCount() > 0) {
        parts << counted(static_cast<uint64_t>(fileCount()), QStringLiteral("file"),
                         QStringLiteral("files"));
    }
    if (offCount_ > 0) {
        parts << QStringLiteral("%1 off").arg(offCount_);
    }
    if (followsOffCount_ > 0) {
        parts << QStringLiteral("%1 follows").arg(followsOffCount_);
    }
    if (driftsCount_ > 0) {
        parts << QStringLiteral("%1 drifts").arg(driftsCount_);
    }
    if (tooQuietCount_ > 0) {
        parts << QStringLiteral("%1 too quiet").arg(tooQuietCount_);
    }
    if (inSyncCount_ > 0) {
        parts << QStringLiteral("%1 in sync").arg(inSyncCount_);
    }
    if (errorCount() > 0) {
        parts << counted(static_cast<uint64_t>(errorCount()), QStringLiteral("error"),
                         QStringLiteral("errors"));
    }
    return parts.join(QStringLiteral(" · "));
}

QString AudioReportBridge::buildAllSyncCommands() const {
    return text(format_audio_sync_commands(audioFiles_));
}
