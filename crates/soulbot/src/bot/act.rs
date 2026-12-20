//! Brain output to packets: actions, input keys, sprinting and movement, like the Vanilla
//! client sends them.

use soulbot_brain::{Action, Output};
use soulbot_net::out::{self, Command, DigAction, Keys, MoveFlags};
use soulbot_net::{BlockPos, Face};
use soulbot_world::sight::{self, Hit};

use super::Bot;

/// Squared distance after which the position is sent (`LocalPlayer.sendPosition`).
const MOVE_EPSILON_SQ: f64 = 2.0e-4 * 2.0e-4;
/// Ticks after which the position is sent even without movement.
const POSITION_REMINDER: u32 = 20;

impl Bot {
    fn next_sequence(&mut self) -> i32 {
        self.sequence = self.sequence.wrapping_add(1).max(1);
        self.sequence
    }

    fn rot(&self) -> [f32; 2] {
        [self.body.yaw, self.body.pitch]
    }

    /// What the crosshair hits now (`GameRenderer.pick`, blocks only).
    fn crosshair(&self) -> Option<Hit> {
        sight::crosshair(
            &self.world,
            self.body.eye(),
            self.body.yaw,
            self.body.pitch,
            sight::BLOCK_REACH,
        )
    }

    /// Why a client could not do the action where it looks now, if it could not: blocks
    /// are broken and used only where the view ray hits them first, entities only when no
    /// block is in front of them. A last check: skills aim before they act.
    fn out_of_view(&self, a: &Action, hit: Option<&Hit>) -> Option<String> {
        let block = |pos: BlockPos, face: Option<Face>| match hit {
            Some(h) if h.pos == pos && face.is_none_or(|f| f == h.face) => None,
            Some(h) => Some(format!("the view ray hits {} ({:?}) first", h.pos, h.face)),
            None => Some(format!("{pos} is not under the crosshair")),
        };
        match a {
            Action::Dig {
                action: DigAction::Start,
                pos,
                ..
            } => block(*pos, None),
            Action::UseOn { pos, face, .. } => block(*pos, Some(*face)),
            Action::Attack(id) | Action::Interact { entity: id, .. } => {
                let e = self.world.entities.get(id)?;
                let (min, max) = soulbot_brain::util::entity_box(e);
                let picked = sight::picks_box(
                    &self.world,
                    self.body.eye(),
                    self.body.yaw,
                    self.body.pitch,
                    min,
                    max,
                    sight::ENTITY_REACH,
                );
                (!picked).then(|| format!("{} {id} is not under the crosshair", e.name()))
            }
            _ => None,
        }
    }

    pub(super) fn action(&mut self, a: &Action) -> Result<(), String> {
        let aimed = matches!(
            a,
            Action::Dig {
                action: DigAction::Start,
                ..
            } | Action::UseOn { .. }
        );
        let hit = if aimed { self.crosshair() } else { None };
        if let Some(why) = self.out_of_view(a, hit.as_ref()) {
            self.log("note", format!("not sent: {}: {why}", a.describe()));
            return Ok(());
        }
        let tossed = match a {
            Action::DropOne | Action::DropStack => Some(self.world.inventory.main_hand().item),
            Action::Click {
                slot,
                mode: out::ClickMode::Throw,
                ..
            } if self.world.menu.is_none() => usize::try_from(*slot)
                .ok()
                .map(|s| self.world.inventory.get(s).item),
            _ => None,
        };
        if let Some(item) = tossed {
            let p = &mut self.world.player;
            p.tossed_at = Some(self.tick);
            p.tossed
                .retain(|&(i, t)| i != item && self.tick < t + soulbot_brain::skills::TOSSED_TICKS);
            p.tossed.push((item, self.tick));
        }
        if let Action::DropOne | Action::DropStack = a {
            self.world
                .inventory
                .drop_from_hand(matches!(a, Action::DropStack));
        }
        let body = match a {
            Action::Dig { action, pos, face } => {
                // The face the crosshair hits, as the client sends it.
                let face = hit.as_ref().map_or(face, |h| &h.face);
                let seq = match action {
                    DigAction::Start | DigAction::Stop => self.next_sequence(),
                    _ => 0,
                };
                if *action == DigAction::Stop {
                    // The client breaks the block at once; the server corrects it if refused.
                    self.world.set_block(*pos, 0);
                }
                out::player_action(*action, *pos, *face, seq)
            }
            Action::UseOn {
                hand,
                pos,
                face,
                cursor,
            } => {
                let seq = self.next_sequence();
                // The real hit point of the ray inside the block.
                let cursor = hit.as_ref().map_or(*cursor, Hit::cursor);
                out::use_item_on(*hand, *pos, *face, cursor, seq)
            }
            Action::UseItem(hand) => {
                let seq = self.next_sequence();
                out::use_item(*hand, seq, self.rot())
            }
            Action::ReleaseUse => out::player_action(
                DigAction::ReleaseUseItem,
                soulbot_net::BlockPos::new(0, 0, 0),
                soulbot_net::Face::Down,
                0,
            ),
            Action::Select(slot) => {
                self.world.inventory.selected = (*slot).min(8);
                out::set_carried_item(i16::from((*slot).min(8)))
            }
            Action::Click { slot, button, mode } => self.click(*slot, *button, *mode),
            Action::CloseMenu => {
                let id = self.world.menu.take().map_or(0, |m| m.id);
                out::container_close(id)
            }
            Action::Attack(e) => {
                let hand = self.world.inventory.main_hand().item;
                self.hits.attack(self.tick, &self.body, hand);
                if self.body.sprinting {
                    // A sprint hit knocks back and ends the sprint (`Player.attack`); the
                    // sprint key starts it again without a new packet, as in Vanilla.
                    self.body.sprinting = false;
                    self.body.velocity[0] *= 0.6;
                    self.body.velocity[2] *= 0.6;
                }
                out::attack(*e)
            }
            Action::Interact { entity, hand } => out::interact(*entity, *hand, false),
            Action::Chat(m) => out::chat(m),
            Action::Command(c) => out::chat_command(command_text(c)),
            Action::Respawn => out::respawn(),
            Action::MenuButton(b) => {
                out::container_button(self.world.menu.as_ref().map_or(0, |m| m.id), *b)
            }
            Action::SelectTrade(i) => out::select_trade(*i),
            Action::Rename(n) => out::rename_item(n),
            Action::SwapOffhand => out::player_action(
                DigAction::SwapOffhand,
                soulbot_net::BlockPos::new(0, 0, 0),
                soulbot_net::Face::Down,
                0,
            ),
            Action::DropOne => out::player_action(
                DigAction::DropOne,
                soulbot_net::BlockPos::new(0, 0, 0),
                soulbot_net::Face::Down,
                0,
            ),
            Action::DropStack => out::player_action(
                DigAction::DropAll,
                soulbot_net::BlockPos::new(0, 0, 0),
                soulbot_net::Face::Down,
                0,
            ),
            Action::Suggest(t) => {
                self.suggest_id += 1;
                out::command_suggestion(self.suggest_id, t)
            }
        };
        self.conn.queue_body(&body.0)?;
        // The arm swings after a hit, the first touch of a block and a use on a block, as
        // the Vanilla client sends it (others see the animation).
        let swings = matches!(
            a,
            Action::Attack(_)
                | Action::UseOn { .. }
                | Action::Dig {
                    action: DigAction::Start,
                    ..
                }
        );
        if swings {
            self.conn.queue_body(&out::punch().0)?;
        }
        Ok(())
    }

