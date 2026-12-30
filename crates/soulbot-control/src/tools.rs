//! The tool list: names, descriptions and JSON schemas of the backend methods.

use serde_json::{Value, json};

/// A backend method as described to MCP clients.
#[derive(Debug, Clone)]
pub struct Tool {
    pub name: &'static str,
    pub description: &'static str,
    pub schema: Value,
}

fn tool(name: &'static str, description: &'static str, props: Value, required: &[&str]) -> Tool {
    // Keys in the order type, properties, required (the map keeps insertion order).
    let mut schema = json!({"type": "object"});
    schema["properties"] = props;
    schema["required"] = json!(required);
    Tool {
        name,
        description,
        schema,
    }
}

fn bot() -> Value {
    json!({"type": "string", "description": "Bot name"})
}

fn num() -> Value {
    json!({"type": "number"})
}

/// `x`, `y`, `z` of a block (`bot` too).
fn block_props() -> Value {
    json!({"bot": bot(), "x": num(), "y": num(), "z": num()})
}

/// The ways to name an entity (`bot` too).
fn entity_props() -> Value {
    json!({
        "bot": bot(),
        "entity": {"description": "Network id (number) or UUID"},
        "player": {"type": "string", "description": "Player name"},
        "type": {"type": "string", "description": "Entity type: the nearest one, e.g. \"zombie\""}
    })
}

/// `props` with `extra` added.
fn with(mut props: Value, extra: Value) -> Value {
    if let (Some(p), Value::Object(e)) = (props.as_object_mut(), extra) {
        p.extend(e);
    }
    props
}

const REFLEXES: &str = "Reflexes: true/false (all), names that are on ([\"respawn\",\"eat\"] or \"respawn,eat\"), changes (\"-fight,-flee\", {\"fight\": false}). Names: respawn, lava, clutch, seal, air, creeper, shelter, flee, retreat, fight, eat, sleep, torch, pickup.";

/// All methods of the backend.
pub fn tools() -> Vec<Tool> {
    vec![
        tool(
            "list_bots",
            "List the bots with their phase, goal and activity.",
            json!({}),
            &[],
        ),
        tool(
            "spawn_bot",
            "Connect new bots. Several bots: `count` (names get _1, _2, … and seeds seed+i).",
            json!({
                "name": {"type": "string"},
                "count": {"type": "integer", "minimum": 1},
                "seed": {"type": "integer", "description": "Seed of the bot's decisions (default: from the name)"},
                "goal": {"description": "Goal spec: object like {\"type\":\"obtain\",\"item\":\"iron_ingot\"} or short form \"obtain:iron_ingot:1\""},
                "host": {"type": "string"},
                "port": {"type": "integer"},
                "view_distance": {"type": "integer"},
                "decline_resource_packs": {"type": "boolean", "description": "Decline the server's resource packs (default: accept them, without a download)"},
                "record": {"type": "string", "description": "File for the per-tick record (JSON lines)"},
                "reflexes": {"description": REFLEXES},
                "humanlike": {"type": "boolean", "description": "Smooth head turns, glances, arm swings, sprint-jumps, short pauses, delayed chat replies (default on; off for exact comparisons)"}
            }),
            &["name"],
        ),
        tool(
            "set_goal",
            "Give a bot (or \"*\" for all) a new goal. See `goals` for the types.",
            json!({"bot": bot(), "goal": {"description": "Goal spec (object or short form)"}}),
            &["bot", "goal"],
        ),
        tool(
            "goals",
            "List the goal types and their parameters.",
            json!({}),
            &[],
        ),
        tool(
            "status",
            "Health, food, position, goal, activity, running direct action, reflexes that are on, humanlike and network counters of a bot (all bots without `bot`).",
            json!({"bot": bot()}),
            &[],
        ),
        tool(
            "inventory",
            "Inventory slots (with durability remaining/max and enchantments of damageable items, as the server sent them), item totals and the open menu of a bot.",
            json!({"bot": bot()}),
            &["bot"],
        ),
        tool(
            "where",
            "Where a bot is and what it sees: position, rotation, the block it looks at and stands on, nearby players and entities.",
            json!({"bot": bot()}),
            &["bot"],
        ),
        tool(
            "look_at",
            "Turn a bot towards a point (x, y, z) or an entity (entity id/UUID, player, or the nearest of a type).",
            with(entity_props(), json!({"x": num(), "y": num(), "z": num()})),
            &["bot"],
        ),
        tool(
            "send_chat",
            "Send a chat message as the bot.",
            json!({"bot": bot(), "message": {"type": "string"}}),
            &["bot", "message"],
        ),
        tool(
            "run_command",
            "Run a command as the bot (with or without leading slash), e.g. \"msg Steve hi\".",
            json!({"bot": bot(), "command": {"type": "string"}}),
            &["bot", "command"],
        ),
        tool(
            "suggest",
            "Tab completion: the server's suggestions for a command line.",
            json!({"bot": bot(), "text": {"type": "string"}}),
            &["bot", "text"],
        ),
        tool(
            "read_chat",
            "Chat the bot received (player chat, system messages, action bar, titles): lines after `since` (sequence number), newest `limit`, optional text filter and kinds.",
            json!({
                "bot": bot(),
                "since": {"type": "integer"},
                "limit": {"type": "integer"},
                "filter": {"type": "string"},
                "kinds": {"type": "array", "items": {"type": "string", "enum": ["player", "system", "actionbar", "title", "subtitle"]}}
            }),
            &["bot"],
        ),
        tool(
            "subscribe",
            "Stream log events (chat, goal changes, notes) as notifications. Filter by bot, kinds and text.",
            json!({"bot": bot(), "kinds": {"type": "array", "items": {"type": "string"}}, "contains": {"type": "string"}}),
            &[],
        ),
        tool(
            "stop",
            "Disconnect a bot (\"*\" for all).",
            json!({"bot": bot()}),
            &["bot"],
        ),
        tool(
            "run_compare",
            "Run the same bot (seed and goal) on two servers for a number of ticks and report the first tick where they differ.",
            json!({
                "a": {"type": "string", "description": "host:port of the first server"},
                "b": {"type": "string", "description": "host:port of the second server"},
                "goal": {"description": "Goal spec"},
                "seed": {"type": "integer"},
                "ticks": {"type": "integer"},
                "name": {"type": "string"},
                "tolerance": {"type": "integer", "description": "Position tolerance in thousandths of a block (default 0)"},
                "out_dir": {"type": "string", "description": "Write both records here"},
                "setup": {"type": "array", "items": {"type": "string"}, "description": "Commands both bots run before deciding (operator rights), e.g. [\"tp @s 0.5 100 0.5 0 0\", \"time set 1000\"]"}
            }),
            &["a", "b"],
        ),
    ]
    .into_iter()
    .chain(control_tools())
    .chain(perception_tools())
    .chain(movement_tools())
    .chain(hand_tools())
    .chain(inventory_tools())
    .chain(trailing_tools())
    .collect()
}

