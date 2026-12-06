//! The skills: one concrete activity each.

mod combat;
mod craft;
mod dig;
mod interact;
mod movement;
mod place;
mod survival;

pub use combat::{Fight, Retreat, is_threat, tactics};
pub use craft::{ChestTransfer, Craft, Smelt};
pub use dig::{CollectDrops, Dig, Digger, MineBlock};
pub use interact::{Breed, Enchant, Farm, Fish, Trade, UsePortal};
pub use movement::{Explore, Follow, GoTo};
pub use place::{Place, PlaceNearby};
pub use survival::{Eat, Respawn, Sleep, Wait};
