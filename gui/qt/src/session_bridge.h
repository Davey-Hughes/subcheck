// The window's review: one session, the thread that reads its events, and what QML shows of it
// and asks of it. Every event is applied on the GUI thread, in the order the session sent it.
#pragma once

#include "detail_view.h"
#include "findings_model.h"
#include "job_words.h"
#include "loading_flag.h"
#include "player_port.h"
#include "sidebar_models.h"
#include "subcheck_ffi.hpp"

#include <QList>
#include <QObject>
#include <QString>
#include <QStringList>
#include <QThread>
#include <QTimer>
#include <QUrl>
#include <QVariantMap>
#include <QtQml/qqmlregistration.h>

#include <chrono>
#include <cstdint>
#include <memory>
#include <mutex>
#include <optional>
#include <ostream>
#include <string>
#include <variant>
#include <vector>

class SessionBridge : public QObject {
    Q_OBJECT
    QML_ELEMENT
    QML_UNCREATABLE("main.cpp makes the one bridge, for the run it was given")
    // The lists QML shows: the findings, the sidebar's reviews, filters and episodes, the last in
    // the order the View menu chose; and the selected finding's details.
    Q_PROPERTY(FindingsModel *findings READ findings CONSTANT)
    Q_PROPERTY(FoldersModel *folders READ folders CONSTANT)
    Q_PROPERTY(FiltersModel *filters READ filters CONSTANT)
    Q_PROPERTY(EpisodeOrder *episodes READ episodes CONSTANT)
    Q_PROPERTY(DetailView *detail READ detail CONSTANT)
    // A finding made up for the Settings window, which draws it as the details panel does, so that
    // a palette is seen on a change before it is chosen.
    Q_PROPERTY(DetailView *sample READ sample CONSTANT)
    // The view's name; its counts; the list's heading (the filter's name and count); the words
    // of the View menu's item that switches between a check and its folders; the status bar
    // (that the window is quitting, else review's message, else nothing); the selected row (-1
    // for none); and what the list says when it shows no row, that the run has no findings or
    // that the filter hides them all, empty while it shows any.
    Q_PROPERTY(QString title READ title NOTIFY summaryChanged)
    Q_PROPERTY(QString counts READ counts NOTIFY summaryChanged)
    Q_PROPERTY(QString heading READ heading NOTIFY summaryChanged)
    Q_PROPERTY(QString switchLabel READ switchLabel NOTIFY summaryChanged)
    Q_PROPERTY(QString statusLine READ statusLine NOTIFY summaryChanged)
    Q_PROPERTY(int selected READ selected NOTIFY summaryChanged)
    Q_PROPERTY(QString emptyWords READ emptyWords NOTIFY summaryChanged)
    // Whether the selected entry opens and closes, as Finding ▸ Show Each Episode does it: a row of
    // several, or one of its members, whose Toggle closes its row; and whether it is open, the row
    // with its members shown, as a member's always is.
    Q_PROPERTY(bool canExpand READ canExpand NOTIFY summaryChanged)
    Q_PROPERTY(bool expanded READ expanded NOTIFY summaryChanged)
    // Whether an edit is open, as review's last change says, and the wording it opened with, which
    // the window's field starts from as editOpened says; and whether the selected entry's wording
    // can be edited, which a timing fix's cannot.
    Q_PROPERTY(bool editing READ editing NOTIFY summaryChanged)
    Q_PROPERTY(QString editWording READ editWording NOTIFY summaryChanged)
    Q_PROPERTY(bool canEdit READ canEdit NOTIFY summaryChanged)
    Q_PROPERTY(bool canPreviewLineBreak READ canPreviewLineBreak NOTIFY lineBreakActionsChanged)
    Q_PROPERTY(QString lineBreakPreviewId READ lineBreakPreviewId NOTIFY lineBreakActionsChanged)
    Q_PROPERTY(QStringList lineBreakSourceRows READ lineBreakSourceRows NOTIFY summaryChanged)
    Q_PROPERTY(QStringList lineBreakResultRows READ lineBreakResultRows NOTIFY summaryChanged)
    Q_PROPERTY(QString lineBreakCoverage READ lineBreakCoverage NOTIFY summaryChanged)
    // Whether the selected entry has a subtitle line to copy, as canCopyAt says.
    Q_PROPERTY(bool canCopy READ canCopy NOTIFY summaryChanged)
    // The episode selected (the first as a view opens, then the one last clicked) and what the
    // check and apply said of it; empty but while it is the selected finding's or its row's, or one
    // the check found nothing in, clicked, until its view ends, as showingEpisode says.
    Q_PROPERTY(QString episodeName READ episodeName NOTIFY summaryChanged)
    Q_PROPERTY(QStringList episodeLog READ episodeLog NOTIFY summaryChanged)
    // Whether that episode is one the check found nothing in, clicked: the details panel shows its
    // log alone, and the keys that act on the finding review still has selected wait. The view
    // changes only with review's answer to the action that changes it, the first change or answer
    // alone (an `Event::Answered`) whose count reaches that action's and that no save follows: an
    // undo's is the change that carries its message, with the row it took back selected. A click
    // on a greyed episode shows it, unless review was asking as it took the click; a select, a
    // move, Next or Previous Episode, an undo or a click on an episode with findings, at the answer
    // to the last of its two actions, ends it, each of which can leave review's selection where it
    // is; so does a Play/Pause press, with the video open and no other answer that changes the view
    // awaited, whose answer has the video's row selected, the row review goes back to on that press
    // where it can. Any other change that selects another finding ends it too, unless it answers an
    // action sent before the last greyed click; so does one with another file selected while no
    // answer that changes the view is awaited.
    Q_PROPERTY(bool showingEpisode READ showingEpisode NOTIFY summaryChanged)
    Q_PROPERTY(QString fatal READ fatal NOTIFY fatalChanged)
    // The player, which the video pane is the mpv of; and whether the video shows that it
    // loads: once Show in Video's wait, on review's check of its file and then on the player's
    // Open, has lasted a moment, until a moment after it ends.
    Q_PROPERTY(PlayerPort *player READ player CONSTANT)
    Q_PROPERTY(bool videoLoading READ videoLoading NOTIFY videoLoadingChanged)
    // Whether Show in Video waits, as waitingForVideo says, from the moment it does, with none of
    // the arc's delay; and while it does, whether the video will land playing: playing if review
    // holds a Space for it while its file's check waits, and so on until the player has the Open
    // that follows the check, or if the Opens the player still runs leave mpv playing, as that Open
    // reads mpv after them; then as the player says (PlayerPort::landsPlaying). showsPlay says
    // from these what a click does to how the video lands.
    Q_PROPERTY(bool videoWaits READ videoWaits NOTIFY videoWaitsChanged)
    Q_PROPERTY(bool opensPlaying READ opensPlaying NOTIFY opensPlayingChanged)
    // Whether the video is paused, or shows nothing that could play, as the window has it from
    // mpv: true until set. And Play/Pause's word, which the button shows and a press tells review:
    // Play while the video is paused, but for an open under way that will land playing, which a
    // click lands paused. With the video left where it is (following off), review decides by the
    // word whether a press opens the selected row's moment: the word is what the person pressed,
    // where what review last heard of mpv can be older.
    Q_PROPERTY(bool videoPaused READ videoPaused WRITE setVideoPaused NOTIFY videoPausedChanged)
    Q_PROPERTY(bool showsPlay READ showsPlay NOTIFY showsPlayChanged)
    // Whether Play/Pause acts. On a greyed episode's view, as showingEpisode says, a press would
    // open a finding not in view, as Show in Video would, so it waits there unless a video of
    // review's is open, which it pauses and plays.
    Q_PROPERTY(bool canPlayPause READ canPlayPause NOTIFY summaryChanged)
    // The name the episodes list gives the file of an Open that the player last said shows, which
    // the popped-out video's title says: empty before the first shows, from a Close's hand-over
    // until an Open handed over after it shows, and should the list not name the file, as it names
    // every file an Open can come from, a finding of the view.
    Q_PROPERTY(QString videoLabel READ videoLabel NOTIFY videoLabelChanged)
    // Whether the video follows the selection, as Settings chooses for both views: on until set.
    // The rules are review's, which is told the setting as it starts and at each change: while a
    // video is open, review asks to be woken once the selection has rested on another entry, or at
    // once as following is turned on with the video on another entry than the selected one, and
    // the bridge wakes it then (wakeReview).
    Q_PROPERTY(bool following READ following WRITE setFollowing NOTIFY followingChanged)
    // Open confirmation question in the window's words; questionId stays unchanged while live
    // Question::Quit progress updates in place, and bumps when a question opens or changes kind.
    Q_PROPERTY(QString questionKind READ questionKind NOTIFY questionChanged)
    Q_PROPERTY(int questionId READ questionId NOTIFY questionChanged)
    Q_PROPERTY(QString questionTitle READ questionTitle NOTIFY questionChanged)
    Q_PROPERTY(QString questionHeading READ questionHeading NOTIFY questionChanged)
    Q_PROPERTY(QString questionBody READ questionBody NOTIFY questionChanged)
    Q_PROPERTY(QString questionAcceptLabel READ questionAcceptLabel NOTIFY questionChanged)
    Q_PROPERTY(QString questionCancelLabel READ questionCancelLabel NOTIFY questionChanged)
    Q_PROPERTY(bool questionCanPreview READ questionCanPreview NOTIFY questionChanged)
    // Running or completed job status and command eligibility.
    Q_PROPERTY(bool hasReview READ hasReview NOTIFY summaryChanged)
    Q_PROPERTY(bool canStartScan READ canStartScan NOTIFY summaryChanged)
    Q_PROPERTY(bool jobRunning READ jobRunning NOTIFY summaryChanged)
    Q_PROPERTY(bool jobApplying READ jobApplying NOTIFY summaryChanged)
    Q_PROPERTY(bool jobMutatingApply READ jobMutatingApply NOTIFY summaryChanged)
    Q_PROPERTY(bool jobPreparing READ jobPreparing NOTIFY summaryChanged)
    Q_PROPERTY(bool jobCancelling READ jobCancelling NOTIFY summaryChanged)
    Q_PROPERTY(bool jobProgressIndeterminate READ jobProgressIndeterminate NOTIFY summaryChanged)
    Q_PROPERTY(double jobProgressValue READ jobProgressValue NOTIFY summaryChanged)
    Q_PROPERTY(QString jobText READ jobText NOTIFY summaryChanged)
    Q_PROPERTY(QStringList spentLines READ spentLines NOTIFY summaryChanged)
    Q_PROPERTY(QString toolbarSubtitle READ toolbarSubtitle NOTIFY summaryChanged)
    Q_PROPERTY(bool canRecheck READ canRecheck NOTIFY summaryChanged)
    Q_PROPERTY(bool canApply READ canApply NOTIFY summaryChanged)
    Q_PROPERTY(bool canOpenApply READ canOpenApply NOTIFY summaryChanged)
    Q_PROPERTY(int applyFixesCount READ applyFixesCount NOTIFY summaryChanged)
    Q_PROPERTY(int applyFilesCount READ applyFilesCount NOTIFY summaryChanged)
    Q_PROPERTY(int applyAlreadyCount READ applyAlreadyCount NOTIFY summaryChanged)
    Q_PROPERTY(QStringList applyCommands READ applyCommands NOTIFY summaryChanged)
    Q_PROPERTY(QString applyCheckHint READ applyCheckHint NOTIFY summaryChanged)
    // Keyed row context menu state, evaluated against the clicked entry across async splices.
    Q_PROPERTY(bool rowMenuValid READ rowMenuValid NOTIFY rowMenuChanged)
    Q_PROPERTY(bool rowMenuCanDecide READ rowMenuCanDecide NOTIFY rowMenuChanged)
    Q_PROPERTY(bool rowMenuCanEdit READ rowMenuCanEdit NOTIFY rowMenuChanged)
    Q_PROPERTY(bool rowMenuCanExpand READ rowMenuCanExpand NOTIFY rowMenuChanged)
    Q_PROPERTY(bool rowMenuExpanded READ rowMenuExpanded NOTIFY rowMenuChanged)
    Q_PROPERTY(bool rowMenuCanCopy READ rowMenuCanCopy NOTIFY rowMenuChanged)
    Q_PROPERTY(bool rowMenuCanRecheck READ rowMenuCanRecheck NOTIFY rowMenuChanged)

public:
    // `selector` is `subcheck review`'s: a run, or paths. `player` runs review's player commands,
    // and stops when review ends. The end's text goes to `out` and `err`, as the terminal's does
    // to stdout and stderr. `wait` is how long a quit gives review to end before the session is
    // closed, and the window ends anyway.
    SessionBridge(std::vector<std::string> selector, PlayerPort &player, std::ostream &out,
                  std::ostream &err, std::chrono::milliseconds wait, QObject *parent = nullptr);
    // Lets go of the session as every way out does, should the bridge go first.
    ~SessionBridge() override;

