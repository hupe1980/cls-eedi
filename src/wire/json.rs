//! One bounded pass over a message, from bytes to [`Node`].
//!
//! serde_json hands fractions and exponents over as `f64`, and its number type changes
//! for the whole build with `arbitrary_precision`. Reading the text directly keeps
//! integers exact, sees repeated members and never revisits a nested value.
use super::{decimal, object::Node, DecodeLimits};
use std::collections::BTreeMap;

/// Recursion bound for any configured depth.
const MAX_DEPTH: usize = 96;

/// Read one JSON value with nothing but whitespace around it.
pub(super) fn read(bytes: &[u8], limits: DecodeLimits) -> Option<Node> {
    let text = std::str::from_utf8(bytes).ok()?;
    let mut reader = Reader {
        text,
        at: 0,
        depth: limits.depth.min(MAX_DEPTH),
        entries: limits.entries_per_container,
    };
    let value = reader.value(0)?;
    (reader.next_token().is_none()).then_some(value)
}

struct Reader<'a> {
    text: &'a str,
    at: usize,
    depth: usize,
    entries: usize,
}

impl Reader<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    /// The first byte after whitespace, not consumed.
    fn next_token(&mut self) -> Option<u8> {
        while let Some(b' ' | b'\n' | b'\r' | b'\t') = self.peek() {
            self.at += 1;
        }
        self.peek()
    }

    fn eat(&mut self, token: u8) -> Option<()> {
        (self.next_token()? == token).then(|| self.at += 1)
    }

    fn value(&mut self, depth: usize) -> Option<Node> {
        if depth > self.depth {
            return None;
        }
        match self.next_token()? {
            b'{' => self.object(depth),
            b'[' => self.array(depth),
            b'"' => self.string().map(Node::String),
            b't' => self.word("true", Node::Bool(true)),
            b'f' => self.word("false", Node::Bool(false)),
            b'n' => self.word("null", Node::Null),
            b'-' | b'0'..=b'9' => self.number(),
            _ => None,
        }
    }

    fn word(&mut self, word: &str, node: Node) -> Option<Node> {
        self.text.as_bytes()[self.at..]
            .starts_with(word.as_bytes())
            .then(|| {
                self.at += word.len();
                node
            })
    }

    fn object(&mut self, depth: usize) -> Option<Node> {
        self.at += 1;
        let mut members = BTreeMap::new();
        if self.next_token()? == b'}' {
            self.at += 1;
            return Some(Node::Object(members));
        }
        loop {
            if members.len() == self.entries || self.next_token()? != b'"' {
                return None;
            }
            let name = self.string()?;
            self.eat(b':')?;
            let value = self.value(depth + 1)?;
            if members.insert(name, value).is_some() {
                return None;
            }
            match self.next_token()? {
                b',' => self.at += 1,
                b'}' => break,
                _ => return None,
            }
        }
        self.at += 1;
        Some(Node::Object(members))
    }

    fn array(&mut self, depth: usize) -> Option<Node> {
        self.at += 1;
        let mut items = Vec::new();
        if self.next_token()? == b']' {
            self.at += 1;
            return Some(Node::Array(items));
        }
        loop {
            if items.len() == self.entries {
                return None;
            }
            items.push(self.value(depth + 1)?);
            match self.next_token()? {
                b',' => self.at += 1,
                b']' => break,
                _ => return None,
            }
        }
        self.at += 1;
        Some(Node::Array(items))
    }

    fn string(&mut self) -> Option<String> {
        let start = self.at;
        self.at += 1;
        let mut escaped = false;
        loop {
            match self.peek()? {
                b'"' => break,
                b'\\' => {
                    escaped = true;
                    self.at += 2;
                }
                0..=0x1f => return None,
                _ => self.at += 1,
            }
        }
        self.at += 1;
        let token = &self.text[start..self.at];
        if escaped {
            serde_json::from_str(token).ok()
        } else {
            Some(token[1..token.len() - 1].to_owned())
        }
    }

    fn digits(&mut self) -> Option<()> {
        let start = self.at;
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.at += 1;
        }
        (self.at > start).then_some(())
    }

    fn number(&mut self) -> Option<Node> {
        let start = self.at;
        if self.peek() == Some(b'-') {
            self.at += 1;
        }
        if self.peek() == Some(b'0') {
            self.at += 1;
        } else {
            self.digits()?;
        }
        if self.peek() == Some(b'.') {
            self.at += 1;
            self.digits()?;
        }
        if let Some(b'e' | b'E') = self.peek() {
            self.at += 1;
            if let Some(b'+' | b'-') = self.peek() {
                self.at += 1;
            }
            self.digits()?;
        }
        Some(decimal::number(&self.text[start..self.at]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    const LIMITS: DecodeLimits = DecodeLimits {
        bytes: usize::MAX,
        depth: 32,
        entries_per_container: 256,
    };

    fn same(node: &Node, value: &Value) -> bool {
        match (node, value) {
            (Node::Null, Value::Null) => true,
            (Node::Bool(a), Value::Bool(b)) => a == b,
            (Node::String(a), Value::String(b)) => a == b,
            (Node::UInt(a), Value::Number(b)) => b
                .as_u64()
                .map_or(b.as_f64() == Some(*a as f64), |b| *a == b),
            (Node::Int(a), Value::Number(b)) => b
                .as_i64()
                .map_or(b.as_f64() == Some(*a as f64), |b| *a == b),
            (Node::Opaque, Value::Number(b)) => !b.is_i64() && !b.is_u64(),
            (Node::Array(a), Value::Array(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
            }
            (Node::Object(a), Value::Object(b)) => {
                a.len() == b.len() && a.iter().all(|(k, a)| b.get(k).is_some_and(|b| same(a, b)))
            }
            _ => false,
        }
    }

    // On mutated messages both parsers agree. A repeated member and a number
    // beyond f64 are the two intended differences.
    #[test]
    fn agrees_with_an_independent_parser() {
        const SEED: &str = r#"{"id":"a\u00e9\n\"\\","n":[0,-0,-17,4300.0,4.3e3,1E+2,2.5e-1,
            18446744073709551615,-9223372036854775808,1e300],"o":{"":{},"é":[ ],"t":true,"f":false},
            "z":null,"s":"\ud83d\ude00","e":""}"#;
        const ALPHABET: &[u8] = b"{}[]\",:\\/ \n\t0123456789+-.eEtrufalsn\x01\xc3\xa9\x7f";
        // A fixed linear congruential sequence keeps failures reproducible.
        let mut state = 0x2545_f491_4f6c_dd1du64;
        let mut random = |bound: usize| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) as usize % bound
        };
        let (mut valid, mut invalid) = (0, 0);
        for _ in 0..200_000 {
            let mut bytes = SEED.as_bytes().to_vec();
            for _ in 0..random(3) {
                let at = random(bytes.len());
                let byte = ALPHABET[random(ALPHABET.len())];
                match random(4) {
                    0 => bytes[at] = byte,
                    1 => bytes.insert(at, byte),
                    2 => drop(bytes.remove(at)),
                    _ => bytes.truncate(at.max(1)),
                }
            }
            let ours = read(&bytes, LIMITS);
            match serde_json::from_slice::<Value>(&bytes) {
                Ok(value) => {
                    valid += 1;
                    match ours {
                        Some(node) => assert!(same(&node, &value), "{bytes:?}"),
                        // Only a repeated member explains a refusal.
                        None => assert!(repeats_a_member(&bytes), "{bytes:?}"),
                    }
                }
                Err(error) => {
                    invalid += 1;
                    assert!(
                        ours.is_none() || error.to_string().starts_with("number out of range"),
                        "{bytes:?}"
                    );
                }
            }
        }
        assert!(valid > 1000 && invalid > 1000);
    }

    fn repeats_a_member(bytes: &[u8]) -> bool {
        use serde::de::{Deserialize, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
        struct Unique;
        impl<'de> Deserialize<'de> for Unique {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                struct Members;
                impl<'de> Visitor<'de> for Members {
                    type Value = Unique;
                    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                        f.write_str("JSON")
                    }
                    fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<Unique, A::Error> {
                        let mut names = std::collections::BTreeSet::new();
                        while let Some((name, _)) = a.next_entry::<String, Unique>()? {
                            if !names.insert(name) {
                                return Err(serde::de::Error::custom("repeated"));
                            }
                        }
                        Ok(Unique)
                    }
                    fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<Unique, A::Error> {
                        while a.next_element::<Unique>()?.is_some() {}
                        Ok(Unique)
                    }
                    fn visit_unit<E>(self) -> Result<Unique, E> {
                        Ok(Unique)
                    }
                    fn visit_bool<E>(self, _: bool) -> Result<Unique, E> {
                        Ok(Unique)
                    }
                    fn visit_i64<E>(self, _: i64) -> Result<Unique, E> {
                        Ok(Unique)
                    }
                    fn visit_u64<E>(self, _: u64) -> Result<Unique, E> {
                        Ok(Unique)
                    }
                    fn visit_f64<E>(self, _: f64) -> Result<Unique, E> {
                        Ok(Unique)
                    }
                    fn visit_str<E>(self, _: &str) -> Result<Unique, E> {
                        Ok(Unique)
                    }
                }
                d.deserialize_any(Members)
            }
        }
        serde_json::from_slice::<IgnoredAny>(bytes).is_ok()
            && serde_json::from_slice::<Unique>(bytes).is_err()
    }
    #[test]
    fn depth_and_entries_are_bounded() {
        let nested = |n: usize| format!("{}0{}", "[".repeat(n), "]".repeat(n));
        assert!(read(nested(32).as_bytes(), LIMITS).is_some());
        assert!(read(nested(33).as_bytes(), LIMITS).is_none());
        let deep = DecodeLimits {
            depth: usize::MAX,
            ..LIMITS
        };
        assert!(read(nested(96).as_bytes(), deep).is_some());
        assert!(read(nested(97).as_bytes(), deep).is_none());
        assert!(read("[".repeat(256 * 1024).as_bytes(), deep).is_none());
        let list = |n: usize| format!("[{}]", vec!["0"; n].join(","));
        assert!(read(list(256).as_bytes(), LIMITS).is_some());
        assert!(read(list(257).as_bytes(), LIMITS).is_none());
        let members = |n: usize| {
            let all: Vec<_> = (0..n).map(|i| format!("\"{i}\":0")).collect();
            format!("{{{}}}", all.join(","))
        };
        assert!(read(members(256).as_bytes(), LIMITS).is_some());
        assert!(read(members(257).as_bytes(), LIMITS).is_none());
    }
}
