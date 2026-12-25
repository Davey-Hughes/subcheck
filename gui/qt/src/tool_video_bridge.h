// Standalone video-preview bridge driving a dedicated PlayerPort for tool report windows without
// touching Review's SessionBridge or player state.
#pragma once

#include "loading_flag.h"
#include "player_port.h"
#include "subcheck_ffi.hpp"

#include <QObject>
#include <QString>
#include <QVariantList>
#include <QtQml/qqmlregistration.h>

#include <chrono>
#include <cstdint>
#include <optional>
#include <string>

class ToolVideoBridge : public QObject {
    Q_OBJECT
    QML_ELEMENT
    QML_UNCREATABLE("main.cpp makes the one tool player")
    Q_PROPERTY(PlayerPort *player READ player CONSTANT)
    Q_PROPERTY(bool showing READ showing NOTIFY showingChanged)
    Q_PROPERTY(bool paused READ paused NOTIFY pausedChanged)
    Q_PROPERTY(bool showsPlay READ showsPlay NOTIFY showsPlayChanged)
    Q_PROPERTY(bool videoLoading READ videoLoading NOTIFY videoLoadingChanged)
    Q_PROPERTY(QString titleText READ titleText NOTIFY titleTextChanged)
    Q_PROPERTY(QString errorText READ errorText NOTIFY errorTextChanged)
    Q_PROPERTY(QVariantList audioChoices READ audioChoices NOTIFY audioChoicesChanged)
    Q_PROPERTY(int currentAid READ currentAid NOTIFY currentAidChanged)
    Q_PROPERTY(bool hasFile READ hasFile NOTIFY hasFileChanged)

public:
    explicit ToolVideoBridge(PlayerPort &player, QObject *parent = nullptr);

    PlayerPort *player();
    bool showing() const;
    bool paused() const;
    bool showsPlay() const;
    bool videoLoading() const;
    QString titleText() const;
    QString errorText() const;
    QVariantList audioChoices() const;
    int currentAid() const;
    bool hasFile() const;

    Q_INVOKABLE void openPreview(const QString &file, qint64 atMs, bool exactFrame, int sid,
                                 int aid, bool play, bool forcePause, const QString &title,
                                 const QVariantList &audioChoices);
    Q_INVOKABLE void togglePlayPause();
    Q_INVOKABLE void seekBy(int seconds);
    Q_INVOKABLE void stepFrame(int delta);
    Q_INVOKABLE void selectAudioTrack(int aid);
    Q_INVOKABLE void closePreview();
    Q_INVOKABLE void setVideoState(bool showing, bool paused);

    void release();

signals:
    void showingChanged();
    void pausedChanged();
    void showsPlayChanged();
    void videoLoadingChanged();
    void titleTextChanged();
    void errorTextChanged();
    void audioChoicesChanged();
    void currentAidChanged();
    void hasFileChanged();

protected:
    // The library's answer, which a test replaces with one that throws.
    virtual subcheck_ffi::PlayerCommand previewCommand(const std::string &file, int64_t atMs,
                                                       bool exactFrame, std::optional<uint64_t> sid,
                                                       std::optional<uint64_t> aid, bool play,
                                                       bool forcePause, bool sameFile) const;

private:
    void onReport(const subcheck_ffi::PlayerReport &report);
    void onShows(const std::string &file);
    void onStopped();
    void handleOpenFailure(const subcheck_ffi::PlayerError &error);
    void resetDisplayState();
    void sendPlayback(subcheck_ffi::Playback playback);
    void setShowingInternal(bool showing);
    void setPausedInternal(bool paused);
    void setErrorText(const QString &error);
    void setCurrentAid(int aid);
    void setHasFile(bool hasFile);
    void updateShowsPlay();

    PlayerPort &player_;
    LoadingFlag loading_{std::chrono::milliseconds(500), std::chrono::milliseconds(100)};
    std::string requestedFile_;
    std::string loadedFile_;
    QString titleText_;
    QString errorText_;
    QVariantList audioChoices_;
    int currentAid_ = 0;
    std::optional<int> rollbackAid_;
    bool hasFile_ = false;
    bool showing_ = false;
    bool paused_ = true;
    bool saidShowsPlay_ = true;
};