    // Opens the session and starts reading its events. Apart from the constructor, so that what
    // shows the first event is connected before it can come.
    void start();
    // What went wrong as the window started, which a fatal end's dialog says after its own error:
    // an app the Finder started has no stderr anyone reads, and the cause of the end may be this.
    // Not said on `err` again, where main has said it.
    void setLaunchNote(const QString &note);

    FindingsModel *findings();
    FoldersModel *folders();
    FiltersModel *filters();
    EpisodeOrder *episodes();
    DetailView *detail();
    DetailView *sample();
    PlayerPort *player();
    QString title() const;
    QString counts() const;
    QString heading() const;
    QString switchLabel() const;
    QString statusLine() const;
    int selected() const;
    QString emptyWords() const;
    bool canExpand() const;
    bool expanded() const;
    bool editing() const;
    QString editWording() const;
    bool canEdit() const;
    bool canPreviewLineBreak() const;
    QString lineBreakPreviewId() const;
    QStringList lineBreakSourceRows() const;
    QStringList lineBreakResultRows() const;
    QString lineBreakCoverage() const;
    bool canCopy() const;
    QString episodeName() const;
    QStringList episodeLog() const;
    bool showingEpisode() const;
    QString fatal() const;
    bool videoLoading() const;
    bool videoWaits() const;
    bool opensPlaying() const;
    bool videoPaused() const;
    void setVideoPaused(bool paused);
    bool showsPlay() const;
    bool canPlayPause() const;
    QString videoLabel() const;
    bool following() const;
    void setFollowing(bool on);
    QString questionKind() const;
    int questionId() const;
    QString questionTitle() const;
    QString questionHeading() const;
    QString questionBody() const;
    QString questionAcceptLabel() const;
    QString questionCancelLabel() const;
    bool questionCanPreview() const;
    bool jobRunning() const;
    bool hasReview() const;
    bool canStartScan() const;
    bool jobApplying() const;
    bool jobMutatingApply() const;
    bool jobPreparing() const;
    bool jobCancelling() const;
    bool jobProgressIndeterminate() const;
    double jobProgressValue() const;
    QString jobText() const;
    QStringList spentLines() const;
    QString toolbarSubtitle() const;
    bool canRecheck() const;
    bool canApply() const;
    bool canOpenApply() const;
    int applyFixesCount() const;
    int applyFilesCount() const;
    int applyAlreadyCount() const;
    QStringList applyCommands() const;
    QString applyCheckHint() const;
    bool rowMenuValid() const;
    bool rowMenuCanDecide() const;
    bool rowMenuCanEdit() const;
    bool rowMenuCanExpand() const;
    bool rowMenuExpanded() const;
    bool rowMenuCanCopy() const;
    bool rowMenuCanRecheck() const;

