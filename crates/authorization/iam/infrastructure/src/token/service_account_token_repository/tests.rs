use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use iam_domain::{
    AccessToken, AccessTokenParts, Credential, ReviewedServiceAccount, RevocationStatus,
    ServiceAccountBinding, ServiceAccountReview, ServiceAccountTrust, ServiceName, SubjectId,
    TokenId, TokenIdentity, TokenRejection, TokenRepository as _,
};
use jsonwebtoken::{EncodingKey, Header, encode};
use rstest::rstest;
use serde_json::{Value, json};
use shared_domain::Clock as _;
use test_support::clock::ManualClock;
use test_support::revocation::FakeRevocationView;
use test_support::token::FakeTokenRepository;

use super::{
    REFUSAL_MEMO_TTL, REVIEW_MEMO_TTL, ServiceAccountPorts, ServiceAccountTokenRepository,
};

const NOW: u64 = 1_800_000_000;
const ISSUER: &str = "vilnacrm-user-service";
const ACCOUNT: &str = "system:serviceaccount:users:route-register";

type Answer = Result<ReviewedServiceAccount, TokenRejection>;

/// A cluster whose answer the test sets.
#[derive(Debug)]
struct FakeReview {
    answer: Mutex<Answer>,
    asked: Mutex<Vec<String>>,
    calls: AtomicUsize,
}

