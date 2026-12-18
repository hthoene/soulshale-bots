#!/usr/bin/env bash
# Differential bot scenarios on a closed server pair: a Soulshale server (profile `vanilla`) and
# a real Vanilla server, both made fresh for each run from the same seed (a flat world without
# structures), bound to the loopback address with a whitelist of the bot names only. Two
# `soulbot serve` control APIs drive the same bots on both, and `diff.py` plays every scenario
# of `scenarios/diff/` on both at the same time and compares what the bots' clients see.
# Differences not in `known.toml` are findings: the run is red and, where `soulshale-signal`
# exists, each is sent as a signal. Results: `$STATE/diff/<time>/{results.jsonl,summary.md}`.
# After the scenarios `spawns.py` compares natural monster spawning of Soulshale's `balanced` and
# `performance` profiles with Vanilla on normal worlds (spawns.md/json in the same folder); a
# profile that spawns clearly fewer monsters makes the run red too (ARENA_DIFF_SPAWNS=0 skips it).
# Then `spawn_matrix.py` compares all natural spawning (every biome spawn list, cave biomes,
# structures, Nether, End, moon phase, day) of the `vanilla` profile with Vanilla (matrix.md/json);
# every difference not in `spawn_known.toml` is a finding (ARENA_DIFF_SPAWN_MATRIX=0 skips it).
# Both sides and the bots run the Minecraft version the Soulshale binary is pinned to (the
# data/vanilla/version.toml of its commit, `versions.py`): the Vanilla jar of that pin is fetched
# by itself (SHA-1 checked; ARENA_VANILLA_JAR only without a pin, `up` and `hold`), and before
# any scenario the status pings of both servers and `soulbot protocol` must match the pin, else
# the run is red with the mismatch (signal `bots:diff:versions`).
#
# Usage (as root):  pair.sh install | update | run [name,...] | up | down | status
#   install  copy the scripts and scenarios to $BASE/diff, nightly timer
#   update   fetch soulshale-bots $ARENA_DIFF_REF (default dev) into $BASE/diff/src and copy its
#            scripts and scenarios to $BASE/diff (the commit goes to $BASE/diff/COMMIT)
#   run      update, then a fresh pair, all scenarios (or the given ones), pair stopped afterwards;
#            a failed update fails the run (and signals) instead of running stale scenarios.
#            ARENA_DIFF_UPDATE=0 runs the installed files as they are.
#   up       fresh pair and control APIs only, left running (to develop scenarios); down stops it
#   hold     like up, but stays in the foreground and stops the pair when it ends
# Configuration: /etc/soulbot-arena.conf (Soulshale binary and Vanilla jar as the arena), plus
#   ARENA_DIFF_PORT (Soulshale; +1 Vanilla, +2/+3 the control APIs), ARENA_DIFF_SEED,
#   ARENA_DIFF_CALENDAR, ARENA_DIFF_SOULBOT (the soulbot binary), ARENA_DIFF_SIGNAL=0 (no signals),
#   ARENA_DIFF_REPO / ARENA_DIFF_REF (where `update` fetches from).
set -euo pipefail

