//! Closed JSON Schema subset for provider-declared MCP objects.
use super::{ManifestError, bounded_text, optional, string_enum};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

const SCHEMA_BYTES: usize = 16 * 1024;
const MAX_PROPERTIES: usize = 128;
const MAX_ENUM: usize = 64;
const MAX_BOUND: u32 = 65_536;
const SAFE_INTEGER: u64 = 9_007_199_254_740_991;
const REPO_PATTERN: &str = r"^arthexis/(?!\.{1,2}$)[A-Za-z0-9_.-]{1,100}$";
const DIGEST_PATTERN: &str = "^[0-9a-f]{64}$";
const KEY_PATTERN: &str = "^[0-9a-f]{32}$";
const TASK_CURSOR: &str = r"^v1\.[0-9a-f]{16}\.[0-9a-f]{32}$";
const BOUNDED_CURSOR: &str = "^[A-Za-z0-9_-]+$";

fn annotation<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(d).map(Some)
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SchemaType {
    Object,
    Array,
    String,
    Boolean,
    Integer,
    Number,
    Null,
}

#[derive(Deserialize, Serialize)]
#[serde(untagged)]
enum AdditionalProperties {
    Boolean(bool),
    StringMap(#[serde(deserialize_with = "super::object")] StringMap),
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct StringMap {
    #[serde(rename = "type", deserialize_with = "string_enum")]
    kind: SchemaType,
}

impl AdditionalProperties {
    fn allows_unknown(&self) -> bool {
        matches!(self, Self::Boolean(true))
    }
}

fn valid_input_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    (1..=64).contains(&name.len())
        && bytes
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn string_map(object: &serde_json::Map<String, Value>) -> bool {
    object.len() <= 10
        && object.iter().all(|(name, value)| {
            valid_input_name(name)
                && value
                    .as_str()
                    .is_some_and(|text| text.chars().count() <= 200)
        })
}

#[derive(Deserialize, Serialize)]
#[serde(transparent)]
pub struct ProviderSchema(#[serde(deserialize_with = "super::object")] SchemaFields);

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SchemaFields {
    #[serde(rename = "type", deserialize_with = "string_enum")]
    kind: SchemaType,
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    title: Option<String>,
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    description: Option<String>,
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    properties: Option<BTreeMap<String, ProviderSchema>>,
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    required: Option<Vec<String>>,
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    additional_properties: Option<AdditionalProperties>,
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    items: Option<Box<ProviderSchema>>,
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    min_items: Option<u32>,
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    max_items: Option<u32>,
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    min_length: Option<u32>,
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    max_length: Option<u32>,
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    minimum: Option<serde_json::Number>,
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    maximum: Option<serde_json::Number>,
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    unique_items: Option<bool>,
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    pattern: Option<String>,
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    format: Option<String>,
    #[serde(
        rename = "default",
        default,
        deserialize_with = "annotation",
        skip_serializing_if = "Option::is_none"
    )]
    default_value: Option<Value>,
    #[serde(
        rename = "enum",
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    choices: Option<Vec<Value>>,
}

pub(super) fn check_wire(value: &Value) -> Result<(), ManifestError> {
    if serde_json::to_vec(value)
        .map_err(|_| ManifestError::Schema)?
        .len()
        > SCHEMA_BYTES
    {
        return Err(ManifestError::Size);
    }
    let schema: ProviderSchema =
        serde_json::from_value(value.clone()).map_err(|_| ManifestError::Schema)?;
    if schema.kind() != SchemaType::Object || !schema.valid() {
        return Err(ManifestError::Schema);
    }
    Ok(())
}

impl ProviderSchema {
    pub const fn kind(&self) -> SchemaType {
        self.0.kind
    }

    fn valid(&self) -> bool {
        self.0.valid()
    }

