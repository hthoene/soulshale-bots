//! The skills: one concrete activity each.

mod combat;
mod craft;
mod dig;
mod follow;
mod give;
mod interact;
mod movement;
mod place;
mod survival;
mod unstuck;

pub use combat::{Fight, Retreat, is_threat, tactics};
pub use craft::{ChestTransfer, Craft, Smelt};
pub use dig::{CollectDrops, Dig, Digger, MineBlock};
pub use follow::Follow;
pub use give::Give;
pub use interact::{Breed, Enchant, Farm, Fish, Trade, UsePortal};
pub use movement::{Explore, GoTo};
pub use place::{Place, PlaceNearby};
pub use survival::{Eat, Respawn, Sleep, Wait};
pub use unstuck::Unstuck;
