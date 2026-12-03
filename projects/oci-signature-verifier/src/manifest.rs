use serde::de::{MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Number, Value};
use sha2::{Digest, Sha256, Sha512};
use std::collections::{HashMap, HashSet};
use std::fmt;

const OCI_MANIFEST: &str = "application/vnd.oci.image.manifest.v1+json";
const OCI_INDEX: &str = "application/vnd.oci.image.index.v1+json";
const DOCKER_MANIFEST: &str = "application/vnd.docker.distribution.manifest.v2+json";
const DOCKER_INDEX: &str = "application/vnd.docker.distribution.manifest.list.v2+json";
const OCI_CONFIG: &str = "application/vnd.oci.image.config.v1+json";
const DOCKER_CONFIG: &str = "application/vnd.docker.container.image.v1+json";

const MAX_DOCUMENT_BYTES: usize = 16 * 1024 * 1024;
const MAX_REFERENCED_BYTES: usize = 64 * 1024 * 1024;
const MAX_DESCRIPTORS: usize = 100_000;
const MAX_DEPTH: usize = 32;

/// The verified canonical digest and the descriptor validation summary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManifestVerification {
    pub digest: String,
    pub media_type: String,
    pub descriptor_count: usize,
    pub canonical_bytes: Vec<u8>,
}

/// Validate an OCI or Docker schema-2 image manifest/index and every referenced blob.
///
/// `blobs` is keyed by the full OCI digest (for example `sha256:abcd...`). Index entries
/// are parsed recursively. Descriptor size and digest checks always use the referenced
/// blob bytes as stored; the returned root digest is over sorted-key compact JSON.
pub fn verify_manifest(
    raw: &[u8],
    blobs: &HashMap<String, Vec<u8>>,
) -> Result<ManifestVerification, String> {
    let mut state = ValidationState {
        blobs,
        descriptor_count: 0,
        referenced_bytes: 0,
    };
    let mut ancestry = Vec::new();
    state.visit_document(raw, None, 0, &mut ancestry)
}

struct ValidationState<'a> {
    blobs: &'a HashMap<String, Vec<u8>>,
    descriptor_count: usize,
    referenced_bytes: usize,
}

#[derive(Clone, Copy)]
enum DescriptorRole {
    Config,
    Layer,
    Manifest,
    Other,
}