fn control_tools() -> Vec<Tool> {
    vec![
        tool(
            "set_reflexes",
            "Switch reflexes of a bot (\"*\" for all) on or off; answers the reflexes that are on.",
            json!({"bot": bot(), "reflexes": {"description": REFLEXES}}),
            &["bot", "reflexes"],
        ),
        tool(
            "set_humanlike",
            "Turn the humanlike layer of a bot (\"*\" for all) on or off.",
            json!({"bot": bot(), "on": {"type": "boolean"}}),
            &["bot", "on"],
        ),
        tool(
            "wait_ticks",
            "Answer after the bot ran this many ticks (its ticks follow the server's).",
            json!({"bot": bot(), "ticks": {"type": "integer", "minimum": 1}}),
            &["bot", "ticks"],
        ),
        tool(
            "wait_until",
            "Answer when any of the given conditions holds, or after `timeout` ticks (default 600): ok, matched, tick, waited.",
            json!({
                "bot": bot(),
                "chat_contains": {"type": "string", "description": "A chat line (text or sender) received from now on contains this"},
                "position": {"description": "[x, y, z]: the bot is within `radius` (default 1)"},
                "radius": num(),
                "health_below": num(),
                "entity_gone": {"description": "Entity id or UUID (or {\"type\":…} / {\"player\":…}) no longer in view"},
                "idle": {"type": "boolean", "description": "No direct action runs"},
                "goal_done": {"type": "boolean", "description": "The goal is done or failed"},
                "ticks": {"type": "integer"},
                "timeout": {"type": "integer"}
            }),
            &["bot"],
        ),
    ]
}

