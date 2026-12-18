"""Natural mob spawning of Soulshale against real Vanilla, case by case (the spawn matrix).

The cases come from the Vanilla server jar itself: one per distinct natural spawn list of a
biome (`minecraft:gameplay/natural_mob_spawns`) in the Overworld, the Nether and the End, cave
biomes at their depth, and one per structure with spawn overrides (fortress, monument, pillager
outpost, swamp hut; ancient city and trial chambers, where nothing may spawn). Vanilla locates
each case (`/locate`) in a fresh normal world of one seed; the cases lie at least --separation
blocks apart, so each idle creative bot has its own spawning area. Soulshale (one profile,
`vanilla` by default) starts from the same seed, and the same bots stand at the same spots,
--batch cases at a time (more bots at once slow both servers down too far).

Phases (both servers in step, ticks frozen while they are counted):
- gen: by day, the animals (creature category) within 80 blocks of each bot once the chunks
  around it are generated: those of chunk generation, and a few of natural spawning. Before
  it, ticks frozen, both servers wait until no more mobs appear (chunks still being generated
  bring theirs), so that a slower generation neither lowers the gen count nor adds its late
  animals to the first phase; what still appeared is kept (`settle` in matrix.json).
- night_full (midnight, full moon), night_new (midnight, new moon: swamp slimes) and day:
  --windows windows of exactly --window-ticks game ticks on both sides (`/tick step`); after
  each the natural mobs of each dimension are counted (type, height band, slime chunk, packs)
  and killed, so the next window measures the spawn rate again from zero. Each window's counts
  per spawn category and distance from the bot are kept (`windows` in matrix.json, window 0 is
  what the kill at the phase start cleared), with whether it held a tick of creature spawning
  (game time % 400 == 0): animals in the other windows did not come from natural spawning.

A count differs when it is far outside the noise
(|z| >= --z under a Poisson model widened by the window-to-window dispersion, i.e. packs) and
the rates differ by more than --ratio. Differences registered in spawn_known.toml stay in the
report as known; all others are findings. Writes matrix.json and matrix.md into --out; exit 1
on findings, 2 when the run itself failed or lost a case (not located, bot off its spot).

    python3 -I spawn_matrix.py --soulshale BIN --jar SERVER_JAR --soulbot BIN --out DIR
        [--java java] [--port 30797] [--profile vanilla] [--seed N] [--batch 14]
        [--windows 12] [--window-ticks 100] [--only case,case] [--known FILE]
"""
import argparse
import io
import json
import math
import os
import re
import shutil
import socket
import struct
import subprocess
import sys
import threading
import time
import tomllib
import zipfile

PASSWORD = "spawn-matrix-closed-pair"
DIMS = {"overworld": "minecraft:overworld", "the_nether": "minecraft:the_nether",
        "the_end": "minecraft:the_end"}
# Biomes below the surface: their bot stands at the located height, not on top.
CAVES = {"lush_caves", "dripstone_caves", "deep_dark", "ice_caves", "sulfur_caves"}
# Structures with spawn overrides: dimension and the height of the bot (None: on the surface).
STRUCTURES = {"fortress": ("the_nether", 64), "monument": ("overworld", 50),
              "pillager_outpost": ("overworld", None), "swamp_hut": ("overworld", None),
              "ancient_city": ("overworld", -40), "trial_chambers": ("overworld", -30)}
# Height bands per dimension (lower bounds).
BANDS = {"overworld": [-64, 0, 40, 63, 100], "the_nether": [0, 32, 64, 96],
         "the_end": [0, 50, 80]}
GEN_RADIUS = 80
# Distance bins of the window log: natural spawning keeps 24 blocks from a player and despawns
# beyond 128.
DIST_BINS = [(0, "<24"), (24, "24-79"), (80, "80-127"), (128, "128+")]
SETTLE_POLL = 5
SETTLE_QUIET = 15
SETTLE_MAX = 300
PACK_LINK = 12.0
# Per spot, these flip between their cap and none from run to run (Vanilla against Vanilla:
# 0 against 40-70 glow squids, 28 against 0 bats at one spot), so only their sum over all
# cases is judged.
NOISY = {"glow_squid", "bat"}
ALL = "all-cases"
POS = re.compile(r"entity data: \[(-?[\d.E-]+)d, (-?[\d.E-]+)d, (-?[\d.E-]+)d\]")
PLAYER_POS = re.compile(r"(\w+) has the following entity data: "
                        r"\[(-?[\d.E-]+)d, (-?[\d.E-]+)d, (-?[\d.E-]+)d\]")
LOCATED = re.compile(r"is at \[(-?\d+), (~|-?\d+), (-?\d+)\]")
PHASES = [("night_full", 18000), ("night_new", 4 * 24000 + 18000), ("day", 6000)]