impl ValidationState<'_> {
    fn visit_document(
        &mut self,
        raw: &[u8],
        expected_media_type: Option<&str>,
        depth: usize,
        ancestry: &mut Vec<String>,
    ) -> Result<ManifestVerification, String> {
        if depth > MAX_DEPTH {
            return Err(format!("manifest nesting exceeds {MAX_DEPTH}"));
        }
        if raw.len() > MAX_DOCUMENT_BYTES {
            return Err(format!("manifest exceeds {MAX_DOCUMENT_BYTES} bytes"));
        }

        let value = parse_strict_json(raw)?;
        let object = value
            .as_object()
            .ok_or_else(|| "manifest must be a JSON object".to_owned())?;
        let schema_version = object
            .get("schemaVersion")
            .and_then(Value::as_u64)
            .ok_or_else(|| "schemaVersion must be the integer 2".to_owned())?;
        if schema_version != 2 {
            return Err(format!("unsupported schemaVersion {schema_version}"));
        }

        let media_type = object
            .get("mediaType")
            .and_then(Value::as_str)
            .ok_or_else(|| "mediaType must be a string".to_owned())?;
        validate_media_type(media_type)?;
        if let Some(expected) = expected_media_type {
            if media_type != expected {
                return Err(format!(
                    "descriptor mediaType {expected:?} does not match child mediaType {media_type:?}"
                ));
            }
        }

        match media_type {
            OCI_MANIFEST | DOCKER_MANIFEST => {
                self.validate_image_manifest(object, depth, ancestry)?
            }
            OCI_INDEX | DOCKER_INDEX => self.validate_index(object, depth, ancestry)?,
            other => return Err(format!("unsupported manifest mediaType {other:?}")),
        }

        let mut canonical_bytes = Vec::with_capacity(raw.len());
        write_canonical_json(&value, &mut canonical_bytes)?;
        if canonical_bytes.len() > MAX_DOCUMENT_BYTES {
            return Err(format!(
                "canonical manifest exceeds {MAX_DOCUMENT_BYTES} bytes"
            ));
        }
        let digest = format!("sha256:{}", hex(&Sha256::digest(&canonical_bytes)));
        Ok(ManifestVerification {
            digest,
            media_type: media_type.to_owned(),
            descriptor_count: self.descriptor_count,
            canonical_bytes,
        })
    }

    fn validate_image_manifest(
        &mut self,
        object: &Map<String, Value>,
        depth: usize,
        ancestry: &mut Vec<String>,
    ) -> Result<(), String> {
        let config = object
            .get("config")
            .ok_or_else(|| "image manifest is missing config descriptor".to_owned())?;
        let config_descriptor = descriptor(config, "config")?;
        if config_descriptor.media_type != OCI_CONFIG
            && config_descriptor.media_type != DOCKER_CONFIG
        {
            return Err(format!(
                "unsupported image config mediaType {:?}",
                config_descriptor.media_type
            ));
        }
        self.validate_descriptor(config_descriptor, DescriptorRole::Config, depth, ancestry)?;

        let layers = object
            .get("layers")
            .and_then(Value::as_array)
            .ok_or_else(|| "image manifest layers must be an array".to_owned())?;
        for (index, layer) in layers.iter().enumerate() {
            let layer = descriptor(layer, &format!("layers[{index}]"))?;
            if !(layer
                .media_type
                .starts_with("application/vnd.oci.image.layer.")
                || layer
                    .media_type
                    .starts_with("application/vnd.oci.image.layer.nondistributable.")
                || layer
                    .media_type
                    .starts_with("application/vnd.docker.image.rootfs."))
            {
                return Err(format!(
                    "unsupported image layer mediaType {:?}",
                    layer.media_type
                ));
            }
            self.validate_descriptor(layer, DescriptorRole::Layer, depth, ancestry)?;
        }

        if let Some(subject) = object.get("subject") {
            let subject = descriptor(subject, "subject")?;
            self.validate_descriptor(subject, DescriptorRole::Other, depth, ancestry)?;
        }
        Ok(())
    }

    fn validate_index(
        &mut self,
        object: &Map<String, Value>,
        depth: usize,
        ancestry: &mut Vec<String>,
    ) -> Result<(), String> {
        let manifests = object
            .get("manifests")
            .and_then(Value::as_array)
            .ok_or_else(|| "image index manifests must be an array".to_owned())?;
        for (index, manifest) in manifests.iter().enumerate() {
            let child = descriptor(manifest, &format!("manifests[{index}]"))?;
            if !is_manifest_media_type(&child.media_type) {
                return Err(format!(
                    "index descriptor mediaType {:?} is not an image manifest or index",
                    child.media_type
                ));
            }
            self.validate_descriptor(child, DescriptorRole::Manifest, depth, ancestry)?;
        }
        if let Some(subject) = object.get("subject") {
            let subject = descriptor(subject, "subject")?;
            self.validate_descriptor(subject, DescriptorRole::Other, depth, ancestry)?;
        }
        Ok(())
    }

    fn validate_descriptor(
        &mut self,
        descriptor: ParsedDescriptor<'_>,
        role: DescriptorRole,
        depth: usize,
        ancestry: &mut Vec<String>,
    ) -> Result<(), String> {
        self.descriptor_count = self
            .descriptor_count
            .checked_add(1)
            .ok_or_else(|| "descriptor count overflow".to_owned())?;
        if self.descriptor_count > MAX_DESCRIPTORS {
            return Err(format!("descriptor count exceeds {MAX_DESCRIPTORS}"));
        }

        let bytes = self.blobs.get(descriptor.digest).ok_or_else(|| {
            format!(
                "missing content for descriptor digest {:?}",
                descriptor.digest
            )
        })?;
        if bytes.len() as u64 != descriptor.size {
            return Err(format!(
                "descriptor {:?} size mismatch: expected {}, got {}",
                descriptor.digest,
                descriptor.size,
                bytes.len()
            ));
        }
        self.referenced_bytes = self
            .referenced_bytes
            .checked_add(bytes.len())
            .ok_or_else(|| "referenced byte count overflow".to_owned())?;
        if self.referenced_bytes > MAX_REFERENCED_BYTES {
            return Err(format!(
                "referenced content exceeds {MAX_REFERENCED_BYTES} bytes"
            ));
        }
        verify_content_digest(descriptor.digest, bytes)?;

        if matches!(role, DescriptorRole::Manifest) || is_manifest_media_type(descriptor.media_type)
        {
            if ancestry.iter().any(|seen| seen == descriptor.digest) {
                return Err(format!(
                    "manifest descriptor cycle detected at {:?}",
                    descriptor.digest
                ));
            }
            ancestry.push(descriptor.digest.to_owned());
            let nested =
                self.visit_document(bytes, Some(descriptor.media_type), depth + 1, ancestry);
            ancestry.pop();
            nested?;
        }
        Ok(())
    }
}

