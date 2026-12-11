#include "timing_report_bridge.h"

#include "overloaded.h"
#include "words.h"

#include <QClipboard>
#include <QDir>
#include <QGuiApplication>
#include <QMetaObject>
#include <QSaveFile>
#include <QVariantList>

#include <algorithm>
#include <exception>
#include <mutex>
#include <utility>
#include <variant>
#include <vector>

using namespace subcheck_ffi;

namespace {

QStringList toQStringList(const std::vector<std::string> &items) {
    QStringList out;
    out.reserve(static_cast<qsizetype>(items.size()));
    for (const std::string &item : items) {
        out << text(item);
    }
    return out;
}

QStringList normalizeTargets(const QStringList &paths) {
    QStringList cleaned;
    cleaned.reserve(paths.size());
    for (const QString &raw : paths) {
        const QString trimmed = raw.trimmed();
        if (trimmed.isEmpty()) {
            continue;
        }
        const QString normalized = QDir::cleanPath(trimmed);
        if (!cleaned.contains(normalized)) {
            cleaned << normalized;
        }
    }
    return cleaned;
}

QString localPathFromUrl(const QUrl &url) {
    if (url.isLocalFile()) {
        return QDir::cleanPath(url.toLocalFile());
    }
    if (url.scheme().isEmpty() && !url.path().isEmpty()) {
        return QDir::cleanPath(url.path());
    }
    return {};
}

QString fileCountWords(int n) {
    return counted(static_cast<uint64_t>(std::max(0, n)), QStringLiteral("file"),
                   QStringLiteral("files"));
}

} // namespace

TimingReportBridge::TimingReportBridge(QObject *parent) : QObject(parent) {
    filter_.setSourceModel(&model_);
}

TimingReportBridge::~TimingReportBridge() { closeRun(); }

QStringList TimingReportBridge::targets() const { return targets_; }

QString TimingReportBridge::langsText() const { return langsText_; }

void TimingReportBridge::setLangsText(const QString &text) {
    if (running_ || text == langsText_) {
        return;
    }
    langsText_ = text;
    emit langsTextChanged();
}

bool TimingReportBridge::running() const { return running_; }

bool TimingReportBridge::cancelling() const { return cancelling_; }

int TimingReportBridge::doneCount() const { return doneCount_; }

int TimingReportBridge::totalCount() const { return totalCount_; }

QString TimingReportBridge::statusText() const { return statusText_; }

QString TimingReportBridge::summaryText() const { return summaryText_; }

QStringList TimingReportBridge::warnings() const { return warnings_; }

QStringList TimingReportBridge::errors() const { return errors_; }

int TimingReportBridge::fileCount() const { return fileCount_; }

int TimingReportBridge::shiftedCount() const { return shiftedCount_; }

int TimingReportBridge::partialCount() const { return partialCount_; }

int TimingReportBridge::conflictCount() const { return conflictCount_; }

int TimingReportBridge::unclearCount() const { return unclearCount_; }

int TimingReportBridge::inSyncCount() const { return inSyncCount_; }

int TimingReportBridge::errorCount() const { return errorCount_; }

int TimingReportBridge::syncCommandCount() const { return syncCommandCount_; }

int TimingReportBridge::totalSelectableCount() const { return totalSelectableCount_; }

int TimingReportBridge::issueSelectableCount() const { return issueSelectableCount_; }

TimingReportFilterModel *TimingReportBridge::rows() { return &filter_; }

int TimingReportBridge::selectedRow() const { return selectedRow_; }

QVariantMap TimingReportBridge::selectedDetail() const { return selectedDetail_; }

bool TimingReportBridge::issuesOnly() const { return filter_.issuesOnly(); }

void TimingReportBridge::setIssuesOnly(bool on) {
    if (on == filter_.issuesOnly()) {
        return;
    }
    const std::optional<SelectionKey> previous = currentSelectionKey();
    filter_.setIssuesOnly(on);
    emit issuesOnlyChanged();
    reconcileSelection(previous);
}

void TimingReportBridge::addPaths(const QStringList &paths) {
    if (running_) {
        return;
    }
    QStringList combined = targets_;
    combined.append(paths);
    setTargets(combined);
}

