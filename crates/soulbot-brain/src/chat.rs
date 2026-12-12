//! Obeying chat. A line addressed to the bot (`<name> …`) or to all bots (`bots …`) starts a
//! command that runs instead of the bot's main goal. When the command ends, fails, is
//! replaced or stopped, the bot says so in chat and goes back to the main goal where it left
//! off (the main goal object is kept, not created anew). A failing command never ends the bot.

use serde_json::{Value, json};
use soulbot_data::GameData;

use crate::goals::{GoalRegistry, Idle, Mine, Obtain, Once};
use crate::planner;
use crate::skills::{Follow, Give};
use crate::{Action, Ctx, Goal, Plan, Status};

const HELP: &str = "I understand: follow me, come here, stop, continue, get <item> [n], \
                    craft <item> [n], give me <item|all> [n], mine <block> [n], goto <x> <y> <z>";

/// Most items one command asks for.
const MAX_COUNT: u32 = 36 * 64;

/// What a chat line asks for.
enum Order {
    /// Run this goal; tell the player the text.
    Start(Box<dyn Goal>, String),
    /// Back to the main goal.
    Continue,
    /// Only an answer.
    Reply(String),
}

/// Obeys chat commands addressed to the bot (its name) or to all bots (`bots`).
#[derive(Debug, Default)]
pub struct ChatControl {
    inner: Option<Box<dyn Goal>>,
    /// The main goal: worked on while no chat command runs, resumed when one ends.
    background: Option<Box<dyn Goal>>,
    /// End together with the main goal (`{"end": true}`) instead of waiting for commands.
    end_with_goal: bool,
    seen: u64,
}

fn say(ctx: &mut Ctx<'_>, text: impl Into<String>) {
    ctx.out.act(Action::Chat(text.into()));
}

impl ChatControl {
    pub fn new(v: &Value) -> Result<Self, String> {
        let background = match v.get("goal") {
            Some(g) => Some(GoalRegistry::default().create(g)?),
            None => None,
        };
        Ok(Self {
            background,
            end_with_goal: v.get("end").and_then(Value::as_bool).unwrap_or(false),
            ..Self::default()
        })
    }

    /// The goal that runs now: the chat command, else the main goal.
    fn active(&mut self) -> Option<&mut Box<dyn Goal>> {
        if self.inner.is_some() {
            self.inner.as_mut()
        } else {
            self.background.as_mut()
        }
    }

    /// Ends the running command, says how it went and goes back to the main goal.
    fn end_command(&mut self, ctx: &mut Ctx<'_>, why: Option<&str>) {
        let Some(g) = self.inner.take() else {
            return;
        };
        let mut text = match why {
            Some(w) => format!("Stopped {}: {w}.", g.name()),
            None => format!("Done: {}.", g.name()),
        };
        if let Some(b) = &self.background {
            text.push_str(" Back to ");
            text.push_str(&b.name());
            text.push('.');
        }
        ctx.out.note(text.clone());
        say(ctx, text);
    }

    fn obey(&mut self, ctx: &mut Ctx<'_>, order: Order) -> bool {
        match order {
            Order::Start(goal, reply) => {
                say(ctx, reply);
                self.inner = Some(goal);
                true
            }
            Order::Continue => {
                let reply = match &self.background {
                    Some(b) => format!("ok, back to {}", b.name()),
                    None => "ok, but I have nothing else to do".to_owned(),
                };
                say(ctx, reply);
                self.inner.take().is_some()
            }
            Order::Reply(text) => {
                say(ctx, text);
                false
            }
        }
    }
}

impl Goal for ChatControl {
    fn name(&self) -> String {
        match self.inner.as_ref().or(self.background.as_ref()) {
            Some(g) => format!("chat: {}", g.name()),
            None => "chat: listening".to_owned(),
        }
    }

    fn next(&mut self, ctx: &mut Ctx<'_>) -> Plan {
        loop {
            let commanded = self.inner.is_some();
            match self.active().map(|g| g.next(ctx)) {
                None => return Plan::Wait,
                Some(Plan::Done) if commanded => self.end_command(ctx, None),
                Some(Plan::Failed(why)) if commanded => self.end_command(ctx, Some(&why)),
                Some(Plan::Done) => {
                    self.background = None;
                    return if self.end_with_goal {
                        Plan::Done
                    } else {
                        Plan::Wait
                    };
                }
                Some(Plan::Failed(why)) if self.end_with_goal => {
                    self.background = None;
                    return Plan::Failed(why);
                }
                Some(Plan::Failed(why)) => {
                    ctx.out.note(format!("main goal failed: {why}"));
                    self.background = None;
                    return Plan::Wait;
                }
                Some(p) => return p,
            }
        }
    }

