//! Reject provably invalid tool calls before dispatch. This is a conservative
//! subset of JSON Schema. The client remains authoritative for references,
//! patterns, ambiguous unions and work beyond the local validation budget.

use std::fmt::{self, Display, Formatter};

use serde_json::{Map, Value};

const MAX_DEPTH: usize = 32;
const MAX_VISITS: usize = 16_384;

#[derive(Debug)]
enum Expected<'a> {
    Type(&'a Value),
    Choice(&'a [Value]),
    Alternatives(&'a [Value]),
    Bound(&'static str, u64),
    Required,
    Declared(Option<&'a Map<String, Value>>),
    Allowed,
}

/// No argument values are echoed. Allocate a path only on the error branch.
#[derive(Debug)]
pub struct Violation<'a> {
    path: Vec<Segment<'a>>,
    expected: Expected<'a>,
}

#[derive(Debug)]
enum Segment<'a> {
    Key(&'a str),
    Index(usize),
}

impl<'a> Violation<'a> {
    fn new(expected: Expected<'a>) -> Self {
        Self {
            path: Vec::new(),
            expected,
        }
    }

    fn at(mut self, part: Segment<'a>) -> Self {
        self.path.push(part);
        self
    }
}

impl Display for Violation<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        if self.path.is_empty() {
            f.write_str("arguments")?;
        }
        for (i, part) in self.path.iter().rev().enumerate() {
            match part {
                Segment::Key(k) => {
                    if i != 0 {
                        f.write_str(".")?;
                    }
                    f.write_str(&k[..k.floor_char_boundary(128)])?;
                }
                Segment::Index(n) => write!(f, "[{n}]")?,
            }
        }
        match self.expected {
            Expected::Required => f.write_str(": required field is missing"),
            Expected::Declared(properties) => {
                f.write_str(": unexpected field in a closed object")?;
                if let Some(fields) = properties {
                    f.write_str(". Declared keys")?;
                    for key in fields.keys().take(16) {
                        write!(f, " {}", &key[..key.floor_char_boundary(96)])?;
                    }
                }
                Ok(())
            }
            Expected::Allowed => f.write_str(": value forbidden by schema"),
            Expected::Bound(keyword, limit) => write!(f, ": expected {keyword} {limit}"),
            Expected::Type(ty) => write!(f, ": expected {ty}"),
            Expected::Choice(values) => {
                f.write_str(": expected one of ")?;
                for (i, v) in values.iter().take(12).enumerate() {
                    if i != 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{v}")?;
                }
                if values.len() > 12 {
                    f.write_str(", …")?;
                }
                Ok(())
            }
            Expected::Alternatives(branches) => {
                f.write_str(": expected one of the declared alternatives")?;
                for branch in branches.iter().take(6) {
                    if let Some(literal) = branch.get("const") {
                        write!(f, " ({literal})")?;
                    } else if let Some(required) = branch.get("required") {
                        write!(f, " (requires {required})")?;
                    } else if let Some(ty) = branch.get("type") {
                        write!(f, " ({ty})")?;
                    }
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for Violation<'_> {}

/// Validate a call after wire-level normalization, without editing the arguments.
pub fn validate<'a>(schema: &'a Value, arguments: &'a Value) -> Result<(), Violation<'a>> {
    let mut left = MAX_VISITS;
    check(schema, arguments, 0, &mut left)
}

fn matches_type(ty: &Value, value: &Value) -> bool {
    match ty.as_str() {
        Some("string") => value.is_string(),
        Some("boolean") => value.is_boolean(),
        Some("object") => value.is_object(),
        Some("array") => value.is_array(),
        Some("number") => value.is_number(),
        Some("integer") => value.as_f64().is_some_and(|n| n.fract() == 0.0),
        Some("null") => value.is_null(),
        _ => true,
    }
}

fn check<'a>(
    schema: &'a Value,
    value: &'a Value,
    depth: usize,
    left: &mut usize,
) -> Result<(), Violation<'a>> {
    if depth >= MAX_DEPTH || *left == 0 {
        return Ok(());
    }
    *left -= 1;
    if schema == &Value::Bool(false) {
        return Err(Violation::new(Expected::Allowed));
    }
    let Some(rules) = schema.as_object() else {
        return Ok(());
    };
    if rules.contains_key("$ref")
        || rules.contains_key("$dynamicRef")
        || (value.is_null() && rules.get("nullable").and_then(Value::as_bool) == Some(true))
    {
        return Ok(());
    }

    if let Some(ty) = rules.get("type") {
        let allowed = match ty {
            Value::Array(types) => types.iter().any(|t| matches_type(t, value)),
            t => matches_type(t, value),
        };
        if !allowed {
            return Err(Violation::new(Expected::Type(ty)));
        }
    }
    let matches = |v: &Value| v == value || (v.is_number() && v.as_f64() == value.as_f64());
    if let Some(literal) = rules.get("const")
        && !matches(literal)
    {
        return Err(Violation::new(Expected::Choice(std::slice::from_ref(
            literal,
        ))));
    }
    if let Some(choices) = rules.get("enum").and_then(Value::as_array)
        && !choices.iter().any(matches)
    {
        return Err(Violation::new(Expected::Choice(choices)));
    }
    for name in ["anyOf", "oneOf"] {
        if let Some(branches) = rules.get(name).and_then(Value::as_array)
            && !branches
                .iter()
                .any(|b| check(b, value, depth + 1, left).is_ok())
        {
            return Err(Violation::new(Expected::Alternatives(branches)));
        }
    }
    if let Some(branches) = rules.get("allOf").and_then(Value::as_array) {
        for branch in branches {
            if *left == 0 {
                break;
            }
            check(branch, value, depth + 1, left)?;
        }
    }
    match value {
        Value::Object(fields) => {
            if let Some(keys) = rules.get("required").and_then(Value::as_array) {
                for key in keys.iter().filter_map(Value::as_str) {
                    if !fields.contains_key(key) {
                        return Err(Violation::new(Expected::Required).at(Segment::Key(key)));
                    }
                }
            }
            let properties = rules.get("properties").and_then(Value::as_object);
            for (key, child) in fields {
                if *left == 0 {
                    break;
                }
                let field = Segment::Key(key);
                let sub = if let Some(sub) = properties.and_then(|props| props.get(key)) {
                    sub
                } else if !rules.contains_key("patternProperties")
                    && let Some(extra) = rules.get("additionalProperties")
                {
                    if extra == &Value::Bool(false) {
                        return Err(Violation::new(Expected::Declared(properties)).at(field));
                    }
                    extra
                } else {
                    continue;
                };
                check(sub, child, depth + 1, left).map_err(|e| e.at(field))?;
            }
        }
        Value::Array(items) => {
            bounds(rules, items.len(), "minItems", "maxItems")?;
            if let Some(sub) = rules.get("items").filter(|v| !v.is_array()) {
                let prefix = rules
                    .get("prefixItems")
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len);
                for (i, child) in items.iter().enumerate().skip(prefix) {
                    if *left == 0 {
                        break;
                    }
                    check(sub, child, depth + 1, left).map_err(|e| e.at(Segment::Index(i)))?;
                }
            }
        }
        Value::String(s) if rules.contains_key("minLength") || rules.contains_key("maxLength") => {
            bounds(rules, s.chars().count(), "minLength", "maxLength")?;
        }
        _ => {}
    }
    Ok(())
}

fn bounds(
    rules: &Map<String, Value>,
    length: usize,
    min: &'static str,
    max: &'static str,
) -> Result<(), Violation<'static>> {
    for (key, lower) in [(min, true), (max, false)] {
        if let Some(limit) = rules.get(key).and_then(Value::as_u64)
            && if lower {
                (length as u64) < limit
            } else {
                length as u64 > limit
            }
        {
            return Err(Violation::new(Expected::Bound(key, limit)));
        }
    }
    Ok(())
}