void TimingReportBridge::removeTarget(int index) {
    if (running_ || index < 0 || index >= targets_.size()) {
        return;
    }
    targets_.removeAt(index);
    emit targetsChanged();
}

void TimingReportBridge::clearTargets() {
    if (running_ || targets_.isEmpty()) {
        return;
    }
    targets_.clear();
    emit targetsChanged();
}

void TimingReportBridge::setTargets(const QStringList &paths) {
    if (running_) {
        return;
    }
    const QStringList next = normalizeTargets(paths);
    if (next == targets_) {
        return;
    }
    targets_ = next;
    emit targetsChanged();
}

void TimingReportBridge::start() {
    if (running_) {
        return;
    }
    if (targets_.isEmpty()) {
        setStatusText(QStringLiteral("Add at least one file or folder to check."));
        return;
    }

    closeRun();

    model_.clear();
    warnings_.clear();
    errors_.clear();
    doneCount_ = 0;
    totalCount_ = 0;
    fileCount_ = 0;
    shiftedCount_ = 0;
    partialCount_ = 0;
    conflictCount_ = 0;
    unclearCount_ = 0;
    inSyncCount_ = 0;
    errorCount_ = 0;
    syncCommandCount_ = 0;
    totalSelectableCount_ = 0;
    issueSelectableCount_ = 0;
    cancelling_ = false;
    running_ = true;
    statusText_ = QStringLiteral("Scanning files…");
    summaryText_.clear();
    selectedRow_ = -1;
    selectedDetail_.clear();

    emit runningChanged();
    emit cancellingChanged();
    emit progressChanged();
    emit diagnosticsChanged();
    emit countsChanged();
    emit summaryChanged();
    emit statusChanged();
    emit selectionChanged();

    std::vector<std::string> reqPaths;
    reqPaths.reserve(static_cast<size_t>(targets_.size()));
    for (const QString &target : targets_) {
        reqPaths.push_back(target.toStdString());
    }

    try {
        std::vector<std::string> reqLangs = parse_tool_langs(langsText_.toStdString());
        run_ = ToolRun::start(
            ToolRequest(ToolRequest::kTiming{std::move(reqPaths), std::move(reqLangs)}));
    } catch (const std::exception &e) {
        running_ = false;
        emit runningChanged();
        setStatusText(QString::fromUtf8(e.what()));
        return;
    }

    const uint64_t id = ++runId_;
    auto activeRelay = std::make_shared<Relay>();
    activeRelay->to = this;
    relay_ = activeRelay;
    std::shared_ptr<ToolRun> activeRun = run_;
    reader_.reset(QThread::create([activeRelay, id, activeRun]() {
        const auto post = [&activeRelay](auto &&fn) {
            const std::lock_guard<std::mutex> lock(activeRelay->lock);
            if (activeRelay->to) {
                QMetaObject::invokeMethod(
                    activeRelay->to,
                    [target = activeRelay->to, fn = std::forward<decltype(fn)>(fn)]() mutable {
                        fn(target);
                    },
                    Qt::QueuedConnection);
            }
        };
        QString error;
        try {
            while (std::optional<ToolEvent> ev = activeRun->next_event()) {
                auto shared = std::make_shared<ToolEvent>(std::move(*ev));
                post([id, shared = std::move(shared)](TimingReportBridge *target) {
                    target->onToolEvent(id, *shared);
                });
            }
        } catch (const std::exception &e) {
            error = QString::fromUtf8(e.what());
        }
        post([id, error](TimingReportBridge *target) { target->onReaderEnded(id, error); });
    }));
    reader_->start();
}

void TimingReportBridge::closeToolRun(ToolRun &run) { run.close(); }

void TimingReportBridge::cancel() {
    if (!running_ || !run_ || cancelling_) {
        return;
    }
    cancelling_ = true;
    emit cancellingChanged();
    setStatusText(QStringLiteral("Cancelling…"));
    try {
        run_->cancel();
    } catch (const std::exception &) {
    }
}