class Rcon:
    """RCON client for long responses: the server splits them into packets of 4096 characters
    (one request at a time; Vanilla drops a connection that sends two packets at once)."""

    def __init__(self, port):
        self.sock = socket.create_connection(("127.0.0.1", port), timeout=300)
        self.id = 0
        self.lock = threading.Lock()
        self._send(PASSWORD, 3)
        self._packet()

    def _send(self, text, kind=2):
        self.id += 1
        data = struct.pack("<ii", self.id, kind) + text.encode() + b"\0\0"
        self.sock.sendall(struct.pack("<i", len(data)) + data)
        return self.id

    def _packet(self):
        size = struct.unpack("<i", self._read(4))[0]
        body = self._read(size)
        return struct.unpack("<i", body[:4])[0], body[8:-2].decode(errors="replace")

    def cmd(self, text):
        with self.lock:
            sent = self._send(text)
            out = []
            while True:
                pid, body = self._packet()
                if pid == sent:
                    out.append(body)
                if len(body) < 4096:
                    return "".join(out)
                # A full packet: more may follow (none when the text filled it exactly).
                self.sock.settimeout(2)
                try:
                    self.sock.recv(1, socket.MSG_PEEK)
                except TimeoutError:
                    return "".join(out)
                finally:
                    self.sock.settimeout(300)

    def _read(self, n):
        buf = b""
        while len(buf) < n:
            chunk = self.sock.recv(n - len(buf))
            if not chunk:
                raise ConnectionError("RCON closed")
            buf += chunk
        return buf


# --- Vanilla's spawn data -------------------------------------------------------------------

def vanilla_data(jar):
    """Biome spawn lists, structure overrides and biome dimensions from the server jar."""
    with zipfile.ZipFile(jar) as outer:
        inner = [n for n in outer.namelist()
                 if n.startswith("META-INF/versions/") and n.endswith(".jar")]
        z = zipfile.ZipFile(io.BytesIO(outer.read(inner[0]))) if inner else outer
        names = z.namelist()

        def load(path):
            return json.loads(z.read(path))
        biomes, dims = {}, {}
        for n in names:
            m = re.fullmatch(r"data/minecraft/worldgen/biome/(\w+)\.json", n)
            if m:
                a = load(n).get("attributes", {}).get("minecraft:gameplay/natural_mob_spawns")
                biomes[m.group(1)] = (a or {}).get("argument", {}).get("spawns_by_category", {})
        for dim, tag in [("overworld", "is_overworld"), ("the_nether", "is_nether"),
                         ("the_end", "is_end")]:
            for v in load(f"data/minecraft/tags/worldgen/biome/{tag}.json")["values"]:
                if not v.startswith("#"):
                    dims[v.split(":")[1]] = dim
        overrides = {}
        for name in STRUCTURES:
            so = load(f"data/minecraft/worldgen/structure/{name}.json").get("spawn_overrides", {})
            overrides[name] = {c: [e["type"].split(":")[1] for e in v["spawns"]]
                               for c, v in so.items()}
    return biomes, dims, overrides


def short(spawns):
    return {c: sorted({e["type"].split(":")[1] for e in v}) for c, v in spawns.items() if v}


def cases_from(biomes, dims, overrides):
    """One case per distinct spawn list (its biomes in `group`), then the structures."""
    groups = {}
    for b in sorted(biomes):
        if b not in dims:
            continue
        key = (dims[b], json.dumps(biomes[b], sort_keys=True))
        groups.setdefault(key, []).append(b)
    cases = []
    for (dim, _), members in groups.items():
        # The End's lists are all alike: its highlands are land, the barrens' edges are void.
        rep = "end_highlands" if "end_highlands" in members else members[0]
        cases.append({"name": rep, "kind": "biome", "dim": dim, "target": rep, "group": members,
                      "spawns": short(biomes[rep]), "cave": rep in CAVES})
    for name, (dim, y) in STRUCTURES.items():
        cases.append({"name": name, "kind": "structure", "dim": dim, "target": name,
                      "group": [], "spawns": overrides[name], "y": y, "cave": y is not None})
    return cases


def types_by_dim(cases, categories=None):
    out = {}
    for c in cases:
        for cat, ts in c["spawns"].items():
            if categories is None or cat in categories:
                out.setdefault(c["dim"], set()).update(ts)
    return {d: sorted(t) for d, t in out.items()}


# --- Slime chunks (WorldgenRandom.seedSlimeChunk + LegacyRandomSource.nextInt) ---------------

def _i32(v):
    v &= 0xFFFFFFFF
    return v - (1 << 32) if v >= 1 << 31 else v


def slime_chunk(seed, cx, cz):
    s = (seed + _i32(cx * cx * 4987142) + _i32(cx * 5947611) + _i32(cz * cz) * 4392871
         + _i32(cz * 389711)) ^ 987234911
    state = (s ^ 0x5DEECE66D) & ((1 << 48) - 1)
    while True:
        state = (state * 0x5DEECE66D + 0xB) & ((1 << 48) - 1)
        r = state >> 17
        m = r % 10
        if r - m + 9 < 1 << 31:
            return m == 0


# --- Servers and bots -----------------------------------------------------------------------

def properties(port, rcon, seed):
    return "\n".join([
        "server-ip=127.0.0.1", f"server-port={port}", "enable-rcon=true", f"rcon.port={rcon}",
        f"rcon.password={PASSWORD}", f"level-seed={seed}", "level-name=world",
        "level-type=minecraft\\:normal", "difficulty=normal", "online-mode=false",
        "white-list=false", "simulation-distance=6", "view-distance=7", "spawn-protection=0",
        "pause-when-empty-seconds=-1", "player-idle-timeout=0", "max-tick-time=-1",
        "max-players=200", "sync-chunk-writes=false", "motd=Closed spawn matrix", ""])


