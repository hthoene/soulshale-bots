//! Seeded Minecraft Java test bots: the per-bot runtime ([`bot`]), the fleet behind the
//! control API ([`fleet`]), compare mode ([`compare`]), the fight test ([`arena`]) and the task rotation ([`tasks`]).

pub mod arena;
pub mod bot;
pub mod compare;
pub mod fleet;
pub mod memory;
pub mod scenario;
pub mod tasks;

/// The centre of block column `v` for a command (`tp`, `summon`): `v + 0.5`. Writing `{v}.5`
/// instead puts a negative `v` into the next column (`-3.5` is in block `-4`), which can be
/// inside a wall or over a drop.
#[must_use]
pub fn centre(v: i32) -> f64 {
    f64::from(v) + 0.5
}

#[cfg(test)]
mod tests {
    #[test]
    fn centre_is_inside_the_block_for_negative_coordinates() {
        for v in [-177, -1, 0, 5] {
            let text = format!("{}", super::centre(v));
            assert_eq!(
                text.parse::<f64>().map(f64::floor),
                Ok(f64::from(v)),
                "{text}"
            );
        }
    }

    /// No command puts `.5` after a formatted integer (see [`super::centre`]).
    #[test]
    fn no_command_writes_a_half_after_an_integer() {
        fn walk(dir: &std::path::Path, found: &mut Vec<String>) {
            for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, found);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    let text = std::fs::read_to_string(&p).unwrap_or_default();
                    for (i, l) in text.lines().enumerate() {
                        if l.contains(concat!("}", ".5")) && !l.trim_start().starts_with("//") {
                            found.push(format!("{}:{}", p.display(), i + 1));
                        }
                    }
                }
            }
        }
        let mut found = Vec::new();
        walk(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut found,
        );
        assert!(found.is_empty(), "use centre(): {found:?}");
    }
}
