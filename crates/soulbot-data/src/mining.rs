//! Mining speed like Vanilla's `BlockBehaviour.getDestroyProgress` and `Player.getDestroySpeed`.

use soulshale_data::block::{BlockState, flags};
use soulshale_data::item::{BlockSet, ItemId, ToolRule};

use crate::GameData;

fn rule_matches(data: &GameData, rule: &ToolRule, block: u16) -> bool {
    match rule.blocks {
        BlockSet::Tag(tag) => data.block_in(tag, block),
        BlockSet::Blocks(ids) => ids.contains(&block),
    }
}

/// The mining speed of `tool` (an item id, 0 for an empty hand) on `state`.
pub fn tool_speed(data: &GameData, tool: u16, state: BlockState) -> f32 {
    let Some(info) = ItemId(tool).tool().filter(|_| tool != 0) else {
        return 1.0;
    };
    let block = state.block().0;
    info.rules
        .iter()
        .find(|r| r.speed.is_some() && rule_matches(data, r, block))
        .and_then(|r| r.speed)
        .unwrap_or(info.default_mining_speed)
}

/// Whether breaking `state` with `tool` drops something (Vanilla's
/// `Player.hasCorrectToolForDrops`).
pub fn is_correct_tool(data: &GameData, tool: u16, state: BlockState) -> bool {
    if !state.has(flags::REQUIRES_CORRECT_TOOL) {
        return true;
    }
    let Some(info) = ItemId(tool).tool().filter(|_| tool != 0) else {
        return false;
    };
    let block = state.block().0;
    info.rules
        .iter()
        .find(|r| r.correct_for_drops.is_some() && rule_matches(data, r, block))
        .and_then(|r| r.correct_for_drops)
        .unwrap_or(false)
}

/// Destroy progress per tick (≥ 1 breaks in one tick, 0 = unbreakable). `in_water`: eyes
/// under water without aqua affinity; `on_ground`: standing on the ground.
pub fn destroy_progress_per_tick(
    data: &GameData,
    tool: u16,
    state: BlockState,
    in_water: bool,
    on_ground: bool,
) -> f32 {
    let hardness = state.misc().destroy_speed;
    if hardness < 0.0 {
        return 0.0;
    }
    if hardness == 0.0 {
        return 1.0;
    }
    let mut speed = tool_speed(data, tool, state);
    if in_water {
        speed *= 0.2;
    }
    if !on_ground {
        speed /= 5.0;
    }
    let divisor = if is_correct_tool(data, tool, state) {
        30.0
    } else {
        100.0
    };
    speed / hardness / divisor
}

/// Ticks to break `state` with `tool` on the ground in air, `None` if it cannot be broken.
pub fn break_ticks(data: &GameData, tool: u16, state: BlockState) -> Option<u32> {
    let p = destroy_progress_per_tick(data, tool, state, false, true);
    if p <= 0.0 {
        return None;
    }
    if p >= 1.0 {
        return Some(1);
    }
    // ceil(1 / p) without float-to-int casts beyond the checked conversion.
    let ticks = (1.0 / p).ceil();
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "`p` is in 0..1 here, so `ticks` is at least 1 and capped at 100 000"
    )]
    let ticks = if ticks > 100_000.0 {
        100_000
    } else {
        ticks as u32
    };
    Some(ticks)
}
