// What the window remembers between runs: its size, the place of its frame where the platform lets
// a window place itself; the view it shows, List or One by One; List's widths of its sidebar and
// details panel, the list taking what is left, and One by One's width of its slim list, the details
// panel taking what is left; the popped-out video's size and place, kept apart from the window's;
// what the Settings window chooses, the palette, the size of each part's text and whether the video
// follows the selection; the style the list draws its rows in; and whether the View menu lists the
// episodes without findings last. The frame's place is what is kept and what is restored, so that a
// window comes back to one place however many times it starts.
#pragma once

#include <QFont>
#include <QObject>
#include <QPoint>
#include <QPointer>
#include <QRect>
#include <QRegion>
#include <QSettings>
#include <QSize>
#include <QString>
#include <QTimer>
#include <QUrl>
#include <QVariantList>
#include <QtQml/qqmlregistration.h>

#include <chrono>
#include <map>
#include <memory>
#include <optional>
#include <utility>

class QQuickWindow;
class QScreen;

class WindowSettings : public QObject {
    Q_OBJECT
    QML_ELEMENT
    QML_UNCREATABLE("main.cpp makes the one settings")
    Q_MOC_INCLUDE(<QQuickWindow>)
    // The columns' widths, as last left: the window starts with them. List's sidebar and details
    // panel, and One by One's slim list, each view's own, so that a drag in one leaves the other's.
    Q_PROPERTY(int sidebarWidth READ sidebarWidth NOTIFY columnsChanged)
    Q_PROPERTY(int detailsWidth READ detailsWidth NOTIFY columnsChanged)
    Q_PROPERTY(int listWidth READ listWidth NOTIFY columnsChanged)
    // The palette, by its kept name (words.h): a name no palette has reads as the default's. Each
    // palette's name and words, in the Settings window's order, as {key, label}.
    Q_PROPERTY(QString colours READ colours WRITE setColours NOTIFY coloursChanged)
    Q_PROPERTY(QVariantList colourChoices READ colourChoices CONSTANT)
    // The size of the text, in points, of each part of the window: the menus, toolbar, the buttons
    // under the video, sidebar, status line and dialogs; the findings list with its heading; and
    // the details panel. Unset, each is the platform's. Whole and half points only, from 6 to 24: a
    // size kept outside that, or not a number, reads as the platform's.
    Q_PROPERTY(
        qreal windowTextSize READ windowTextSize WRITE setWindowTextSize NOTIFY textSizesChanged)
    Q_PROPERTY(qreal listTextSize READ listTextSize WRITE setListTextSize NOTIFY textSizesChanged)
    Q_PROPERTY(
        qreal detailsTextSize READ detailsTextSize WRITE setDetailsTextSize NOTIFY textSizesChanged)
    // The least and most of those sizes, in half points, as the Settings window's boxes count them.
    Q_PROPERTY(int leastHalfPoints READ leastHalfPoints CONSTANT)
    Q_PROPERTY(int mostHalfPoints READ mostHalfPoints CONSTANT)
    // Whether the sidebar lists the episodes the check found nothing in after the rest
    // (EpisodeOrder). Off until set: a kept value is on only if it is true.
    Q_PROPERTY(bool noFindingsLast READ noFindingsLast WRITE setNoFindingsLast NOTIFY
                   noFindingsLastChanged)
    // The style the findings list draws its rows in, by its kept name: "compact", "twoLines" or
    // "rich". Two Lines until another is chosen: unset, or a name no style has, reads as it.
    Q_PROPERTY(QString rowStyle READ rowStyle WRITE setRowStyle NOTIFY rowStyleChanged)
    // The view the window shows, by its kept name: "list", three columns, or "oneByOne", the slim
    // list beside the details panel. List until another is chosen: unset, or a name no view has,
    // reads as it.
    Q_PROPERTY(QString layout READ layout WRITE setLayout NOTIFY layoutChanged)
    // Whether the video follows the selection, switching to each row the selection rests on, or
    // stays on the row it was opened for. On until set off: a kept value is off only if it is
    // false.
    Q_PROPERTY(bool videoFollows READ videoFollows WRITE setVideoFollows NOTIFY videoFollowsChanged)
    // The last folder chosen for Check Folder; used to seed the folder picker when it still exists.
    Q_PROPERTY(QString lastScanDir READ lastScanDir WRITE setLastScanDir NOTIFY lastScanDirChanged)
    // Remembered Check Folder dialog LLM and language choices.
    Q_PROPERTY(QString lastScanLlm READ lastScanLlm WRITE setLastScanLlm NOTIFY scanPrefsChanged)
    Q_PROPERTY(
        QString lastScanLangs READ lastScanLangs WRITE setLastScanLangs NOTIFY scanPrefsChanged)
    // Remembered Apply Fixes dialog preferences and last track export directory.
    Q_PROPERTY(
        bool applyKeepBackup READ applyKeepBackup WRITE setApplyKeepBackup NOTIFY applyPrefsChanged)
    Q_PROPERTY(
        bool applyFullCheck READ applyFullCheck WRITE setApplyFullCheck NOTIFY applyPrefsChanged)
    Q_PROPERTY(bool applyKaraoke READ applyKaraoke WRITE setApplyKaraoke NOTIFY applyPrefsChanged)
    Q_PROPERTY(
        QString lastTracksDir READ lastTracksDir WRITE setLastTracksDir NOTIFY lastTracksDirChanged)
    // Remembered tool directories, splitter width, and report window geometry.
    Q_PROPERTY(QString lastToolDir READ lastToolDir WRITE setLastToolDir NOTIFY lastToolDirChanged)
    Q_PROPERTY(QString lastExtractDir READ lastExtractDir WRITE setLastExtractDir NOTIFY
                   lastExtractDirChanged)
    Q_PROPERTY(int reportListWidth READ reportListWidth WRITE setReportListWidth NOTIFY
                   reportListWidthChanged)

public:
    // `store` is where they stick: the app's own settings (appStore), or a test's file. `platform`
    // is the one Qt runs on, as QGuiApplication names it: where it lets no window place itself,
    // only the size sticks. `settle` is how long the window must say nothing more before what it
    // said is kept, long enough for a platform's reports of one maximize to have all landed. The
    // window draws in the kept palette from its first frame.
    WindowSettings(std::unique_ptr<QSettings> store, const QString &platform,
                   std::chrono::milliseconds settle = std::chrono::milliseconds(250),
                   QObject *parent = nullptr);
    // Keeps what the window last said, should it go before that settled.
    ~WindowSettings() override;

protected:
    // Says the text sizes changed when the application's font does.
    bool eventFilter(QObject *watched, QEvent *event) override;

public:
    // Whether a window can place itself on `platform`: not on Wayland, in any of its forms
    // (wayland, wayland-egl), where the compositor places each window.
    static bool places(const QString &platform);

