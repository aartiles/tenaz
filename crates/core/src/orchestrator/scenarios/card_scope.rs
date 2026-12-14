//! A card asks for what the spec asks (ADR 0056). In the Pocket Roads run
//! of 2026-12-12/14, splits copied the reviews' deliberate changes into
//! the children's acceptance ("transparent label text fails"), and the
//! next reviewer held the builder to them until the task blocked.

use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use super::{deps, fake_project, prompts, review_prompts, run};
use crate::project::Project;
use crate::testing::{ScriptedHarness, VirtualClock};

/// Plays the fake goal with `overrides` and `harness`; the orchestrator's
/// log comes back for failure messages.
async fn played(
    overrides: &[&str],
    harness: ScriptedHarness,
) -> (tempfile::TempDir, Project, String) {
    let work = tempfile::tempdir().unwrap();
    let (project, vcs) = fake_project(work.path(), overrides);
    let clock = Arc::new(VirtualClock::new());
    let deps = deps(&project, vcs, Arc::new(harness), clock);
    run(&project, deps, CancellationToken::new()).await;
    let log = project.read_private("orchestrator.log").unwrap_or_default();
    (work, project, log)
}

/// The section of a briefing titled `title`, up to the next one.
fn section<'a>(prompt: &'a str, title: &str) -> &'a str {
    let start = prompt
        .find(title)
        .unwrap_or_else(|| panic!("no {title} in {prompt}"));
    let rest = &prompt[start..];
    let end = rest[1..].find("\n## ").map_or(rest.len(), |at| at + 1);
    &rest[..end]
}

