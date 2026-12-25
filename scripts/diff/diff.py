#!/usr/bin/env python3
"""Differential bot scenarios: the same scripted steps on two servers, the end states compared.

Two `soulbot serve` control APIs (HTTP) are given, one per server (side `a`, usually Soulshale
with profile `vanilla`, and side `b`, real Vanilla with the same seed). Each scenario file
(`scenarios/diff/*.toml`) lists steps (commands, direct actions of the bots, waits in bot or server ticks) and probes
(what the bots' clients see: blocks, entities, inventories, player state, chat and the replies
to commands). Every step runs on both sides at the same time; a step's result (done or failed)
is compared as well. Values that differ and are not registered in the known list are findings.

Usage: diff.py --a URL --b URL [--out DIR] [--known FILE] SCENARIO.toml...
Exit code: 0 no new difference, 1 new differences, 2 a scenario could not run.
"""

import argparse
import concurrent.futures as cf
import datetime as dt
import json
import re
import sys
import time
import tomllib
import urllib.request

BOT_PREFIX = "Diff"
COMMAND_GAP = 0.15  # seconds between two commands of one bot
# Chat announcements that may come in between a command and its reply.
ANNOUNCEMENT = re.compile(r" has (made the advancement|completed the challenge|reached the goal) ")
REPLY_TICKS = 6  # ticks to wait for the replies to a command
# Sent before and after a probe's command: the server runs one player's commands in order, so
# the replies before this one's are complete however far the server lags behind the bots' clock.
REPLY_MARK = "seed"
REPLY_MARK_LINE = re.compile(r"^Seed: ")
REPLY_SECONDS = 120  # longest wait for the mark's reply
# Asked by `wait_server` steps: the server's game time, which advances once per server tick.
GAME_TIME = "time query gametime"
GAME_TIME_LINE = re.compile(r"^The game time is (-?\d+) ")
HOLD_LIMIT = 6000  # bot ticks after which a `hold` step's use ends by itself
HOLD_SECONDS = 120  # longest time for the tries of a `hold` step


class Fail(Exception):
    pass


