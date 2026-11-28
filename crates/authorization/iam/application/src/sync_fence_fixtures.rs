//! Doubles of the pod list and the applied-version poll for the tests of Sync-Fence.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use iam_domain::{AppliedPoller, AppliedRequest, GatewayPod, PodAnswer, PodListError, PodLister};

#[derive(Debug, Default)]
pub(crate) struct FakeLister {
    pub(crate) pods: Mutex<Vec<GatewayPod>>,
    pub(crate) failing: bool,
}

#[async_trait::async_trait]
impl PodLister for FakeLister {
    async fn list(&self) -> Result<Vec<GatewayPod>, PodListError> {
        if self.failing {
            return Err(PodListError("the API is down".into()));
        }
        Ok(self.pods.lock().unwrap().clone())
    }
}

/// How a fake pod answers.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Behaviour {
    Answers(Option<Duration>),
    /// The pod is reachable but does not hold the version yet.
    Unanswered,
    Paused,
}

#[derive(Debug, Default)]
pub(crate) struct FakePoller {
    behaviours: Mutex<HashMap<String, Behaviour>>,
    calls: Mutex<Vec<(String, i64)>>,
}

impl FakePoller {
    pub(crate) fn behave(&self, pod: &str, behaviour: Behaviour) {
        self.behaviours
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(pod.to_owned(), behaviour);
    }

    pub(crate) fn calls_of(&self, pod: &str) -> Vec<i64> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(name, _version)| name == pod)
            .map(|(_name, version)| *version)
            .collect()
    }
}

#[async_trait::async_trait]
impl AppliedPoller for FakePoller {
    async fn poll(&self, pod: &GatewayPod, request: AppliedRequest) -> PodAnswer {
        self.calls
            .lock()
            .unwrap()
            .push((pod.name().to_owned(), request.at_least.value()));
        let behaviour = self
            .behaviours
            .lock()
            .unwrap()
            .get(pod.name())
            .copied()
            .unwrap_or(Behaviour::Answers(None));
        match behaviour {
            Behaviour::Answers(hard_bound) => PodAnswer::Applied { hard_bound },
            Behaviour::Unanswered => PodAnswer::Unanswered { hard_bound: None },
            Behaviour::Paused => std::future::pending().await,
        }
    }
}
