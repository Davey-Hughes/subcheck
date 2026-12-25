#include "extract_bridge.h"

#include "overloaded.h"
#include "words.h"

#include <QDir>
#include <QFileInfo>
#include <QMetaObject>
#include <QVariantMap>

#include <chrono>
#include <exception>
#include <thread>
#include <utility>
#include <variant>

using namespace subcheck_ffi;

namespace {

QString trackLabel(const SubtitleTrackInfo &info) {
    QString label = QStringLiteral("Track %1 · %2 · %3")
                        .arg(info.id)
                        .arg(text(info.format), text(info.language));
    if (info.name && !info.name->empty()) {
        label += QStringLiteral(" · %1").arg(text(*info.name));
    }
    return label;
}

bool pathExistsOnDisk(const QString &path) {
    if (path.isEmpty()) {
        return false;
    }
    const QFileInfo info(path);
    return info.exists() || info.isSymLink();
}

// Whether the two paths name one file, by whatever spelling or symlink each reaches it: false when
// either names no file, as an output not yet written does. A hard link to the file counts as
// another one here, and is left to core, which compares the files themselves.
bool sameFileOnDisk(const QString &a, const QString &b) {
    const QString canonical = QFileInfo(a).canonicalFilePath();
    return !canonical.isEmpty() && canonical == QFileInfo(b).canonicalFilePath();
}

} // namespace

ExtractBridge::ExtractBridge(QObject *parent) : QObject(parent), relay_(std::make_shared<Relay>()) {
    relay_->to = this;
}

ExtractBridge::~ExtractBridge() {
    std::unique_lock<std::mutex> lock(relay_->lock);
    relay_->to = nullptr;
    relay_->generation.fetch_add(1, std::memory_order_release);
    // Bounded wait so a stalled NAS MKV read detaches rather than freezing shutdown.
    relay_->cv.wait_for(lock, std::chrono::milliseconds(500),
                        [this] { return relay_->activeWorkers == 0; });
}

QString ExtractBridge::sourcePath() const { return sourcePath_; }

QString ExtractBridge::truncatedWarning() const { return truncatedWarning_; }

QVariantList ExtractBridge::tracks() const { return tracks_; }

int ExtractBridge::selectedTrackIndex() const { return selectedTrackIndex_; }

QString ExtractBridge::outputPath() const { return outputPath_; }

bool ExtractBridge::outputCustomized() const { return outputCustomized_; }

bool ExtractBridge::outputExists() const { return outputExists_; }

bool ExtractBridge::overwrite() const { return overwrite_; }

void ExtractBridge::setOverwrite(bool on) {
    if (on == overwrite_) {
        return;
    }
    overwrite_ = on;
    emit overwriteChanged();
    emit canExtractChanged();
}

bool ExtractBridge::inspecting() const { return inspecting_; }

bool ExtractBridge::extracting() const { return extracting_; }

QString ExtractBridge::statusMessage() const { return statusMessage_; }

bool ExtractBridge::statusIsError() const { return statusIsError_; }

bool ExtractBridge::canExtract() const {
    return !inspecting_ && !extracting_ && !sourcePath_.isEmpty() && selectedTrackIndex_ >= 0 &&
           selectedTrackIndex_ < tracks_.size() && !outputPath_.isEmpty() &&
           (!outputExists_ || overwrite_);
}

void ExtractBridge::reset(const QString &initialSourcePath) {
    const QString cleaned = initialSourcePath.trimmed().isEmpty()
                                ? QString()
                                : QDir::cleanPath(initialSourcePath.trimmed());
    if (!cleaned.isEmpty()) {
        setSourceFile(cleaned);
        return;
    }

    relay_->generation.fetch_add(1, std::memory_order_release);
    sourcePath_.clear();
    truncatedWarning_.clear();
    tracks_.clear();
    selectedTrackIndex_ = -1;
    outputPath_.clear();
    outputCustomized_ = false;
    outputExists_ = false;
    overwrite_ = false;
    inspecting_ = false;
    extracting_ = false;
    statusMessage_.clear();
    statusIsError_ = false;

    emit sourceChanged();
    emit inspectChanged();
    emit tracksChanged();
    emit selectedTrackChanged();
    emit outputChanged();
    emit overwriteChanged();
    emit inspectingChanged();
    emit extractingChanged();
    emit statusChanged();
    emit canExtractChanged();
}