    // The file the window's settings are kept in, as the store finds its own directory: under
    // `configHome`, XDG_CONFIG_HOME, when that is absolute, on every platform, macOS's among them,
    // where one that is set was set on purpose; otherwise under `home`'s .config, which is where
    // Qt keeps them on Linux, and none on macOS (`mac`), which then keeps them in its own
    // preferences. An empty or relative XDG_CONFIG_HOME is ignored, as the XDG spec says: a
    // relative one would resolve against the working directory.
    static std::optional<QString> fileFor(bool mac, const QString &configHome, const QString &home);
    // The app's settings: in fileFor's file for this platform, environment and home, else in the
    // platform's own place for them.
    static std::unique_ptr<QSettings> appStore();

    // Where a frame kept at `place` comes back to, for a window of `size`: `place` itself while the
    // window lies inside `free`, the free areas of the desktop's screens taken together; otherwise
    // moved no further than it takes to lie inside `room`, the free area of the screen it comes
    // back to. A window larger than `room` keeps the frame's top left corner, and so its title bar,
    // in view. `size` leaves the frame out, as its margins are not known before the window shows:
    // a window moved back against `room`'s right or bottom edge can reach past it by its frame.
    static QPoint placeBack(QPoint place, QSize size, const QRect &room, const QRegion &free);

    // Shows `window` at its size from last time, else at its default, no larger than the free area
    // of the screen it opens on unless its least size is; its frame where it was last time
    // (`placeBack`), where the platform lets it and a screen now holds that place or would show
    // part of the window there; maximized if it was. From then on it keeps them as they settle: the
    // size and frame's place a window has when it is neither maximized nor full screen, so that one
    // maximized last time comes back to its own size when it is restored.
    void show(QQuickWindow *window);

