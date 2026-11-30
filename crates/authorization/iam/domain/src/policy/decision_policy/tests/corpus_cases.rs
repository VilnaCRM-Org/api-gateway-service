//! The cases of the maintained decision corpus of FR-10 as plain data: every case names the policy,
//! the check and the one correct verdict.
//!
//! The file depends on nothing of the crate that includes it, so the unit tests of the domain
//! (`corpus.rs`) and the integration test of the service (`decision_corpus.rs`, Story 9.1) read the
//! same cases: the one decides them with the pure rule, the other through `PostgreSQL` and through the
//! policy snapshot. A new rule or a fixed defect adds a case here.

/// When an assignment of the corpus expires, relative to the decision instant.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Expiry {
    /// The assignment never expires.
    Never,
    /// It expired a minute before the decision instant.
    Passed,
    /// It expires exactly at the decision instant, which is already too late.
    AtNow,
    /// It expires a minute after the decision instant.
    Later,
}

/// One assignment: role, project (`None` for global) and expiry.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Assign(pub(crate) u8, pub(crate) Option<u8>, pub(crate) Expiry);

/// Why a case is denied.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Denial {
    /// No held grant covers a key.
    PermissionMissing,
    /// The keys are held, but not in the project, or not together in one.
    ScopeMissing,
}

/// The one correct verdict of a case.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Expect {
    /// Allowed everywhere.
    AllowAll,
    /// Allowed in the listed projects.
    AllowIn(&'static [u8]),
    /// Denied for the reason, with the listed keys.
    Deny(Denial, &'static [&'static str]),
}

/// One role of a case: `(role, active grants, orphaned grants)`.
pub(crate) type RoleSpec = (u8, &'static [&'static str], &'static [&'static str]);

/// One corpus case.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Case {
    /// What the case shows.
    pub(crate) name: &'static str,
    /// The roles, with their grants.
    pub(crate) roles: &'static [RoleSpec],
    /// The assignments of the subject.
    pub(crate) assignments: &'static [Assign],
    /// `(key, sensitive)`.
    pub(crate) keys: &'static [(&'static str, bool)],
    /// The project of the check, when it names one.
    pub(crate) project: Option<u8>,
    /// The correct verdict.
    pub(crate) expect: Expect,
}

const ORDER: &str = "gql:orders:Query.order";
const CANCEL: &str = "gql:orders:Mutation.cancelOrder";
const LIST: &str = "rest:orders:GET /api/orders";
const CREATE: &str = "rest:orders:POST /api/orders";
const INTROSPECT: &str = "gql:orders:__introspection";
const INVOICE: &str = "rest:billing:GET /api/invoices";
const IAM_ROLES: &str = "rest:iam:POST /api/roles";
const IAM_CREATE_ROLE: &str = "gql:iam:Mutation.createRole";

