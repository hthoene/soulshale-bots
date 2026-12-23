# Design

One process runs any number of bots. Each bot is a tokio task that owns its connection, its
world model, its body and its brain; nothing mutable is shared between bots, and there is no
global state. What is the same for every bot is shared read-only through `Arc`s.

```mermaid
flowchart LR
  subgraph process
    control[soulbot-control<br/>TCP · HTTP · MCP] --> fleet[soulbot: Fleet]
    fleet -->|requests| bot1[bot task]
    fleet -->|requests| bot2[bot task]
    bot1 -->|log events| fleet
    shared[(shared: GameData,<br/>SectionPool, GoalRegistry)] -.-> bot1
    shared -.-> bot2
  end
  bot1 <-->|Minecraft protocol| server[(server)]
  bot2 <--> server
```

## Crates

| Crate | Role | Depends on |
|---|---|---|
| `soulbot-data` | Vanilla data: the generated block/item/entity tables (re-exported from `soulshale-data`), and recipes, tags, loot tables, dimension types and the English language file read from the server jar at build time. Mining speed and correct tools, fuel values. | `soulshale-data` |
| `soulbot-net` | The client side of the protocol: connect, offline login, configuration (including re-configuration), play packets decoded into `Event`s, serverbound packets as bodies. Never panics on server input. | `soulshale-protocol` |
| `soulbot-world` | The world model: chunks (palette-packed, interned sections), block updates, entities, the player, inventory and open menus, time and weather, chat history, tab list. Implements `BlockView`. | data, net |
| `soulbot-physics` | Vanilla player movement: input, jumping, walking and sprinting with block friction, gravity and drag, step-up, swimming, lava, climbing, fall distance; collision with block shapes. | data, world |
| `soulbot-path` | Deterministic A* over block positions: walk, diagonal, ascend, descend (with safe drops), pillar, dig down, swim, climb; digging with tool costs, bridging and pillaring with scaffold blocks, lava and void avoidance. | data, world, physics |
| `soulbot-trace` | Determinism: the seeded RNG, per-tick records (JSON lines), comparison of two records. | – |
| `soulbot-brain` | Goals, skills, reflexes and the planner. | all above |
| `soulbot-control` | Transports for the control API: JSON lines over TCP, HTTP, MCP (stdio and streamable HTTP). Knows nothing about bots: it calls a `Backend`. | – |
| `soulbot` | The bot runtime (tick clock, events → model, brain output → packets), the fleet (the `Backend`), compare mode, the arena fight test and the command line. | all |

## The interfaces

### World model

`World::apply(&Event)` folds a decoded packet into the model. Skills read it through
`BlockView::state(pos)`, `World::find_blocks(center, radius, max, pred)` (skips sections whose
palette cannot match), `World::nearby_entities(radius, pred)`, `World::inventory`,
`World::menu`, `World::chat` and the player's health, food and position. Search results are
sorted deterministically (distance, then coordinates or id), never in hash order.

### Skills

```rust
pub trait Skill: Debug + Send {
    fn name(&self) -> String;
    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status;    // Running | Done | Failed(why)
    fn cancel(&mut self, _ctx: &mut Ctx<'_>) {}         // release digging, menus, items
}
```

A skill is a small state machine. Each tick it reads `Ctx { world, body, data, rng, tick }` and
writes into `ctx.out`: movement controls (`forward`, `strafe`, `jump`, `sprint`, `sneak`), a
look direction and `Action`s (dig, use on a block, use an item, select a hotbar slot, click in a
menu, attack, interact, chat, command, respawn, menu button, select a trade, rename, …). Skills
compose by owning each other: `MineBlock` uses `GoTo`, `Digger` and `CollectDrops`; `Craft`
uses `Station` (find or place a crafting table, walk there, open it) and `Clicker`.

The runtime turns the output into packets the way the Vanilla client does: actions first, then
`player_input` when keys change, sprint commands, the body's movement, then a position packet
only when something changed (`LocalPlayer.sendPosition`), and `client_tick_end`.