    /// Match an instance against this validated, closed vocabulary.
    pub fn accepts(&self, value: &Value) -> bool {
        let schema = &self.0;
        if schema.choices.as_ref().is_some_and(|choices| {
            !choices.iter().any(|choice| {
                if schema.kind == SchemaType::Number {
                    choice.as_f64() == value.as_f64()
                } else {
                    choice == value
                }
            })
        }) {
            return false;
        }
        match schema.kind {
            SchemaType::Object => value.as_object().is_some_and(|object| {
                if matches!(
                    schema.additional_properties.as_ref(),
                    Some(AdditionalProperties::StringMap(_))
                ) {
                    return string_map(object);
                }
                schema
                    .required
                    .as_ref()
                    .is_none_or(|names| names.iter().all(|name| object.contains_key(name)))
                    && object.iter().all(|(name, value)| {
                        schema
                            .properties
                            .as_ref()
                            .and_then(|props| props.get(name))
                            .map_or_else(
                                || {
                                    schema
                                        .additional_properties
                                        .as_ref()
                                        .is_none_or(AdditionalProperties::allows_unknown)
                                },
                                |property| property.accepts(value),
                            )
                    })
            }),
            SchemaType::Array => value.as_array().is_some_and(|items| {
                within(items.len(), schema.min_items, schema.max_items)
                    && (!schema.unique_items.unwrap_or(false) || unique(items))
                    && schema
                        .items
                        .as_ref()
                        .is_some_and(|rule| items.iter().all(|item| rule.accepts(item)))
            }),
            SchemaType::String => value.as_str().is_some_and(|string| {
                within(string.chars().count(), schema.min_length, schema.max_length)
                    && schema
                        .pattern
                        .as_deref()
                        .is_none_or(|p| matches_pattern(p, string))
                    && schema
                        .format
                        .as_deref()
                        .is_none_or(|f| f == "uuid" && uuid(string))
            }),
            SchemaType::Integer => value.as_i64().is_some_and(|n| {
                n.unsigned_abs() <= SAFE_INTEGER
                    && schema
                        .minimum
                        .as_ref()
                        .is_none_or(|b| b.as_i64().is_some_and(|b| n >= b))
                    && schema
                        .maximum
                        .as_ref()
                        .is_none_or(|b| b.as_i64().is_some_and(|b| n <= b))
            }),
            SchemaType::Number => value.as_f64().is_some_and(|n| {
                n.abs() <= SAFE_INTEGER as f64
                    && schema
                        .minimum
                        .as_ref()
                        .is_none_or(|b| b.as_f64().is_some_and(|b| n >= b))
                    && schema
                        .maximum
                        .as_ref()
                        .is_none_or(|b| b.as_f64().is_some_and(|b| n <= b))
            }),
            SchemaType::Boolean => value.is_boolean(),
            SchemaType::Null => value.is_null(),
        }
    }
}

impl SchemaFields {
    fn valid(&self) -> bool {
        if self.title.as_ref().is_some_and(|s| !bounded_text(s, 256))
            || self
                .description
                .as_ref()
                .is_some_and(|s| !bounded_text(s, 1024))
            || (self.kind != SchemaType::Object
                && (self.properties.is_some()
                    || self.required.is_some()
                    || self.additional_properties.is_some()))
            || (self.kind != SchemaType::Array
                && (self.items.is_some() || self.min_items.is_some() || self.max_items.is_some()))
            || (self.kind != SchemaType::String
                && (self.min_length.is_some() || self.max_length.is_some()))
            || (self.kind != SchemaType::Array && self.unique_items.is_some())
            || (self.kind != SchemaType::String
                && (self.pattern.is_some() || self.format.is_some()))
            || self
                .pattern
                .as_deref()
                .is_some_and(|p| !valid_pattern(p, self.min_length, self.max_length))
            || self.format.as_deref().is_some_and(|f| f != "uuid")
            || !valid_numeric_bounds(self.kind, self.minimum.as_ref(), self.maximum.as_ref())
            || !valid_bounds(self.min_items, self.max_items)
            || !valid_bounds(self.min_length, self.max_length)
            || self
                .choices
                .as_ref()
                .is_some_and(|v| !valid_enum(self.kind, v))
        {
            return false;
        }

        match self.kind {
            SchemaType::Object => self.valid_object(),
            SchemaType::Array => self.items.as_ref().is_some_and(|items| items.valid()),
            _ => true,
        }
    }

