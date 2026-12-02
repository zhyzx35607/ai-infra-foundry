//! Bounded parsers for the DNSSEC presentation record forms used by the validator.

use base64::{engine::general_purpose::STANDARD, Engine as _};
use std::fmt;

pub const MAX_RECORD_BYTES: usize = 65_535;
pub const MAX_KEY_BYTES: usize = 8_192;
pub const MAX_SIGNATURE_BYTES: usize = 8_192;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnsKey {
    pub owner: String,
    pub flags: u16,
    pub protocol: u8,
    pub algorithm: u8,
    pub public_key: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ds {
    pub owner: String,
    pub key_tag: u16,
    pub algorithm: u8,
    pub digest_type: u8,
    pub digest: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rrsig {
    pub owner: String,
    pub type_covered: String,
    pub algorithm: u8,
    pub labels: u8,
    pub original_ttl: u32,
    pub expiration: u32,
    pub inception: u32,
    pub key_tag: u16,
    pub signer_name: String,
    pub signature: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordError(pub String);

impl fmt::Display for RecordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for RecordError {}

fn fields<'a>(input: &'a str, expected: usize, kind: &str) -> Result<Vec<&'a str>, RecordError> {
    if input.len() > MAX_RECORD_BYTES {
        return Err(RecordError(format!(
            "{kind} record exceeds {MAX_RECORD_BYTES} bytes"
        )));
    }
    // Parentheses are used only for folding multiline base64 in zone files.
    let parts: Vec<_> = input
        .split(|c: char| c.is_whitespace() || c == '(' || c == ')')
        .filter(|part| !part.is_empty())
        .collect();
    if parts.len() != expected {
        return Err(RecordError(format!(
            "{kind} record requires {expected} fields, got {}",
            parts.len()
        )));
    }
    Ok(parts)
}

fn name(value: &str) -> Result<String, RecordError> {
    if value.len() > 255 || value.is_empty() {
        return Err(RecordError("DNS name is empty or exceeds 255 bytes".into()));
    }
    let value = value.trim_end_matches('.');
    if value.is_empty() {
        return Ok(".".into());
    }
    if value
        .split('.')
        .any(|label| label.is_empty() || label.len() > 63)
    {
        return Err(RecordError(format!("invalid DNS name: {value}")));
    }
    Ok(format!("{}.", value.to_ascii_lowercase()))
}

fn number<T: std::str::FromStr>(s: &str, field: &str) -> Result<T, RecordError> {
    s.parse()
        .map_err(|_| RecordError(format!("invalid {field}: {s}")))
}

fn decode_hex(s: &str, field: &str) -> Result<Vec<u8>, RecordError> {
    if !s.len().is_multiple_of(2) || s.len() > MAX_RECORD_BYTES {
        return Err(RecordError(format!(
            "{field} must be bounded, even-length hexadecimal"
        )));
    }
    (0..s.len())
        .step_by(2)
        .map(|i| {
            u8::from_str_radix(&s[i..i + 2], 16)
                .map_err(|_| RecordError(format!("invalid {field} hexadecimal")))
        })
        .collect()
}

fn decode_base64(s: &str, field: &str, max: usize) -> Result<Vec<u8>, RecordError> {
    let bytes = STANDARD
        .decode(s)
        .map_err(|_| RecordError(format!("invalid {field} base64")))?;
    if bytes.is_empty() || bytes.len() > max {
        return Err(RecordError(format!(
            "{field} must contain 1..={max} decoded bytes"
        )));
    }
    Ok(bytes)
}

impl DnsKey {
    /// Parse `owner flags protocol algorithm base64-public-key`.
    pub fn parse(input: &str) -> Result<Self, RecordError> {
        let f = fields(input, 5, "DNSKEY")?;
        let flags: u16 = number(f[1], "DNSKEY flags")?;
        let protocol: u8 = number(f[2], "DNSKEY protocol")?;
        if protocol != 3 {
            return Err(RecordError(format!(
                "unsupported DNSKEY protocol {protocol}; expected 3"
            )));
        }
        Ok(Self {
            owner: name(f[0])?,
            flags,
            protocol,
            algorithm: number(f[3], "DNSKEY algorithm")?,
            public_key: decode_base64(f[4], "DNSKEY public key", MAX_KEY_BYTES)?,
        })
    }
}

impl Ds {
    /// Parse `owner key-tag algorithm digest-type hexadecimal-digest`.
    pub fn parse(input: &str) -> Result<Self, RecordError> {
        let f = fields(input, 5, "DS")?;
        let digest = decode_hex(f[4], "DS digest")?;
        if digest.is_empty() || digest.len() > 64 {
            return Err(RecordError("DS digest must contain 1..=64 bytes".into()));
        }
        Ok(Self {
            owner: name(f[0])?,
            key_tag: number(f[1], "DS key tag")?,
            algorithm: number(f[2], "DS algorithm")?,
            digest_type: number(f[3], "DS digest type")?,
            digest,
        })
    }
}

impl Rrsig {
    /// Parse `owner type algorithm labels original-ttl expiration inception key-tag signer base64-signature`.
    /// A parenthesized/folded signature in a zone-file record is accepted.
    pub fn parse(input: &str) -> Result<Self, RecordError> {
        let f = fields(input, 10, "RRSIG")?;
        Ok(Self {
            owner: name(f[0])?,
            type_covered: f[1].to_ascii_uppercase(),
            algorithm: number(f[2], "RRSIG algorithm")?,
            labels: number(f[3], "RRSIG labels")?,
            original_ttl: number(f[4], "RRSIG original TTL")?,
            expiration: number(f[5], "RRSIG expiration")?,
            inception: number(f[6], "RRSIG inception")?,
            key_tag: number(f[7], "RRSIG key tag")?,
            signer_name: name(f[8])?,
            signature: decode_base64(f[9], "RRSIG signature", MAX_SIGNATURE_BYTES)?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Record {
    Dnskey(DnsKey),
    Ds(Ds),
    Rrsig(Rrsig),
}

pub fn parse_dnskey(input: &str) -> Result<DnsKey, RecordError> {
    DnsKey::parse(input)
}

pub fn parse_record(input: &str) -> Result<Record, RecordError> {
    if input.len() > MAX_RECORD_BYTES {
        return Err(RecordError(format!(
            "record exceeds {MAX_RECORD_BYTES} bytes"
        )));
    }
    let parts: Vec<_> = input
        .split(|c: char| c.is_whitespace() || c == '(' || c == ')')
        .filter(|part| !part.is_empty())
        .collect();
    let record_type = parts
        .iter()
        .take(4)
        .position(|part| {
            matches!(
                part.to_ascii_uppercase().as_str(),
                "DNSKEY" | "DS" | "RRSIG"
            )
        })
        .ok_or_else(|| {
            RecordError("record type is missing or preceded by too many fields".into())
        })?;
    let kind = parts[record_type].to_ascii_uppercase();
    let mut saw_ttl = false;
    let mut saw_class = false;
    for field in &parts[1..record_type] {
        if field.eq_ignore_ascii_case("IN") && !saw_class {
            saw_class = true;
        } else if field.parse::<u32>().is_ok() && !saw_ttl {
            saw_ttl = true;
        } else {
            return Err(RecordError(format!(
                "invalid optional TTL or class field: {field}"
            )));
        }
    }
    let payload_count = if kind == "RRSIG" { 9 } else { 4 };
    if parts.len() != record_type + 1 + payload_count {
        return Err(RecordError(format!(
            "{kind} record has an incorrect field count"
        )));
    }
    let normalized = std::iter::once(parts[0])
        .chain(parts.iter().skip(record_type + 1).copied())
        .collect::<Vec<_>>()
        .join(" ");
    match kind.as_str() {
        "DNSKEY" => DnsKey::parse(&normalized).map(Record::Dnskey),
        "DS" => Ds::parse(&normalized).map(Record::Ds),
        "RRSIG" => Rrsig::parse(&normalized).map(Record::Rrsig),
        _ => unreachable!(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_standard_zone_fields_with_optional_ttl_and_class() {
        let key = parse_record("example. 3600 IN DNSKEY 257 3 15 AAECAw==").unwrap();
        assert!(matches!(key, Record::Dnskey(_)));
        let ds = parse_record("example. IN DS 1234 15 2 0123456789abcdef").unwrap();
        assert!(matches!(ds, Record::Ds(_)));
    }
}
