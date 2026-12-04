#!/usr/bin/env bash
# Exercise the actual remote transaction with temporary files and command doubles.
# No network connections, system users or host services are used.
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
# shellcheck source=scripts/release/deploy-ops-server.sh
source "$root/scripts/release/deploy-ops-server.sh"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
readonly old_port=7017 new_port=8080

fail() { printf 'FAIL %s: %s\n' "$scenario" "$*" >&2; cat "$case_dir/run.log" >&2; exit 1; }
check() { "$@" || fail "assertion failed: $*"; }
id() { [[ $* == vergen ]]; }
sleep() { :; }
hash_file() { if command -v sha256sum >/dev/null; then command sha256sum "$1"; else shasum -a 256 "$1"; fi; }

# Only allow the filesystem operations used by the transaction, confined to
# this test directory. Never delegate to real sudo or systemctl, even on Linux.
sudo() {
  [[ $1 == -n ]] || return 90
  shift
  local cmd=$1 a
  shift
  # In an EXIT trap, bare return can reuse the failed deployment's status.
  case $cmd in
    systemctl) fake_systemctl "$@"; return $? ;;
    ss) fake_ss "$@"; return $? ;;
    sha256sum) [[ $1 == "$case_dir/"* ]] || return 90; hash_file "$1"; return $? ;;
    mktemp|rm|mv|cp|chmod|tee|install|test|chown|stat) ;;
    *) printf 'unexpected sudo command: %s\n' "$cmd" >&2; return 90 ;;
  esac
  for a in "$@"; do
    if [[ $a == /* && $a != "$case_dir/"* ]]; then echo "unsafe argument: $a" >&2; return 90; fi
  done
  if [[ $cmd == chown ]]; then
    [[ $# == 4 && $1 == -h && $2 == -- && $3 == vergen:vergen && $4 == "$case_dir/"* ]] || return 90
    printf '%s\n' "$4" >>"$case_dir/ownership"
  elif [[ $cmd == stat ]]; then
    [[ $# == 4 && $1 == -c && $2 == %h && $3 == -- ]] || return 90
    command stat -c %h -- "$4" 2>/dev/null || command stat -f %l "$4"
  elif [[ $cmd == install && $1 == -d ]]; then
    [[ $* == "-d -o vergen -g vergen -m 0755 "* ]] || return 90
    command mkdir -p "${!#}"
  elif [[ $cmd == mv && ${!#} == "$fixture_unit" && $1 == -f && $2 == *.new.* && $scenario == switch-failure ]]; then
    return 1
  else
    command "$cmd" "$@"
  fi
}

fake_ss() {
  local filter='src 127.0.0.1 and sport = :' port pid
  [[ $# == 3 && $1 == -H && $2 == -4ltnp && $3 == "$filter"* ]] || return 90
  [[ $scenario != missing-ss ]] || return 127
  port=${3#"$filter"}
  if [[ ! -f $fixture_unit ]] || ! grep -Fq "127.0.0.1:$port " "$fixture_unit"; then return 0; fi
  pid=$(cat "$case_dir/pid")
  if [[ $scenario == foreign-listener && $(cat "$fixture_bin") == NEW_BINARY ]]; then pid=${pid}0; fi
  printf 'LISTEN 0 4096 127.0.0.1:%s 0.0.0.0:* users:(("vergen-server",pid=%s,fd=9))\n' "$port" "$pid"
}

fake_systemctl() {
  local action=$1 state
  shift
  printf '%s %s\n' "$action" "$*" >>"$case_dir/systemctl.log"
  case $action in
    show) case $2 in
      LoadState) if [[ -e $fixture_unit ]]; then printf 'loaded\n'; else printf 'not-found\n'; return 4; fi ;;
      ActiveState) cat "$case_dir/active" ;;
      SubState) cat "$case_dir/substate" ;;
      MainPID) cat "$case_dir/pid" ;;
      ExecStart) sed -n 's/^ExecStart=/argv[]= /p' "$fixture_unit" ;;
      *) return 90 ;;
    esac ;;
    is-enabled) state=$(cat "$case_dir/enabled"); echo "$state"; [[ $state == enabled ]] ;;
    is-active) [[ $(cat "$case_dir/active") == active ]] ;;
    reset-failed) [[ $# == 1 && $1 == vergen-server.service ]] || return 90; rm -f "$case_dir/start-limit" ;;
    restart)
      if [[ $scenario == disconnected-hup && $(cat "$fixture_bin") == NEW_BINARY ]]; then
        /bin/sh -c 'kill -HUP "$PPID"'; return 1
      fi
      if [[ $scenario == loop-both-fail || ( $scenario == restart-failure || $scenario == disconnected-restart ) && $(cat "$fixture_bin") == NEW_BINARY ]]; then
        echo failed >"$case_dir/active"; return 1
      fi
      if [[ $scenario == start-limit && $(cat "$fixture_bin") == NEW_BINARY ]]; then touch "$case_dir/start-limit"; fi
      if [[ -e $case_dir/start-limit ]]; then echo failed >"$case_dir/active"; return 1; fi
      if [[ $scenario == restored-data && $(cat "$fixture_bin") == NEW_BINARY ]]; then
        local file
        for file in "$case_dir/data" "$case_dir/data/downloads" "$case_dir/data"/vergen.db{,-wal,-shm}; do
          grep -Fxq "$file" "$case_dir/ownership" || return 1
        done
      fi
      echo 417 >"$case_dir/pid"
      echo active >"$case_dir/active" ;;
    stop) echo inactive >"$case_dir/active" ;;
    enable) echo enabled >"$case_dir/enabled" ;;
    disable) echo disabled >"$case_dir/enabled" ;;
    daemon-reload) : ;;
    *) return 90 ;;
  esac
}

curl() {
  local url=${!#} port payload
  [[ $url == http://127.0.0.1:*/healthz && $* == *':HTTP%{http_code}'* ]] || return 90
  port=${url#http://127.0.0.1:}; port=${port%/healthz}
  echo "$port" >>"$case_dir/probes"
  payload=$(cat "$fixture_bin")
  if [[ $scenario == changing-pid && $payload == NEW_BINARY ]]; then
    echo $(( $(cat "$case_dir/pid") + 1 )) >"$case_dir/pid"
  fi
  if [[ $scenario == staging-cleanup && $payload == NEW_BINARY && -d $case_dir/stage ]]; then
    rm -r -- "$case_dir/stage" # Simulate the runner's always() cleanup while activation is pending.
  fi
  # A TCP connection and HTTP 200 from another handler are not proof of health.
  case "$scenario:$payload" in
    *health*:NEW_BINARY|fresh-failure:NEW_BINARY|inactive:NEW_BINARY|rollback-failure:*|staging-cleanup:*)
      printf 'not ok:HTTP200'; return 0 ;;
  esac
  grep -Fq "127.0.0.1:$port " "$fixture_unit" || return 7
  printf 'ok:HTTP200'
}

