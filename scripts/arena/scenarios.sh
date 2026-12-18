#!/usr/bin/env bash
# Bot scenarios next to the closed arena: a Soulshale server (profile `vanilla`, the arena's
# Soulshale build, loopback only, its own world) with session recording on, where
# `soulbot scenario` puts bots into the situations of `scenarios/*.toml` one after the other.
# Each scenario's play session (marked `scenario:<name>`) is handed to the Vanilla replay queue
# with `submit-recording.sh`, where every bot's inputs are replayed on real Vanilla and the
# world and what each bot's client receives are compared tick by tick; the setup sessions
# (teleports, items) are deleted. A recording the queue does not take stays in
# `$STATE/scenarios/pending/` for the next `submit`. The bots' own results go to
# `$STATE/scenarios/results.jsonl`.
#
# Everything runs in the arena's slice (lowest priority, frozen by the arena's `yield` while the
# replay worker runs, so the recordings are handed on after all scenarios of a run; the server
# has no tick watchdog, a frozen tick is no crash).
#
# Before the scenarios the server and the bots must run the Minecraft version the Soulshale build
# is pinned to (`versions.py`, as the arena); a mismatch fails the run with it.
#
# Usage (as root):  scenarios.sh install | run [name...] | submit | status
# Configuration: /etc/soulbot-arena.conf (as arena.sh), plus:
#   ARENA_SCENARIO_PORT, ARENA_SCENARIO_SEED, ARENA_SCENARIO_SUBMIT_URL (replay queue),
#   ARENA_SCENARIO_SUBMIT_TOKEN (file with its bearer token), ARENA_SCENARIO_CALENDAR.
set -euo pipefail

CONF=${ARENA_CONF:-/etc/soulbot-arena.conf}
# shellcheck source=/dev/null
[ -r "$CONF" ] && . "$CONF"
BASE=${ARENA_BASE:-/opt/soulbot-arena}
STATE=${ARENA_STATE:-/var/lib/soulbot-arena}
USER_NAME=${ARENA_USER:-soulbot-arena}
PORT=${ARENA_SCENARIO_PORT:-25603}
SEED=${ARENA_SCENARIO_SEED:-}
SUBMIT_URL=${ARENA_SCENARIO_SUBMIT_URL:-}
SUBMIT_TOKEN=${ARENA_SCENARIO_SUBMIT_TOKEN:-}
CALENDAR=${ARENA_SCENARIO_CALENDAR:-*-*-* 00/6:30}
VIEW=${ARENA_VIEW_DISTANCE:-6}
SLICE=soulbot-arena.slice
DIR=$BASE/scenario
SELF=$BASE/scenarios.sh
SOULBOT=${ARENA_SCENARIO_SOULBOT:-$BASE/bin/soulbot}
OUT=$STATE/scenarios
PREFIX=Scenario
MAX_BOTS=8
VERSIONS=$BASE/versions.py
[ -f "$VERSIONS" ] || VERSIONS=$(cd "$(dirname "$0")" && pwd)/../versions.py

log() { echo "[scenarios] $*"; }
names() { for i in $(seq 1 $MAX_BOTS); do echo "$PREFIX$i"; done; }

offline_uuid() {
    python3 -I -c 'import hashlib,sys,uuid
h=bytearray(hashlib.md5(("OfflinePlayer:"+sys.argv[1]).encode()).digest())
h[6]=h[6]&0x0f|0x30; h[8]=h[8]&0x3f|0x80
print(uuid.UUID(bytes=bytes(h)))' "$1"
}

# whitelist.json (level empty) or ops.json (level 2: game commands, `/soul session mark`).
players() { # whitelist | ops
    local first=1 n
    echo "["
    for n in $(names); do
        [ $first = 1 ] || echo ","
        first=0
        if [ "$1" = ops ]; then
            printf '  {"uuid": "%s", "name": "%s", "level": 2, "bypassesPlayerLimit": false}' "$(offline_uuid "$n")" "$n"
        else
            printf '  {"uuid": "%s", "name": "%s"}' "$(offline_uuid "$n")" "$n"
        fi
    done
    echo
    echo "]"
}

properties() {
    cat <<P
server-ip=127.0.0.1
server-port=$PORT
level-seed=$1
level-name=world
online-mode=false
white-list=true
enforce-whitelist=true
max-players=$((MAX_BOTS + 1))
difficulty=normal
gamemode=survival
spawn-protection=0
view-distance=$VIEW
simulation-distance=$VIEW
pause-when-empty-seconds=-1
player-idle-timeout=0
enable-query=false
enable-status=true
sync-chunk-writes=false
max-tick-time=-1
motd=Closed bot scenarios
P
}

