#!/bin/sh
# 서버 시험을 모두 돌린다. 시험용 DB와 폴더를 새로 만들어 서버를 띄우고, 끝나면 지운다.
# 실제 DB와 실제 세션 기록은 건드리지 않는다(프로젝트 폴더는 사본을 쓴다).
#
# 쓰는 법: tests/run.sh            (PostgreSQL 이 떠 있어야 한다)
#          FEEDEV_TEST_PORT=4330 tests/run.sh
#
# 검토·Git·설계 작업 시험은 버전과 세션 기록이 쌓인 설계 저장소 한 벌을 시험 재료로 쓴다(versions/v0.1, versions/v0.25,
# design/, data/). 이 저장소에는 그 재료가 들어 있지 않다. FEEDEV_LEGACY_REPO 로 그 폴더를 알려 준다
# (주지 않으면 이 폴더의 윗폴더를 본다). 재료가 없으면 재료가 필요 없는 시험(첫 설정)만 돌리고 3으로 끝난다.
set -eu
HERE=$(cd "$(dirname "$0")" && pwd)
PLATFORM=$(dirname "$HERE")
LEGACY="${FEEDEV_LEGACY_REPO:-$(dirname "$PLATFORM")}"
DB="feedev_test_$$"
PORT="${FEEDEV_TEST_PORT:-4329}"
WORK=$(mktemp -d)
SERVER_PID=""

cleanup() {
  [ -n "$SERVER_PID" ] && kill "$SERVER_PID" 2>/dev/null || true
  [ -n "${WRAPPER_PID:-}" ] && kill "$WRAPPER_PID" 2>/dev/null || true
  [ -f "$WORK/setup-server.pid" ] && kill "$(cat "$WORK/setup-server.pid")" 2>/dev/null || true
  dropdb --if-exists "$DB" 2>/dev/null || true
  dropdb --if-exists "${DB}_setup" 2>/dev/null || true
  rm -rf "$WORK"
}
trap cleanup EXIT INT TERM

(cd "$PLATFORM" && cargo build -q -p feedev-server)
BIN="${CARGO_TARGET_DIR:-$PLATFORM/target}/debug/feedev-server"
SHELL_DIR="$PLATFORM/shell"
PG_BASE="${FEEDEV_TEST_PG_BASE:-postgres://localhost}"
createdb "$DB"
export DATABASE_URL="$PG_BASE/$DB"

MATERIAL=""
if [ -d "$LEGACY/versions/v0.1" ] && [ -d "$LEGACY/versions/v0.25" ] && [ -d "$LEGACY/design" ] && [ -d "$LEGACY/data/sessions" ]; then
  MATERIAL=1
fi

status=0
if [ -n "$MATERIAL" ]; then
  # 폴더로 등록하는 프로젝트의 사본
  mkdir -p "$WORK/isos/versions" "$WORK/isos/data" "$WORK/empty"
  cp -R "$LEGACY/versions/v0.1" "$LEGACY/versions/v0.25" "$WORK/isos/versions/"
  cp -R "$LEGACY/design" "$WORK/isos/design"
  cp -R "$LEGACY/data/sessions" "$LEGACY/data/inbox" "$LEGACY/data/responses" "$WORK/isos/data/"

  FEEDEV_PASSWORD='admin-pass-0001' "$BIN" user-add --email admin@test.example --name '시험 관리자' --system-admin >/dev/null
  FEEDEV_PASSWORD='dev-pass-000001' "$BIN" user-add --email dev@test.example --name '시험 개발자' >/dev/null
  FEEDEV_PASSWORD='cust-pass-00001' "$BIN" user-add --email cust@test.example --name '시험 고객' >/dev/null
  FEEDEV_PASSWORD='other-pass-0001' "$BIN" user-add --email other@test.example --name '시험 외부인' >/dev/null
  "$BIN" project-add --slug isos --name 'ISOS 비대면진료' --root "$WORK/isos" >/dev/null
  "$BIN" project-add --slug second --name '둘째 프로젝트' --root "$WORK/empty" >/dev/null
  "$BIN" member-add --project isos --email dev@test.example --role developer >/dev/null
  "$BIN" member-add --project isos --email cust@test.example --role customer >/dev/null
  "$BIN" member-add --project second --email cust@test.example --role admin >/dev/null

  "$BIN" serve --bind "127.0.0.1:$PORT" --shell-dir "$SHELL_DIR" --data-dir "$WORK/data" >"$WORK/server.log" 2>&1 &
  SERVER_PID=$!
  for _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do
    curl -s -o /dev/null "http://127.0.0.1:$PORT/" && break
    sleep 0.25
  done

  python3 "$HERE/smoke.py" "http://127.0.0.1:$PORT" | grep -v '^통과' || status=1
  FEEDEV_LEGACY_REPO="$LEGACY" python3 "$HERE/git_smoke.py" "http://127.0.0.1:$PORT" --data-dir "$WORK/data" --db "$DB" | grep -v '^통과' || status=1
  python3 "$HERE/design_smoke.py" "http://127.0.0.1:$PORT" "$WORK/empty" | grep -v '^통과' || status=1
  python3 "$HERE/phase1_smoke.py" "http://127.0.0.1:$PORT" "$WORK/empty" | grep -v '^통과' || status=1
  python3 "$HERE/phase2_3_smoke.py" "http://127.0.0.1:$PORT" | grep -v '^통과' || status=1
  python3 "$HERE/rebuild_e2e.py" "http://127.0.0.1:$PORT" | grep -v '^통과' || status=1
  python3 "$HERE/multi_stack_e2e.py" "http://127.0.0.1:$PORT" | grep -v '^통과' || status=1
