//! Buying from villagers like a player who knows the trades: a villager's profession shows
//! what it can sell (a farmer bread, a librarian books, an unemployed villager or a nitwit
//! nothing), and a trade screen once opened shows what it really sells, at which price and
//! whether it is sold out. The bot goes to the villager that sells the wanted item for what
//! it carries, asks villagers whose profession may sell it next, and never one whose offers
//! or profession rule it out.

use std::collections::BTreeMap;

use soulbot_data::GameData;
use soulbot_net::MerchantOffer;
use soulbot_world::Entity;

use crate::skills::{Explore, SeenOffers, Trade};
use crate::{Ctx, Goal, Plan, Status};

/// What each profession sells (Vanilla's trade tables, all levels): item names, `*` at the
/// start matches a suffix (`*_wool`).
const SELLS: &[(&str, &[&str])] = &[
    (
        "armorer",
        &[
            "iron_helmet",
            "iron_chestplate",
            "iron_leggings",
            "iron_boots",
            "chainmail_helmet",
            "chainmail_chestplate",
            "chainmail_leggings",
            "chainmail_boots",
            "bell",
            "shield",
            "diamond_helmet",
            "diamond_chestplate",
            "diamond_leggings",
            "diamond_boots",
        ],
    ),
    (
        "butcher",
        &["rabbit_stew", "cooked_porkchop", "cooked_chicken"],
    ),
    (
        "cartographer",
        &[
            "map",
            "filled_map",
            "item_frame",
            "*_banner",
            "globe_banner_pattern",
        ],
    ),
    (
        "cleric",
        &[
            "redstone",
            "lapis_lazuli",
            "glowstone",
            "ender_pearl",
            "experience_bottle",
        ],
    ),
    (
        "farmer",
        &[
            "bread",
            "pumpkin_pie",
            "apple",
            "cookie",
            "cake",
            "suspicious_stew",
            "golden_carrot",
            "glistering_melon_slice",
        ],
    ),
    (
        "fisherman",
        &[
            "cooked_cod",
            "cooked_salmon",
            "cod_bucket",
            "campfire",
            "fishing_rod",
        ],
    ),
    (
        "fletcher",
        &["arrow", "flint", "bow", "crossbow", "tipped_arrow"],
    ),
    (
        "leatherworker",
        &[
            "leather_helmet",
            "leather_chestplate",
            "leather_leggings",
            "leather_boots",
            "leather_horse_armor",
            "saddle",
        ],
    ),
    (
        "librarian",
        &[
            "bookshelf",
            "enchanted_book",
            "lantern",
            "glass",
            "clock",
            "compass",
            "name_tag",
        ],
    ),
    (
        "mason",
        &[
            "brick",
            "chiseled_stone_bricks",
            "dripstone_block",
            "polished_andesite",
            "polished_diorite",
            "polished_granite",
            "*terracotta",
            "quartz_pillar",
            "quartz_block",
        ],
    ),
    (
        "shepherd",
        &[
            "shears", "*_wool", "*_carpet", "*_bed", "*_banner", "painting",
        ],
    ),
    (
        "toolsmith",
        &[
            "stone_axe",
            "stone_shovel",
            "stone_pickaxe",
            "stone_hoe",
            "bell",
            "iron_axe",
            "iron_shovel",
            "iron_pickaxe",
            "diamond_axe",
            "diamond_shovel",
            "diamond_pickaxe",
            "diamond_hoe",
        ],
    ),
    (
        "weaponsmith",
        &[
            "iron_axe",
            "iron_sword",
            "bell",
            "diamond_axe",
            "diamond_sword",
        ],
    ),
];

/// Whether a villager of `profession` can have `item` among its offers (at some level).
pub fn may_sell(profession: &str, item: &str) -> bool {
    SELLS
        .iter()
        .find(|(p, _)| *p == profession)
        .is_some_and(|(_, items)| {
            items.iter().any(|i| match i.strip_prefix('*') {
                Some(suffix) => item.ends_with(suffix),
                None => *i == item,
            })
        })
}

/// What the bot knows about a trader and the wanted item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Chance {
    /// Its trade screen showed the item in stock at a price the bot can pay.
    Sells,
    /// Its profession sells the item at some level (its offers not seen yet).
    Profession,
    /// Nothing known yet (its data has not come), or a wandering trader.
    Unknown,
    /// Its offers or its profession rule it out.
    No,
}

/// Villagers a trade goal asks before it gives up.
const TRADE_ASK: usize = 12;
/// Walks to find more villagers before a trade goal gives up.
const TRADE_WALKS: u32 = 3;
/// How far traders are looked for.
const SIGHT: f64 = 48.0;

/// The goal `trade`: buy `count` of `item` from villagers.
#[derive(Debug)]
pub struct TradeGoal {
    item: u16,
    count: u32,
    /// Walks to find more villagers.
    walks: u32,
    /// Traders asked whose trade did not do (refused, sold out, too dear, out of reach).
    asked: Vec<i32>,
    /// Offers seen per trader (filled by the trade screens).
    seen: SeenOffers,
    /// Professions of the villagers seen, for the reason of a failure.
    met: BTreeMap<i32, String>,
}

