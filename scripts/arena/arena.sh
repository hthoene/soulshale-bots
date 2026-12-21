#!/usr/bin/env bash
# A closed bot arena: a Soulshale server (profile `vanilla`) and a real Vanilla server with the
# same seed, both bound to the loopback address with a whitelist of the bot names only, and the
# same task rotation (same bot names, so the same seeds and task orders) on both. Results are
# compared with `soulbot tasks-report`; tasks that fail on one side only are collected with
# their hang reports as server findings.
#
# Everything runs in one systemd slice with the lowest CPU and IO weight at idle priority, and
# `yield` freezes that slice while a more important job (a directory exists, or a unit uses CPU)
# is working.
#
# Successes are checked on the servers themselves over RCON (loopback only, a generated
# password): what the bots carry, wear and where they stand, read independently of what the
# bots report.
#
# Usage (as root):  arena.sh install | reset [seed] | update | rcon | report | status | yield
#                   arena.sh bot <side>-<name>      (run by the bot units)
# Configuration: /etc/soulbot-arena.conf (shell variables, see the defaults below).
set -euo pipefail

CONF=${ARENA_CONF:-/etc/soulbot-arena.conf}
# shellcheck source=/dev/null
[ -r "$CONF" ] && . "$CONF"
BASE=${ARENA_BASE:-/opt/soulbot-arena}
STATE=${ARENA_STATE:-/var/lib/soulbot-arena}
USER_NAME=${ARENA_USER:-soulbot-arena}
BOTS=${ARENA_BOTS:-10}
SOULSHALE_PORT=${ARENA_SOULSHALE_PORT:-25601}
VANILLA_PORT=${ARENA_VANILLA_PORT:-25602}
SOULSHALE_RCON_PORT=${ARENA_SOULSHALE_RCON_PORT:-25611}
VANILLA_RCON_PORT=${ARENA_VANILLA_RCON_PORT:-25612}
# A Soulshale binary that is kept current by something else (e.g. a deployed dev build).
SOULSHALE_SOURCE=${ARENA_SOULSHALE_SOURCE:-}
# The Vanilla server jar (copied in by `install`).
VANILLA_JAR=${ARENA_VANILLA_JAR:-}
VANILLA_HEAP=${ARENA_VANILLA_HEAP:-1536M}
JAVA=${ARENA_JAVA:-/usr/bin/java}
VIEW=${ARENA_VIEW_DISTANCE:-6}
MEMORY_MAX=${ARENA_MEMORY_MAX:-5G}
# Freeze the arena while this directory exists or this unit uses more than YIELD_PERCENT of a core.
YIELD_DIR=${ARENA_YIELD_DIR:-}
YIELD_UNIT=${ARENA_YIELD_UNIT:-}
YIELD_PERCENT=${ARENA_YIELD_PERCENT:-5}
SLICE=soulbot-arena.slice
SELF=$BASE/arena.sh
VERSIONS=$BASE/versions.py
[ -f "$VERSIONS" ] || VERSIONS=$(cd "$(dirname "$0")" && pwd)/../versions.py

log() { echo "[arena] $*"; }
bots() { for i in $(seq 1 "$BOTS"); do printf 'Arena%02d\n' "$i"; done; }
units_of_bots() { for b in $(bots); do echo "soulbot-arena-bot@soulshale-$b" "soulbot-arena-bot@vanilla-$b"; done; }

# The offline-mode UUID of a player name (what both servers use without authentication).
offline_uuid() {
    python3 -I -c 'import hashlib,sys,uuid
h=bytearray(hashlib.md5(("OfflinePlayer:"+sys.argv[1]).encode()).digest())
h[6]=h[6]&0x0f|0x30; h[8]=h[8]&0x3f|0x80
print(uuid.UUID(bytes=bytes(h)))' "$1"
}

whitelist() {
    local first=1
    echo "["
    for b in $(bots); do
        [ $first = 1 ] || echo ","
        first=0
        printf '  {"uuid": "%s", "name": "%s"}' "$(offline_uuid "$b")" "$b"
    done
    echo
    echo "]"
}

# The RCON password both servers use (made once, readable by the arena user only).
rcon_password() {
    local f=$STATE/rcon.pass
    if [ ! -s "$f" ]; then
        mkdir -p "$STATE"
        python3 -I -c 'import secrets; print(secrets.token_hex(16))' > "$f"
    fi
    chown "$USER_NAME:" "$f" 2>/dev/null || true
    chmod 600 "$f"
    cat "$f"
}

