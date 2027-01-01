//! What runs, or how the last of it ended, in the header's words.

use subcheck_core::apply::{self, ApplyKind};
use subcheck_core::llm::Wait;
use subcheck_core::review::jobs::JobEnd;
use subcheck_core::review::progress::{Checking, Job, PrepareStage};
use subcheck_core::scan;

use super::counted;

/// `jobSummary`: what runs, or how the last of it ended. What a scan waits for, as a busy server's
/// next turn, comes after how far it is, which stays: one call can wait for minutes while the others
/// go on. It takes the place of a count's files, to keep the line short. `None` for an export of
/// tracks until it has ended, which is within the request for it, and for fixes put in a file, which
/// the page never asks for.
pub fn job(job: &Job, waiting: Option<&Wait>) -> Option<String> {
    let parts = match job {
        Job::PreparingScan {
            cancelling: true, ..
        } => vec!["Canceling check…".into()],
        Job::PreparingScan { stage, .. } => vec![match stage {
            PrepareStage::Starting => "Starting check…".into(),
            PrepareStage::ScanningFolders => "Scanning folders…".into(),
            PrepareStage::Waiting(wait) => wait.line().into(),
        }],
        Job::Scanning {
            cancelling: true,
            done,
            queued,
            ..
        } => {
            let mut parts = vec!["Canceling check…".into()];
            parts.extend((*queued > 1).then(|| format!("{done}/{queued}")));
            parts
        }
        Job::Scanning {
            done,
            queued,
            failed,
            findings,
            under_way,
            ..
        } => {
            let on: Vec<String> = under_way
                .iter()
                .map(|on| format!("{} ({})", on.file, checking_word(on.stage)))
                .collect();
            let on = on.join(", ");
            let nothing = *queued == 0 && on.is_empty() && *findings == 0 && *failed == 0;
            if waiting.is_none() && nothing {
                return Some("Checking…".into());
            }
            let mut parts = if *queued == 1 && !on.is_empty() {
                vec![format!("Checking {on}")]
            } else {
                let mut parts = vec![match queued {
                    0 => "Checking…".into(),
                    _ => format!("Checking {done}/{queued}"),
                }];
                parts.extend((waiting.is_none() && !on.is_empty()).then_some(on));
                parts
            };
            parts.extend(waiting.map(|wait| wait.line().into()));
            parts.push(found(*findings));
            parts.extend(failures(*failed));
            parts
        }
        Job::Scanned { ended, .. } => match ended {
            JobEnd::Done(s) if s.checked == 0 => {
                let none = || "0 episodes".into();
                let failed = failures(s.failed).unwrap_or_else(none);
                vec!["Check finished".into(), failed]
            }
            JobEnd::Done(s) => scanned(s),
            JobEnd::Cancelled(s) => {
                let mut parts = vec!["Check canceled".into()];
                if s.checked > 0 {
                    parts.extend(scanned(s));
                } else {
                    parts.extend(failures(s.failed));
                }
                parts
            }
            JobEnd::Failed(why) => vec![format!("Check failed: {why}")],
        },
        Job::Applied {
            kind: ApplyKind::TracksOnly,
            ended,
            ..
        } => match ended {
            JobEnd::Done(s) => {
                let mut parts = vec![match s.fixed {
                    0 => "No tracks exported".into(),
                    n => format!("Exported {}", counted(n as u64, "fix", "fixes")),
                }];
                parts.extend(others(s));
                parts
            }
            JobEnd::Cancelled(_) => return None,
            JobEnd::Failed(why) => vec![format!("Export failed: {why}")],
        },
        Job::PreparingApply { .. } | Job::Applying { .. } | Job::Applied { .. } => return None,
    };
    Some(parts.join(" · "))
}

/// `checkingWord`: where a scan is with a file.
fn checking_word(stage: Checking) -> String {
    match stage {
        Checking::Queued => "queued".into(),
        Checking::Reading => "reading".into(),
        Checking::Asking { answered, chunks } => format!("asking {answered}/{chunks}"),
    }
}

/// What a scan that checked something came to.
fn scanned(s: &scan::Summary) -> Vec<String> {
    let checked = counted(s.checked as u64, "episode", "episodes");
    let mut parts = vec![format!("Checked {checked}"), found(s.findings)];
    parts.extend(failures(s.failed));
    parts
}

pub(super) fn found(findings: usize) -> String {
    counted(findings as u64, "finding", "findings")
}

fn failures(failed: usize) -> Option<String> {
    (failed > 0).then(|| format!("{failed} failed"))
}

/// `appendApplyOutcomes`: the fixes that were not made, by why.
fn others(s: &apply::Summary) -> impl Iterator<Item = String> + use<> {
    let each = [
        (s.already, "already applied"),
        (s.by_hand, "by hand"),
        (s.not_found, "not found"),
        (s.failed, "failed"),
    ];
    let some = each.into_iter().filter(|(n, _)| *n > 0);
    some.map(|(n, words)| format!("{n} {words}"))
}

#[cfg(test)]
mod tests {
    use subcheck_core::llm::Spent;
    use subcheck_core::review::progress::UnderWay;

    use super::*;