struct ParsedDescriptor<'a> {
    media_type: &'a str,
    digest: &'a str,
    size: u64,
}

fn descriptor<'a>(value: &'a Value, path: &str) -> Result<ParsedDescriptor<'a>, String> {
    let object = value
        .as_object()
        .ok_or_else(|| format!("{path} must be a descriptor object"))?;
    let media_type = object
        .get("mediaType")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{path}.mediaType must be a string"))?;
    validate_media_type(media_type).map_err(|error| format!("{path}.{error}"))?;

    let digest = object
        .get("digest")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{path}.digest must be a string"))?;
    validate_digest_syntax(digest).map_err(|error| format!("{path}.{error}"))?;

    let size = object
        .get("size")
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("{path}.size must be a non-negative integer"))?;
    Ok(ParsedDescriptor {
        media_type,
        digest,
        size,
    })
}

fn is_manifest_media_type(media_type: &str) -> bool {
    matches!(
        media_type,
        OCI_MANIFEST | OCI_INDEX | DOCKER_MANIFEST | DOCKER_INDEX
    )
}

fn validate_media_type(media_type: &str) -> Result<(), String> {
    if media_type.len() > 255 || !media_type.is_ascii() {
        return Err("mediaType must be an ASCII MIME type no longer than 255 bytes".to_owned());
    }
    let mut parts = media_type.split('/');
    let type_part = parts.next().unwrap_or_default();
    let subtype = parts.next().unwrap_or_default();
    if type_part.is_empty()
        || subtype.is_empty()
        || parts.next().is_some()
        || !type_part.bytes().all(is_mime_token_byte)
        || !subtype.bytes().all(is_mime_token_byte)
    {
        return Err(format!("invalid mediaType {media_type:?}"));
    }
    Ok(())
}

fn is_mime_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

fn validate_digest_syntax(digest: &str) -> Result<(), String> {
    let (algorithm, encoded) = digest
        .split_once(':')
        .ok_or_else(|| format!("invalid digest {digest:?}: missing algorithm separator"))?;
    let expected_len = match algorithm {
        "sha256" => 64,
        "sha512" => 128,
        _ => return Err(format!("unsupported digest algorithm {algorithm:?}")),
    };
    if encoded.len() != expected_len
        || !encoded
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(format!("invalid {algorithm} digest encoding"));
    }
    Ok(())
}

