//! Closed JSON Schema subset for provider-declared MCP objects.
use super::{ManifestError, bounded_text, optional, string_enum};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

const SCHEMA_BYTES: usize = 16 * 1024;
const MAX_PROPERTIES: usize = 128;
const MAX_ENUM: usize = 64;
const MAX_BOUND: u32 = 65_536;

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
    additional_properties: Option<bool>,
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
                                || schema.additional_properties.unwrap_or(true),
                                |property| property.accepts(value),
                            )
                    })
            }),
            SchemaType::Array => value.as_array().is_some_and(|items| {
                within(items.len(), schema.min_items, schema.max_items)
                    && schema
                        .items
                        .as_ref()
                        .is_some_and(|rule| items.iter().all(|item| rule.accepts(item)))
            }),
            SchemaType::String => value.as_str().is_some_and(|string| {
                within(string.chars().count(), schema.min_length, schema.max_length)
            }),
            SchemaType::Integer => value
                .as_i64()
                .is_some_and(|n| n.unsigned_abs() <= 9_007_199_254_740_991),
            SchemaType::Number => value
                .as_f64()
                .is_some_and(|n| n.abs() <= 9_007_199_254_740_991.0),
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