void TimingReportBridge::closeRun() {
    ++runId_;
    if (relay_) {
        // Detach before closing or releasing reader_ so a late event from a detached thread
        // never posts to a destroyed TimingReportBridge.
        const std::lock_guard<std::mutex> lock(relay_->lock);
        relay_->to = nullptr;
    }
    bool closedCleanly = true;
    if (run_) {
        try {
            // Unblocks next_event() immediately without joining any stalled NAS worker.
            closeToolRun(*run_);
        } catch (const std::exception &) {
            closedCleanly = false;
        }
    }
    if (reader_) {
        if (closedCleanly) {
            reader_->wait();
            reader_.reset();
        } else if (reader_->wait(500)) {
            reader_.reset();
        } else {
            static_cast<void>(reader_.release());
        }
    }
    relay_.reset();
    run_.reset();

    const bool wasRunning = running_;
    const bool wasCancelling = cancelling_;
    running_ = false;
    cancelling_ = false;
    if (wasRunning) {
        emit runningChanged();
    }
    if (wasCancelling) {
        emit cancellingChanged();
    }
}

void TimingReportBridge::selectRow(int row) {
    if (row == -1) {
        applySelection(-1);
        return;
    }
    if (row < 0 || row >= filter_.rowCount()) {
        return;
    }
    if (filter_.index(row, 0).data(TimingReportModel::IsHeaderRole).toBool()) {
        return;
    }
    applySelection(row);
}

void TimingReportBridge::stepSelection(int delta) {
    const int next = filter_.stepSelectableRow(selectedRow_, delta);
    if (next >= 0) {
        applySelection(next);
    }
}

void TimingReportBridge::copyText(const QString &value) {
    QGuiApplication::clipboard()->setText(value);
}

void TimingReportBridge::copyAllSyncCommands() {
    try {
        const QString formatted = text(format_timing_sync_commands(model_.files()));
        if (!formatted.isEmpty()) {
            copyText(formatted);
        }
    } catch (const std::exception &e) {
        setStatusText(QString::fromUtf8(e.what()));
    }
}

void TimingReportBridge::copyFullReport() {
    QString out;
    for (const TimingFileReport &file : model_.files()) {
        out += text(file.rendered_text);
    }
    if (!out.isEmpty()) {
        copyText(out);
    }
}

bool TimingReportBridge::saveReport(const QUrl &fileUrl) {
    const QString path = localPathFromUrl(fileUrl);
    if (path.isEmpty()) {
        setStatusText(QStringLiteral("Failed to save report: invalid file location."));
        return false;
    }
    QString out;
    for (const TimingFileReport &file : model_.files()) {
        out += text(file.rendered_verbose_text);
    }
    QSaveFile file(path);
    if (!file.open(QIODevice::WriteOnly | QIODevice::Text)) {
        setStatusText(QStringLiteral("Failed to save report: %1").arg(file.errorString()));
        return false;
    }
    const QByteArray bytes = out.toUtf8();
    if (file.write(bytes) != bytes.size() || !file.commit()) {
        setStatusText(QStringLiteral("Failed to save report: %1").arg(file.errorString()));
        return false;
    }
    setStatusText(QStringLiteral("Saved report to %1").arg(QDir::toNativeSeparators(path)));
    return true;
}

void TimingReportBridge::onToolEvent(uint64_t id, const ToolEvent &event) {
    if (id != runId_ || !run_) {
        return;
    }
    std::visit(Overloaded{
                   [this](const ToolEvent::kStarted &started) { handleStarted(started); },
                   [this](const ToolEvent::kTimingFile &fileEvent) { handleFile(fileEvent); },
                   [this](const ToolEvent::kFinished &finished) { handleFinished(finished); },
               },
               event.get_variant());
}

void TimingReportBridge::onReaderEnded(uint64_t id, const QString &error) {
    if (id != runId_) {
        return;
    }
    if (reader_) {
        reader_->wait();
        reader_.reset();
    }
    relay_.reset();
    run_.reset();
    if (running_ || cancelling_) {
        running_ = false;
        cancelling_ = false;
        emit runningChanged();
        emit cancellingChanged();
        if (!error.isEmpty()) {
            setStatusText(error);
        }
    }
}

