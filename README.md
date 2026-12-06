# soulshale-bots

Seeded test bots for Minecraft Java Edition servers, written in Rust. A bot is a real client: it
joins a server (offline mode), keeps a model of the world from the server's packets, moves with
Vanilla's movement physics, finds paths (digging and building on the way), plans towards goals
such as *get an iron ingot* and keeps itself alive. Every decision comes from the bot's seed and
the server's ticks, so the same bot can be run against two servers and the first tick where they
behave differently is reported.

Bots are controlled from the command line, over a JSON API (TCP or HTTP) or as an MCP server,
so an AI assistant can spawn bots, give them goals, read their chat and look through their eyes.

Targets the newest Minecraft Java version (currently 26.3). Licence: Apache 2.0.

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

The server must run with `online-mode=false` (bots have no Mojang accounts). In 26.3 the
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
| `explore` | `explore` | Wanders in seeded random directions. |
| `kill` | `kill:zombie:3` | Hunts entities of a type. |
| `farm` | `{"type":"farm","radius":16}` | Harvests ripe crops and replants them. |
| `build` | `build:wall:cobblestone:4` | Builds a pillar, wall, floor or small hut. |
| `trade` | `trade:emerald:2` | Finds a villager, opens its trades, pays and buys (skips sold-out offers). |
| `breed` | `breed:cow` | Feeds two animals their breeding food. |
| `fish` | `fish:3` | Casts and reels in when the bobber dips. |
| `enchant` | `enchant:iron_pickaxe` | Enchants at a table with lapis lazuli. |
| `store` / `take` | `take:coal:8` | Puts items into or takes them from the nearest chest or barrel. |
| `sleep`, `portal` | `sleep` | Sleeps in a bed (placing one it carries); walks into a portal. |
| `chat` | `chat`, `{"type":"chat","goal":{…}}` | Obeys chat: `<botname|bots> follow me`, `come here`, `stop`, `continue`, `get <item> [n]`, `mine <block> [n]`, `goto x y z`. With `goal`, works on that goal while no command runs; a finished command or `continue` returns to it. |
| `sequence` | `{"type":"sequence","goals":[…]}` | Goals one after another. |
| `idle` | `idle` | Nothing; reflexes still run. |

Whatever the goal, **reflexes** come first. Each can be switched on and off on its own, at
spawn (`--reflexes`, `reflexes` of `spawn_bot`) and while the bot runs (`set_reflexes`);
`status` shows which are on.

| Reflex | What it does |
|---|---|
| `respawn` | Respawns after death. |
| `lava` | Gets out of lava. |
| `air` | Swims up for air. |
| `creeper` | Keeps away from creepers. |
| `flee` | Flees from hostile mobs when low on health. |
| `fight` | Fights hostile mobs (sword or axe, bow at range, shield while the weapon cools down). |
| `eat` | Eats when hungry. |
| `sleep` | Sleeps at night when a bed is near. |
| `torch` | Places torches in dark tunnels. |
| `pickup` | Picks up drops nearby. |

A switch spec is `true`/`false` (all), names that are on (`respawn,eat` or `["respawn","eat"]`),
or changes (`-fight,-flee`, `all,-fight`, `{"fight": false}`). `--no-reflexes` turns them all off.

**Humanlike** (on by default): to someone watching, a bot moves like a player. The head turns
smoothly towards what the bot looks at, follows the walking direction and glances at players,
mobs and sounds nearby when idle; the arm swings while digging; long straight sprints become
sprint-jumps; the bot crouches when it places blocks at an edge, pauses briefly between steps
and answers in chat after a short typing delay. The head only changes what others see: the
body moves where the brain steers it. Everything comes from the seed. `--no-humanlike`,
`humanlike: false` at spawn or `set_humanlike` turn it off; compare runs always run without it.

`soulbot goals` lists the goal types with their parameters.

## Command line

```sh
soulbot run      --server host:port --name Bot --count 50 --goal explore --seed 7 \
                 [--record run.jsonl] [--tcp 127.0.0.1:7070] [--http 127.0.0.1:7071] \
                 [--exit-when-done] [--memory-every 30] [--quiet] \
                 [--reflexes -fight,-flee | --no-reflexes] [--no-humanlike]
soulbot serve    --server host:port [--tcp 127.0.0.1:7070] [--http 127.0.0.1:7071]
soulbot mcp      --server host:port [--http 127.0.0.1:7071]
soulbot ctl      status bot=Bot             # call a running `serve`
soulbot ctl      set_goal bot=Bot goal=obtain:bread:3
soulbot ctl      logs                       # stream chat, goal changes and notes
soulbot ctl      break_block bot=Bot x=10 y=64 z=-3   # any method of the API
soulbot compare  --a host:25565 --b host:25566 --goal obtain:iron_ingot:1 --ticks 2400
soulbot diff     a.jsonl b.jsonl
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
| `subscribe` | `bot?`, `kinds?`, `contains?` | a stream of log events (chat, goal results, deaths, notes) |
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
- Respawn anchors; building and lighting a Nether portal (using an existing one works).
- Shulker boxes as portable storage, ender chests, hoppers.
- Villager restock timing (sold-out offers are skipped, not waited for) and curing villagers.
- Elytra, tridents, crossbows, riptide; swimming with depth strider and boats on ice.
- Signed chat: the bots join offline-mode servers, which have no chat signing; messages are
  sent unsigned like a client without a profile key.

## Building and checking

```sh
cargo build --release
scripts/check.sh   # format, clippy (warnings are errors), tests
```

## Licence

Apache License 2.0, see [LICENSE](LICENSE). The protocol codecs and generated Vanilla tables come
from the Soulshale server project (Apache 2.0). Minecraft is a trademark of Mojang AB; this
project is not affiliated with Mojang or Microsoft.
