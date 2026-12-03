//! Bounded JSON schema parsing and declaration validation.

use crate::json::{parse_json, Value};
use std::collections::{BTreeMap, BTreeSet};

const MAX_INPUT_BYTES: usize = 1 << 20;
const MAX_RECORDS: usize = 256;
const MAX_FIELDS_PER_RECORD: usize = 4_096;
const MAX_TOTAL_FIELDS: usize = 65_536;
const MAX_PROFILES: usize = 32;
const MAX_ALIGNMENT: u64 = 1 << 20;

#[derive(Debug, Clone)]
pub struct Schema {
    pub root: Option<String>,
    pub records: BTreeMap<String, RecordDef>,
    pub profiles: BTreeMap<String, Profile>,
}

#[derive(Debug, Clone)]
pub struct RecordDef {
    pub fields: Vec<FieldDef>,
}

#[derive(Debug, Clone)]
pub struct FieldDef {
    pub name: String,
    pub ty: String,
    pub count: Option<u64>,
    pub align: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct Profile {
    pub endianness: Endianness,
    pub packing: Option<u64>,
    pub max_alignment: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Endianness {
    Little,
    Big,
}

/// Parse a schema document and reject declarations that could cause unbounded
/// work or ambiguous layouts. Array counts are represented as `u64` and are
/// never expanded into elements by the parser or layout engine.
pub fn parse_schema(input: &str) -> Result<Schema, String> {
    if input.len() > MAX_INPUT_BYTES {
        return Err(format!(
            "schema is larger than the {MAX_INPUT_BYTES}-byte input limit"
        ));
    }
    if input.trim().is_empty() {
        return Err("schema document is empty".to_owned());
    }

    let value = parse_json(input).map_err(|error| format!("invalid schema JSON: {error}"))?;
    let object = as_object(&value, "schema")?;
    reject_unknown(object, &["root", "records", "profiles"], "schema")?;

    let root = match object.get("root") {
        None | Some(Value::Null) => None,
        Some(value) => Some(as_string(value, "schema root")?.to_owned()),
    };

    let records_object = object
        .get("records")
        .ok_or_else(|| "schema must contain `records`".to_owned())?;
    let records_object = as_object(records_object, "schema `records`")?;
    if records_object.len() > MAX_RECORDS {
        return Err(format!("schema exceeds the {MAX_RECORDS}-record limit"));
    }
    let mut records = BTreeMap::new();
    for (name, value) in records_object {
        let record_object = as_object(value, &format!("record `{name}`"))?;
        reject_unknown(record_object, &["fields"], &format!("record `{name}`"))?;
        let fields_value = record_object
            .get("fields")
            .ok_or_else(|| format!("record `{name}` must contain `fields`"))?;
        let fields_array = as_array(fields_value, &format!("record `{name}` fields"))?;
        if fields_array.len() > MAX_FIELDS_PER_RECORD {
            return Err(format!(
                "record `{name}` exceeds the {MAX_FIELDS_PER_RECORD}-field limit"
            ));
        }
        let mut fields = Vec::with_capacity(fields_array.len());
        for (index, field_value) in fields_array.iter().enumerate() {
            fields.push(parse_field(field_value, name, index)?);
        }
        records.insert(name.to_owned(), RecordDef { fields });
    }

    let mut profiles = BTreeMap::new();
    if let Some(profiles_value) = object.get("profiles") {
        let profiles_object = as_object(profiles_value, "schema `profiles`")?;
        if profiles_object.len() > MAX_PROFILES {
            return Err(format!("schema exceeds the {MAX_PROFILES}-profile limit"));
        }
        for (name, profile_value) in profiles_object {
            profiles.insert(name.to_owned(), parse_profile(profile_value, name)?);
        }
    }

    let schema = Schema {
        root,
        records,
        profiles,
    };
    validate_schema(&schema)?;
    Ok(schema)
}

fn parse_field(value: &Value, record: &str, index: usize) -> Result<FieldDef, String> {
    let subject = format!("field {index} in record `{record}`");
    let object = as_object(value, &subject)?;
    reject_unknown(object, &["name", "type", "count", "align"], &subject)?;
    let name = required_string(object, "name", &subject)?.to_owned();
    let ty = required_string(object, "type", &subject)?.to_owned();
    let count = optional_u64(object, "count", &subject)?;
    let align = optional_u64(object, "align", &subject)?;
    Ok(FieldDef {
        name,
        ty,
        count,
        align,
    })
}

fn parse_profile(value: &Value, name: &str) -> Result<Profile, String> {
    let subject = format!("profile `{name}`");
    let object = as_object(value, &subject)?;
    reject_unknown(
        object,
        &["endianness", "packing", "max_alignment"],
        &subject,
    )?;
    let endianness = match required_string(object, "endianness", &subject)? {
        "little" => Endianness::Little,
        "big" => Endianness::Big,
        value => {
            return Err(format!(
                "{subject} endianness must be `little` or `big`, got `{value}`"
            ));
        }
    };
    Ok(Profile {
        endianness,
        packing: optional_u64(object, "packing", &subject)?,
        max_alignment: optional_u64(object, "max_alignment", &subject)?,
    })
}

fn validate_schema(schema: &Schema) -> Result<(), String> {
    if schema.records.is_empty() {
        return Err("schema must declare at least one record".to_owned());
    }
    if schema.records.len() > MAX_RECORDS {
        return Err(format!("schema exceeds the {MAX_RECORDS}-record limit"));
    }
    if schema.profiles.len() > MAX_PROFILES {
        return Err(format!("schema exceeds the {MAX_PROFILES}-profile limit"));
    }

    if let Some(root) = &schema.root {
        validate_identifier(root, "root record")?;
        if !schema.records.contains_key(root) {
            return Err(format!("root record `{root}` is not declared"));
        }
    }

    let mut total_fields = 0usize;
    for (record_name, record) in &schema.records {
        validate_identifier(record_name, "record name")?;
        if is_primitive(record_name) {
            return Err(format!(
                "record name `{record_name}` conflicts with a primitive type"
            ));
        }
        if record.fields.is_empty() {
            return Err(format!("record `{record_name}` has no fields"));
        }
        if record.fields.len() > MAX_FIELDS_PER_RECORD {
            return Err(format!(
                "record `{record_name}` exceeds the {MAX_FIELDS_PER_RECORD}-field limit"
            ));
        }
        total_fields = total_fields
            .checked_add(record.fields.len())
            .ok_or_else(|| "total field count overflow".to_owned())?;
        if total_fields > MAX_TOTAL_FIELDS {
            return Err(format!(
                "schema exceeds the {MAX_TOTAL_FIELDS}-field total limit"
            ));
        }

        let mut field_names = BTreeSet::new();
        for field in &record.fields {
            validate_identifier(&field.name, "field name")?;
            if !field_names.insert(&field.name) {
                return Err(format!(
                    "record `{record_name}` declares field `{}` more than once",
                    field.name
                ));
            }
            if !is_primitive(&field.ty) && !schema.records.contains_key(&field.ty) {
                return Err(format!(
                    "field `{}.{}` references unknown type `{}`",
                    record_name, field.name, field.ty
                ));
            }
            if field.count == Some(0) {
                return Err(format!(
                    "field `{}.{}` has a zero-length array",
                    record_name, field.name
                ));
            }
            if let Some(alignment) = field.align {
                validate_alignment(
                    alignment,
                    &format!("field `{}.{}`", record_name, field.name),
                )?;
            }
        }
    }

    for (name, profile) in &schema.profiles {
        validate_identifier(name, "profile name")?;
        if let Some(packing) = profile.packing {
            validate_alignment(packing, &format!("profile `{name}` packing"))?;
        }
        if let Some(alignment) = profile.max_alignment {
            validate_alignment(alignment, &format!("profile `{name}` maximum alignment"))?;
        }
    }

    Ok(())
}

fn validate_alignment(value: u64, subject: &str) -> Result<(), String> {
    if value == 0 || !value.is_power_of_two() || value > MAX_ALIGNMENT {
        return Err(format!(
            "{subject} alignment must be a power of two from 1 through {MAX_ALIGNMENT}"
        ));
    }
    Ok(())
}

fn validate_identifier(value: &str, subject: &str) -> Result<(), String> {
    let mut bytes = value.bytes();
    let first = bytes.next();
    let starts_valid = matches!(first, Some(byte) if byte.is_ascii_alphabetic() || byte == b'_');
    if !starts_valid || !bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_') {
        return Err(format!(
            "{subject} `{value}` must match [A-Za-z_][A-Za-z0-9_]*"
        ));
    }
    Ok(())
}

fn as_object<'a>(value: &'a Value, subject: &str) -> Result<&'a BTreeMap<String, Value>, String> {
    match value {
        Value::Object(object) => Ok(object),
        _ => Err(format!("{subject} must be a JSON object")),
    }
}