Implemented skills: `GoTo` (path following with digging and placing, replanning when stuck),
`Follow` (by sight, else by the locator bar's waypoints: block, chunk or only the direction;
on the ground below flying players; re-plans with building, then digging, after failed paths),
`Give`, `Unstuck` (a staircase or pillar out of holes and enclosed spaces), `Explore` (surface
wandering and strip mining), `Retreat`, `Dig`, `MineBlock`,
`CollectDrops`, `Place`, `PlaceNearby`, `Craft` (2×2 and 3×3 grids), `Smelt` (furnace, blast
furnace, smoker, campfire recipes; fuel by burn time), `ChestTransfer`, `Eat`, `Fight` (see the
reference's *Combat*; the decisions that need only numbers are in `skills/combat/tactics.rs`), `Sleep`, `Respawn`, `Wait`, `Approach`, `Trade`, `Farm`,
`Breed`, `Fish`, `Enchant`, `UsePortal`, `FillBucket`, `PourBucket`, portal `Light`.

### Goals

```rust
pub trait Goal: Debug + Send {
    fn name(&self) -> String;
    fn next(&mut self, ctx: &mut Ctx<'_>) -> Plan;      // Skill(..) | Done | Failed(..) | Wait
    fn finished(&mut self, _skill: &str, _status: &Status) {}
    fn interrupt(&mut self, _ctx: &mut Ctx<'_>) -> bool { false }
}
```

A goal hands out the next skill whenever none is running, from the current state: planning is
reactive, so a failed or interrupted step is simply planned again. `interrupt` lets a goal take
over at once (chat commands). Goals are built from JSON specs by the `GoalRegistry`; a new goal
type is one `register(name, help, factory)` call.

The `chat` goal keeps its main goal object while a command runs and goes back to it when the
command ends, fails or is stopped (it says so in chat); `give_up` lets it drop a command that
keeps failing instead of ending the bot. A hungry bot without food parks its goal and runs the
`food` goal first (`hunger.rs`). Goals report `keeps` (items they collect: never used as
scaffolding) and `progress`/`resume` (finished sequence steps, mined counts, a building's
origin), which `--state-dir` writes to disk so a restarted bot goes on where it stopped.

The `obtain` goal's planner works backwards from an item: craft it from what is in the
inventory, smelt it, mine a natural source with the right tool (obtaining the tool first),
craft or smelt deeper, hunt an entity that drops it, explore or strip-mine at the ore's height.
Recipes, tags, drops and tools all come from Vanilla's data; nothing about items is hard-coded
except Vanilla's fuel table, which Vanilla itself keeps in code.

### Reflexes

Before the goal, the brain checks reflexes in priority order: respawn, escape lava, surface for
air, avoid creepers, flee, fight, eat, sleep, torch, collect drops. A reflex pre-empts the
running skill (which is cancelled and planned again later); one-off reflexes rest for a while
after they ran.
Each reflex has its own switch (a bit set in `reflex::Switches`); a reflex switched off while
it runs stops at once, and with all switched off the check is skipped.

### Direct actions

The control API can order single steps (`brain::direct`): parsed from JSON into `Direct`,
checked against the world when ordered, then run as a skill in place of the goal until they
end (reflexes still first). One runs at a time; results come back in the order the actions
started, which is how the bot matches them to the waiting calls. `wait_until` conditions are
checked after every tick.

### Humanlike

A layer between the brain and the packets (`bot/human.rs`) changes how a bot looks to players:
a separately shown head rotation that turns with a minimum-jerk profile (quick for aims,
relaxed otherwise) towards the brain's look, the walking direction (with a pitch of the moment
and short glances aside) or a glance target; movement keys sent relative to that head; swings
while digging; jumps on straight sprints; sneaking when placing at an edge; delayed chat.
Physics always uses the brain's yaw. The brain sees the head in `Ctx::head` and waits (a few
ticks at most) until it is on the aim before digging, placing or hitting, and rests between
steps. Its parameters are aggregate statistics of real players in survival from session
recordings. The layer has its own seeded `Rng`; compare runs keep it off.

### Ticks and determinism

The bot's clock is the server's: `set_time` packets grant ticks, a 50 ms timer spends them (in
bursts of at most 5 ticks and 40 ms when behind). All randomness comes from the bot's seeded
`Rng`; the wall clock is never read by the brain. Records count ticks from the first decision,
so two runs line up tick by tick.

### Control

`soulbot-control` defines

```rust
pub trait Backend: Send + Sync + 'static {
    fn call(&self, method: &str, params: Value) -> impl Future<Output = Result<Value, String>> + Send;
    fn subscribe(&self) -> broadcast::Receiver<Arc<Value>>;
}
```

and the tool list (names, descriptions, JSON schemas). The fleet implements it by sending
requests to the bot tasks over bounded channels; answers come back on oneshot channels with a
timeout, so a stuck bot cannot block the API.

## Memory

- Shared per process: generated tables (static), `GameData` (recipes, tags, loot, language),
  the `SectionPool` (interned chunk sections: bots in the same area hold the same `Arc`s;
  all-air and other single-value sections cost nothing), the goal registry.
- Per bot: the chunks in view (an array of section pointers each), entities in range, the
  inventory, a chat history of 256 lines, the connection buffers (shrunk after bursts).
- Per task: paths, plans and search sets live inside the skill that needs them and are freed
  with it. The path search's node budget grows with the distance to the goal.

## Clean code

`unsafe` is forbidden; `unwrap`, `expect` and `panic` are denied outside tests; functions stay
under 150 lines and files under 1500. Server input is never trusted: decoding errors skip the
packet, lengths are bounded, and no server value indexes an array unchecked.
