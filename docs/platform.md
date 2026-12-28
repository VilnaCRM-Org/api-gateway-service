# The first deploy

What the owner sets, fills in and checks before this service runs on the platform clusters, first in test, then in prod. [What the platform has to provide](platform-requests.md) lists the work of bootstrap-infrastructure, [Helm chart](helm-chart.md) explains the values.

## Contents

- [Settings of the repository](#settings-of-the-repository)
- [Values that people fill in](#values-that-people-fill-in)
- [The first administrator](#the-first-administrator)
- [Seal all values of an environment](#seal-all-values-of-an-environment)
- [Order](#order)
- [Way back](#way-back)
- [Decisions of the owner](#decisions-of-the-owner)

## Settings of the repository

Only the owner can do these. No agent changes a setting.

| Setting | Value |
| --- | --- |
| Environment `publish` | With the signing key of the organisation and a rule that admits `main` only, as in user-service |
| Variable `API_GATEWAY_PUBLISH_ENABLED` | `true`, last: from then on each push to `main` publishes the image and the chart |
| Ruleset for `release/*` and deploy/prod | Only the release App may write, as in user-service. The App must have this repository in its installation |
| Rules of `main` | The checks of [repository-settings.md](repository-settings.md), `release / Release shape` as one more check, and "Require review from Code Owners". Without that rule `.github/CODEOWNERS` only asks for your review of the availability record and requires none |
| Ruleset `main: history` | Without any exception: nobody deletes `main` or force-pushes it |
| Label `hold-prod` | Create it. It stops a promotion |

[service-release.md](service-release.md) explains what the workflows then do.

## Values that people fill in

A person runs the check. No workflow does, on purpose: the first image has to be published before most of these values can exist, so a check in `publish.yml` would block the start.

`scripts/service/platform-readiness.py --env test|prod` names each value that is still missing, and shows none. An empty administrator is only a reminder. The script must pass before the tenant of the environment gets its deploy switch.

| Value, in `deploy/chart/values-<env>.yaml` | Where it comes from |
| --- | --- |
| `bootstrap.adminUserId` | Empty (`''`) until the environment has a user, see [the first administrator](#the-first-administrator). Then the UUID of an existing user of User service in the same environment. The placeholder of the chart is nobody; the Job `iam-bootstrap` refuses it, and with it the whole sync |
| `jwt.publicKeys` | The public half of the key with which User service signs in the same environment. It is no secret. Someone with access to the cluster prints it: `kubectl --namespace user-service[-test] get secret user-service-jwt-keys --output go-template='{{index .data "public.pem" \| base64decode}}'`. The schema refuses a private key, and the readiness script refuses a key that both environments have |
| `vilna-service.kafka.sealedUsers.platform.*` | The output of the script below |

To rotate the key of User service, add the new public key next to the old one here, release, and only then let User service sign with it. Remove the old key one token lifetime later.

## The first administrator

Sign-up goes through the gateway, so before the first release no user exists. Therefore `bootstrap.adminUserId` starts empty in test and prod. The Job `iam-bootstrap` then runs with `--without-admin`: it gives User service its right to register routes and names no administrator.

1. Release with the empty value. Sign-up works once User service has registered its routes ([step 5](#order)).
2. The person who is to administer the gateway signs up and gets their UUID from User service.
3. Set it in `bootstrap.adminUserId` and release. This change needs a review like any other: no sign-up makes anybody an administrator.

In prod, one command per step:

1. The person signs up in the CRM or on the website, confirms the address, signs in once and switches on the second factor. Stop if the address is already registered, or if a confirmation mail came that nobody asked for: somebody else may know the password of that account.
2. Someone with access to the prod cluster prints the UUID. Put the login in place of `<login>` in the file name, which names the cluster: test has the same database names, and a UUID from there locks everybody out of the gateway in prod. Put the address in place of `person@example.com`, in lower case. It must print one line that ends with `t`; otherwise stop.

   ```bash
   echo "SELECT id, confirmed FROM users WHERE normalized_email = 'person@example.com';" | kubectl --kubeconfig ~/.config/vilna-kube/prod-<login>.yaml -n databases exec -i pg-1 -c postgres -- psql -XAt -v ON_ERROR_STOP=1 -d users
   ```

3. A pull request sets the UUID in `bootstrap.adminUserId` of `values-prod.yaml`. A UUID is no secret, the address stays out of Git. The owner compares it with the line of step 2 and merges.
4. The release goes through test and is promoted. The value of prod has no effect in test.
5. Once the release runs in prod, this prints the UUID and nothing else. The Job itself is gone by then, because Argo CD deletes it when it succeeds.

   ```bash
   echo "SELECT u.subject_id FROM iam_user_roles u JOIN iam_roles r ON r.id = u.role_id WHERE r.name = 'iam-platform-admin' AND u.subject_kind = 'user' AND u.scope_kind = 'global' AND u.expires_at IS NULL AND u.revoked_at IS NULL;" | kubectl --kubeconfig ~/.config/vilna-kube/prod-<login>.yaml -n databases exec -i pg-1 -c postgres -- psql -XAt -v ON_ERROR_STOP=1 -d gateway
   ```

**In prod do this before real users arrive.** Until then nobody can give a role, end a session through the management API or read the audit log, and every route that needs a role answers 403.

Check the UUID before the release: the Job cannot ask User service whether the user exists. With a wrong one, nobody can administer the gateway, and the Job refuses every other name. Only a change in the database helps then.

Once set, the value must always name a current permanent administrator, because the Job runs in every release. To hand over, give the new person the role through the management API first and change the value before the old one loses it. Otherwise no release gets through.

A rollback to a release from before the hand-over brings the old name back, and the Job refuses it. Then put the current administrator into the values, or leave them empty: an empty value changes no administrator that exists, so it also frees a release that is stuck. Do not leave it empty for long, because the Job then no longer adds permissions that a new version gives to the administrator role.

## Seal all values of an environment

On a computer with `kubeseal` and `openssl`, with the public certificate of the cluster in a file ([bootstrap-infrastructure](https://github.com/VilnaCRM-Org/bootstrap-infrastructure/blob/main/docs/backend-launch.md) says how to fetch it):

```bash
scripts/service/seal-values.py --env test --cert sealing-test.crt
```

The script compares the certificate with the checksum that bootstrap-infrastructure names for the cluster, makes every password itself and prints ciphertext only. All of it or nothing: one run makes the two or three copies of a password, so never mix the lines of two runs. The heading of each block names the file for its lines.

| Block | Holds |
| --- | --- |
| This repository | The passwords of the four Kafka users, for the namespace of Kafka |
| `api-gateway-secrets` | The Secrets that the pods read ([Secrets](helm-chart.md#secrets)): eight in test, nine in prod |
| Other add-ons | The passwords of the logins `iam_owner` and `iam_runtime`, the hash of the password for Valkey, and in prod the password of the proxy in front of the log store |

Nobody sees a password, so there is nothing to note down. To replace one, run the script again and change all lines, then restart the pods, those of Valkey too. The cursor key changes too, which only ends the lists of decisions that somebody is paging through.

In prod `iam-control` reads the log store through a proxy of the platform. It does not start without the Secret `iam-control-log-store` and does not become ready without the proxy, which the platform still has to switch on ([platform-requests.md](platform-requests.md#still-missing-before-the-first-deploy)).

**Valkey reads its users only when it starts.** So the login of the gateway is refused until the three StatefulSets of Valkey have been restarted one after the other, as its [guide](https://github.com/VilnaCRM-Org/bootstrap-infrastructure/blob/main/docs/valkey.md) says. In prod the store already runs for other services, so the owner chooses the time ([decision 6](#decisions-of-the-owner)). Do it before `deploy.prod: true`.

## Order

First everything in test. Prod starts after the same step has worked there.

1. Merge the preparation of this repository and switch publishing on.
2. Bootstrap-infrastructure provides the [rows "before the first deploy"](platform-requests.md#still-missing-before-the-first-deploy).
3. Seal the values and fill in the others, until the readiness script passes. Restart Valkey once the new hash is in the cluster.
4. Set `kafka: true` and then `deploy.test: true` in the tenant. The Application of Kafka comes first: without its topics and users no pod becomes ready.
5. Switch on the route registration of User service with `deploy/routes/<env>/user-service.json` of this repository and `ROUTE_GATEWAY_URL=http://iam-control.api-gateway[-test].svc:8081`.
6. Name [the first administrator](#the-first-administrator) and release.
7. Later, for the routes that still need a role: import the operations of User service into the catalogue and give its users one ([decision 2](#decisions-of-the-owner)).
8. Sign `deploy/flags/availability-record.yaml` and merge that. The promotion reads the record from the released commit, so the signature needs one more release.
9. When that release has been healthy in test for 30 minutes, promote it.

Release User service only while the Rollout `iam-control` is `Healthy`, never during a release of the gateway. Old and new pods of `iam-control` both answer the registration of the routes, and an old one can refuse with 403 what the new one admits. One 403 ends the registration and with it the release of User service. After an aborted rollout of `iam-control`, first retry or revert it.

The upstream of User service needs no step: `iam-bootstrap` declares it from the reviewed list of the chart.

## Way back

Go back in the opposite order of the release:

1. Take the routes back with a release of User service that still has the registration Job, with `gatewayRoutes.graphqlOrigins` empty and the three operations not anonymous. A revert to a release from before the Job changes nothing in the gateway, because nothing registers then.
2. Then revert the release of the gateway: in test with a revert on `main`, in prod with the workflow "Service rollback".

Do not go back with the gateway alone when it is the release that brought `operationOrigins`. The stored routes stay, and the older gateway accepts the cookie of the CRM from the origins of the website on `/api/graphql`. The next registration of User service gets 403, and its release aborts.

An aborted rollout needs no step for the pods of the old version, because [each revision keeps its settings](helm-chart.md#settings-of-a-revision). The release of `a5ca081` is the exception: the pods of the version before it cannot read its ConfigMap. When its rollout is aborted, revert the release in Git too.

## Decisions of the owner

1. **The first administrator** of each environment: who it is, and in prod [before real users arrive](#the-first-administrator).
2. **A role for signed-in users.** The gateway checks every route that is not anonymous. A user without a role gets 403 on it, for example on `GET /api/users/{id}`. Anonymous routes, among them `/api/graphql`, work without a role. The CRM calls four others. Three of them, the sign-out and the upload and removal of the avatar, are open at the gateway for the launch; the link of a social account stays closed. See [the options](#a-signed-in-user-without-a-role).
3. **Social sign-in.** User service lists `GET /api/auth/social/{provider}`, its callback and `GET /api/oauth/authorize` as not anonymous. A browser sends no bearer token when it follows a link, so these answer 401 through the gateway. The launch does not need them: the chart of User service names no provider in either environment on 2026-12-28. Without the callback the link of a social account cannot end either, so its route stays closed too. To open the first two, User service changes its route file, and the reviewed list of this chart changes with it.
4. **The management API for people.** `bootstrap.iamHost` is empty, so administrators reach the API inside the cluster only. A public name needs a host of its own, because the seeded routes take the whole host.
5. **The availability record**: the targets, and the signature.
6. **The restart of Valkey in prod**: when, because the other services lose their connections for a moment.
7. **GraphQL without a check at the gateway.** `POST /api/graphql` is anonymous, because the sign-in and the registration go through it and User service lists it so. The gateway then checks no operation of it: a user without a role, or one whose session was ended in IAM, is judged by User service alone. The alternative is to close the route until the operations of User service are in the catalogue.

### A signed-in user without a role

| Option | What it takes | What it means for security |
| --- | --- | --- |
| **Prepared for the launch:** `POST /api/signout`, `POST` and `DELETE /api/users/{id}/avatar` are anonymous at the gateway | Three lines in the reviewed list and in the route files of both repositories | User service alone checks the token. It answers 401 without one and for a session that has ended there, and it lets only the owner change the avatar. A session that was ended only in IAM still reaches these three, as it reaches GraphQL today, which offers the sign-out and the removal of the avatar already. The gateway still refuses the cookie from every origin but its own and that of the CRM |
| A rule "any signed-in user" in the gateway | A new kind of route in the database, the policy state, the API and the gateway | The gateway checks the token and the revocations and asks for no role. The better end state, for all routes of the own account |
| A basic role for each new user | The operations of User service in the catalogue, a new consumer of `user.events.v1` that writes assignments, and the assignments of the users that exist | Exact and revocable for one user. A new user gets 403 until the event has arrived, and a role that one event writes for everybody needs its own guard |

User service counts the three operations for each user, or for each client address when the token is missing or invalid. The gateway has no limit of its own for them. The defaults are:

| Operation | Requests a minute | Variables of User service |
| --- | --- | --- |
| `POST /api/signout` | 10 | `SIGNOUT_RATE_LIMIT_*` |
| `POST` and `DELETE /api/users/{id}/avatar`, together | 5 | `USER_AVATAR_RATE_LIMIT_*` |
| All calls without a valid token | 100 | `GLOBAL_API_ANONYMOUS_RATE_LIMIT_*` |
| All calls of a signed-in user | 300 | `GLOBAL_API_AUTHENTICATED_RATE_LIMIT_*` |

None of the three opens `GET /api/users` or `POST /api/users/batch`, which are not about the own account.