fn verify_content_digest(expected: &str, bytes: &[u8]) -> Result<(), String> {
    validate_digest_syntax(expected)?;
    let (algorithm, _) = expected.split_once(':').expect("validated digest");
    let actual = match algorithm {
        "sha256" => format!("sha256:{}", hex(&Sha256::digest(bytes))),
        "sha512" => format!("sha512:{}", hex(&Sha512::digest(bytes))),
        _ => unreachable!("validated algorithm"),
    };
    if actual != expected {
        return Err(format!(
            "descriptor digest mismatch: expected {expected}, got {actual}"
        ));
    }
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 0x0f) as usize] as char);
    }
    output
}

fn write_canonical_json(value: &Value, output: &mut Vec<u8>) -> Result<(), String> {
    match value {
        Value::Null | Value::Bool(_) | Value::String(_) => {
            serde_json::to_writer(output, value).map_err(|error| error.to_string())?;
        }
        Value::Number(number) => {
            if number.is_f64() {
                return Err(
                    "canonical OCI documents may not contain non-integer numbers".to_owned(),
                );
            }
            serde_json::to_writer(output, number).map_err(|error| error.to_string())?;
        }
        Value::Array(items) => {
            output.push(b'[');
            for (index, item) in items.iter().enumerate() {
                if index != 0 {
                    output.push(b',');
                }
                write_canonical_json(item, output)?;
            }
            output.push(b']');
        }
        Value::Object(items) => {
            let mut entries: Vec<_> = items.iter().collect();
            entries.sort_unstable_by(|(left, _), (right, _)| left.cmp(right));
            output.push(b'{');
            for (index, (key, item)) in entries.into_iter().enumerate() {
                if index != 0 {
                    output.push(b',');
                }
                serde_json::to_writer(&mut *output, key).map_err(|error| error.to_string())?;
                output.push(b':');
                write_canonical_json(item, output)?;
            }
            output.push(b'}');
        }
    }
    Ok(())
}

fn parse_strict_json(raw: &[u8]) -> Result<Value, String> {
    let mut deserializer = serde_json::Deserializer::from_slice(raw);
    let value = StrictValue::deserialize(&mut deserializer)
        .map_err(|error| format!("invalid manifest JSON: {error}"))?;
    deserializer
        .end()
        .map_err(|error| format!("invalid trailing manifest data: {error}"))?;
    Ok(value.0)
}

struct StrictValue(Value);

impl<'de> Deserialize<'de> for StrictValue {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct StrictVisitor;

        impl<'de> Visitor<'de> for StrictVisitor {
            type Value = StrictValue;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON value without duplicate object keys")
            }

            fn visit_bool<E>(self, value: bool) -> Result<Self::Value, E> {
                Ok(StrictValue(Value::Bool(value)))
            }

            fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E> {
                Ok(StrictValue(Value::Number(Number::from(value))))
            }

            fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E> {
                Ok(StrictValue(Value::Number(Number::from(value))))
            }

            fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                Number::from_f64(value)
                    .map(Value::Number)
                    .map(StrictValue)
                    .ok_or_else(|| E::custom("non-finite JSON number"))
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                Ok(StrictValue(Value::String(value.to_owned())))
            }

            fn visit_string<E>(self, value: String) -> Result<Self::Value, E> {
                Ok(StrictValue(Value::String(value)))
            }

            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(StrictValue(Value::Null))
            }

            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(StrictValue(Value::Null))
            }

            fn visit_seq<A>(self, mut sequence: A) -> Result<Self::Value, A::Error>
            where
                A: SeqAccess<'de>,
            {
                let mut values = Vec::new();
                while let Some(value) = sequence.next_element::<StrictValue>()? {
                    values.push(value.0);
                }
                Ok(StrictValue(Value::Array(values)))
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                let mut values = Map::new();
                let mut seen = HashSet::new();
                while let Some(key) = map.next_key::<String>()? {
                    if !seen.insert(key.clone()) {
                        return Err(serde::de::Error::custom(format!(
                            "duplicate JSON object key {key:?}"
                        )));
                    }
                    let value = map.next_value::<StrictValue>()?;
                    values.insert(key, value.0);
                }
                Ok(StrictValue(Value::Object(values)))
            }
        }

        deserializer.deserialize_any(StrictVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn digest(bytes: &[u8]) -> String {
        format!("sha256:{}", hex(&Sha256::digest(bytes)))
    }

    fn image_manifest(config: &[u8]) -> Vec<u8> {
        format!(
            "{{\"schemaVersion\":2,\"mediaType\":\"{OCI_MANIFEST}\",\"config\":{{\"mediaType\":\"{OCI_CONFIG}\",\"digest\":\"{}\",\"size\":{}}},\"layers\":[]}}",
            digest(config),
            config.len()
        )
        .into_bytes()
    }

    #[test]
    fn canonical_digest_is_independent_of_json_whitespace_and_key_order() {
        let config = b"{}";
        let a = image_manifest(config);
        let b = format!(
            "{{ \"layers\" : [], \"config\" : {{ \"size\" : {}, \"digest\" : \"{}\", \"mediaType\" : \"{}\" }}, \"mediaType\" : \"{}\", \"schemaVersion\" : 2 }}",
            config.len(),
            digest(config),
            OCI_CONFIG,
            OCI_MANIFEST
        );
        let blobs = HashMap::from([(digest(config), config.to_vec())]);
        let left = verify_manifest(&a, &blobs).unwrap();
        let right = verify_manifest(b.as_bytes(), &blobs).unwrap();
        assert_eq!(left.digest, right.digest);
        assert_eq!(left.canonical_bytes, right.canonical_bytes);
        assert_eq!(left.descriptor_count, 1);
    }

    #[test]
    fn missing_or_tampered_descriptor_content_is_rejected() {
        let config = b"{}";
        let manifest = image_manifest(config);
        assert!(verify_manifest(&manifest, &HashMap::new())
            .unwrap_err()
            .contains("missing content"));

        let blobs = HashMap::from([(digest(config), b"{ }".to_vec())]);
        assert!(verify_manifest(&manifest, &blobs)
            .unwrap_err()
            .contains("size mismatch"));
    }

    #[test]
    fn index_recursively_checks_child_media_type_and_descriptors() {
        let config = b"{}";
        let child = image_manifest(config);
        let child_digest = digest(&child);
        let index = format!(
            "{{\"schemaVersion\":2,\"mediaType\":\"{OCI_INDEX}\",\"manifests\":[{{\"mediaType\":\"{OCI_MANIFEST}\",\"digest\":\"{child_digest}\",\"size\":{}}}]}}",
            child.len()
        );
        let blobs = HashMap::from([
            (digest(config), config.to_vec()),
            (child_digest.clone(), child.clone()),
        ]);
        let result = verify_manifest(index.as_bytes(), &blobs).unwrap();
        assert_eq!(result.media_type, OCI_INDEX);
        assert_eq!(result.descriptor_count, 2);

        let wrong_type_index = index.replace(OCI_MANIFEST, DOCKER_MANIFEST);
        assert!(verify_manifest(wrong_type_index.as_bytes(), &blobs)
            .unwrap_err()
            .contains("does not match child mediaType"));
    }

    #[test]
    fn duplicate_keys_and_non_integer_numbers_are_rejected() {
        let duplicate = format!(
            "{{\"schemaVersion\":2,\"schemaVersion\":2,\"mediaType\":\"{OCI_INDEX}\",\"manifests\":[]}}"
        );
        assert!(verify_manifest(duplicate.as_bytes(), &HashMap::new())
            .unwrap_err()
            .contains("duplicate JSON object key"));

        let float = format!(
            "{{\"schemaVersion\":2,\"mediaType\":\"{OCI_INDEX}\",\"manifests\":[],\"extra\":1.0}}"
        );
        assert!(verify_manifest(float.as_bytes(), &HashMap::new())
            .unwrap_err()
            .contains("non-integer numbers"));
    }
}