fn perception_tools() -> Vec<Tool> {
    vec![
        tool(
            "nearby",
            "Entities near the bot, nearest first: id, UUID, type, player name, position, distance, health (when known), hostile, item of dropped items.",
            json!({
                "bot": bot(),
                "type": {"type": "string", "description": "An entity type, or any, hostile, living"},
                "name": {"type": "string", "description": "Only the player with this name"},
                "radius": {"type": "number", "description": "Blocks (default 32, at most 128)"},
                "limit": {"type": "integer", "description": "Default 32, at most 256"}
            }),
            &["bot"],
        ),
        tool(
            "block_at",
            "The block at a position: name, state id, properties, solid, fluid (or not loaded).",
            block_props(),
            &["bot", "x", "y", "z"],
        ),
        tool(
            "scan",
            "Blocks of a kind around the bot, nearest first.",
            json!({
                "bot": bot(),
                "block": {"type": "string", "description": "A block name or a #tag, e.g. \"diamond_ore\", \"#logs\""},
                "radius": {"type": "integer", "description": "Default 16, at most 64"},
                "limit": {"type": "integer", "description": "Default 32, at most 256"}
            }),
            &["bot", "block"],
        ),
        tool(
            "stand",
            "The nearest dry place to stand around a point in the loaded chunks (solid floor that is no hazard, free feet and head), within radius sideways and twice that up and down: {pos}, or pos null and the loaded blocks searched.",
            json!({
                "bot": bot(),
                "x": num(), "y": num(), "z": num(),
                "radius": {"type": "integer", "description": "Default 8, at most 24"},
                "water": {"type": "boolean", "description": "Also places under water"}
            }),
            &["bot", "x", "y", "z"],
        ),
        tool(
            "line_of_sight",
            "Whether the bot sees a point or an entity (no collision shape between the eyes): clear, distance, the blocking block.",
            with(entity_props(), json!({"x": num(), "y": num(), "z": num()})),
            &["bot"],
        ),
    ]
}

fn movement_tools() -> Vec<Tool> {
    vec![
        tool(
            "move",
            "Press movement keys for `ticks` ticks (default 1), optionally facing yaw/pitch first. Like every direct action it answers when it ended (done/failed, start and end tick); `wait: false` answers at once.",
            json!({
                "bot": bot(),
                "forward": {"type": "number", "description": "-1 (back) .. 1"},
                "strafe": {"type": "number", "description": "-1 (right) .. 1 (left)"},
                "jump": {"type": "boolean"}, "sneak": {"type": "boolean"}, "sprint": {"type": "boolean"},
                "ticks": {"type": "integer"}, "yaw": num(), "pitch": num(), "wait": {"type": "boolean"}
            }),
            &["bot"],
        ),
        tool(
            "walk_to",
            "Walk straight to x/z (y optional) without the path planner, jumping when blocked. Ends within `tolerance` (default 0.3) or fails after `max_ticks` (default 600).",
            json!({"bot": bot(), "x": num(), "y": num(), "z": num(), "sprint": {"type": "boolean"}, "jump": {"type": "boolean"}, "tolerance": num(), "max_ticks": {"type": "integer"}, "wait": {"type": "boolean"}}),
            &["bot", "x", "z"],
        ),
        tool(
            "jump",
            "Hold jump for `ticks` ticks (default 1).",
            json!({"bot": bot(), "ticks": {"type": "integer"}, "wait": {"type": "boolean"}}),
            &["bot"],
        ),
        tool(
            "sneak",
            "Keep sneaking on (`on`, default true) or off.",
            json!({"bot": bot(), "on": {"type": "boolean"}}),
            &["bot"],
        ),
        tool(
            "sprint",
            "Keep sprinting on (`on`, default true) or off (sprints while moving forward).",
            json!({"bot": bot(), "on": {"type": "boolean"}}),
            &["bot"],
        ),
        tool(
            "swim",
            "Swim up (jump), down (sneak) or forward (sprint) for `ticks` ticks (default 20).",
            json!({"bot": bot(), "direction": {"type": "string", "enum": ["up", "down", "forward"]}, "ticks": {"type": "integer"}, "wait": {"type": "boolean"}}),
            &["bot"],
        ),
        tool(
            "dismount",
            "Leave the vehicle or mount (one tick of sneaking).",
            json!({"bot": bot()}),
            &["bot"],
        ),
        tool(
            "stop_moving",
            "Stop the running direct action and release sneak and sprint.",
            json!({"bot": bot()}),
            &["bot"],
        ),
    ]
}

