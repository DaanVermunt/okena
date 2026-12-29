//! Following a ticket claim to its end (`okena_core::claims`).
//!
//! Every start of work claims its ticket. Project runs end their own claims
//! with their outcome (`<prefix>:done` / `:failed`). A claim any other start
//! made (Tasks pane, launcher, an agent's `okena_start_work`, cmd-twr through
//! `task_start_work`) is kept in the daemon's claim ledger and ended here, by
//! reading the session and its PR:
//!
//! - the PR merged, the agent reported `done`, or the session closed or went
//!   away (or waits for review) with its PR open: **done**;
//! - the session closed or went away with no PR, or its PR closed unmerged:
//!   **free** — the label and the claim comment are taken off, so the ticket
//!   can be picked up again. (A project run writes `failed` there instead.)
//! - otherwise the claim holds.
//!
//! A session that is looped is not done when its agent says so, but when the
//! loop has reached its goal: until then (and after the loop gave up) an open
//! session holds its claim, whatever the agent reported ([`Carried`]).

use okena_core::agent_loop::{AgentLoop, LoopPhase};
use serde::{Deserialize, Serialize};

/// A claim this machine holds for a start that is not a project run's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldClaim {
    /// The task connection it was claimed through.
    pub provider: String,
    pub issue_id: String,
    pub key: String,
    pub token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment_id: Option<String>,
    #[serde(default)]
    pub added_label: bool,
    /// The label prefix it was claimed with.
    pub prefix: String,
    /// The session (or, with no agent, the worktree) doing the work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// Where its PR is looked up: the repository's main checkout.
    #[serde(default)]
    pub repo: String,
    #[serde(default)]
    pub branch: String,
    /// Unix seconds.
    pub claimed_at: i64,
    /// Releases tried and refused by the provider.
    #[serde(default)]
    pub release_failures: u32,
}

/// Releases tried before a claim is dropped from the ledger anyway.
pub const MAX_RELEASE_FAILURES: u32 = 5;

/// What the claim's session looks like now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionLook {
    /// Deleted.
    Missing,
    Closed,
    /// Its agent reported `done`.
    Done,
    /// Its agent waits for the user's review.
    Review,
    Open,
}

/// How far the session's loop has carried its PR.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Carried {
    /// No loop, or one stopped by hand: the agent's word counts.
    No,
    Running,
    /// The goal was reached.
    Reached,
    /// It gave up; a person has to look.
    GaveUp,
}

impl Carried {
    pub fn of(looped: Option<&AgentLoop>) -> Self {
        match looped.map(|l| l.phase) {
            None | Some(LoopPhase::Cancelled) => Carried::No,
            Some(LoopPhase::Done | LoopPhase::Merged) => Carried::Reached,
            Some(LoopPhase::Failed) => Carried::GaveUp,
            Some(LoopPhase::Implementing | LoopPhase::PrOpen | LoopPhase::CiAndReviews) => {
                Carried::Running
            }
        }
    }
}

/// How a claim stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum End {
    Hold,
    Done { pr_url: Option<String> },
    Free { reason: String },
}

