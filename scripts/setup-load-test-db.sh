#!/usr/bin/env bash
# Drop, create and migrate the database of the isolated load-test environment.
#
# The service is stopped first and started again at the end, with the state topic emptied: the service registers its
# specifications at start and its relay publishes them, so a database that is dropped under a running service would
# leave the topic ahead of the new database (version 8 against 0), which is exactly the case in which the relay must
# publish nothing (the topic-ahead hold of the anti-entropy task, FR-77) until the writes of the run outgrow the
# topic. The restarted service starts cold, on a database and a topic that agree.
#
# Usage: setup-load-test-db.sh
# Acts only on the compose project $LOAD_TEST_PROJECT (default: <directory name>-load), always with the explicit file
# list of the isolated environment: `dropdb --if-exists --force` and `createdb` in its `database` container, then
# `docker compose run --rm migrate`, around `docker compose stop app`, the removal of the state topic, its fixture
# and `docker compose up --wait app`. The role and the database name are the ones the container was started with
# (POSTGRES_USER and POSTGRES_DB, which Compose takes from .env), not values read from the caller's shell. It refuses to run when that project has no running `database` container.
# Reads POLICY_TOPIC (default iam.policy.state.v1), the topic that is emptied.
# Exit status: 0 success; 1 a step failed; 2 the project is not running or is not an isolated project.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

dev_project="$(basename "$ROOT" | tr '[:upper:]' '[:lower:]' | tr -c 'a-z0-9_\n-' '-')"
project="${LOAD_TEST_PROJECT:-${dev_project}-load}"

# The development project must never be the target: refuse its name, however it was given.
if [ "$project" = "${COMPOSE_PROJECT_NAME-}" ] || [ "$project" = "$dev_project" ]; then
  echo "setup-load-test-db.sh: refusing to act on project '${project}': it must differ from the development project" >&2
  exit 2
fi

compose() {
  docker compose -p "$project" -f docker-compose.yml -f docker-compose.load_test.override.yml "$@"
}

if [ -z "$(compose ps --status running -q database 2>/dev/null)" ]; then
  echo "setup-load-test-db.sh: project '${project}' is not running; start it with scripts/with-load-test-stack.sh" >&2
  exit 2
fi

state_topic="${POLICY_TOPIC:-iam.policy.state.v1}"

# Nothing may write the topic while the database and the topic are replaced.
compose stop app || exit 1
# The variables are expanded by the shell inside the container, so the values come from the container itself.
compose exec -T database sh -c "dropdb -U \"\$POSTGRES_USER\" --if-exists --force \"\$POSTGRES_DB\"" || exit 1
compose exec -T database sh -c "createdb -U \"\$POSTGRES_USER\" \"\$POSTGRES_DB\"" || exit 1
compose run --rm --no-deps migrate || exit 1
# The topic is removed, the removal is awaited (a fixture that runs while the broker still lists the topic would keep it
# and the removal would then take it away), and the fixture creates it again.
kafka_topics() {
  compose exec -T kafka /opt/kafka/bin/kafka-topics.sh --bootstrap-server kafka:19092 "$@"
}
kafka_topics --delete --if-exists --topic "$state_topic" || exit 1
removal_attempts=0
while topics="$(kafka_topics --list)" && grep -qx -- "$state_topic" <<<"$topics"; do
  removal_attempts=$((removal_attempts + 1))
  [ "$removal_attempts" -lt 30 ] || { echo "setup-load-test-db.sh: the topic ${state_topic} was not removed" >&2; exit 1; }
  sleep 1
done
compose run --rm --no-deps kafka-topics || exit 1
compose up --detach --wait --wait-timeout 120 --no-deps app || exit 1