    // Shows `video`, the video's window popped out of `main`, at its size from last time, else 960
    // by 540, no larger than the free area of the screen it opens on unless its least size is; its
    // frame where it was last time (`placeBack`), as `show` brings the main window back, else
    // centred on the free area of `main`'s screen; where the platform lets no window place itself,
    // the compositor places it. From then on it keeps its size, and its frame's place where the
    // platform lets it, as they settle, as `show` keeps the main window's, under keys of its own,
    // video/size and video/place; its maximized state is not kept. Only while it is a window of its
    // own: held by another, as the details panel holds it, its size and place are the holder's to
    // give, which a resize of the main window or a column's drag changes, and are none of the
    // pop-out's. Watched from the first call for a window; a later call shows it from what is kept.
    Q_INVOKABLE void showVideo(QQuickWindow *video, QQuickWindow *main);
    // Makes `video`'s native window now on Wayland, and does nothing where windows place
    // themselves. Qt's Wayland window learns its parent only from a change of parent: made inside
    // the container that first holds it, the video's window is never let go of, and the next resize
    // of the popped-out window crashes; made before, every hold and let-go is such a change. It
    // must run before the container first holds the window, and so before the main window first
    // shows.
    Q_INVOKABLE void prepareVideo(QQuickWindow *video);
    // Shows `report`, a non-modal tool window beside `main`, at its size from last time, else the
    // tool's default (960 by 620 for report windows, 800 by 500 for "toolVideo"), centred on
    // `main`'s screen on first show, Wayland-safe via `places()`. Geometry is tracked per `toolKey`
    // ("timing" uses tools/reportSize & tools/reportPlace; "toolVideo" uses tools/videoSize &
    // tools/videoPlace; other keys use tools/<toolKey>ReportSize & tools/<toolKey>ReportPlace).
    // Already-visible windows for the same tool are left untouched.
    Q_INVOKABLE void showReportWindow(QQuickWindow *report, QQuickWindow *main,
                                      const QString &toolKey = QStringLiteral("timing"));

    // Keeps what each window last said, if it has said anything since this last ran, and writes
    // everything kept to the store at once.
    Q_INVOKABLE void keep();
    // Keeps what the popped-out video last said, if it has said anything since it was last kept,
    // and nothing the main window has said, which can be halfway through a maximize: that is kept
    // as it settles, by its own wait. Not written to the file at once: the store writes it at the
    // event loop's next pass, and keep at the run's end.
    Q_INVOKABLE void keepVideo();
    // Keeps what `toolKey`'s report window last said, without flushing other windows.
    Q_INVOKABLE void keepReportWindow(const QString &toolKey = QStringLiteral("timing"));

    int sidebarWidth() const;
    int detailsWidth() const;
    int listWidth() const;
    // List's columns' widths as the person left them.
    Q_INVOKABLE void keepColumns(int sidebar, int details);
    // One by One's slim list's width as the person left it.
    Q_INVOKABLE void keepListWidth(int width);

    QString colours() const;
    // Kept, and drawn with at once; a name no palette has keeps the default.
    void setColours(const QString &key);
    QVariantList colourChoices() const;
    // The palette `by` places on from `key`'s in the Settings window's order, or its first or last:
    // the arrows step through them as through any desktop's radio buttons, and stop at the ends.
    Q_INVOKABLE static QString coloursBeside(const QString &key, int by);

    qreal windowTextSize() const;
    qreal listTextSize() const;
    qreal detailsTextSize() const;
    int leastHalfPoints() const;
    int mostHalfPoints() const;
    // Each kept at once, to the nearest half point from 6 to 24. The platform's size is kept as no
    // size, so that the part follows the platform's again.
    void setWindowTextSize(qreal points);
    void setListTextSize(qreal points);
    void setDetailsTextSize(qreal points);
    // Every part back to the platform's size.
    Q_INVOKABLE void useSystemTextSizes();
    // A size as the Settings window says it, given in half points: "10 pt", "10.5 pt".
    Q_INVOKABLE static QString sizeWords(int halfPoints);
    // The size, given in half points from `from` to `to`, whose words are widest in `font`: a
    // box as wide as one saying it says every size without growing. Each size is measured, as a
    // font's digits need not all be as wide as each other.
    Q_INVOKABLE static int widestSize(const QFont &font, int from, int to);

    bool noFindingsLast() const;
    // Kept at once.
    void setNoFindingsLast(bool on);

    QString rowStyle() const;
    // Kept at once; a name no style has keeps Two Lines.
    void setRowStyle(const QString &name);

