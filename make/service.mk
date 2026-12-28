# Service-specific targets of api-gateway-service. The Makefile loads this file with `-include`;
# the template ships no such file, so a template sync never changes it. Every target here is
# documented in docs/make-targets-service.md.

.PHONY: bench-spikes schemathesis-iam test-chart chart-lint chart-test chart-render chart-rules-test
.PHONY: test-delivery-scripts check-additive-migrations verify-image k3d-up k3d-test k3d-drill k3d-down
.PHONY: test-deployed-smoke test-deployed-smoke-prod-safe

# `make stop` must also stop the profiled services (iam-gateway, gateway-stub). The template recipe
# stays `$(DOCKER_COMPOSE) stop`; docker compose reads COMPOSE_PROFILES, and `*` selects every profile.
stop: export COMPOSE_PROFILES := *

bench-spikes: ## Run the phase-0 spike benches (RS256 verify, GraphQL parse); never part of make ci
	mkdir -p target/reports/bench-spikes
	$(EXEC) bash -c 'set -o pipefail; cargo bench --locked -p service --bench spikes 2>&1 | tee target/reports/bench-spikes/spikes.txt'

schemathesis-iam: ## Run Schemathesis with an ephemeral ROLE_SERVICE token so it reaches the IAM operations past the 401; never part of make ci
	$(REQUIRE_DOCKER)
	scripts/schemathesis-iam.sh

test-chart: ## Lint, unit-test and render deploy/chart, check the renders and test the alert rules; never part of make ci
	$(REQUIRE_DOCKER)
	scripts/ci/test-chart.sh all

chart-lint: ## Lint deploy/chart with the test and prod values; never part of make ci
	scripts/ci/test-chart.sh lint

chart-test: ## Run the helm-unittest suites of deploy/chart; never part of make ci
	scripts/ci/test-chart.sh test

chart-render: ## Render deploy/chart for test and prod and check the renders against the admission rules; never part of make ci
	scripts/ci/test-chart.sh render

chart-rules-test: ## Test that the alert rules of deploy/chart fire and stay quiet as intended; never part of make ci
	$(REQUIRE_DOCKER)
	scripts/ci/test-chart.sh rules

test-delivery-scripts: ## Run the tests of the migration, verify, drill and platform scripts against local stubs; never part of make ci
	BATS_LIB_PATH="$(CURDIR)/.tools/bats/lib:/opt/bats/lib:/usr/lib/bats" $(BATS) $(BATS_ARGS) tests/delivery
	python3 -B -m unittest discover --start-directory scripts/service

check-additive-migrations: ## Fail when a new migration drops, renames, truncates or retypes something without a reason, against base_ref; never part of make ci
	scripts/ci/check-additive-migrations.sh --base "$(base_ref)"

verify-image: ## Build the image that verifies a deployed gateway (VERIFY_STAGE=verify or drill); it is never pushed; never part of make ci
	$(REQUIRE_DOCKER)
	docker build -f deploy/verify/verify.Dockerfile --target "$(or $(VERIFY_STAGE),verify)" -t "iam-$(or $(VERIFY_STAGE),verify):local" .

k3d-up: ## Start a disposable k3d cluster with the platform charts (PLATFORM_DIR) and install deploy/chart in it; never part of make ci
	$(REQUIRE_DOCKER)
	scripts/ci/k3d.sh up
	scripts/ci/k3d.sh install --values tests/k3d/values.yaml

k3d-test: ## Run the cluster tests of tests/k3d against the cluster of k3d-up; never part of make ci
	$(REQUIRE_DOCKER)
	scripts/ci/k3d-test.sh $(K3D_SUITES)

k3d-drill: ## Lose and restore the Kafka policy topic in the cluster of k3d-up; about 15 minutes; never part of make ci
	$(REQUIRE_DOCKER)
	scripts/ci/k3d-test.sh drill

k3d-down: ## Delete the k3d cluster of k3d-up with its registry, keys and passwords; never part of make ci
	scripts/ci/k3d.sh down

# The shared verification workflow of bootstrap-infrastructure calls these two with SITE_URL; for prod it adds
# `-prod-safe` to the name of a target. The suite is the same, because it only reads.
test-deployed-smoke: ## Check the gateway at SITE_URL with read-only requests; never part of make ci
	VERIFY_BASE_URL="$(patsubst %/,%,$(SITE_URL))" VERIFY_PROBES_FILE=deploy/verify/probes.json \
		VERIFY_REPORT_DIR=target/verify deploy/verify/run.sh smoke

test-deployed-smoke-prod-safe: test-deployed-smoke ## The same check under the name that the shared workflow uses for prod; never part of make ci