    fn valid_object(&self) -> bool {
        if let Some(AdditionalProperties::StringMap(rule)) = &self.additional_properties {
            return rule.kind == SchemaType::String
                && self.properties.as_ref().is_none_or(BTreeMap::is_empty)
                && self.required.as_ref().is_none_or(Vec::is_empty);
        }
        if self.properties.as_ref().is_some_and(|properties| {
            properties.len() > MAX_PROPERTIES
                || properties.iter().any(|(name, schema)| {
                    name.is_empty()
                        || name.len() > 128
                        || name.chars().any(char::is_control)
                        || !schema.valid()
                })
        }) {
            return false;
        }

        let mut required = BTreeSet::new();
        self.required.as_ref().is_none_or(|names| {
            names.iter().all(|name| {
                required.insert(name)
                    && self
                        .properties
                        .as_ref()
                        .is_some_and(|p| p.contains_key(name))
            })
        })
    }
}

fn valid_numeric_bounds(
    kind: SchemaType,
    min: Option<&serde_json::Number>,
    max: Option<&serde_json::Number>,
) -> bool {
    match kind {
        SchemaType::Integer => {
            min.is_none_or(|n| n.as_i64().is_some())
                && max.is_none_or(|n| n.as_i64().is_some())
                && match (min, max) {
                    (Some(a), Some(b)) => a.as_i64() <= b.as_i64(),
                    _ => true,
                }
        }
        SchemaType::Number => {
            min.is_none_or(|n| n.as_f64().is_some_and(|v| v.abs() <= SAFE_INTEGER as f64))
                && max.is_none_or(|n| n.as_f64().is_some_and(|v| v.abs() <= SAFE_INTEGER as f64))
                && match (min, max) {
                    (Some(a), Some(b)) => a.as_f64() <= b.as_f64(),
                    _ => true,
                }
        }
        _ => min.is_none() && max.is_none(),
    }
}

fn valid_pattern(pattern: &str, min: Option<u32>, max: Option<u32>) -> bool {
    match pattern {
        BOUNDED_CURSOR => {
            matches!((min, max), (Some(a), Some(b)) if a >= 1 && a <= b && b <= 768)
        }
        REPO_PATTERN | DIGEST_PATTERN | KEY_PATTERN | TASK_CURSOR => true,
        _ => false,
    }
}

fn lower_hex(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn matches_pattern(pattern: &str, value: &str) -> bool {
    match pattern {
        REPO_PATTERN => value.strip_prefix("arthexis/").is_some_and(|name| {
            (1..=100).contains(&name.len())
                && !matches!(name, "." | "..")
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
        }),
        DIGEST_PATTERN => lower_hex(value, 64),
        KEY_PATTERN => lower_hex(value, 32),
        TASK_CURSOR => value
            .strip_prefix("v1.")
            .and_then(|suffix| suffix.split_once('.'))
            .is_some_and(|(left, right)| lower_hex(left, 16) && lower_hex(right, 32)),
        BOUNDED_CURSOR => {
            (1..=768).contains(&value.len())
                && value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        }
        _ => false,
    }
}

fn uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

// A canonical numeric representation also treats 1 and 1.0 as duplicates.
// Rounding of numbers beyond the interoperable range is conservative (rejects).
fn normalize_numbers(value: &mut Value) {
    match value {
        Value::Number(number) => {
            if let Some(n) = number.as_f64()
                && let Some(canonical) =
                    serde_json::Number::from_f64(if n == 0.0 { 0.0 } else { n })
            {
                *number = canonical;
            }
        }
        Value::Array(items) => items.iter_mut().for_each(normalize_numbers),
        Value::Object(properties) => properties.values_mut().for_each(normalize_numbers),
        _ => {}
    }
}

fn unique(items: &[Value]) -> bool {
    let mut seen = BTreeSet::new();
    items.iter().all(|item| {
        let mut normalized = item.clone();
        normalize_numbers(&mut normalized);
        serde_json::to_vec(&normalized).is_ok_and(|key| seen.insert(key))
    })
}

fn within(length: usize, minimum: Option<u32>, maximum: Option<u32>) -> bool {
    minimum.is_none_or(|min| length >= min as usize)
        && maximum.is_none_or(|max| length <= max as usize)
}

fn valid_bounds(minimum: Option<u32>, maximum: Option<u32>) -> bool {
    minimum.unwrap_or(0) <= maximum.unwrap_or(MAX_BOUND) && maximum.unwrap_or(0) <= MAX_BOUND
}

fn valid_enum(kind: SchemaType, values: &[Value]) -> bool {
    !values.is_empty()
        && values.len() <= MAX_ENUM
        && values.iter().enumerate().all(|(index, value)| {
            // Restrict numeric enumeration to JSON integers within the exact
            // interoperable range, avoiding integer/float equality ambiguities.
            let valid = match kind {
                SchemaType::String => value.as_str().is_some_and(|s| s.len() <= 1024),
                SchemaType::Boolean => value.is_boolean(),
                SchemaType::Integer | SchemaType::Number => value
                    .as_i64()
                    .is_some_and(|n| n.unsigned_abs() <= 9_007_199_254_740_991),
                SchemaType::Null => value.is_null(),
                SchemaType::Object | SchemaType::Array => false,
            };
            valid && !values[..index].contains(value)
        })
}

#[cfg(test)]
mod invocation_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn provider_constraints_enforce_existing_contracts() {
        let declaration = json!({
            "type":"object","additionalProperties":false,
            "properties":{
                "id":{"type":"integer","minimum":1,"maximum":1_000_000_000_000_000_000_i64},
                "seconds":{"type":"integer","minimum":1,"maximum":300,"default":10},
                "sections":{"type":"array","items":{"type":"number"},"uniqueItems":true},
                "request":{"type":"string","format":"uuid"},
                "digest":{"type":"string","pattern":DIGEST_PATTERN},
                "repo":{"type":"string","pattern":REPO_PATTERN},
            }
        });
        check_wire(&declaration).unwrap();
        let schema: ProviderSchema = serde_json::from_value(declaration.clone()).unwrap();
        assert_eq!(serde_json::to_value(&schema).unwrap(), declaration);
        assert!(
            schema.accepts(&json!({"id":42,"seconds":300,"sections":[1,2.5],
            "request":"01234567-89ab-cdef-0123-456789abcdef",
            "digest":"a".repeat(64),"repo":"arthexis/repo"}))
        );
        assert!(schema.accepts(&json!({}))); // default does not insert a field
        for bad in [
            json!({"id":0}),
            json!({"id":1.0}),
            json!({"id":SAFE_INTEGER + 1}),
            json!({"seconds":301}),
            json!({"sections":[1,1.0]}),
            json!({"request":"not-a-uuid"}),
            json!({"digest":"A".repeat(64)}),
            json!({"repo":"arthexis/.."}),
            json!({"repo":"other/repo"}),
        ] {
            assert!(!schema.accepts(&bad), "{bad}");
        }
    }

    #[test]
    fn reviewed_string_map_retains_workflow_input_bounds() {
        let declaration = json!({
            "type":"object","properties":{"inputs":{"type":"object",
                "additionalProperties":{"type":"string"}}}
        });
        check_wire(&declaration).unwrap();
        let schema: ProviderSchema = serde_json::from_value(declaration.clone()).unwrap();
        assert_eq!(serde_json::to_value(&schema).unwrap(), declaration);
        assert!(schema.accepts(&json!({"inputs":{"a":"b","x-1":"text"}})));
        assert!(schema.accepts(&json!({"inputs":{}})));
        let many: serde_json::Map<String, Value> = (0..11)
            .map(|index| (format!("key{index}"), json!("value")))
            .collect();
        for rejected in [
            json!({"inputs":{"bad name":"x"}}),
            json!({"inputs":{"a":false}}),
            json!({"inputs":{"a":"x".repeat(201)}}),
            json!({"inputs":many}),
        ] {
            assert!(!schema.accepts(&rejected));
        }
        for rule in [
            json!({"type":"object","additionalProperties":{"type":"object"}}),
            json!({"type":"object","additionalProperties":["string"]}),
            json!({"type":"object","additionalProperties":{"type":"string","pattern":"."}}),
            json!({"type":"object","additionalProperties":{"type":"string"},
                "properties":{"a":{"type":"string"}}}),
        ] {
            assert!(check_wire(&json!({"type":"object","properties":{"x":rule}})).is_err());
        }
    }

    #[test]
    fn exact_cursor_and_key_patterns_and_bounds() {
        let declaration = json!({"type":"object","properties":{
            "key":{"type":"string","pattern":KEY_PATTERN},
            "task":{"type":"string","pattern":TASK_CURSOR},
            "page":{"type":"string","pattern":BOUNDED_CURSOR,"minLength":1,"maxLength":768}
        }});
        check_wire(&declaration).unwrap();
        let schema: ProviderSchema = serde_json::from_value(declaration).unwrap();
        let valid = json!({"key":"a".repeat(32),
            "task":format!("v1.{}.{}", "0".repeat(16), "b".repeat(32)),
            "page":"a_b-1"});
        assert!(schema.accepts(&valid));
        for value in [
            json!({"key":"a".repeat(31)}),
            json!({"key":"A".repeat(32)}),
            json!({"task":format!("v2.{}.{}", "0".repeat(16), "b".repeat(32))}),
            json!({"page":"a".repeat(769)}),
            json!({"page":""}),
            json!({"page":"abc/def"}),
        ] {
            assert!(!schema.accepts(&value));
        }
        for rule in [
            json!({"type":"string","pattern":BOUNDED_CURSOR}),
            json!({"type":"string","pattern":BOUNDED_CURSOR,"minLength":0,"maxLength":768}),
            json!({"type":"string","pattern":BOUNDED_CURSOR,"minLength":1,"maxLength":769}),
            json!({"type":"string","pattern":"^[0-9a-f]+$"}),
        ] {
            assert!(check_wire(&json!({"type":"object","properties":{"x":rule}})).is_err());
        }
    }

    #[test]
    fn malformed_constraints_fail_closed() {
        for rule in [
            json!({"type":"integer","minimum":true}),
            json!({"type":"integer","maximum":1.5}),
            json!({"type":"integer","minimum":2,"maximum":1}),
            json!({"type":"string","minimum":1}),
            json!({"type":"string","pattern":"(a+)+"}),
            json!({"type":"string","format":"uri"}),
            json!({"type":"integer","uniqueItems":true}),
            json!({"type":"array","items":{"type":"string"},"uniqueItems":1}),
        ] {
            assert!(check_wire(&json!({"type":"object","properties":{"x":rule}})).is_err());
        }
    }

    #[test]
    fn instance_matching_enforces_required_nested_and_closed_fields() {
        let declaration = json!({
            "type":"object","required":["items"],"additionalProperties":false,
            "properties":{"items":{"type":"array","minItems":1,"maxItems":2,
                "items":{"type":"object","required":["tag"],"additionalProperties":false,
                    "properties":{"tag":{"type":"string","minLength":1,"maxLength":1}}}}},
        });
        check_wire(&declaration).unwrap();
        let schema: ProviderSchema = serde_json::from_value(declaration).unwrap();
        assert!(schema.accepts(&json!({"items":[{"tag":"é"}]})));
        for rejected in [
            json!({"items":[]}),
            json!({"items":[{"tag":"xy"}]}),
            json!({"items":[{"tag":"x","extra":true}]}),
            json!({"items":[{}]}),
            json!({"items":[{"tag":"x"}],"extra":true}),
        ] {
            assert!(!schema.accepts(&rejected));
        }
    }
}
