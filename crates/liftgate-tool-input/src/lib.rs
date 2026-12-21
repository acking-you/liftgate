//! Early feedback for unambiguous constraints in client tool schemas.
//! The client retains full schema validation, including references and
//! alternatives. This check reads argument values without changing them.

use std::fmt;

use serde_json::{Map, Value};

#[derive(Debug)]
enum Segment<'a> {
    Key(&'a str),
    Index(usize),
}

#[derive(Debug)]
enum Expected<'a> {
    Type(&'a str),
    Choice(&'a Value),
    Bound(&'static str, u64),
    Required,
    UnknownKey,
}

/// Only an invalid call allocates a path. It never includes argument values.
#[derive(Debug)]
pub struct InvalidField<'a> {
    path: Vec<Segment<'a>>,
    expected: Expected<'a>,
}

impl<'a> InvalidField<'a> {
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

fn identifier(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

impl fmt::Display for InvalidField<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("arguments")?;
        for part in self.path.iter().rev() {
            match part {
                Segment::Key(k) if identifier(k) => write!(f, ".{k}")?,
                Segment::Key(_) => f.write_str("[…]")?,
                Segment::Index(i) => write!(f, "[{i}]")?,
            }
        }
        match self.expected {
            Expected::Type(name) => write!(f, " must be {name}"),
            Expected::Choice(values) => write!(f, " must be one of {values}"),
            Expected::Bound(key, n) => write!(f, " must satisfy {key}={n}"),
            Expected::Required => f.write_str(" is required"),
            Expected::UnknownKey => f.write_str(" is not a declared field"),
        }
    }
}

// The caller's schema parser limits nesting. Never follow a reference or
// infer a branch from the supplied argument.
fn simple(schema: &Value) -> bool {
    schema.is_object()
        && [
            "$ref",
            "$dynamicRef",
            "oneOf",
            "anyOf",
            "allOf",
            "if",
            "not",
        ]
        .iter()
        .all(|k| schema.get(k).is_none())
}

/// Check the fields of a normalized argument object. The gateway handles
/// top-level required fields separately, including harness-specific nulls.
pub fn check_fields<'a>(
    map: &'a Map<String, Value>,
    schema: &'a Value,
) -> Result<(), InvalidField<'a>> {
    if !simple(schema) {
        return Ok(());
    }
    let props = schema.get("properties").and_then(Value::as_object);
    let closed = schema.get("additionalProperties") == Some(&Value::Bool(false))
        && schema.get("patternProperties").is_none();
    for (name, value) in map {
        if let Some(field) = props.and_then(|p| p.get(name)) {
            check(value, field).map_err(|e| e.at(Segment::Key(name)))?;
        } else if closed {
            return Err(InvalidField::new(Expected::UnknownKey).at(Segment::Key(name)));
        }
    }
    Ok(())
}

fn check<'a>(value: &'a Value, schema: &'a Value) -> Result<(), InvalidField<'a>> {
    if !simple(schema)
        || (value.is_null() && schema.get("nullable").and_then(Value::as_bool) == Some(true))
    {
        return Ok(());
    }
    if let Some(kind) = schema.get("type").and_then(Value::as_str) {
        let valid = match kind {
            "string" => value.is_string(),
            "array" => value.is_array(),
            "object" => value.is_object(),
            "boolean" => value.is_boolean(),
            "number" => value.is_number(),
            "integer" => value.as_f64().is_some_and(|n| n.fract() == 0.0),
            "null" => value.is_null(),
            _ => return Ok(()),
        };
        if !valid {
            return Err(InvalidField::new(Expected::Type(kind)));
        }
    }
    if let Some(choices @ Value::Array(values)) = schema.get("enum")
        && !values.is_empty()
        && values.len() <= 12
        && values.iter().all(|v| v.as_str().is_some_and(identifier))
        && !values.contains(value)
    {
        return Err(InvalidField::new(Expected::Choice(choices)));
    }
    let bound = |key| schema.get(key).and_then(Value::as_u64);
    let size = |n: usize, min, max| {
        if let Some(low) = bound(min)
            && (n as u64) < low
        {
            return Err(InvalidField::new(Expected::Bound(min, low)));
        }
        if let Some(high) = bound(max)
            && (n as u64) > high
        {
            return Err(InvalidField::new(Expected::Bound(max, high)));
        }
        Ok(())
    };
    match value {
        Value::Object(map) => {
            if let Some(Value::Array(keys)) = schema.get("required") {
                for name in keys.iter().filter_map(Value::as_str) {
                    if !map.contains_key(name) {
                        return Err(InvalidField::new(Expected::Required).at(Segment::Key(name)));
                    }
                }
            }
            check_fields(map, schema)?;
        }
        Value::Array(values) => {
            size(values.len(), "minItems", "maxItems")?;
            if let Some(item) = schema.get("items")
                && item.is_object()
                && schema.get("prefixItems").is_none()
            {
                for (i, elem) in values.iter().enumerate() {
                    check(elem, item).map_err(|e| e.at(Segment::Index(i)))?;
                }
            }
        }
        Value::String(s) if bound("minLength").is_some() || bound("maxLength").is_some() => {
            size(s.chars().count(), "minLength", "maxLength")?;
        }
        _ => {}
    }
    Ok(())
}
