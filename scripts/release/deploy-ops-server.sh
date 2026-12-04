#!/usr/bin/env bash
# Streamed over SSH after uploading the candidate. Only the three validated
# arguments in main are supplied by the workflow; installed paths are fixed.
set -euo pipefail

die() { printf 'Deployment failed: %s\n' "$*" >&2; exit 1; }
ctl() { sudo -n systemctl "$@"; }
valid_port() { [[ $1 =~ ^[1-9][0-9]{0,4}$ ]] && (( $1 <= 65535 )); }

write_unit() {
  cat <<UNIT
[Unit]
Description=VergeN ops server
After=network.target caddy.service

[Service]
User=vergen
ExecStart=/usr/local/bin/vergen-server --db /var/lib/vergen/vergen.db --addr 127.0.0.1:$1 --downloads /var/lib/vergen/downloads
Restart=always
RestartSec=3
NoNewPrivileges=true
ProtectSystem=full
ProtectHome=true
PrivateTmp=true

[Install]
WantedBy=multi-user.target
UNIT
}

listeners() { sudo -n ss -H -4ltnp "src 127.0.0.1 and sport = :$1"; }

listening_main_pid() {
  local pid sockets token
  ctl is-active --quiet "$name" || return 1
  pid=$(ctl show -p MainPID --value "$name") || return 1
  [[ $pid =~ ^[1-9][0-9]*$ ]] || return 1
  sockets=$(listeners "$1") || return 1
  token=",pid=$pid,"
  # VergeN directly owns one IPv4 loopback listener. A shared/reused port is ambiguous.
  [[ $sockets != *$'\n'* && $sockets == *"$token"* && ${sockets/"$token"/} != *',pid='* ]] || return 1
  printf '%s\n' "$pid"
}

healthy() {
  local port=$1 reply attempt before after
  for ((attempt=1; attempt<=20; attempt++)); do
    if before=$(listening_main_pid "$port") &&
       reply=$(curl --noproxy '*' -fs --max-time 2 -w ':HTTP%{http_code}' "http://127.0.0.1:$port/healthz") &&
       [[ $reply == ok:HTTP200 ]] &&
       after=$(listening_main_pid "$port") && [[ $before == "$after" ]]; then
      return 0
    fi
    if (( attempt < 20 )); then sleep 2; fi
  done
  printf 'Service failed /healthz on port %s\n' "$port" >&2
  return 1
}

unit_absent() {
  local load rc=0
  load=$(ctl show -p LoadState --value "$name") || rc=$?
  # systemctl may report LSB status 4 for a unit that does not exist.
  [[ $load == not-found ]] && (( rc == 0 || rc == 4 ))
}

restore_file() {
  local copy
  copy=$(sudo -n mktemp "$2.restore.XXXXXXXX") || return 1
  if sudo -n cp -p "$1" "$copy" && sudo -n mv -f "$copy" "$2"; then return 0; fi
  sudo -n rm -f "$copy"
  return 1
}

roll_back() {
  local bad=0 current
  if (( had_release )); then
    restore_file "$backup/binary" "$binary" || bad=1
    restore_file "$backup/unit" "$unit" || bad=1
    (( bad == 0 )) || return 1
    ctl daemon-reload || return 1
    if [[ $previous_enabled == enabled ]]; then ctl enable "$name" || bad=1
    else ctl disable "$name" || bad=1; fi
    if [[ $previous_state != inactive ]]; then
      # The candidate may have exhausted systemd's per-unit start limit.
      if ! { ctl reset-failed "$name" && ctl restart "$name" && healthy "$previous_port"; }; then
        printf 'Previous files reinstated, but service health could not be confirmed (original state: %s).\n' "$previous_state" >&2
        bad=1
      fi
    else
      ctl stop "$name" || bad=1
      current=$(ctl show -p ActiveState --value "$name") && [[ $current == inactive ]] || bad=1
    fi
    (( bad == 0 )) || return 1
    echo 'Previous deployment restored.'
  else
    if (( tried_start )); then ctl stop "$name" || bad=1; fi
    if (( tried_enable )); then ctl disable "$name" || bad=1; fi
    sudo -n rm -f "$unit" "$binary" || bad=1
    ctl daemon-reload || bad=1
    unit_absent || bad=1
    (( bad == 0 )) || return 1
    echo 'Failed first install removed; there was no previous deployment.'
  fi
}

