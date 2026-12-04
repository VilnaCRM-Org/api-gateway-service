# 0033. Merged OpenAPI document served by the gateway

Status: accepted.

Planning decisions: section 5 of `specs/27-serve-one-merged-openapi-document-and-a/research.md`, the ADR 0033 summary of its `architecture.md` and requirements FR-1 to FR-6, NFR-6 and NFR-11 of its `prd.md`. Stories 2.1 to 2.7 implement it; this record is added with Story 1.3.

## Context

A frontend developer who calls Core, User, Notification and IAM through the gateway has to read one OpenAPI document per service, each on its own host or behind its own catch-all route, and has to work out which of its operations the gateway actually exposes. IAM already stores every service's OpenAPI specification (`iam_openapi_specs`, JSON only, 3.0 or 3.1, at most 6 MiB) and derives the REST permission catalogue from the active version, but the documents never leave the control plane: the policy snapshot replicated to the gateways holds the catalogue and the route table, and no document.

Three facts shape where and how one document can be built:

- The gateway forwards the canonical path unchanged, so a path in a service's document is the path the gateway exposes; what differs between the document and the gateway is only which operations a route covers and on which host.
- Route keys are unique per host, but the same path exists on several hosts: every template service exposes `/api/health`. One document for all hosts would hold clashing path keys.
- The public listener has no fixed routes. A gateway-level `/api/docs` on every host would shadow the `/api/docs` of every upstream, including the Swagger UI of the iam host that its catch-all route `/api/{rest:*}` reaches today.

The documents are written by different teams, so component names clash (two services may each define `Error` or `Page`), each brings its own `servers` and security schemes, and some are still OpenAPI 3.0.

## Decision

IAM publishes the documents and the gateway composes one merged document per docs host from its snapshot.

### Publication through the policy state

- For each service, IAM publishes the document of the most recently activated active OpenAPI version in the policy state, in the same transaction and policy version as the activation or retirement that changes it (ADR 0017). The state kinds are `openapi/{svc}/manifest`, which names the content hash and the chunks, and `openapi/{svc}/{hash}/{chunk}`, content-addressed chunks of at most 1 MiB, like the catalogue chunks.
- Retiring the only active version turns the manifest into a tombstone; a rebuilt snapshot then holds no document for that service.
- The gateway decodes the chunks into its snapshot (document text and hash per service). A chunk whose digest does not match its manifest withdraws the snapshot, and the derived-state check covers the new kinds.

### Composition at the gateway

- The gateway builds one document per docs host from its snapshot: the published documents and its own route table. An operation of service S is included when a route of S on that host covers its method and path template, matched with the same table the gateway routes with; an operation no route exposes is left out. Two services with operations on the same path and different methods share one path item.
- Every activation, retirement and route change produces a new snapshot version, so the document follows them without a restart, and the request path reads no database (ADR 0014, ADR 0024).
- The composed document is cached per host, documents digest and route-table version, with a single build in flight per key.

### Conflict rules

- Components: every component of every kind (schemas, responses, parameters, examples, requestBodies, headers, links, callbacks, pathItems) is renamed `{service}.{Name}`, which the OpenAPI component-name pattern allows, and every internal `$ref` to it is rewritten at any depth, for example `#/components/schemas/Project` of `core` becomes `#/components/schemas/core.Project`. Prefixing every name removes every clash without conditional logic. A `$ref` that is not internal or names a missing component is left unchanged and logged. A service contributes only the components its included operations reach through `$ref` members and discriminator mappings, followed transitively, so the anonymously served document discloses no component of an operation no route exposes; `callbacks`, `pathItems` and unknown component kinds, which can describe whole operations, are dropped, as are a root `webhooks` and the `callbacks` member of every included operation.
- Tags: one tag per service, named after the service; each operation carries only its service's tag.
- Servers: `servers` is `[{url: "https://{host}"}]` for the docs host; the services' own `servers` are dropped.
- Security: the services' own `securitySchemes` are dropped and the document declares one scheme, `bearerAuth` (`http`, `bearer`, bearer format `JWT`). An operation behind an anonymous route carries `security: []`; every other operation carries `[{bearerAuth: []}]`.
- Version: the document declares `openapi: 3.1.0`. Schemas of a 3.0 input are normalised: `nullable: true` becomes a type union with `"null"`, and a boolean `exclusiveMinimum` or `exclusiveMaximum` becomes the numeric form. Other 3.0-only constructs are copied unchanged and listed as a known limitation in the documentation for service teams.

### Serving

- The setting `GATEWAY_DOCS_HOSTS` (comma-separated hosts, default empty; the compose stack passes it through from the shell, empty unless set) lists the docs hosts. On those hosts the public listener answers `GET` and `HEAD` for `/api/docs/openapi.json`, `/api/docs` (the viewer from `utoipa-swagger-ui`, which loads `/api/docs/openapi.json`) and `/api/docs/{*file}` (its assets) itself, before route lookup. On every other host these paths keep routing to the upstreams through the route table.
- The endpoints are anonymous, pass the per-IP guard and the freshness check, and fail closed with 503 `iam_stale` on a stale snapshot like every route.
- `/api/docs/openapi.json` returns `application/json` with a strong `ETag` (the sha256 of the body) and `Cache-Control: no-cache`; a request whose `If-None-Match` equals the `ETag` gets 304 without a body.
- A composed document above 32 MiB is not served: the gateway logs it and answers 503 `docs_unavailable`.
- The documents of the docs hosts are prebuilt off the request path whenever a published snapshot changes the documents or the route-table version (the policy version that last wrote or deleted a route), and swapped in at once; a request never builds one. A request decided on a snapshot whose documents are still being built is answered 503 `docs_unavailable` with `Retry-After: 1`. Each input is already bounded at 6 MiB, so the cap bounds the memory of the cache per host.

## Consequences

- The merged document always matches what the gateway routes on that host, because it is built from the same snapshot and route table; there is no second copy to keep in step.
- Every gateway pod builds the document once per snapshot version and host; the policy state grows by the size of the active documents, in chunks of at most 1 MiB.
- Component names in the merged document differ from the names in each service's own document (`core.Project`, not `Project`); generated clients see the prefixed names.
- A host must be listed in `GATEWAY_DOCS_HOSTS` to serve the document; on a docs host the upstreams' own `/api/docs` paths are no longer reachable through the gateway, so a host whose upstream serves its own viewer (the iam host) should not be listed.
- 3.0 constructs other than `nullable` and the boolean exclusive bounds stay as written and may not be valid 3.1; service teams are told to publish 3.1.
- Evidence: unit tests of the prefixer, the normaliser and the assembler, integration tests of the state rows, the snapshot decoding and the docs endpoints (200, 304, `HEAD`, 503 `iam_stale`, 503 `docs_unavailable`, a non-docs host routed as before), and the end-to-end scenarios of the gateway docs feature that Story 2.7 of issue #27 adds.

## Alternatives considered

| Option | Outcome | Reason |
| --- | --- | --- |
| Build the merged document in the control plane at activation and publish it | rejected | the document depends on the route table of each host, which changes without an activation; the control plane would have to rebuild on every route change and repeat the gateway's route matching, and two matchers could disagree about what is exposed |
| One global document for every host | rejected | the same path exists on several hosts (`/api/health` on every service), so path keys would clash, and one `servers` entry cannot say which host serves which operation |
| Fixed gateway routes for `/api/docs` on every host | rejected | they would shadow every upstream's own `/api/docs`, including the iam host's Swagger UI behind its catch-all route |
| Keep the services' component names and rename only on a clash | rejected | the result would depend on which services are active together, so a name could change when an unrelated service is activated |
