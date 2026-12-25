#include "tool_video_bridge.h"

#include "overloaded.h"
#include "words.h"

#include <cstdint>
#include <exception>
#include <optional>
#include <utility>
#include <variant>

using namespace subcheck_ffi;

ToolVideoBridge::ToolVideoBridge(PlayerPort &player, QObject *parent)
    : QObject(parent), player_(player) {
    connect(&player_, &PlayerPort::reported, this, &ToolVideoBridge::onReport);
    connect(&player_, &PlayerPort::shows, this, &ToolVideoBridge::onShows);
    connect(&player_, &PlayerPort::stopped, this, &ToolVideoBridge::onStopped);
    connect(&player_, &PlayerPort::pauseAtLanding, this, [this](bool paused) {
        if (hasFile_) {
            setPausedInternal(paused);
        }
    });
    connect(&player_, &PlayerPort::openingChanged, this, [this] {
        loading_.set(player_.opening());
        updateShowsPlay();
    });
    connect(&player_, &PlayerPort::landsPlayingChanged, this, &ToolVideoBridge::updateShowsPlay);
    connect(&loading_, &LoadingFlag::shownChanged, this, &ToolVideoBridge::videoLoadingChanged);
    loading_.set(player_.opening());
    saidShowsPlay_ = showsPlay();
}

PlayerPort *ToolVideoBridge::player() { return &player_; }

bool ToolVideoBridge::showing() const { return showing_; }

bool ToolVideoBridge::paused() const { return paused_; }

bool ToolVideoBridge::showsPlay() const {
    return !hasFile_ || (player_.opening() ? !player_.landsPlaying() : (!showing_ || paused_));
}

bool ToolVideoBridge::videoLoading() const { return loading_.shown(); }

QString ToolVideoBridge::titleText() const { return titleText_; }

QString ToolVideoBridge::errorText() const { return errorText_; }

QVariantList ToolVideoBridge::audioChoices() const { return audioChoices_; }

int ToolVideoBridge::currentAid() const { return currentAid_; }

bool ToolVideoBridge::hasFile() const { return hasFile_; }

void ToolVideoBridge::openPreview(const QString &file, qint64 atMs, bool exactFrame, int sid,
                                  int aid, bool play, bool forcePause, const QString &title,
                                  const QVariantList &audioChoices) {
    if (file.isEmpty()) {
        return;
    }
    const std::string target = file.toStdString();
    const bool sameFile = !loadedFile_.empty() && loadedFile_ == target;
    const std::optional<uint64_t> sidOpt =
        sid > 0 ? std::optional<uint64_t>(static_cast<uint64_t>(sid)) : std::nullopt;
    const std::optional<uint64_t> aidOpt =
        aid > 0 ? std::optional<uint64_t>(static_cast<uint64_t>(aid)) : std::nullopt;
    // The command first, before anything of the preview changes: the call can throw, as every call
    // into the library can (a contract mismatch, a Rust panic), and nothing may throw through Qt's
    // event loop. A preview that cannot be asked for leaves the one before it as it was, and says
    // why where a failed open does.
    std::optional<PlayerCommand> command;
    try {
        command = previewCommand(target, static_cast<int64_t>(atMs), exactFrame, sidOpt, aidOpt,
                                 play, forcePause, sameFile);
    } catch (const std::exception &e) {
        setErrorText(QString::fromUtf8(e.what()));
        return;
    }
    requestedFile_ = target;
    // Assume the target file is active so back-to-back opens on the same file before the first
    // `shows` arrives coalesce to Seek; failures and closes clear it back to Load.
    loadedFile_ = target;

    if (title != titleText_) {
        titleText_ = title;
        emit titleTextChanged();
    }
    if (audioChoices != audioChoices_) {
        audioChoices_ = audioChoices;
        emit audioChoicesChanged();
    }
    rollbackAid_.reset();
    setCurrentAid(aid > 0 ? aid : 0);
    setErrorText(QString());
    setHasFile(true);
    player_.run(*command);
}

PlayerCommand ToolVideoBridge::previewCommand(const std::string &file, int64_t atMs,
                                              bool exactFrame, std::optional<uint64_t> sid,
                                              std::optional<uint64_t> aid, bool play,
                                              bool forcePause, bool sameFile) const {
    return tool_preview_open(file, atMs, exactFrame, sid, aid, play, forcePause, sameFile);
}

void ToolVideoBridge::togglePlayPause() {
    if (hasFile_) {
        sendPlayback(Playback(Playback::kPause{}));
    }
}

void ToolVideoBridge::seekBy(int seconds) {
    if (hasFile_) {
        sendPlayback(Playback(Playback::kSeek{seconds}));
    }
}

void ToolVideoBridge::stepFrame(int delta) {
    if (!hasFile_ || delta == 0) {
        return;
    }
    sendPlayback(delta > 0 ? Playback(Playback::kNextFrame{})
                           : Playback(Playback::kPreviousFrame{}));
}