    /// A click without predicted slot changes: the server answers with the real contents,
    /// and skills wait for the new state id.
    fn click(&self, slot: i16, button: i8, mode: out::ClickMode) -> out::Body {
        let (id, state) = match &self.world.menu {
            Some(m) => (m.id, m.state_id),
            None => (0, self.world.inventory.state_id),
        };
        out::container_click(
            id,
            state,
            slot,
            button,
            mode,
            &[],
            &self.world.inventory.carried,
        )
    }

    /// `player_input` when the keys change, sprint commands when sprinting changes.
    pub(super) fn send_input(&mut self, o: &Output) -> Result<(), String> {
        let c = &o.controls;
        let (forward, strafe) = match self.human.as_ref().and_then(|h| h.shown()) {
            Some(head) => super::human::keys_for_head(c.forward, c.strafe, self.body.yaw, head[0]),
            None => (c.forward, c.strafe),
        };
        let keys = Keys {
            forward: forward > 0.0,
            backward: forward < 0.0,
            left: strafe > 0.0,
            right: strafe < 0.0,
            jump: c.jump,
            shift: c.sneak,
            sprint: c.sprint,
        };
        if keys.bits() != self.sent.keys {
            self.sent.keys = keys.bits();
            self.conn.queue_body(&out::player_input(keys).0)?;
        }
        Ok(())
    }

    /// Movement packets after the body moved (`LocalPlayer.sendPosition`).
    pub(super) fn send_position(&mut self) -> Result<(), String> {
        let id = self.world.player.entity_id;
        if self.body.sprinting != self.sent.sprinting {
            self.sent.sprinting = self.body.sprinting;
            let cmd = if self.body.sprinting {
                Command::StartSprinting
            } else {
                Command::StopSprinting
            };
            self.conn.queue_body(&out::player_command(id, cmd).0)?;
        }
        let p = self.body.pos;
        let d = [
            p[0] - self.sent.pos[0],
            p[1] - self.sent.pos[1],
            p[2] - self.sent.pos[2],
        ];
        self.sent.since_pos += 1;
        let moved = d[0] * d[0] + d[1] * d[1] + d[2] * d[2] > MOVE_EPSILON_SQ
            || self.sent.since_pos >= POSITION_REMINDER;
        // Others see the humanlike head; the body moves along its own yaw.
        let rot = self
            .human
            .as_ref()
            .and_then(|h| h.shown())
            .unwrap_or_else(|| self.rot());
        let rotated = rot != self.sent.rot;
        let flags = MoveFlags {
            on_ground: self.body.on_ground,
            horizontal_collision: self.body.horizontal_collision,
        };
        let body = if moved && rotated {
            Some(out::move_pos_rot(p, rot, flags))
        } else if moved {
            Some(out::move_pos(p, flags))
        } else if rotated {
            Some(out::move_rot(rot, flags))
        } else if flags.on_ground != self.sent.on_ground
            || flags.horizontal_collision != self.sent.collision
        {
            Some(out::move_status(flags))
        } else {
            None
        };
        if let Some(b) = body {
            self.conn.queue_body(&b.0)?;
        }
        if moved {
            self.sent.pos = p;
            self.sent.since_pos = 0;
        }
        if rotated {
            self.sent.rot = rot;
        }
        self.sent.on_ground = flags.on_ground;
        self.sent.collision = flags.horizontal_collision;
        Ok(())
    }
}

/// The command as the client sends it: one leading slash removed, so `//wand` stays `/wand`.
pub(super) fn command_text(c: &str) -> &str {
    c.strip_prefix('/').unwrap_or(c)
}

#[cfg(test)]
mod tests {
    use super::command_text;

    #[test]
    fn command_text_removes_one_slash_only() {
        assert_eq!(command_text("/tp a"), "tp a");
        assert_eq!(command_text("//wand"), "/wand");
        assert_eq!(command_text("say hi"), "say hi");
    }
}