void TimingReportBridge::handleStarted(const ToolEvent::kStarted &started) {
    totalCount_ = static_cast<int>(started.total);
    doneCount_ = 0;
    warnings_ = toQStringList(started.warnings);
    errors_ = toQStringList(started.errors);
    errorCount_ += static_cast<int>(started.errors.size());

    emit progressChanged();
    emit diagnosticsChanged();
    emit countsChanged();
    updateSummaryText();

    if (totalCount_ > 0) {
        setStatusText(QStringLiteral("Checking 0 of %1…").arg(fileCountWords(totalCount_)));
    } else if (!errors_.isEmpty()) {
        setStatusText(errors_.constFirst());
    } else {
        setStatusText(QStringLiteral("No MKV files found."));
    }
}

void TimingReportBridge::handleFile(const ToolEvent::kTimingFile &fileEvent) {
    doneCount_ = static_cast<int>(fileEvent.done);
    totalCount_ = static_cast<int>(fileEvent.total);

    const TimingFileReport &report = fileEvent.report;
    ++fileCount_;
    if (report.error.has_value()) {
        ++errorCount_;
        ++totalSelectableCount_;
        ++issueSelectableCount_;
    } else if (report.tracks.empty()) {
        ++totalSelectableCount_;
    } else {
        for (const TimingTrackReport &track : report.tracks) {
            ++totalSelectableCount_;
            if (track.is_issue) {
                ++issueSelectableCount_;
            }
            if (track.sync_command.has_value()) {
                ++syncCommandCount_;
            }
            switch (track.verdict_kind) {
            case TimingVerdictKind::kInSync:
                ++inSyncCount_;
                break;
            case TimingVerdictKind::kShifted:
                ++shiftedCount_;
                break;
            case TimingVerdictKind::kPartial:
                ++partialCount_;
                break;
            case TimingVerdictKind::kConflict:
                ++conflictCount_;
                break;
            case TimingVerdictKind::kUnclear:
                ++unclearCount_;
                break;
            case TimingVerdictKind::kReadError:
                ++errorCount_;
                break;
            case TimingVerdictKind::kTooFew:
            case TimingVerdictKind::kUnsupported:
                break;
            }
        }
    }

    model_.appendFile(report);
    if (selectedRow_ < 0) {
        reconcileSelection();
    }

    emit progressChanged();
    emit countsChanged();
    updateSummaryText();

    if (!cancelling_) {
        setStatusText(
            QStringLiteral("Checking %1 of %2…").arg(doneCount_).arg(fileCountWords(totalCount_)));
    }
}

void TimingReportBridge::handleFinished(const ToolEvent::kFinished &finished) {
    running_ = false;
    cancelling_ = false;
    emit runningChanged();
    emit cancellingChanged();
    reconcileSelection(currentSelectionKey());
    updateSummaryText();

    if (finished.cancelled) {
        if (totalCount_ > 0) {
            setStatusText(QStringLiteral("Cancelled after %1 of %2")
                              .arg(doneCount_)
                              .arg(fileCountWords(totalCount_)));
        } else {
            setStatusText(QStringLiteral("Cancelled"));
        }
        return;
    }

    if (fileCount_ == 0 && !errors_.isEmpty()) {
        setStatusText(errors_.constFirst());
    } else if (!summaryText_.isEmpty()) {
        setStatusText(summaryText_);
    } else {
        setStatusText(QStringLiteral("No MKV files found."));
    }
}

void TimingReportBridge::setStatusText(const QString &value) {
    if (value == statusText_) {
        return;
    }
    statusText_ = value;
    emit statusChanged();
}