CONF=${ARENA_CONF:-/etc/soulbot-arena.conf}
# shellcheck source=/dev/null
[ -r "$CONF" ] && . "$CONF"
BASE=${ARENA_BASE:-/opt/soulbot-arena}
STATE=${ARENA_STATE:-/var/lib/soulbot-arena}
USER_NAME=${ARENA_USER:-soulbot-arena}
SOULSHALE_SOURCE=${ARENA_SOULSHALE_SOURCE:-}
VANILLA_JAR=${ARENA_VANILLA_JAR:-}
VANILLA_HEAP=${ARENA_DIFF_VANILLA_HEAP:-1G}
JAVA=${ARENA_JAVA:-java}
PORT=${ARENA_DIFF_PORT:-25610}
SEED=${ARENA_DIFF_SEED:-20261213}
CALENDAR=${ARENA_DIFF_CALENDAR:-*-*-* 03:40}
SLICE=${ARENA_SLICE:-soulbot-arena.slice}
SOULBOT=${ARENA_DIFF_SOULBOT:-$BASE/bin/soulbot}
REPO=${ARENA_DIFF_REPO:-https://github.com/hthoene/soulshale-bots.git}
REF=${ARENA_DIFF_REF:-dev}
HERE=$(cd "$(dirname "$0")" && pwd)
DIR=$BASE/diff
VERSIONS=$HERE/versions.py
[ -f "$VERSIONS" ] || VERSIONS=$HERE/../versions.py
PIN=
SRC=$DIR/src
RUN=$STATE/diff/pair
OUT=$STATE/diff
BOTS=4

log() { echo "[diff] $*"; }

offline_uuid() {
    python3 -I -c 'import hashlib,sys,uuid
h=bytearray(hashlib.md5(("OfflinePlayer:"+sys.argv[1]).encode()).digest())
h[6]=h[6]&0x0f|0x30; h[8]=h[8]&0x3f|0x80
print(uuid.UUID(bytes=bytes(h)))' "$1"
}

players() { # whitelist | ops
    local i sep=""
    echo "["
    for i in $(seq 1 $BOTS); do
        local n=Diff$i
        if [ "$1" = ops ]; then
            printf '%s  {"uuid": "%s", "name": "%s", "level": 2, "bypassesPlayerLimit": false}' "$sep" "$(offline_uuid $n)" $n
        else
            printf '%s  {"uuid": "%s", "name": "%s"}' "$sep" "$(offline_uuid $n)" $n
        fi
        sep=$',\n'
    done
    printf '\n]\n'
}

properties() { # port
    cat <<P
server-ip=127.0.0.1
server-port=$1
level-seed=$SEED
level-name=world
level-type=minecraft\:flat
generate-structures=false
online-mode=false
white-list=true
enforce-whitelist=true
max-players=$((BOTS + 1))
difficulty=peaceful
gamemode=survival
spawn-protection=0
view-distance=6
simulation-distance=6
pause-when-empty-seconds=-1
player-idle-timeout=0
enable-query=false
enable-status=true
sync-chunk-writes=false
max-tick-time=-1
motd=Closed differential bot scenarios
P
}

# A fresh world directory for one side.
prepare() { # side port
    local d=$RUN/$1
    rm -rf "$d"
    mkdir -p "$d"
    properties "$2" > "$d/server.properties"
    players whitelist > "$d/whitelist.json"
    players ops > "$d/ops.json"
    echo "eula=true" > "$d/eula.txt"
    chown -R "$USER_NAME:" "$d"
}

# Runs a command as the arena user at the lowest priority, in the background, logging to a file.
spawn() { # name dir cmd...
    local name=$1 dir=$2
    shift 2
    (cd "$dir" && exec setpriv --reuid="$USER_NAME" --regid="$USER_NAME" --init-groups \
        nice -n 19 "$@" > "$RUN/$name.log" 2>&1 < /dev/null) &
    echo $! > "$RUN/$name.pid"
}

wait_log() { # name pattern seconds
    local i
    for i in $(seq 1 "$3"); do
        grep -q "$2" "$RUN/$1.log" 2>/dev/null && return 0
        [ -f "$RUN/$1.pid" ] && ! kill -0 "$(cat "$RUN/$1.pid")" 2>/dev/null && break
        sleep 1
    done
    log "$1 did not start:"
    tail -20 "$RUN/$1.log" || true
    return 1
}

# The pin of the Soulshale binary and its Vanilla jar (PIN, VANILLA_JAR); prints why not.
resolve_pin() {
    local pin jar
    pin=$(python3 -I "$VERSIONS" pin "$SOULSHALE_SOURCE" "$BASE/pins") || { echo "$pin"; return 1; }
    jar=$(python3 -I "$VERSIONS" jar "$pin" "$BASE/jars") || { echo "$jar"; return 1; }
    PIN=$pin
    VANILLA_JAR=$jar
}

cmd_up() {
    [ -n "$SOULSHALE_SOURCE" ] && [ -x "$SOULSHALE_SOURCE" ] || { log "ARENA_SOULSHALE_SOURCE missing"; exit 1; }
    [ -n "$PIN" ] || resolve_pin || log "no pin, the Vanilla jar is ARENA_VANILLA_JAR"
    [ -n "$VANILLA_JAR" ] && [ -r "$VANILLA_JAR" ] || { log "ARENA_VANILLA_JAR missing"; exit 1; }
    cmd_down >/dev/null 2>&1 || true
    mkdir -p "$RUN"
    chown "$USER_NAME:" "$RUN"
    prepare soulshale "$PORT"
    prepare vanilla $((PORT + 1))
    install -o "$USER_NAME" -m 755 "$SOULSHALE_SOURCE" "$RUN/soulshale/soulshale"
    install -o "$USER_NAME" -m 644 "$VANILLA_JAR" "$RUN/vanilla/server.jar"
    spawn soulshale "$RUN/soulshale" env SOULSHALE_PROFILE=vanilla SOULSHALE_EULA=true ./soulshale
    spawn vanilla "$RUN/vanilla" "$JAVA" -Xms256M "-Xmx$VANILLA_HEAP" -XX:+UseSerialGC -jar server.jar nogui
    wait_log soulshale 'Done' 180
    wait_log vanilla 'Done (' 300
    spawn bots-a "$RUN" "$SOULBOT" serve --server "127.0.0.1:$PORT" --tcp "127.0.0.1:$((PORT + 4))" \
        --http "127.0.0.1:$((PORT + 2))" --no-humanlike --no-reflexes --view-distance 4
    spawn bots-b "$RUN" "$SOULBOT" serve --server "127.0.0.1:$((PORT + 1))" --tcp "127.0.0.1:$((PORT + 5))" \
        --http "127.0.0.1:$((PORT + 3))" --no-humanlike --no-reflexes --view-distance 4
    sleep 2
    log "up: Soulshale 127.0.0.1:$PORT, Vanilla :$((PORT + 1)), control http://127.0.0.1:$((PORT + 2)) and :$((PORT + 3))"
}

cmd_down() {
    local n
    for n in bots-a bots-b soulshale vanilla; do
        [ -f "$RUN/$n.pid" ] || continue
        kill "$(cat "$RUN/$n.pid")" 2>/dev/null || true
    done
    sleep 3
    for n in bots-a bots-b soulshale vanilla; do
        [ -f "$RUN/$n.pid" ] || continue
        kill -9 "$(cat "$RUN/$n.pid")" 2>/dev/null || true
        rm -f "$RUN/$n.pid"
    done
    log "down"
}

scenario_dir() {
    if [ -d "$DIR/scenarios" ]; then echo "$DIR/scenarios"; else echo "$HERE/../../scenarios/diff"; fi
}

signal() { # results-dir
    [ "${ARENA_DIFF_SIGNAL:-1}" = 1 ] || return 0
    command -v soulshale-signal >/dev/null || return 0
    python3 -I - "$1/results.jsonl" <<'PY' | while IFS=$'\t' read -r key title text; do
import json, sys
for line in open(sys.argv[1]):
    r = json.loads(line)
    if "error" in r:
        print(f"bots:diff:{r['scenario']}:error\tDifferential scenario {r['scenario']} could not run\t{r['error'][:300]}")
        continue
    for d in r["differences"]:
        if d["known"]:
            continue
        text = f"a (Soulshale): {json.dumps(d['a'])[:400]} / b (Vanilla): {json.dumps(d['b'])[:400]}"
        print(f"bots:diff:{r['scenario']}:{d['probe']}\tSoulshale differs from Vanilla: {r['scenario']} / {d['probe']}\t{text}")
PY
        soulshale-signal --file "$1/summary.md" error bots diff "$key" "$title" "$text" || true
    done
}

# Natural monster spawning of the non-vanilla profiles against Vanilla (spawns.py); appends its
# table to the summary and signals each profile that spawns clearly fewer monsters.
spawns() { # out-dir
    local rc=0
    chown "$USER_NAME:" "$1"
    setpriv --reuid="$USER_NAME" --regid="$USER_NAME" --init-groups nice -n 19 \
        python3 -I "$HERE/spawns.py" --soulshale "$SOULSHALE_SOURCE" --jar "$VANILLA_JAR" \
        --soulbot "$SOULBOT" --java "$JAVA" --port $((PORT + 6)) --out "$1" > "$1/spawns.log" 2>&1 \
        || rc=$?
    if [ -f "$1/spawns.md" ]; then
        { echo; cat "$1/spawns.md"; } >> "$1/summary.md"
    else
        printf '\n# Natural monster spawning against Vanilla\n\nNot run: %s\n' \
            "$(tail -n 3 "$1/spawns.log" | tr '\n' ' ')" >> "$1/summary.md"
    fi
    [ $rc = 0 ] && return 0
    [ "${ARENA_DIFF_SIGNAL:-1}" = 1 ] && command -v soulshale-signal >/dev/null || return 1
    if [ $rc = 1 ]; then
        python3 -I - "$1/spawns.json" <<'PY' | while IFS=$'\t' read -r side text; do
import json, sys
for side, r in json.load(open(sys.argv[1]))["result"].items():
    if not r["ok"]:
        print(f"{side}\tmean {r['mean']:.1f} monsters against Vanilla's {r['vanilla']:.1f} ({r['ratio']:.0%})")
PY
            soulshale-signal --file "$1/spawns.md" error bots diff "bots:spawns:$side" \
                "Fewer natural monster spawns than Vanilla: $side" "$text" || true
        done
    else
        soulshale-signal --file "$1/spawns.log" error bots diff "bots:spawns:error" \
            "Monster spawn comparison against Vanilla could not run" "$(tail -c 300 "$1/spawns.log")" || true
    fi
    return 1
}

# All natural spawning of the `vanilla` profile against Vanilla (spawn_matrix.py); appends its
# report to the summary and signals each difference that is not known.
spawn_matrix() { # out-dir
    local rc=0
    setpriv --reuid="$USER_NAME" --regid="$USER_NAME" --init-groups nice -n 19 \
        python3 -I "$HERE/spawn_matrix.py" --soulshale "$SOULSHALE_SOURCE" --jar "$VANILLA_JAR" \
        --soulbot "$SOULBOT" --java "$JAVA" --port $((PORT + 12)) --seed "$SEED" \
        --vanilla-heap "${ARENA_DIFF_MATRIX_HEAP:-4G}" --known "$HERE/spawn_known.toml" \
        --out "$1" > "$1/matrix.log" 2>&1 || rc=$?
    if [ -f "$1/matrix.md" ]; then
        { echo; cat "$1/matrix.md"; } >> "$1/summary.md"
    else
        printf '\n# Natural spawning against Vanilla (spawn matrix)\n\nNot run: %s\n' \
            "$(tail -n 3 "$1/matrix.log" | tr '\n' ' ')" >> "$1/summary.md"
    fi
    [ $rc = 0 ] && return 0
    [ "${ARENA_DIFF_SIGNAL:-1}" = 1 ] && command -v soulshale-signal >/dev/null || return 1
    if [ $rc = 1 ]; then
        python3 -I - "$1/matrix.json" <<'PY' | while IFS=$'\t' read -r key title text; do
import json, sys
d = json.load(open(sys.argv[1]))
for r in d["rows"] + d["packs"]:
    if r["differs"] and not r.get("known") and r.get("band", "all") == "all":
        what = "pack size" if "groups" in r else "spawns"
        print(f"bots:spawn-matrix:{r['case']}:{r['phase']}:{r['type']}:{what}\t"
              f"Natural {what} differ from Vanilla: {r['type']} in {r['case']} ({r['phase']})\t"
              f"Soulshale {r['soulshale']} / Vanilla {r['vanilla']}")
for c in d["cases"]:
    got = {k: "passed" in v for k, v in c.get("biome_check", {}).items()}
    if len(set(got.values())) > 1:
        print(f"bots:spawn-matrix:{c['name']}:biome\tBiome differs from Vanilla at the {c['name']} case\t{c['biome_check']}")
PY
            soulshale-signal --file "$1/matrix.md" error bots diff "$key" "$title" "$text" || true
        done
    else
        soulshale-signal --file "$1/matrix.log" error bots diff "bots:spawn-matrix:error" \
            "Spawn matrix against Vanilla could not run" "$(tail -c 300 "$1/matrix.log")" || true
    fi
    return 1
}

# Fetches the newest $REF and installs its scripts and scenarios with its own pair.sh.
cmd_update() {
    if [ -d "$SRC/.git" ]; then
        git -C "$SRC" remote set-url origin "$REPO"
    else
        rm -rf "$SRC"
        git init -q "$SRC"
        git -C "$SRC" remote add origin "$REPO"
    fi
    timeout 300 git -C "$SRC" fetch -q --depth 1 origin "$REF"
    git -C "$SRC" checkout -q --force --detach FETCH_HEAD
    git -C "$SRC" clean -qfdx
    bash "$SRC/scripts/diff/pair.sh" sync
}

versions_failed() { # out-dir text
    log "$2"
    printf '# Differential scenarios not run\n\n%s\n' "$2" > "$1/summary.md"
    [ "${ARENA_DIFF_SIGNAL:-1}" = 1 ] && command -v soulshale-signal >/dev/null || return 0
    soulshale-signal --file "$1/summary.md" error bots diff "bots:diff:versions" \
        "Differential scenarios: the sides do not run the pinned Minecraft version" "${2:0:600}" || true
}

update_failed() { # log
    log "update from $REPO $REF failed, not running stale scenarios"
    [ "${ARENA_DIFF_SIGNAL:-1}" = 1 ] && command -v soulshale-signal >/dev/null || return 0
    soulshale-signal --file "$1" error bots diff "bots:diff:update" \
        "Differential scenarios could not be updated from soulshale-bots $REF" "$(tail -c 300 "$1")" || true
}

cmd_run() {
    if [ "${ARENA_DIFF_UPDATE:-1}" = 1 ]; then
        local ulog
        ulog=$(mktemp)
        if ! cmd_update > "$ulog" 2>&1; then
            cat "$ulog"
            update_failed "$ulog"
            rm -f "$ulog"
            exit 1
        fi
        cat "$ulog"
        rm -f "$ulog"
        ARENA_DIFF_UPDATE=0 exec "$DIR/pair.sh" run "$@"
    fi
    local stamp out rc=0 commit
    stamp=$(date -u +%Y%m%dT%H%M%SZ)
    out=$OUT/$stamp
    mkdir -p "$out"
    local why
    resolve_pin > "$out/versions.log" || {
        versions_failed "$out" "$(cat "$out/versions.log")"
        ln -sfn "$stamp" "$OUT/latest"
        return 1
    }
    trap cmd_down EXIT
    cmd_up
    why=$(python3 -I "$VERSIONS" check --pin "$PIN" --protocol "bots=$("$SOULBOT" protocol 2>&1 | head -n 1)" \
        "soulshale=127.0.0.1:$PORT" "vanilla=127.0.0.1:$((PORT + 1))") || {
        versions_failed "$out" "$why"
        ln -sfn "$stamp" "$OUT/latest"
        return 1
    }
    log "$why"
    local sd
    sd=$(scenario_dir)
    python3 -I "$HERE/diff.py" --a "http://127.0.0.1:$((PORT + 2))" --b "http://127.0.0.1:$((PORT + 3))" \
        --known "$sd/known.toml" --out "$out" ${1:+--only "$1"} "$sd"/*.toml || rc=$?
    commit=$(cat "$DIR/COMMIT" 2>/dev/null || echo unknown)
    echo "$commit" > "$out/commit"
    [ -f "$out/summary.md" ] && printf '\nScenarios: soulshale-bots %s\n' "$commit" >> "$out/summary.md"
    [ $rc = 0 ] || signal "$out"
    if [ "${ARENA_DIFF_SPAWNS:-1}" = 1 ]; then
        cmd_down
        spawns "$out" || rc=1
    fi
    if [ "${ARENA_DIFF_SPAWN_MATRIX:-1}" = 1 ]; then
        cmd_down
        chown "$USER_NAME:" "$out"
        spawn_matrix "$out" || rc=1
    fi
    cat "$out/summary.md" 2>/dev/null || true
    ln -sfn "$stamp" "$OUT/latest"
    # Keep the newest 30 runs.
    ls -1d "$OUT"/20*/ 2>/dev/null | head -n -30 | xargs -r rm -rf
    return $rc
}

# Copies this checkout's scripts and scenarios to $DIR and records its commit.
cmd_sync() {
    mkdir -p "$DIR/scenarios" "$OUT"
    install -m 755 "$HERE/pair.sh" "$DIR/pair.sh"
    install -m 644 "$HERE/diff.py" "$DIR/diff.py"
    install -m 644 "$HERE/spawns.py" "$DIR/spawns.py"
    install -m 644 "$HERE/spawn_matrix.py" "$DIR/spawn_matrix.py"
    install -m 644 "$HERE/spawn_known.toml" "$DIR/spawn_known.toml"
    install -m 644 "$VERSIONS" "$DIR/versions.py"
    rm -f "$DIR/scenarios/"*.toml
    install -m 644 "$HERE/../../scenarios/diff/"*.toml "$DIR/scenarios/"
    git -C "$HERE" rev-parse HEAD > "$DIR/COMMIT" 2>/dev/null || echo unknown > "$DIR/COMMIT"
    chown "$USER_NAME:" "$OUT"
    log "synced $(cat "$DIR/COMMIT"): $(ls "$DIR/scenarios" | wc -l) files"
}

cmd_install() {
    cmd_sync
    cat > /etc/systemd/system/soulbot-diff.service <<U
[Unit]
Description=Differential bot scenarios: Soulshale (profile vanilla) against Vanilla

[Service]
Type=oneshot
ExecStart=$DIR/pair.sh run
TimeoutStartSec=2h
MemoryMax=3G
Nice=19
CPUSchedulingPolicy=idle
IOSchedulingClass=idle
Slice=$SLICE
U
    cat > /etc/systemd/system/soulbot-diff.timer <<U
[Unit]
Description=Differential bot scenarios, nightly

[Timer]
OnCalendar=$CALENDAR
Persistent=false

[Install]
WantedBy=timers.target
U
    systemctl daemon-reload
    systemctl enable --now soulbot-diff.timer
    log "installed: $(ls "$DIR/scenarios" | wc -l) files, runs at '$CALENDAR'"
}

# Up until stopped (for `soulshale-testrun --bg`): scenarios can be tried against the pair.
cmd_hold() {
    trap cmd_down EXIT
    cmd_up
    wait
}

cmd_status() {
    systemctl list-timers soulbot-diff.timer --no-legend 2>/dev/null || true
    [ -f "$OUT/latest/summary.md" ] && sed -n '1,40p' "$OUT/latest/summary.md"
}

case "${1:-}" in
    install) cmd_install ;;
    sync) cmd_sync ;;
    update) cmd_update ;;
    run) cmd_run "${2:-}" ;;
    up) cmd_up ;;
    hold) cmd_hold ;;
    down) cmd_down ;;
    status) cmd_status ;;
    *) echo "usage: $0 install | update | sync | run [name,...] | up | hold | down | status" >&2; exit 2 ;;
esac