fn as_array<'a>(value: &'a Value, subject: &str) -> Result<&'a [Value], String> {
    match value {
        Value::Array(array) => Ok(array),
        _ => Err(format!("{subject} must be a JSON array")),
    }
}

fn as_string<'a>(value: &'a Value, subject: &str) -> Result<&'a str, String> {
    match value {
        Value::String(string) => Ok(string),
        _ => Err(format!("{subject} must be a string")),
    }
}

fn required_string<'a>(
    object: &'a BTreeMap<String, Value>,
    key: &str,
    subject: &str,
) -> Result<&'a str, String> {
    let value = object
        .get(key)
        .ok_or_else(|| format!("{subject} must contain `{key}`"))?;
    as_string(value, &format!("{subject} `{key}`"))
}

fn optional_u64(
    object: &BTreeMap<String, Value>,
    key: &str,
    subject: &str,
) -> Result<Option<u64>, String> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => Ok(Some(*number)),
        Some(_) => Err(format!("{subject} `{key}` must be an unsigned integer")),
    }
}

fn reject_unknown(
    object: &BTreeMap<String, Value>,
    allowed: &[&str],
    subject: &str,
) -> Result<(), String> {
    if let Some(key) = object.keys().find(|key| !allowed.contains(&key.as_str())) {
        return Err(format!("{subject} has unknown property `{key}`"));
    }
    Ok(())
}

pub fn is_primitive(name: &str) -> bool {
    matches!(
        name,
        "bool"
            | "u8"
            | "i8"
            | "u16"
            | "i16"
            | "u32"
            | "i32"
            | "u64"
            | "i64"
            | "u128"
            | "i128"
            | "f32"
            | "f64"
    )
}