void ExtractBridge::setSourceFile(const QString &path) {
    if (extracting_) {
        return;
    }
    const QString cleaned = path.trimmed().isEmpty() ? QString() : QDir::cleanPath(path.trimmed());
    if (cleaned.isEmpty()) {
        reset(QString());
        return;
    }

    const uint64_t gen = relay_->generation.fetch_add(1, std::memory_order_acq_rel) + 1;
    sourcePath_ = cleaned;
    truncatedWarning_.clear();
    tracks_.clear();
    selectedTrackIndex_ = -1;
    outputCustomized_ = false;
    outputPath_.clear();
    outputExists_ = false;
    overwrite_ = false;
    inspecting_ = true;
    statusMessage_.clear();
    statusIsError_ = false;

    emit sourceChanged();
    emit inspectChanged();
    emit tracksChanged();
    emit selectedTrackChanged();
    emit outputChanged();
    emit overwriteChanged();
    emit inspectingChanged();
    emit statusChanged();
    emit canExtractChanged();

    spawnWorker(
        gen,
        [pathStd = sourcePath_.toStdString()]() {
            try {
                return inspect_subtitle_tracks(pathStd);
            } catch (const std::exception &e) {
                return InspectTracksOutcome(InspectTracksOutcome::kErr{e.what()});
            }
        },
        &ExtractBridge::onInspectDone);
}

void ExtractBridge::selectTrack(int index) {
    if (extracting_ || index < 0 || index >= tracks_.size()) {
        return;
    }
    if (index != selectedTrackIndex_) {
        selectedTrackIndex_ = index;
        emit selectedTrackChanged();
    }
    if (!outputCustomized_) {
        applyTrackDefaultOutput();
    }
    emit canExtractChanged();
}

void ExtractBridge::setOutputFile(const QString &path) {
    if (extracting_) {
        return;
    }
    const QString cleaned = path.trimmed().isEmpty() ? QString() : QDir::cleanPath(path.trimmed());
    // The field sends its text at every keystroke, a trailing space among them, which names the
    // same path as before.
    const bool pathChanged = (cleaned != outputPath_);
    outputPath_ = cleaned;
    outputCustomized_ = true;
    updateOutputExists();
    if (pathChanged) {
        disarmOverwrite();
    }
    emit outputChanged();
    emit canExtractChanged();
}

void ExtractBridge::refreshOutputExists() {
    if (updateOutputExists()) {
        emit outputChanged();
        emit canExtractChanged();
    }
}

void ExtractBridge::extract() {
    if (extracting_ || inspecting_) {
        return;
    }
    if (sourcePath_.isEmpty() || selectedTrackIndex_ < 0 || selectedTrackIndex_ >= tracks_.size() ||
        outputPath_.isEmpty()) {
        statusMessage_ = QStringLiteral("Select a source MKV, subtitle track, and output file.");
        statusIsError_ = true;
        emit statusChanged();
        return;
    }

    // Before the overwrite check, whose advice would be to tick the box: with it ticked, the
    // video itself would be replaced by the track's text. Core refuses this too; here it is said
    // before anything starts.
    if (sameFileOnDisk(outputPath_, sourcePath_)) {
        statusMessage_ =
            QStringLiteral("The output file is the source MKV. Choose a different output file.");
        statusIsError_ = true;
        emit statusChanged();
        return;
    }

    refreshOutputExists();
    if (outputExists_ && !overwrite_) {
        statusMessage_ =
            QStringLiteral("Output file already exists. Enable overwrite to replace it.");
        statusIsError_ = true;
        emit statusChanged();
        return;
    }

    const uint64_t trackId =
        tracks_[selectedTrackIndex_].toMap().value(QStringLiteral("id")).toULongLong();
    const uint64_t gen = relay_->generation.load(std::memory_order_acquire);
    ExtractRequest req{
        sourcePath_.toStdString(),
        trackId,
        outputPath_.toStdString(),
        overwrite_,
    };

    extracting_ = true;
    statusMessage_.clear();
    statusIsError_ = false;
    emit extractingChanged();
    emit statusChanged();
    emit canExtractChanged();

    spawnWorker(
        gen,
        [req = std::move(req)]() mutable {
            try {
                return extract_subtitle_track(req);
            } catch (const std::exception &e) {
                return ExtractOutcome(ExtractOutcome::kErr{e.what()});
            }
        },
        &ExtractBridge::onExtractDone);
}

template <typename WorkFn, typename DoneFn>
void ExtractBridge::spawnWorker(uint64_t gen, WorkFn work, DoneFn done) {
    {
        const std::lock_guard<std::mutex> lock(relay_->lock);
        ++relay_->activeWorkers;
    }
    std::thread([relay = relay_, gen, work = std::move(work), done = std::move(done)]() mutable {
        struct Guard {
            std::shared_ptr<Relay> relay;
            ~Guard() {
                const std::lock_guard<std::mutex> lock(relay->lock);
                --relay->activeWorkers;
                relay->cv.notify_all();
            }
        } guard{relay};

        auto outcome = work();
        const std::lock_guard<std::mutex> lock(relay->lock);
        if (relay->to && relay->generation.load(std::memory_order_acquire) == gen) {
            auto shared = std::make_shared<decltype(outcome)>(std::move(outcome));
            QMetaObject::invokeMethod(
                relay->to,
                [target = relay->to, gen, shared, done = std::move(done)]() mutable {
                    (target->*done)(gen, *shared);
                },
                Qt::QueuedConnection);
        }
    }).detach();
}