else
  echo "시험 재료(버전과 세션 기록이 쌓인 설계 저장소)가 없어 검토·Git·설계 작업 시험을 건너뜁니다: $LEGACY"
  echo "FEEDEV_LEGACY_REPO=<그 폴더> tests/run.sh 로 다시 돌리십시오. 지금은 첫 설정 시험만 돌립니다."
fi
# ---- 데스크톱 앱이 서버를 띄우는 길: DB를 스스로 만들고, 첫 계정을 앱에서 만들고, 띄운 쪽이 끝나면 따라 끝난다
SETUP_PORT=$((PORT + 1))
SETUP_TOKEN="setup-token-for-tests-0123456789"
cat >"$WORK/wrapper.sh" <<EOS
#!/bin/sh
"$BIN" serve --bind 127.0.0.1:$SETUP_PORT --shell-dir "$SHELL_DIR" --data-dir "$WORK/setup-data" --create-db --exit-with-parent >"$WORK/setup.log" 2>&1 &
echo \$! >"$WORK/setup-server.pid"
exec sleep 600
EOS
DATABASE_URL="$PG_BASE/${DB}_setup" FEEDEV_SETUP_TOKEN="$SETUP_TOKEN" sh "$WORK/wrapper.sh" &
WRAPPER_PID=$!
for _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24; do
  curl -s -o /dev/null "http://127.0.0.1:$SETUP_PORT/api/setup" && break
  sleep 0.25
done
python3 "$HERE/setup_smoke.py" "http://127.0.0.1:$SETUP_PORT" "$SETUP_TOKEN" | grep -v '^통과' || status=1
if psql -d postgres -Atc "select 1 from pg_database where datname = '${DB}_setup'" | grep -q 1; then
  echo "통과로 셈 · 없던 DB를 서버가 만듦" >/dev/null
else
  echo "실패 · 없던 DB를 서버가 만들지 않음"
  status=1
fi
SETUP_SERVER=$(cat "$WORK/setup-server.pid")
kill -9 "$WRAPPER_PID" 2>/dev/null || true
wait "$WRAPPER_PID" 2>/dev/null || true
WRAPPER_PID=""
sleep 3
if kill -0 "$SETUP_SERVER" 2>/dev/null; then
  echo "실패 · 띄운 프로그램이 죽었는데 서버가 남아 있음"
  status=1
fi
cat "$WORK/setup.log" >>"$WORK/server.log"

# 서버 잘못으로 끝난 요청이 하나도 없어야 한다. 시험이 일부러 내는 502(호스트가 요청을 받지 않음)는 뺀다
if grep -i -E 'panicked|처리 중 오류| → 500' "$WORK/server.log" | grep -q .; then
  echo "서버 기록에 오류가 있습니다:"
  grep -i -E 'panicked|처리 중 오류| → 5' "$WORK/server.log" | cut -c1-240 | head -20
  status=1
fi
# 결과 줄은 '실패 0'이어야 한다(위의 grep 은 통과 줄만 걸러서 실패 여부를 알려 주지 않는다)
# 시험 재료가 없어 건너뛴 시험이 있으면, 돌린 시험이 모두 통과했어도 3으로 끝낸다(다 돌린 것으로 읽히지 않게)
if [ -z "$MATERIAL" ] && [ "$status" -eq 0 ]; then
  status=3
fi
exit $status