    // What the window's menus, keys, buttons and clicks ask of review, each one action but where
    // it says otherwise. The entry at `row`, as a click selects it.
    Q_INVOKABLE void select(int row);
    // The entry `by` places on from the selected one, as review holds it, or the list's first or
    // last: at an end, the entry already selected, which lets a message go.
    Q_INVOKABLE void move(int by);
    Q_INVOKABLE void toggle();
    // The row at `row` opened or closed, as a click on its triangle asks, atomically by key so an
    // open question neither moves selection nor toggles another row.
    Q_INVOKABLE void toggleRow(int row);
    Q_INVOKABLE void accept();
    Q_INVOKABLE void reject();
    Q_INVOKABLE void clear();
    Q_INVOKABLE void undo();
    // The selected entry's wording opened for editing; the edit saved with `wording`, which accepts
    // its findings with it, or refused, should it be empty; and the edit let go.
    Q_INVOKABLE void edit();
    Q_INVOKABLE void reword(const QString &wording);
    Q_INVOKABLE void cancelEdit();
    Q_INVOKABLE void previewLineBreak();
    Q_INVOKABLE void useLineBreak(const QString &preview);
    Q_INVOKABLE void cancelLineBreak(const QString &preview);
    Q_INVOKABLE void recheckCurrent();
    Q_INVOKABLE void recheckEpisode(int row);
    Q_INVOKABLE void recheckPath(const QString &path);
    Q_INVOKABLE void applyFixes();
    Q_INVOKABLE void runApply(const QString &targetKind, const QString &targetPath,
                              const QString &mode, bool keepBackup, bool fullCheck,
                              const QString &tracksDir, bool karaoke);
    Q_INVOKABLE void previewFixes(bool karaoke = false);
    Q_INVOKABLE void copyText(const QString &text);
    // Reads `config.toml` via core: `entries`, `defaultLlm`, `presets`, `configError`,
    // `asrConfigured`, and `asrEnabled`.
    Q_INVOKABLE QVariantMap loadScanConfig() const;
    // Splits `langsText` on commas/whitespace and dispatches `Action::StartScan` to core.
    Q_INVOKABLE void startScan(const QStringList &paths, const QString &llm,
                               const QString &langsText, bool force, bool asrEnabled = false,
                               bool asrOnly = false);
    Q_INVOKABLE QString urlToLocalPath(const QUrl &url) const;
    Q_INVOKABLE QUrl localPathToUrl(const QString &path) const;
    Q_INVOKABLE QStringList urlsToLocalPaths(const QList<QUrl> &urls) const;
    // Keeps existing directories and `.mkv` files (case-insensitive), normalized and deduplicated
    // in drop order.
    Q_INVOKABLE QStringList filterDroppableScanPaths(const QList<QUrl> &urls) const;
    // Returns `path` itself when it is an existing directory, its parent when it is an existing
    // file, or empty otherwise.
    Q_INVOKABLE QString scanDirForPath(const QString &path) const;
    // Active paths for the open review view (folder/file paths in paths views, else the view's
    // episode paths); empty when no review is open.
    Q_INVOKABLE QStringList currentReviewPaths() const;
    // Path of the active marked episode when a review is open; empty otherwise.
    Q_INVOKABLE QString currentEpisodePath() const;
    Q_INVOKABLE void cancelJob();
    Q_INVOKABLE void answerQuestion(bool yes);
    Q_INVOKABLE void previewFromApplyQuestion();
    Q_INVOKABLE void openRowMenu(int row);
    Q_INVOKABLE void closeRowMenu();
    Q_INVOKABLE void rowMenuAccept();
    Q_INVOKABLE void rowMenuReject();
    Q_INVOKABLE void rowMenuEdit();
    Q_INVOKABLE void rowMenuClear();
    Q_INVOKABLE void rowMenuPlay();
    Q_INVOKABLE void rowMenuToggle();
    Q_INVOKABLE void rowMenuCopy();
    Q_INVOKABLE void rowMenuShowInFolder();
    Q_INVOKABLE void rowMenuRecheck();
    // Whether the entry at `row` has a subtitle line to copy: only an LLM typo finding does;
    // timing and ASR retime findings describe a whole track rather than a single line. That line
    // to the clipboard, as its file has it; and the entry's file shown in the file manager. Each
    // takes the row it is given, which from the right-click menu is the row clicked, whose Select
    // review may not have answered yet; neither asks review anything.
    Q_INVOKABLE bool canCopyAt(int row) const;
    Q_INVOKABLE void copyLine(int row);
    Q_INVOKABLE void showInFolder(int row);
    // Searches the currently shown entries in review (`Action::Find`); emits `findMissed` once
    // `summary.last_find` advances. Empty/whitespace queries do nothing.
    Q_INVOKABLE void findNext(const QString &words, bool back);
    // The selected entry's moment in the video pane, after which the video follows the selection as
    // following says, until it is closed; closing it; and the video's own. Play/Pause sends nothing
    // while it waits, as canPlayPause says, and tells review the word it shows (showsPlay) and
    // whether it may open a finding: not on a greyed episode's view, whose finding is not in view.
    // There, the video open, the view ends should review's answer select the video's row, as
    // showingEpisode says.
    Q_INVOKABLE void play();
    Q_INVOKABLE void playRetimeCue(int cueIndex);
    Q_INVOKABLE void toggleRetimeSkip(int cueIndex);
    Q_INVOKABLE void closePlayer();
    Q_INVOKABLE void pause();
    Q_INVOKABLE void seek(int seconds);
    Q_INVOKABLE void nextFrame();
    Q_INVOKABLE void previousFrame();
    // The filter at `row` of the sidebar's list; the one after the filter shown, the first after
    // the last, so that one key steps through them in the sidebar's order.
    Q_INVOKABLE void setFilter(int row);
    Q_INVOKABLE void cycleFilter();
    // The first finding of the episode after or before the selected finding's, as review steps
    // through them; each ends a greyed episode's view, as showingEpisode says.
    Q_INVOKABLE void nextEpisode();
    Q_INVOKABLE void previousEpisode();
    // Between a check's view and its folders'.
    Q_INVOKABLE void switchView();
    // The sidebar's review at `row`.
    Q_INVOKABLE void openFolder(int row);
    // The sidebar's episode at `row` of its list as shown, whichever order that is in: the file
    // selected, which review gives the logs of, then its first finding. Nothing is sent as the
    // selection later moves into another episode: a `SelectFile` then would let review's message,
    // or an open question, go. An episode the check found nothing in has no finding to go to, and
    // review would say so on the status bar, so its file alone is selected: what the check said of
    // it shows alone, from review's answer, while review keeps the finding selected, until its view
    // ends, as showingEpisode says. Under a question, as review's answer tells, review only lets
    // the question go, and the view stays as it was.
    Q_INVOKABLE void openEpisode(int row);
    void playback(subcheck_ffi::Playback playback);
    // Any of review's actions, counted: review's change or answer alone (an `Event::Answered`) that
    // carries the count answers it. After the session is let go of, it goes nowhere. Virtual, so
    // that a test can see each action the window sends.
    virtual void send(subcheck_ffi::Action action);
    // Asks review to end, stopping a job under way, and says so on the status bar until it has.
    // If it has not within the bridge's wait, the session is closed and the window ends anyway,
    // with status 1: what the last decisions came to is unknown.
    Q_INVOKABLE void quit();
    // The fatal end's dialog has closed.
    Q_INVOKABLE void dismiss();
    // Everything drawn in the palette's colours, drawn again in the one now chosen: the rows, the
    // details and the sample. Nothing else changes, so the selection and every scroll stay.
    Q_INVOKABLE void recolour();
    // `sequence` in platform-native display form, honoring KeyNames on non-macOS platforms and
    // native macOS symbols.
    Q_INVOKABLE QString nativeShortcut(const QString &sequence) const;

