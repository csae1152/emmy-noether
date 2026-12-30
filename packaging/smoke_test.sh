#!/usr/bin/env bash
# Starts a packaged program the way a customer does (no command, empty data
# folder), signs in, uploads a CSV and checks the result.
# Usage: smoke_test.sh /path/to/emmy-noether      (port 8080 must be free)
set -euo pipefail
bin=$1
url=http://127.0.0.1:8080
cd "$(mktemp -d)"
export HOME=$PWD/home XDG_DATA_HOME= LOCALAPPDATA
LOCALAPPDATA=$(cygpath -w "$PWD/home" 2>/dev/null || echo "$PWD/home")
export SSH_CONNECTION=test # no browser window
mkdir home

"$bin" --version
"$bin" </dev/null >server.log 2>&1 &
pid=$!
trap 'kill $pid 2>/dev/null || true; cat server.log' EXIT
for _ in $(seq 30); do curl -fs $url/health >/dev/null && break; sleep 0.5; done
curl -fsS $url/health; echo

# 40 days, 8 qubits, T1 halves on day 21; Excel style with semicolon and comma
awk 'BEGIN { print "backend;calibrated_at;qubit;param;value"
  for (d = 0; d < 40; d++) for (q = 0; q < 8; q++) {
    v = 200 + (d * 7 + q * 3) % 11; if (d > 20) v /= 2
    printf "smoke_dev;2026-%02d-%02d;%d;t1;0,000%03d\n", 1 + int(d / 28), 1 + d % 28, q, v } }' >data.csv

test "$(curl -s -o /dev/null -w '%{http_code}' $url/import)" = 303
curl -fsS -c jar -o /dev/null -d 'username=emmynoether&password=emmynoether' $url/login
curl -fsS -b jar -F file=@data.csv -F profile=auto $url/import >result.html
grep -A3 'Import finished' result.html
grep -q '8 level shifts (8 device-wide, 0 local)' <(tr -s ' \r\n' ' ' <result.html)
curl -fsS -b jar "$url/?backend=smoke_dev" | grep -q 'Watch list'

"$bin" overlay data.csv --out signals --format both
test -s signals/overlay-smoke_dev.parquet
"$bin" verify-overlay signals/overlay-smoke_dev.json --device smoke_dev --max-age 5000w | grep overlay:
status=0; "$bin" verify-overlay nothing.json --device smoke_dev || status=$?; test $status = 5
status=0; "$bin" check data.csv --device smoke_dev --baseline 2026-01-15 --run 2026-02-05 >check.json || status=$?
test $status = 3

"$bin" </dev/null | grep 'already running'
test -n "$(find home -name noether.db)"
echo "smoke test passed"