    QString layout() const;
    // Kept at once; a name no view has keeps List.
    void setLayout(const QString &name);

    bool videoFollows() const;
    // Kept at once.
    void setVideoFollows(bool on);

    QString lastScanDir() const;
    // Kept at once.
    void setLastScanDir(const QString &dir);
    // `lastScanDir` as a file URL when it is an existing directory, else the home directory URL.
    Q_INVOKABLE QUrl lastScanFolderUrl() const;

    QString lastScanLlm() const;
    void setLastScanLlm(const QString &llm);

    QString lastScanLangs() const;
    void setLastScanLangs(const QString &langs);

    bool applyKeepBackup() const;
    void setApplyKeepBackup(bool on);

    bool applyFullCheck() const;
    void setApplyFullCheck(bool on);

    bool applyKaraoke() const;
    void setApplyKaraoke(bool on);

    QString lastTracksDir() const;
    void setLastTracksDir(const QString &dir);
    // `lastTracksDir` as a file URL when absolute and existing, else `lastScanFolderUrl()`.
    Q_INVOKABLE QUrl lastTracksFolderUrl() const;

    QString lastToolDir() const;
    void setLastToolDir(const QString &dir);
    // `lastToolDir` as a file URL when absolute and existing, else `lastScanFolderUrl()`.
    Q_INVOKABLE QUrl lastToolFolderUrl() const;

    QString lastExtractDir() const;
    void setLastExtractDir(const QString &dir);
    // `lastExtractDir` as a file URL when absolute and existing, else `fallbackFile`'s parent
    // directory when absolute and existing, else `lastToolFolderUrl()`.
    Q_INVOKABLE QUrl lastExtractFolderUrl(const QString &fallbackFile = {}) const;

    int reportListWidth() const;
    void setReportListWidth(int width);

signals:
    void columnsChanged();
    void coloursChanged();
    void textSizesChanged();
    void noFindingsLastChanged();
    void rowStyleChanged();
    void layoutChanged();
    void videoFollowsChanged();
    void lastScanDirChanged();
    void scanPrefsChanged();
    void applyPrefsChanged();
    void lastTracksDirChanged();
    void lastToolDirChanged();
    void lastExtractDirChanged();
    void reportListWidthChanged();

private:
    // The window as it last said it was, read whole at each thing it says: a platform can report a
    // maximize's state and its size in either order, and only their last reading is the window's.
    struct Said {
        QSize size;
        // Its frame's top left corner, read again as the window settles.
        QPoint place;
        bool maximized;
        // Maximized or full screen: its size and place are then the screen's, not its own.
        bool whole;
    };

    // A window whose size and place are kept: its keys, with none for its maximized state where
    // that is not kept; what it last said, until that is kept; the wait for it to settle, its own,
    // so that one window's settling never keeps what another said halfway through a maximize; and
    // the window, once it is watched.
    struct Watch {
        Watch(QString size, QString place, QString maximized);

        const QString sizeKey;
        const QString placeKey;
        const QString maximizedKey;
        std::optional<Said> said;
        QTimer settled;
        QPointer<QQuickWindow> window;
    };

    // Gives `window` the size and frame's place `watch` kept, as `show` says: its size, else
    // `size`, bounded by the free area of the screen it comes back to, or of `screen` where it
    // comes back to none. The size given, and whether the window was placed.
    std::pair<QSize, bool> restore(const Watch &watch, QQuickWindow *window, QSize size,
                                   const QScreen *screen);
    void showAux(Watch &targetWatch, QQuickWindow *target, QSize defaultSize, QQuickWindow *main);
    // Has `watch` hear what `window` says from now on.
    void watch(Watch &watch, QQuickWindow *window);
    void initWatch(Watch &watch);
    Watch &reportWatchFor(const QString &toolKey);
    Watch *findReportWatch(const QString &toolKey) const;
    // Writes what `watch`'s window last said, if anything, to the store.
    void keepSaid(Watch &watch);
    bool setStringKey(const QString &key, const QString &value);

    qreal textSize(const QString &key) const;
    void setTextSize(const QString &key, qreal points);

    std::unique_ptr<QSettings> store;
    bool placed;
    std::chrono::milliseconds settle_;
    Watch mainWatch;
    Watch videoWatch;
    std::map<QString, std::unique_ptr<Watch>> reportWatches_;
};