def start_server(args, work, side, port, rcon):
    d = os.path.join(work, side)
    os.makedirs(d)
    with open(os.path.join(d, "server.properties"), "w") as f:
        f.write(properties(port, rcon, args.seed))
    with open(os.path.join(d, "eula.txt"), "w") as f:
        f.write("eula=true\n")
    if side.startswith("vanilla"):
        shutil.copy(args.jar, os.path.join(d, "server.jar"))
        cmd = [args.java, f"-Xmx{args.vanilla_heap}", "-jar", "server.jar", "nogui"]
        env = None
    else:
        shutil.copy(args.soulshale, os.path.join(d, "soulshale"))
        cmd = ["./soulshale"]
        env = dict(os.environ, SOULSHALE_PROFILE=args.profile, SOULSHALE_EULA="true",
                   SOULSHALE_PLUGINS__ENABLED="false")
    log = open(os.path.join(d, "server.log"), "w")
    return subprocess.Popen(cmd, cwd=d, env=env, stdin=subprocess.DEVNULL, stdout=log,
                            stderr=subprocess.STDOUT)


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


def locate(r, case, origins, spots, separation):
    """The case's spot found by Vanilla from the first origin that keeps it apart."""
    dim = DIMS[case["dim"]]
    what = "biome" if case["kind"] == "biome" else "structure"
    # Cave biomes are searched from their depth, so that the bot stands in the caves.
    oy = -40 if case["target"] == "deep_dark" else (0 if case["target"] in CAVES else 64)
    for ox, oz in origins:
        out = r.cmd(f"execute in {dim} positioned {ox} {oy} {oz} run locate {what} "
                    f"minecraft:{case['target']}")
        m = LOCATED.search(out)
        if not m:
            return None, out
        x, z = int(m.group(1)), int(m.group(3))
        y = case.get("y") if m.group(2) == "~" else int(m.group(2))
        if case["kind"] == "structure" and case.get("y") is not None:
            y = case["y"]
        if all(s["dim"] != case["dim"] or math.hypot(s["x"] - x, s["z"] - z) >= separation
               for s in spots):
            return {"dim": case["dim"], "x": x, "y": y, "z": z}, out
    return None, "every origin found a spot too close to another case"


def origins_for(dim):
    if dim == "the_end":
        # Away from the main island (the dragon fight).
        return [(1500, 0), (0, 1500), (-1500, 0), (0, -1500), (1500, 1500), (-1500, -1500)]
    step = 1200 if dim == "the_nether" else 2500
    return [(0, 0), (step, 0), (0, step), (-step, 0), (0, -step), (step, step), (-step, step),
            (step, -step), (-step, -step), (2 * step, 0), (0, 2 * step)]


# --- Counting -------------------------------------------------------------------------------

def band(dim, y):
    lows = BANDS[dim]
    i = max(j for j, lo in enumerate(lows) if y >= lo or j == 0)
    hi = lows[i + 1] if i + 1 < len(lows) else None
    return f"{lows[i]}..{hi - 1}" if hi is not None else f"{lows[i]}.."


def packs(points):
    """Sizes of the groups of points linked within PACK_LINK blocks."""
    left, sizes = list(points), []
    while left:
        group = [left.pop()]
        i = 0
        while i < len(group):
            gx, _, gz = group[i]
            near = [p for p in left if math.hypot(p[0] - gx, p[2] - gz) <= PACK_LINK]
            for p in near:
                left.remove(p)
            group.extend(near)
            i += 1
        sizes.append(len(group))
    return sizes


