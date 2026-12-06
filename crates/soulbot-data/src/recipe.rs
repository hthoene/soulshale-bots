//! Recipes from the server jar: crafting (shaped, shapeless), cooking and stonecutting.

use serde_json::{Map, Value};

use crate::tags::TagSet;

/// One ingredient slot: any of these items.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ingredient(pub Vec<u16>);

impl Ingredient {
    pub fn matches(&self, item: u16) -> bool {
        self.0.contains(&item)
    }
}

/// What kind of station a recipe needs.
#[derive(Debug, Clone, PartialEq)]
pub enum RecipeKind {
    /// Crafting: `width` × `height` cells in row order (`None` = empty cell). Shapeless recipes
    /// are laid out row by row in the smallest square that fits.
    Crafting {
        width: u8,
        height: u8,
        cells: Vec<Option<Ingredient>>,
        shapeless: bool,
    },
    /// Furnace, smoker, blast furnace or campfire, with its station block name and cook time.
    Cooking {
        station: &'static str,
        input: Ingredient,
        cook_ticks: u32,
    },
    Stonecutting {
        input: Ingredient,
    },
}

/// A recipe and what it makes.
#[derive(Debug, Clone, PartialEq)]
pub struct Recipe {
    pub id: String,
    pub kind: RecipeKind,
    pub result: u16,
    pub count: u8,
}

impl Recipe {
    /// Whether the recipe fits the 2×2 grid of the player inventory.
    pub fn fits_inventory(&self) -> bool {
        matches!(self.kind, RecipeKind::Crafting { width, height, .. } if width <= 2 && height <= 2)
    }

    /// The ingredients with their counts per craft (alternatives merged by equality).
    pub fn ingredient_counts(&self) -> Vec<(Ingredient, u32)> {
        let mut out: Vec<(Ingredient, u32)> = Vec::new();
        let mut add = |ing: &Ingredient| match out.iter_mut().find(|(i, _)| i == ing) {
            Some((_, n)) => *n += 1,
            None => out.push((ing.clone(), 1)),
        };
        match &self.kind {
            RecipeKind::Crafting { cells, .. } => cells.iter().flatten().for_each(&mut add),
            RecipeKind::Cooking { input, .. } | RecipeKind::Stonecutting { input } => add(input),
        }
        out
    }
}

/// Parses every recipe that bots can use; others (smithing, special) are skipped.
pub fn parse_all(files: &Map<String, Value>, item_tags: &TagSet) -> Vec<Recipe> {
    let mut out: Vec<Recipe> = files
        .iter()
        .filter_map(|(id, v)| parse(id, v, item_tags))
        .collect();
    // Deterministic order regardless of the jar's file order.
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

fn parse(id: &str, v: &Value, tags: &TagSet) -> Option<Recipe> {
    let kind = v.get("type")?.as_str()?;
    let result = v.get("result")?;
    let result_item = crate::item(result.get("id")?.as_str()?)?;
    let count = result
        .get("count")
        .and_then(Value::as_u64)
        .and_then(|c| u8::try_from(c).ok())
        .unwrap_or(1);
    let kind = match kind {
        "minecraft:crafting_shaped" => shaped(v, tags)?,
        "minecraft:crafting_shapeless" => shapeless(v, tags)?,
        "minecraft:smelting"
        | "minecraft:smoking"
        | "minecraft:blasting"
        | "minecraft:campfire_cooking" => RecipeKind::Cooking {
            station: match kind {
                "minecraft:smoking" => "smoker",
                "minecraft:blasting" => "blast_furnace",
                "minecraft:campfire_cooking" => "campfire",
                _ => "furnace",
            },
            input: ingredient(v.get("ingredient")?, tags)?,
            cook_ticks: v
                .get("cookingtime")
                .and_then(Value::as_u64)
                .and_then(|t| u32::try_from(t).ok())
                .unwrap_or(200),
        },
        "minecraft:stonecutting" => RecipeKind::Stonecutting {
            input: ingredient(v.get("ingredient")?, tags)?,
        },
        _ => return None,
    };
    Some(Recipe {
        id: id.to_owned(),
        kind,
        result: result_item,
        count,
    })
}

fn shaped(v: &Value, tags: &TagSet) -> Option<RecipeKind> {
    let pattern: Vec<&str> = v
        .get("pattern")?
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let key = v.get("key")?.as_object()?;
    let height = u8::try_from(pattern.len()).ok()?;
    let width = u8::try_from(pattern.iter().map(|r| r.chars().count()).max()?).ok()?;
    let mut cells = Vec::with_capacity(usize::from(width) * usize::from(height));
    for row in &pattern {
        let mut n = 0;
        for c in row.chars() {
            n += 1;
            if c == ' ' {
                cells.push(None);
            } else {
                cells.push(Some(ingredient(key.get(&c.to_string())?, tags)?));
            }
        }
        for _ in n..usize::from(width) {
            cells.push(None);
        }
    }
    Some(RecipeKind::Crafting {
        width,
        height,
        cells,
        shapeless: false,
    })
}

fn shapeless(v: &Value, tags: &TagSet) -> Option<RecipeKind> {
    let ingredients: Vec<Ingredient> = v
        .get("ingredients")?
        .as_array()?
        .iter()
        .map(|i| ingredient(i, tags))
        .collect::<Option<_>>()?;
    let side: u8 = if ingredients.len() <= 1 {
        1
    } else if ingredients.len() <= 4 {
        2
    } else {
        3
    };
    let mut cells: Vec<Option<Ingredient>> = ingredients.into_iter().map(Some).collect();
    cells.resize(usize::from(side) * usize::from(side), None);
    Some(RecipeKind::Crafting {
        width: side,
        height: side,
        cells,
        shapeless: true,
    })
}

/// `"minecraft:stick"`, `"#minecraft:planks"` or a list of those.
fn ingredient(v: &Value, tags: &TagSet) -> Option<Ingredient> {
    let mut items = Vec::new();
    let mut add = |s: &str| {
        if let Some(tag) = s.strip_prefix('#') {
            items.extend_from_slice(tags.get(tag));
        } else if let Some(i) = crate::item(s) {
            items.push(i);
        }
    };
    match v {
        Value::String(s) => add(s),
        Value::Array(list) => list.iter().filter_map(Value::as_str).for_each(add),
        _ => return None,
    }
    items.sort_unstable();
    items.dedup();
    (!items.is_empty()).then_some(Ingredient(items))
}
