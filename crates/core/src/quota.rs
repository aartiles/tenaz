//! What the run does when a subscription agent reaches its usage limit
//! (ADR 0054): wait for the window to reset and rerun the session, or
//! block. An agent that does not say when it resets is tried again every
//! [`PROBE_SEC`]. The runner waits and journals; this module only decides.

use time::OffsetDateTime;

use crate::session::UsageLimit;

/// Seconds waited past the reset an agent gives: a vendor may round the
/// time it shows to the minute, and its window must have reset when the
/// session is rerun.
pub const RESET_MARGIN_SEC: u64 = 60;

/// Seconds waited before the session is tried again when the agent did
/// not say when its window resets: a session refused at the limit costs
/// little, and a wait no longer than this overshoots the reset by at
/// most as much.
pub const PROBE_SEC: u64 = 900;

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
    /// The agent did not say when its window resets: wait `wait_s`
    /// seconds, until `until`, then rerun the session to try whether it
    /// has. `first` is the session's first such wait.
    Retry {
        wait_s: u64,
        until: OffsetDateTime,
        first: bool,
    },
    /// Block the run: `--resume` starts it again.
    Block(QuotaBlock),
}

/// Why the run does not wait for an agent's usage limit to reset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuotaBlock {
    /// The agent did not say when its window resets, and the session's
    /// waits, a try every [`PROBE_SEC`], reached `quotaWaitMaxSec`, `max_s`.
    NoReset { max_s: u64 },
    /// Waiting `wait_s` more would take the session's waits past
    /// `quotaWaitMaxSec`, `max_s`.
    TooLong { wait_s: u64, max_s: u64 },
}

impl QuotaBlock {
    /// Why, in words, for the block reason.
    pub fn why(self) -> String {
        match self {
            Self::NoReset { max_s } => format!(
                "the agent gave no reset; this session's waits reached quotaWaitMaxSec ({max_s} s)"
            ),
            Self::TooLong { wait_s, max_s } => format!(
                "a wait of {wait_s} s would take this session past quotaWaitMaxSec ({max_s} s)"
            ),
        }
    }
}

/// The usage-limit waits of one session and its reruns. Their sum is
/// bounded by `quotaWaitMaxSec`, so an agent that keeps reporting a reset
/// that has passed, or none, cannot hold the run for ever.
#[derive(Debug, Default)]
pub struct QuotaWaits {
    waited_s: u64,
    retried: bool,
}

impl QuotaWaits {
    /// What follows a session that reached `limit` at `now`, when the
    /// session's waits may add up to `max_s` seconds.
    pub fn next(&mut self, limit: UsageLimit, now: OffsetDateTime, max_s: u64) -> QuotaStep {
        let Some(resets_at) = limit.resets_at else {
            return self.retry(now, max_s);
        };
        let wait_s = seconds_until(now, resets_at).saturating_add(RESET_MARGIN_SEC);
        if self.waited_s.saturating_add(wait_s) > max_s {
            return QuotaStep::Block(QuotaBlock::TooLong { wait_s, max_s });
        }
        self.waited_s += wait_s;
        QuotaStep::Wait {
            wait_s,
            resets_at,
            until: after(now, wait_s),
        }
    }

    /// A try again [`PROBE_SEC`] after `now`, or, when less is left of
    /// `max_s`, the last one when the session's waits reach it.
    fn retry(&mut self, now: OffsetDateTime, max_s: u64) -> QuotaStep {
        let wait_s = PROBE_SEC.min(max_s.saturating_sub(self.waited_s));
        if wait_s == 0 {
            return QuotaStep::Block(QuotaBlock::NoReset { max_s });
        }
        let first = !self.retried;
        self.retried = true;
        self.waited_s += wait_s;
        QuotaStep::Retry {
            wait_s,
            until: after(now, wait_s),
            first,
        }
    }
}

/// `wait_s` seconds after `now`.
fn after(now: OffsetDateTime, wait_s: u64) -> OffsetDateTime {
    now + std::time::Duration::from_secs(wait_s)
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

    /// A try again `wait_s` from `NOW`, the session's `first` or not.
    fn try_again_in(wait_s: u64, first: bool) -> QuotaStep {
        QuotaStep::Retry {
            wait_s,
            until: NOW + std::time::Duration::from_secs(wait_s),
            first,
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

    /// An agent that gives no reset is tried again every `PROBE_SEC`,
    /// the last time when the session's waits reach the limit, then the
    /// run blocks.
    #[test]
    fn an_agent_that_gives_no_reset_is_tried_again_until_the_limit() {
        let mut waits = QuotaWaits::default();
        let max = 2 * PROBE_SEC + 100;
        let tries = [(PROBE_SEC, true), (PROBE_SEC, false), (100, false)];
        for (n, (wait_s, first)) in tries.into_iter().enumerate() {
            assert_eq!(
                waits.next(UsageLimit::default(), NOW, max),
                try_again_in(wait_s, first),
                "try {n}"
            );
        }
        assert_eq!(
            waits.next(UsageLimit::default(), NOW, max),
            QuotaStep::Block(QuotaBlock::NoReset { max_s: max })
        );
    }

    /// Tries and waits for a reset share the session's bound.
    #[test]
    fn tries_and_waits_for_a_reset_share_the_limit() {
        let mut waits = QuotaWaits::default();
        let max = PROBE_SEC + RESET_MARGIN_SEC;
        assert_eq!(
            waits.next(UsageLimit::default(), NOW, max),
            try_again_in(PROBE_SEC, true)
        );
        assert_eq!(
            waits.next(resets_at(NOW), NOW, max),
            wait(RESET_MARGIN_SEC, NOW)
        );
        assert_eq!(
            waits.next(UsageLimit::default(), NOW, max),
            QuotaStep::Block(QuotaBlock::NoReset { max_s: max })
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

    /// A limit of zero never waits, with a reset or without.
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
        assert_eq!(
            waits.next(UsageLimit::default(), NOW, 0),
            QuotaStep::Block(QuotaBlock::NoReset { max_s: 0 })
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
        let why = QuotaBlock::NoReset { max_s: SIX_HOURS }.why();
        assert!(
            why.contains("gave no reset") && why.contains("quotaWaitMaxSec (21600 s)"),
            "{why}"
        );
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