    // What a timer waits from `now`, on the clock review reads, until `at`, in whole ms since the
    // Unix epoch: none once `at` has passed, and at most what a timer can wait, as a clock set back
    // can put `at` far off. Part of a ms left counts as a whole one: review takes a Wake that comes
    // before its time as nothing, and none goes again for that time (wokeFor). Public for its test.
    static int msUntil(int64_t at, std::chrono::system_clock::time_point now);

signals:
    // An event the pump read, for the GUI thread.
    void eventArrived(const subcheck_ffi::Event &event);
    void summaryChanged();
    void lineBreakActionsChanged();
    // The details have come to show something else (`detailsOf`), and go to their top. A finding is
    // the same one refreshed or checked again, and as the selection goes from a row to the member
    // whose finding it shows; a filter or an earlier episode's finding can change which one that
    // is. One that comes to show while a wording is being written, whose field is to stay in view,
    // is said once the edit ends.
    void detailsMoved();
    // An edit opened: review's change has one, and the change before had none. Not at a change
    // whose edit's entry has another key, as a re-check gives it when it renames the entry: that is
    // the same edit, whose typed words must stay.
    void editOpened();
    // Review has answered the last Edit sent: at the first change or answer alone (an
    // `Event::Answered`) whose count reaches it, after the editOpened that change may bring. With
    // no edit open then, review opened none: it took the Edit while it asked, say, which only let
    // the question go.
    void editAnswered();
    // What the check said of an episode with no findings shows, for a click on it: the details
    // panel scrolls to it, as the panel can be scrolled down the finding it takes the place of.
    void episodeShown();
    void fatalChanged();
    void videoLoadingChanged();
    void videoWaitsChanged();
    void opensPlayingChanged();
    void videoPausedChanged();
    void showsPlayChanged();
    void videoLabelChanged();
    void followingChanged();
    void questionChanged();
    void rowMenuChanged();
    void findMissed(bool missed);
    // The window is done, and the process exits with `status`.
    void finished(int status);

protected:
    // Closes the session: a call that throws only on a Rust panic, which no test can make a real
    // session's close do, so a test's bridge throws its own. The destructor's close is always
    // this one, as a destructor calls no override.
    virtual void closeSession(subcheck_ffi::Session &session);

