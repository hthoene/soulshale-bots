//! Entities the bot can see.

use soulbot_net::ItemStack;

/// An entity tracked from `add_entity` and its movement packets.
#[derive(Debug, Clone)]
pub struct Entity {
    pub id: i32,
    pub uuid: u128,
    /// Entity type id.
    pub kind: u16,
    pub pos: [f64; 3],
    /// The bot tick of the last position the server sent (older positions may be stale).
    pub pos_tick: u64,
    pub velocity: [f64; 3],
    /// The stack of an item entity.
    pub item: Option<ItemStack>,
    pub pose: i32,
    /// Health of a living entity, once the server sent it.
    pub health: Option<f32>,
    /// Tick of the last time it was hurt (damage event), for fight decisions.
    pub hurt_tick: u64,
    /// Using an item (drawing a bow, charging a crossbow, drinking, blocking) since
    /// `using_since`.
    pub using_item: bool,
    pub using_since: u64,
    /// A mob that attacks (its target may be someone else).
    pub aggressive: bool,
    /// A creeper's fuse: 1 swelling, -1 calming down.
    pub swell: i32,
    /// A slime's or magma cube's size, once the server sent it (0: unknown).
    pub size: i32,
    /// The items in its main hand and offhand, once the server sent them (0: empty).
    pub hands: [Option<u16>; 2],
    /// Body yaw in degrees, as the server last sent it.
    pub yaw: f32,
    /// A villager's profession (`minecraft:villager_profession` id), once the server sent it.
    pub profession: Option<u16>,
    /// How far a shulker's shell is open (0 closed, up to 100).
    pub peek: u8,
    /// The entity a guardian aims its beam at (0: none).
    pub beam_target: i32,
    /// An area effect cloud's radius, once the server sent it (0: unknown).
    pub radius: f32,
    /// An ender dragon's phase (`EnderDragonPhase` id), once the server sent it.
    pub phase: Option<i32>,
}

impl Entity {
    pub fn info(&self) -> Option<&'static soulbot_data::tables::entity::EntityTypeInfo> {
        soulbot_data::tables::entity::ENTITY_TYPES.get(usize::from(self.kind))
    }

    pub fn name(&self) -> &'static str {
        soulbot_data::entity_name(self.kind)
    }

    /// Mob category (`monster`, `creature`, `misc`, …).
    pub fn category(&self) -> &'static str {
        self.info().map_or("misc", |i| i.category)
    }

    /// Living and hostile.
    pub fn is_hostile(&self) -> bool {
        self.category() == "monster"
    }

    pub fn is_living(&self) -> bool {
        self.info().is_some_and(|i| !i.attributes.is_empty())
    }

    pub fn is_player(&self) -> bool {
        self.name() == "player"
    }

    pub fn height(&self) -> f64 {
        self.info().map_or(1.0, |i| f64::from(i.height)) * self.scale()
    }

    pub fn width(&self) -> f64 {
        self.info().map_or(0.6, |i| f64::from(i.width)) * self.scale()
    }

    /// Slimes and magma cubes grow with their size (Vanilla scales their dimensions by it).
    fn scale(&self) -> f64 {
        if self.size > 0 {
            f64::from(self.size)
        } else {
            1.0
        }
    }

    /// Whether it splits and grows like a slime.
    pub fn is_slime(&self) -> bool {
        matches!(self.name(), "slime" | "magma_cube")
    }

    /// Centre of the bounding box.
    pub fn center(&self) -> [f64; 3] {
        [self.pos[0], self.pos[1] + self.height() / 2.0, self.pos[2]]
    }

    /// A villager's profession without the namespace (`farmer`, `none`, `nitwit`), once
    /// known.
    pub fn profession_name(&self) -> Option<&'static str> {
        let name = soulbot_data::tables::registry::VILLAGER_PROFESSION.name(self.profession?)?;
        Some(name.trim_start_matches("minecraft:"))
    }

    pub fn dist_sq(&self, p: [f64; 3]) -> f64 {
        let d = [self.pos[0] - p[0], self.pos[1] - p[1], self.pos[2] - p[2]];
        d[0] * d[0] + d[1] * d[1] + d[2] * d[2]
    }
}
