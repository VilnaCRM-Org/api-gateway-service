use std::error::Error as _;

use super::RateLimitStoreError;

#[test]
fn an_unavailable_store_chains_its_cause() {
    let unavailable = RateLimitStoreError::Unavailable("valkey is down".into());

    assert_eq!(
        unavailable.to_string(),
        "the rate limit store is unavailable"
    );
    assert_eq!(unavailable.source().unwrap().to_string(), "valkey is down");
}

mod check_all {
    use std::future::Future;
    use std::pin::pin;
    use std::sync::Mutex;
    use std::task::{Context, Poll, Waker};
    use std::time::Duration;

    use shared_domain::Uuid;

    use crate::port::rate_limit_store::{RateCheck, RateLimitStore, RateLimitStoreError};
    use crate::rate_limit::decision::RateDecision;
    use crate::rate_limit::key::{RateKey, RateKeyParts};
    use crate::rate_limit::rule::RateDecisionRule;
    use crate::value_object::identifier::RatePolicyId;
    use crate::{RateKeyKind, RequestDigest, RequestDigester};

    #[derive(Debug)]
    struct ZeroDigester;

    impl RequestDigester for ZeroDigester {
        fn digest(&self, _canonical: &str) -> RequestDigest {
            RequestDigest::from_bytes([0; RequestDigest::LENGTH])
        }
    }

    /// A store that answers each policy from a script and records the policies it was asked.
    #[derive(Debug)]
    struct Scripted {
        answers: Vec<(RatePolicyId, Result<RateDecision, ()>)>,
        asked: Mutex<Vec<RatePolicyId>>,
    }

    #[async_trait::async_trait]
    impl RateLimitStore for Scripted {
        async fn check(
            &self,
            policy_id: &RatePolicyId,
            _key: &RateKey,
            _rule: &RateDecisionRule,
        ) -> Result<RateDecision, RateLimitStoreError> {
            self.asked.lock().unwrap().push(*policy_id);
            let answer = self
                .answers
                .iter()
                .find(|(id, _answer)| id == policy_id)
                .map(|(_id, answer)| *answer)
                .unwrap();
            answer.map_err(|()| RateLimitStoreError::Unavailable("down".into()))
        }
    }

    fn policy(number: u128) -> RatePolicyId {
        RatePolicyId::from_uuid(
            Uuid::parse(&format!("00000000-0000-7000-8000-{number:012}")).unwrap(),
        )
    }

    /// Polls `future` once: every store of these tests answers at once.
    fn ready<F: Future>(future: F) -> F::Output {
        match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(output) => output,
            Poll::Pending => panic!("the store did not answer at once"),
        }
    }

    fn checked(
        answers: Vec<(RatePolicyId, Result<RateDecision, ()>)>,
    ) -> (Result<RateDecision, RateLimitStoreError>, Vec<RatePolicyId>) {
        let ids: Vec<RatePolicyId> = answers.iter().map(|(id, _answer)| *id).collect();
        let store = Scripted {
            answers,
            asked: Mutex::new(Vec::new()),
        };
        let parts = RateKeyParts {
            ip: Some("10.0.0.1"),
            ..RateKeyParts::default()
        };
        let key = RateKey::new(RateKeyKind::Ip, &parts, &ZeroDigester).unwrap();
        let rule = RateDecisionRule::new(10, Duration::from_secs(1), 0);
        let checks: Vec<RateCheck<'_>> = ids
            .iter()
            .map(|policy_id| RateCheck {
                policy_id,
                key: &key,
                rule: &rule,
            })
            .collect();
        let decision = ready(store.check_all(&checks));
        let asked = store.asked.into_inner().unwrap();
        (decision, asked)
    }

    #[test]
    fn a_request_every_policy_admits_is_admitted_after_asking_each() {
        let (decision, asked) = checked(vec![
            (policy(1), Ok(RateDecision::Admit)),
            (policy(2), Ok(RateDecision::Admit)),
        ]);

        assert_eq!(decision.unwrap(), RateDecision::Admit);
        assert_eq!(asked, [policy(1), policy(2)]);
    }

    #[test]
    fn the_first_policy_that_rejects_ends_the_decision() {
        let rejected = RateDecision::Reject {
            retry_after: Duration::from_secs(3),
        };
        let (decision, asked) = checked(vec![
            (policy(1), Ok(RateDecision::Admit)),
            (policy(2), Ok(rejected)),
            (policy(3), Ok(RateDecision::Admit)),
        ]);

        assert_eq!(decision.unwrap(), rejected);
        assert_eq!(asked, [policy(1), policy(2)]);
    }

    #[test]
    fn a_store_that_cannot_decide_one_policy_cannot_decide_the_request() {
        let (decision, asked) = checked(vec![
            (policy(1), Err(())),
            (policy(2), Ok(RateDecision::Admit)),
        ]);

        assert!(matches!(decision, Err(RateLimitStoreError::Unavailable(_))));
        assert_eq!(asked, [policy(1)]);
    }

    #[test]
    fn a_stage_without_checks_is_admitted() {
        assert_eq!(checked(Vec::new()).0.unwrap(), RateDecision::Admit);
    }
}
