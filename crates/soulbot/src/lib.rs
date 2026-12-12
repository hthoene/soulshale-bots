//! Seeded Minecraft Java test bots: the per-bot runtime ([`bot`]), the fleet behind the
//! control API ([`fleet`]), compare mode ([`compare`]), the fight test ([`arena`]) and the task rotation ([`tasks`]).

pub mod arena;
pub mod bot;
pub mod compare;
pub mod fleet;
pub mod memory;
pub mod scenario;
pub mod tasks;