    fn finished(&mut self, skill: &str, status: &Status) {
        if let Some(g) = self.active() {
            g.finished(skill, status);
        }
    }

    fn interrupt(&mut self, ctx: &mut Ctx<'_>) -> bool {
        let me = ctx
            .world
            .players
            .get(&ctx.world.session().uuid)
            .cloned()
            .unwrap_or_default();
        let lines: Vec<(u64, String, String)> = ctx
            .world
            .chat
            .iter()
            .filter(|l| l.seq > self.seen && l.sender.is_some())
            .map(|l| (l.seq, l.sender.clone().unwrap_or_default(), l.text.clone()))
            .collect();
        let mut changed = false;
        for (seq, sender, text) in lines {
            self.seen = seq;
            if sender == me {
                continue;
            }
            let lower = text.to_lowercase();
            let (rest, by_name) =
                if let Some(r) = lower.strip_prefix(&format!("{} ", me.to_lowercase())) {
                    (r.trim().to_owned(), true)
                } else if let Some(r) = lower.strip_prefix("bots ") {
                    (r.trim().to_owned(), false)
                } else {
                    continue;
                };
            match order(ctx, &sender, &rest) {
                // Only the bot addressed by name explains what it did not understand.
                Order::Reply(_) if !by_name => {}
                o => changed |= self.obey(ctx, o),
            }
        }
        changed || self.active().is_some_and(|g| g.interrupt(ctx))
    }

    /// A command that keeps failing is dropped (the bot says why) and the main goal goes on;
    /// a failing main goal is tried again, unless the chat ends with it (a given task: it
    /// fails, so another one comes instead of the same loop).
    fn give_up(&mut self, reason: &str, ctx: &mut Ctx<'_>) -> bool {
        if self.inner.is_some() {
            self.end_command(ctx, Some(reason));
        } else if let Some(b) = self.background.as_mut() {
            if b.give_up(reason, ctx) {
                return true;
            }
            if self.end_with_goal {
                return false;
            }
            ctx.out.note(format!("{}: {reason}, trying on", b.name()));
        }
        true
    }

    fn expects_progress(&self) -> bool {
        self.inner
            .as_ref()
            .or(self.background.as_ref())
            .is_some_and(|g| g.expects_progress())
    }

    fn keeps(&self, data: &GameData) -> Vec<u16> {
        let mut k = self
            .background
            .as_ref()
            .map(|g| g.keeps(data))
            .unwrap_or_default();
        if let Some(g) = &self.inner {
            k.extend(g.keeps(data));
        }
        k
    }

    /// Only the main goal is saved: commands are for the moment.
    fn progress(&self) -> Option<Value> {
        self.background.as_ref().and_then(|g| g.progress())
    }

    fn resume(&mut self, progress: &Value) {
        if let Some(g) = self.background.as_mut() {
            g.resume(progress);
        }
    }

    fn plan(&self) -> Option<Value> {
        let main = self.background.as_ref().and_then(|g| g.plan());
        match &self.inner {
            Some(c) => Some(json!({"chat_command": c.name(), "then": main})),
            None => main,
        }
    }
}

/// Reads a command (lower case, without the name).
fn order(ctx: &Ctx<'_>, sender: &str, text: &str) -> Order {
    let words: Vec<&str> = text.split_whitespace().collect();
    match words.as_slice() {
        ["follow", "me", ..] => Order::Start(
            Box::new(Once::remake("follow", {
                let p = sender.to_owned();
                move || Follow::new(p.clone(), 3.0)
            })),
            format!("ok, I'm following you, {sender}"),
        ),
        ["come", "here", ..] | ["come", "to", "me", ..] => Order::Start(
            Box::new(Once::remake("come", {
                let p = sender.to_owned();
                move || Follow::new(p.clone(), 2.0).until_close()
            })),
            format!("ok, I'm coming, {sender}"),
        ),
        ["stop", ..] => Order::Start(
            Box::new(Idle),
            "ok, I stopped. Say \"continue\" and I go on with my task.".to_owned(),
        ),
        ["continue", ..] => Order::Continue,
        ["get" | "obtain", rest @ ..] => get(ctx, rest),
        ["craft" | "make", rest @ ..] => craft(ctx, rest),
        ["give" | "bring", "me", rest @ ..] => give(ctx, sender, rest),
        ["mine" | "dig", rest @ ..] => mine(rest),
        ["goto" | "go", x, y, z, ..] => goto(x, y, z),
        ["help", ..] => Order::Reply(HELP.to_owned()),
        _ => Order::Reply(format!("I don't understand \"{text}\". {HELP}")),
    }
}