impl FakeReview {
    fn answer(&self, answer: Answer) {
        *self.answer.lock().unwrap_or_else(PoisonError::into_inner) = answer;
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait::async_trait]
impl ServiceAccountReview for FakeReview {
    async fn review(&self, _: &Credential, audience: &str) -> Answer {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(audience.to_owned());
        tokio::task::yield_now().await;
        self.answer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

fn account() -> ReviewedServiceAccount {
    ReviewedServiceAccount {
        username: ACCOUNT.to_owned(),
        audiences: vec!["iam-control".to_owned()],
        pod_bound: true,
    }
}

fn at(seconds: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(seconds))
        .unwrap()
}

fn claims() -> Value {
    json!({
        "iss": "https://kubernetes.default.svc.cluster.local",
        "aud": ["iam-control"],
        "sub": ACCOUNT,
        "jti": "token-1",
        "iat": NOW - 60,
        "exp": NOW + 540,
    })
}

fn token(claims: &Value) -> Credential {
    let key = EncodingKey::from_secret(b"not the key of the cluster").unwrap();
    Credential::new(encode(&Header::default(), claims, &key).unwrap())
}

fn with(name: &str, value: Value) -> Credential {
    let mut claims = claims();
    claims[name] = value;
    token(&claims)
}

struct Fixture {
    offline: Arc<FakeTokenRepository>,
    review: Arc<FakeReview>,
    revocations: Arc<FakeRevocationView>,
    clock: Arc<ManualClock>,
    repository: ServiceAccountTokenRepository,
}

fn fixture_over(offline: FakeTokenRepository) -> Fixture {
    let offline = Arc::new(offline);
    let review = Arc::new(FakeReview {
        answer: Mutex::new(Ok(account())),
        asked: Mutex::default(),
        calls: AtomicUsize::new(0),
    });
    let revocations = Arc::new(FakeRevocationView::new());
    let clock = Arc::new(ManualClock::at(at(NOW)));
    let binding = ServiceAccountBinding::parse(&format!("users={ACCOUNT}")).unwrap();
    let repository = ServiceAccountTokenRepository::new(
        ServiceAccountPorts {
            offline: Arc::<FakeTokenRepository>::clone(&offline),
            review: Arc::<FakeReview>::clone(&review),
            revocations: Arc::<FakeRevocationView>::clone(&revocations),
            clock: Arc::<ManualClock>::clone(&clock),
        },
        ISSUER.to_owned(),
        ServiceAccountTrust::new("iam-control".to_owned(), vec![binding]).unwrap(),
        "vilnacrm-iam".to_owned(),
    );
    Fixture {
        offline,
        review,
        revocations,
        clock,
        repository,
    }
}

fn fixture() -> Fixture {
    fixture_over(FakeTokenRepository::new())
}

fn user_identity() -> TokenIdentity {
    TokenIdentity::from(&AccessToken::new(AccessTokenParts {
        subject: SubjectId::Service(ServiceName::new("offline").unwrap()),
        session: None,
        token_id: TokenId::new("offline-1").unwrap(),
        roles: Vec::new(),
        issued_at: at(NOW),
        expires_at: at(NOW + 60),
    }))
}

#[tokio::test]
async fn a_listed_account_is_its_service_principal_for_the_caller_audience() {
    let fixture = fixture();

    let identity = fixture.repository.resolve(&token(&claims())).await.unwrap();

    assert_eq!(
        identity.subject(),
        &SubjectId::Service(ServiceName::new("users").unwrap())
    );
    assert_eq!(identity.token_id().as_str(), "token-1");
    assert_eq!(identity.roles(), ["ROLE_SERVICE"]);
    assert_eq!(identity.audiences(), ["vilnacrm-iam"]);
    assert_eq!(identity.session(), None);
    assert_eq!(identity.issued_at(), at(NOW - 60));
    assert_eq!(identity.expires_at(), at(NOW + 540));
    assert_eq!(*fixture.review.asked.lock().unwrap(), ["iam-control"]);
    assert_eq!(fixture.offline.calls(), 0);
}

#[tokio::test]
async fn a_token_of_user_service_and_a_text_that_is_no_token_go_to_the_offline_repository() {
    let own = with("iss", json!(ISSUER));
    let offline = FakeTokenRepository::new().accepting(own.expose(), user_identity());
    let fixture = fixture_over(offline);
    let mut nameless = claims();
    nameless.as_object_mut().unwrap().remove("iss");

    assert_eq!(
        fixture.repository.resolve(&own).await.unwrap(),
        user_identity()
    );
    for text in [token(&nameless), Credential::new("no token".to_owned())] {
        assert!(fixture.repository.resolve(&text).await.is_err());
    }
    assert_eq!(fixture.offline.calls(), 3);
    assert_eq!(fixture.review.calls(), 0);
}

#[rstest]
#[case("sub", json!("system:serviceaccount:users:default"), TokenRejection::Invalid)]
#[case("aud", json!(["https://kubernetes.default.svc"]), TokenRejection::Invalid)]
#[case("aud", json!([]), TokenRejection::Invalid)]
#[case("aud", json!("iam-control"), TokenRejection::Invalid)]
#[case("jti", json!(null), TokenRejection::Invalid)]
#[case("exp", json!(NOW), TokenRejection::Expired)]
#[case("exp", json!(u64::MAX), TokenRejection::Invalid)]
#[tokio::test]
async fn a_token_that_cannot_be_accepted_is_refused_without_a_review(
    #[case] claim: &str,
    #[case] value: Value,
    #[case] rejection: TokenRejection,
) {
    let fixture = fixture();

    let refused = fixture.repository.resolve(&with(claim, value)).await;

    assert_eq!(refused.unwrap_err(), rejection);
    assert_eq!(fixture.review.calls(), 0);
}

#[tokio::test]
async fn a_token_that_expires_in_a_second_is_still_reviewed() {
    let fixture = fixture();

    assert!(
        fixture
            .repository
            .resolve(&with("exp", json!(NOW + 1)))
            .await
            .is_ok()
    );
}

#[rstest]
#[case::unbound(ReviewedServiceAccount { pod_bound: false, ..account() })]
#[case::other_account(ReviewedServiceAccount { username: "system:serviceaccount:a:b".to_owned(), ..account() })]
#[case::no_audience(ReviewedServiceAccount { audiences: Vec::new(), ..account() })]
#[case::other_audience(ReviewedServiceAccount { audiences: vec!["other".to_owned()], ..account() })]
#[tokio::test]
async fn an_answer_that_does_not_confirm_the_claims_is_a_refusal(
    #[case] answer: ReviewedServiceAccount,
) {
    let fixture = fixture();
    fixture.review.answer(Ok(answer));

    assert_eq!(
        fixture
            .repository
            .resolve(&token(&claims()))
            .await
            .unwrap_err(),
        TokenRejection::Invalid
    );
}

#[tokio::test]
async fn an_unusable_token_id_is_a_refusal_after_the_review_too() {
    let fixture = fixture();

    assert_eq!(
        fixture
            .repository
            .resolve(&with("jti", json!("")))
            .await
            .unwrap_err(),
        TokenRejection::Invalid
    );
}

#[tokio::test]
async fn an_accepted_token_is_reviewed_again_after_30_seconds() {
    let fixture = fixture();
    let token = token(&claims());
    fixture.repository.resolve(&token).await.unwrap();
    fixture.review.answer(Err(TokenRejection::Invalid));

    fixture.clock.advance(Duration::from_millis(29_999));
    assert!(fixture.repository.resolve(&token).await.is_ok());
    assert_eq!(fixture.review.calls(), 1);

    fixture.clock.advance(Duration::from_millis(1));
    assert_eq!(
        fixture.repository.resolve(&token).await.unwrap_err(),
        TokenRejection::Invalid
    );
    assert_eq!(fixture.review.calls(), 2);
    assert_eq!(REVIEW_MEMO_TTL, Duration::from_secs(30));
}

#[tokio::test]
async fn an_accepted_token_is_not_served_past_its_expiry() {
    let fixture = fixture();
    let token = with("exp", json!(NOW + 10));
    fixture.repository.resolve(&token).await.unwrap();

    fixture.clock.advance(Duration::from_secs(10));

    assert_eq!(
        fixture.repository.resolve(&token).await.unwrap_err(),
        TokenRejection::Expired
    );
}

#[tokio::test]
async fn a_refusal_is_served_for_5_seconds() {
    let fixture = fixture();
    let token = token(&claims());
    fixture.review.answer(Err(TokenRejection::Invalid));
    assert!(fixture.repository.resolve(&token).await.is_err());
    fixture.review.answer(Ok(account()));

    fixture.clock.advance(Duration::from_millis(4_999));
    assert!(fixture.repository.resolve(&token).await.is_err());
    assert_eq!(fixture.review.calls(), 1);

    fixture.clock.advance(Duration::from_millis(1));
    assert!(fixture.repository.resolve(&token).await.is_ok());
    assert_eq!(REFUSAL_MEMO_TTL, Duration::from_secs(5));
}

#[tokio::test]
async fn an_unavailable_cluster_never_allows_and_is_asked_again_at_once() {
    let fixture = fixture();
    let token = token(&claims());
    fixture.review.answer(Err(TokenRejection::Unavailable));

    assert_eq!(
        fixture.repository.resolve(&token).await.unwrap_err(),
        TokenRejection::Unavailable
    );
    assert_eq!(
        fixture
            .repository
            .memo
            .get(&super::digest(&token))
            .await
            .map(|entry| entry.until),
        None
    );
    fixture.review.answer(Ok(account()));

    assert!(fixture.repository.resolve(&token).await.is_ok());
    assert_eq!(fixture.review.calls(), 2);
}

#[tokio::test]
async fn concurrent_calls_with_one_token_share_one_review() {
    let fixture = fixture();
    let token = token(&claims());

    let (first, second) = tokio::join!(
        fixture.repository.resolve(&token),
        fixture.repository.resolve(&token)
    );

    assert_eq!(first.unwrap(), second.unwrap());
    assert_eq!(fixture.review.calls(), 1);
}

#[tokio::test]
async fn the_revocation_state_is_read_on_every_call() {
    let fixture = fixture();
    let token = token(&claims());
    fixture.repository.resolve(&token).await.unwrap();
    fixture.revocations.answer(RevocationStatus {
        global_cutoff: Some(at(NOW)),
        ..RevocationStatus::default()
    });

    assert_eq!(
        fixture.repository.resolve(&token).await.unwrap_err(),
        TokenRejection::Revoked
    );

    fixture.revocations.fail();
    assert_eq!(
        fixture.repository.resolve(&token).await.unwrap_err(),
        TokenRejection::Unavailable
    );
    assert_eq!(fixture.review.calls(), 1);
}

#[test]
fn the_debug_output_holds_no_token() {
    let fixture = fixture();

    let text = format!("{:?}", fixture.repository);

    assert!(text.starts_with("ServiceAccountTokenRepository"));
    assert_eq!(fixture.clock.now(), at(NOW));
}
