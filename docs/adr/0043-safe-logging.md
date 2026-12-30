# 0043. Safe logs that explain a failure

Owner decision of 2026-12-28: no sensitive information is ever logged, leaks are prevented in the code and by checks in CI, and every service writes error logs that let people and AI agents debug a failure.

## Context

A log is copied to a store, read by many people and by agents, and kept longer than a request. An error chain of a client library can repeat an address, a URL with a password or a value of a row. Removing the chain hides the cause, which leaves an outage without an explanation. An audit on 2026-12-28 found both in our services.

## Decision

The crate `shared-logging` (`crates/shared/logging`) is a layer of its own, which application, infrastructure and composition root may use. It knows no domain and no client library, and it is the same in every Rust service. It holds:

- the log format `JsonLines`: one JSON object per line with the service, the release, the environment and the ids of the request, the values of listed fields only, and every text scrubbed;
- `Sensitive<T>` for a credential of the configuration;
- `DependencyFailure` and `log_failure!`, the only way to log an error: the operation, the dependency, a kind from a fixed list, the code of the dependency and the scrubbed chain;
- the panic hook, which writes the text of a panic only when the source fixes it.

A service adds the list of its own fields (`telemetry/fields.rs`) and the meaning of the errors of its client libraries (`telemetry/client_errors.rs`). An adapter that turns an error of a client into an error of a port logs the cause first.

Two checks run in CI. `cargo xtask log-policy` reads the source: Debug output, raw errors, values that go by the name of personal data or of a credential, unlisted fields, messages that are not fixed texts, renamed log macros, `#[instrument]` with arguments or results, dropped causes, a derived `Debug` that shows a credential, and debug levels in a deployment fail the build. A dropped cause or a readable field may stay with a reason in a comment that starts with `// log-policy:`. `log_leaks.rs` reads the log of the real binary while clients misbehave and dependencies are away.

`debug` and `trace` are refused outside `APP_ENV=dev`. A client address is written as its network, /24 for IPv4 and /48 for IPv6. The internal id of a user may be logged. A session id, a digest of a credential, a user agent and an unsalted hash of personal data may not. The path of a request and a method outside the HTTP standard are words of the client, so the route template and `_OTHER` stand in their place.

In the gateway this also decides:

- The access record has `client_network` in the place of the address, and no part of a digest of the credential. This amends [ADR 0038](0038-victorialogs-as-the-access-log-store.md). The archive line keeps the field `source_address`, because its contract takes an address, with the first address of the network.
- Every failed attempt to reach an upstream is one line `upstream.forward` with the service, the attempt, the time and the kind of failure, so a 502 or 504 explains itself.
- The local limits still use the whole address of the client. It stays in the memory of the pod.

## Consequences

A failure is logged once, by the code that knows the cause, and can be found by `operation`, `dependency` and `error.kind`. A new field, a new client library and a new command need a line in a list, which a reviewer sees.

The gate reads tokens and knows no types: it follows a name inside one function and judges a value by its name.

The scrubber knows patterns. A client chooses the length of some texts, so the patterns read the first 4,000 characters only, and the cut removes the whole last word. It cannot recognise a name of a person or a phone number without a country code, so the field list and the fixed messages carry that part. A panic text with a value in it is not logged; its location is.

Alternatives rejected: scrubbing in the log collector only, because the text has left the process by then; a hash of the address or the e-mail, because the input can be guessed; and an error text without its cause.