    // Shows `file` in the platform's file manager, or else opens its folder (reveal.h). Virtual, so
    // that a test sees each file the window asks to show, and no test asks a real file manager.
    virtual void reveal(const QString &file);

    // Whether a scheduled Wake timer is still pending, an action sent to review has yet to be
    // answered, or review is still saving to the store.
    bool reviewBusy() const;

    // The actions sent to review, which review's count reaches once it has taken them all. Here, so
    // that a test that holds actions back from review, to stand in for its answers, counts them.
    uint64_t asked = 0;

private:
    // What the pump hands on, which it holds with the bridge: a pump let go of, after a close that
    // threw, reaches nothing of a bridge that has let go of it. `end` is the stream's last event,
    // when it is an end: close's own, or review's should it come first.
    struct Relay {
        std::mutex lock;
        SessionBridge *to = nullptr;
        std::optional<subcheck_ffi::Event::kEnded> end;
    };

    // What an action does to a greyed episode's view once review has taken it: at the first change
    // or answer alone (an `Event::Answered`) whose count reaches `at` and that no save follows,
    // the episode at `path` shows, or with none the view ends. `toVideoRow`: a Play/Pause press's
    // on the greyed view, which ends it at its answer only when review then has the video's row
    // selected (summary.video_row set and equal to summary.selected); otherwise the change is
    // dropped, and that answer settles the view as with none awaited.
    struct ViewChange {
        uint64_t at;
        std::optional<std::string> path;
        bool toVideoRow = false;
    };