class Side:
    def __init__(self, label, url):
        self.label = label
        self.url = url.rstrip("/")

    def call(self, method, timeout=120, **params):
        body = json.dumps({"method": method, "params": params}).encode()
        req = urllib.request.Request(self.url + "/rpc", body, {"Content-Type": "application/json"})
        with urllib.request.urlopen(req, timeout=timeout) as r:
            reply = json.load(r)
        if "error" in reply:
            raise Fail(f"{self.label}: {method}: {reply['error']}")
        return reply["result"]

    def cmd(self, bot, command):
        self.call("run_command", bot=bot, command=command)
        time.sleep(COMMAND_GAP)

    def wait(self, bot, ticks):
        self.call("wait_ticks", bot=bot, ticks=int(ticks), timeout=int(ticks) // 10 + 60)

    def replies(self, bot, since):
        """System lines after `since` up to the reply of a mark command sent now, and the mark
        line's number (the `since` of the next reading)."""
        self.cmd(bot, REPLY_MARK)
        deadline = time.monotonic() + REPLY_SECONDS
        while True:
            lines = self.call("read_chat", bot=bot, since=since, limit=200, kinds=["system"])["lines"]
            for i, line in enumerate(lines):
                if REPLY_MARK_LINE.search(line["text"]):
                    return lines[:i], line["seq"]
            if time.monotonic() > deadline:
                raise Fail(f"{self.label}: no reply to `{REPLY_MARK}` within {REPLY_SECONDS} s")
            time.sleep(0.1)

    def game_time(self, bot):
        """The server's game time once it has handled everything the bot sent before."""
        since = self.call("read_chat", bot=bot, limit=1)["last_seq"]
        self.cmd(bot, GAME_TIME)
        lines, _ = self.replies(bot, since)
        for line in reversed(lines):
            m = GAME_TIME_LINE.search(line["text"])
            if m:
                return int(m.group(1))
        raise Fail(f"{self.label}: no reply to `{GAME_TIME}`")

    def wait_server(self, bot, ticks):
        """Waits until the server has run `ticks` ticks after handling what the bot sent so far
        (a bot's `wait` counts its own ticks, which run ahead of a lagging server)."""
        end = self.game_time(bot) + int(ticks)
        deadline = time.monotonic() + int(ticks) / 20 + REPLY_SECONDS
        while self.game_time(bot) < end:
            if time.monotonic() > deadline:
                raise Fail(f"{self.label}: the server did not run {ticks} ticks within the wait")
            time.sleep(0.25)

    def hold(self, bot, least, most, args, reset):
        """Holds the item in the hand for `least` to `most` of the server's own ticks and releases
        it. The server's game time is read around the use and the release, so that neither a
        lagging server nor a lagging bot changes how long the item was used. A try that got too
        long starts again after the `reset` commands."""
        deadline = time.monotonic() + HOLD_SECONDS
        while True:
            self.game_time(bot)  # what was sent before has been handled
            since = self.call("read_chat", bot=bot, limit=1)["last_seq"]
            asked = 0

            def ask():
                nonlocal asked
                asked += 1
                self.call("run_command", bot=bot, command=GAME_TIME)

            def times():
                end = time.monotonic() + REPLY_SECONDS
                while True:
                    lines = self.call("read_chat", bot=bot, since=since, limit=200, kinds=["system"])["lines"]
                    found = [int(m.group(1)) for m in (GAME_TIME_LINE.search(x["text"]) for x in lines) if m]
                    if len(found) >= asked:
                        return found
                    if time.monotonic() > end:
                        raise Fail(f"{self.label}: no reply to `{GAME_TIME}` within {REPLY_SECONDS} s")
                    time.sleep(0.01)

            ask()
            self.call("use_item", bot=bot, ticks=HOLD_LIMIT, wait=False, **args)
            self.wait(bot, 1)
            ask()
            self.wait(bot, least)
            ask()
            while (t := times())[-1] - t[1] < least:
                ask()
            self.call("stop_moving", bot=bot)
            ask()
            t = times()
            if t[-1] - t[0] <= most:
                return
            if time.monotonic() > deadline:
                raise Fail(f"{self.label}: no use of {least} to {most} server ticks within {HOLD_SECONDS} s")
            for c in reset:
                self.cmd(bot, c)


def bot_name(i):
    return f"{BOT_PREFIX}{i + 1}"


def both(a, b, fn):
    """Runs fn(side) on both sides at the same time; returns (result_a, result_b)."""
    with cf.ThreadPoolExecutor(2) as ex:
        fa, fb = ex.submit(fn, a), ex.submit(fn, b)
        return fa.result(), fb.result()


# --- bots --------------------------------------------------------------------------------


def ensure_bots(side, count):
    # A bot that was kicked (or never joined) is connected again.
    have = {b.get("name") for b in side.call("list_bots").get("bots", []) if b.get("phase") != "ended"}
    for i in range(count):
        name = bot_name(i)
        if name in have:
            continue
        side.call("spawn_bot", name=name, goal="idle", humanlike=False, reflexes=[])
    deadline = time.time() + 90
    while time.time() < deadline:
        phases = {b.get("name"): b.get("phase") for b in side.call("list_bots").get("bots", [])}
        if all(phases.get(bot_name(i)) == "playing" for i in range(count)):
            return
        time.sleep(1)
    raise Fail(f"{side.label}: bots did not join")


def reset_bot(side, i, spawn):
    b = bot_name(i)
    for c in [
        "gamemode survival",
        "clear",
        "effect clear",
        "xp set @s 0 levels",
        "xp set @s 0 points",
        "effect give @s instant_health 1 10 true",
        "effect give @s saturation 1 10 true",
        "tp @s {} {} {} {} {}".format(*spawn),
    ]:
        side.cmd(b, c)
    side.call("stop_moving", bot=b)
    side.call("select_slot", bot=b, slot=0)
    if side.call("inventory", bot=b).get("menu"):
        side.call("close_container", bot=b)


# --- steps -------------------------------------------------------------------------------


def action(side, a):
    """One direct action or command of a step entry: its comparable result."""
    bot = bot_name(a.get("bot", 0))
    if "cmd" in a:
        side.cmd(bot, a["cmd"])
        return "sent"
    method = a["do"]
    args = dict(a.get("args", {}))
    try:
        r = side.call(method, bot=bot, **args)
    except Fail as e:
        return "error: " + str(e).split(": ", 2)[-1]
    if isinstance(r, dict) and "status" in r:
        return r["status"] if r["status"] == "done" else f"{r['status']}: {r.get('reason')}"
    return "ok"


def run_step(side, step):
    if "wait" in step:
        side.wait(bot_name(step.get("bot", 0)), step["wait"])
        return None
    if "wait_server" in step:
        side.wait_server(bot_name(step.get("bot", 0)), step["wait_server"])
        return None
    if "hold" in step:
        least, most = step["hold"]
        side.hold(bot_name(step.get("bot", 0)), least, most, step.get("args", {}), step.get("reset", []))
        return "done"
    if "together" in step:
        with cf.ThreadPoolExecutor(len(step["together"])) as ex:
            return list(ex.map(lambda a: action(side, a), step["together"]))
    return action(side, step)


# --- probes ------------------------------------------------------------------------------


def rounded(v, prec):
    return round(round(v / prec) * prec, 3)


def probe_command(side, p):
    bot = bot_name(p.get("bot", 0))
    since = side.call("read_chat", bot=bot, limit=1)["last_seq"]
    # Late replies to the steps before belong to none of this probe's lines.
    _, since = side.replies(bot, since)
    side.cmd(bot, p["command"])
    side.wait(bot, p.get("ticks", REPLY_TICKS))
    lines, _ = side.replies(bot, since)
    out = []
    for line in lines:
        text = line["text"]
        if ANNOUNCEMENT.search(text):
            continue
        for pat in p.get("ignore", []):
            text = re.sub(pat, "…", text)
        out.append(text)
    if p.get("numbers"):
        return [int(n) for t in out for n in re.findall(r"-?\d+", t)]
    return out


def probe_blocks(side, p):
    bot = bot_name(p.get("bot", 0))
    (x1, y1, z1), (x2, y2, z2) = p["from"], p["to"]
    out = []
    for x in range(min(x1, x2), max(x1, x2) + 1):
        for y in range(min(y1, y2), max(y1, y2) + 1):
            for z in range(min(z1, z2), max(z1, z2) + 1):
                b = side.call("block_at", bot=bot, x=x, y=y, z=z)
                if not b.get("loaded"):
                    out.append(f"{x} {y} {z} unloaded")
                    continue
                if b["block"] in ("air", "cave_air", "void_air") and not p.get("air"):
                    continue
                props = ",".join(f"{k}={v}" for k, v in sorted(b.get("properties", {}).items()))
                out.append(f"{x} {y} {z} {b['block']}" + (f"[{props}]" if props else ""))
    return out


def probe_entities(side, p):
    bot = bot_name(p.get("bot", 0))
    prec = p.get("precision", 0.5)
    args = {"radius": p.get("radius", 16), "limit": 200}
    if "type" in p:
        args["type"] = p["type"]
    out = []
    sums = {}
    for e in side.call("nearby", bot=bot, **args).get("entities", []):
        if e.get("type") == "player":
            continue
        if p.get("sum"):
            key = "item " + e["item"]["item"] if e.get("item") else e["type"]
            sums[key] = sums.get(key, 0) + (e["item"]["count"] if e.get("item") else 1)
            continue
        desc = e["type"]
        if e.get("item"):
            desc += f" {e['item']['item']} x{e['item']['count']}"
        if p.get("positions", True):
            desc += " @ " + " ".join(str(rounded(c, prec)) for c in e["pos"])
        out.append(desc)
    if p.get("sum"):
        return sums
    if p.get("count"):
        counts = {}
        for d in out:
            counts[d] = counts.get(d, 0) + 1
        return counts
    return sorted(out)


def probe_inventory(side, p):
    inv = side.call("inventory", bot=bot_name(p.get("bot", 0)))
    fields = p.get("fields", ["totals"])
    out = {k: inv.get(k) for k in fields if k != "menu"}
    if "menu" in fields:
        m = inv.get("menu")
        slots = m and m.get("slots")
        if slots and "menu_slots" in p:
            slots = [x for x in slots if x["slot"] in p["menu_slots"]]
        out["menu"] = m and {"kind": m.get("kind"), "slots": slots}
    return out


def probe_total(side, p):
    """Items summed over several bots' inventories (who got what may depend on timing)."""
    out = {}
    for i in p["bots"]:
        totals = side.call("inventory", bot=bot_name(i)).get("totals", {})
        for item in p["items"]:
            out[item] = out.get(item, 0) + totals.get(item, 0)
    if p.get("ground"):
        # Plus the dropped items around the first bot (who picks up what depends on random motion).
        near = side.call("nearby", bot=bot_name(p["bots"][0]), type="item", radius=p["ground"], limit=200)
        for e in near.get("entities", []):
            item = (e.get("item") or {}).get("item")
            if item in out:
                out[item] += e["item"]["count"]
    return out


def probe_status(side, p):
    s = side.call("status", bot=bot_name(p.get("bot", 0)))
    fields = p.get("fields", ["health", "food", "xp_level", "dead", "game_mode", "dimension"])
    out = {k: s.get(k) for k in fields if k != "pos"}
    if "pos" in fields:
        out["pos"] = [rounded(c, p.get("precision", 0.1)) for c in s["pos"]]
    return out


def probe_chat(side, p, since):
    bot = bot_name(p.get("bot", 0))
    lines = side.call(
        "read_chat", bot=bot, since=since[bot], limit=200, kinds=p.get("kinds", ["system", "actionbar"])
    )["lines"]
    pat = re.compile(p.get("match", ".*"))
    return [
        f"{l['kind']}: {l['text']}"
        for l in lines
        if pat.search(l["text"]) and not (l["kind"] == "system" and REPLY_MARK_LINE.search(l["text"]))
    ]


PROBES = {
    "command": probe_command,
    "blocks": probe_blocks,
    "entities": probe_entities,
    "inventory": probe_inventory,
    "status": probe_status,
    "total": probe_total,
}


def run_probe(side, p, since):
    kind = p["kind"]
    if kind == "chat":
        return probe_chat(side, p, since)
    if kind not in PROBES:
        raise Fail(f"unknown probe kind {kind}")
    return PROBES[kind](side, p)


# --- comparison --------------------------------------------------------------------------


def differences(a, b, tol, path=""):
    if isinstance(a, (int, float)) and isinstance(b, (int, float)) and not isinstance(a, bool):
        return [] if abs(a - b) <= tol else [path or "."]
    if isinstance(a, dict) and isinstance(b, dict):
        out = []
        for k in sorted(set(a) | set(b)):
            out += differences(a.get(k), b.get(k), tol, f"{path}.{k}")
        return out
    if isinstance(a, list) and isinstance(b, list) and len(a) == len(b):
        out = []
        for i, (x, y) in enumerate(zip(a, b)):
            out += differences(x, y, tol, f"{path}[{i}]")
        return out
    return [] if a == b else [path or "."]


def load_known(path):
    if not path:
        return []
    with open(path, "rb") as f:
        return tomllib.load(f).get("known", [])


def known_for(known, scenario, probe):
    for k in known:
        if k.get("scenario") == scenario and k.get("probe") in (probe, "*"):
            return k
    return None


# --- scenarios ---------------------------------------------------------------------------


def run_scenario(a, b, sc, known):
    name = sc["name"]
    bots = sc.get("bots", 1)
    for side in (a, b):
        ensure_bots(side, bots)
    spawns = sc["spawn"]

    def prepare(side):
        first = bot_name(0)
        for c in sc.get("pre", []):
            side.cmd(first, c)
        for i in range(bots):
            reset_bot(side, i, spawns[i % len(spawns)])
        side.wait(first, sc.get("settle", 40))
        for c in sc.get("setup", []):
            side.cmd(first, c)
        side.wait(first, 10)
        return {bot_name(i): side.call("read_chat", bot=bot_name(i), limit=1)["last_seq"] for i in range(bots)}

    since_a, since_b = both(a, b, prepare)
    steps = []
    probes = {}
    for i, step in enumerate(sc.get("step", [])):
        if "probe" in step:
            pa, pb = both(a, b, lambda s: run_probe(s, step, since_a if s is a else since_b))
            probes[step["probe"]] = {"a": pa, "b": pb, "tol": step.get("tol", 0)}
            continue
        ra, rb = both(a, b, lambda s: run_step(s, step))
        if ra is not None:
            steps.append({"step": i, "a": ra, "b": rb})
    diffs = []
    for s in steps:
        if s["a"] != s["b"]:
            k = known_for(known, name, f"step{s['step']}")
            diffs.append({"probe": f"step{s['step']}", "paths": ["."], "a": s["a"], "b": s["b"], "known": k and k.get("cause")})
    for pname, v in probes.items():
        paths = differences(v["a"], v["b"], v["tol"])
        if paths:
            k = known_for(known, name, pname)
            diffs.append({"probe": pname, "paths": paths, "a": v["a"], "b": v["b"], "known": k and k.get("cause")})
    for side in (a, b):
        cleanup(side, sc)
    for step in sc.get("step", []):
        if "probe" in step and "expect" in step:
            probe = step["probe"]
            v = probes[probe]
            if v["a"] == v["b"] and differences(v["a"], step["expect"], v["tol"]):
                raise Fail(f"{probe}: both sides returned {v['a']}, expected {step['expect']}")
    return {
        "scenario": name,
        "description": sc.get("description", ""),
        "equal": not diffs,
        "new": [d["probe"] for d in diffs if not d["known"]],
        "differences": diffs,
        "steps": steps,
        "probes": probes,
    }


def cleanup(side, sc):
    first = bot_name(0)
    for c in sc.get("cleanup", []):
        side.cmd(first, c)
    for i in range(sc.get("bots", 1)):
        b = bot_name(i)
        try:
            if side.call("inventory", bot=b).get("menu"):
                side.call("close_container", bot=b)
            side.call("stop_moving", bot=b)
            st = side.call("status", bot=b)
            if st.get("dead"):
                side.call("respawn", bot=b)
            if st.get("dimension") != "minecraft:overworld":
                side.cmd(b, "execute in minecraft:overworld run tp @s 0 -60 0")
        except Fail:
            pass
    side.cmd(first, "kill @e[type=!player]")


def summary(results, started):
    lines = [f"# Differential bot scenarios {started}", ""]
    lines.append("| Scenario | Result | Differences |")
    lines.append("|---|---|---|")
    for r in results:
        if "error" in r:
            lines.append(f"| {r['scenario']} | error | {r['error']} |")
            continue
        res = "equal" if r["equal"] else ("NEW" if r["new"] else "known")
        lines.append(f"| {r['scenario']} | {res} | {', '.join(d['probe'] for d in r['differences'])} |")
    for r in results:
        for d in r.get("differences", []):
            lines += ["", f"## {r['scenario']} / {d['probe']}" + (" (known)" if d["known"] else ""), ""]
            if d["known"]:
                lines.append(f"Known: {d['known']}")
            lines.append(f"Paths: {', '.join(d['paths'])}")
            lines.append(f"- a: `{json.dumps(d['a'])}`")
            lines.append(f"- b: `{json.dumps(d['b'])}`")
    return "\n".join(lines) + "\n"


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--a", required=True, help="control URL of side a (Soulshale)")
    ap.add_argument("--b", required=True, help="control URL of side b (Vanilla)")
    ap.add_argument("--known", help="TOML file of registered differences")
    ap.add_argument("--out", help="directory for results.jsonl and summary.md")
    ap.add_argument("--only", help="comma-separated scenario names")
    ap.add_argument("scenarios", nargs="+")
    args = ap.parse_args()
    a, b = Side("a", args.a), Side("b", args.b)
    known = load_known(args.known)
    only = set(args.only.split(",")) if args.only else None
    started = dt.datetime.now(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    results = []
    for path in args.scenarios:
        with open(path, "rb") as f:
            sc = tomllib.load(f)
        if "name" not in sc or (only and sc["name"] not in only):
            continue
        t0 = time.time()
        try:
            r = run_scenario(a, b, sc, known)
        except (Fail, OSError, KeyError, ValueError) as e:
            r = {"scenario": sc["name"], "error": str(e)}
        r["seconds"] = round(time.time() - t0, 1)
        results.append(r)
        state = r.get("error") or ("equal" if r["equal"] else f"differs: {', '.join(d['probe'] for d in r['differences'])}")
        print(f"{sc['name']}: {state} ({r['seconds']} s)", flush=True)
    text = summary(results, started)
    if args.out:
        import os

        os.makedirs(args.out, exist_ok=True)
        with open(os.path.join(args.out, "results.jsonl"), "w") as f:
            for r in results:
                f.write(json.dumps(r) + "\n")
        with open(os.path.join(args.out, "summary.md"), "w") as f:
            f.write(text)
    else:
        print(text)
    if any("error" in r for r in results):
        return 2
    return 1 if any(r["new"] for r in results) else 0


if __name__ == "__main__":
    sys.exit(main())