class Side:
    """One server of the pair: its RCON, bots, spots and counts."""

    def __init__(self, name, rcon, bots, seed, cats):
        self.name, self.r, self.bots, self.seed, self.cats = name, rcon, bots, seed, cats
        self.window_log = []  # per batch, phase and window: counts per category and distance
        self.settle = []     # per batch: mobs per category while waiting for generation
        self.counts = {}   # (case, phase, type, band) -> list of per-window counts
        self.packs = {}    # (case, phase, type) -> group sizes
        self.ticks = {}    # phase -> game ticks counted
        self.windows = {}  # phase -> windows
        self.stray = {}    # type -> mobs far from every bot

    def gametime(self):
        m = re.search(r"(\d+)", self.r.cmd("time query gametime"))
        return int(m.group(1)) if m else 0

    def bot_positions(self):
        out = {}
        for m in PLAYER_POS.finditer(self.r.cmd("execute as @a run data get entity @s Pos")):
            out[m.group(1)] = (float(m.group(2)), float(m.group(3)), float(m.group(4)))
        return out

    def mobs(self, dim, t):
        # Living ones only: a mob killed in a chunk that does not tick stays in the world.
        out = self.r.cmd(f"execute in {DIMS[dim]} as @e[type=minecraft:{t},"
                         "nbt=!{Health:0.0f}] run data get entity @s Pos")
        return [(float(a), float(b), float(c)) for a, b, c in POS.findall(out)]

    def census(self, cases, types, phase, radius=None, kill=True, log=None):
        """Counts (and kills) every natural mob of each dimension, assigned to the nearest bot;
        `log` gets the counts per spawn category and distance from the bot."""
        here = self.bot_positions()
        found = {}
        for dim, ts in types.items():
            in_dim = [(c, here.get(b)) for c, b in zip(cases, self.bots)
                      if c["dim"] == dim and here.get(b)]
            for t in ts:
                pts = self.mobs(dim, t)
                if pts and kill:
                    self.r.cmd(f"execute in {DIMS[dim]} run kill @e[type=minecraft:{t}]")
                for p in pts:
                    best = min(in_dim, key=lambda cb: math.hypot(cb[1][0] - p[0], cb[1][2] - p[2]),
                               default=None)
                    dist = math.hypot(best[1][0] - p[0], best[1][2] - p[2]) if best else 1e9
                    if dist > (radius or 160):
                        if radius is None:
                            self.stray[t] = self.stray.get(t, 0) + 1
                        continue
                    if log is not None:
                        cat = self.cats.get(t, "other")
                        log["counts"][cat] = log["counts"].get(cat, 0) + 1
                        bins = log["dist"].setdefault(cat, {})
                        b = [n for lo, n in DIST_BINS if dist >= lo][-1]
                        bins[b] = bins.get(b, 0) + 1
                    name = t
                    if t == "slime" and p[1] < 40 and dim == "overworld" and slime_chunk(
                            self.seed, math.floor(p[0]) >> 4, math.floor(p[2]) >> 4):
                        name = "slime@slime_chunk"
                    found.setdefault((best[0]["name"], name, band(dim, p[1])), []).append(p)
        return found

    def add(self, phase, found, window_keys):
        for (case, t, b), pts in found.items():
            window_keys.add((case, phase, t, b))
            self.counts.setdefault((case, phase, t, b), []).append(len(pts))
        per_type = {}
        for (case, t, _), pts in found.items():
            per_type.setdefault((case, phase, t), []).extend(pts)
        for k, pts in per_type.items():
            self.packs.setdefault(k, []).extend(packs(pts))


def surface(case):
    """Whether the bot stands on top of the column (Overworld surface cases and the End)."""
    return case["dim"] == "the_end" or (case["dim"] == "overworld" and not case["cave"])


def settle(sides, cases, spots, deadline):
    """Bots in creative at their spots, chunks loaded, surface bots on top."""
    for s in sides:
        # Chunk generation places its animals only while spawn_mobs is on; by day natural
        # spawning adds few of them (creatures every 400 ticks, up to their cap).
        for c in ["tick unfreeze", "weather clear 1000000", "gamerule advance_time false",
                  "gamerule advance_weather false", "gamerule spawn_mobs true",
                  "gamerule mob_drops false", "gamerule spawn_phantoms false",
                  "gamerule spawn_patrols false", "gamerule spawn_wandering_traders false",
                  "time set 6000"]:
            s.log.append((c, s.r.cmd(c)))
        for c, b in zip(cases, s.bots):
            p = spots[c["name"]]
            y = 200 if surface(c) else p["y"]
            s.r.cmd(f"gamemode creative {b}")
            s.r.cmd(f"execute in {DIMS[c['dim']]} run tp {b} {p['x']} {y} {p['z']}")
    for s in sides:
        for c in cases:
            p = spots[c["name"]]
            corners = [(p["x"] + dx, p["z"] + dz) for dx in (-64, 64) for dz in (-64, 64)]
            while not all("passed" in s.r.cmd(f"execute in {DIMS[c['dim']]} if loaded {x} 0 {z}")
                          for x, z in corners):
                if time.time() > deadline:
                    raise RuntimeError(f"{s.name}: chunks around {c['name']} did not load")
                time.sleep(3)
    for s in sides:
        for c, b in zip(cases, s.bots):
            p = spots[c["name"]]
            if surface(c):
                s.r.cmd(f"execute in {DIMS[c['dim']]} positioned {p['x']} 0 {p['z']} "
                        f"positioned over motion_blocking run tp {b} ~ ~ ~")


