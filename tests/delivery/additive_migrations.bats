#!/usr/bin/env bats
# scripts/ci/check-additive-migrations.sh (Story 16.8, T16.8.5).

bats_require_minimum_version 1.8.0
load helper

setup() {
  delivery_setup
  script="${REPO_ROOT}/scripts/ci/check-additive-migrations.sh"
}

# migration <name> <SQL>
migration() {
  mkdir -p "${BATS_TEST_TMPDIR}/migrations"
  printf '%s\n' "$2" >"${BATS_TEST_TMPDIR}/migrations/$1.up.sql"
}

# refuses <SQL> <word of the finding>
refuses() {
  migration one "$1"
  run "$script" "${BATS_TEST_TMPDIR}/migrations/one.up.sql"
  assert_failure 1
  assert_output --partial "$2"
}

accepts() {
  migration one "$1"
  run "$script" "${BATS_TEST_TMPDIR}/migrations/one.up.sql"
  assert_success
}

@test "destructive statements are refused" {
  refuses 'ALTER TABLE a DROP COLUMN b;' 'drops'
  refuses 'drop /* why */ table a;' 'drops'
  refuses 'ALTER TABLE a RENAME COLUMN b TO c;' 'renames'
  refuses 'TRUNCATE a;' 'truncates'
  refuses 'ALTER TABLE a ALTER COLUMN b TYPE bigint;' 'retypes'
  refuses 'ALTER TABLE a ALTER "b" SET DATA TYPE bigint;' 'retypes'
}

@test "a statement split over lines, after a comment marker in a string, or in a function body is refused" {
  refuses $'ALTER TABLE a\n  DROP\n  COLUMN b;' 'drops'
  refuses "SELECT '--'; DROP TABLE a;" 'drops'
  refuses "SELECT 'it''s /*'; DROP TABLE a;" 'drops'
  refuses $'DO $$ BEGIN EXECUTE \'DROP TABLE a\'; END $$;' 'drops'
  refuses $'/* outer /* inner */ */ DROP TABLE a;' 'drops'
}

@test "additive statements are accepted" {
  accepts 'CREATE TABLE a (dropped_at timestamptz, type text); ALTER TABLE a ADD COLUMN b int;'
  accepts 'ALTER TABLE a ALTER COLUMN b DROP NOT NULL;'
  accepts 'CREATE TRIGGER t BEFORE UPDATE OR DELETE OR TRUNCATE ON a EXECUTE FUNCTION f();'
  accepts 'REVOKE TRUNCATE, DELETE ON a FROM b;'
  accepts $'-- DROP TABLE a;\n/* RENAME /* TRUNCATE a */ */ SELECT 1;'
}

@test "an exception needs a reason" {
  refuses $'-- additive-ok:\nDROP TABLE a;' 'drops'
  accepts $'-- additive-ok: the table was never read by a release\nDROP TABLE a;'
  assert_output --partial 'never read by a release'
}

@test "new, changed, renamed and untracked migrations are compared with the base" {
  local root="${BATS_TEST_TMPDIR}"
  git init -q -b main "$root"
  git -C "$root" config user.email test@example.com
  git -C "$root" config user.name test
  migration 1_old 'DROP TABLE released;'
  git -C "$root" add migrations
  git -C "$root" commit -q -m base
  git -C "$root" checkout -q -b topic
  run "$script" --root "$root" --base main
  assert_success
  assert_output --partial '0 migration(s)'

  migration 2_new 'DROP TABLE a;'
  run "$script" --root "$root" --base main
  assert_failure 1
  assert_output --partial '2_new'

  git -C "$root" add migrations
  git -C "$root" commit -q -m new
  run "$script" --root "$root" --base main
  assert_failure 1

  git -C "$root" rm -q migrations/2_new.up.sql
  git -C "$root" mv migrations/1_old.up.sql migrations/3_old.up.sql
  run "$script" --root "$root" --base main
  assert_failure 1
  assert_output --partial '3_old'
}

@test "an unknown base, a missing file and a bad option are errors, not a pass" {
  run "$script" --base no-such-ref
  assert_failure 2
  run "$script" "${BATS_TEST_TMPDIR}/none.up.sql"
  assert_failure 2
  run "$script" --bogus
  assert_failure 2
}
