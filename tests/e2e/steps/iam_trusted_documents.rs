//! The steps of the trusted-document scenarios: the documents in the store and the audit records
//! that name a hash.

use cucumber::{given, then};

use crate::world::AppWorld;

/// Inserts `$1` trusted documents whose hashes are the sha256 of their text and returns how many
/// were inserted.
const SEED_DOCUMENTS: &str = "WITH inserted AS ( \
     INSERT INTO iam_trusted_documents (hash, client_name, document, created_by, created_at) \
     SELECT encode(sha256(convert_to(document, 'UTF8')), 'hex'), 'seeded', document, \
     'system:e2e', now() \
     FROM (SELECT 'query Seeded' || n || ' { me { id } }' AS document \
     FROM generate_series(1, $1::text::int) AS n) AS documents \
     RETURNING 1) SELECT count(*) FROM inserted";

/// The trusted documents in the store; `$1` is unused and only satisfies the bound value.
const DOCUMENTS: &str = "SELECT count(*) FROM iam_trusted_documents WHERE $1::text IS NOT NULL";

/// The committed audit records of an action whose target is a hash; the value holds both,
/// separated by `|`.
const RECORDS_FOR_HASH: &str = "SELECT count(*) FROM iam_security_audit_events \
     WHERE outcome = 'committed' AND action = split_part($1, '|', 1) \
     AND target_id = split_part($1, '|', 2)";

#[given(expr = "{int} trusted documents are registered")]
async fn documents_are_registered(world: &mut AppWorld, count: i64) {
    let inserted = world.count(SEED_DOCUMENTS, &count.to_string()).await;
    assert_eq!(inserted, count);
}

#[then(expr = "the store should hold {int} trusted document(s)")]
async fn store_holds_documents(world: &mut AppWorld, count: i64) {
    assert_eq!(world.count(DOCUMENTS, "").await, count);
}

#[then(expr = "the audit log should hold {int} committed {string} record(s) for the hash {string}")]
async fn records_for_hash(world: &mut AppWorld, count: i64, action: String, hash: String) {
    let value = format!("{action}|{hash}");
    assert_eq!(world.count(RECORDS_FOR_HASH, &value).await, count);
}
