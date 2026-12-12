//! The skills: one concrete activity each.

mod bucket;
mod combat;
mod craft;
mod dig;
mod dive;
mod follow;
mod give;
mod interact;
mod movement;
mod place;
mod repair;
mod room;
mod seal;
mod survival;
mod unstuck;

pub use bucket::{FillBucket, PourBucket, is_source};
pub use combat::{
    Disengage, Fight, Retreat, Shelter, WayOut, assess, equip, fights_back, is_threat, line_clear,
    tactics, wants_equip,
};
pub use craft::{ChestTransfer, Craft, Smelt};
pub use dig::{
    CollectDrops, Dig, Digger, MineBlock, TOSSED_TICKS, avoided, avoided_mob,
    worth as worth_collecting,
};
pub use dive::SeaShaft;
pub use follow::Follow;
pub use give::Give;
pub(crate) use interact::Approach;
pub use interact::{Breed, Enchant, Farm, Fish, Trade, UsePortal};
pub use movement::{Explore, GoTo};
pub use place::{Place, PlaceNearby};
pub use repair::{AnvilRepair, Combine, MendInOffhand, TakeOff};
pub use room::{MakeRoom, Tidy, no_room_for, wants_tidy};
pub use seal::{SealWater, leak};
pub use survival::{Eat, Respawn, Sleep, Wait};
pub use unstuck::Unstuck;