/// The item name and count of `get 10 iron ingot`, `get iron_ingot 10`, `get diamonds`.
fn item_and_count(words: &[&str]) -> (String, Option<u32>) {
    let mut name = Vec::new();
    let mut count = None;
    for w in words {
        match w.trim_end_matches('x').parse::<u32>() {
            Ok(n) if count.is_none() => count = Some(n.clamp(1, MAX_COUNT)),
            _ => name.push(*w),
        }
    }
    (name.join("_"), count)
}

/// An item by name, also in plural (`diamonds`, `torches`).
fn lookup_item(name: &str) -> Option<u16> {
    let name = name.trim_start_matches("minecraft:");
    soulbot_data::item(name)
        .or_else(|| name.strip_suffix('s').and_then(soulbot_data::item))
        .or_else(|| name.strip_suffix("es").and_then(soulbot_data::item))
}

fn short(item: u16) -> &'static str {
    soulbot_data::item_name(item).trim_start_matches("minecraft:")
}

/// What mining the block of the same name really gives, when that is one other item (stone
/// gives cobblestone, grass gives dirt): what a player means by `get stone`.
fn mined_instead(data: &GameData, item: u16) -> Option<u16> {
    let block = soulbot_data::block(soulbot_data::item_name(item))?;
    let drops = data.block_drops(block);
    if drops.iter().any(|d| d.item == item) {
        return None;
    }
    let mut certain = drops.iter().filter(|d| d.certain);
    let first = certain.next()?;
    certain.next().is_none().then_some(first.item)
}

fn get(ctx: &Ctx<'_>, words: &[&str]) -> Order {
    let (name, count) = item_and_count(words);
    if name.is_empty() {
        return Order::Reply("get what? e.g. \"get 10 cobblestone\"".to_owned());
    }
    if name == "food" {
        let points = count.unwrap_or(crate::hunger::ENOUGH);
        return Order::Start(
            Box::new(crate::hunger::GetFood::new(points)),
            format!("ok, getting food ({points} food points)"),
        );
    }
    let Some(mut item) = lookup_item(&name) else {
        return Order::Reply(format!("I don't know an item called {name}"));
    };
    let count = count.unwrap_or(1);
    let mut why = String::new();
    if let Some(d) = mined_instead(ctx.data, item) {
        why = format!(" ({} drops {})", short(item), short(d));
        item = d;
    }
    let have = ctx.world.inventory.count(item);
    Order::Start(
        Box::new(Obtain::new(item, have.saturating_add(count))),
        format!("ok, getting {count} {}{why}", short(item)),
    )
}

fn craft(ctx: &Ctx<'_>, words: &[&str]) -> Order {
    let (name, count) = item_and_count(words);
    let Some(item) = lookup_item(&name) else {
        return Order::Reply(format!("I don't know an item called {name}"));
    };
    if ctx.data.recipes_for(item).next().is_none() {
        return Order::Reply(format!("{} can't be crafted", short(item)));
    }
    let count = count.unwrap_or(1);
    let have = ctx.world.inventory.count(item);
    Order::Start(
        Box::new(Obtain::new(item, have.saturating_add(count))),
        format!("ok, crafting {count} {}", short(item)),
    )
}

fn give(ctx: &Ctx<'_>, sender: &str, words: &[&str]) -> Order {
    let (name, count) = item_and_count(words);
    if matches!(name.as_str(), "" | "all" | "everything") {
        return Order::Start(
            Box::new(GiveGoal::new(sender, None, u32::MAX)),
            format!("ok, bringing you everything I carry, {sender}"),
        );
    }
    let Some(item) = lookup_item(&name) else {
        return Order::Reply(format!("I don't know an item called {name}"));
    };
    let have = ctx.world.inventory.count(item);
    let count = count.unwrap_or(if have > 0 { have } else { 1 });
    if have < count && planner::craft_now(ctx, item, count).is_none() {
        if have == 0 {
            return Order::Reply(format!("I don't have any {}", short(item)));
        }
        return Order::Start(
            Box::new(GiveGoal::new(sender, Some(item), have)),
            format!(
                "I only have {have} {}, bringing them, {sender}",
                short(item)
            ),
        );
    }
    let craft = if have < count {
        " (crafting them first)"
    } else {
        ""
    };
    Order::Start(
        Box::new(GiveGoal::new(sender, Some(item), count)),
        format!("ok, bringing you {count} {}{craft}, {sender}", short(item)),
    )
}

