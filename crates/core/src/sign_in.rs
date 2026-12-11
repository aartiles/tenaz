//! How the user is signed in to a subscription agent (ADR 0054), as its
//! own CLI says, and whether a run may start on it. Tenaz never signs in
//! for the user and never reads the credentials: it asks the vendor's
//! CLI, and keeps none of what it prints.

use thiserror::Error;

use crate::ledger::HarnessKind;
use crate::role::Role;

/// How the user is signed in to an agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignIn {
    /// To their subscription: what a role on the agent runs on.
    Subscription,
    /// With an API key, which the vendor bills per token.
    ApiKey,
    /// Not at all.
    Out,
}

/// Why the agent's CLI could not say how the user is signed in. None
/// repeats what the CLI printed.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum SignInError {
    /// The CLI is not there: `program` and why.
    #[error("cannot start {program}: {why}")]
    NotInstalled { program: String, why: String },
    /// The CLI is there but could not be run, or waited for: `program`
    /// and why.
    #[error("cannot run {program}: {why}")]
    CannotRun { program: String, why: String },
    /// It did not answer in time.
    #[error("it did not answer in time")]
    NoAnswer,
    /// It answered in words Tenaz does not know.
    #[error("it gave an answer Tenaz does not know")]
    Unknown,
    /// Tenaz has no check for this agent.
    #[error("Tenaz has no sign-in check for it")]
    NoCheck,
}

/// What `codex login status` says, from `said`, its output: `Logged in
/// using ChatGPT` for the subscription, `Logged in using an API key` (then
/// the masked key) for a key, both with exit 0, and `Not logged in` with a
/// failure. The first line that says one of them counts, so a notice
/// before it does not; any other answer is [`SignInError::Unknown`].
pub fn read_codex_status(succeeded: bool, said: &str) -> Result<SignIn, SignInError> {
    let answer = said.lines().map(str::trim_start).find_map(|line| {
        if line.starts_with("Logged in using ChatGPT") {
            Some(SignIn::Subscription)
        } else if line.starts_with("Logged in using an API key") {
            Some(SignIn::ApiKey)
        } else if line.starts_with("Not logged in") {
            Some(SignIn::Out)
        } else {
            None
        }
    });
    match (succeeded, answer) {
        (true, Some(found @ (SignIn::Subscription | SignIn::ApiKey)))
        | (false, Some(found @ SignIn::Out)) => Ok(found),
        _ => Err(SignInError::Unknown),
    }
}

/// Why the `roles` on the agent of `kind` cannot start, from how its CLI
/// says the user is signed in (`found`); `None` when it is to their
/// subscription. The fixes it names (`<kind> login`) are Codex's, the
/// only subscription agent so far.
pub fn refusal(
    kind: HarnessKind,
    roles: &[Role],
    found: Result<SignIn, SignInError>,
) -> Option<String> {
    let roles = roles
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    let sign_in = format!(
        "Sign in to your subscription with `{kind} login`, then run again; Tenaz never signs in \
         for you"
    );
    let (why, fix) = match found {
        Ok(SignIn::Subscription) => return None,
        Ok(SignIn::ApiKey) => (
            "is signed in with an API key, which bills per token".to_owned(),
            sign_in,
        ),
        Ok(SignIn::Out) => ("is not signed in".to_owned(), sign_in),
        Err(error @ SignInError::NotInstalled { .. }) => (
            format!("cannot be asked whether it is signed in ({error})"),
            format!("Install {kind}'s own CLI, or put `{kind}` on PATH, then run again"),
        ),
        Err(SignInError::NoCheck) => (
            "cannot be asked whether it is signed in".to_owned(),
            format!("Tenaz cannot check {kind}'s sign-in yet: run that role in another harness"),
        ),
        Err(error) => (
            format!("cannot be asked whether it is signed in ({error})"),
            format!("Run `{kind} login status` to see why, then run again"),
        ),
    };
    Some(format!("{kind} {why}, for the {roles}. {fix}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `codex login status` says, read without its key, past a notice
    /// before the answer.
    #[test]
    fn codex_s_status_says_how_the_user_is_signed_in() {
        let cases = [
            (true, "Logged in using ChatGPT\n", SignIn::Subscription),
            (
                true,
                "Logged in using an API key - sk-***abcd\n",
                SignIn::ApiKey,
            ),
            (false, "Not logged in\n", SignIn::Out),
            (
                true,
                "WARNING: a newer version is available\nLogged in using ChatGPT\n",
                SignIn::Subscription,
            ),
        ];
        for (succeeded, said, expected) in cases {
            assert_eq!(read_codex_status(succeeded, said), Ok(expected), "{said:?}");
        }
    }

    /// A failure that does not say `Not logged in`, an answer its exit
    /// contradicts, or words Tenaz does not know are not taken as a
    /// sign-in, and the answer is not repeated.
    #[test]
    fn an_answer_codex_does_not_give_is_unknown() {
        for (succeeded, said) in [
            (false, "Error loading config.toml\n"),
            (false, ""),
            (false, "Logged in using ChatGPT\n"),
            (true, "Not logged in\n"),
            (true, "Signed in as sk-secret\n"),
        ] {
            assert_eq!(
                read_codex_status(succeeded, said),
                Err(SignInError::Unknown),
                "{said:?}"
            );
        }
    }

    /// A subscription lets the run start; a key or no sign-in stops it,
    /// naming the roles and how to sign in.
    #[test]
    fn only_a_subscription_lets_the_run_start() {
        let roles = [Role::Reviewer, Role::Replan];
        let refused = |found| refusal(HarnessKind::Codex, &roles, found);
        assert_eq!(refused(Ok(SignIn::Subscription)), None);
        assert_eq!(
            refused(Ok(SignIn::Out)).unwrap(),
            "codex is not signed in, for the reviewer, replan. Sign in to your subscription with \
             `codex login`, then run again; Tenaz never signs in for you"
        );
        let key = refused(Ok(SignIn::ApiKey)).unwrap();
        assert!(
            key.starts_with("codex is signed in with an API key, which bills per token"),
            "{key}"
        );
    }

    /// A CLI that cannot be asked stops the run with the fix for its
    /// cause: install it, look at what it says, or, for an agent Tenaz
    /// has no check for, run the role in another harness.
    #[test]
    fn a_cli_that_cannot_be_asked_is_named_with_its_fix() {
        let refused = |error| refusal(HarnessKind::Codex, &[Role::Reviewer], Err(error)).unwrap();
        let missing = refused(SignInError::NotInstalled {
            program: "codex".into(),
            why: "No such file or directory".into(),
        });
        assert_eq!(
            missing,
            "codex cannot be asked whether it is signed in (cannot start codex: No such file or \
             directory), for the reviewer. Install codex's own CLI, or put `codex` on PATH, then \
             run again"
        );
        assert_eq!(
            refused(SignInError::NoAnswer),
            "codex cannot be asked whether it is signed in (it did not answer in time), for the \
             reviewer. Run `codex login status` to see why, then run again"
        );
        assert_eq!(
            refused(SignInError::Unknown),
            "codex cannot be asked whether it is signed in (it gave an answer Tenaz does not \
             know), for the reviewer. Run `codex login status` to see why, then run again"
        );
        assert_eq!(
            refused(SignInError::NoCheck),
            "codex cannot be asked whether it is signed in, for the reviewer. Tenaz cannot check \
             codex's sign-in yet: run that role in another harness"
        );
    }
}