    // What a greyed click puts aside until review answers it: the count of the click whose view
    // shows, and the change then awaited, both put back should review take the click while it
    // asks; and whether a change meanwhile that answers an action sent after that view's click
    // selected another finding, which would have ended the view but for the click.
    struct BeforeClick {
        uint64_t lastClick;
        std::optional<ViewChange> viewChange;
        bool moved = false;
    };

    // A selection-based rowMenu action queued until the menu's opening Select is answered.
    struct PendingMenuAction {
        uint64_t at;
        subcheck_ffi::EntryKey key;
        subcheck_ffi::Action action;
    };

    // A greyed episode's view: the episode, and what the check and apply said of it as review last
    // sent them for its file. Held, so that the view still shows them in a change whose file is
    // already another's, as review's answer to the first of a click's two actions has it.
    struct QuietView {
        std::string path;
        subcheck_ffi::FileLogs logs;
    };

    // An episode's logs held across `SelectFile`'s answer while awaiting `ShowFileFindings` so
    // the log and sidebar highlight do not flicker away before the clicked episode's finding shows.
    struct HeldEpisode {
        std::string path;
        subcheck_ffi::FileLogs logs;
    };

    // What review's answer did to a greyed episode's view: whether it changed what the window
    // shows, and whether a click's episode now shows, to be scrolled to.
    struct Settled {
        bool changed;
        bool shown;
    };