fn mine(words: &[&str]) -> Order {
    let (name, count) = item_and_count(words);
    let name = name.trim_start_matches("minecraft:");
    let Some(block) =
        soulbot_data::block(name).or_else(|| name.strip_suffix('s').and_then(soulbot_data::block))
    else {
        return Order::Reply(format!("I don't know a block called {name}"));
    };
    let count = count.unwrap_or(1);
    let goal = Mine::new(block, count);
    let reply = format!("ok, mining {count} {name}");
    Order::Start(Box::new(goal), reply)
}

fn goto(x: &str, y: &str, z: &str) -> Order {
    let c = |v: &str| v.parse::<i64>().ok();
    let (Some(x), Some(y), Some(z)) = (c(x), c(y), c(z)) else {
        return Order::Reply("goto needs three whole numbers: goto <x> <y> <z>".to_owned());
    };
    match GoalRegistry::default().create(&json!({"type": "goto", "x": x, "y": y, "z": z})) {
        Ok(g) => Order::Start(g, format!("ok, going to {x} {y} {z}")),
        Err(e) => Order::Reply(e),
    }
}

/// Crafts the items first when the inventory has what it takes, then hands them over.
#[derive(Debug)]
struct GiveGoal {
    player: String,
    item: Option<u16>,
    count: u32,
    giving: bool,
    /// How many of the item stay with the bot (an interrupted hand-over goes on, it does
    /// not start over).
    keep_after: Option<u32>,
    result: Option<Status>,
}

impl GiveGoal {
    fn new(player: &str, item: Option<u16>, count: u32) -> Self {
        Self {
            player: player.to_owned(),
            item,
            count,
            giving: false,
            keep_after: None,
            result: None,
        }
    }
}

impl Goal for GiveGoal {
    fn name(&self) -> String {
        match self.item {
            Some(i) => format!("give {} {}", self.count, short(i)),
            None => "give everything".to_owned(),
        }
    }

    fn next(&mut self, ctx: &mut Ctx<'_>) -> Plan {
        match &self.result {
            Some(Status::Done) => return Plan::Done,
            Some(Status::Failed(why)) => return Plan::Failed(why.clone()),
            _ => {}
        }
        if let Some(item) = self.item
            && !self.giving
            && ctx.world.inventory.count(item) < self.count
            && let Some(step) = planner::craft_now(ctx, item, self.count)
        {
            return Plan::Skill(step);
        }
        self.giving = true;
        let count = match self.item {
            Some(item) => {
                let now = ctx.world.inventory.count(item);
                let keep = *self
                    .keep_after
                    .get_or_insert(now.saturating_sub(self.count));
                let n = now.saturating_sub(keep);
                if n == 0 {
                    return Plan::Done;
                }
                n
            }
            None => self.count,
        };
        Plan::Skill(Box::new(Give::new(self.player.clone(), self.item, count)))
    }

    fn finished(&mut self, skill: &str, status: &Status) {
        if skill.starts_with("give ") && *status != Status::Running {
            self.result = Some(status.clone());
        }
    }

    fn keeps(&self, _data: &GameData) -> Vec<u16> {
        self.item.into_iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_and_names_in_any_order() {
        assert_eq!(
            item_and_count(&["10", "iron", "ingot"]),
            ("iron_ingot".to_owned(), Some(10))
        );
        assert_eq!(
            item_and_count(&["stone", "64x"]),
            ("stone".to_owned(), Some(64))
        );
        assert_eq!(item_and_count(&["diamonds"]), ("diamonds".to_owned(), None));
        assert_eq!(lookup_item("diamonds"), soulbot_data::item("diamond"));
        assert_eq!(lookup_item("torches"), soulbot_data::item("torch"));
    }

    #[test]
    fn stone_means_what_mining_it_gives() {
        let data = GameData::load().unwrap();
        let item = |n| soulbot_data::item(n).unwrap();
        assert_eq!(
            mined_instead(&data, item("stone")),
            Some(item("cobblestone"))
        );
        assert_eq!(
            mined_instead(&data, item("grass_block")),
            Some(item("dirt"))
        );
        assert_eq!(mined_instead(&data, item("cobblestone")), None);
        assert_eq!(mined_instead(&data, item("oak_log")), None);
        // Glass drops nothing without silk touch: it is made (smelted), not mined.
        assert_eq!(mined_instead(&data, item("glass")), None);
    }
}