impl TradeGoal {
    pub fn new(item: u16, count: u32) -> Self {
        Self {
            item,
            count,
            walks: 0,
            asked: Vec::new(),
            seen: SeenOffers::default(),
            met: BTreeMap::new(),
        }
    }

    /// Whether the bot can pay for an offer with what it carries.
    fn affordable(ctx: &Ctx<'_>, o: &MerchantOffer) -> bool {
        let inv = &ctx.world.inventory;
        let enough = |(i, n): (u16, i32)| inv.count(i) >= u32::try_from(n).unwrap_or(u32::MAX);
        enough(o.cost_a) && o.cost_b.is_none_or(enough)
    }

    fn chance(&self, ctx: &Ctx<'_>, e: &Entity) -> Chance {
        let seen = self
            .seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((_, offers)) = seen.iter().find(|(v, _)| *v == e.id) {
            let ok = offers
                .iter()
                .any(|o| o.result.item == self.item && !o.out_of_stock && Self::affordable(ctx, o));
            return if ok { Chance::Sells } else { Chance::No };
        }
        if e.name() == "wandering_trader" {
            return Chance::Unknown;
        }
        match e.profession_name() {
            None => Chance::Unknown,
            Some(p) if may_sell(p, soulbot_data::item_name(self.item)) => Chance::Profession,
            Some(_) => Chance::No,
        }
    }

    /// Why no trader is left: what the bot saw.
    fn why_not(&self) -> String {
        let mut count: BTreeMap<&str, u32> = BTreeMap::new();
        for p in self.met.values() {
            *count.entry(p.as_str()).or_default() += 1;
        }
        let list: Vec<String> = count.iter().map(|(p, n)| format!("{n} {p}")).collect();
        let seen = self
            .seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len();
        format!(
            "no trader around sells {} for what the bot carries (villagers seen: {}; trade screens opened: {seen})",
            soulbot_data::item_name(self.item),
            if list.is_empty() {
                "none".to_owned()
            } else {
                list.join(", ")
            }
        )
    }
}

impl Goal for TradeGoal {
    fn expects_progress(&self) -> bool {
        true
    }

    fn name(&self) -> String {
        format!(
            "trade for {} {}",
            self.count,
            soulbot_data::item_name(self.item)
        )
    }

    fn next(&mut self, ctx: &mut Ctx<'_>) -> Plan {
        let have = ctx.world.inventory.count(self.item);
        if have >= self.count {
            return Plan::Done;
        }
        if self.asked.len() >= TRADE_ASK {
            return Plan::Failed(self.why_not());
        }
        let traders = ctx.world.nearby_entities(SIGHT, |e| {
            matches!(e.name(), "villager" | "wandering_trader")
        });
        for e in &traders {
            let p = e.profession_name().unwrap_or("unknown");
            let p = if e.name() == "wandering_trader" {
                "wandering_trader"
            } else {
                p
            };
            self.met.insert(e.id, p.to_owned());
        }
        // The best chance first, the nearest among equals (the list is nearest first).
        let best = traders
            .iter()
            .filter(|e| !self.asked.contains(&e.id) && !crate::skills::avoided_mob(ctx, e.id))
            .map(|e| (self.chance(ctx, e), e.id, e.profession_name()))
            .filter(|(c, ..)| *c != Chance::No)
            .min_by_key(|(c, ..)| *c);
        if let Some((chance, id, profession)) = best {
            self.asked.push(id);
            let why = match chance {
                Chance::Sells => "its offers have it".to_owned(),
                Chance::Profession => format!("a {} sells it", profession.unwrap_or("trader")),
                _ => "its trades are not known yet".to_owned(),
            };
            ctx.out.decide(format!(
                "trade: asking villager {id} for {}: {why}",
                soulbot_data::item_name(self.item)
            ));
            return Plan::Skill(Box::new(
                Trade::new(id, self.item, self.count - have).reporting(self.seen.clone()),
            ));
        }
        if self.walks >= TRADE_WALKS {
            return Plan::Failed(self.why_not());
        }
        self.walks += 1;
        ctx.out.decide(format!(
            "trade: no trader here sells {}, looking further",
            soulbot_data::item_name(self.item)
        ));
        Plan::Skill(Box::new(Explore::surface(48, 1)))
    }

    fn finished(&mut self, skill: &str, status: &Status) {
        // A bought trade may be bought again (it restocks); asked again only when its
        // offers still have the item.
        if skill.starts_with("trade") && *status == Status::Done {
            self.asked.pop();
        }
    }

    fn keeps(&self, _data: &GameData) -> Vec<u16> {
        let emerald = soulbot_data::item("emerald").unwrap_or(0);
        vec![self.item, emerald]
    }
}
