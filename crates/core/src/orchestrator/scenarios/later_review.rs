//! The reviewer of a task's later attempt is given the reviews that sent
//! the earlier attempts back, so it checks those findings first (ADR
//! 0055). In the Pocket Roads run of 2026-12-12/13 it was not, and a Codex
//! reviewer raised a new MAJOR on every attempt of the 7 tasks it blocked.

use super::{play_to_completion, review_prompts};
use crate::testing::ScriptedHarness;

#[tokio::test(start_paused = true)]
async fn the_reviewer_of_a_later_attempt_is_given_the_earlier_review() {
    let (_work, project) = play_to_completion(ScriptedHarness {
        rejected_review: Some("T001".into()),
        ..Default::default()
    })
    .await;
    let reviews = review_prompts(&project, "T001");
    assert_eq!(reviews.len(), 2, "a review per attempt");
    let section = "## Reviews of earlier attempts";
    assert!(!reviews[0].contains(section), "{}", reviews[0]);
    let (_, earlier) = reviews[1]
        .split_once(section)
        .unwrap_or_else(|| panic!("{}", reviews[1]));
    assert!(earlier.contains("fake finding"), "{earlier}");
}