finish() {
  local rc=$1 keep=0
  trap - EXIT
  trap '' HUP INT TERM PIPE
  set +e
  if (( rc != 0 && switching )); then
    echo 'Activation failed; recovering the pre-deploy state.' >&2
    if ! roll_back; then
      printf 'ROLLBACK FAILED; backup retained at %s\n' "$backup" >&2
      keep=1
    fi
  fi
  if [[ -n $bin_tmp ]]; then sudo -n rm -f "$bin_tmp"; fi
  if [[ -n $unit_tmp ]]; then sudo -n rm -f "$unit_tmp"; fi
  if (( keep )); then
    sudo -n install -m 0600 "$transaction_log" "$backup/deploy.log"
  elif [[ -n $backup ]]; then
    sudo -n rm -rf "$backup"
  fi
  # The transaction is over. A lost SSH reader must not determine its exit status.
  if (( rc == 0 )); then cat "$transaction_log" >&3 2>/dev/null
  else cat "$transaction_log" >&4 2>/dev/null; fi
  rm -f -- "$transaction_log"
  exit "$rc"
}

# Internal transaction boundary: the isolated test sources this function with
# temporary installed paths. The entrypoint below never takes such path inputs.
run_transaction() (
  set -euo pipefail
  local stage=$1 digest=$2 port=$3 data=$6 backup_dir=$7
  # EXIT can run after Bash unwinds function locals. The subshell owns all rollback state.
  binary=$4 unit=$5 name=vergen-server.service
  backup='' bin_tmp='' unit_tmp='' previous_port=''
  had_release=0 previous_state=absent previous_enabled='' switching=0 tried_enable=0 tried_start=0
  local substate exec_start actual dir source check
  local addr='--addr(=|[[:space:]]+)127[.]0[.]0[.]1:([1-9][0-9]{0,4})([;[:space:]]|$)'
  # SSH cleanup may remove the upload directory while this transaction is still
  # rolling back. Keep its private log outside staging until finish reports it.
  transaction_log=$(mktemp "$backup_dir/vergen-deploy-log.XXXXXXXX")
  exec 3>&1 4>&2 5>>"$transaction_log"
  trap 'finish $? >&5 2>&1' EXIT
  trap 'exit 129' HUP; trap 'exit 130' INT; trap 'exit 143' TERM
  exec >&5 2>&1

  command -v curl >/dev/null || die 'curl is required for health checks'
  listeners "$port" >/dev/null || die 'iproute2 ss with process information is required'
  for dir in "$binary" "$unit"; do
    [[ ! -L $dir && ( ! -e $dir || -f $dir ) ]] || die "unmanaged install path: $dir"
  done
  if [[ -e $binary || -e $unit ]]; then
    [[ -f $binary && -f $unit ]] || die 'incomplete previous installation; no files were replaced'
    had_release=1
    previous_state=$(ctl show -p ActiveState --value "$name")
    case $previous_state in
      active|inactive|failed) ;;
      activating)
        substate=$(ctl show -p SubState --value "$name")
        [[ $substate == auto-restart ]] || die "unsettled service state: activating/$substate"
        previous_state=auto-restart ;;
      *) die "unsettled service state: $previous_state" ;;
    esac
    previous_enabled=$(ctl is-enabled "$name" || :)
    case $previous_enabled in enabled|disabled) ;; *) die "unmanaged unit enablement: $previous_enabled" ;; esac
    if [[ $previous_state != inactive ]]; then
      exec_start=$(ctl show -p ExecStart --value "$name")
      [[ $exec_start =~ $addr ]] || die 'could not identify previous loopback health port'
      previous_port=${BASH_REMATCH[2]}
      valid_port "$previous_port" || die 'invalid previous health port'
    fi
  else
    unit_absent || die 'service already managed outside this deployment'
  fi

  source=$stage/vergen-server
  if [[ -e $source || -L $source ]]; then
    [[ ! -L $source && -f $source ]] || die 'invalid uploaded binary'
    bin_tmp=$(sudo -n mktemp "$binary.new.XXXXXXXX")
    sudo -n install -m 0755 "$source" "$bin_tmp"
    check=$bin_tmp
  else
    [[ -f $binary ]] || die 'no uploaded or installed binary'
    check=$binary
  fi
  actual=$(sudo -n sha256sum "$check")
  [[ ${actual%% *} == "$digest" ]] || die 'binary checksum mismatch'
  unit_tmp=$(sudo -n mktemp "$unit.new.XXXXXXXX")
  write_unit "$port" | sudo -n tee "$unit_tmp" >/dev/null
  sudo -n chmod 0644 "$unit_tmp"

  id vergen >/dev/null 2>&1 || sudo -n useradd -r -s /usr/sbin/nologin vergen
  for dir in "$data" "$data/downloads"; do
    sudo -n test ! -L "$dir" || die "refusing linked data directory: $dir"
    if sudo -n test -d "$dir"; then sudo -n chown -h -- vergen:vergen "$dir"
    else sudo -n install -d -o vergen -g vergen -m 0755 "$dir"; fi
  done
  # A database restored by root can already exist, together with its SQLite side files.
  local file links
  for file in "$data"/vergen.db{,-wal,-shm}; do
    sudo -n test ! -L "$file" || die "refusing linked database file: $file"
    if sudo -n test -e "$file"; then
      sudo -n test -f "$file" && links=$(sudo -n stat -c %h -- "$file") && [[ $links == 1 ]] ||
        die "expected a single regular database file: $file"
      sudo -n chown -h -- vergen:vergen "$file"
    fi
  done
  backup=$(sudo -n mktemp -d "$backup_dir/vergen-rollback.XXXXXXXX")
  if (( had_release )); then
    sudo -n cp -p "$binary" "$backup/binary"
    sudo -n cp -p "$unit" "$backup/unit"
  fi
  printf 'installed=%s\nstate=%s\nenabled=%s\nport=%s\n' "$had_release" "$previous_state" "$previous_enabled" "$previous_port" |
    sudo -n tee "$backup/previous-state" >/dev/null

  switching=1
  if [[ $previous_state == auto-restart ]]; then ctl stop "$name"; fi
  if [[ -n $bin_tmp ]]; then sudo -n mv -f "$bin_tmp" "$binary"; fi
  sudo -n mv -f "$unit_tmp" "$unit"
  ctl daemon-reload
  tried_enable=1; ctl enable "$name"
  if [[ $previous_state == failed || $previous_state == auto-restart ]]; then ctl reset-failed "$name"; fi
  tried_start=1; ctl restart "$name"
  healthy "$port" || die 'candidate service failed health verification'
  echo 'Ops server active and healthy.'
)

main() {
  [[ $# == 3 ]] || die 'expected staging directory, SHA-256 and port'
  [[ $1 =~ ^/tmp/vergen-deploy[.][a-zA-Z0-9]{12}$ && -d $1 && ! -L $1 && -O $1 ]] || die 'invalid staging directory'
  [[ $2 =~ ^[0-9a-f]{64}$ ]] || die 'invalid SHA-256'
  valid_port "$3" || die 'invalid service port'
  run_transaction "$1" "$2" "$3" /usr/local/bin/vergen-server /etc/systemd/system/vergen-server.service /var/lib/vergen /var/tmp
}

if [[ ${BASH_SOURCE[0]:-$0} == "$0" ]]; then main "$@"; fi
