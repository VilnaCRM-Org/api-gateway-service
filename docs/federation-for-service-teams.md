# Joining the merged API document and the federated graph

This guide is for the Core, User and Notification teams. It states what a service must expose so that its REST operations appear in the merged OpenAPI document of the gateway and its GraphQL schema joins the federated graph, how the service registers both with IAM, and the rules that keep the federated graph fast. The decisions behind it are [ADR 0033](adr/0033-merged-openapi-document-served-by-the-gateway.md) (the merged document) and [ADR 0034](adr/0034-federation-router-composition-and-authorization-of-federated-requests.md) (composition, the router and the authorization of federated requests). Operator settings are in [`operations.md`](operations.md) and [`environment.md`](environment.md).

## Contents

- [What is available today](#what-is-available-today)
- [What a service exposes](#what-a-service-exposes)
- [Who sends the requests](#who-sends-the-requests)
- [The requests, in order](#the-requests-in-order)
- [The OpenAPI document](#the-openapi-document)
- [The subgraph SDL](#the-subgraph-sdl)
- [Composition and the 422 answer](#composition-and-the-422-answer)
- [Authorization keys of a federated field](#authorization-keys-of-a-federated-field)
- [Trusted documents](#trusted-documents)
- [REST-only services](#rest-only-services)
- [Performance rules](#performance-rules)
- [The federated graph on the local stack](#the-federated-graph-on-the-local-stack)
- [Known limitations](#known-limitations)

## What is available today

Issue #27 delivers the federated graph in stories. The IAM side, which is everything a service team calls, is in place, and so are the gateway's federated endpoint and its router sidecar in compose. The chart runs no router yet, so no cluster serves federated requests; the measurements and sizing of the router follow in later stories of the same issue. This guide marks each planned part with its story in `specs/27-serve-one-merged-openapi-document-and-a/epics.md`.

| Part | State |
| --- | --- |
| Upload and activation of OpenAPI documents and GraphQL SDL | available |
| Merged OpenAPI document and its viewer on the docs hosts (`GATEWAY_DOCS_HOSTS`) | available |
| Composition of the supergraph at activation, retirement and registration, with the 422 answer | available |
| Subgraph registration (`PUT /api/subgraphs/{service}`, `registerSubgraph`) | available |
| Publication of the supergraph and of trusted documents in the policy state | available |
| Trusted-document registry (`PUT /api/trusted-documents/{hash}`) and the route flags `federated` and `trustedDocumentsOnly` | available |
| Authorization of federated operations against the supergraph at the gateway | available on federated routes (Stories 5.2 to 5.4) |
| Routing of federated requests to the Hive Router sidecar | available in the compose stack (`federation-router`, Stories 3.9, 5.4 and 5.5; see [The federated graph on the local stack](#the-federated-graph-on-the-local-stack)); not on the clusters, because the chart runs no router yet |
| Federated subscriptions | not served: refused 403 `unknown_operation` (Story 5.4) |
| Persisted-query hashes and the refusal of inline documents on `trustedDocumentsOnly` routes | available on federated routes (Story 7.5; see [Trusted documents](#trusted-documents)) |
| Authorization plan cache and edge compression of federated responses | available (Stories 8.1 and 8.8) |
| Router bypass | available (Stories 8.5 and 8.6): single-operation requests that one bound subgraph answers alone go straight to its upstream; `GATEWAY_FEDERATION_BYPASS=false` turns it off |
| Router-to-subgraph pooling and `trafficDistribution: PreferClose` on IAM's own Service | available (Story 9.3; see [Performance rules](#performance-rules)) |

## What a service exposes

| Artefact | Form | Where it goes |
| --- | --- | --- |
| OpenAPI document | one JSON document, OpenAPI 3.1 (3.0 is accepted, see [The OpenAPI document](#the-openapi-document)), whose paths are the paths the gateway routes | uploaded to IAM with `POST /api/openapi-specs` |
| Subgraph SDL | Federation v2 SDL within the supported subset (see [The subgraph SDL](#the-subgraph-sdl)) | uploaded to IAM with `POST /api/graphql-specs` |
| GraphQL endpoint | an HTTP endpoint that serves the subgraph: the schema of the SDL plus the subgraph protocol fields `_service` and `_entities` that a Federation v2 library adds | its URL is the routing URL of the subgraph registration |
| Kubernetes Service | the Service in front of the subgraph's pods, with `trafficDistribution: PreferClose` | the service's own manifests |

The routing URL is deployment data: IAM never reads it from the SDL. IAM's own GraphQL schema is an example of a subgraph: the IAM control plane serves it with `@link` to Federation v2.5 and `Role @key(fields: "id")`. The stub subgraph of the local stack, `config/federation/stub-subgraph.graphql`, is a minimal service subgraph that references IAM's `Role`.

## Who sends the requests

Every request below goes to IAM's management API with a bearer token, through the gateway on the IAM host or directly to the control plane. They are usually sent by a service's delivery pipeline under a service principal, or by a platform administrator. The caller needs, besides the catalogue key of each IAM operation (`rest:iam:POST /api/openapi-specs` and the others, or `gql:iam:Mutation.loadOpenapiSpec` and the others for the GraphQL twins):

| Requests | Reserved keys, held at global scope |
| --- | --- |
| Load, activate or retire a specification of service `s` | `iam:spec:s` or `iam:spec:*` (`iam:spec:*` never covers `iam`); a confirmed flag downgrade also needs `iam:grant:sensitive` |
| Create an upstream or a route of service `s` | `iam:route:s` or `iam:route:*`; an anonymous or audit-only route also needs `iam:route:anonymous`; an upstream with `forwardCredentials` also needs `iam:upstream:credentials` |
| Register or remove a subgraph | `iam:subgraph:write` (`iam:subgraph:read` to list the registrations) |
| Register or remove a trusted document | `iam:trusted-document:write` (`iam:trusted-document:read` to list them) |

A request without a valid token answers 401 and one without a key answers 403, both `application/problem+json`. The bootstrapped role `iam-platform-admin` holds every reserved key (see [The first IAM administrator](operations.md#the-first-iam-administrator)). The services `iam` and `federation` are reserved: uploads under them answer 403.

## The requests, in order

The six steps below take a service `core` from nothing to a member of the merged document and of the supergraph. Each step has a GraphQL twin with an equal answer (ADR 0021): `loadOpenapiSpec`, `createRestPermissions`, `createUpstream` and `createRoute` (or `applyRouteConfiguration`), `loadGraphqlSpec`, `registerSubgraph` and `createGraphqlPermissions`.

### 1. Upload the OpenAPI document

```http
POST /api/openapi-specs
Authorization: Bearer <token>
Content-Type: application/json

{"service": "core", "document": "{\"openapi\":\"3.1.0\",\"info\":{\"title\":\"Core\",\"version\":\"1\"},\"paths\":{\"/api/projects/{id}\":{\"get\":{\"operationId\":\"getProject\",\"parameters\":[{\"name\":\"id\",\"in\":\"path\",\"required\":true,\"schema\":{\"type\":\"string\"}}],\"responses\":{\"200\":{\"description\":\"The project.\"}}}}}}"}
```

`document` is the JSON text of the document as a string. The answer is 201 with the draft version (`id`, `status: "draft"`, `operationCount` and the `diff` against the active versions) and a `Location` header; a document that the service already holds answers 200 with that version and changes nothing. An invalid service name or a document that does not parse answers 422 with the JSON pointer of the fault.

### 2. Activate the OpenAPI document

```http
POST /api/openapi-specs/{id}/permissions
Authorization: Bearer <token>
Content-Type: application/json

{}
```

Activation makes the operations grantable keys (`rest:core:GET /api/projects/{id}`) and publishes the document in the policy state, in the same transaction. The answer is 201 with the created keys; a version that is active already answers 200. An activation that would orphan grants or remove a sensitive or always-audit flag answers 409 and names them; send it again with `confirmOrphans`, `confirmFlagDowngrade` or `renames` (an array of `{"from": "<old key>", "to": "<new key>"}`) once that is intended.

### 3. Create the upstream and the routes

This section is for a person with the grants. The Job of a service writes routes only, within its [reviewed list](operations.md#the-reviewed-routes-of-a-service), and its upstream comes from that list.

The gateway exposes only what a route covers, and the merged document lists only those operations. Create the upstream once, then one route per path pattern, or the whole route set of a host at once with `PUT /api/route-configurations/{host}` (see [the User service reference configuration](operations.md#anonymous-routes-and-the-user-service-reference-configuration)).

```http
POST /api/upstreams
Authorization: Bearer <token>
Content-Type: application/json

{"name": "core", "namespace": "platform", "service": "core", "catalogService": "core", "port": 8080, "protocol": "http1"}
```

```http
POST /api/routes
Authorization: Bearer <token>
Content-Type: application/json

{"host": "app.example.test", "methods": ["GET"], "pathPattern": "/api/projects/{id}", "service": "core", "upstreamId": "<id of the upstream>"}
```

The route's `service` must equal the upstream's `catalogService`. A route that overlaps another route of its host answers 409 `route-table-conflict`. Both answers are 201, or 202 when the change is committed but its policy version was not yet acknowledged by Kafka, so it may not be in force on the gateway yet.

### 4. Upload the subgraph SDL

```graphql
extend schema @link(url: "https://specs.apollo.dev/federation/v2.5", import: ["@key", "@shareable", "@external"])

type Query {
  projects: [Project!]!
}

type Project @key(fields: "id") {
  id: ID!
  name: String!
  ownerRole: Role
}

type Role @key(fields: "id", resolvable: false) {
  id: ID!
}
```

```http
POST /api/graphql-specs
Authorization: Bearer <token>
Content-Type: application/json

{"service": "core", "sdl": "extend schema @link(url: \"https://specs.apollo.dev/federation/v2.5\", import: [\"@key\", \"@shareable\", \"@external\"])\n\ntype Query {\n  projects: [Project!]!\n}\n\ntype Project @key(fields: \"id\") {\n  id: ID!\n  name: String!\n  ownerRole: Role\n}\n\ntype Role @key(fields: \"id\", resolvable: false) {\n  id: ID!\n}\n"}
```

The answer is 201 with the draft version (`id`, `coordinateCount`, `diff`). An invalid service name or an SDL that does not parse answers 422. The federation rules are checked at composition, in steps 5 and 6, not at upload.

### 5. Register the subgraph

```http
PUT /api/subgraphs/core
Authorization: Bearer <token>
Content-Type: application/json

{"routingUrl": "http://core.platform.svc.cluster.local:8080/graphql"}
```

The GraphQL twin is `mutation { registerSubgraph(input: {service: "core", routingUrl: "http://core.platform.svc.cluster.local:8080/graphql"}) { service routingUrl createdAt updatedAt } }`. The routing URL is `http` or `https`, has a host, carries no user information and no fragment, and is at most 2,048 bytes. The answer is 200 with `service`, `routingUrl`, `createdAt` and `updatedAt`; the same routing URL again changes nothing, and a new one replaces it. Registering needs `iam:subgraph:write`; setting the routing URL of a new registration or changing it also needs `iam:upstream:credentials`, because the federation router forwards the caller's credentials to the routing URL of every subgraph, and a caller without it gets 403 (`FORBIDDEN` over GraphQL). Every registration and removal takes the next policy version and answers 409 (`CONFLICT`) when another change of the policy commits meanwhile; send it again. When the service already has an active GraphQL version, the registration recomposes the supergraph in the same change and can answer 422 (see [Composition and the 422 answer](#composition-and-the-422-answer)); a service without one is registered and composes nothing yet. `GET /api/subgraphs` (`subgraphs`) lists the registrations; `DELETE /api/subgraphs/{service}` (`removeSubgraph`) removes one and recomposes the supergraph without it.

### 6. Activate the SDL

```http
POST /api/graphql-specs/{id}/permissions
Authorization: Bearer <token>
Content-Type: application/json

{}
```

Activation makes the fields grantable keys (`gql:core:Query.projects`, `gql:core:Project.name` and the others) and, because `core` is registered, composes the supergraph of every registered service with this version substituted. The catalogue, the supergraph and the policy version change together, or nothing changes. The answer is 201; the confirmations of step 2 apply here as well. From now on every later activation or retirement of a GraphQL version of `core` recomposes the supergraph the same way.

The order of steps 5 and 6 can be swapped: activating first makes the fields grantable without composing, and the registration then composes. Either way, the step that composes is the one that can answer 422.

## The OpenAPI document

- Format: JSON text, OpenAPI 3.1 (3.0.x is accepted), at most 5 MiB and 5,000 operations, with internal `#/` references only. An operation marked `x-iam-sensitive: true` is never covered by a wildcard grant, and one marked `x-iam-audit: always` is always audited.
- Paths: the gateway forwards the request path unchanged, so a path of the document must be the path the gateway exposes, for example `/api/projects/{id}`, with no prefix that the service adds behind the gateway. An operation is included in the merged document of a host only when a route of the service on that host covers its method and path template, matched with the same table the gateway routes with; an operation that no route exposes is left out.
- Version: the merged document declares `openapi: 3.1.0`. In a 3.0 document, `nullable: true` becomes a type union with `"null"` and a boolean `exclusiveMinimum` or `exclusiveMaximum` becomes the numeric form; every other 3.0-only construct is copied unchanged and may not be valid 3.1. Publish 3.1.
- Component names: every component is renamed `{service}.{Name}` (`core.Project`) and every internal `$ref` is rewritten, so generated clients of the merged document see the prefixed names. Only the components that the included operations reach are published; `callbacks`, `pathItems`, a root `webhooks` and the `callbacks` of every operation are dropped.
- Tags, servers and security: each operation carries one tag, the service name; `servers` is the docs host; the service's own security schemes are replaced by one `bearerAuth` scheme (JWT), and an operation behind an anonymous route carries `security: []`.

The gateway serves the merged document at `GET /api/docs/openapi.json` and the Swagger UI viewer at `GET /api/docs`, anonymously, only on the hosts listed in `GATEWAY_DOCS_HOSTS` (comma-separated, empty by default). On a docs host these paths no longer reach the service's own `/api/docs`; on every other host they route to the upstreams as before. The document follows every activation, retirement and route change without a restart. A stale policy snapshot answers 503 `iam_stale`, and a document still being built or above 32 MiB answers 503 `docs_unavailable`.

## The subgraph SDL

### The link

The schema must link Federation v2: `@link(url: "https://specs.apollo.dev/federation/v2.x")` on `schema` or `extend schema`, any minor version. A schema without it cannot compose (`NOT_FEDERATION_V2`). The link may rename the namespace with `as` or rename an import; directives are recognised under their own name, their namespaced name (`@federation__key`) and an import's rename.

### Supported directives

| Directive | Use |
| --- | --- |
| `@key(fields: "...")` | marks an entity and its key field set; `resolvable: false` declares a reference to an entity that another subgraph resolves |
| `@shareable` | on a field, or on a type for all its fields: several subgraphs may resolve the field |
| `@external` | on a key field only |

Every other federation directive is refused where it is used (on a type, field, argument, enum value or the schema), never where it is imported: `@requires`, `@provides`, `@override`, `@interfaceObject`, `@composeDirective`, `@inaccessible`, `@tag`, `@authenticated`, `@requiresScopes`, `@policy`, `@context`, `@fromContext`, `@cost`, `@listSize` and `@extends`. Importing them is harmless, because some libraries import a fixed list; async-graphql, for example, prints eleven imports whatever the schema uses. Directives that are not federation directives, such as `@iamSensitive` and `@iamAuditAlways`, are ignored by composition and keep their catalogue meaning.

### Reserved names

The definitions that a Federation v2 library prints for the subgraph protocol (`_Any`, `_Entity`, `_Service`, `FieldSet`, the `link__` definitions and the query root fields `_entities` and `_service`) are skipped. Beyond them, no type of the subgraph may be named or reference a type named with the prefix `join__` or `link__`, or `_Any`, `_Entity`, `_Service` or `FieldSet`, and the query root may not define another `_entities` or `_service` (`RESERVED_NAME`). Names are compared case-sensitively.

### Types, entities and keys

- One kind per name: a type name has the same kind (object, interface, union, enum, input, scalar) in every subgraph.
- Shared definitions are identical: an enum, input, scalar, union or interface that several subgraphs define has the same values, members, fields and defaults everywhere.
- Shared fields agree: a field that several subgraphs define has the same type and the same arguments everywhere.
- `@shareable`: a field of an object that several subgraphs resolve must be `@shareable` in each of them, except a key field of an entity.
- Root fields have one owner: a field of `Query`, `Mutation` or `Subscription` is resolved by one subgraph only, even when it is `@shareable`.
- One key field set per entity: every subgraph that keys an entity uses the same `fields`, for example `id`.
- Resolvable keys: a subgraph that adds fields to an entity beyond the key needs a resolvable `@key` for it; a subgraph that only references the entity declares the key fields with `resolvable: false`, as `Role` in step 4.
- `@external` marks only fields of a key of that type in that subgraph.
- Size: the SDL is at most 5 MiB and the composed supergraph at most 8 MiB.

The subgraph's `_entities` resolver must apply the same access rule as the root query that returns the same entity: IAM's `Role` resolver applies the rule of `Query.role` and returns no data to a caller that lacks it. The subgraphs keep their own checks behind the gateway's.

## Composition and the 422 answer

IAM composes the supergraph in the transaction of the change, so a change that does not compose is refused and changes nothing: the stored supergraph, the catalogue and the policy version stay as they were. Composition runs only for a registered service, on:

- the activation of a GraphQL version (`POST /api/graphql-specs/{id}/permissions`, `createGraphqlPermissions`);
- its retirement (`POST /api/graphql-specs/{id}/retirement`, `retireGraphqlSpec`);
- a registration that is added, changed or removed (`PUT` and `DELETE /api/subgraphs/{service}`, `registerSubgraph`, `removeSubgraph`).

Every registered service takes part with the most recently activated of its active GraphQL versions; the service of the change takes part with the activated version substituted, or without the retired one. A change after which no registered service has an active SDL keeps the stored supergraph.

A refusal answers 422 `application/problem+json` with the type `/problems/supergraph-composition-failed` and an `errors` array that names each broken rule (the `detail` text is shortened here):

```json
{
  "type": "/problems/supergraph-composition-failed",
  "title": "Unprocessable Entity",
  "status": 422,
  "detail": "The subgraphs do not compose. ...",
  "errors": [
    {
      "code": "KEY_MISMATCH",
      "coordinate": "Role",
      "subgraphs": ["core", "iam"],
      "message": "The entity Role has different key field sets in the subgraphs core, iam."
    }
  ]
}
```

Each item holds `code`, `coordinate` (a type such as `Role`, a field such as `Project.name`, an argument such as `Project.tasks(first:)`, a graph name, `schema` for a subgraph that does not link Federation v2, or `supergraph` for the size limit), `subgraphs` (the services that break the rule, sorted) and `message`; the items are sorted by coordinate, then code. Over GraphQL the same refusal is the error code `VALIDATION_FAILED` with the items in `extensions.errors`. Read the 422 by fixing every item, not only the first: composition reports every broken rule at once, except that a subgraph that is no Federation v2 subgraph or uses an unsupported directive is reported alone, before the rules run, and the rules run again once it is fixed. A 409 from `PUT` or `DELETE /api/subgraphs/{service}` means the policy version changed while the supergraph was composed; send the request again.

| Code | Broken rule | Fix |
| --- | --- | --- |
| `NOT_FEDERATION_V2` | the SDL has no `@link` to `https://specs.apollo.dev/federation/v2.x` (coordinate `schema`) | add the link to `schema` or `extend schema` and upload a new version |
| `UNSUPPORTED_DIRECTIVE` | a federation directive outside `@key`, `@shareable` and `@external` is used at the coordinate | remove the directive; move the field to the subgraph that resolves it instead of `@requires`, `@provides` or `@override` |
| `RESERVED_NAME` | a type or root field uses a `join__` or `link__` name, `_Any`, `_Entity`, `_Service`, `_entities` or `_service` | rename the type or field |
| `UNDEFINED_TYPE` | a field, argument, input field, interface or union member references a type that the subgraph does not define and that is no built-in scalar (`Int`, `Float`, `String`, `Boolean`, `ID`) | define the type in that subgraph, or remove the reference |
| `GRAPH_NAME_CONFLICT` | two services have the same graph name (the service name in upper case with `-` as `_`) | register the subgraph under a distinct service name |
| `TYPE_KIND_MISMATCH` | one type name has different kinds in the named subgraphs | rename one of the types, or give it the same kind |
| `DEFINITION_MISMATCH` | a shared enum, input, scalar, union or interface differs | make the definitions identical, or rename the type in one subgraph |
| `FIELD_TYPE_MISMATCH` | a field defined by several subgraphs has different types | use the same type, nullability and list wrapping everywhere |
| `ARGUMENT_MISMATCH` | a field defined by several subgraphs has different arguments | use the same arguments, types and defaults everywhere |
| `INVALID_FIELD_SHARING` | a field that is no key field is resolved by several subgraphs without `@shareable` in each | mark it `@shareable` in every subgraph that resolves it, or resolve it in one subgraph only |
| `ROOT_FIELD_CONFLICT` | a root field is resolved by several subgraphs | keep the root field in one subgraph; rename the other |
| `KEY_MISMATCH` | an entity has different key field sets | use the same `@key(fields: ...)` in every subgraph, normally `id` |
| `UNRESOLVABLE_ENTITY` | a subgraph adds fields beyond the key to an entity without a resolvable key | give that subgraph a resolvable `@key`, or keep only the key fields with `resolvable: false` |
| `EXTERNAL_NOT_KEY` | `@external` marks a field that is no key field of its type in that subgraph | remove `@external`, or make the field part of the key |
| `SUPERGRAPH_TOO_LARGE` | the printed supergraph is larger than 8 MiB (coordinate `supergraph`) | shrink the schemas; split rarely used parts out of the federated graph |

## Authorization keys of a federated field

Activation creates the keys `gql:{service}:{Type}.{field}` of every field of the SDL; roles grant them with `PUT /api/roles/{id}/permissions` like any other key. On a federated route the gateway decides the whole request before any subgraph is called, and forwards an allowed request to its router sidecar at `GATEWAY_ROUTER_URL` (Stories 5.2 to 5.4, ADR 0034):

- Every selected coordinate needs `gql:{owner}:{Type}.{field}` of every subgraph that owns it. A `@shareable` field or an entity key field owned by several subgraphs needs the key of each of them, so a role that reads `Project.id` from `core` and `reporting` holds `gql:core:Project.id` and `gql:reporting:Project.id`.
- Root fields owned by `iam` are decided by IAM's access guard, as on IAM's own GraphQL route. Fields of an IAM entity below the root (`Role.name` reached through `Project.ownerRole`) need no key at the gateway: IAM's entity resolver decides them.
- Introspection needs `gql:{service}:__introspection` for every subgraph service, `gql:iam:__introspection` included. Unlike IAM's own GraphQL route, which the rule table of IAM's access guard decides, a holder of every subgraph's `__introspection` key may introspect the federated schema.
- A key is sensitive or always audited when any catalogue entry of its owner for that key carries the mark, whether the entry has a return type or not and whatever active version it belongs to, so a mark is never dropped. A field whose owner has no catalogue entry for its key is refused as `unknown_operation`. When `iam` shares a field below the root with a service, the marks of IAM's catalogue entries for that field also apply to the service's key; without an IAM entry they add nothing.
- A field selected through an interface or a union (`node { secret }`, or a fragment on the interface) also carries the marks of the same field of every possible type, so a wildcard never covers `Node.secret` when an owner marks `Project.secret` sensitive.
- `_entities` and `_service` are not part of the federated API schema and are refused, like any field the supergraph does not define, as `unknown_operation`.
- The document limits of the GraphQL routes apply (depth 15, 500 fields, 50 aliases, 100 fragments), and the access-decision log names each missing key, for example `gql:stub:Project.name`.
- A deny answers 403 `application/problem+json` `/problems/permission_missing` for the whole request, and no subgraph is called. A stale snapshot answers 503 `iam_stale`, and a snapshot without a supergraph answers 403 `/problems/unknown_service`.
- A request without a valid token answers 401 and the router is not called; the rate limits (429) and the body limit of the route (413) apply as on every GraphQL route. The router receives the original body, the `X-IAM-*` principal headers and, because the route's upstream sets `forwardCredentials`, the `Authorization` header.
- Subscriptions are not served on a federated route, because the gateway could not decide an open federated subscription again after a grant is revoked: every subscription operation that parses and is the operation the request runs (also `subscription { __typename }` and one nested past the depth limit, which no limit or permission check answers first) and any request to a federated route also flagged `streaming` answer 403 `/problems/unknown_operation`, while a document that does not parse or holds several operations without an `operationName` stays 403 `/problems/permission_missing`, and a subscription socket is never opened (its `GET` upgrade answers 405). Without `GATEWAY_ROUTER_URL` an allowed request answers 502.
- The gateway compresses federated responses once, at the edge (Story 8.8): the router is always asked for `Accept-Encoding: identity`, and a response of at least `GATEWAY_COMPRESSION_MIN_BYTES` (1,024 bytes by default) is compressed with zstd, br or gzip, whichever the client's `Accept-Encoding` prefers (zstd before br before gzip on a tie), with `Content-Encoding` and `Vary: Accept-Encoding`. Smaller responses, clients without an acceptable coding and responses that already carry `Content-Encoding` are relayed unchanged; routes not flagged `federated` are never compressed by the gateway.

Keep the sensitive and always-audit marks of the catalogue (`@iamSensitive`, `@iamAuditAlways`) on the fields that need them: they mark the same `gql:` keys that the federated check requires.

## Trusted documents

A trusted document is a GraphQL operation that an administrator registers under the sha256 of its text, so that a client of a federated route can send the hash instead of the document.

```http
PUT /api/trusted-documents/1feab0f9e47aee651d9cf9ecc650e4ba83d3179a6fc33b1607227927e5525741
Authorization: Bearer <token>
Content-Type: application/json

{"document": "query Projects { projects { id name ownerRole { id } } }", "clientName": "web-app"}
```

- The hash is the lower-case hexadecimal sha256 of `document`, exactly as sent; a hash that is not the sha256 of the document answers 422. Compute it with `printf '%s' "$DOCUMENT" | sha256sum`.
- The document is an executable GraphQL document of at most 65,536 bytes, depth 15 and 500 coordinates; `clientName` is 1 to 64 characters of `a` to `z`, `0` to `9` and `-`.
- The answer is 201, or 200 with the stored document when the hash is registered already. At most 10,000 documents are registered; a new one beyond answers 409. `GET /api/trusted-documents` lists them and `DELETE /api/trusted-documents/{hash}` removes one; the GraphQL twins are `trustedDocuments`, `registerTrustedDocument` and `removeTrustedDocument`.
- A federated route created with `trustedDocumentsOnly: true` (it needs `federated: true`) accepts only registered documents.

A client of a federated route sends the hash in place of the document:

```json
{"operationName": "Projects", "variables": {"first": 20}, "extensions": {"persistedQuery": {"version": 1, "sha256Hash": "1feab0f9e47aee651d9cf9ecc650e4ba83d3179a6fc33b1607227927e5525741"}}}
```

- The gateway resolves the hash from its policy snapshot, without a database read, authorizes the registered document as if it had been sent inline, and forwards a body whose `query` is the document and which no longer holds `extensions.persistedQuery` (other `extensions` members are kept). The router and the subgraphs never see the hash.
- An unknown hash answers 400 `/problems/persisted_query_not_found` and nothing is forwarded. Clients never register documents themselves: unlike automatic persisted queries, there is no retry that sends the document to register it.
- `persistedQuery` must be an object with `version` 1 and a `sha256Hash` string, otherwise the answer is 400 `/problems/malformed_graphql_request`. A request may also carry `query`, but only the registered document itself: a different `query` beside a known hash answers 400 `/problems/malformed_graphql_request`.
- On a `trustedDocumentsOnly` route, a request with an inline `query` and no hash answers 403 `/problems/trusted_document_required` and nothing is forwarded. In a batch, every operation follows these rules on its own.
- Per-service GraphQL routes (not flagged `federated`) and GraphQL sockets keep refusing a persisted query with 400 `/problems/malformed_graphql_request`.
- After a policy change that brings a new supergraph or adds or removes a trusted document, every gateway plans each registered document in the background (Story 8.2), so the first request of a hash is authorized without parsing the document. A document of one operation is planned for a request without `operationName` and for its operation name; a document of several operations is planned for each operation name. The plans go up to `GATEWAY_FEDERATED_PLAN_CACHE_CAPACITY`; a document beyond it, or a batch of several hashes, is planned on its first request.

Register a new version of an operation before the client that sends it is released, and remove the old one after no client sends it any more.

## REST-only services

A service without a GraphQL API joins the federated graph through a thin subgraph layer that it owns: a GraphQL endpoint whose resolvers call the same use cases as its REST handlers, with its own SDL, registration and keys. Connector mappings that would turn REST operations into subgraph fields without code are not supported. A REST-only service that does not join the graph still appears in the merged OpenAPI document through steps 1 to 3.

## Performance rules

These rules are the owner's decision D8 for the federated graph. The router plans every operation into subgraph fetches, so the cost of an operation is the cost of its slowest chain of fetches.

- Batch entity resolution. Resolve all the representations of one `_entities` call with one query to the data source, DataLoader style, never one query per representation.
- Keep entity chains to at most two levels. An operation should reach every field with at most two successive entity fetches after the root fetch; design the schema so that a common query does not hop from subgraph to subgraph and back.
- Put `@key` on ids. Key entities by their identifier (`@key(fields: "id")`), a field the data source looks up directly, not by a compound or computed field set.
- Use persisted operations. Register the frontend's operations as trusted documents and send their hashes (Story 7.5), so that the set of plans is small, known in advance and precomputed (Story 8.2).
- Let one subgraph answer what it can alone. An operation whose every selected field belongs to one subgraph alone, on types that no other subgraph defines, without `@requires`, `@provides`, `@external` or `@override`, and that is neither introspection nor a subscription, can skip the router once the registration binds the subgraph to a gateway upstream (`upstreamId` and `path`): the gateway decides it with the plan of the operation (Story 8.5) and forwards it directly (Story 8.6): your upstream receives the authorized body at the bound `path` with exactly the headers the router would send it: `x-request-id`, `x-iam-subject`, `x-iam-subject-kind`, `x-iam-session`, `x-iam-policy-version`, the caller's `Authorization` only when both the gateway's router upstream and your bound upstream have `forwardCredentials`, and `content-type`, `accept`, `content-length` and `Accept-Encoding: identity`; it never receives a cookie or any other client header. Your status and body reach the client with only your `content-type`, `content-encoding` and `content-length`, plus the `Vary: accept-encoding` that every router answer carries: a `Set-Cookie`, a cache header or any other response header you set is dropped, as the router drops it, so do not rely on response headers for a federated operation. The message of every error you return is masked as Hive Router masks it, through the router and on the bypass alike: the client reads `Unexpected error`, with your `path`, `locations` and `extensions` and with `extensions.service` naming your subgraph, so put the machine-readable detail a client needs in `extensions.code` (for example `REPORT_UNAVAILABLE`) and never in the message. Answer with `application/json` or `application/graphql-response+json` and an uncompressed body: on the bypass, any other answer, or one above 32 MiB, is answered 502; the body limit of the route applies to requests, not to your answers. A JSON array, even of one operation, always goes through the router, and so does every operation while `GATEWAY_FEDERATION_BYPASS` is `false`, when the binding names an upstream the gateway does not know, or when that upstream now serves another catalogue service than your subgraph. While a registration is bound to an upstream, a change of the upstream's catalogue service or destination (namespace, Service name, port or protocol) is refused 409 `bound-to-subgraph`: unbind or re-register first. A field that returns an entity another subgraph also defines keeps the operation on the router. So does every operation the router's validation might refuse, because the bypass must never answer what the router would refuse: the gateway checks the operation against the supergraph once per operation and supergraph (with the plan it caches), and keeps the router unless every argument is defined on its field and fits its type (a variable of the argument's type, or of its non-null form for a nullable argument; `null` for a nullable argument; a literal of `Int`, `Float`, `String`, `ID` or `Boolean`), every required argument is given, every declared variable is used and every used variable declared (once, without a default value) and of type `Int`, `Float`, `String`, `ID` or `Boolean`, nullable or not, every fragment is spread, no directive is used, the document holds one operation and each response name selects one field with one set of arguments and one type. An operation such as `{ projects(first: 1) { id } }` where `projects` defines no `first`, or one that passes an enum, list or object literal or a custom scalar, or declares a variable of a list, input object, enum or custom scalar type, goes to the router, which answers its validation error or the data. The router also coerces the variable values of each request to their declared types and answers a value that does not coerce with `BAD_USER_INPUT` and no data, so the gateway checks the values of every request before it takes the bypass (the declared types are kept with the cached plan, so the check reads only the values): `variables` must be absent or an object with no member the operation does not declare, a non-null variable must have a value other than `null`, and each value must be of its type: an `Int` a JSON integer within 32 bits, a `Float` a JSON number, a `String` a JSON string, an `ID` a JSON string or an integer within 64 bits, a `Boolean` `true` or `false`, or `null` (or no value) for a nullable variable. Any other request, `query Q($n: Int) { projects(first: $n) { id } }` with `{"n":"abc"}` or `"variables": null` among them, goes to the router, which answers it.
- Keep subgraph calls in the zone. Set `trafficDistribution: PreferClose` on the subgraph's Kubernetes Service, so that the router's calls go to subgraph pods in its own zone:

```yaml
apiVersion: v1
kind: Service
metadata:
  name: core
  namespace: platform
spec:
  selector:
    app: core
  ports:
    - port: 8080
      targetPort: 8080
  trafficDistribution: PreferClose
```

The field needs Kubernetes 1.31 or later: it is beta and on by default from 1.31 and GA from 1.33 (alpha behind the feature gate `ServiceTrafficDistribution` in 1.30). An older API server drops it without an error and the Service balances over every zone. `PreferClose` sends a connection to a ready pod of the caller's zone when there is one and to any pod otherwise, so run at least one pod of the subgraph per zone of the gateway. The Service `iam-control` of the chart does not set it: the VilnaCRM clusters have one zone.

- Keep idle connections open longer than the router does. The router keeps one pool of HTTP/1.1 keep-alive connections per subgraph host (Story 9.3, `deploy/federation-router/router.config.yaml`): at most 100 requests in flight per host, an idle connection closed after 50 s (`pool_idle_timeout`), a busy one replaced after about 5 minutes (`max_connection_age`, so new pods and the pods of the router's zone receive connections), and 10 s for one subgraph request (`request_timeout`). The subgraph's HTTP server must keep an idle keep-alive connection open for more than 50 s (Node.js closes one after 5 s by default: raise `server.keepAliveTimeout`), or the router may send a request on a connection the server has just closed.
- HTTP/2 only when declared. The router speaks HTTP/1.1 to every subgraph, because a subgraph registration declares no protocol. A subgraph that serves HTTP/2 cleartext (h2c, the `protocol: h2c` of its gateway upstream) can ask the platform team to switch it on by its subgraph name, `traffic_shaping.subgraphs.<name>.allow_only_http2: true`, in `deploy/federation-router/router.config.yaml`; the router then never falls back to HTTP/1.1 for it, so a subgraph that cannot speak h2c fails every request.

## The federated graph on the local stack

The compose profile `gateway` runs the federated graph end to end ([ADR 0034](adr/0034-federation-router-composition-and-authorization-of-federated-requests.md), Story 5.5 of issue #27):

| Service | Role |
| --- | --- |
| `iam-gateway` | authenticates, limits and authorizes `POST /graphql`, writes the supergraph it applied to `GATEWAY_SUPERGRAPH_FILE` (`/supergraph/supergraph.graphql`) and forwards allowed requests to `GATEWAY_ROUTER_URL` (`http://127.0.0.1:4000`); its readiness, and so its healthcheck, also requires the router to answer `GET /readiness` (`GATEWAY_ROUTER_READY_PATH`) with 2xx |
| `federation-router` | Hive Router, built from `deploy/federation-router/Dockerfile` (the binary of the pinned upstream release on the service's distroless base, ADR 0034), configured by `deploy/federation-router/router.config.yaml`; it joins the network namespace of `iam-gateway` (`network_mode: service:iam-gateway`) and listens on `127.0.0.1:4000` there, publishes no port, and no other service reaches it |
| `federation-supergraph-init` | a one-shot step that writes a placeholder file when none exists, because the router exits without a file; with the placeholder it starts unready (`GET /readiness` 503) and serves the first supergraph the gateway renames over it |
| `federation-stub` | the stub subgraph `stub` (`config/federation/stub-subgraph.graphql`) at `http://federation-stub:8080/graphql`; its `Query.projectReport` always fails with a GraphQL error (`extensions.code` `REPORT_UNAVAILABLE`), and the gateway reaches it as the Service `federation-stub` of `config/upstream/dev-static-endpoints.json` |

The volume `iam-gateway-supergraph` holds the supergraph file: read-write in `iam-gateway`, read-only in the router. It is a tmpfs owned by the non-root user of both images; the gateway writes the file again from its snapshot after a restart. The router polls the file every second (`poll_interval: 1s`), so a newly applied supergraph is served within about a second without a restart. It forwards to the subgraphs only the headers its configuration names: `authorization`, `x-request-id` and the principal headers `x-iam-subject`, `x-iam-subject-kind`, `x-iam-session` and `x-iam-policy-version`. Each further gateway service in compose needs its own router, init step and volume.

Start the services, then seed the graph as a platform administrator:

```bash
docker compose --profile gateway up --detach iam-gateway federation-stub federation-router
IAM_ADMIN_TOKEN=<administrator token> scripts/federation-seed.sh
```

The healthcheck of `iam-gateway` follows its readiness, which also requires the router to answer `GET /readiness` with 2xx, and the router answers 503 until it has loaded a supergraph (Story 5.7 of issue #27). The gateway therefore turns healthy only once the seed has composed a supergraph and the router has loaded it, so start the services without waiting for their health: `make start-deps` waits for it and would stop before the seed. (`IAM_GATEWAY_HEALTHCHECK_PROBE=live` would let it wait for liveness only, but the plain `up --detach` keeps the default readiness check.)

`scripts/federation-seed.sh` writes, through IAM's management API, the steps of [The requests, in order](#the-requests-in-order) for the local graph: the stub's SDL as the active GraphQL version of the service `stub`; the subgraph registrations of `iam` (`http://app:8081/api/graphql`) and `stub`, which compose the supergraph; the upstream `federation-stub` of the service `stub` (port 8080, without `forwardCredentials`), to which the stub's registration is bound with the path of its routing URL, so that an operation the stub answers alone, such as `{ projects { id name } }`, bypasses the router; the upstream `federation-router` of the reserved service `federation` with `forwardCredentials`, so that IAM receives the caller's token from the router and authenticates it again; the federated route `POST /graphql` of the host `localhost`, and the same route of the host `trusted.localhost` flagged `trustedDocumentsOnly`, which accepts only registered trusted documents; and the role `federation-reader` with `gql:stub:*`, assigned to the subject of the token. Each step that exists already is kept, so the script can run again. It reads:

| Variable | Default | Meaning |
| --- | --- | --- |
| `IAM_ADMIN_TOKEN` | none (required) | the bearer token of a platform administrator (the role `iam-platform-admin`) |
| `IAM_URL` | `http://localhost:${APP_PORT:-8081}` | the IAM control plane |
| `FEDERATION_SEED_HOST` | `localhost` | the host of the federated route |
| `FEDERATION_TRUSTED_SEED_HOST` | `trusted.localhost` | the host of the federated route that accepts only trusted documents |
| `FEDERATION_SEED_NAMESPACE` | `local` | the namespace of the upstreams, the `POD_NAMESPACE` of the compose gateway |
| `FEDERATION_IAM_ROUTING_URL` | `http://app:8081/api/graphql` | the URL the router calls for IAM's subgraph |
| `FEDERATION_STUB_ROUTING_URL` | `http://federation-stub:8080/graphql` | the URL the router calls for the stub subgraph |

Then a federated query that joins both subgraphs answers 200:

```bash
curl -s http://localhost:${GATEWAY_PORT:-8443}/graphql -H 'Content-Type: application/json' \
  -H "Authorization: Bearer <administrator token>" --data '{"query": "{ projects { name ownerRole { name } } }"}'
```

The feature `features/iam_gateway_federation_stack.feature` proves this flow end to end against the seeded stack (Story 6.1 of issue #27): the joined query answers 200 without errors; a request without a token, or with a token whose session IAM revoked, is refused 401 `application/problem+json` and never reaches the stub (its call counter `GET /calls` stays unchanged); a token without `gql:stub:Project.name` is refused 403 with no data; an SDL of the stub that does not compose is refused 422 with the composition error and the hash of `iam_gateway_supergraph_info` on the gateway's `/metrics` stays as it was; and `GET /ping` answers 200. The same feature proves trusted documents against the real router (Story 7.6): the joined query registered with `PUT /api/trusted-documents/{hash}` answers its hash alone with the `data` of the inline query, an unregistered hash is refused 400 `application/problem+json` `/problems/persisted_query_not_found` without a call to the stub, and the route of `trusted.localhost` refuses an inline query 403 `/problems/trusted_document_required` and answers the registered hash. It also proves that the router bypass changes no answer (Story 8.7): `{ projects { id name } }`, which the stub answers alone, and `{ projectReport }`, whose resolver fails, are sent to the gateway with the bypass and to a second gateway without it; both answers carry the same status, `data` and `errors` (for the failing field, the same `message`, `path` and `extensions.code`), and `iam_gateway_federated_requests_total` counts one more `bypass` request on the first gateway and one more `router` request on the second. Its scenarios are tagged `@federation`, which the default end-to-end run leaves out because it starts no stack; select them with `--tags @federation`:

```bash
make e2e-tests E2E_CMD="cargo test --locked -p e2e-tests --test e2e -- --tags @federation"
```

The suite then sends every request over the network and reads:

| Variable | Default | Meaning |
| --- | --- | --- |
| `IAM_URL` | `http://localhost:8081` | the management API of `app` |
| `GATEWAY_URL` | `http://localhost:8443` | the public listener of `iam-gateway` |
| `GATEWAY_NOBYPASS_URL` | `http://localhost:8445` | the public listener of `iam-gateway-nobypass`, the gateway without the router bypass |
| `FEDERATION_TRUSTED_HOST` | `trusted.localhost` | the host of the route that accepts only trusted documents, sent as the `Host` of a request to `GATEWAY_URL` |
| `FEDERATION_STUB_EXEC` | `docker compose exec -T federation-stub` | the command, split at spaces and run from the repository root, that runs a program in the stub's container; the stub's counter and the gateways' probe listeners (`/ping`, `/metrics`) publish no port, so they are read from there |
| `IAM_ADMIN_TOKEN` | none (required) | a platform administrator, for the revocation and the activation |
| `FEDERATION_READER_TOKEN` | none (required) | a `ROLE_USER` token of the user of `FEDERATION_READER_SUBJECT` that the seed made the reader |
| `FEDERATION_REVOCABLE_TOKEN` | none (required) | a token of the same user in a session of its own, which a scenario revokes, so it is minted again for every run |
| `FEDERATION_NO_KEYS_TOKEN` | none (required) | a subject that holds none of the stub's keys |

The job `federation-e2e-tests` of `tests.yml` runs them on the image under test: it builds the suite, makes a key pair and the tokens with `scripts/ci/federation-e2e-env.sh`, starts `app`, `valkey`, `loki` and `federation-stub`, bootstraps the administrator, runs the seed with `FEDERATION_READER_SUBJECT` set to the reader, starts `iam-gateway`, `federation-router`, `iam-gateway-nobypass` and `federation-router-nobypass` and waits for the readiness of both gateways, then mints the tokens again with the same key (a token lives 15 minutes) and runs the scenarios.

The gateway without the router bypass exists only in this job: the job sets `COMPOSE_FILE=docker-compose.yml:docker-compose.federation-e2e.yml`, whose `iam-gateway-nobypass` extends `iam-gateway` with `GATEWAY_FEDERATION_BYPASS=false`, `POD_NAME` `iam-gateway-nobypass` and the host port `127.0.0.1:${GATEWAY_NOBYPASS_PORT:-8445}`, and which gives it its own router sidecar `federation-router-nobypass`, init step and supergraph volume, as every further gateway needs. Both gateways read the same snapshot from the state topic, so the same policy and the same supergraph answer each request; only the path to the stub differs.

## Known limitations

- OpenAPI 3.0 constructs other than `nullable` and the boolean exclusive bounds are copied unchanged into the 3.1 merged document and may not be valid there.
- Component names in the merged document carry the service prefix, and callbacks, path items and webhooks are not published.
- Only `@key`, `@shareable` and `@external` are supported. Without `@override`, a root field moves between subgraphs in two changes: retire or replace the version that holds it in the old subgraph, then activate the version that adds it in the new one. A non-root field can move through a period where both subgraphs mark it `@shareable`.
- A definition that several subgraphs share (an enum, input, scalar, union or interface) must be identical in every subgraph at every composition, and each activation composes against the other subgraphs' active SDL. Keep such types in one subgraph where possible.
- Per service, only the most recently activated active GraphQL version takes part in the supergraph.
- The SDL is limited to 5 MiB and the supergraph to 8 MiB; the OpenAPI document to 5 MiB and 5,000 operations; the merged document of a host to 32 MiB.
- REST-only services need their own subgraph layer; connector mappings are not supported.
- The router sidecar runs in the compose stack only, and the persisted-query path is not served yet; see [What is available today](#what-is-available-today).