void ToolVideoBridge::selectAudioTrack(int aid) {
    if (!hasFile_ || aid <= 0 || aid == currentAid_) {
        return;
    }
    if (!rollbackAid_) {
        rollbackAid_ = currentAid_;
    }
    setCurrentAid(aid);
    sendPlayback(Playback(Playback::kSetAudio{static_cast<uint64_t>(aid)}));
}

void ToolVideoBridge::closePreview() {
    requestedFile_.clear();
    rollbackAid_.reset();
    setHasFile(false);
    setErrorText(QString());
    if (!audioChoices_.isEmpty()) {
        audioChoices_.clear();
        emit audioChoicesChanged();
    }
    setCurrentAid(0);
    resetDisplayState();
    player_.run(PlayerCommand(PlayerCommand::kClose{}));
}

void ToolVideoBridge::setVideoState(bool showing, bool paused) {
    if (!hasFile_) {
        return;
    }
    setShowingInternal(showing);
    setPausedInternal(paused);
}

void ToolVideoBridge::release() {
    requestedFile_.clear();
    rollbackAid_.reset();
    setHasFile(false);
    resetDisplayState();
    player_.release();
    loading_.set(false);
    updateShowsPlay();
}

void ToolVideoBridge::onReport(const PlayerReport &report) {
    std::visit(Overloaded{
                   [this](const PlayerReport::kOpened &r) {
                       if (!hasFile_) {
                           return;
                       }
                       setPausedInternal(r.paused);
                       setErrorText(QString());
                   },
                   [this](const PlayerReport::kOpenFailed &r) { handleOpenFailure(r.error); },
                   [this](const PlayerReport::kPlayed &r) {
                       if (!hasFile_) {
                           return;
                       }
                       rollbackAid_.reset();
                       setPausedInternal(r.state.paused);
                       setErrorText(QString());
                   },
                   [this](const PlayerReport::kPlayFailed &r) {
                       if (!hasFile_) {
                           return;
                       }
                       if (rollbackAid_) {
                           setCurrentAid(*rollbackAid_);
                           rollbackAid_.reset();
                       }
                       setErrorText(playerError(r.error));
                       const auto &v = r.error.get_variant();
                       if ((std::holds_alternative<PlayerError::kNoFile>(v) ||
                            std::holds_alternative<PlayerError::kNotOpen>(v)) &&
                           !player_.opening()) {
                           resetDisplayState();
                           setHasFile(false);
                       }
                   },
                   [this](const PlayerReport::kClosed &) {
                       if (!hasFile_) {
                           resetDisplayState();
                       }
                   },
                   [this](const PlayerReport::kFailed &r) { handleOpenFailure(r.error); },
               },
               report.get_variant());
}

void ToolVideoBridge::onShows(const std::string &file) {
    // Ignore late shows from a closing load so stale file state never triggers Seek.
    if (!hasFile_) {
        return;
    }
    if (file == requestedFile_) {
        loadedFile_ = file;
    }
    setShowingInternal(true);
}

void ToolVideoBridge::onStopped() {
    if (!hasFile_) {
        resetDisplayState();
    }
}

void ToolVideoBridge::handleOpenFailure(const PlayerError &error) {
    if (!hasFile_) {
        return;
    }
    resetDisplayState();
    if (!player_.opening()) {
        if (rollbackAid_) {
            setCurrentAid(*rollbackAid_);
            rollbackAid_.reset();
        }
        setHasFile(false);
    }
    setErrorText(playerError(error));
}

void ToolVideoBridge::resetDisplayState() {
    loadedFile_.clear();
    setShowingInternal(false);
    setPausedInternal(true);
}

void ToolVideoBridge::sendPlayback(Playback playback) {
    setErrorText(QString());
    player_.run(PlayerCommand(PlayerCommand::kPlayback{std::move(playback)}));
}

void ToolVideoBridge::setShowingInternal(bool showing) {
    if (showing != showing_) {
        showing_ = showing;
        emit showingChanged();
        updateShowsPlay();
    }
}

void ToolVideoBridge::setPausedInternal(bool paused) {
    if (paused != paused_) {
        paused_ = paused;
        emit pausedChanged();
        updateShowsPlay();
    }
}

void ToolVideoBridge::setErrorText(const QString &error) {
    if (error != errorText_) {
        errorText_ = error;
        emit errorTextChanged();
    }
}

void ToolVideoBridge::setCurrentAid(int aid) {
    if (aid != currentAid_) {
        currentAid_ = aid;
        emit currentAidChanged();
    }
}

void ToolVideoBridge::setHasFile(bool hasFile) {
    if (hasFile != hasFile_) {
        hasFile_ = hasFile;
        emit hasFileChanged();
        updateShowsPlay();
    }
}

void ToolVideoBridge::updateShowsPlay() {
    const bool next = showsPlay();
    if (next != saidShowsPlay_) {
        saidShowsPlay_ = next;
        emit showsPlayChanged();
    }
}
