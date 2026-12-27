#!/usr/bin/env bash
# Find access decisions of one day in the locked archive (Story 16.15; docs/operations.md, "The archive of access
# decisions"). It only reads, and it deletes its copy, which holds the ids of people.
#
# Usage: scripts/verify/archive-find.sh --day <YYYY-MM-DD> (--count | <filter>...)
#   --trace-id <id>        the request id of the answer (`x-request-id`), with or without dashes
#   --user-id <uuid>       the user
#   --decision-id <uuid>   the decision; only when the collector keeps this field
#   --outcome <word>       allow, deny or error
#   --lane <lane>          audit or access
#   --count                print the number of lines of the day and nothing else, to compare it with the store
# Every filter that is given has to hold. The day is in UTC. With a filter the next day is searched too, because the
# line of a decision just before midnight can be written after it.
# ARCHIVE_SOURCE is the directory above the years: a remote of rclone (default archive:log-archive/logs/gateway) or a
# local directory. Needs jq, gzip and, for a remote, rclone with a token that may only read.
# Prints one JSON line for each decision. Exit status: 0 found; 1 no line matches; 2 usage error, or the day cannot be
# read. A day without objects is an error and not "nothing found".
set -euo pipefail

usage() { sed -n '5,12s/^# \{0,1\}//p' "$0" >&2; exit 2; }
fail() { echo "archive-find.sh: $*" >&2; exit 2; }

uuid='^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$'
day='' count=false
filter='{}'
# want <field> <value> <pattern>: a value in another form can match no line, so it is refused.
want() {
  [[ "$2" =~ $3 ]] || fail "'$2' is no value of $1"
  filter="$(jq --compact-output --arg field "$1" --arg value "$2" '.[$field] = $value' <<<"$filter")"
}
command -v jq >/dev/null || fail "jq is required"
while [ $# -gt 0 ]; do
  [ "$1" = --count ] || [ $# -ge 2 ] || usage
  value="${2:-}"
  case "$1" in
    --count) count=true; shift; continue ;;
    --day) day="$value" ;;
    --trace-id) value="${value//-/}"; want trace_id "${value,,}" '^[0-9a-f]{32}$' ;;
    --user-id) want user_id "${value,,}" "$uuid" ;;
    --decision-id) want decision_id "${value,,}" "$uuid" ;;
    --outcome) want outcome "$value" '^(allow|deny|error)$' ;;
    --lane) want lane "$value" '^(audit|access)$' ;;
    *) usage ;;
  esac
  shift 2
done
[[ "$day" =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}$ ]] && [ "$(date -u -d "$day" +%F 2>/dev/null)" = "$day" ] || fail "--day is not a day such as 2026-12-25"
if [ "$count" = true ]; then
  [ "$filter" = '{}' ] || usage
else
  [ "$filter" != '{}' ] || usage
fi

source="${ARCHIVE_SOURCE:-archive:log-archive/logs/gateway}"
umask 077
copy="$(mktemp -d)"
trap 'rm -rf "$copy"' EXIT

# fetch <day>: the objects of the day in $copy/<day>.
fetch() {
  local from
  from="${source%/}/$(date -u -d "$1" +%Y/%m/%d)"
  mkdir "$copy/$1"
  if [[ "$source" == *:* ]]; then
    command -v rclone >/dev/null || fail "rclone is required for ${source}"
    # A directory that is not there is no error of an object store, so an empty copy is judged below.
    rclone copy "$from" "$copy/$1" >&2 || fail "${from} cannot be copied"
  elif [ -d "$from" ]; then
    cp -R "$from/." "$copy/$1"
  fi
}

# lines <day>: every line of the day.
lines() {
  local object
  while IFS= read -r object; do
    gzip --decompress --stdout "$object" || return 1
  done < <(find "$copy/$1" -type f -name '*.gz' | sort)
}

fetch "$day"
[ -n "$(find "$copy/$day" -type f -name '*.gz' -print -quit)" ] || fail "the archive holds nothing of ${day}"
if [ "$count" = true ]; then
  lines "$day" >"$copy/lines" || fail "an object of ${day} is damaged"
  wc -l <"$copy/lines"
  exit 0
fi
next="$(date -u -d "$day + 1 day" +%F)"
fetch "$next"
{ lines "$day" && lines "$next"; } >"$copy/lines" || fail "an object of ${day} or ${next} is damaged"
# The collector stores the field `audit_event` of the gateway as `event`; its first word is the lane.
jq --compact-output --argjson filter "$filter" '. as $line
  | select($filter | to_entries | all(.value as $value
      | if .key == "lane" then ($line.event // "" | startswith($value + ".")) else $value == $line[.key] end))' \
  "$copy/lines" >"$copy/found" || fail "a line of ${day} or ${next} is no JSON"
[ -s "$copy/found" ] || { echo "archive-find.sh: no line of ${day} or ${next} matches" >&2; exit 1; }
cat "$copy/found"
