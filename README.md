# soulshale-bots

Seeded test bots for Minecraft Java Edition servers, written in Rust. A bot is a real client: it
joins a server (offline mode), keeps a model of the world from the server's packets, moves with
Vanilla's movement physics, finds paths (digging and building on the way), plans towards goals
such as *get an iron ingot* and keeps itself alive. Every decision comes from the bot's seed and
the server's ticks, so the same bot can be run against two servers and the first tick where they
behave differently is reported.

Bots are controlled from the command line, over a JSON API (TCP or HTTP) or as an MCP server,
so an AI assistant can spawn bots, give them goals, read their chat and look through their eyes.

Targets the newest Minecraft Java version (currently 26.4). Licence: Apache 2.0.

## Quick start

```sh
cargo build --release
# A server in offline mode on localhost:25565, then:
target/release/soulbot run --name Steve --goal obtain:iron_ingot:1 --exit-when-done
```

The first build reads recipes, tags, loot tables and the English language file from the Vanilla
server jar and generates the block, item and entity tables with Mojang's data generator. The jar
(and, when no JDK 25 is installed, a pinned JDK) is downloaded once and cached; nothing of
Mojang's data is part of this repository. Set `SOULBOT_SERVER_JAR` to use a jar you have.

The server must run with `online-mode=false` (bots have no Mojang accounts). Since 26.3 the
whitelist is on by default: set `white-list=false` or whitelist the bot names.

## Goals

A goal is what a bot works on until it is done. On the command line it has a short form
(`type:arg:count`); everywhere else it is JSON.

| Goal | Example | What the bot does |
|---|---|---|
| `obtain` | `obtain:iron_ingot:3`, `{"type":"obtain","item":"bread","count":5}` | Plans backwards from the item through Vanilla's recipes and loot tables: mines the sources with the right tool (crafting the tool first), crafts at a crafting table, smelts in a furnace with fuel, hunts animals for drops, explores or strip-mines when nothing is in sight. |
| `mine` | `mine:oak_log:10` | Mines blocks of a kind. |
| `goto` | `goto:100,64,-20` | Walks there, digging and building as needed. |
| `follow` | `follow:Alex` | Keeps close to a player. |
| `career` | `career` | The default of `soulbot run`: gears up like a player (stone tools, then iron tools, a shield, full iron armour worn, torches, food, a bed), then works through a weighted catalogue of goals whose prerequisites hold: travelling far, mining coal, iron and diamonds, hunting, farming, a shelter, trading, breeding, fishing, an enchanting table and enchanting, preparing for and entering the Nether (only with iron gear, food and a lit portal in sight), crafting useful things, putting bulk blocks into a chest when the inventory is full. Seeded by the bot's seed (the same seed makes the same choices); about one bot in five starts with another goal than gear. Progress survives restarts; `status` shows the plan (`plan`: the step, the observed facts it was chosen on, what is done or failed). Any explicit goal replaces it. |
| `gear` | `gear:iron` | Gears up to a tier (`stone`, `iron`, `diamond`); a better tier of a piece counts. |
| `armour` | `armour`, `{"type":"armour","material":"leather","pieces":1}` | Makes or finds a set of armour and wears it, chestplate first; a weapon first when it has none. The material is what is at hand: leather when it carries enough or cows are in sight, else iron; when that does not work out, the other one (`material` chooses). `pieces` only the next pieces not owned yet: the ones the carried material makes, else the cheapest. Any goal puts on better armour and a shield the bot picks up or makes on the way. |
| `unstuck` | `unstuck` | Gets out of a hole, pit or enclosed space (a staircase or pillar up, then a few steps away). |
| `travel` | `travel:600` | Travels that many blocks from where it starts along one heading (`heading` in degrees, default seeded), turning aside where blocked. |
| `explore` | `explore` | Explores on and on along a seeded heading that drifts slowly: new chunks and biomes instead of circles. |
| `kill` | `kill:zombie:3` | Hunts entities of a type. |
| `farm` | `{"type":"farm","radius":16}` | Harvests ripe crops and replants them. |
| `build` | `build:wall:cobblestone:4` | Builds a pillar, wall, floor or small hut. |
| `trade` | `trade:emerald:2` | Finds a villager, opens its trades, pays and buys (skips sold-out offers). |
| `breed` | `breed:cow` | Breeds two animals until a young one comes: the given kind, else one whose food is carried or the one with the most animals around; gets their food (the `<animal>_food` tag) first and walks back to the herd. |
| `nether` | `nether` | A trip to the Nether: `{bring}` first at home for a while (e.g. a bow and arrows against blazes), through a lit portal nearby, else gets flint and steel and ten obsidian (mines loose obsidian, or casts it with a diamond pickaxe and two buckets: lava into a hole, water over it), builds the frame (pillaring up in front of it for the top) and lights it; wears a golden piece over there when it carries one (piglins); `{task}` over there (`more` on an `obtain` counts from what is carried), then home through the same portal. |
| `fortress` | `{"type":"fortress","item":"blaze_rod","count":2}` | In the Nether: travels in one heading until fortress bricks are in view (turning away from bastions), then waits for blazes close to the blaze spawner with it in view (farther off within its range when that place cannot be reached) and fights them for their rods (`blaze_rod`) or walks the fortress to its nether wart (`nether_wart`); wart close by is picked on the way. Used as the `task` of a `nether` trip. |
| `barter` | `{"type":"barter","count":2}` | In the Nether: barters with piglins: a golden armour piece first (boots from four ingots), gold ingots carried or made from nether gold ore that no piglin near the bot or the ore sees mined, one ingot handed to an adult piglin, its loot picked up; a barter counts only when items that appeared next to the piglin after it took the gold are in the inventory. |
| `stronghold` | `{"type":"stronghold","eyes":3}` | In the Overworld: eyes of ender (made first when possible), one thrown into the open sky, a second one some 40 blocks to the side, travels to where the two lines cross, throws again there (also swimming); where an eye sinks it digs down (under the sea it dives, digs a short shaft into the sea floor and closes it above its head so the water drains) until the stronghold's walls or End portal frames are in view and walks into the portal room (done there, with the frames and eyes seen). Dropped eyes are picked up again. |
| `fish` | `fish:3` | Casts and reels in when the bobber dips. |
| `enchant` | `enchant:iron_pickaxe` | Enchants at a table with lapis lazuli. |
| `store` / `take` | `take:coal:8` | Puts items into or takes them from the nearest chest or barrel. |
| `sleep`, `portal` | `sleep` | Sleeps in a bed (placing one it carries); walks into a portal. |
| `chat` | `chat`, `{"type":"chat","goal":{…}}` | `"end": true` ends it with its goal. Obeys chat: `<botname|bots> follow me`, `come here`, `stop`, `continue`, `get <item> [n]`, `craft <item> [n]`, `give me <item|all> [n]`, `mine <block> [n]`, `goto x y z`, `help`. The bot answers what it does or why it can't. With `goal`, works on that goal while no command runs; when a command ends, fails or is stopped (`continue`), the bot goes back to that goal where it left off. A failing command never ends the bot. `follow`/`come` find far players by the locator bar and keep up with flying, swimming and teleporting players. |
| `sequence` | `{"type":"sequence","goals":[…]}` | Goals one after another. |
| `idle` | `idle` | Nothing; reflexes still run. |