setup_case() {
  scenario=$1
  case_dir=$work/$scenario
  stage=$case_dir/stage; fixture_bin=$case_dir/bin/vergen-server
  fixture_unit=$case_dir/systemd/vergen-server.service; data=$case_dir/data; backups=$case_dir/backup
  mkdir -p "$stage" "$case_dir/bin" "$case_dir/systemd" "$backups" "$data/downloads"
  printf 'sqlite fixture\n' >"$data/vergen.db"; printf 'download fixture\n' >"$data/downloads/release.deb"
  if [[ $scenario == fresh-success ]]; then rm -rf "$data"; fi
  if [[ $scenario == restored-data ]]; then
    echo "WAL fixture" >"$data/vergen.db-wal"; echo "SHM fixture" >"$data/vergen.db-shm"
  elif [[ $scenario == linked-database ]]; then
    ln -s "$data/downloads/release.deb" "$data/vergen.db-wal"
  fi
  : >"$case_dir/systemctl.log"; : >"$case_dir/probes"; : >"$case_dir/ownership"; echo 710 >"$case_dir/pid"
  if [[ $scenario == fresh-* ]]; then
    echo disabled >"$case_dir/enabled"; echo inactive >"$case_dir/active"
  else
    printf 'OLD_BINARY\n' >"$fixture_bin"; chmod 755 "$fixture_bin"
    write_unit "$old_port" | sed 's/VergeN ops server/old release/' >"$fixture_unit"
    cp "$fixture_unit" "$case_dir/old.unit"
    echo enabled >"$case_dir/enabled"; echo active >"$case_dir/active"
    if [[ $scenario == inactive ]]; then
      echo disabled >"$case_dir/enabled"; echo inactive >"$case_dir/active"
    fi
    case $scenario in
      repair-limited) echo failed >"$case_dir/active"; touch "$case_dir/start-limit" ;;
      repair-loop|loop-both-fail)
        echo activating >"$case_dir/active"; echo auto-restart >"$case_dir/substate"; touch "$case_dir/start-limit" ;;
      ordinary-start) echo activating >"$case_dir/active"; echo start-post >"$case_dir/substate" ;;
    esac
  fi
  if [[ $scenario == unchanged ]]; then
    digest=$(hash_file "$fixture_bin")
  else
    printf 'NEW_BINARY\n' >"$stage/vergen-server"; digest=$(hash_file "$stage/vergen-server")
  fi
  digest=${digest%% *}
  if [[ $scenario == corrupt-upload ]]; then printf 'corrupt' >>"$stage/vergen-server"; fi
}