pub(crate) const CORPUS: &[Case] = &[
    Case {
        name: "exact key, global assignment",
        roles: &[(1, &[LIST], &[])],
        assignments: &[Assign(1, None, Expiry::Never)],
        keys: &[(LIST, false)],
        project: None,
        expect: Expect::AllowAll,
    },
    Case {
        name: "exact key, global assignment, project given",
        roles: &[(1, &[LIST], &[])],
        assignments: &[Assign(1, None, Expiry::Never)],
        keys: &[(LIST, false)],
        project: Some(7),
        expect: Expect::AllowAll,
    },
    Case {
        name: "method wildcard covers the method",
        roles: &[(1, &["rest:orders:GET *"], &[])],
        assignments: &[Assign(1, None, Expiry::Never)],
        keys: &[(LIST, false)],
        project: None,
        expect: Expect::AllowAll,
    },
    Case {
        name: "method wildcard misses another method",
        roles: &[(1, &["rest:orders:GET *"], &[])],
        assignments: &[Assign(1, None, Expiry::Never)],
        keys: &[(CREATE, false)],
        project: None,
        expect: Expect::Deny(Denial::PermissionMissing, &[CREATE]),
    },
    Case {
        name: "service wildcard covers every REST key of the service",
        roles: &[(1, &["rest:orders:*"], &[])],
        assignments: &[Assign(1, None, Expiry::Never)],
        keys: &[(LIST, false), (CREATE, false)],
        project: None,
        expect: Expect::AllowAll,
    },
    Case {
        name: "service wildcard misses another service",
        roles: &[(1, &["rest:orders:*"], &[])],
        assignments: &[Assign(1, None, Expiry::Never)],
        keys: &[(INVOICE, false)],
        project: None,
        expect: Expect::Deny(Denial::PermissionMissing, &[INVOICE]),
    },
    Case {
        name: "REST wildcard misses GraphQL keys",
        roles: &[(1, &["rest:orders:*"], &[])],
        assignments: &[Assign(1, None, Expiry::Never)],
        keys: &[(ORDER, false)],
        project: None,
        expect: Expect::Deny(Denial::PermissionMissing, &[ORDER]),
    },
    Case {
        name: "type wildcard covers a field of the type",
        roles: &[(1, &["gql:orders:Query.*"], &[])],
        assignments: &[Assign(1, None, Expiry::Never)],
        keys: &[(ORDER, false)],
        project: None,
        expect: Expect::AllowAll,
    },
    Case {
        name: "type wildcard misses another type",
        roles: &[(1, &["gql:orders:Query.*"], &[])],
        assignments: &[Assign(1, None, Expiry::Never)],
        keys: &[(CANCEL, false)],
        project: None,
        expect: Expect::Deny(Denial::PermissionMissing, &[CANCEL]),
    },
    Case {
        name: "type wildcard misses introspection",
        roles: &[(1, &["gql:orders:Query.*"], &[])],
        assignments: &[Assign(1, None, Expiry::Never)],
        keys: &[(INTROSPECT, false)],
        project: None,
        expect: Expect::Deny(Denial::PermissionMissing, &[INTROSPECT]),
    },
    Case {
        name: "GraphQL service wildcard covers introspection",
        roles: &[(1, &["gql:orders:*"], &[])],
        assignments: &[Assign(1, None, Expiry::Never)],
        keys: &[(INTROSPECT, false), (ORDER, false)],
        project: None,
        expect: Expect::AllowAll,
    },
    Case {
        name: "service wildcard never covers a sensitive REST key",
        roles: &[(1, &["rest:orders:*"], &[])],
        assignments: &[Assign(1, None, Expiry::Never)],
        keys: &[(CREATE, true)],
        project: None,
        expect: Expect::Deny(Denial::PermissionMissing, &[CREATE]),
    },
    Case {
        name: "type wildcard never covers a sensitive field",
        roles: &[(1, &["gql:orders:Mutation.*", "gql:orders:*"], &[])],
        assignments: &[Assign(1, None, Expiry::Never)],
        keys: &[(CANCEL, true)],
        project: None,
        expect: Expect::Deny(Denial::PermissionMissing, &[CANCEL]),
    },
    Case {
        name: "exact grant of a sensitive key allows",
        roles: &[(1, &[CANCEL], &[])],
        assignments: &[Assign(1, None, Expiry::Never)],
        keys: &[(CANCEL, true)],
        project: None,
        expect: Expect::AllowAll,
    },
    Case {
        name: "project assignment, matching project",
        roles: &[(1, &[ORDER], &[])],
        assignments: &[Assign(1, Some(1), Expiry::Never)],
        keys: &[(ORDER, false)],
        project: Some(1),
        expect: Expect::AllowIn(&[1]),
    },
    Case {
        name: "project assignment, other project",
        roles: &[(1, &[ORDER], &[])],
        assignments: &[Assign(1, Some(1), Expiry::Never)],
        keys: &[(ORDER, false)],
        project: Some(2),
        expect: Expect::Deny(Denial::ScopeMissing, &[ORDER]),
    },
    Case {
        name: "project assignments, no project: scopes list the projects",
        roles: &[(1, &[ORDER], &[])],
        assignments: &[
            Assign(1, Some(1), Expiry::Never),
            Assign(1, Some(2), Expiry::Never),
        ],
        keys: &[(ORDER, false)],
        project: None,
        expect: Expect::AllowIn(&[1, 2]),
    },
    Case {
        name: "global beside project assignment reports all",
        roles: &[(1, &[ORDER], &[]), (2, &["gql:orders:*"], &[])],
        assignments: &[
            Assign(1, Some(1), Expiry::Never),
            Assign(2, None, Expiry::Never),
        ],
        keys: &[(ORDER, false)],
        project: None,
        expect: Expect::AllowAll,
    },
    Case {
        name: "assignment expired before now",
        roles: &[(1, &[ORDER], &[])],
        assignments: &[Assign(1, None, Expiry::Passed)],
        keys: &[(ORDER, false)],
        project: None,
        expect: Expect::Deny(Denial::PermissionMissing, &[ORDER]),
    },
    Case {
        name: "assignment expiring exactly now",
        roles: &[(1, &[ORDER], &[])],
        assignments: &[Assign(1, None, Expiry::AtNow)],
        keys: &[(ORDER, false)],
        project: None,
        expect: Expect::Deny(Denial::PermissionMissing, &[ORDER]),
    },
    Case {
        name: "assignment expiring later",
        roles: &[(1, &[ORDER], &[])],
        assignments: &[Assign(1, Some(3), Expiry::Later)],
        keys: &[(ORDER, false)],
        project: Some(3),
        expect: Expect::AllowIn(&[3]),
    },
    Case {
        name: "expired global assignment leaves the project one",
        roles: &[(1, &[ORDER], &[])],
        assignments: &[
            Assign(1, None, Expiry::Passed),
            Assign(1, Some(1), Expiry::Never),
        ],
        keys: &[(ORDER, false)],
        project: Some(2),
        expect: Expect::Deny(Denial::ScopeMissing, &[ORDER]),
    },
    Case {
        name: "orphaned exact grant",
        roles: &[(1, &[], &[ORDER])],
        assignments: &[Assign(1, None, Expiry::Never)],
        keys: &[(ORDER, false)],
        project: None,
        expect: Expect::Deny(Denial::PermissionMissing, &[ORDER]),
    },
    Case {
        name: "orphaned wildcard grant",
        roles: &[(1, &[], &["gql:orders:*"])],
        assignments: &[Assign(1, None, Expiry::Never)],
        keys: &[(ORDER, false)],
        project: None,
        expect: Expect::Deny(Denial::PermissionMissing, &[ORDER]),
    },
    Case {
        name: "orphaned grant beside an active one of another role",
        roles: &[(1, &[], &[ORDER]), (2, &[ORDER], &[])],
        assignments: &[
            Assign(1, None, Expiry::Never),
            Assign(2, Some(5), Expiry::Never),
        ],
        keys: &[(ORDER, false)],
        project: None,
        expect: Expect::AllowIn(&[5]),
    },
    Case {
        name: "no assignment",
        roles: &[(1, &[ORDER], &[])],
        assignments: &[],
        keys: &[(ORDER, false)],
        project: None,
        expect: Expect::Deny(Denial::PermissionMissing, &[ORDER]),
    },
    Case {
        name: "assignment of an unknown role",
        roles: &[],
        assignments: &[Assign(9, None, Expiry::Never)],
        keys: &[(ORDER, false)],
        project: None,
        expect: Expect::Deny(Denial::PermissionMissing, &[ORDER]),
    },
    Case {
        name: "several keys, one missing",
        roles: &[(1, &[ORDER], &[])],
        assignments: &[Assign(1, None, Expiry::Never)],
        keys: &[(ORDER, false), (CANCEL, false)],
        project: None,
        expect: Expect::Deny(Denial::PermissionMissing, &[CANCEL]),
    },
    Case {
        name: "several keys held in disjoint projects",
        roles: &[(1, &[ORDER], &[]), (2, &[CANCEL], &[])],
        assignments: &[
            Assign(1, Some(1), Expiry::Never),
            Assign(2, Some(2), Expiry::Never),
        ],
        keys: &[(ORDER, false), (CANCEL, false)],
        project: None,
        expect: Expect::Deny(Denial::ScopeMissing, &[ORDER, CANCEL]),
    },
    Case {
        name: "several keys held together in one project",
        roles: &[(1, &[ORDER], &[]), (2, &[CANCEL], &[])],
        assignments: &[
            Assign(1, Some(1), Expiry::Never),
            Assign(1, Some(2), Expiry::Never),
            Assign(2, Some(2), Expiry::Never),
        ],
        keys: &[(ORDER, false), (CANCEL, false)],
        project: None,
        expect: Expect::AllowIn(&[2]),
    },
    Case {
        name: "several keys, project lacks one",
        roles: &[(1, &[ORDER], &[]), (2, &[CANCEL], &[])],
        assignments: &[
            Assign(1, None, Expiry::Never),
            Assign(2, Some(2), Expiry::Never),
        ],
        keys: &[(ORDER, false), (CANCEL, false)],
        project: Some(1),
        expect: Expect::Deny(Denial::ScopeMissing, &[CANCEL]),
    },
    Case {
        name: "reserved wildcard-like key covers its family",
        roles: &[(1, &["iam:grant:*"], &[])],
        assignments: &[Assign(1, None, Expiry::Never)],
        keys: &[("iam:grant:orders", true)],
        project: None,
        expect: Expect::AllowAll,
    },
    Case {
        name: "reserved key misses another family",
        roles: &[(1, &["iam:grant:*"], &[])],
        assignments: &[Assign(1, None, Expiry::Never)],
        keys: &[("iam:grant:sensitive", true)],
        project: None,
        expect: Expect::Deny(Denial::PermissionMissing, &["iam:grant:sensitive"]),
    },
    Case {
        name: "a project assignment never holds a reserved key",
        roles: &[(1, &["iam:grant:*"], &[])],
        assignments: &[Assign(1, Some(1), Expiry::Never)],
        keys: &[("iam:grant:orders", true)],
        project: None,
        expect: Expect::Deny(Denial::PermissionMissing, &["iam:grant:orders"]),
    },
    Case {
        name: "a project assignment never holds an iam catalogue key",
        roles: &[(1, &[IAM_ROLES], &[])],
        assignments: &[Assign(1, Some(1), Expiry::Never)],
        keys: &[(IAM_ROLES, false)],
        project: Some(1),
        expect: Expect::Deny(Denial::PermissionMissing, &[IAM_ROLES]),
    },
    Case {
        name: "a project assignment never holds an iam catalogue key without a project",
        roles: &[(1, &["rest:iam:*"], &[])],
        assignments: &[Assign(1, Some(1), Expiry::Never)],
        keys: &[(IAM_ROLES, false)],
        project: None,
        expect: Expect::Deny(Denial::PermissionMissing, &[IAM_ROLES]),
    },
    Case {
        name: "a global assignment holds an iam catalogue key",
        roles: &[(1, &[IAM_ROLES], &[])],
        assignments: &[Assign(1, None, Expiry::Never)],
        keys: &[(IAM_ROLES, false)],
        project: Some(1),
        expect: Expect::AllowAll,
    },
    Case {
        name: "a global assignment holds an iam graphql key beside a project one",
        roles: &[(1, &["gql:iam:*"], &[])],
        assignments: &[
            Assign(1, Some(1), Expiry::Never),
            Assign(1, None, Expiry::Never),
        ],
        keys: &[(IAM_CREATE_ROLE, false)],
        project: Some(2),
        expect: Expect::AllowAll,
    },
    Case {
        name: "no wildcard covers a reserved key",
        roles: &[(1, &["gql:iam:*", "rest:iam:*"], &[])],
        assignments: &[Assign(1, None, Expiry::Never)],
        keys: &[("iam:audit:read", false)],
        project: None,
        expect: Expect::Deny(Denial::PermissionMissing, &["iam:audit:read"]),
    },
];
