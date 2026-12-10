//! What the run does when a subscription agent reaches its usage limit
//! (ADR 0054): wait for the window to reset and rerun the session, or
//! block. The runner waits and journals; this module only decides.

use time::OffsetDateTime;

use crate::session::UsageLimit;

/// Seconds waited past the reset an agent gives: a vendor may round the
/// time it shows to the minute, and its window must have reset when the
/// session is rerun.
pub const RESET_MARGIN_SEC: u64 = 60;

/// What follows a session whose agent reached its usage limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuotaStep {
    /// Wait `wait_s` seconds, until `until`, for the window that resets
    /// at `resets_at`, then rerun the session.
    Wait {
        wait_s: u64,
        resets_at: OffsetDateTime,
        until: OffsetDateTime,
    },
    /// Block the run: `--resume` starts it again.
    Block(QuotaBlock),
}

/// Why the run does not wait for an agent's usage limit to reset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuotaBlock {
    /// The agent did not say when its window resets.
    NoReset,
    /// Waiting `wait_s` more would take the session's waits past
    /// `quotaWaitMaxSec`, `max_s`.
    TooLong { wait_s: u64, max_s: u64 },
}

impl QuotaBlock {
    /// Why, in words, for the block reason.
    pub fn why(self) -> String {
        match self {
            Self::NoReset => "the agent did not say when it resets".to_owned(),
            Self::TooLong { wait_s, max_s } => format!(
                "a wait of {wait_s} s would take this session past quotaWaitMaxSec ({max_s} s)"
            ),
        }
    }
}

/// The usage-limit waits of one session and its reruns. Their sum is
/// bounded by `quotaWaitMaxSec`, so an agent that keeps reporting a reset
/// that has passed cannot hold the run for ever.
#[derive(Debug, Default)]
pub struct QuotaWaits {
    waited_s: u64,
}

impl QuotaWaits {
    /// What follows a session that reached `limit` at `now`, when the
    /// session's waits may add up to `max_s` seconds.
    pub fn next(&mut self, limit: UsageLimit, now: OffsetDateTime, max_s: u64) -> QuotaStep {
        let Some(resets_at) = limit.resets_at else {
            return QuotaStep::Block(QuotaBlock::NoReset);
        };
        let wait_s = seconds_until(now, resets_at).saturating_add(RESET_MARGIN_SEC);
        if self.waited_s.saturating_add(wait_s) > max_s {
            return QuotaStep::Block(QuotaBlock::TooLong { wait_s, max_s });
        }
        self.waited_s += wait_s;
        let until = now + std::time::Duration::from_secs(wait_s);
        QuotaStep::Wait {
            wait_s,
            resets_at,
            until,
        }
    }
}

/// Whole seconds from `now` to `then`, rounded up; 0 when it has passed.
fn seconds_until(now: OffsetDateTime, then: OffsetDateTime) -> u64 {
    let left = then - now;
    let whole = u64::try_from(left.whole_seconds()).unwrap_or(0);
    if left.subsec_nanoseconds() > 0 {
        whole + 1
    } else {
        whole
    }
}

#[cfg(test)]
mod tests {
    use time::macros::datetime;

    use super::*;

    const NOW: OffsetDateTime = datetime!(2026-12-10 12:00:00 UTC);
    const SIX_HOURS: u64 = 21_600;

    fn resets_at(at: OffsetDateTime) -> UsageLimit {
        UsageLimit {
            resets_at: Some(at),
        }
    }

    /// The step a fresh session takes when its agent's window resets at
    /// `at`, with a limit of six hours.
    fn first_step(at: OffsetDateTime) -> QuotaStep {
        QuotaWaits::default().next(resets_at(at), NOW, SIX_HOURS)
    }

    /// A wait of `wait_s` from `NOW` for a reset at `resets_at`.
    fn wait(wait_s: u64, resets_at: OffsetDateTime) -> QuotaStep {
        QuotaStep::Wait {
            wait_s,
            resets_at,
            until: NOW + std::time::Duration::from_secs(wait_s),
        }
    }

    /// A reset within the limit is waited for, in whole seconds rounded
    /// up, with the margin.
    #[test]
    fn a_reset_within_the_limit_is_waited_for_with_a_margin() {
        for (resets_at, wait_s) in [
            (datetime!(2026-12-10 13:00:00 UTC), 3660),
            (datetime!(2026-12-10 12:00:00.250 UTC), 61),
        ] {
            assert_eq!(
                first_step(resets_at),
                wait(wait_s, resets_at),
                "{resets_at}"
            );
        }
    }

    #[test]
    fn a_wait_that_reaches_the_limit_exactly_is_waited_for() {
        let mut waits = QuotaWaits::default();
        assert_eq!(
            waits.next(resets_at(NOW), NOW, RESET_MARGIN_SEC),
            wait(RESET_MARGIN_SEC, NOW)
        );
    }

    #[test]
    fn an_agent_that_gives_no_reset_blocks_the_run() {
        let mut waits = QuotaWaits::default();
        assert_eq!(
            waits.next(UsageLimit::default(), NOW, SIX_HOURS),
            QuotaStep::Block(QuotaBlock::NoReset)
        );
    }

    #[test]
    fn a_reset_past_the_limit_blocks_the_run() {
        assert_eq!(
            first_step(datetime!(2026-12-17 12:00:00 UTC)),
            QuotaStep::Block(QuotaBlock::TooLong {
                wait_s: 7 * 86_400 + RESET_MARGIN_SEC,
                max_s: SIX_HOURS
            })
        );
    }

    #[test]
    fn a_limit_of_zero_never_waits() {
        let mut waits = QuotaWaits::default();
        assert_eq!(
            waits.next(resets_at(NOW), NOW, 0),
            QuotaStep::Block(QuotaBlock::TooLong {
                wait_s: RESET_MARGIN_SEC,
                max_s: 0
            })
        );
    }

    #[test]
    fn a_reset_that_has_passed_waits_the_margin_alone() {
        for at in [
            datetime!(2026-12-10 11:00:00 UTC),
            datetime!(2026-12-10 11:59:59.500 UTC),
        ] {
            assert_eq!(first_step(at), wait(RESET_MARGIN_SEC, at), "{at}");
        }
    }

    /// An agent that keeps reporting a passed reset is waited for until
    /// the session's waits reach the limit, not for ever.
    #[test]
    fn a_session_s_waits_add_up_to_the_limit() {
        let mut waits = QuotaWaits::default();
        let limit = resets_at(NOW);
        let max = 3 * RESET_MARGIN_SEC;
        for n in 1..=3 {
            assert_eq!(
                waits.next(limit, NOW, max),
                wait(RESET_MARGIN_SEC, NOW),
                "wait {n}"
            );
        }
        assert_eq!(
            waits.next(limit, NOW, max),
            QuotaStep::Block(QuotaBlock::TooLong {
                wait_s: RESET_MARGIN_SEC,
                max_s: max
            })
        );
    }

    #[test]
    fn the_reasons_name_the_limit() {
        assert!(QuotaBlock::NoReset.why().contains("did not say"));
        let why = QuotaBlock::TooLong {
            wait_s: 90_000,
            max_s: SIX_HOURS,
        }
        .why();
        assert!(
            why.contains("90000 s") && why.contains("quotaWaitMaxSec (21600 s)"),
            "{why}"
        );
    }
}