/// The head of a briefing, before its session section (protocol, role
/// prompt, spec and map), with line breaks and indents read as single
/// spaces, so a wrapped rule reads as one line.
fn rules(prompt: &str) -> String {
    let end = prompt.find("\n## Session").unwrap_or(prompt.len());
    prompt[..end]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// The protocol's rule for an acceptance, which the role prompts point to.
fn assert_card_rule(rules: &str) {
    assert!(
        rules.contains("an acceptance does not ask a check to resist a deliberate change"),
        "the protocol's card rule: {rules}"
    );
    assert!(
        rules.contains("earlier tasks; notes marked \"not required\"."),
        "the protocol's Context line: {rules}"
    );
}

/// The protocol's rule that an acceptance asks for no check plumbing
/// (ADR 0057).
fn assert_plumbing_rule(rules: &str) {
    assert!(
        rules.contains("Nor does it ask for a check's plumbing"),
        "the protocol's plumbing rule: {rules}"
    );
}

/// The split of a task a review sent back reads the finding.
#[tokio::test(start_paused = true)]
async fn the_split_of_a_task_a_review_sent_back_reads_the_finding() {
    let harness = ScriptedHarness {
        rejected_review: Some("T001".into()),
        ..Default::default()
    };
    let (_work, project, log) = played(&["maxAttempts=1"], harness).await;
    let split = prompts(&project, "split-T001").concat();
    assert!(!split.is_empty(), "T001 was not split: {log}");
    let history = section(&split, "## Failure history");
    assert!(history.contains("fake finding"), "{history}");
}

#[tokio::test(start_paused = true)]
async fn the_split_is_told_what_a_finding_may_not_make_a_criterion() {
    let harness = ScriptedHarness {
        failing_task: Some("T003".into()),
        ..Default::default()
    };
    let (_work, project, log) = played(&[], harness).await;
    let splits = prompts(&project, "split-T003");
    let rules = rules(splits.first().unwrap_or_else(|| panic!("no split: {log}")));
    assert_card_rule(&rules);
    assert!(
        rules.contains(
            "A finding there that is a likely mistake in this project's code, or a \
             requirement not met, belongs in a child's acceptance."
        ),
        "{rules}"
    );
    assert!(
        rules.contains(
            "When it helps the builder, put it in the child's Context, marked \"not required\"."
        ),
        "{rules}"
    );
    assert!(
        rules.contains(
            "does not have, is not a criterion unless the spec asks for it, even when the \
             review called it MAJOR"
        ),
        "{rules}"
    );
    assert!(
        rules.contains("Leave such a criterion of the original card out of the children too"),
        "{rules}"
    );
    assert_plumbing_rule(&rules);
    assert!(
        rules.contains("nor is a finding about a check's plumbing"),
        "{rules}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_replan_is_told_what_is_not_a_criterion() {
    let (_work, project, log) = played(&["replanEvery=2"], ScriptedHarness::default()).await;
    let replans = prompts(&project, "replan");
    let rules = rules(
        replans
            .first()
            .unwrap_or_else(|| panic!("no replan: {log}")),
    );
    assert_card_rule(&rules);
    assert!(
        rules.contains("is not a criterion unless the spec asks for it. When it helps"),
        "{rules}"
    );
    assert!(
        rules.contains("take such a criterion out of a `todo` card"),
        "{rules}"
    );
    assert_plumbing_rule(&rules);
    assert!(
        rules.contains("The same holds for a check's plumbing"),
        "{rules}"
    );
}

/// The reviewer's briefing weighs a deliberate change by the spec, not
/// the card, including in the paragraph that limits MAJOR on later
/// attempts.
#[tokio::test(start_paused = true)]
async fn the_reviewer_is_told_to_weigh_a_deliberate_change_by_the_spec() {
    let (_work, project, log) = played(&[], ScriptedHarness::default()).await;
    let reviews = review_prompts(&project, "T001");
    let rules = rules(
        reviews
            .first()
            .unwrap_or_else(|| panic!("no review: {log}")),
    );
    assert_card_rule(&rules);
    assert!(
        rules.contains("the rules below make MINOR is judged by them"),
        "the first check's pointer: {rules}"
    );
    assert!(
        rules.contains("a listener that stops the others) is MINOR, unless the spec asks for it;"),
        "the deliberate-change rule: {rules}"
    );
    assert!(
        rules.contains(
            "When a card criterion asks only for a case these rules make MINOR and the spec does \
             not, an unmet criterion is MINOR"
        ),
        "{rules}"
    );
    assert!(
        rules.contains("does not have is MINOR unless the spec asks for it"),
        "the caller or environment rule: {rules}"
    );
    assert!(
        rules.contains("and the rules above do not make it MINOR"),
        "{rules}"
    );
}

/// The reviewer's briefing makes a check's plumbing MINOR unless the
/// spec asks for it or it breaks or fools `verify` or a later run (ADR
/// 0057, option G).
#[tokio::test(start_paused = true)]
async fn the_reviewer_is_told_plumbing_of_a_check_is_minor() {
    let (_work, project, log) = played(&[], ScriptedHarness::default()).await;
    let reviews = review_prompts(&project, "T001");
    let rules = rules(
        reviews
            .first()
            .unwrap_or_else(|| panic!("no review: {log}")),
    );
    assert_plumbing_rule(&rules);
    for clause in [
        "is MINOR, unless the spec asks for it, it made `verify` hang or flake",
        "it leaves a new process behind on every run",
        "lets a later check pass without testing the new code",
        // The reviewer's own sentence ends its bullet; the protocol's does not.
        "A check that can pass when the code is wrong, or a wait that can race, is not plumbing;",
    ] {
        assert!(rules.contains(clause), "{clause}: {rules}");
    }
}

#[tokio::test(start_paused = true)]
async fn the_builder_is_told_a_not_required_note_is_not_acceptance() {
    let (_work, project, log) = played(&[], ScriptedHarness::default()).await;
    let builders = prompts(&project, "-builder-T001");
    let rules = rules(
        builders
            .first()
            .unwrap_or_else(|| panic!("no builder: {log}")),
    );
    assert_card_rule(&rules);
    assert!(
        rules.contains(r#"A Context note marked "not required" is not acceptance"#),
        "{rules}"
    );
    assert!(
        rules.contains("meet the spec, not that criterion"),
        "{rules}"
    );
}
