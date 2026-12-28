use std::sync::Arc;
use std::time::{Duration, SystemTime};

use iam_domain::{
    ChangeStatement, EntityVersion, GatewayStatement, IamUnitOfWork, UpstreamFields, UpstreamId,
    UpstreamParts, UpstreamProtocol, UpstreamSettingsDraft,
};
use shared_domain::{Command as _, CommandHandler as _};
use test_support::clock::FixedClock;
use test_support::id::SequenceUuidGenerator;
use test_support::unit_of_work::FakeIamUnitOfWork;
use test_support::upstream::FakeUpstreamRepository;

use super::{SeedServiceUpstreamCommand, SeedServiceUpstreamCommandHandler};
use crate::error::IamError;

fn fields(service: &str, catalog: &str) -> UpstreamFields {
    let draft = UpstreamSettingsDraft {
        namespace: "users".to_owned(),
        service_name: service.to_owned(),
        catalog_service: catalog.to_owned(),
        port: 8080,
        protocol: UpstreamProtocol::Http1,
        forward_credentials: true,
        connect_timeout_ms: 1_000,
        response_timeout_ms: 30_000,
        concurrency_limit: 1_024,
        retry_budget_percent: 0,
        outlier_threshold: 5,
    };
    UpstreamFields::new("users", &draft).unwrap()
}

fn stored(fields: UpstreamFields, system: bool) -> UpstreamParts {
    let (name, settings) = fields.into_parts();
    UpstreamParts {
        id: UpstreamId::parse("0190f2a8-7b3c-7d4e-8f10-1234567890cf").unwrap(),
        name,
        settings,
        system,
        version: EntityVersion::INITIAL,
        created_at: SystemTime::UNIX_EPOCH,
        updated_at: SystemTime::UNIX_EPOCH,
        deleted_at: None,
    }
}

/// Seeds the reviewed upstream `users-web` over `existing`; returns what was committed as the
/// audited action, the actor and the upstream.
async fn seeded(
    existing: Vec<UpstreamParts>,
    iam_namespace: Option<&str>,
) -> Result<Vec<(String, String, UpstreamParts)>, IamError> {
    let unit_of_work = Arc::new(FakeIamUnitOfWork::new());
    let committing: Arc<dyn IamUnitOfWork> = Arc::<FakeIamUnitOfWork>::clone(&unit_of_work);
    let now = SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_hours(500_000))
        .unwrap();
    let handler = SeedServiceUpstreamCommandHandler::new(
        Arc::new(FakeUpstreamRepository::holding(existing)),
        committing,
        Arc::new(FixedClock::at(now)),
        Arc::new(SequenceUuidGenerator::starting_at(1)),
    );
    handler
        .handle(SeedServiceUpstreamCommand {
            fields: fields("users-web", "users"),
            iam_namespace: iam_namespace.map(str::to_owned),
        })
        .await?;
    Ok(unit_of_work
        .committed()
        .iter()
        .map(|change| {
            let audit = change.parts().audit.parts();
            let [ChangeStatement::SaveGateway(statement)] = change.parts().statements.as_slice()
            else {
                panic!("one gateway statement expected");
            };
            let GatewayStatement::Upstream(statement) = statement.as_ref() else {
                panic!("an upstream statement expected");
            };
            (
                audit.action.as_str().to_owned(),
                audit.actor.to_string(),
                statement.upstream().clone(),
            )
        })
        .collect())
}

#[test]
fn the_command_is_named_after_its_type() {
    assert_eq!(
        SeedServiceUpstreamCommand::NAME,
        "SeedServiceUpstreamCommand"
    );
}

#[tokio::test]
async fn an_absent_upstream_is_inserted_as_a_system_entry() {
    let changes = seeded(Vec::new(), None).await.unwrap();

    let [(action, actor, upstream)] = changes.as_slice() else {
        panic!("one change expected: {changes:?}");
    };
    assert_eq!(action, "upstream.create");
    assert_eq!(actor, "system:bootstrap");
    assert!(upstream.system);
    assert_eq!(upstream.name.as_str(), "users");
    assert_eq!(upstream.settings, *fields("users-web", "users").settings());
}

#[tokio::test]
async fn an_upstream_in_its_reviewed_state_is_not_changed() {
    let existing = stored(fields("users-web", "users"), true);

    assert_eq!(seeded(vec![existing], None).await.unwrap(), Vec::new());
}

#[tokio::test]
async fn another_setting_or_a_caller_s_entry_returns_to_the_reviewed_state() {
    for existing in [
        stored(fields("users-old", "users"), true),
        stored(fields("users-web", "users"), false),
    ] {
        let id = existing.id;

        let changes = seeded(vec![existing], None).await.unwrap();

        let [(action, _actor, upstream)] = changes.as_slice() else {
            panic!("one change expected: {changes:?}");
        };
        assert_eq!(action, "upstream.update");
        assert_eq!(upstream.id, id);
        assert!(upstream.system);
        assert_eq!(upstream.settings.service_name(), "users-web");
        assert_eq!(upstream.version, EntityVersion::new(2).unwrap());
    }
}

#[tokio::test]
async fn an_upstream_of_another_service_is_not_taken_over() {
    let existing = stored(fields("notes-web", "notes"), false);

    let refusal = seeded(vec![existing], None).await.unwrap_err();

    assert!(
        matches!(&refusal, IamError::SeedConflict(entry) if entry.starts_with("upstream users (")),
        "{refusal:?}"
    );
}

#[tokio::test]
async fn the_namespace_of_iam_is_no_target() {
    let refusal = seeded(Vec::new(), Some("users")).await.unwrap_err();

    assert!(matches!(refusal, IamError::Invalid(_)), "{refusal:?}");
}
