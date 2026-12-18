"""Natural monster spawning of Soulshale's non-`vanilla` profiles against real Vanilla.

Starts, from the same seed and at once, one fresh normal world per Soulshale profile and one on
Vanilla, puts idle creative bots at the same spread-out spots (far enough apart that each has
its own mob cap, so more than one player's chunks spawn), fixes the time at midnight, kills
every monster, and then counts the monsters of each world every 20 seconds. A profile fails
when its mean count over the run (the refill from zero and the cap) falls below
(1 - tolerance) of Vanilla's: the cap is the same, so only spawning that finds fewer places or
runs less often drops below it. Writes spawns.json and spawns.md into --out; exit 1 when a
profile fails, 2 when the run itself failed.

    python3 -I spawns.py --soulshale BIN --jar SERVER_JAR --soulbot BIN --out DIR
        [--java java] [--port 30791] [--profiles balanced,performance] [--minutes 6]
        [--tolerance 0.2]
"""
import argparse
import json
import os
import re
import shutil
import socket
import struct
import subprocess
import sys
import time

SEED = "-515389467725224322"
# Two spots 400 blocks apart: each player has its own 128-block despawn sphere and mob cap.
SPOTS = [(-147.5, 2.5), (252.5, 2.5)]
PASSWORD = "spawns-closed-pair"
MONSTERS = ["zombie", "husk", "drowned", "zombie_villager", "skeleton", "stray", "bogged",
            "parched", "creeper", "spider", "cave_spider", "enderman", "witch", "slime",
            "phantom"]
SAMPLE_SECONDS = 20


class Rcon:
    """A minimal RCON client (one request at a time)."""

    def __init__(self, port):
        self.sock = socket.create_connection(("127.0.0.1", port), timeout=300)
        self.id = 0
        self.cmd(PASSWORD, 3)

    def cmd(self, text, kind=2):
        self.id += 1
        data = struct.pack("<ii", self.id, kind) + text.encode() + b"\0\0"
        self.sock.sendall(struct.pack("<i", len(data)) + data)
        size = struct.unpack("<i", self._read(4))[0]
        return self._read(size)[8:-2].decode(errors="replace")

    def _read(self, n):
        buf = b""
        while len(buf) < n:
            chunk = self.sock.recv(n - len(buf))
            if not chunk:
                raise ConnectionError("RCON closed")
            buf += chunk
        return buf


def properties(port, rcon):
    return "\n".join([
        "server-ip=127.0.0.1", f"server-port={port}", "enable-rcon=true", f"rcon.port={rcon}",
        f"rcon.password={PASSWORD}", f"level-seed={SEED}", "level-name=world",
        "level-type=minecraft\\:normal", "difficulty=normal", "online-mode=false",
        "white-list=false", "simulation-distance=6", "view-distance=8", "spawn-protection=0",
        "pause-when-empty-seconds=-1", "player-idle-timeout=0", "max-tick-time=-1",
        "sync-chunk-writes=false", "motd=Closed spawn comparison", ""])


def start_servers(args, work):
    """One server per side: (name, game port, RCON port, process)."""
    sides = [f"soulshale-{p}" for p in args.profiles] + ["vanilla"]
    servers = []
    for i, side in enumerate(sides):
        port, rcon = args.port + 2 * i, args.port + 2 * i + 1
        d = os.path.join(work, side)
        os.makedirs(d)
        with open(os.path.join(d, "server.properties"), "w") as f:
            f.write(properties(port, rcon))
        with open(os.path.join(d, "eula.txt"), "w") as f:
            f.write("eula=true\n")
        if side == "vanilla":
            shutil.copy(args.jar, os.path.join(d, "server.jar"))
            cmd = [args.java, "-Xms256M", "-Xmx1G", "-XX:+UseSerialGC", "-jar", "server.jar",
                   "nogui"]
            env = None
        else:
            shutil.copy(args.soulshale, os.path.join(d, "soulshale"))
            cmd = ["./soulshale"]
            env = dict(os.environ, SOULSHALE_PROFILE=side.split("-", 1)[1],
                       SOULSHALE_EULA="true", SOULSHALE_PLUGINS__ENABLED="false")
        log = open(os.path.join(d, "server.log"), "w")
        proc = subprocess.Popen(cmd, cwd=d, env=env, stdin=subprocess.DEVNULL, stdout=log,
                                stderr=subprocess.STDOUT)
        servers.append((side, port, rcon, proc))
    return servers


def connect(side, rcon, proc, deadline):
    while True:
        try:
            return Rcon(rcon)
        except OSError:
            if proc.poll() is not None:
                raise RuntimeError(f"{side} exited with {proc.returncode}")
            if time.time() > deadline:
                raise RuntimeError(f"{side}: no RCON within the start time")
            time.sleep(2)


def count(r, selector):
    m = re.search(r"Count: (\d+)", r.cmd(f"execute if entity @e[{selector}]"))
    return int(m.group(1)) if m else 0


def monsters(r):
    """Monsters in the world, and per bot those within 128 blocks of it."""
    total = sum(count(r, f"type=minecraft:{t}") for t in MONSTERS)
    near = [sum(count(r, f"type=minecraft:{t},distance=..128,x={x},y=64,z={z}")
                for t in MONSTERS) for x, z in SPOTS]
    return total, near


