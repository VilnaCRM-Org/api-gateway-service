use std::time::Duration;

use iam_domain::{PublicationReader as _, RepositoryError};
use sqlx::postgres::PgPoolOptions;

use super::PgPublicationReader;

#[tokio::test]
async fn a_read_against_an_unreachable_database_is_unavailable() {
    let pool = PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(50))
        .connect_lazy("postgres://iam:iam@127.0.0.1:1/iam")
        .unwrap();

    let error = PgPublicationReader::new(pool).publication().await;

    assert!(matches!(error, Err(RepositoryError::Unavailable(_))));
}
