//! Reading the SNBT text `/data get` replies with (compounds, lists, strings, numbers with
//! their type suffix) into JSON: enough to read a player's inventory, equipment and position
//! from the server.

use serde_json::{Map, Value, json};

/// Parses SNBT; `None` when the text is not valid SNBT.
pub fn parse(text: &str) -> Option<Value> {
    let mut p = Parser {
        s: text.as_bytes(),
        i: 0,
    };
    let v = p.value()?;
    p.ws();
    (p.i == p.s.len()).then_some(v)
}

/// The data of a `/data get entity` reply (`<name> has the following entity data: <snbt>`).
pub fn entity_data(reply: &str) -> Option<Value> {
    let (_, data) = reply.split_once("entity data: ")?;
    parse(data.trim())
}

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
}

impl Parser<'_> {
    fn ws(&mut self) {
        while self.s.get(self.i).is_some_and(u8::is_ascii_whitespace) {
            self.i += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.ws();
        self.s.get(self.i).copied()
    }

    fn eat(&mut self, c: u8) -> bool {
        if self.peek() == Some(c) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn value(&mut self) -> Option<Value> {
        match self.peek()? {
            b'{' => self.compound(),
            b'[' => self.list(),
            b'"' | b'\'' => self.quoted().map(Value::String),
            _ => Some(scalar(&self.bare()?)),
        }
    }

    fn compound(&mut self) -> Option<Value> {
        self.i += 1;
        let mut m = Map::new();
        if self.eat(b'}') {
            return Some(Value::Object(m));
        }
        loop {
            let key = match self.peek()? {
                b'"' | b'\'' => self.quoted()?,
                _ => self.bare()?,
            };
            if !self.eat(b':') {
                return None;
            }
            m.insert(key, self.value()?);
            if self.eat(b'}') {
                return Some(Value::Object(m));
            }
            if !self.eat(b',') {
                return None;
            }
        }
    }

    fn list(&mut self) -> Option<Value> {
        self.i += 1;
        // Typed arrays: `[I; 1, 2]`, `[B; ...]`, `[L; ...]`.
        if let (Some(t), Some(b';')) = (self.s.get(self.i), self.s.get(self.i + 1))
            && matches!(t, b'I' | b'B' | b'L')
        {
            self.i += 2;
        }
        let mut v = Vec::new();
        if self.eat(b']') {
            return Some(Value::Array(v));
        }
        loop {
            v.push(self.value()?);
            if self.eat(b']') {
                return Some(Value::Array(v));
            }
            if !self.eat(b',') {
                return None;
            }
        }
    }

    fn quoted(&mut self) -> Option<String> {
        let q = *self.s.get(self.i)?;
        self.i += 1;
        let mut out = Vec::new();
        loop {
            let c = *self.s.get(self.i)?;
            self.i += 1;
            match c {
                b'\\' => {
                    out.push(*self.s.get(self.i)?);
                    self.i += 1;
                }
                _ if c == q => return String::from_utf8(out).ok(),
                _ => out.push(c),
            }
        }
    }

    fn bare(&mut self) -> Option<String> {
        self.ws();
        let start = self.i;
        while self
            .s
            .get(self.i)
            .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.' | b'+'))
        {
            self.i += 1;
        }
        let word = self.s.get(start..self.i)?;
        (!word.is_empty()).then(|| String::from_utf8_lossy(word).into_owned())
    }
}

/// A bare word: a number (type suffix dropped), a boolean, or the text itself.
fn scalar(word: &str) -> Value {
    let trimmed = word.trim_end_matches(['b', 'B', 's', 'S', 'l', 'L', 'f', 'F', 'd', 'D']);
    if let Ok(n) = trimmed.parse::<i64>() {
        return json!(n);
    }
    if let Ok(f) = trimmed.parse::<f64>() {
        return json!(f);
    }
    match word {
        "true" => json!(true),
        "false" => json!(false),
        _ => Value::String(word.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_an_inventory_reply() {
        let reply = r#"Arena01 has the following entity data: [{count: 3, Slot: 0b, id: "minecraft:oak_log"}, {Slot: 1b, id: "minecraft:stone_pickaxe", components: {"minecraft:damage": 4, "minecraft:custom_name": 'x\'y'}}]"#;
        let v = entity_data(reply).unwrap();
        assert_eq!(v[0]["id"], "minecraft:oak_log");
        assert_eq!(v[0]["count"], 3);
        assert_eq!(v[1]["components"]["minecraft:damage"], 4);
        assert_eq!(v[1]["components"]["minecraft:custom_name"], "x'y");
        let pos =
            entity_data("Arena01 has the following entity data: [12.5d, 64.0d, -3.25d]").unwrap();
        assert_eq!(pos[2], -3.25);
        assert_eq!(parse("[I; 1, -2]").unwrap(), json!([1, -2]));
        assert!(parse("{a: }").is_none());
    }
}