fn hand_tools() -> Vec<Tool> {
    let item = json!({"item": {"type": "string", "description": "Take this item into the hand first"}, "hand": {"type": "string", "enum": ["main", "off"]}, "wait": {"type": "boolean"}});
    vec![
        tool(
            "attack",
            "Attack an entity once (the server checks reach and cooldown).",
            entity_props(),
            &["bot"],
        ),
        tool(
            "use_item",
            "Use the item in a hand (right click in the air); hold it for `ticks` ticks (bow, shield; default 0 = a click).",
            with(
                json!({"bot": bot(), "ticks": {"type": "integer"}}),
                item.clone(),
            ),
            &["bot"],
        ),
        tool(
            "use_on_block",
            "Right-click a block (buttons, levers, doors, beds, placing against it). `face` default: the side facing the bot.",
            with(
                with(
                    block_props(),
                    json!({"face": {"type": "string", "enum": ["down", "up", "north", "south", "west", "east"]}}),
                ),
                item.clone(),
            ),
            &["bot", "x", "y", "z"],
        ),
        tool(
            "use_on_entity",
            "Right-click an entity: trade with a villager, mount a horse or boat, leash with a lead, name with a name tag, feed, shear, … (alias: interact).",
            with(entity_props(), item),
            &["bot"],
        ),
        tool(
            "place_block",
            "Place a block of `item` at a position in reach, against a solid neighbour.",
            with(
                block_props(),
                json!({"item": {"type": "string"}, "wait": {"type": "boolean"}}),
            ),
            &["bot", "x", "y", "z", "item"],
        ),
        tool(
            "break_block",
            "Break a block in reach with the best tool carried (ticks like the Vanilla client).",
            with(block_props(), json!({"wait": {"type": "boolean"}})),
            &["bot", "x", "y", "z"],
        ),
        tool(
            "consume",
            "Eat or drink `item` (or what is in the hand) until it is used up.",
            json!({"bot": bot(), "item": {"type": "string"}, "wait": {"type": "boolean"}}),
            &["bot"],
        ),
    ]
}

fn inventory_tools() -> Vec<Tool> {
    vec![
        tool(
            "select_slot",
            "Select a hotbar slot (0-8).",
            json!({"bot": bot(), "slot": {"type": "integer", "minimum": 0, "maximum": 8}}),
            &["bot", "slot"],
        ),
        tool(
            "drop_item",
            "Drop one item (or the whole stack with `all`) from the hand; `item` takes it into the hand first.",
            json!({"bot": bot(), "item": {"type": "string"}, "all": {"type": "boolean"}}),
            &["bot"],
        ),
        tool(
            "open_container",
            "Open the container at a block in reach (chest, barrel, furnace, crafting table, …); see `inventory` for its slots.",
            with(block_props(), json!({"wait": {"type": "boolean"}})),
            &["bot", "x", "y", "z"],
        ),
        tool(
            "close_container",
            "Close the open menu.",
            json!({"bot": bot()}),
            &["bot"],
        ),
        tool(
            "click_slot",
            "Click a slot of the open menu (or the inventory: 5-8 armour, 9-35 main, 36-44 hotbar, 45 offhand). Modes: pickup (button 0 left, 1 right), shift, swap (button = hotbar 0-8, 40 offhand), throw.",
            json!({"bot": bot(), "slot": {"type": "integer"}, "button": {"type": "integer"}, "mode": {"type": "string", "enum": ["pickup", "shift", "swap", "throw"]}}),
            &["bot", "slot"],
        ),
        tool(
            "select_trade",
            "Select an offer in the open trading menu (then take the result with click_slot slot 2 mode shift).",
            json!({"bot": bot(), "index": {"type": "integer"}}),
            &["bot", "index"],
        ),
        tool(
            "craft",
            "Craft `count` of an item (default 1): in the inventory grid or at a crafting table nearby.",
            json!({"bot": bot(), "item": {"type": "string"}, "count": {"type": "integer"}, "wait": {"type": "boolean"}}),
            &["bot", "item"],
        ),
        tool(
            "equip",
            "Take an item into the hand, the offhand, or put armour on (`slot`: hand, offhand, armor).",
            json!({"bot": bot(), "item": {"type": "string"}, "slot": {"type": "string", "enum": ["hand", "offhand", "armor"]}}),
            &["bot", "item"],
        ),
        tool(
            "swap_hands",
            "Swap the items of the main hand and the offhand.",
            json!({"bot": bot()}),
            &["bot"],
        ),
        tool(
            "respawn",
            "Respawn after death.",
            json!({"bot": bot()}),
            &["bot"],
        ),
    ]
}

fn trailing_tools() -> Vec<Tool> {
    vec![tool(
        "memory",
        "Process memory: resident MiB, bots, MiB per bot, shared chunk sections.",
        json!({}),
        &[],
    )]
}