for scenario in upgrade unchanged fresh-success restart-failure health-failure switch-failure inactive fresh-failure rollback-failure corrupt-upload \
    start-limit foreign-listener changing-pid missing-ss restored-data linked-database \
    disconnected-success disconnected-restart disconnected-hup repair-limited repair-loop ordinary-start loop-both-fail staging-cleanup; do
  setup_case "$scenario"
  set +e
  if [[ $scenario == disconnected-* ]]; then
    mkfifo "$case_dir/console"; : <"$case_dir/console" & reader=$!
    exec 9>"$case_dir/console"; wait "$reader"
    run_transaction "$stage" "$digest" "$new_port" "$fixture_bin" "$fixture_unit" "$data" "$backups" >&9 2>&1
    rc=$?; exec 9>&-
  else
    run_transaction "$stage" "$digest" "$new_port" "$fixture_bin" "$fixture_unit" "$data" "$backups" >"$case_dir/run.log" 2>&1
    rc=$?
  fi
  set -e
  case $scenario in
    upgrade|unchanged|fresh-success|restored-data|repair-limited|repair-loop|disconnected-success)
      check test "$rc" -eq 0
      if [[ $scenario != disconnected-success ]]; then check grep -qx 'Ops server active and healthy.' "$case_dir/run.log"; fi
      check grep -qx "$new_port" "$case_dir/probes"
      check test "$(cat "$case_dir/active")" = active
      check test "$(cat "$case_dir/enabled")" = enabled
      if [[ $scenario == unchanged ]]; then check grep -qx OLD_BINARY "$fixture_bin"; else check grep -qx NEW_BINARY "$fixture_bin"; fi
      if [[ $scenario == restored-data ]]; then
        check test "$(wc -l < "$case_dir/ownership")" -eq 5
        check grep -qx 'WAL fixture' "$data/vergen.db-wal"; check grep -qx 'SHM fixture' "$data/vergen.db-shm"
      fi ;;
    fresh-failure)
      check test "$rc" -ne 0
      check grep -Fq 'there was no previous deployment.' "$case_dir/run.log"
      check test ! -e "$fixture_bin"; check test ! -e "$fixture_unit"
      check test "$(cat "$case_dir/active")" = inactive; check test "$(cat "$case_dir/enabled")" = disabled ;;
    *)
      check test "$rc" -ne 0
      check grep -qx OLD_BINARY "$fixture_bin"; check cmp "$case_dir/old.unit" "$fixture_unit"
      if [[ $scenario == ordinary-start ]]; then
        check grep -Fq 'unsettled service state: activating/start-post' "$case_dir/run.log"
        check test "$(cat "$case_dir/active")" = activating
        if grep -Eq '^(stop|restart|reset-failed) ' "$case_dir/systemctl.log"; then fail 'took over an unrelated start'; fi
      elif [[ $scenario == missing-ss || $scenario == linked-database ]]; then
        check test ! -s "$case_dir/probes"
        check test "$(cat "$case_dir/active")" = active
        if grep -q '^restart' "$case_dir/systemctl.log"; then fail 'restarted before preflight succeeded'; fi
        if [[ $scenario == missing-ss ]]; then check grep -Fq 'ss with process information is required' "$case_dir/run.log"
        else
          check grep -Fq 'refusing linked database file' "$case_dir/run.log"
          if grep -Fq 'vergen.db-wal' "$case_dir/ownership"; then fail 'chown called on a linked file'; fi
        fi
      elif [[ $scenario == corrupt-upload ]]; then
        check grep -Fq 'binary checksum mismatch' "$case_dir/run.log"; check test ! -s "$case_dir/probes"
      elif [[ $scenario == rollback-failure || $scenario == loop-both-fail || $scenario == staging-cleanup ]]; then
        check grep -Fq "ROLLBACK FAILED; backup retained at $backups/" "$case_dir/run.log"
        kept=$(find "$backups" -name binary -type f); check cmp "$kept" "$fixture_bin"
        check cmp "$(dirname "$kept")/unit" "$case_dir/old.unit"; check grep -qx "port=$old_port" "$(dirname "$kept")/previous-state"
        check grep -Fq 'ROLLBACK FAILED' "$(dirname "$kept")/deploy.log"
        if [[ $scenario == staging-cleanup ]]; then
          check test ! -e "$stage"
          check test -n "$(find "$(dirname "$kept")" -name deploy.log -perm 0600 -type f -print)"
          check test -z "$(find "$backups" -name 'vergen-deploy-log.*' -print)"
        fi
        if [[ $scenario == loop-both-fail ]]; then
          check test "$(cat "$case_dir/active")" = failed
          check grep -qx 'state=auto-restart' "$(dirname "$kept")/previous-state"
        fi
      else
        case $scenario in
          disconnected-hup) check test "$rc" -eq 129 ;;
          disconnected-restart) check test "$rc" -eq 1 ;;
          *) check grep -qx 'Previous deployment restored.' "$case_dir/run.log" ;;
        esac
        if [[ $scenario == inactive ]]; then
          check test "$(cat "$case_dir/active")" = inactive; check test "$(cat "$case_dir/enabled")" = disabled
          if grep -qx "$old_port" "$case_dir/probes"; then fail 'originally inactive service should not be started'; fi
        else
          check test "$(cat "$case_dir/active")" = active; check test "$(cat "$case_dir/enabled")" = enabled
          check test "$(tail -1 "$case_dir/probes")" = "$old_port"
        fi
      fi ;;
  esac
  if [[ $scenario != rollback-failure && $scenario != loop-both-fail && $scenario != staging-cleanup ]]; then check test -z "$(ls -A "$backups")"; fi
  if [[ $scenario == fresh-success ]]; then
    check test -d "$data/downloads"
  else
    check grep -qx 'sqlite fixture' "$data/vergen.db"; check grep -qx 'download fixture' "$data/downloads/release.deb"
  fi
  check test -z "$(find "$case_dir/bin" "$case_dir/systemd" \( -name '*.new.*' -o -name '*.restore.*' \) -print)"
  printf 'PASS %s (deploy exit %s)\n' "$scenario" "$rc"
done

if [[ $(uname -s) == Linux ]]; then
  # Check the distro's real ss output on our own process; no connection or root access.
  python3 - "$root/scripts/release/deploy-ops-server.sh" <<'PY'
import os, socket, subprocess, sys

with socket.socket() as listener:
    listener.bind(("127.0.0.1", 0))
    listener.listen()
    subprocess.run(["bash", "-c", '''
        source "$1"
        name=fixture.service
        sudo() { [[ $1 == -n && $2 == ss ]] || return 1; shift; command "$@"; }
        ctl() { case $1 in is-active) return 0;; show) echo "$reported_pid";; *) return 1;; esac; }
        reported_pid=$3
        [[ $(listening_main_pid "$2") == "$reported_pid" ]]
        reported_pid=$$
        ! listening_main_pid "$2"
    ''', "probe", sys.argv[1], str(listener.getsockname()[1]), str(os.getpid())], check=True)
PY
  echo 'PASS native Linux listener ownership (no systemd or sudo)'
fi
