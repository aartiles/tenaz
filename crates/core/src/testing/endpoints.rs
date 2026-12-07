//! Other endpoints (ADR 0049) as a test gives them: what each lists, or
//! how it fails, and how often it was asked.

use std::collections::BTreeMap;
use std::sync::Mutex;

use async_trait::async_trait;

use crate::ports::{EndpointCheck, EndpointCheckError};

/// Endpoints that answer as a test says, keeping each name asked. Each
/// `listing` or `failing` of a name adds its next answer, and its last
/// answer is given again from then on.
#[derive(Debug, Default)]
pub struct ListedEndpoints {
    answers: BTreeMap<String, Vec<Result<Vec<String>, EndpointCheckError>>>,
    asked: Mutex<Vec<String>>,
}

impl ListedEndpoints {
    /// The endpoint `name` lists `models`.
    #[must_use]
    pub fn listing(mut self, name: &str, models: &[&str]) -> Self {
        let models = models.iter().map(|m| (*m).to_owned()).collect();
        self.answers
            .entry(name.to_owned())
            .or_default()
            .push(Ok(models));
        self
    }

    /// The endpoint `name` fails with `error`.
    #[must_use]
    pub fn failing(mut self, name: &str, error: EndpointCheckError) -> Self {
        self.answers
            .entry(name.to_owned())
            .or_default()
            .push(Err(error));
        self
    }

    /// The names asked, in order.
    pub fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

#[async_trait]
impl EndpointCheck for ListedEndpoints {
    async fn models(&self, name: &str) -> Result<Vec<String>, EndpointCheckError> {
        let times = {
            let mut asked = self.asked.lock().unwrap();
            asked.push(name.to_owned());
            asked.iter().filter(|n| *n == name).count()
        };
        let answers = self.answers.get(name).map_or(&[][..], Vec::as_slice);
        answers
            .get(times - 1)
            .or(answers.last())
            .cloned()
            .unwrap_or_else(|| Err(EndpointCheckError::Unreachable("no such endpoint".into())))
    }
}