    void apply(const subcheck_ffi::Event &event);
    void changed(const subcheck_ffi::Event::kChanged &change);
    // Review's answer alone, to an action that changed nothing it shows: nothing is said or drawn
    // again, but for what the answer does to a greyed episode's view, and editAnswered should it
    // answer an Edit.
    void answered(uint64_t count);
    // Whether review's count now reaches the last Edit sent, which is then no longer awaited.
    bool answersEdit();
    // Brings a greyed episode's view up to review's summary, whose count says which actions review
    // has taken and whose `saving` that a save's answer is still to come: `moved`, whether its
    // change selected another entry; `asking`, whether review asked as it took the action the
    // change answers.
    Settled settleView(bool moved, bool asking);
    // Shows the episode at `path`, or with none ends the view, as review's answer to the action
    // that names it has it: the episode only while review has `file`, its file, selected. Whether a
    // click's episode now shows.
    bool showView(const std::optional<std::string> &path, const std::optional<std::string> &file);
    // The path of the episode highlighted in the sidebar, shared by markEpisode, recheckCurrent,
    // and currentEpisodePath.
    std::string activeEpisodePath() const;
    // Marks in the sidebar the episode the details panel shows.
    void markEpisode();
    // Says detailsMoved when it is due, after the summaryChanged that brings what they show.
    void settleDetails();
    // Updates cached question words and `currentQuestionId`; returns true when properties changed.
    bool updateQuestion(const subcheck_ffi::Question *question, bool forceNewId);
    const subcheck_ffi::EntryView *menuEntry() const;
    void sendMenuAction(subcheck_ffi::Action action);
    void triggerMenuAction(subcheck_ffi::Action action);
    void settleMenuAction(bool asking);
    // Whether a greyed episode's view shows: one is held, its episode is still in the list, and
    // review has that episode's file selected, or any file while an answer that changes the view is
    // awaited, as between the two answers to a click on an episode with findings. Then the details
    // panel shows what the check said of it.
    bool showsQuietEpisode() const;
    // Whether a previous episode's log is held across `SelectFile`'s answer while awaiting
    // `ShowFileFindings` for a non-quiet episode click.
    bool showsHeldEpisode() const;
    // The live episode label matching `selectedFile()` and `details`, ignoring quiet/held state.
    QString liveEpisodeName() const;
    bool lineBreakFindingVisible() const;
    // The path of review's selected file; none while it has none.
    std::optional<std::string> selectedFile() const;
    // Ends what a click on an episode with no findings shows, with review's answer to the action
    // just sent, for each ask showingEpisode names but the Play/Pause press, whose end pause() sets
    // to the video's row, and only with no other awaited: said before the answer, the finding
    // review still had selected would show first, for as long as review took to answer. It takes
    // the place of a click still to be answered, which the ask came after. Whatever the bridge last
    // heard of a question: under one, review only lets it go and keeps the finding selected, which
    // then shows.
    void leaveQuietEpisode();
    // Whether Show in Video waits: on review's check of its file, or on the player's Open from
    // review's change that says it follows, as the change that ends the check does, until the
    // player is handed that Open, both while review is held; and on the player's Open from when the
    // player has it.
    // The flag takes these as one wait from the press, so that the arc ends neither at the
    // hand-over from the check to the Open nor at a change review sends while the Open runs, whose
    // summary has no check waiting and no Open to follow.
    bool waitingForVideo() const;
    // The arc's flag, and what videoWaits, opensPlaying and showsPlay say, brought up to review's
    // summary, the player's state and the video's pause, each said should it have changed.
    void noteWait();
    // The player's command from review, handed to the port; an Open uses up `openFollows`, and a
    // Close leaves the video nameless until the next Open.
    void handOver(const subcheck_ffi::PlayerCommand &command);
    // The video's name, as videoLabel says, said if it changes.
    void nameVideo(const QString &name);
    // The wake timer set for what is left until the time review's summary asks to be woken, on the
    // clock review reads, or stopped when it asks for none or for the time a Wake has gone for.
    void setWake();
    // At the wake timer's end: review's Wake, once the clock has reached that time, else the timer
    // set again for the rest. None while a greyed episode's log shows in the finding's place, as
    // the follow would open a finding not in view, which Show in Video waits there for too: the
    // view's end sets the timer again. None once the window is quitting, with nothing left to show
    // the video in.
    void wakeReview();
    void ended(const subcheck_ffi::Event::kEnded &end);
    template <typename Call> void guarded(Call call);
    void report(subcheck_ffi::PlayerReport report);
    void fail(const std::string &why);
    void giveUp();
    std::optional<subcheck_ffi::Event::kEnded> letGo();
    void say(const subcheck_ffi::Event::kEnded &end);
    void finish(int status);

