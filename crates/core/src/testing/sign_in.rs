//! Subscription agents' sign-in (ADR 0054) as a test gives it, and the
//! kinds asked.

use std::collections::BTreeMap;
use std::sync::Mutex;

use async_trait::async_trait;

use crate::ledger::HarnessKind;
use crate::ports::SignInCheck;
use crate::sign_in::{SignIn, SignInError};

/// Agents signed in as a test says, keeping each kind asked: one the test
/// names no answer for is signed in to its subscription.
#[derive(Debug, Default)]
pub struct SignedIn {
    answers: BTreeMap<HarnessKind, Result<SignIn, SignInError>>,
    asked: Mutex<Vec<HarnessKind>>,
}

impl SignedIn {
    /// The agent `kind` answers `found`.
    #[must_use]
    pub fn answering(mut self, kind: HarnessKind, found: Result<SignIn, SignInError>) -> Self {
        self.answers.insert(kind, found);
        self
    }

    /// The kinds asked, in order.
    pub fn asked(&self) -> Vec<HarnessKind> {
        self.asked.lock().unwrap().clone()
    }
}

#[async_trait]
impl SignInCheck for SignedIn {
    async fn sign_in(&self, kind: HarnessKind) -> Result<SignIn, SignInError> {
        self.asked.lock().unwrap().push(kind);
        self.answers
            .get(&kind)
            .cloned()
            .unwrap_or(Ok(SignIn::Subscription))
    }
}