unit_files() {
    cat > /etc/systemd/system/soulbot-scenario-soulshale.service <<U
[Unit]
Description=Bot scenarios: Soulshale (profile vanilla, session recording), loopback only
After=network-online.target

[Service]
User=$USER_NAME
WorkingDirectory=$DIR
ExecStart=$BASE/soulshale/soulshale
Environment=SOULSHALE_PROFILE=vanilla SOULSHALE_EULA=true
Environment=SOULSHALE_DEBUG__SESSION_RECORDING=true SOULSHALE_DEBUG__SESSION_RECORDING_DIR=recordings
StandardInput=null
Restart=always
RestartSec=10
TimeoutStopSec=90
MemoryMax=1G
Nice=19
CPUSchedulingPolicy=idle
IOSchedulingClass=idle
Slice=$SLICE

[Install]
WantedBy=multi-user.target
U
    cat > /etc/systemd/system/soulbot-scenarios.service <<U
[Unit]
Description=Bot scenarios: play the catalogue, hand the recordings to the Vanilla replay
After=soulbot-scenario-soulshale.service

[Service]
Type=oneshot
ExecStart=$SELF run
Nice=19
CPUSchedulingPolicy=idle
IOSchedulingClass=idle
Slice=$SLICE
U
    cat > /etc/systemd/system/soulbot-scenarios.timer <<U
[Unit]
Description=Bot scenarios: play the catalogue

[Timer]
OnCalendar=$CALENDAR
Persistent=false

[Install]
WantedBy=timers.target
U
    systemctl daemon-reload
}

cmd_install() {
    [ -x "$BASE/bin/soulbot" ] || { log "put the soulbot binary into $BASE/bin/soulbot first"; exit 1; }
    [ -x "$BASE/soulshale/soulshale" ] || { log "install the arena first (arena.sh install)"; exit 1; }
    [ -d "$BASE/scenarios" ] || { log "put the scenario files into $BASE/scenarios first"; exit 1; }
    install -m 755 "$0" "$SELF"
    mkdir -p "$DIR" "$OUT"
    local seed=${SEED:-$(cat "$STATE/seed" 2>/dev/null || echo 0)}
    [ -f "$DIR/server.properties" ] || properties "$seed" > "$DIR/server.properties"
    players whitelist > "$DIR/whitelist.json"
    players ops > "$DIR/ops.json"
    echo "eula=true" > "$DIR/eula.txt"
    chown -R "$USER_NAME:" "$DIR" "$OUT"
    unit_files
    systemctl enable --now soulbot-scenario-soulshale soulbot-scenarios.timer
    log "installed: Soulshale on 127.0.0.1:$PORT, seed $seed, runs at '$CALENDAR'"
}

# The marks of a recording (`meta.json`), one per line.
marks() {
    python3 -I -c 'import json,sys
for m in json.load(open(sys.argv[1])).get("marks") or []:
    print(m.get("note", ""))' "$1/meta.json" 2>/dev/null || true
}

# Waits until no session runs any more (every recording has `complete`), at most 3 minutes.
settle() {
    local i
    for i in $(seq 1 90); do
        local open=0 d
        for d in "$DIR"/recordings/*/; do
            [ -d "$d" ] && [ ! -f "$d/complete" ] && open=1
        done
        [ $open = 0 ] && return 0
        sleep 2
    done
    return 1
}

# Moves the finished play sessions (marked `scenario:<name>`) to `$OUT/pending/` and deletes
# the setup sessions.
collect() {
    settle || log "a session is still open"
    local d mark
    mkdir -p "$OUT/pending"
    for d in "$DIR"/recordings/*/; do
        d=${d%/}
        [ -f "$d/complete" ] || continue
        mark=$(marks "$d" | grep -m1 '^scenario:' || true)
        if [ -z "$mark" ]; then
            rm -rf "$d"
        else
            mv "$d" "$OUT/pending/"
        fi
    done
}

