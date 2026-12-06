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
    Tool {
        name,
        description,
        schema: json!({"type": "object", "properties": props, "required": required}),
    }
}

fn bot() -> Value {
    json!({"type": "string", "description": "Bot name"})
}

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
                "record": {"type": "string", "description": "File for the per-tick record (JSON lines)"}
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
            "Health, food, position, goal, activity and network counters of a bot (all bots without `bot`).",
            json!({"bot": bot()}),
            &[],
        ),
        tool(
            "inventory",
            "Inventory slots, item totals and the open menu of a bot.",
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
            "Turn a bot towards a point or a player.",
            json!({"bot": bot(), "x": {"type": "number"}, "y": {"type": "number"}, "z": {"type": "number"}, "player": {"type": "string"}}),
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
        tool(
            "memory",
            "Process memory: resident MiB, bots, MiB per bot, shared chunk sections.",
            json!({}),
            &[],
        ),
    ]
}