/// The claim's end, from its session, the loop on it and its branch's PR
/// (`state` as GitHub writes it: `OPEN`, `MERGED`, `CLOSED`).
pub fn end(session: SessionLook, carried: Carried, pr: Option<(&str, &str)>) -> End {
    let url = pr.map(|(_, u)| u.to_string());
    let state = pr.map(|(s, _)| s);
    let open = !matches!(session, SessionLook::Closed | SessionLook::Missing);
    match (carried, state) {
        (_, Some("MERGED")) => {}
        (Carried::Running, _) if open => return End::Hold,
        (Carried::GaveUp, None | Some("OPEN")) if open => return End::Hold,
        (Carried::Reached, Some("OPEN")) => return End::Done { pr_url: url },
        _ => {}
    }
    match (session, state) {
        (_, Some("MERGED")) => End::Done { pr_url: url },
        (SessionLook::Done | SessionLook::Closed | SessionLook::Missing, Some("CLOSED")) => {
            End::Free {
                reason: "its PR was closed without merging".into(),
            }
        }
        (SessionLook::Done, _) => End::Done { pr_url: url },
        (SessionLook::Closed | SessionLook::Missing | SessionLook::Review, Some("OPEN")) => {
            End::Done { pr_url: url }
        }
        (SessionLook::Closed, _) => End::Free {
            reason: "the session was closed without a PR".into(),
        },
        (SessionLook::Missing, _) => End::Free {
            reason: "the session was deleted without a PR".into(),
        },
        (SessionLook::Open | SessionLook::Review, _) => End::Hold,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PR: &str = "https://github.com/acme/app/pull/7";

    fn end(session: SessionLook, pr: Option<(&str, &str)>) -> End {
        super::end(session, Carried::No, pr)
    }

    #[test]
    fn a_running_loop_holds_the_ticket_whatever_the_agent_reports() {
        for s in [SessionLook::Open, SessionLook::Review, SessionLook::Done] {
            for pr in [None, Some(("OPEN", PR)), Some(("CLOSED", PR))] {
                assert_eq!(
                    super::end(s, Carried::Running, pr),
                    End::Hold,
                    "{s:?} {pr:?}"
                );
            }
            assert!(matches!(
                super::end(s, Carried::Running, Some(("MERGED", PR))),
                End::Done { .. }
            ));
        }
        // Nothing carries a closed session's PR on: as without a loop.
        assert!(matches!(
            super::end(SessionLook::Closed, Carried::Running, Some(("OPEN", PR))),
            End::Done { .. }
        ));
        assert!(matches!(
            super::end(SessionLook::Missing, Carried::Running, None),
            End::Free { .. }
        ));
    }

    #[test]
    fn a_loop_that_reached_its_goal_ends_the_claim_and_one_that_gave_up_does_not() {
        for s in [SessionLook::Open, SessionLook::Review, SessionLook::Done] {
            assert!(matches!(
                super::end(s, Carried::Reached, Some(("OPEN", PR))),
                End::Done { .. }
            ));
            assert_eq!(
                super::end(s, Carried::GaveUp, Some(("OPEN", PR))),
                End::Hold
            );
        }
        assert!(matches!(
            super::end(SessionLook::Done, Carried::GaveUp, Some(("CLOSED", PR))),
            End::Free { .. }
        ));
    }

    #[test]
    fn a_loop_counts_by_its_phase() {
        let of = |phase| {
            Carried::of(Some(&AgentLoop {
                phase,
                ..AgentLoop::default()
            }))
        };
        assert_eq!(Carried::of(None), Carried::No);
        assert_eq!(of(LoopPhase::Implementing), Carried::Running);
        assert_eq!(of(LoopPhase::CiAndReviews), Carried::Running);
        assert_eq!(of(LoopPhase::Done), Carried::Reached);
        assert_eq!(of(LoopPhase::Failed), Carried::GaveUp);
        assert_eq!(of(LoopPhase::Cancelled), Carried::No);
    }

    #[test]
    fn a_merged_pr_is_done_whatever_the_session() {
        for s in [
            SessionLook::Open,
            SessionLook::Closed,
            SessionLook::Missing,
            SessionLook::Review,
        ] {
            assert_eq!(
                end(s, Some(("MERGED", PR))),
                End::Done {
                    pr_url: Some(PR.into())
                }
            );
        }
    }

    #[test]
    fn a_session_that_ends_with_its_pr_open_is_done() {
        for s in [SessionLook::Closed, SessionLook::Missing, SessionLook::Review] {
            assert!(matches!(end(s, Some(("OPEN", PR))), End::Done { .. }));
        }
        assert_eq!(end(SessionLook::Done, None), End::Done { pr_url: None });
    }

    #[test]
    fn a_session_that_ends_with_nothing_to_show_frees_the_ticket() {
        assert!(matches!(end(SessionLook::Closed, None), End::Free { .. }));
        assert!(matches!(end(SessionLook::Missing, None), End::Free { .. }));
        assert!(matches!(
            end(SessionLook::Done, Some(("CLOSED", PR))),
            End::Free { .. }
        ));
    }

    #[test]
    fn work_in_progress_holds() {
        assert_eq!(end(SessionLook::Open, None), End::Hold);
        assert_eq!(end(SessionLook::Open, Some(("OPEN", PR))), End::Hold);
        assert_eq!(end(SessionLook::Review, None), End::Hold);
        // A closed PR while the agent still works: it may open another.
        assert_eq!(end(SessionLook::Open, Some(("CLOSED", PR))), End::Hold);
    }
}
