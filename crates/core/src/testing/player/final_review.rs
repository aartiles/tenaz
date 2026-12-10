//! The scripted final reviewer: what each final review does, as the
//! script lists it.

use super::{Player, card};
use crate::testing::ScriptedFinal;

impl Player {
    /// Accepts the product, unless the script has this final review ask
    /// for changes, with a card it adds or without one, or end without a
    /// verdict.
    pub(super) async fn final_review(&mut self) {
        let started = self.bump("final-review-start");
        if let Some((at, stop)) = &self.script.stop_at_final_review_start
            && *at == started
        {
            stop.cancel();
            self.hang().await;
            return;
        }
        let review = self.bump("final-review");
        let scripted = usize::try_from(review - 1)
            .ok()
            .and_then(|i| self.script.final_reviews.get(i).copied())
            .unwrap_or(ScriptedFinal::Accept);
        match scripted {
            ScriptedFinal::Gap => {
                let id = self.next_task_id();
                self.write_tool(
                    &format!(".tenaz/tasks/{id}.md"),
                    &card(&id, &["R2"], &["T004"], None),
                    false,
                )
                .await;
                self.write_tool(
                    ".tenaz/reviews/FINAL.md",
                    &format!("Verdict: CHANGES\n- [MAJOR] {id} is missing\n"),
                    false,
                )
                .await;
            }
            ScriptedFinal::NoVerdict => {}
            ScriptedFinal::ChangesNoCard => {
                self.write_tool(
                    ".tenaz/reviews/FINAL.md",
                    "Verdict: CHANGES\n- [MAJOR] the stage still looks flat\n",
                    false,
                )
                .await;
            }
            ScriptedFinal::Accept => {
                self.write_tool(".tenaz/reviews/FINAL.md", "Verdict: ACCEPT\n", false)
                    .await;
            }
        }
        self.finish("Done.");
    }

    /// The task ID after the highest card in `.tenaz/tasks/`.
    fn next_task_id(&self) -> String {
        let highest = std::fs::read_dir(self.cwd.join(".tenaz/tasks"))
            .expect("the scripted bootstrap wrote .tenaz/tasks")
            .filter_map(|entry| {
                let name = entry.ok()?.file_name().into_string().ok()?;
                name.strip_prefix('T')?
                    .strip_suffix(".md")?
                    .parse::<u32>()
                    .ok()
            })
            .max()
            .unwrap_or(0);
        format!("T{:03}", highest + 1)
    }
}
