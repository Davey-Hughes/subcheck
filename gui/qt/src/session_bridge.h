// The window's review: one session, the thread that reads its events, and what QML shows of it
// and asks of it. Every event is applied on the GUI thread, in the order the session sent it.
#pragma once

#include "detail_view.h"
#include "findings_model.h"
#include "loading_flag.h"
#include "player_port.h"
#include "sidebar_models.h"
#include "subcheck_ffi.hpp"

#include <QObject>
#include <QString>
#include <QStringList>
#include <QThread>
#include <QTimer>
#include <QtQml/qqmlregistration.h>

#include <chrono>
#include <cstdint>
#include <memory>
#include <mutex>
#include <optional>
#include <ostream>
#include <string>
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

    // What the window's menus, keys, buttons and clicks ask of review, each one action but where
    // it says otherwise. The entry at `row`, as a click selects it.
    Q_INVOKABLE void select(int row);
    // The entry `by` places on from the selected one, as review holds it, or the list's first or
    // last: at an end, the entry already selected, which lets a message go.
    Q_INVOKABLE void move(int by);
    Q_INVOKABLE void toggle();
    // The row at `row` opened or closed, as a click on its triangle asks: selected first, so that
    // the Toggle is that row's whichever was selected, and a greyed episode's view ends as a click
    // on the row ends it. Nothing outside the list, where the Toggle would be another row's.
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
    // Whether the entry at `row` has a subtitle line to copy: one in the list, but a timing fix's,
    // whose words are what the timing check found of its track, not a line. That line to the
    // clipboard, as its file has it; and the entry's file shown in the file manager. Each takes the
    // row it is given, which from the right-click menu is the row clicked, whose Select review may
    // not have answered yet; neither asks review anything.
    Q_INVOKABLE bool canCopyAt(int row) const;
    Q_INVOKABLE void copyLine(int row);
    Q_INVOKABLE void showInFolder(int row);
    // The row after the selected one that holds `words`, or before it with `back`, round past
    // either end (FindingsModel::find), selected as a click selects it; false, with nothing sent,
    // when no row holds them. The selected one, or the last find's until review answers it, as
    // findFrom says.
    Q_INVOKABLE bool findNext(const QString &words, bool back);
    // The selected entry's moment in the video pane, after which the video follows the selection as
    // following says, until it is closed; closing it; and the video's own. Play/Pause sends nothing
    // while it waits, as canPlayPause says, and tells review the word it shows (showsPlay) and
    // whether it may open a finding: not on a greyed episode's view, whose finding is not in view.
    // There, the video open, the view ends should review's answer select the video's row, as
    // showingEpisode says.
    Q_INVOKABLE void play();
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

signals:
    // An event the pump read, for the GUI thread.
    void eventArrived(const subcheck_ffi::Event &event);
    void summaryChanged();
    void lineBreakActionsChanged();
    // Another entry of the list is selected, rather than the selected one refreshed in place.
    void selectionMoved();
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

    // The entry the last find selected; `selectAt`, the count of its Select, which findFrom
    // compares review's answered count with; and `at`, the count of the last action sent while the
    // find stands, its Select or a Wake or a SetFollowing after it (sendOwn), which says that no
    // other action has been sent since. Two counts, as a Wake sent before review answers the Select
    // moves `at` on, while the Select's answer still says where the next find goes on from.
    struct Found {
        subcheck_ffi::EntryKey key;
        uint64_t selectAt;
        uint64_t at;
    };

    // A greyed episode's view: the episode, and what the check and apply said of it as review last
    // sent them for its file. Held, so that the view still shows them in a change whose file is
    // already another's, as review's answer to the first of a click's two actions has it.
    struct QuietView {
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
    // Marks in the sidebar the episode the details panel shows.
    void markEpisode();
    // The row a find goes on from: the one the last find selected, while it is in the list, its
    // Select is the last action sent, but for a Wake or a SetFollowing (sendOwn), and review has
    // yet to answer the Select; else review's selection. Until review answers, its selection is
    // still the row before the find, from which a quick next find would select the same row again.
    // Once it has answered the Select, its selection is where the next find goes on from, a Wake or
    // a SetFollowing still unanswered or not: it can be another row than the find's, as when the
    // Select only let a question go. Any other action lets the row go, as where review's selection
    // then lands is review's to say: a click, a move, a decision that moves review on.
    int findFrom() const;
    // Whether a greyed episode's view shows: one is held, its episode is still in the list, and
    // review has that episode's file selected, or any file while an answer that changes the view is
    // awaited, as between the two answers to a click on an episode with findings. Then the details
    // panel shows what the check said of it.
    bool showsQuietEpisode() const;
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
    // A Wake or a SetFollowing, sent as `send` sends any action. Neither moves review's selection,
    // so a find's Select sent before it still counts as the last action sent (findFrom), whatever
    // review has answered: whether review has answered the Select is findFrom's to read, from the
    // Select's own count.
    void sendOwn(subcheck_ffi::Action action);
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
    // The greyed episode's view that shows, until it ends, as showingEpisode says.
    std::optional<QuietView> quiet;
    // The last action's change to that view, until review has taken it: one at a time, as the last
    // action that changes the view decides it.
    std::optional<ViewChange> viewChange;
    // The count at the last click on an episode with no findings: a change that answers an action
    // sent before it can select another finding without ending that click's view.
    uint64_t lastClick = 0;
    // What the last greyed click put aside, until review answers it.
    std::optional<BeforeClick> beforeClick;
    std::optional<Found> found;
    // The count of the last Edit sent, until review answers it (editAnswered).
    std::optional<uint64_t> editAt;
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