void TimingReportBridge::updateSummaryText() {
    QStringList parts;
    if (fileCount_ > 0 || errorCount_ > 0) {
        parts << counted(static_cast<uint64_t>(fileCount_), QStringLiteral("file"),
                         QStringLiteral("files"));
    }
    if (shiftedCount_ > 0) {
        parts << QStringLiteral("%1 shifted").arg(shiftedCount_);
    }
    if (partialCount_ > 0) {
        parts << QStringLiteral("%1 partial").arg(partialCount_);
    }
    if (conflictCount_ > 0) {
        parts << counted(static_cast<uint64_t>(conflictCount_), QStringLiteral("conflict"),
                         QStringLiteral("conflicts"));
    }
    if (unclearCount_ > 0) {
        parts << QStringLiteral("%1 unclear").arg(unclearCount_);
    }
    if (inSyncCount_ > 0) {
        parts << QStringLiteral("%1 in sync").arg(inSyncCount_);
    }
    if (errorCount_ > 0) {
        parts << counted(static_cast<uint64_t>(errorCount_), QStringLiteral("error"),
                         QStringLiteral("errors"));
    }
    const QString next = parts.join(QStringLiteral(" · "));
    if (next != summaryText_) {
        summaryText_ = next;
        emit summaryChanged();
    }
}

std::optional<TimingReportBridge::SelectionKey> TimingReportBridge::currentSelectionKey() const {
    if (selectedRow_ < 0 || selectedRow_ >= filter_.rowCount()) {
        return std::nullopt;
    }
    const QModelIndex idx = filter_.index(selectedRow_, 0);
    if (!idx.isValid() || idx.data(TimingReportModel::IsHeaderRole).toBool()) {
        return std::nullopt;
    }
    return SelectionKey{
        idx.data(TimingReportModel::FileIndexRole).toInt(),
        idx.data(TimingReportModel::TrackIndexRole).toInt(),
        idx.data(TimingReportModel::IsErrorRole).toBool(),
        idx.data(TimingReportModel::IsEmptyFileRole).toBool(),
    };
}

void TimingReportBridge::reconcileSelection(std::optional<SelectionKey> preferred) {
    int nextRow = -1;
    if (preferred) {
        nextRow = filter_.proxyRowFor(preferred->fileIndex, preferred->trackIndex,
                                      preferred->isError, preferred->isEmptyFile);
    }
    if (nextRow < 0) {
        nextRow = filter_.firstSelectableRow();
    }
    applySelection(nextRow);
}

void TimingReportBridge::applySelection(int proxyRow) {
    const QVariantMap detail = buildSelectedDetail(proxyRow);
    if (proxyRow == selectedRow_ && detail == selectedDetail_) {
        return;
    }
    selectedRow_ = proxyRow;
    selectedDetail_ = detail;
    emit selectionChanged();
}

