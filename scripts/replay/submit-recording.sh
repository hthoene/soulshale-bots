#!/usr/bin/env bash
# Hands finished Soulshale session recordings of bot runs to the Vanilla comparison: each
# folder (as `debug.session-recording` writes it, finished = it has the file `complete`) is
# packed as `tar.zst` with the folder at the archive's root and posted to
# `<url>/api/replay/submit` with the source `bots`. The queue there compares bot sessions after
# every session of real players, once, with all their players: each bot's inputs are replayed
# on real Vanilla and on Soulshale and the world, the players and what each client receives
# are compared tick by tick. A recording holds every player of the session, so a run with
# several bots is one recording.
#
# Usage: submit-recording.sh <url> <token file> <recording folder>...
#   token file: the bearer token of the replay queue (never put on the command line)
# Prints `<folder> <id>` per queued recording; recordings shorter than MIN_TICKS (default 20)
# are skipped. Exits with 1 when one could not be queued (the folder is kept).
set -euo pipefail

[ $# -ge 3 ] || { sed -n '2,15p' "$0"; exit 2; }
url=${1%/}
token_file=$2
shift 2
[ -r "$token_file" ] || { echo "cannot read $token_file" >&2; exit 2; }
min_ticks=${MIN_TICKS:-20}

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
chmod 700 "$work"
printf 'Authorization: Bearer %s\n' "$(tr -d '\n' < "$token_file")" > "$work/headers"

failed=0
for dir in "$@"; do
    dir=${dir%/}
    if [ ! -f "$dir/complete" ] || [ ! -f "$dir/meta.json" ]; then
        echo "$dir: not finished (no complete or meta.json), skipped" >&2
        failed=1
        continue
    fi
    # ticks, activity score, Soulshale version, the folder name and the session's marks
    # (`scenario:<name>` of a bot scenario, comma-separated), made safe for the query.
    read -r ticks score version started markers < <(python3 -I - "$dir" <<'PY'
import json, os, re, sys
d = sys.argv[1]
meta = json.load(open(os.path.join(d, "meta.json")))
safe = lambda s: re.sub(r"[^A-Za-z0-9._:+-]", "-", str(s))[:64] or "-"
marks = ",".join(safe(m.get("note", ""))[:64] for m in meta.get("marks") or [])[:256]
print(int(meta.get("ticks", 0)), float((meta.get("activity") or {}).get("score", 0.0)),
      safe(meta.get("soulshale", "")), safe(os.path.basename(d)), marks or "-")
PY
)
    if [ "$ticks" -lt "$min_ticks" ]; then
        echo "$dir: only $ticks ticks, skipped" >&2
        continue
    fi
    packed=$work/recording.tar.zst
    tar -C "$(dirname "$dir")" -cf - "$(basename "$dir")" | zstd -q -9 -T1 -o "$packed" -f
    if answer=$(curl -fsS --max-time 3600 -H "@$work/headers" -H 'Content-Type: application/zstd' \
        --data-binary "@$packed" \
        "$url/api/replay/submit?source=bots&started=$started&ticks=$ticks&score=$score&version=$version&markers=${markers#-}"); then
        echo "$dir $(python3 -I -c 'import json,sys; print(json.load(sys.stdin)["id"])' <<< "$answer")"
    else
        echo "$dir: the queue refused it" >&2
        failed=1
    fi
    rm -f "$packed"
done
exit $failed