def await_generation(sides, cases, types, batch):
    """Ticks frozen (no spawning), polls the mobs near the bots until none appeared for
    SETTLE_QUIET seconds on both sides: what chunks still being generated bring."""
    polls = {s.name: [] for s in sides}
    start = time.time()
    while True:
        for s in sides:
            log = {"counts": {}, "dist": {}}
            s.census(cases, types, "settle", radius=160, kill=False, log=log)
            polls[s.name].append([round(time.time() - start), sum(log["counts"].values()),
                                  log["counts"]])
        quiet = all(len(p) * SETTLE_POLL > SETTLE_QUIET
                    and all(q[1] == p[-1][1] for q in p[-1 - SETTLE_QUIET // SETTLE_POLL:])
                    for p in polls.values())
        if quiet or time.time() - start > SETTLE_MAX:
            break
        time.sleep(SETTLE_POLL)
    for s in sides:
        p = polls[s.name]
        late = {c: n - p[0][2].get(c, 0) for c, n in p[-1][2].items() if n != p[0][2].get(c, 0)}
        s.settle.append({"batch": batch, "quiet": quiet, "seconds": p[-1][0], "first": p[0][2],
                         "last": p[-1][2], "late": late, "polls": [q[:2] for q in p]})


def at_spot(side, cases, spots):
    """The cases whose bot left its spot (fell into the void, died, was moved)."""
    off = []
    for c, b in zip(cases, side.bots):
        p = spots[c["name"]]
        q = (f"execute in {DIMS[c['dim']]} if entity @a[name={b},x={p['x'] - 48},y=-128,"
             f"z={p['z'] - 48},dx=96,dy=512,dz=96]")
        if "passed" not in side.r.cmd(q):
            off.append(c["name"])
    return off


def run_phase(sides, cases, types, phase, daytime, args):
    """--windows windows of exactly --window-ticks game ticks on both sides (`/tick step`, so a
    slower server counts over as many ticks as a faster one); after each, count and kill."""
    keys = set()
    for s in sides:
        s.r.cmd("tick freeze")
        s.r.cmd(f"time set {daytime}")
        log = {"batch": args.batch_index, "phase": phase, "window": 0, "from": None, "to": None,
               "spawn_tick": None, "counts": {}, "dist": {}}
        s.census(cases, types, phase, log=log)  # clears the mobs of before
        s.window_log.append(log)
        s.windows[phase] = args.windows
    for w in range(1, args.windows + 1):
        marks = [s.gametime() for s in sides]
        for s in sides:
            s.r.cmd(f"tick step {args.window_ticks}")
        for s, mark in zip(sides, marks):
            deadline = time.time() + 600
            while s.gametime() < mark + args.window_ticks:
                if time.time() > deadline:
                    raise RuntimeError(f"{s.name}: tick step did not finish")
                time.sleep(0.5)
        for s, mark in zip(sides, marks):
            now = s.gametime()
            s.ticks[phase] = s.ticks.get(phase, 0) + now - mark
            log = {"batch": args.batch_index, "phase": phase, "window": w, "from": mark,
                   "to": now, "spawn_tick": now // 400 > mark // 400, "counts": {}, "dist": {}}
            s.add(phase, s.census(cases, types, phase, log=log), keys)
            s.window_log.append(log)
    # Windows without a mob of a key count as zero.
    for s in sides:
        for k in keys:
            got = s.counts.setdefault(k, [])
            got.extend([0] * (args.windows - len(got)))


def run_batch(sides, cases, spots, args):
    for s in sides:
        s.bots = [f"Sm_{i + 1}" for i in range(len(cases))]
    settle(sides, cases, spots, time.time() + 900)
    time.sleep(20)
    for s in sides:
        s.r.cmd("tick freeze")
    await_generation(sides, cases, types_by_dim(cases), args.batch_index)
    # Same biome at each spot on both sides (the world generation underneath the cases).
    for c in cases:
        p = spots[c["name"]]
        if c["kind"] == "biome":
            q = (f"execute in {DIMS[c['dim']]} if biome {p['x']} {p['y']} {p['z']} "
                 f"minecraft:{c['target']}")
            c["biome_check"] = {s.name: s.r.cmd(q) for s in sides}
    gen_keys = set()
    for s in sides:
        s.r.cmd("tick freeze")
        s.windows["gen"] = 1
        s.add("gen", s.census(cases, types_by_dim(cases, {"creature"}), "gen",
                              radius=GEN_RADIUS, kill=False), gen_keys)
    for s in sides:
        for k in gen_keys:
            s.counts.setdefault(k, [0])
    types = types_by_dim(cases)
    for phase, daytime in PHASES:
        run_phase(sides, cases, types, phase, daytime, args)
    for s in sides:
        for name in at_spot(s, cases, spots):
            s.off.append(name)


def run(args, work, cases, spots):
    # --control puts a second Vanilla server in Soulshale's place: the noise of the comparison.
    first = "vanilla-control" if args.control else f"soulshale-{args.profile}"
    sides_spec = [(first, args.port, args.port + 1),
                  ("vanilla", args.port + 2, args.port + 3)]
    procs = []
    try:
        for side, port, rcon in sides_spec:
            procs.append(start_server(args, work, side, port, rcon))
        deadline = time.time() + 600
        rcons = [connect(side, rcon, p, deadline) for (side, _, rcon), p in zip(sides_spec, procs)]
        vanilla = rcons[1]
        # Vanilla locates every case; Soulshale must have the same biome there.
        located = []
        for c in sorted(cases, key=lambda c: (c["kind"] != "structure", not c["cave"])):
            spot, out = locate(vanilla, c, origins_for(c["dim"]), located, args.separation)
            if spot is None:
                c["skipped"] = out.strip()[:200]
                continue
            spots[c["name"]] = spot
            located.append(spot)
        skipped = [c for c in cases if c["name"] not in spots]
        cases[:] = [c for c in cases if c["name"] in spots]
        size = min(args.batch, len(cases))
        names = [f"Sm_{i + 1}" for i in range(size)]
        for (side, port, _), _r in zip(sides_spec, rcons):
            log = open(os.path.join(work, f"{side}-bots.log"), "w")
            procs.append(subprocess.Popen(
                [args.soulbot, "run", "--server", f"127.0.0.1:{port}", "--name", "Sm",
                 "--count", str(size), "--stagger-ms", "300", "--goal", "idle",
                 "--no-reflexes", "--no-humanlike", "--view-distance", "7", "--quiet"],
                stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT))
        sides = [Side(side, r, names, int(args.seed), args.categories)
                 for (side, _, _), r in zip(sides_spec, rcons)]
        for s in sides:
            s.log, s.off = [], []
            while not set(names) <= set(re.findall(r"\w+", s.r.cmd("list"))):
                if time.time() > deadline:
                    raise RuntimeError(f"{s.name}: the bots did not join")
                time.sleep(3)
        for i in range(0, len(cases), size):
            args.batch_index = i // size
            run_batch(sides, cases[i:i + size], spots, args)
        cases.extend(skipped)
        return sides
    finally:
        for p in procs:
            p.terminate()
        for p in procs:
            try:
                p.wait(timeout=60)
            except subprocess.TimeoutExpired:
                p.kill()


# --- Verdict --------------------------------------------------------------------------------

def compare(a, b, ta, tb, z_limit, ratio_limit):
    """z and rate ratio of counts a (ta ticks) and b (tb ticks); windows give the dispersion."""
    sa, sb = sum(a), sum(b)
    n = sa + sb
    if n == 0:
        return 0.0, 1.0, False
    p = ta / (ta + tb) if ta + tb else 0.5
    disp = 1.0
    for xs in (a, b):
        if len(xs) > 1 and sum(xs):
            mean = sum(xs) / len(xs)
            var = sum((x - mean) ** 2 for x in xs) / (len(xs) - 1)
            disp = max(disp, var / mean)
    if len(a) <= 1:
        disp = max(disp, 4.0)  # one census (gen): packs of up to 4
    z = (sa - n * p) / math.sqrt(disp * n * p * (1 - p)) if 0 < p < 1 else 0.0
    ra = (sa + 0.5) / max(ta, 1)
    rb = (sb + 0.5) / max(tb, 1)
    ratio = ra / rb
    return z, ratio, abs(z) >= z_limit and max(ratio, 1 / ratio) >= ratio_limit


def load_known(path):
    if not path or not os.path.exists(path):
        return []
    with open(path, "rb") as f:
        return tomllib.load(f).get("known", [])


def known_for(known, case, phase, t):
    for k in known:
        if (k.get("case", "*") in ("*", case) and k.get("phase", "*") in ("*", phase)
                and k.get("type", "*") in ("*", t)):
            return k
    return None


def across_cases(rows, ss, va, args):
    """Per phase, type and height band, the sum over all cases: z of the paired differences
    of the cases (each case is one sample, so a spot that flips between cap and none weighs
    as one), off by more than --all-ratio after the ticks."""
    by = {}
    for r in rows:
        by.setdefault((r["phase"], r["type"], r["band"]), []).append(r)
        # And per spawn category (all its types of a case as one count).
        cat = args.categories.get(r["type"].split("@")[0])
        if cat and r["band"] == "all":
            by.setdefault((r["phase"], f"{cat}*", "all"), {})
    for (phase, t, b), rs in list(by.items()):
        if t.endswith("*"):
            per_case = {}
            for r in rows:
                if (r["phase"] == phase and r["band"] == "all"
                        and args.categories.get(r["type"].split("@")[0]) == t[:-1]):
                    agg = per_case.setdefault(r["case"], {"soulshale": 0, "vanilla": 0})
                    agg["soulshale"] += r["soulshale"]
                    agg["vanilla"] += r["vanilla"]
            by[(phase, t, b)] = list(per_case.values())
    out = []
    for (phase, t, b), rs in sorted(by.items()):
        sa, sv = sum(r["soulshale"] for r in rs), sum(r["vanilla"] for r in rs)
        ta, tb = (1, 1) if phase == "gen" else (ss.ticks.get(phase, 1), va.ticks.get(phase, 1))
        diffs = [r["soulshale"] - r["vanilla"] * ta / max(tb, 1) for r in rs]
        q = math.sqrt(sum(d * d for d in diffs))
        z = sum(diffs) / q if q else 0.0
        ratio = ((sa + 0.5) / max(ta, 1)) / ((sv + 0.5) / max(tb, 1))
        out.append({"case": ALL, "phase": phase, "type": t, "band": b, "soulshale": sa,
                    "vanilla": sv, "z": round(z, 2), "ratio": round(ratio, 3),
                    "differs": abs(z) >= args.all_z and max(ratio, 1 / ratio) >= args.all_ratio})
    return out


def verdict(sides, args, known):
    ss, va = sides
    rows = []
    totals = {}
    lost = set(ss.off) | set(va.off)
    for k in sorted(set(ss.counts) | set(va.counts)):
        case, phase, t, b = k
        if case in lost:
            continue
        for key in ((case, phase, t, b), (case, phase, t, "all")):
            agg = totals.setdefault(key, [[], []])
            for i, side in enumerate((ss, va)):
                xs = side.counts.get(k, [])
                cur = agg[i]
                cur.extend([0] * (len(xs) - len(cur)))
                for j, x in enumerate(xs):
                    cur[j] += x
    for (case, phase, t, b), (a, v) in sorted(totals.items()):
        ta = ss.ticks.get(phase, 1) if phase != "gen" else 1
        tb = va.ticks.get(phase, 1) if phase != "gen" else 1
        z, ratio, differs = compare(a, v, ta, tb, args.z, args.ratio)
        row = {"case": case, "phase": phase, "type": t, "band": b, "soulshale": sum(a),
               "vanilla": sum(v), "z": round(z, 2), "ratio": round(ratio, 3),
               "differs": differs and t not in NOISY}
        rows.append(row)
    rows += across_cases(rows, ss, va, args)
    for row in rows:
        if row["differs"]:
            k = known_for(known, row["case"], row["phase"], row["type"])
            row["known"] = k.get("cause") if k else None
    pack_rows = []
    for key in sorted(set(ss.packs) | set(va.packs)):
        a, v = ss.packs.get(key, []), va.packs.get(key, [])
        if len(a) >= 10 and len(v) >= 10:
            ma, mv = sum(a) / len(a), sum(v) / len(v)
            sd = math.sqrt(sum((x - ma) ** 2 for x in a) / (len(a) - 1) / len(a)
                           + sum((x - mv) ** 2 for x in v) / (len(v) - 1) / len(v)) or 1e-9
            t_val = (ma - mv) / sd
            differs = abs(t_val) >= args.z and max(ma, mv) / min(ma, mv) >= 1.3
            row = {"case": key[0], "phase": key[1], "type": key[2], "soulshale": round(ma, 2),
                   "vanilla": round(mv, 2), "groups": [len(a), len(v)], "t": round(t_val, 2),
                   "differs": differs}
            if differs:
                k = known_for(known, key[0], key[1], key[2])
                row["known"] = k.get("cause") if k else None
            pack_rows.append(row)
    return rows, pack_rows


def biome_mismatch(case):
    got = ["passed" in v for v in case.get("biome_check", {}).values()]
    return len(set(got)) > 1


def report(cases, spots, sides, rows, pack_rows, args, elapsed):
    ss, va = sides
    found = [r for r in rows if r["differs"] and not r.get("known")]
    known = [r for r in rows if r["differs"] and r.get("known")]
    pfound = [r for r in pack_rows if r["differs"] and not r.get("known")]
    biome = [c for c in cases if biome_mismatch(c)]
    lines = [f"# Natural spawning against Vanilla (spawn matrix, profile {args.profile})", "",
             f"Seed {args.seed}, {len(cases)} cases (one idle creative bot each, "
             f">= {args.separation} blocks apart), phases gen + {', '.join(p for p, _ in PHASES)} "
             f"of {args.windows} x {args.window_ticks} ticks, batches of {args.batch}, "
             f"|z| >= {args.z} and rate "
             f"ratio >= {args.ratio} per case ({', '.join(sorted(NOISY))} only summed); "
             f"summed over all cases |z| >= {args.all_z} and ratio >= {args.all_ratio}. Run time {elapsed / 60:.0f} min. Ticks counted: "
             + ", ".join(f"{p} {ss.ticks.get(p, 0)}/{va.ticks.get(p, 0)}" for p, _ in PHASES)
             + " (Soulshale/Vanilla).", ""]
    lines += [f"**{len(found)} findings, {len(pfound)} pack findings, {len(biome)} biome "
              f"mismatches, {len(known)} known.**", ""]
    if found or known:
        lines += ["| case | phase | type | height | Soulshale | Vanilla | z | rate ratio | known |",
                  "|---|---|---|---|---|---|---|---|---|"]
        for r in found + known:
            lines.append(f"| {r['case']} | {r['phase']} | {r['type']} | {r['band']} | "
                         f"{r['soulshale']} | {r['vanilla']} | {r['z']} | {r['ratio']} | "
                         f"{r.get('known') or ''} |")
        lines.append("")
    if pfound:
        lines += ["| case | phase | type | mean pack S | mean pack V | groups | t |",
                  "|---|---|---|---|---|---|---|"]
        for r in pfound:
            lines.append(f"| {r['case']} | {r['phase']} | {r['type']} | {r['soulshale']} | "
                         f"{r['vanilla']} | {r['groups']} | {r['t']} |")
        lines.append("")
    for c in biome:
        lines.append(f"- biome mismatch at {c['name']} {spots[c['name']]}: {c['biome_check']}")
    lines += ["", "## Cases", "", "| case | dimension | spot | biomes | Soulshale / Vanilla mobs "
              "(all phases) |", "|---|---|---|---|---|"]
    for c in cases:
        if c["name"] not in spots:
            lines.append(f"| {c['name']} | {c['dim']} | NOT LOCATED: {c.get('skipped', '')} | "
                         f"{' '.join(c['group']) or c['kind']} | |")
            continue
        p = spots[c["name"]]
        a = sum(r["soulshale"] for r in rows if r["case"] == c["name"] and r["band"] == "all"
                and r["phase"] != "gen")
        v = sum(r["vanilla"] for r in rows if r["case"] == c["name"] and r["band"] == "all"
                and r["phase"] != "gen")
        lines.append(f"| {c['name']} | {c['dim']} | {p['x']} {p['y']} {p['z']} | "
                     f"{' '.join(c['group']) or c['kind']} | {a} / {v} |")
    for s in sides:
        if s.off:
            lines += ["", f"NOT COMPARED, bot off its spot on {s.name}: {', '.join(s.off)}"]
    if ss.stray or va.stray:
        lines += ["", f"Mobs far from every bot: Soulshale {ss.stray}, Vanilla {va.stray}"]
    return "\n".join(lines + window_report(ss, va, args)) + "\n"


def window_report(ss, va, args):
    """Per phase and spawn category: what the kill at the phase start cleared, the counts of the
    windows with and without a tick of creature spawning, and each window summed over batches."""
    lines = ["", "## Per window", "",
             "Ticks frozen before the gen count, mobs that still appeared near the bots (chunks "
             "still being generated): "
             + "; ".join(f"{s.name} {sum_late(s)} in {[x['seconds'] for x in s.settle]} s"
                         + ("" if all(x["quiet"] for x in s.settle) else " (NOT settled)")
                         for s in (ss, va)), "",
             "Soulshale / Vanilla. Start: cleared by the kill at the phase start. Spawn tick: "
             "windows holding a tick with game time % 400 == 0 (creature spawning).", "",
             "| phase | category | start | spawn tick | other windows | windows 1.."
             f"{args.windows} |", "|---|---|---|---|---|---|"]
    table = {}
    for i, s in enumerate((ss, va)):
        for w in s.window_log:
            for cat, n in w["counts"].items():
                t = table.setdefault((w["phase"], cat), {"start": [0, 0], "tick": [0, 0],
                                                         "other": [0, 0], "by": {}})
                key = "start" if w["window"] == 0 else "tick" if w["spawn_tick"] else "other"
                t[key][i] += n
                if w["window"]:
                    t["by"].setdefault(w["window"], [0, 0])[i] += n
    order = {p: i for i, (p, _) in enumerate(PHASES)}
    for (phase, cat), t in sorted(table.items(), key=lambda kv: (order[kv[0][0]], kv[0][1])):
        by = " ".join(f"{a}/{b}" for a, b in (t["by"].get(w, [0, 0])
                                              for w in range(1, args.windows + 1)))
        lines.append(f"| {phase} | {cat} | {t['start'][0]}/{t['start'][1]} | "
                     f"{t['tick'][0]}/{t['tick'][1]} | {t['other'][0]}/{t['other'][1]} | {by} |")
    return lines


def sum_late(side):
    out = {}
    for x in side.settle:
        for c, n in x["late"].items():
            out[c] = out.get(c, 0) + n
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--soulshale", default="")
    ap.add_argument("--jar", required=True)
    ap.add_argument("--soulbot", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--java", default="java")
    ap.add_argument("--vanilla-heap", default="4G")
    ap.add_argument("--port", type=int, default=30797)
    ap.add_argument("--profile", default="vanilla")
    ap.add_argument("--seed", default="20261218")
    ap.add_argument("--windows", type=int, default=12)
    ap.add_argument("--window-ticks", type=int, default=100)
    ap.add_argument("--batch", type=int, default=14)
    ap.add_argument("--separation", type=int, default=320)
    ap.add_argument("--z", type=float, default=5.0)
    ap.add_argument("--ratio", type=float, default=1.5)
    ap.add_argument("--all-z", type=float, default=3.5)
    ap.add_argument("--all-ratio", type=float, default=1.2)
    ap.add_argument("--only", default="")
    ap.add_argument("--control", action="store_true",
                    help="compare Vanilla with Vanilla (calibrates --z and --ratio)")
    ap.add_argument("--known", default=os.path.join(os.path.dirname(os.path.abspath(__file__)),
                                                    "spawn_known.toml"))
    args = ap.parse_args()
    if not args.soulshale and not args.control:
        ap.error("--soulshale is required unless --control")
    start = time.time()
    biomes, dims, overrides = vanilla_data(args.jar)
    cases = cases_from(biomes, dims, overrides)
    if args.only:
        cases = [c for c in cases if c["name"] in args.only.split(",")]
    work = os.path.join(args.out, "spawn-matrix")
    shutil.rmtree(work, ignore_errors=True)
    os.makedirs(work)
    spots = {}
    args.categories = {t: cat for c in cases for cat, ts in c["spawns"].items() for t in ts}
    try:
        sides = run(args, work, cases, spots)
    except (OSError, RuntimeError) as e:
        print(f"spawn matrix failed: {e}", file=sys.stderr)
        return 2
    rows, pack_rows = verdict(sides, args, load_known(args.known))
    md = report(cases, spots, sides, rows, pack_rows, args, time.time() - start)
    with open(os.path.join(args.out, "matrix.json"), "w") as f:
        json.dump({"cases": cases, "spots": spots, "rows": rows, "packs": pack_rows,
                   "ticks": {s.name: s.ticks for s in sides},
                   "stray": {s.name: s.stray for s in sides},
                   "windows": {s.name: s.window_log for s in sides},
                   "settle": {s.name: s.settle for s in sides},
                   "off": {s.name: s.off for s in sides},
                   "setup": {s.name: s.log for s in sides}}, f, indent=1)
    with open(os.path.join(args.out, "matrix.md"), "w") as f:
        f.write(md)
    print(md)
    shutil.rmtree(work, ignore_errors=True)
    bad = any(r["differs"] and not r.get("known") for r in rows + pack_rows)
    mismatch = any(biome_mismatch(c) for c in cases)
    lost = any(c["name"] not in spots for c in cases) or any(s.off for s in sides)
    return 2 if lost else 1 if bad or mismatch else 0


if __name__ == "__main__":
    sys.exit(main())