    std::vector<std::string> selector;
    PlayerPort &port;
    std::ostream &out;
    std::ostream &err;
    FindingsModel list;
    FoldersModel reviews;
    FiltersModel shows;
    // Review's episodes, in its order, which every index it sends counts in; and the sidebar's list
    // of them.
    EpisodesModel files;
    EpisodeOrder order{&files};
    DetailView details;
    DetailView example;
    std::optional<subcheck_ffi::FileLogs> logs;
    std::shared_ptr<subcheck_ffi::Session> session;
    std::shared_ptr<Relay> relay;
    std::unique_ptr<QThread> pump;
    QTimer quitWait;
    // A wait quicker than the first moment shows no animation; once one shows, two back to back,
    // the next started before the hide moment after the first is up, show as one, as an Open and
    // the next do. Review's check of a file and the Open it sends as the check ends come to it as
    // one wait (waitingForVideo).
    LoadingFlag loading{std::chrono::milliseconds(500), std::chrono::milliseconds(100)};
    // What videoWaitsChanged, opensPlayingChanged and showsPlayChanged last said.
    bool saidWaits = false;
    bool saidOpensPlaying = false;
    bool saidShowsPlay = true;
    // Whether the video is paused, or shows nothing that could play (videoPaused).
    bool videoIsPaused = true;
    // The Space review last held while it waited on a file's check (summary.held then), which the
    // Open said to follow the check carries as its play: opensPlaying reads it until the player
    // has that Open, as the change that ends the check says no Space is held. An Open's hand-over
    // clears it, and so does a change with neither a check waiting nor an Open to follow: no Open
    // is coming that would carry it.
    bool heldForOpen = false;
    subcheck_ffi::Summary summary{};
    // Whether an Open is still to come that review's last change said follows: the change sets it
    // and the Open clears it, as review's next change is not to be waited on to say it has come.
    bool openFollows = false;
    std::optional<subcheck_ffi::EntryKey> selectedEntry;
    // What the details were last said to show (detailsMoved): the finding of a number
    // (`Summary.finding`), or the log alone of the episode at a path, whatever finding is behind
    // it.
    using DetailsOf = std::variant<uint64_t, std::string>;
    DetailsOf detailsOf;
    // The greyed episode's view that shows, until it ends, as showingEpisode says.
    std::optional<QuietView> quiet;
    // Previous episode held across `SelectFile` while awaiting `ShowFileFindings` at
    // `episodeSwitchUntil`.
    std::optional<HeldEpisode> heldEpisode;
    std::optional<uint64_t> episodeSwitchUntil;
    // The last action's change to that view, until review has taken it: one at a time, as the last
    // action that changes the view decides it.
    std::optional<ViewChange> viewChange;
    // The count at the last click on an episode with no findings: a change that answers an action
    // sent before it can select another finding without ending that click's view.
    uint64_t lastClick = 0;
    // What the last greyed click put aside, until review answers it.
    std::optional<BeforeClick> beforeClick;
    // The count of the last Edit sent, until review answers it (editAnswered).
    std::optional<uint64_t> editAt;
    QuestionWords currentQuestion{};
    int currentQuestionId = 0;
    uint64_t lastFindSeq = 0;
    std::optional<uint64_t> quitAskAt;
    std::optional<uint64_t> stopQuitAt;
    std::optional<subcheck_ffi::EntryKey> menuKey;
    uint64_t menuSelectAt = 0;
    std::optional<PendingMenuAction> pendingMenu;
    // The name of the file the player last said shows, as videoLabel says; and whether a Close has
    // been handed over since the last Open, which leaves the video nameless whatever shows.
    QString videoName;
    bool videoClosed = false;
    // Whether the video follows the selection (following).
    bool follows = true;
    // Single-shot, set at each change from the time review asks to be woken (setWake).
    QTimer wake;
    // The time the last Wake went for. Review may send a change that asks for it again before it
    // has taken that Wake, and a second Wake for one rest would open nothing. Sending none again
    // for that time leans on review giving a new time whenever it took a Wake as nothing under an
    // edit or a question (core's settle): if that changed, a held follow would never come. A clock
    // set back between the bridge's read and review's makes review take the Wake as early, and
    // leaves the follow waiting for the next input.
    std::optional<int64_t> wokeFor;
    bool opened = false;
    bool quitting = false;
    bool done = false;
    QString fatalText;
    QString launchNote;
};