Whatever the goal, **reflexes** come first. Each can be switched on and off on its own, at
spawn (`--reflexes`, `reflexes` of `spawn_bot`) and while the bot runs (`set_reflexes`);
`status` shows which are on.

| Reflex | What it does |
|---|---|
| `respawn` | Respawns after death. |
| `lava` | Gets out of lava. |
| `seal` | Water pours into its tunnel or cave: places its cheapest spare block into the source (or the hole it pours through) instead of working on against the current. Not in open water. |
| `air` | Swims up for air. |
| `creeper` | Runs from hissing creepers (and from any creeper when it will not fight it). |
| `shelter` | When a fight is clearly lost and there is no cover or dead end to hide in (also rather than running: mobs that keep following catch up at the first wall): only when the hole is closed before the nearest melee mob gets there, digs three blocks down, closes the hole above with its cheapest block, eats while it waits and climbs out when nothing threatens within 24 blocks for five seconds (still weak: nothing within 32) or day comes. Never just because it is night. |
| `flee` | Runs from mobs it can outrun when low on health, until healed; fights back when cornered. |
| `retreat` | Gets out of a fight it judges it cannot win, only where there is somewhere to go: cover when only shooters are around, a narrow dead end where one mob reaches at a time, or open ground far enough to get out of the mobs' follow range (not when armoured with a shield); back to fighting or work once the fight can be won with the mobs right at it (healed, fewer mobs) or the mobs are gone. |
| `fight` | Fights hostile mobs, angry neutral ones and whatever hurt it (see [Combat](#combat)). |
| `eat` | Eats when hungry. |
| `sleep` | Sleeps at night when a bed is near. |
| `torch` | Places torches in dark tunnels, and at night around itself when it has 8 or more. |
| `pickup` | Picks up drops nearby. |

A switch spec is `true`/`false` (all), names that are on (`respawn,eat` or `["respawn","eat"]`),
or changes (`-fight,-flee`, `all,-fight`, `{"fight": false}`). `--no-reflexes` turns them all off.

**Humanlike** (on by default): to someone watching, a bot moves like a player. The head turns
like a hand on a mouse (speeding up and slowing down, big turns a little short with a small
correction), looks first and clicks then (digging, placing, hitting a moment after the
cooldown), looks a little down or at the ground ahead while walking with a glance aside now and
then, and glances at players, mobs and sounds nearby when idle; the movement keys it sends match
where its head looks; the arm swings while digging; straight sprints become sprint-jumps; the
bot crouches when it places blocks at an edge, rests between steps (mostly briefly, sometimes
longer) and answers in chat after a short typing delay. The numbers come from anonymous
statistics of real players in survival. The head only changes what others see: the body moves
where the brain steers it. Everything comes from the seed. `--no-humanlike`,
`humanlike: false` at spawn or `set_humanlike` turn it off; compare runs always run without it.

`soulbot goals` lists the goal types with their parameters.

## Command line

```sh
soulbot run      --server host:port --name Bot --count 50 --goal explore --seed 7 \
                 [--record run.jsonl] [--tcp 127.0.0.1:7070] [--http 127.0.0.1:7071] \
                 [--exit-when-done] [--memory-every 30] [--quiet] \
                 [--reflexes -fight,-flee | --no-reflexes] [--no-humanlike] \
                 [--state-dir DIR]   # keep goal progress across restarts (DIR/<name>.json)
soulbot serve    --server host:port [--tcp 127.0.0.1:7070] [--http 127.0.0.1:7071]
soulbot mcp      --server host:port [--http 127.0.0.1:7071]
soulbot ctl      status bot=Bot             # call a running `serve`
soulbot ctl      set_goal bot=Bot goal=obtain:bread:3
soulbot ctl      logs                       # stream chat, goal changes and notes
soulbot ctl      break_block bot=Bot x=10 y=64 z=-3   # any method of the API
soulbot compare  --a host:25565 --b host:25566 --goal obtain:iron_ingot:1 --ticks 2400
soulbot diff     a.jsonl b.jsonl
soulbot arena    --server host:port --runs 3      # fight test, see Combat
soulbot tasks    --server host:port --name Bot --out DIR [--label soulshale] [--verbose]  # task rotation
soulbot tasks-report DIR... [--hours 24] [--out REPORTS]
soulbot goals
```

`--count N` names the bots `Bot_1 … Bot_N` with seeds `seed+0 … seed+N-1` and spreads their
logins (`--stagger-ms`).

## Control API and MCP

Every operation is a method with JSON parameters, the same over every transport:

| Method / tool | Parameters | Result |
|---|---|---|
| `spawn_bot` | `name`, `count?`, `seed?`, `goal?`, `host?`, `port?`, `view_distance?`, `record?`, `reflexes?`, `humanlike?` | names of the new bots |
| `set_goal` | `bot` (`*` = all), `goal` | the goal each bot took |
| `goals` | | goal types and their help |
| `list_bots`, `status` | `bot?` | phase, goal, activity, running direct action, reflexes that are on, humanlike, sneak/sprint, health, food, position, network counters |
| `inventory` | `bot` | slots, totals, held items, the open menu |
| `where` | `bot` | position, rotation, the block it looks at and stands on, nearby players and entities |
| `look_at` | `bot`, `x,y,z` or an entity (`entity` id/UUID, `player`, `type` = nearest) | turns the bot |
| `send_chat` | `bot`, `message` | |
| `run_command` | `bot`, `command` (`msg Alex hi`, `/tell`, any command) | |
| `suggest` | `bot`, `text` | the server's tab completions |
| `read_chat` | `bot`, `since?`, `limit?`, `filter?`, `kinds?` | player chat (with its chat type: `chat`, `msg_command_incoming`, `say_command`, …), system messages, action bar, titles; rendered in English, plugin and disguised chat included |
| `subscribe` | `bot?`, `kinds?`, `contains?` | a stream of log events (chat, goal results, deaths, notes, decisions: goal and skill changes, reflexes and getting unstuck, each with its reason) |
| `stop` | `bot` (`*` = all) | |
| `run_compare` | `a`, `b`, `goal`, `seed`, `ticks`, `setup?`, `tolerance?`, `out_dir?` | the first divergent tick |
| `set_reflexes` | `bot` (`*` = all), `reflexes` (switch spec) | the reflexes that are on |
| `set_humanlike` | `bot` (`*` = all), `on` | |
| `nearby` | `bot`, `type?` (a type, `hostile`, `living`), `name?`, `radius?` (32), `limit?` (32) | entities nearest first: id, UUID, type, name, position, distance, health when known |
| `block_at` | `bot`, `x,y,z` | block, state id, properties, solid, fluid |
| `scan` | `bot`, `block` (name or `#tag`), `radius?` (16), `limit?` (32) | positions nearest first |
| `line_of_sight` | `bot`, `x,y,z` or an entity | clear, distance, the blocking block |
| `wait_ticks` | `bot`, `ticks` | answers after that many bot ticks |
| `wait_until` | `bot`, any of `chat_contains`, `position` (+`radius`), `health_below`, `entity_gone`, `idle`, `goal_done`, `ticks`; `timeout?` (600 ticks) | `ok`, the condition that matched, tick |
| `memory` | | resident MiB, bots, MiB per bot |

### Direct control

Direct actions are single steps carried out tick by tick, without the planner. One runs at a
time (a new one replaces it); while it runs the goal waits, reflexes still come first. A call
answers when the action ended (`status` done or failed, `reason`, start and end tick; with
`wait: false` at once), and each end is logged as an `action` event. For full control of a
test: goal `idle`, reflexes off, then step with direct actions and `wait_ticks`/`wait_until`.

| Method | Parameters | What it does |
|---|---|---|
| `move` | `forward?` (-1..1), `strafe?`, `jump?`, `sneak?`, `sprint?`, `ticks?` (1), `yaw?`, `pitch?` | presses keys for some ticks |
| `walk_to` | `x`, `z`, `y?`, `sprint?`, `jump?` (true), `tolerance?` (0.3), `max_ticks?` (600) | walks straight there, jumping when blocked |
| `jump` | `ticks?` (1) | holds jump |
| `sneak`, `sprint` | `on?` (true) | keeps sneaking or sprinting on or off |
| `swim` | `direction` (`up`, `down`, `forward`), `ticks?` (20) | |
| `dismount` | | leaves a vehicle or mount |
| `stop_moving` | | stops the running action, releases sneak and sprint |
| `attack` | an entity | one hit |
| `use_item` | `hand?`, `item?`, `ticks?` (0 = a click) | right click in the air; held for bows and shields |
| `use_on_block` | `x,y,z`, `face?`, `hand?`, `item?` | right click on a block |
| `use_on_entity` (`interact`) | an entity, `hand?`, `item?` | trade, mount, leash, name tag, feed, shear, … |
| `place_block` | `x,y,z`, `item` | places a block in reach |
| `break_block` | `x,y,z` | breaks a block in reach with the best tool |
| `consume` | `item?` | eats or drinks until it is used up |
| `select_slot` | `slot` (0-8) | |
| `drop_item` | `item?`, `all?` | drops one or the whole stack |
| `open_container`, `close_container` | `x,y,z` | |
| `click_slot` | `slot`, `button?`, `mode?` (`pickup`, `shift`, `swap`, `throw`) | a click in the open menu or the inventory |
| `select_trade` | `index` | |
| `craft` | `item`, `count?` | in the inventory grid or at a crafting table nearby |
| `equip` | `item`, `slot?` (`hand`, `offhand`, `armor`) | |
| `swap_hands`, `respawn` | | |

Transports:

- **TCP** (`--tcp`): one JSON object per line, `{"id":1,"method":"status","params":{"bot":"Bot"}}`
  → `{"id":1,"result":{…}}`. The method `subscribe` turns the connection into an event stream.
- **HTTP** (`--http`): `POST /rpc` with `{"method":…,"params":…}`, `GET /events?bot=Bot&kinds=chat`
  (server-sent events), `POST /mcp` and `GET /mcp` (MCP streamable HTTP), `GET /health`.
- **MCP over stdio** (`soulbot mcp`): every method is a tool; `subscribe` sends events as
  `notifications/message`.

An MCP client configuration:

```json
{
  "mcpServers": {
    "soulbot": {
      "command": "/path/to/soulbot",
      "args": ["mcp", "--server", "127.0.0.1:25565"]
    }
  }
}
```

The API can make bots run commands on a server, so the listeners bind to loopback by default
and HTTP refuses browser requests from other origins. Expose them only on trusted networks.

## Determinism and compare mode

- Each bot has a seed; all of its random choices (exploration directions, tie-breaks) come from
  a seeded generator, and searches and lists are ordered deterministically.
- Bot ticks are locked to the server: every `set_time` packet grants as many client ticks as
  server ticks have passed, so a lagging server slows its bots down with it.
- After spawning, a bot waits 60 ticks for the chunks around it and to land before its first
  decision. Optional setup commands run before that (`tp`, `time set`; they need operator
  rights), so both servers of a comparison start from the same place and time.
- `--record file.jsonl` writes one line per tick: position (in thousandths of a block), ground,
  health, food, an inventory fingerprint, the running skill and the actions sent.

`soulbot compare` runs the same bot (name, seed, goal, setup) against two servers at the same
time and reports the first tick where position, health, food, inventory, skill or actions
differ, with both observations of that tick; `--out-dir` keeps both records for `soulbot diff`
(which also takes a position tolerance). Randomness on the server side (where an item drop
lands, mob spawns) makes runs drift apart sooner or later; the report shows where.

## Combat

Bots fight like a good player and only with what a normal client can do: one attack per
click at Vanilla's reach (3 blocks), no packets a Vanilla client would not send.

- **Timing**: hits only at full attack cooldown (a weapon switch starts it again); critical
  hits from a jump with slow weapons, timed so the cooldown ends while falling; the first hit
  and hits on creepers are sprint hits for knockback (the sprint ends with the hit, as in
  Vanilla); ground hits with a sword when other mobs stand next to the target, so it sweeps.
- **Footwork**: in reach when the hit is ready, just outside the mob's reach while the weapon
  recharges, circling the target in a seeded direction; never off a ledge, into lava or (on
  land) into water.
- **Shield**: equipped into the offhand by itself; raised while the weapon recharges and a
  mob is close (not against an axe, which disables it), and while a skeleton or pillager
  aims, also one it is not fighting (turned towards it when the target is not in reach);
  lowered a tick before the next hit (a client cannot attack while using an item).
- **Bow**: from 7 blocks (creepers 5, shooters 12; fast melee mobs from where they cannot
  arrive while it draws, a spider 8.5), fully drawn, aimed ahead of a moving
  target and above for the arrow's drop; only with arrows; never at endermen.
- **Gear**: puts on better armour it carries (select, right-click), chooses the weapon with
  the most damage per second.
- **Per mob**: creepers are hit from the very edge of reach and left alone while they hiss
  (the bot runs until the fuse stops); skeletons and pillagers are approached zig-zagging or
  shot back from afar; endermen are never looked in the face (also not by humanlike
  glances) and never shot; witches are rushed; drowned are not followed into the water;
  spiders count as hostile at night or when angry.
- **Several mobs**: the most dangerous first (a creeper coming close, then a shooter in reach
  on foot, then the nearest; one that deals much damage for its health, such as a
  vindicator, and a hurt one a little earlier). Between hits it backs away from the
  middle of all of them, so they stay on one side, steps round when it stands between two,
  never steps into the reach of a mob it is not hitting, keeps a melee mob between itself and
  a shooter, and aims low when an enderman stands behind the target. Witches are met within
  16 blocks like shooters. A ghast's fireball in reach is hit back towards the ghast.
- **Crowds**: against three or more melee mobs that are still a step away the bot pillars
  up two blocks (zombies cannot hit up there; three against wither skeletons: a mob only
  reaches a player whose feet are below the top of its hitbox) and hits down, then steps
  off when they are gone; hit or knocked about on the way up, it fights on the ground
  instead. Armoured with a shield it holds its ground behind the shield instead, unless the
  fight on the ground is lost by its estimate: against melee mobs it cannot beat (a piglin
  brute, a vindicator) it starts the fight at once and pillars up before they arrive, with
  any gear, when it has the blocks and no shooter, creeper, spider or enderman is about.
- **Bare hands**: a mob hit again within half a second only takes what the new hit deals
  beyond the last one (Vanilla's hurt cooldown), so the hand hits every ten ticks, not
  every five, each as a sprint hit whose knockback keeps the mob out of its own reach.
- **Health**: below 4 hearts it runs from mobs it can outrun (clearly slower than a sprint by
  their Vanilla walking speed, not climbing or teleporting) until it has healed (eating
  while hurt keeps natural regeneration going) and fights back when cornered or when a mob
  it cannot outrun (a spider) is close; it only starts running where there is somewhere to
  go (open ground, cover, a dead end), not in a closed place; armoured with a shield it does
  not run at all (running only gives the mobs free hits from behind) and fights on behind
  the shield.
  Hurt in a long fight, it eats in a lull, when no melee mob can reach it before the meal
  is done; hurt at all, it keeps the food bar at 18 or more, where natural regeneration
  works.
- **Judging the fight**: before and during a fight it estimates the damage it would take
  until all threats within 16 blocks are dead (their count, health and attack from Vanilla's
  entity attributes; shooters, creepers in a crowd; its own weapon at most one hit per hurt
  cooldown, sweeps, armour, shield,
  bow, a pillar against walking mobs, regeneration from a full food bar) against its health
  less two hearts; melee mobs close in at their Vanilla walking speed. It fights what it can
  beat (one to three zombies with a sword) and keeps working between fights; when the
  estimate tips over, or it lost three hearts in five seconds, it disengages early (reflex
  `retreat`) where there is somewhere to go. In a closed place it fights on (turning its
  back only gives the mobs free hits); a clearly lost fight (half again more damage than it
  can take) makes it dig in (`shelter`) before the mobs get to it, rather than run. A calm
  neutral mob it cannot beat (an enderman without a weapon) it does not attack, not even for
  a `kill` goal: the goal fails with the reason. Shooters it can neither reach nor shoot (a blaze over the void without a bow)
  count as unwinnable: it hides from them and fights once they come close. With a bow it
  shoots anything out of reach on foot; without one, snowballs at blazes.

Everything comes from the seed and the server's ticks, works with humanlike mode, and each
part follows the reflex switches (`fight`, `flee`, `retreat`, `shelter`, `creeper`).

### Arena test

`soulbot arena` measures it: for each gear tier and mob a fresh bot (seed + run) stands on a
walled stone platform 200 blocks up at night, the mob is summoned 8 blocks away and the bot
fights it (goal `kill`; several mobs with its reflexes alone). A fight is won when no mob is
left a moment later (slimes split). It needs operator rights for the
bot name (default `Arena`) and prints one JSON line per run and a summary.

```sh
soulbot arena --server 127.0.0.1:25565 --runs 3 \
    [--gear none,stone,iron] [--mobs zombie,skeleton,spider,creeper,enderman,drowned,witch,pillager,slime,blaze,group] \
    [--timeout 1200] \
    [--reflexes -retreat,-shelter] [--night]
```

Gear tiers: `none`; `stone` (stone sword, bread); `iron` (iron sword and axe, shield, bow, 32
arrows, iron armour, bread, cobblestone), all given into the inventory. `group` is three
zombies, two skeletons, a spider and a creeper around the bot. `blaze` hovers over the void
beyond the platform's edge (out of reach on foot), with a short wall near the bot.

Besides these, any common hostile mob of the Overworld and the Nether works on its own
(`husk`, `stray`, `cave_spider`, `vindicator`, `magma_cube`, `wither_skeleton`,
`piglin_brute`, `hoglin`, `ghast`, …, with the hand item Vanilla's spawn gives; a ghast alone
hovers over the void like the blaze), mixes are spread on a ring 8 blocks around the bot
(`zombie+skeleton`, `spider+creeper`, `3zombie`, `skeleton+witch`), and `random` picks two
to four kinds by the seed (each run line names its mobs).

`--night` runs the night test instead: per gear tier and run, a bot with a work goal (mine
the hay bale pile in the middle) on a walled 61×61 dirt platform with a short wall and a
dead end, and every 45 seconds a bigger wave of mobs at the walls (1 zombie; 2; 2 and a
skeleton; …; 5 zombies, 2 skeletons, a creeper and 2 spiders), each its own encounter (what
is left of the last wave is removed, the bot's health carries over). Each run line has
whether and when the bot died, the share of the night it worked, fought, retreated (also
fleeing and running from creepers) and sheltered, how often it retreated and sheltered, the
hay it mined and the damage it took.

Night test before (`--reflexes -retreat,-shelter`) and after the fight judgement (Soulshale,
profile `vanilla`, seeds 1–5, five runs per tier, medians; the blaze fight on a fresh world):

| Gear | Deaths | Waves survived | Ticks alive | Worked | Sheltered | Hay mined | Blaze won |
|---|---|---|---|---|---|---|---|
| none | 5/5 → 3/5 | 3 → 5 | 3375 → 4980 | 59 % → 49 % | 0 % → 11 % | 42 → 45 | 0/5 → 5/5 |
| stone | 4/5 → 3/5 | 4 → 5 | 4450 → 5295 | 59 % → 56 % | 0 % → 23 % | 60 → 60 | 0/5 → 5/5 |
| iron | 0/5 → 2/5 | 6 → 6 | 5400 → 5400 | 72 % → 73 % | 0 % → 0 % | 77 → 86 | 5/5 → 5/5 |

Each run line also has `hits` (the same as the `hits` of `status`): the attacks the bot sent,
what Vanilla's `Player.attack` makes of each from what the bot sent before (crit, full strength,
weak, sprint knockback), how the server judged them (the attack sound it played where the bot
stands: crit, strong, sweep, weak, knockback, no damage) and every mismatch with the bot's
state. A server that judges hits like Vanilla only differs where a packet crossed a tick
boundary late. `--record DIR` keeps each fight's per-tick record (`<gear>-<mob>-<seed>.jsonl`).

Before and after the combat work (`--runs 3`, seeds 1–3, 30 fights per tier and server;
Vanilla 26.3 and Soulshale with profile `vanilla`; humanlike on, all reflexes on):

| Server | Gear | Won | Survived | Mean time to kill (s, won fights) | Mean damage taken |
|---|---|---|---|---|---|
| Vanilla | none | 19/30 → 25/30 | 23/30 → 28/30 | 10.7 → 14.8 | 11.5 → 10.4 |
| Vanilla | stone | 24/30 → 29/30 | 28/30 → 29/30 | 4.1 → 6.6 | 4.0 → 4.8 |
| Vanilla | iron | 24/30 → 30/30 | 29/30 → 30/30 | 3.6 → 6.5 | 2.9 → 1.6 |
| Soulshale | none | 18/30 → 27/30 | 24/30 → 27/30 | 15.2 → 13.1 | 10.2 → 12.1 |
| Soulshale | stone | 21/30 → 28/30 | 27/30 → 28/30 | 5.5 → 6.1 | 5.5 → 4.8 |
| Soulshale | iron | 21/30 → 29/30 | 28/30 → 29/30 | 4.7 → 10.5 | 3.9 → 2.7 |

Creepers and slimes are now killed instead of avoided, skeletons without a weapon and groups
with gear are won; those long fights raise the mean time to kill. Still lost: a witch without
a weapon (it heals faster than fists hurt) and most groups without gear.

## Task rotation

`soulbot tasks` lets one bot play on a normal world, one realistic survival task after the
other: gather wood, make tools, mine stone, coal and iron, smelt charcoal, get food, build a
hut, put on armour, travel, and at night fight a zombie or sleep in a carried bed (trading
when a villager is near, breeding when two animals of a kind are, diamonds with an iron
pickaxe, and with full armour and a portal, a diamond pickaxe or obsidian: Nether trips for a
look around, netherrack, quartz, blaze rods and nether wart from a fortress or bartering with
piglins; at night with blaze rods carried endermen for pearls; with eyes of ender for two
throws the stronghold; away from the Overworld only the way home). The order is seeded by the bot's seed and weighted, a task fits the
time of day and what the bot carries (`obtain` tasks ask for more than it already has), and
every task has a generous time budget. A task done within five seconds was already done and
counts apart (`trivial`).

A watch looks at the bot every two seconds and notices a hang: no progress (not 8 blocks away
and no item gained or used for three minutes, a shelter or a bed excepted), the same step
failing four times in five minutes (`path_failure` when no path was found), the same decision
ten times without anything gained (`loop`), a health spiral (health at most 6 for a minute
while switching between fleeing and fighting), three deaths in one task, or the budget used
up (`deadline`). It writes a compact report to `stuck.jsonl` (position, goal, plan, activity,
reflex, health, inventory, the last 40 decisions and notes) and recovers like a player would:
first it plans the task again, then it gets out of where it is (`unstuck` goal), then it
gives the task up. Each ended task is a line in `tasks.jsonl` (result `done`, `failed`,
`timeout`, `stuck` or `trivial`, seconds, deaths, hangs); `state.json` lets a restarted
runner go on with the same task. Players can still give chat commands while a task runs.
`--verbose` also prints the bot's decisions and notes, to see why a task failed.

Run the same rotation (same bot name and seed) on two servers with the same world, one of them
labelled `vanilla`, and `soulbot tasks-report` compares them: per server and task how often
it was done, failed, ran out of time or hung and the median time of the successes, the top
causes of hangs, and the findings: a task that succeeds on Vanilla but not on the other
server (or the other way round, at least two attempts each and half the success rate apart)
is a server finding, one that fails on both a bot finding, one that takes twice as long a
`slower` one. With `--out` it writes `<date>.json` and `<date>.md`.

### Closed arena

`scripts/arena/arena.sh` sets up a permanent comparison on one Linux host with systemd: a
Soulshale server (profile `vanilla`) and a real Vanilla server with the same seed, both bound to
the loopback address with a whitelist of the bot names only, and the same task rotation on both
(`Arena01`, `Arena02`, …: the same names give each pair of bots the same seed and task order).
`install` creates the user, the units and the first world; `reset [seed]` archives the results
and starts a fresh world with a new seed on both sides (weekly by timer, so resources near spawn
do not run out and results stay comparable); `update` takes over a new Soulshale build from a
path kept current by something else; `report` writes the comparison of the last day and of the
whole world (`reports/day`, `reports/world`) and, for every task that fails on one side only,
the failed attempts and hang reports of that side (`findings/seed<seed>/<task>.json`, removed
again once the comparison of the world no longer backs it). All of it
runs in one slice with the lowest CPU and IO weight at idle priority, and `yield` freezes the
slice while a more important job works (a directory exists or a unit uses CPU). Settings go to
`/etc/soulbot-arena.conf` (ports, bot count, Vanilla jar and heap, memory limit, yield signals).

### Replaying bot runs on Vanilla

A Soulshale server with `debug.session-recording = true` records what every player sends, so a
run of one or several bots on it can be replayed on real Vanilla and compared tick by tick: the
world, the players and what each client receives. `debug.session-max-minutes` cuts long runs
into sessions of bounded length (each with its own copy of the world). `scripts/replay/submit-recording.sh
<url> <token file> <recording folder>...` hands finished recordings (with their `complete`
file) to a replay queue as source `bots`; that queue compares them after all sessions of real
players and keeps them only for a few days.

### Scenarios

`soulbot scenario scenarios/raid.toml ...` puts bots into a situation and lets them play it
while a Soulshale server with `debug.session-recording` records the session. A scenario file
names the place (`structure`, found with `/locate structure`, or `at`), the `dimension`, the
bots' `items` and `armour`, `time`, `weather`, `difficulty`, the `goals` (bot `i` gets
`goals[i % n]`), `commands` the first bot runs at the start (game commands, replayed as well)
and the `duration` in ticks. In a setup session the bots respawn fresh, go there in spectator
mode, find a dry place to stand and get their items; then they leave and join again, so the
play session starts with them in place and is marked `scenario:<name>`. Only that session is
handed to the replay (`submit-recording.sh` passes the marks along), in every dimension. The
bots need operator rights (level 2). `scripts/arena/scenarios.sh` runs such a
server next to the arena and plays the catalogue on a timer.

### Differential scenarios

`scenarios/diff/*.toml` are scripted edge cases played on two servers at the same time: the
same bots (`Diff1`, `Diff2`, …) remote-controlled through two `soulbot serve` control APIs, one
joined to Soulshale (profile `vanilla`), one to real Vanilla with the same seed. A file names
the bots' start positions (`spawn`), commands for the world (`pre`, `setup`, `cleanup`) and the
`step`s: a command (`cmd`), a control method (`do` with `args`, e.g. `use_on_block`,
`click_slot`, `attack`), several of them by different bots at the same time (`together`), a
wait in ticks (`wait`) or a `probe` of what the bots' clients see: `blocks` (a box of block
states), `entities` (around a bot, listed, counted or summed per item), `inventory` (totals,
slots, the open menu), `status` (health, food, levels, dimension, position), `total` (items
summed over bots and the ground, where who gets what depends on random motion), `chat` (lines
matching a pattern) and `command` (the replies to a command, optionally only its numbers).
Probes may allow a numeric tolerance (`tol`). Every step's result (done or failed) is compared
too.

```sh
python3 scripts/diff/diff.py --a http://127.0.0.1:7071 --b http://127.0.0.1:7072 \
    --known scenarios/diff/known.toml --out results/ scenarios/diff/*.toml
```

prints one line per scenario and writes `results.jsonl` (both sides' values of every probe) and
`summary.md`. Exit code 1 means a difference that is not registered in `known.toml` (scenario,
probe and cause). `scripts/diff/pair.sh` sets up the closed pair on a Linux host next to the
arena: `run [names]` makes both worlds fresh from one seed (flat, no structures, peaceful),
starts both servers and control APIs, plays the catalogue and stops everything; `install` runs
that nightly and sends every new difference with `soulshale-signal` where it exists; `hold`
keeps a pair up to write new scenarios against. The Vanilla side runs the server jar that the
Soulshale binary's commit pins (its `data/vanilla/version.toml`, fetched and SHA-1 checked by
`scripts/versions.py`), and before any scenario both servers' status pings and
`soulbot protocol` must match that pin; a mismatch makes the run red instead of comparing two
Minecraft versions. The arena and the scenario runner check the same. After the scenarios,
`scripts/diff/spawns.py` compares natural monster spawning: fresh normal worlds of one seed for
Soulshale's `balanced` and `performance` profiles and Vanilla, two idle creative bots 400 blocks
apart at midnight, monsters killed and then counted every 20 s for 6 minutes; a profile whose
mean count falls below 80 % of Vanilla's (`--tolerance 0.2`) makes the run red. Then
`scripts/diff/spawn_matrix.py` checks all natural spawning of the `vanilla` profile: it reads
every biome's spawn list and the structures' spawn overrides from the Vanilla jar, lets Vanilla
`/locate` one spot per distinct list (cave biomes at their depth, Nether and End included) and
per structure (fortress, monument, pillager outpost, swamp hut; ancient city and trial chambers
spawn nothing), and puts one idle creative bot on each spot on both servers, 14 spots at a time.
It counts the animals of chunk generation, then for a full-moon night, a new-moon night and a
day counts and kills every natural mob after each window of exactly 100 game ticks
(`/tick step`, 12 windows; type, height band, slime chunks, pack sizes); a count far outside
the noise (`--z 5`) and off by more than half (`--ratio 1.5`) is a finding unless
`spawn_known.toml` registers it, and a case that could not be located or whose bot left its
spot fails the run. Glow squids and bats flip between their cap and none at one spot from run
to run, so they are judged only in the sum over all cases, which every type also gets
and every spawn category (paired z of the cases `--all-z 3.5`, `--all-ratio 1.2`). `--control` runs Vanilla against
Vanilla instead; with these limits it finds nothing.

## Inventory and food

One keep ranking, read from Vanilla's data, decides what a bot gives up first: the goal's items,
tools, weapons, armour, shields, safe food, precious items (`#beacon_payment_items`) and what is
made from them and anything rarer than common are never given up; the rest ranks by rarity,
whether it leads to gear (an ingredient of a tool, weapon or armour, directly or one craft or
smelt away), recipe depth and how many recipes use it, and a spare stack counts less than the
first. With a full inventory the bot walks to a drop only when it fits or is worth more than its
cheapest junk; next to it, it turns away, stops and throws that junk stack out (Ctrl+Q over the
slot) and leaves what it threw away lying. The same ranking picks the block to build with and
what goes into a chest.

The bot eats the best safe food. Food with harmful effects is emergency food: rotten flesh and
raw chicken (hunger only) at 3 food bars or less without safe food, spider eyes and poisonous
potatoes (poison) at 1.5 bars or less and with more than 5 hearts; never pufferfish, suspicious
stew, chorus fruit or golden apples. A hungry bot that only has emergency food still goes for
real food.

## Memory

Bots are tokio tasks, not threads. What does not change per bot is shared by all bots of a
process: the generated tables are static data, the recipes, tags, loot tables and language file
are parsed once, and chunk sections are stored palette-packed and interned, so bots in the same
area hold one copy of each section. A bot keeps only the chunks in its view (the server unloads
the rest), a bounded chat history and the entities around it; paths and plans are allocated for
the task at hand and dropped afterwards. Direct actions, waits and the humanlike layer cost a
bot nothing while unused (an empty queue, an empty pointer).

Measured with idle bots near the spawn of a Vanilla 26.3 server (resident memory of the whole
process, including the shared data):

| Bots | Resident | Per bot (average) | Per additional bot |
|---:|---:|---:|---:|
| 1 | 22.8 MiB | 22.8 MiB | – |
| 100 | 63.3 MiB | 0.63 MiB | 0.41 MiB |
| 500 | 330.9 MiB | 0.66 MiB | 0.62 MiB |

The fixed part (about 22 MiB) is the runtime and the shared data; an idle bot in a loaded area
adds well under 1 MiB. `soulbot run --memory-every 30` and the `memory` method report it.

## Design

See [docs/design.md](docs/design.md) for the crate layout, the interfaces between the parts and
how to add skills and goals.

## Skills still open

The skill system is built so these fit in as further skills and goals; they are not there yet:

- Anvils (repair, combine, rename: the `Rename` action exists), grindstones, smithing tables.
- Brewing stands (potions), using potions.
- Taming (wolves, cats, parrots, horses), riding horses, boats and minecarts (vehicle movement).
- Item frames, armor stands, signs and books.
- Respawn anchors; casting a Nether portal frame directly from lava (without a diamond pickaxe).
- Shulker boxes as portable storage, ender chests, hoppers.
- Villager restock timing (sold-out offers are skipped, not waited for) and curing villagers.
- Elytra, tridents, crossbows, riptide; swimming with depth strider and boats on ice.
- Signed chat: the bots join offline-mode servers, which have no chat signing; messages are
  sent unsigned like a client without a profile key.

## Building and checking

```sh
cargo build --release
scripts/check.sh   # file lengths, format, clippy (warnings are errors), tests
```

Clean code is enforced by the workspace lints (`Cargo.toml`, `clippy.toml`): clippy pedantic,
no `unwrap`/`expect`/`panic` outside tests, functions of at most 150 lines, and every
`#[allow]` names its `reason`. `scripts/file-lengths.sh` keeps every Rust file at most 1500 lines.

## Licence

Apache License 2.0, see [LICENSE](LICENSE). The protocol codecs and generated Vanilla tables come
from the Soulshale server project (Apache 2.0). Minecraft is a trademark of Mojang AB; this
project is not affiliated with Mojang or Microsoft.