    /// A scan with `done` of its `queued` files checked, on the files `on`.
    fn scanning(
        [done, queued, failed, findings]: [usize; 4],
        on: &[(&str, Checking)],
        cancelling: bool,
    ) -> Job {
        let on = on.iter().map(|(file, stage)| UnderWay {
            file: (*file).into(),
            stage: *stage,
        });
        Job::Scanning {
            run: "r".into(),
            adding: false,
            done,
            queued,
            failed,
            findings,
            under_way: on.collect(),
            spent: Spent::default(),
            cancelling,
        }
    }

    #[test]
    fn what_a_scan_waits_for_comes_after_how_far_it_is() {
        let wait = Wait::Asking("fake: HTTP 429, waiting 2s to ask again".into());
        let said = |counts, on| job(&scanning(counts, on, false), Some(&wait)).unwrap();
        assert_eq!(
            said([0, 0, 0, 0], &[]),
            "Checking… · fake: HTTP 429, waiting 2s to ask again · 0 findings"
        );
        assert_eq!(
            said([0, 1, 0, 1], &[("E03", Checking::Reading)]),
            "Checking E03 (reading) · fake: HTTP 429, waiting 2s to ask again · 1 finding"
        );
        assert_eq!(
            said([2, 4, 1, 3], &[("E03", Checking::Reading)]),
            "Checking 2/4 · fake: HTTP 429, waiting 2s to ask again · 3 findings · 1 failed"
        );
    }

    #[test]
    fn a_scan_says_how_far_it_is() {
        let said = |done, queued, failed, findings, on: &[(&str, Checking)], cancelling| {
            job(
                &scanning([done, queued, failed, findings], on, cancelling),
                None,
            )
            .unwrap()
        };
        let asking = Checking::Asking {
            answered: 1,
            chunks: 2,
        };
        assert_eq!(said(0, 0, 0, 0, &[], false), "Checking…");
        assert_eq!(
            said(0, 1, 0, 1, &[("E01", asking)], false),
            "Checking E01 (asking 1/2) · 1 finding"
        );
        assert_eq!(
            said(
                1,
                4,
                1,
                2,
                &[("E02", asking), ("E03", Checking::Reading)],
                false
            ),
            "Checking 1/4 · E02 (asking 1/2), E03 (reading) · 2 findings · 1 failed"
        );
        assert_eq!(said(0, 1, 0, 0, &[], true), "Canceling check…");
        assert_eq!(said(1, 4, 0, 2, &[], true), "Canceling check… · 1/4");
        let preparing =
            |stage, cancelling| job(&Job::PreparingScan { stage, cancelling }, None).unwrap();
        let waiting = || PrepareStage::Waiting(Wait::Loading("loading fake".into()));
        assert_eq!(preparing(PrepareStage::Starting, false), "Starting check…");
        assert_eq!(
            preparing(PrepareStage::ScanningFolders, false),
            "Scanning folders…"
        );
        assert_eq!(preparing(waiting(), false), "loading fake");
        assert_eq!(preparing(waiting(), true), "Canceling check…");
    }

    #[test]
    fn a_scan_that_ended_says_what_it_came_to() {
        let ended = |ended| {
            let run = "r".into();
            let adding = false;
            job(&Job::Scanned { run, adding, ended }, None).unwrap()
        };
        let of = |checked, findings, failed| scan::Summary {
            checked,
            findings,
            failed,
            ..scan::Summary::default()
        };
        for (end, words) in [
            (JobEnd::Done(of(2, 5, 0)), "Checked 2 episodes · 5 findings"),
            (
                JobEnd::Done(of(1, 1, 1)),
                "Checked 1 episode · 1 finding · 1 failed",
            ),
            (JobEnd::Done(of(0, 0, 0)), "Check finished · 0 episodes"),
            (JobEnd::Done(of(0, 0, 2)), "Check finished · 2 failed"),
            (JobEnd::Cancelled(of(0, 0, 0)), "Check canceled"),
            (JobEnd::Cancelled(of(0, 0, 1)), "Check canceled · 1 failed"),
            (
                JobEnd::Cancelled(of(1, 2, 1)),
                "Check canceled · Checked 1 episode · 2 findings · 1 failed",
            ),
            (JobEnd::Failed("no key".into()), "Check failed: no key"),
        ] {
            assert_eq!(ended(end), words);
        }
    }

    #[test]
    fn an_export_says_what_it_made() {
        let ended = |kind, ended| {
            let ended = Job::Applied {
                kind,
                ended,
                commands: Vec::new(),
                check_hint: None,
            };
            job(&ended, None)
        };
        let of = |fixed, already, by_hand, not_found, failed| apply::Summary {
            fixed,
            already,
            by_hand,
            not_found,
            failed,
            ..apply::Summary::default()
        };
        for (end, words) in [
            (JobEnd::Done(of(1, 0, 0, 0, 0)), "Exported 1 fix"),
            (
                JobEnd::Done(of(3, 1, 2, 3, 4)),
                "Exported 3 fixes · 1 already applied · 2 by hand · 3 not found · 4 failed",
            ),
            (
                JobEnd::Done(of(0, 0, 0, 0, 1)),
                "No tracks exported · 1 failed",
            ),
            (JobEnd::Failed("full".into()), "Export failed: full"),
        ] {
            assert_eq!(ended(ApplyKind::TracksOnly, end).as_deref(), Some(words));
        }
        // The page writes in no file.
        let made = JobEnd::Done(of(1, 0, 0, 0, 0));
        assert_eq!(ended(ApplyKind::Apply, made), None);
    }
}
