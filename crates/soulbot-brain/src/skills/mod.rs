//! The skills: one concrete activity each.

mod craft;
mod dig;
mod interact;
mod movement;
mod place;
mod survival;

pub use craft::{ChestTransfer, Craft, Smelt};
pub use dig::{CollectDrops, Dig, Digger, MineBlock};
pub use interact::{Breed, Enchant, Farm, Fish, Trade, UsePortal};
pub use movement::{Explore, Flee, Follow, GoTo};
pub use place::{Place, PlaceNearby};
pub use survival::{Eat, Fight, Respawn, Sleep, Wait};