def verdict(means, tolerance):
    """Per profile: its mean, Vanilla's, the ratio and whether it passes."""
    vanilla = means["vanilla"]
    out = {}
    for side, mean in means.items():
        if side == "vanilla":
            continue
        ratio = mean / vanilla if vanilla else 1.0
        out[side] = {"mean": mean, "vanilla": vanilla, "ratio": round(ratio, 3),
                     "ok": ratio >= 1.0 - tolerance}
    return out


def run(args, work):
    servers = start_servers(args, work)
    procs = [p for *_, p in servers]
    try:
        deadline = time.time() + 600
        rcons = {side: connect(side, rcon, proc, deadline) for side, _, rcon, proc in servers}
        for side, port, _, _ in servers:
            for i in range(len(SPOTS)):
                log = open(os.path.join(work, f"{side}-bot{i + 1}.log"), "w")
                procs.append(subprocess.Popen(
                    [args.soulbot, "run", "--server", f"127.0.0.1:{port}", "--name",
                     f"Spawns{i + 1}", "--goal", "idle", "--no-reflexes", "--no-humanlike",
                     "--view-distance", "8", "--quiet"],
                    stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT))
        bots = [f"Spawns{i + 1}" for i in range(len(SPOTS))]
        for side, r in rcons.items():
            while not all(b in r.cmd("list") for b in bots):
                if time.time() > deadline:
                    raise RuntimeError(f"{side}: the bots did not join")
                time.sleep(2)
        for r in rcons.values():
            for c in ["weather clear 1000000", "gamerule advance_time false", "time set 18000"]:
                r.cmd(c)
            for b, (x, z) in zip(bots, SPOTS):
                r.cmd(f"gamemode creative {b}")
                r.cmd(f"tp {b} {x} 120 {z}")
        # Chunks around the spots load and generate; then the bots stand on the ground.
        time.sleep(30)
        for r in rcons.values():
            for b, (x, z) in zip(bots, SPOTS):
                r.cmd(f"execute positioned {x} 0 {z} positioned over motion_blocking "
                      f"run tp {b} ~ ~ ~")
        time.sleep(15)
        for r in rcons.values():
            for t in MONSTERS:
                r.cmd(f"kill @e[type=minecraft:{t}]")
        samples = {side: [] for side in rcons}
        start = time.time()
        while time.time() - start < args.minutes * 60:
            time.sleep(SAMPLE_SECONDS)
            for side, r in rcons.items():
                total, near = monsters(r)
                samples[side].append({"t": round(time.time() - start), "total": total,
                                      "near": near})
        return samples
    finally:
        for p in procs:
            p.terminate()
        for p in procs:
            try:
                p.wait(timeout=60)
            except subprocess.TimeoutExpired:
                p.kill()


def report(samples, result, args):
    lines = ["# Natural monster spawning against Vanilla", "",
             f"Seed {SEED}, {len(SPOTS)} idle creative bots {abs(SPOTS[0][0] - SPOTS[1][0]):.0f} "
             f"blocks apart, midnight, difficulty normal, simulation distance 6, monsters "
             f"killed at the start, counted every {SAMPLE_SECONDS} s for {args.minutes:g} "
             f"min. A profile fails below {1 - args.tolerance:.0%} of Vanilla's mean.", "",
             "| side | mean monsters | per bot (last sample) | vs Vanilla | result |",
             "|---|---|---|---|---|"]
    for side, s in samples.items():
        mean = sum(x["total"] for x in s) / len(s)
        r = result.get(side)
        ratio = f"{r['ratio']:.0%}" if r else ""
        verdict_text = ("ok" if r["ok"] else "FEWER") if r else "reference"
        lines.append(f"| {side} | {mean:.1f} | {s[-1]['near']} | {ratio} | {verdict_text} |")
    return "\n".join(lines) + "\n"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--soulshale", required=True)
    ap.add_argument("--jar", required=True)
    ap.add_argument("--soulbot", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--java", default="java")
    ap.add_argument("--port", type=int, default=30791)
    ap.add_argument("--profiles", default="balanced,performance")
    ap.add_argument("--minutes", type=float, default=6)
    ap.add_argument("--tolerance", type=float, default=0.2)
    args = ap.parse_args()
    args.profiles = [p for p in args.profiles.split(",") if p]
    work = os.path.join(args.out, "spawns")
    shutil.rmtree(work, ignore_errors=True)
    os.makedirs(work)
    try:
        samples = run(args, work)
    except (OSError, RuntimeError) as e:
        print(f"spawn comparison failed: {e}", file=sys.stderr)
        return 2
    means = {side: sum(x["total"] for x in s) / len(s) for side, s in samples.items()}
    result = verdict(means, args.tolerance)
    with open(os.path.join(args.out, "spawns.json"), "w") as f:
        json.dump({"samples": samples, "result": result}, f, indent=1)
    md = report(samples, result, args)
    with open(os.path.join(args.out, "spawns.md"), "w") as f:
        f.write(md)
    print(md)
    # The worlds are not needed afterwards.
    shutil.rmtree(work, ignore_errors=True)
    return 0 if all(r["ok"] for r in result.values()) else 1


if __name__ == "__main__":
    sys.exit(main())
