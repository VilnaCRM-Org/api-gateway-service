#!/usr/bin/env bash
# Refuse a migration that the running release could not survive (Story 16.8, T16.8.5).
#
# Usage: scripts/ci/check-additive-migrations.sh [--root <dir>] [--base <ref> | <file>...]
# Migrations run in a hook before the workloads change, while the previous release still serves, so a new `*.up.sql` may
# only add. The script reads every `migrations/*.up.sql` that is new or changed against the merge base of <ref> (default
# origin/main) and HEAD, the uncommitted and untracked ones included, or exactly the files that are named. It refuses
# a file that drops (DROP, except DROP NOT NULL, which only widens what a column accepts), renames (RENAME),
# truncates (TRUNCATE as a statement, not as a trigger event or a right) or retypes a column (ALTER ... TYPE).
# Comments are removed first; the text of strings and function bodies is read too, because it can be executed.
# A deliberate exception carries the line `-- additive-ok: <reason>`; the script then prints a note and passes.
# Exit status: 0 nothing refused; 1 at least one file refused; 2 usage error, or the changed files cannot be read.
set -euo pipefail

usage() {
  echo "usage: scripts/ci/check-additive-migrations.sh [--root <dir>] [--base <ref> | <file>...]" >&2
}
fail() {
  echo "check-additive-migrations.sh: $1" >&2
  exit 2
}

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
base=origin/main
base_given=false
files=()
while [ $# -gt 0 ]; do
  case "$1" in
    -h | --help) usage; exit 0 ;;
    --root | --base)
      [ $# -ge 2 ] && [ -n "$2" ] || { usage; exit 2; }
      if [ "$1" = --root ]; then root="$2"; else base="$2"; base_given=true; fi
      shift 2
      ;;
    -*) usage; exit 2 ;;
    *) files+=("$1"); shift ;;
  esac
done
if [ "${#files[@]}" -gt 0 ] && [ "$base_given" = true ]; then
  usage
  exit 2
fi
cd "$root" || fail "no such directory: ${root}"

if [ "${#files[@]}" -eq 0 ]; then
  merge_base="$(git merge-base "$base" HEAD 2>/dev/null)" || fail "no merge base of ${base} and HEAD; fetch the base branch"
  # --no-renames: a renamed migration is a new one to the database. Diffed against the working tree, so that an
  # uncommitted file is read too.
  changed="$(git diff --name-only --no-renames --diff-filter=d "$merge_base" -- 'migrations/*.up.sql')" ||
    fail "the changed migrations cannot be listed"
  untracked="$(git ls-files --others --exclude-standard -- 'migrations/*.up.sql')" ||
    fail "the untracked migrations cannot be listed"
  while IFS= read -r file; do
    [ -z "$file" ] || files+=("$file")
  done < <(printf '%s\n%s\n' "$changed" "$untracked" | LC_ALL=C sort -u)
fi

# sql_without_comments <file>: the SQL in upper case on one line, comments replaced by a space. Block comments nest,
# as in PostgreSQL; a comment marker inside a quoted string or identifier is text.
sql_without_comments() {
  awk '
    { text = text $0 "\n" }
    END {
      length_of = length(text)
      for (i = 1; i <= length_of; i++) {
        c = substr(text, i, 1)
        two = substr(text, i, 2)
        if (line) { if (c == "\n") { line = 0; out = out " " } continue }
        if (depth) {
          if (two == "/*") { depth++; i++ } else if (two == "*/") { depth--; i++ }
          continue
        }
        if (quote != "") {
          if (escapes && c == "\\") { out = out c substr(text, i + 1, 1); i++; continue }
          if (c == quote) quote = ""
          out = out (c == "\n" ? " " : c)
          continue
        }
        if (two == "--") { line = 1; i++; continue }
        if (two == "/*") { depth = 1; i++; out = out " "; continue }
        if (c == "\047" || c == "\"") { quote = c; escapes = (c == "\047" && substr(text, i - 1, 1) ~ /[Ee]/) }
        out = out (c ~ /[[:space:]]/ ? " " : c)
      }
      print toupper(out)
    }
  ' "$1" | tr -s ' '
}

# findings_of <file>: one line per kind of destructive statement.
findings_of() {
  local sql
  sql="$(sql_without_comments "$1")" || return 2
  # `DROP NOT NULL` is the one additive DROP. TRUNCATE followed by ON, OR or a comma is a trigger event or a right.
  sql="$(sed -E 's/(^|[^A-Z0-9_])DROP NOT NULL([^A-Z0-9_]|$)/\1\2/g; s/(^|[^A-Z0-9_])TRUNCATE ?(ON |OR |,)/\1\2/g' <<<"$sql")"
  grep -Eq '(^|[^A-Z0-9_])DROP([^A-Z0-9_]|$)' <<<"$sql" && echo "drops (DROP)"
  grep -Eq '(^|[^A-Z0-9_])RENAME([^A-Z0-9_]|$)' <<<"$sql" && echo "renames (RENAME)"
  grep -Eq '(^|[^A-Z0-9_])TRUNCATE([^A-Z0-9_]|$)' <<<"$sql" && echo "truncates (TRUNCATE)"
  grep -Eq '(^|[^A-Z0-9_])ALTER (COLUMN )?("[^"]+"|[A-Z0-9_]+) (SET DATA )?TYPE([^A-Z0-9_]|$)' <<<"$sql" && echo "retypes a column (ALTER ... TYPE)"
  return 0
}

status=0
for file in "${files[@]}"; do
  [ -f "$file" ] || fail "no such file: ${file}"
  findings="$(findings_of "$file")" || fail "cannot read ${file}"
  [ -n "$findings" ] || continue
  findings="$(paste -s -d , - <<<"$findings" | sed 's/,/, /g')"
  reason="$(sed -n -E 's/^[[:space:]]*--[[:space:]]*additive-ok:[[:space:]]*([^[:space:]].*)$/\1/p' "$file" | head -n 1)"
  if [ -n "$reason" ]; then
    echo "note: ${file} ${findings}; accepted: ${reason}"
  else
    echo "${file}: ${findings}. The running release may still use what this removes: split the change, or add '-- additive-ok: <reason>'." >&2
    status=1
  fi
done
[ "$status" -ne 0 ] || echo "check-additive-migrations.sh: ${#files[@]} migration(s) checked"
exit "$status"
