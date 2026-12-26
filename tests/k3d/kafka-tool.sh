#!/usr/bin/env bash
# Runs the Kafka tool of its own name in the pod of the broker, so scripts/drill/kafka-cli-reader.sh reads the real
# broker without Java on this machine. tests/k3d/drill.bats links it as kafka-get-offsets.sh and
# kafka-console-consumer.sh.
set -euo pipefail
exec kubectl --namespace kafka-test exec deployment/kafka -- env KAFKA_HEAP_OPTS=-Xmx128m "/opt/kafka/bin/$(basename "$0")" "$@"
