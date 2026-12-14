#include "ending.h"

#include <QDeadlineTimer>

#include <algorithm>
#include <cstddef>
#include <memory>
#include <utility>

namespace {

struct EndState {
    QDeadlineTimer limit;
    int status;
    std::function<void()> keepSettings;
    std::function<void()> hide;
    std::function<void(int)> exitNormally;
    std::function<void(int)> exitHard;
    std::size_t pending = 0;
    std::vector<PlayerPort *> unended;
    bool anyFailed = false;
};

} // namespace

void endWindow(PlayerPort &player, std::chrono::milliseconds settle,
               std::chrono::milliseconds within, int status, std::function<void()> keepSettings,
               std::function<void()> hide, std::function<void(int)> exitNormally,
               std::function<void(int)> exitHard) {
    endWindows({&player}, settle, within, status, std::move(keepSettings), std::move(hide),
               std::move(exitNormally), std::move(exitHard));
}

void endWindows(std::vector<PlayerPort *> players, std::chrono::milliseconds settle,
                std::chrono::milliseconds within, int status, std::function<void()> keepSettings,
                std::function<void()> hide, std::function<void(int)> exitNormally,
                std::function<void(int)> exitHard) {
    // Deduplicate so two entries for the same PlayerPort cannot overwrite each other's `onEnd`.
    std::vector<PlayerPort *> targets;
    targets.reserve(players.size());
    for (PlayerPort *player : players) {
        if (player && std::ranges::find(targets, player) == targets.end()) {
            targets.push_back(player);
        }
    }
    if (targets.empty()) {
        exitNormally(status);
        return;
    }

    auto state = std::make_shared<EndState>(EndState{
        .limit = QDeadlineTimer(within, Qt::PreciseTimer),
        .status = status,
        .keepSettings = std::move(keepSettings),
        .hide = std::move(hide),
        .exitNormally = std::move(exitNormally),
        .exitHard = std::move(exitHard),
        .pending = targets.size(),
        .unended = {},
        .anyFailed = false,
    });

    for (PlayerPort *player : targets) {
        player->whenFileEnds(settle, [state, player](bool ended) {
            if (!ended) {
                state->unended.push_back(player);
            }
            if (--state->pending > 0) {
                return;
            }
            if (state->unended.empty()) {
                state->exitNormally(state->status);
                return;
            }
            state->keepSettings();
            state->hide();
            // The rest of the time, rounded up, so that the process never ends hard before it; and
            // a wait of its own, which reads the path again, so that an end mpv said between the
            // two, which neither heard, still counts: the path then says there is no file.
            const auto left = std::chrono::ceil<std::chrono::milliseconds>(
                state->limit.remainingTimeAsDuration());
            std::vector<PlayerPort *> retry = std::move(state->unended);
            state->pending = retry.size();
            for (PlayerPort *hung : retry) {
                hung->whenFileEnds(left, [state](bool retryEnded) {
                    if (!retryEnded) {
                        state->anyFailed = true;
                    }
                    if (--state->pending > 0) {
                        return;
                    }
                    if (state->anyFailed) {
                        state->exitHard(state->status);
                    } else {
                        state->exitNormally(state->status);
                    }
                });
            }
        });
    }
}