void ExtractBridge::onInspectDone(uint64_t gen, const InspectTracksOutcome &outcome) {
    if (gen != relay_->generation.load(std::memory_order_acquire)) {
        return;
    }
    inspecting_ = false;
    tracks_.clear();
    selectedTrackIndex_ = -1;
    truncatedWarning_.clear();

    std::visit(Overloaded{
                   [this](const InspectTracksOutcome::kErr &err) {
                       statusMessage_ = text(err.message);
                       statusIsError_ = true;
                   },
                   [this](const InspectTracksOutcome::kOk &ok) {
                       truncatedWarning_ = ok.result.truncated_warning
                                               ? text(*ok.result.truncated_warning)
                                               : QString();
                       tracks_.reserve(static_cast<qsizetype>(ok.result.tracks.size()));
                       for (const SubtitleTrackInfo &info : ok.result.tracks) {
                           tracks_ << QVariantMap{
                               {QStringLiteral("id"), static_cast<int>(info.id)},
                               {QStringLiteral("format"), text(info.format)},
                               {QStringLiteral("extension"), text(info.extension)},
                               {QStringLiteral("language"), text(info.language)},
                               {QStringLiteral("name"), info.name ? text(*info.name) : QString()},
                               {QStringLiteral("label"), trackLabel(info)},
                               {QStringLiteral("defaultOutputPath"),
                                QDir::cleanPath(text(info.default_output_path))},
                           };
                       }
                       if (tracks_.isEmpty()) {
                           statusMessage_ =
                               QStringLiteral("No text subtitle tracks found in this MKV.");
                           statusIsError_ = false;
                       } else {
                           selectedTrackIndex_ = 0;
                           if (!outputCustomized_) {
                               applyTrackDefaultOutput();
                           }
                           statusMessage_.clear();
                           statusIsError_ = false;
                       }
                   },
               },
               outcome.get_variant());

    emit inspectingChanged();
    emit inspectChanged();
    emit tracksChanged();
    emit selectedTrackChanged();
    emit outputChanged();
    emit statusChanged();
    emit canExtractChanged();
}

void ExtractBridge::onExtractDone(uint64_t gen, const ExtractOutcome &outcome) {
    if (gen != relay_->generation.load(std::memory_order_acquire)) {
        return;
    }
    extracting_ = false;
    std::visit(Overloaded{
                   [this](const ExtractOutcome::kErr &err) {
                       statusMessage_ = text(err.message);
                       statusIsError_ = true;
                   },
                   [this](const ExtractOutcome::kOk &ok) {
                       if (ok.result.truncated_warning) {
                           truncatedWarning_ = text(*ok.result.truncated_warning);
                           emit inspectChanged();
                       }
                       statusMessage_ = QStringLiteral("Extracted %1 to %2")
                                            .arg(counted(ok.result.events, QStringLiteral("event"),
                                                         QStringLiteral("events")),
                                                 QDir::toNativeSeparators(text(ok.result.output)));
                       statusIsError_ = false;
                   },
               },
               outcome.get_variant());
    updateOutputExists();

    emit extractingChanged();
    emit outputChanged();
    emit statusChanged();
    emit canExtractChanged();
}

bool ExtractBridge::updateOutputExists() {
    const bool exists = pathExistsOnDisk(outputPath_);
    if (exists == outputExists_) {
        return false;
    }
    outputExists_ = exists;
    return true;
}

void ExtractBridge::applyTrackDefaultOutput() {
    if (selectedTrackIndex_ < 0 || selectedTrackIndex_ >= tracks_.size()) {
        return;
    }
    const QString nextOut =
        tracks_[selectedTrackIndex_].toMap().value(QStringLiteral("defaultOutputPath")).toString();
    const bool pathChanged = (nextOut != outputPath_);
    outputPath_ = nextOut;
    const bool existsChanged = updateOutputExists();
    if (pathChanged) {
        disarmOverwrite();
    }
    if (pathChanged || existsChanged) {
        emit outputChanged();
    }
}

// A tick of Overwrite answers for the file the output named when it was ticked. Any other output,
// typed, picked or another track's default, starts unticked, so that the tick cannot carry to a
// second file that happens to exist. The callers say that canExtract may have changed.
void ExtractBridge::disarmOverwrite() {
    if (overwrite_) {
        overwrite_ = false;
        emit overwriteChanged();
    }
}