QVariantMap TimingReportBridge::buildSelectedDetail(int proxyRow) const {
    if (proxyRow < 0 || proxyRow >= filter_.rowCount()) {
        return {};
    }
    const QModelIndex proxyIdx = filter_.index(proxyRow, 0);
    if (!proxyIdx.isValid() || proxyIdx.data(TimingReportModel::IsHeaderRole).toBool()) {
        return {};
    }
    const int sourceRow = filter_.mapToSource(proxyIdx).row();
    const TimingReportModel::Row *row = model_.rowAt(sourceRow);
    const TimingFileReport *file = row ? model_.fileAt(row->fileIndex) : nullptr;
    if (!row || !file) {
        return {};
    }

    QVariantMap out{
        {QStringLiteral("valid"), true},
        {QStringLiteral("isError"), row->kind == TimingReportModel::Row::Kind::FileError},
        {QStringLiteral("isEmptyFile"), row->kind == TimingReportModel::Row::Kind::EmptyFile},
        {QStringLiteral("isTrack"), row->kind == TimingReportModel::Row::Kind::Track},
        {QStringLiteral("fileIndex"), row->fileIndex},
        {QStringLiteral("trackIndex"), row->trackIndex},
        {QStringLiteral("label"), text(file->label)},
        {QStringLiteral("path"), text(file->path)},
        {QStringLiteral("truncatedWarning"),
         file->truncated_warning ? text(*file->truncated_warning) : QString()},
        {QStringLiteral("videoFps"), file->video_fps ? text(*file->video_fps) : QString()},
        {QStringLiteral("cutsSummary"), file->cuts_summary ? text(*file->cuts_summary) : QString()},
        {QStringLiteral("errorText"), file->error ? text(*file->error) : QString()},
    };

    if (row->kind != TimingReportModel::Row::Kind::Track || row->trackIndex < 0 ||
        static_cast<size_t>(row->trackIndex) >= file->tracks.size()) {
        out.insert(QStringLiteral("trackId"), -1);
        out.insert(QStringLiteral("trackName"), QString());
        out.insert(QStringLiteral("verdictKind"), QString());
        out.insert(QStringLiteral("verdictLabel"),
                   row->kind == TimingReportModel::Row::Kind::FileError
                       ? QStringLiteral("error")
                       : QStringLiteral("no text tracks"));
        out.insert(QStringLiteral("ownVerdictLabel"), QString());
        out.insert(QStringLiteral("isIssue"), false);
        out.insert(QStringLiteral("detail"),
                   row->kind == TimingReportModel::Row::Kind::FileError
                       ? (file->error ? text(*file->error) : QString())
                       : QStringLiteral("No text subtitle tracks found in this MKV."));
        out.insert(QStringLiteral("syncCommand"), QString());
        out.insert(QStringLiteral("stretches"), QVariantList{});
        out.insert(QStringLiteral("rivalNote"), QString());
        out.insert(QStringLiteral("sharedNote"), QString());
        out.insert(QStringLiteral("mixedNote"), QString());
        out.insert(QStringLiteral("offsetHeaders"), QStringList{});
        out.insert(QStringLiteral("styleRows"), QVariantList{});
        out.insert(QStringLiteral("widePeaks"), QStringList{});
        return out;
    }

    const TimingTrackReport &track = file->tracks[static_cast<size_t>(row->trackIndex)];
    QVariantList stretches;
    stretches.reserve(static_cast<qsizetype>(track.stretches.size()));
    for (const TimingRangeRow &range : track.stretches) {
        stretches << QVariantMap{
            {QStringLiteral("label"), text(range.label)},
            {QStringLiteral("from"), text(range.from)},
            {QStringLiteral("to"), text(range.to)},
        };
    }

    QVariantList styleRows;
    styleRows.reserve(static_cast<qsizetype>(track.style_rows.size()));
    for (const TimingStyleRow &styleRow : track.style_rows) {
        QVariantList counts;
        counts.reserve(static_cast<qsizetype>(styleRow.counts.size()));
        for (uint64_t count : styleRow.counts) {
            counts << static_cast<qlonglong>(count);
        }
        styleRows << QVariantMap{
            {QStringLiteral("style"), text(styleRow.style)},
            {QStringLiteral("counts"), counts},
            {QStringLiteral("used"), styleRow.used},
        };
    }

    out.insert(QStringLiteral("trackId"), static_cast<int>(track.track_id));
    out.insert(QStringLiteral("trackName"), text(track.track_name));
    out.insert(QStringLiteral("verdictKind"),
               TimingReportModel::verdictKindString(track.verdict_kind));
    out.insert(QStringLiteral("verdictLabel"), text(track.verdict_label));
    out.insert(QStringLiteral("ownVerdictLabel"),
               track.own_verdict_label ? text(*track.own_verdict_label) : QString());
    out.insert(QStringLiteral("isIssue"), track.is_issue);
    out.insert(QStringLiteral("detail"), track.detail ? text(*track.detail) : QString());
    out.insert(QStringLiteral("syncCommand"),
               track.sync_command ? text(*track.sync_command) : QString());
    out.insert(QStringLiteral("stretches"), stretches);
    out.insert(QStringLiteral("rivalNote"), track.rival_note ? text(*track.rival_note) : QString());
    out.insert(QStringLiteral("sharedNote"),
               track.shared_note ? text(*track.shared_note) : QString());
    out.insert(QStringLiteral("mixedNote"), track.mixed_note ? text(*track.mixed_note) : QString());
    out.insert(QStringLiteral("offsetHeaders"), toQStringList(track.offset_headers));
    out.insert(QStringLiteral("styleRows"), styleRows);
    out.insert(QStringLiteral("widePeaks"), toQStringList(track.wide_peaks));
    return out;
}