rcon_port() { # side
    if [ "$1" = vanilla ]; then echo "$VANILLA_RCON_PORT"; else echo "$SOULSHALE_RCON_PORT"; fi
}

properties() { # port seed rcon-port
    cat <<P
server-ip=127.0.0.1
server-port=$1
level-seed=$2
level-name=world
online-mode=false
white-list=true
enforce-whitelist=true
max-players=$((BOTS + 2))
difficulty=normal
gamemode=survival
spawn-protection=0
view-distance=$VIEW
simulation-distance=$VIEW
pause-when-empty-seconds=-1
player-idle-timeout=0
enable-rcon=true
rcon.port=$3
rcon.password=$(rcon_password)
broadcast-rcon-to-ops=false
enable-query=false
enable-status=true
sync-chunk-writes=false
motd=Closed bot arena
P
}

unit_files() {
    local sched="Nice=19
CPUSchedulingPolicy=idle
IOSchedulingClass=idle
Slice=$SLICE"
    cat > /etc/systemd/system/$SLICE <<U
[Unit]
Description=Closed bot arena (lowest priority on this host)

[Slice]
CPUWeight=1
IOWeight=1
MemoryMax=$MEMORY_MAX
U
    cat > /etc/systemd/system/soulbot-arena-soulshale.service <<U
[Unit]
Description=Bot arena: Soulshale (profile vanilla), loopback only
After=network-online.target

[Service]
User=$USER_NAME
WorkingDirectory=$BASE/soulshale
ExecStart=$BASE/soulshale/soulshale
Environment=SOULSHALE_PROFILE=vanilla SOULSHALE_EULA=true
StandardInput=null
Restart=always
RestartSec=10
TimeoutStopSec=90
MemoryMax=1G
$sched

[Install]
WantedBy=multi-user.target
U
    cat > /etc/systemd/system/soulbot-arena-vanilla.service <<U
[Unit]
Description=Bot arena: Vanilla, loopback only
After=network-online.target

[Service]
User=$USER_NAME
WorkingDirectory=$BASE/vanilla
ExecStart=$JAVA -Xms256M -Xmx$VANILLA_HEAP -XX:+UseSerialGC -jar server.jar nogui
StandardInput=null
SuccessExitStatus=143
Restart=always
RestartSec=10
TimeoutStopSec=90
MemoryMax=2G
$sched

[Install]
WantedBy=multi-user.target
U
    cat > /etc/systemd/system/soulbot-arena-bot@.service <<U
[Unit]
Description=Bot arena: task rotation of %i

[Service]
User=$USER_NAME
ExecStart=$SELF bot %i
Restart=always
RestartSec=20
MemoryMax=400M
$sched

[Install]
WantedBy=multi-user.target
U
    local job
    for job in "report:hourly:Compare the arena's task results" \
        "update:*:0/15:Take over a new Soulshale build" \
        "reset:Mon *-*-* 04:00:Weekly fresh world with a new seed"; do
        local name=${job%%:*} rest=${job#*:}
        local when=${rest%:*} what=${rest##*:}
        cat > "/etc/systemd/system/soulbot-arena-$name.service" <<U
[Unit]
Description=Bot arena: $what

[Service]
Type=oneshot
ExecStart=$SELF $name
Nice=19
IOSchedulingClass=idle
U
        cat > "/etc/systemd/system/soulbot-arena-$name.timer" <<U
[Unit]
Description=Bot arena: $what

[Timer]
OnCalendar=$when
Persistent=true

[Install]
WantedBy=timers.target
U
    done
    cat > /etc/systemd/system/soulbot-arena-yield.service <<U
[Unit]
Description=Bot arena: freeze while more important work runs

[Service]
ExecStart=$SELF yield
Restart=always
RestartSec=10
Nice=10

[Install]
WantedBy=multi-user.target
U
    systemctl daemon-reload
}

cmd_install() {
    id "$USER_NAME" >/dev/null 2>&1 || useradd --system --home-dir "$STATE" --shell /usr/sbin/nologin "$USER_NAME"
    mkdir -p "$BASE/bin" "$BASE/soulshale" "$BASE/vanilla" "$STATE/reports" "$STATE/findings" "$STATE/archive"
    install -m 755 "$0" "$SELF"
    [ "$VERSIONS" = "$BASE/versions.py" ] || install -m 644 "$VERSIONS" "$BASE/versions.py"
    [ -n "$VANILLA_JAR" ] && install -m 644 "$VANILLA_JAR" "$BASE/vanilla/server.jar"
    [ -x "$BASE/bin/soulbot" ] || { log "put the soulbot binary into $BASE/bin/soulbot first"; exit 1; }
    [ -f "$BASE/vanilla/server.jar" ] || { log "set ARENA_VANILLA_JAR"; exit 1; }
    echo "eula=true" > "$BASE/vanilla/eula.txt"
    echo "eula=true" > "$BASE/soulshale/eula.txt"
    unit_files
    cmd_update
    [ -f "$STATE/seed" ] || cmd_reset
    systemctl enable --now soulbot-arena-soulshale soulbot-arena-vanilla soulbot-arena-yield \
        soulbot-arena-report.timer soulbot-arena-update.timer soulbot-arena-reset.timer
    # shellcheck disable=SC2046
    systemctl enable --now $(units_of_bots)
    log "installed: $BOTS bots per server"
}

# A fresh world with a new (or the given) seed on both servers; the results of the old world are
# archived together with its seed.
cmd_reset() {
    local seed=${1:-$(python3 -I -c 'import random; print(random.randint(-2**63, 2**63-1))')}
    # shellcheck disable=SC2046
    systemctl stop $(units_of_bots) soulbot-arena-soulshale soulbot-arena-vanilla 2>/dev/null || true
    if [ -f "$STATE/seed" ]; then
        local old
        old="$STATE/archive/$(date -u +%Y-%m-%dT%H%M)-seed$(cat "$STATE/seed")"
        mkdir -p "$old"
        [ -d "$STATE/bots" ] && mv "$STATE/bots" "$old/"
        cp -r "$STATE/reports" "$old/" 2>/dev/null || true
    fi
    rm -rf "$BASE"/soulshale/world* "$BASE"/vanilla/world* "$STATE/bots"
    local side
    for side in soulshale vanilla; do
        local port=$SOULSHALE_PORT
        [ $side = vanilla ] && port=$VANILLA_PORT
        properties "$port" "$seed" "$(rcon_port $side)" > "$BASE/$side/server.properties"
        chmod 640 "$BASE/$side/server.properties"
        whitelist > "$BASE/$side/whitelist.json"
        echo "[]" > "$BASE/$side/ops.json"
    done
    for b in $(bots); do mkdir -p "$STATE/bots/soulshale/$b" "$STATE/bots/vanilla/$b"; done
    echo "$seed" > "$STATE/seed"
    date -u +%s > "$STATE/epoch"
    chown -R "$USER_NAME:" "$BASE/soulshale" "$BASE/vanilla" "$STATE"
    systemctl start soulbot-arena-soulshale soulbot-arena-vanilla
    # shellcheck disable=SC2046
    systemctl start $(units_of_bots) 2>/dev/null || true
    log "reset: seed $seed"
}

# Vanilla follows the pin of the Soulshale build (the data/vanilla/version.toml of its commit,
# its server jar SHA-1 checked), and both servers and the bots must run that version: a
# mismatch, or a check that cannot be made, goes to $STATE/versions-mismatch (the report
# compares nothing while it is there)
# and, where it exists, to soulshale-signal. A frozen server (yield) is not checked.
follow_pin() {
    local pin jar why
    if ! pin=$(python3 -I "$VERSIONS" pin "$BASE/soulshale/soulshale" "$BASE/pins") ||
        ! jar=$(python3 -I "$VERSIONS" jar "$pin" "$BASE/jars"); then
        why="${jar:-$pin}"
    elif ! cmp -s "$jar" "$BASE/vanilla/server.jar"; then
        install -o "$USER_NAME" -m 644 "$jar" "$BASE/vanilla/server.jar"
        log "Vanilla follows the pin: $(basename "$jar")"
        [ -f "$STATE/seed" ] && systemctl restart soulbot-arena-vanilla
        return 0
    elif why=$(python3 -I "$VERSIONS" check --pin "$pin" --reachable-only \
        --protocol "bots=$("$BASE/bin/soulbot" protocol 2>&1 | head -n 1)" \
        "soulshale=127.0.0.1:$SOULSHALE_PORT" "vanilla=127.0.0.1:$VANILLA_PORT"); then
        rm -f "$STATE/versions-mismatch"
        return 0
    fi
    log "$why"
    echo "$why" > "$STATE/versions-mismatch"
    command -v soulshale-signal > /dev/null || return 0
    local title="Bot arena: the sides do not run the pinned Minecraft version"
    [[ "$why" != "version check failed"* ]] || title="Bot arena: the Minecraft versions cannot be checked"
    soulshale-signal --file "$STATE/versions-mismatch" error bots arena "bots:arena:versions" \
        "$title" "${why:0:600}" || true
}

# Takes over a new Soulshale build from SOULSHALE_SOURCE (only one that runs `--version`).
cmd_update() {
    [ -n "$SOULSHALE_SOURCE" ] && [ -x "$SOULSHALE_SOURCE" ] || return 0
    local dst=$BASE/soulshale/soulshale
    cmp -s "$SOULSHALE_SOURCE" "$dst" && { follow_pin; return 0; }
    cp "$SOULSHALE_SOURCE" "$dst.new"
    chmod 755 "$dst.new"
    if ! "$dst.new" --version >/dev/null 2>&1; then
        log "update skipped: the new build does not run"
        rm -f "$dst.new"
        return 0
    fi
    [ -f "$dst" ] && mv "$dst" "$dst.prev"
    mv "$dst.new" "$dst"
    chown "$USER_NAME:" "$dst"
    log "Soulshale updated: $("$dst" --version | head -1)"
    if [ -f "$STATE/seed" ]; then
        systemctl restart soulbot-arena-soulshale
    fi
    follow_pin
}

# Turns RCON on in the running world's server.properties (worlds made before it existed)
# and restarts both servers.
cmd_rcon() {
    local side props
    for side in soulshale vanilla; do
        props=$BASE/$side/server.properties
        [ -f "$props" ] || continue
        sed -i -e '/^enable-rcon=/d' -e '/^rcon\.port=/d' -e '/^rcon\.password=/d' \
            -e '/^broadcast-rcon-to-ops=/d' "$props"
        {
            echo "enable-rcon=true"
            echo "rcon.port=$(rcon_port $side)"
            echo "rcon.password=$(rcon_password)"
            echo "broadcast-rcon-to-ops=false"
        } >> "$props"
        chown "$USER_NAME:" "$props"
        chmod 640 "$props"
    done
    systemctl restart soulbot-arena-soulshale soulbot-arena-vanilla
    log "rcon on: soulshale 127.0.0.1:$SOULSHALE_RCON_PORT, vanilla 127.0.0.1:$VANILLA_RCON_PORT"
}

cmd_bot() {
    local side=${1%%-*} name=${1#*-} port=$SOULSHALE_PORT
    [ "$side" = vanilla ] && port=$VANILLA_PORT
    local dir=$STATE/bots/$side/$name
    mkdir -p "$dir"
    local check=()
    [ -r "$STATE/rcon.pass" ] &&
        check=(--rcon "127.0.0.1:$(rcon_port "$side")" --rcon-password-file "$STATE/rcon.pass")
    exec "$BASE/bin/soulbot" tasks --server "127.0.0.1:$port" --name "$name" --label "$side" \
        --out "$dir" --state-dir "$dir" "${check[@]}"
}

# Hourly: the comparison of the last 24 hours and of the whole current world, and the server
# findings with their evidence (the failed attempts and hang reports of the failing side).
cmd_report() {
    local dirs epoch hours r=$STATE/reports
    if [ -f "$STATE/versions-mismatch" ]; then
        log "no report: $(cat "$STATE/versions-mismatch")"
        exit 1
    fi
    dirs=$(ls -d "$STATE"/bots/*/* 2>/dev/null) || return 0
    epoch=$(cat "$STATE/epoch" 2>/dev/null || date -u +%s)
    hours=$(( ($(date -u +%s) - epoch) / 3600 + 1 ))
    mkdir -p "$r/day" "$r/world"
    # shellcheck disable=SC2086
    "$BASE/bin/soulbot" tasks-report $dirs --hours 24 --out "$r/day"
    # shellcheck disable=SC2086
    "$BASE/bin/soulbot" tasks-report $dirs --hours "$hours" --out "$r/world"
    local d f
    for d in day world; do
        f=$(ls -t "$r/$d"/2*.json | head -1)
        ln -sf "$f" "$r/$d/latest.json"
        ln -sf "${f%.json}.md" "$r/$d/latest.md"
    done
    python3 -I - "$r/world/latest.json" "$STATE" "$(cat "$STATE/seed")" "$epoch" <<'PY'
import json, os, sys, glob, time
summary, state, seed, epoch = sys.argv[1], sys.argv[2], sys.argv[3], int(sys.argv[4])
findings = [f for f in json.load(open(summary)).get("findings", []) if f.get("finding") == "server"]
out = os.path.join(state, "findings", f"seed{seed}")
os.makedirs(out, exist_ok=True)
# A finding the newest comparison of this world no longer backs (more attempts, a newer rule)
# goes away, so only current findings stay for the status check.
for stale in glob.glob(os.path.join(out, "*.json")):
    if os.path.basename(stale)[:-5] not in {f["task"] for f in findings}:
        os.remove(stale)
for f in findings:
    failing = f["server"]
    if f["what"].startswith(f"succeeds on {failing}"):
        failing = "vanilla"
    attempts, hangs = [], []
    for d in glob.glob(os.path.join(state, "bots", failing, "*")):
        for name, keep in (("tasks.jsonl", attempts), ("stuck.jsonl", hangs)):
            try:
                lines = open(os.path.join(d, name)).read().splitlines()
            except OSError:
                continue
            for line in lines:
                try:
                    v = json.loads(line)
                except ValueError:
                    continue
                if v.get("task") == f["task"] and v.get("at", 0) >= epoch:
                    if name == "stuck.jsonl" or v.get("result") not in ("done", "trivial"):
                        keep.append(v)
    evidence = {"finding": f, "failing_side": failing, "seed": seed,
                "collected": int(time.time()), "failed_attempts": attempts[-20:],
                "hang_reports": hangs[-5:]}
    json.dump(evidence, open(os.path.join(out, f"{f['task']}.json"), "w"), indent=1)
print(f"{len(findings)} server finding(s)")
PY
    chown -R "$USER_NAME:" "$r" "$STATE/findings"
}

cmd_status() {
    echo "seed $(cat "$STATE/seed" 2>/dev/null) since $(date -u -d "@$(cat "$STATE/epoch" 2>/dev/null || echo 0)")"
    systemctl is-active soulbot-arena-soulshale soulbot-arena-vanilla soulbot-arena-yield | paste -sd' '
    # shellcheck disable=SC2046
    echo "bots active: $(systemctl is-active $(units_of_bots) | grep -c '^active$') of $((BOTS * 2))"
    systemctl show -p FreezerState $SLICE
    [ ! -f "$STATE/versions-mismatch" ] || cat "$STATE/versions-mismatch"
    [ -f "$STATE/reports/day/latest.md" ] && head -40 "$STATE/reports/day/latest.md"
}

cpu_usec() { # unit -> its cgroup's CPU time in microseconds
    local cg
    cg=$(systemctl show -p ControlGroup --value "$1" 2>/dev/null)
    [ -n "$cg" ] && awk '/^usage_usec/ {print $2}' "/sys/fs/cgroup$cg/cpu.stat" 2>/dev/null || echo 0
}

set_frozen() { # 1 | 0
    local verb=thaw
    [ "$1" = 1 ] && verb=freeze
    systemctl "$verb" "$SLICE" 2>/dev/null ||
        echo "$1" > "/sys/fs/cgroup/$SLICE/cgroup.freeze"
    echo "$(date -u +%FT%TZ) $verb" >> "$STATE/yield.log"
}

# Freezes the arena while the more important work runs, thaws it two minutes after it ended.
cmd_yield() {
    local frozen=0 last_busy=0 before now busy step=15
    before=$( [ -n "$YIELD_UNIT" ] && cpu_usec "$YIELD_UNIT" || echo 0)
    while true; do
        sleep $step
        busy=0
        [ -n "$YIELD_DIR" ] && [ -e "$YIELD_DIR" ] && busy=1
        # The real state: a thaw by hand must not leave the loop believing it froze.
        frozen=0
        [ "$(systemctl show -p FreezerState --value $SLICE)" = frozen ] && frozen=1
        if [ -n "$YIELD_UNIT" ]; then
            now=$(cpu_usec "$YIELD_UNIT")
            [ $(( (now - before) / (step * 10000) )) -ge "$YIELD_PERCENT" ] && busy=1
            before=$now
        fi
        if [ $busy = 1 ]; then
            last_busy=$(date +%s)
            [ $frozen = 1 ] || set_frozen 1
        elif [ $frozen = 1 ] && [ $(( $(date +%s) - last_busy )) -ge 120 ]; then
            set_frozen 0
        fi
    done
}

case "${1:-}" in
    install) cmd_install ;;
    reset) shift; cmd_reset "$@" ;;
    update) cmd_update ;;
    rcon) cmd_rcon ;;
    report) cmd_report ;;
    status) cmd_status ;;
    yield) cmd_yield ;;
    bot) cmd_bot "$2" ;;
    *) sed -n '2,19p' "$0"; exit 2 ;;
esac