# Hands the pending recordings to the replay queue; a refused one stays pending. One line
# per queued recording goes to recordings.jsonl.
cmd_submit() {
    [ -n "$SUBMIT_URL" ] && [ -r "$SUBMIT_TOKEN" ] || return 0
    local d line mark failed=0
    for d in "$OUT"/pending/*/; do
        d=${d%/}
        [ -d "$d" ] || continue
        mark=$(marks "$d" | grep -m1 '^scenario:' || true)
        if line=$("$BASE/bin/submit-recording.sh" "$SUBMIT_URL" "$SUBMIT_TOKEN" "$d"); then
            printf '{"recording":"%s","mark":"%s","queued":"%s","at":%s}\n' \
                "$(basename "$d")" "$mark" "${line##* }" "$(date -u +%s)" >> "$OUT/recordings.jsonl"
            log "$mark: $(basename "$d") queued as ${line##* }"
            rm -rf "$d"
        else
            log "FAILED: $mark: $(basename "$d") stays pending (the replay queue did not take it)"
            failed=1
        fi
    done
    return $failed
}

# Whether the last scenario of results.jsonl was set up and, when it can be replayed, left a
# play session in pending/; prints what went wrong otherwise.
played() { # scenario name
    python3 -I - "$OUT/results.jsonl" "$OUT/pending" "$1" <<'PY'
import json, os, sys
results, pending, name = sys.argv[1:]
last = None
for line in open(results):
    r = json.loads(line)
    if r.get("scenario") == name:
        last = r
if last is None:
    sys.exit("no result line")
if last.get("result") == "setup_failed":
    sys.exit("setup failed: " + str(last.get("reason")))
if last.get("replay"):
    def marked(d):
        try:
            meta = json.load(open(os.path.join(pending, d, "meta.json")))
        except OSError:
            return False
        return any(m.get("note") == "scenario:" + name for m in meta.get("marks") or [])
    if not any(marked(d) for d in os.listdir(pending)):
        sys.exit("no finished play session recorded")
PY
}

cmd_run() {
    exec 9> /run/soulbot-scenarios.lock
    flock -n 9 || { log "a run is going on"; exit 0; }
    systemctl is-active -q soulbot-scenario-soulshale || systemctl start soulbot-scenario-soulshale
    local files=() f
    if [ $# -gt 0 ]; then
        for f in "$@"; do files+=("$BASE/scenarios/$f.toml"); done
    else
        files=("$BASE"/scenarios/*.toml)
    fi
    collect
    local failed=() name why pin ok=false
    pin=$(python3 -I "$VERSIONS" pin "$BASE/soulshale/soulshale" "$BASE/pins") || { log "FAILED: $pin"; exit 1; }
    # A server started just now gets two minutes to answer.
    for _ in $(seq 60); do
        why=$(python3 -I "$VERSIONS" check --pin "$pin" --protocol "bots=$("$SOULBOT" protocol 2>&1 | head -n 1)" \
            "soulshale=127.0.0.1:$PORT") && { ok=true; break; }
        [[ $why == *"did not answer"* ]] || break
        sleep 2
    done
    $ok || { log "FAILED: $why"; exit 1; }
    log "$why"
    for f in "${files[@]}"; do
        name=$(basename "$f" .toml)
        log "scenario $name"
        if ! runuser -u "$USER_NAME" -- "$SOULBOT" scenario --server "127.0.0.1:$PORT" \
            --prefix "$PREFIX" --out "$OUT/results.jsonl" "$f"; then
            failed+=("$name: the runner failed")
            continue
        fi
        collect
        why=$(played "$name" 2>&1) || failed+=("$name: $why")
    done
    # Only now: the replay of a queued session freezes this slice (the replay worker comes
    # first), which would stop the scenarios still to play.
    cmd_submit || failed+=("recordings not queued (see above)")
    # A scenario that could not be set up or recorded fails the unit (systemctl --failed); the
    # bots' own goal results are in results.jsonl, the replays' differences on the comparison
    # page.
    if [ ${#failed[@]} -gt 0 ]; then
        for why in "${failed[@]}"; do log "FAILED: $why"; done
        exit 1
    fi
}

cmd_status() {
    systemctl is-active soulbot-scenario-soulshale soulbot-scenarios.timer | paste -sd' '
    tail -n 20 "$OUT/results.jsonl" 2>/dev/null | python3 -I -c 'import json,sys
for l in sys.stdin:
    r=json.loads(l)
    bots=" ".join(f"{b.get(\"result\")}" for b in r["bots"] if isinstance(b,dict))
    print(r["scenario"], r.get("result", "played"), r.get("ticks"), bots)'
}

case "${1:-}" in
    install) cmd_install ;;
    run) shift; cmd_run "$@" ;;
    submit) cmd_submit ;;
    status) cmd_status ;;
    *) sed -n '2,16p' "$0"; exit 2 ;;
esac
