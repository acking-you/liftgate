//! Early feedback for unambiguous constraints in client tool schemas.
//! The client retains full schema validation, including references and
//! branch selection. This check reads argument values without changing them.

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
    UnknownKey(Option<&'a Map<String, Value>>),
    MissingAlternatives(&'a [Value]),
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
            Expected::UnknownKey(properties) => {
                f.write_str(" is not a declared field")?;
                if let Some(props) = properties {
                    for (i, key) in props.keys().filter(|k| identifier(k)).take(12).enumerate() {
                        if i == 0 {
                            f.write_str(". Declared keys")?;
                        }
                        write!(f, " {key}")?;
                    }
                }
                Ok(())
            }
            Expected::MissingAlternatives(branches) => {
                f.write_str(" requires one of")?;
                for key in branches.iter().filter_map(single_required_key) {
                    write!(f, " {key}")?;
                }
                Ok(())
            }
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

fn single_required_key(branch: &Value) -> Option<&str> {
    let [Value::String(key)] = branch.get("required")?.as_array()?.as_slice() else {
        return None;
    };
    (simple(branch) && identifier(key)).then_some(key)
}

/// Check the fields of a normalized argument object. The gateway handles
/// top-level required fields separately, including harness-specific nulls.
pub fn check_fields<'a>(
    map: &'a Map<String, Value>,
    schema: &'a Value,
) -> Result<(), InvalidField<'a>> {
    let mut visits = 16_384;
    check_object(map, schema, 0, &mut visits)
}

fn check_object<'a>(
    map: &'a Map<String, Value>,
    schema: &'a Value,
    depth: usize,
    visits: &mut usize,
) -> Result<(), InvalidField<'a>> {
    if !simple(schema) {
        return Ok(());
    }
    let props = schema.get("properties").and_then(Value::as_object);
    let closed = schema.get("additionalProperties") == Some(&Value::Bool(false))
        && schema.get("patternProperties").is_none();
    for (name, value) in map {
        if *visits == 0 {
            break;
        }
        if let Some(field) = props.and_then(|p| p.get(name)) {
            check(value, field, depth + 1, visits).map_err(|e| e.at(Segment::Key(name)))?;
        } else if closed {
            return Err(InvalidField::new(Expected::UnknownKey(props)).at(Segment::Key(name)));
        }
    }
    Ok(())
}

fn check<'a>(
    value: &'a Value,
    schema: &'a Value,
    depth: usize,
    visits: &mut usize,
) -> Result<(), InvalidField<'a>> {
    if depth >= 32 || *visits == 0 {
        return Ok(());
    }
    *visits -= 1;
    let is_simple = simple(schema);
    if (!is_simple && (schema.get("$ref").is_some() || schema.get("$dynamicRef").is_some()))
        || (value.is_null() && schema.get("nullable").and_then(Value::as_bool) == Some(true))
    {
        return Ok(());
    }
    // An explicit outer type applies regardless of which alternative matches.
    // A required-key rule alone cannot exclude a non-object.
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
    if !is_simple {
        // Report an impossible object only if every branch requires a
        // missing key. Never select a branch or edit the supplied value.
        if let Value::Object(fields) = value
            && let Some(Value::Array(branches)) =
                schema.get("anyOf").or_else(|| schema.get("oneOf"))
            && (1..=6).contains(&branches.len())
            && branches.iter().all(|branch| {
                single_required_key(branch).is_some_and(|key| !fields.contains_key(key))
            })
        {
            return Err(InvalidField::new(Expected::MissingAlternatives(branches)));
        }
        return Ok(());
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
            check_object(map, schema, depth, visits)?;
        }
        Value::Array(values) => {
            size(values.len(), "minItems", "maxItems")?;
            if let Some(item) = schema.get("items")
                && item.is_object()
                && schema.get("prefixItems").is_none()
            {
                for (i, elem) in values.iter().enumerate() {
                    if *visits == 0 {
                        break;
                    }
                    check(elem, item, depth + 1, visits).map_err(|e| e.at(Segment::Index(i)))?;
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
