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

fn fields(input: &str, expected: usize, kind: &str) -> Result<Vec<String>, RecordError> {
    if input.len() > MAX_RECORD_BYTES {
        return Err(RecordError(format!(
            "{kind} record exceeds {MAX_RECORD_BYTES} bytes"
        )));
    }
    let parts: Vec<_> = input.split_whitespace().collect();
    if parts.len() != expected {
        return Err(RecordError(format!(
            "{kind} record requires {expected} fields, got {}",
            parts.len()
        )));
    }
    Ok(parts.into_iter().map(str::to_owned).collect())
}

fn fields_with_base64_tail(
    input: &str,
    expected: usize,
    kind: &str,
) -> Result<Vec<String>, RecordError> {
    if input.len() > MAX_RECORD_BYTES {
        return Err(RecordError(format!(
            "{kind} record exceeds {MAX_RECORD_BYTES} bytes"
        )));
    }
    let parts: Vec<_> = input
        .split(|c: char| c.is_whitespace() || c == '(' || c == ')')
        .filter(|part| !part.is_empty())
        .collect();
    let mut depth = 0u8;
    for character in input.chars() {
        match character {
            '(' => {
                depth = depth
                    .checked_add(1)
                    .filter(|level| *level <= 1)
                    .ok_or_else(|| RecordError("nested parentheses are not supported".into()))?;
            }
            ')' => {
                depth = depth
                    .checked_sub(1)
                    .ok_or_else(|| RecordError("unmatched closing parenthesis".into()))?;
            }
            _ => {}
        }
    }
    if depth != 0 {
        return Err(RecordError("unclosed parenthesized record".into()));
    }
    if parts.len() < expected {
        return Err(RecordError(format!(
            "{kind} record requires at least {expected} fields, got {}",
            parts.len()
        )));
    }
    if parts.len() > expected && !input.contains('(') {
        return Err(RecordError(format!(
            "{kind} record has extra fields outside a parenthesized base64 value"
        )));
    }
    let mut fields: Vec<String> = parts[..expected - 1]
        .iter()
        .map(|part| (*part).to_owned())
        .collect();
    fields.push(parts[expected - 1..].concat());
    Ok(fields)
}

fn name(value: &str) -> Result<String, RecordError> {
    if value.len() > 255 || value.is_empty() {
        return Err(RecordError("DNS name is empty or exceeds 255 bytes".into()));
    }
    if value == "." {
        return Ok(".".into());
    }
    let value = value.strip_suffix('.').unwrap_or(value);
    let labels: Vec<_> = value.split('.').collect();
    if !value.is_ascii()
        || labels
            .iter()
            .any(|label| label.is_empty() || label.len() > 63)
    {
        return Err(RecordError(format!("invalid DNS name: {value}")));
    }
    let wire_len = labels.iter().map(|label| label.len() + 1).sum::<usize>() + 1;
    if wire_len > 255 {
        return Err(RecordError(format!(
            "DNS name exceeds 255 wire bytes: {value}"
        )));
    }
    Ok(format!("{}.", value.to_ascii_lowercase()))
}

fn number<T: std::str::FromStr>(s: &str, field: &str) -> Result<T, RecordError> {
    s.parse()
        .map_err(|_| RecordError(format!("invalid {field}: {s}")))
}

fn dnssec_time(value: &str, field: &str) -> Result<u32, RecordError> {
    if let Ok(timestamp) = value.parse::<u32>() {
        return Ok(timestamp);
    }
    if value.len() != 14 || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(RecordError(format!("invalid {field}: {value}")));
    }
    let year = value[0..4].parse::<i64>().unwrap();
    let month = value[4..6].parse::<i64>().unwrap();
    let day = value[6..8].parse::<i64>().unwrap();
    let hour = value[8..10].parse::<i64>().unwrap();
    let minute = value[10..12].parse::<i64>().unwrap();
    let second = value[12..14].parse::<i64>().unwrap();
    let leap_year = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap_year => 29,
        2 => 28,
        _ => 0,
    };
    if day < 1 || day > days_in_month || hour > 23 || minute > 59 || second > 59 {
        return Err(RecordError(format!("invalid {field}: {value}")));
    }
    // Days since 1970-01-01, using Gregorian 400-year eras.
    let adjusted_year = year - i64::from(month <= 2);
    let era = adjusted_year.div_euclid(400);
    let year_of_era = adjusted_year - era * 400;
    let shifted_month = month + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    let timestamp = days * 86_400 + hour * 3_600 + minute * 60 + second;
    u32::try_from(timestamp)
        .map_err(|_| RecordError(format!("{field} outside DNSSEC time range: {value}")))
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
        let f = fields_with_base64_tail(input, 5, "DNSKEY")?;
        let flags: u16 = number(&f[1], "DNSKEY flags")?;
        let protocol: u8 = number(&f[2], "DNSKEY protocol")?;
        if protocol != 3 {
            return Err(RecordError(format!(
                "unsupported DNSKEY protocol {protocol}; expected 3"
            )));
        }
        Ok(Self {
            owner: name(&f[0])?,
            flags,
            protocol,
            algorithm: number(&f[3], "DNSKEY algorithm")?,
            public_key: decode_base64(&f[4], "DNSKEY public key", MAX_KEY_BYTES)?,
        })
    }
}

impl Ds {
    /// Parse `owner key-tag algorithm digest-type hexadecimal-digest`.
    pub fn parse(input: &str) -> Result<Self, RecordError> {
        let f = fields(input, 5, "DS")?;
        let digest = decode_hex(&f[4], "DS digest")?;
        if digest.is_empty() || digest.len() > 64 {
            return Err(RecordError("DS digest must contain 1..=64 bytes".into()));
        }
        Ok(Self {
            owner: name(&f[0])?,
            key_tag: number(&f[1], "DS key tag")?,
            algorithm: number(&f[2], "DS algorithm")?,
            digest_type: number(&f[3], "DS digest type")?,
            digest,
        })
    }
}

impl Rrsig {
    /// Parse `owner type algorithm labels original-ttl expiration inception key-tag signer base64-signature`.
    /// A parenthesized/folded signature in a zone-file record is accepted.
    pub fn parse(input: &str) -> Result<Self, RecordError> {
        let f = fields_with_base64_tail(input, 10, "RRSIG")?;
        Ok(Self {
            owner: name(&f[0])?,
            type_covered: f[1].to_ascii_uppercase(),
            algorithm: number(&f[2], "RRSIG algorithm")?,
            labels: number(&f[3], "RRSIG labels")?,
            original_ttl: number(&f[4], "RRSIG original TTL")?,
            expiration: dnssec_time(&f[5], "RRSIG expiration")?,
            inception: dnssec_time(&f[6], "RRSIG inception")?,
            key_tag: number(&f[7], "RRSIG key tag")?,
            signer_name: name(&f[8])?,
            signature: decode_base64(&f[9], "RRSIG signature", MAX_SIGNATURE_BYTES)?,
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
    let mut depth = 0u8;
    for ch in input.chars() {
        match ch {
            '(' => {
                depth = depth
                    .checked_add(1)
                    .filter(|level| *level <= 1)
                    .ok_or_else(|| RecordError("nested parentheses are not supported".into()))?;
            }
            ')' => {
                depth = depth
                    .checked_sub(1)
                    .ok_or_else(|| RecordError("unmatched closing parenthesis".into()))?;
            }
            _ => {}
        }
    }
    if depth != 0 {
        return Err(RecordError("unclosed parenthesized record".into()));
    }
    let parenthesized = input.contains('(');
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
    let minimum_fields = record_type + 1 + payload_count;
    let has_folded_base64 = matches!(kind.as_str(), "DNSKEY" | "RRSIG");
    if parts.len() < minimum_fields
        || (parts.len() != minimum_fields && (!parenthesized || !has_folded_base64))
    {
        return Err(RecordError(format!(
            "{kind} record has an incorrect field count (expected at least {minimum_fields}, got {})",
            parts.len()
        )));
    }
    let mut normalized_parts = vec![parts[0].to_owned()];
    if has_folded_base64 {
        normalized_parts.extend(
            parts[record_type + 1..record_type + payload_count]
                .iter()
                .map(|part| (*part).to_owned()),
        );
        normalized_parts.push(parts[record_type + payload_count..].concat());
    } else {
        normalized_parts.extend(
            parts[record_type + 1..record_type + 1 + payload_count]
                .iter()
                .map(|part| (*part).to_owned()),
        );
    }
    let normalized = normalized_parts.join(" ");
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

    #[test]
    fn reassembles_parenthesized_base64_and_rejects_overlong_wire_names() {
        let key = parse_record("example. DNSKEY 257 3 15 ( AQID BA== )").unwrap();
        let Record::Dnskey(key) = key else {
            panic!("expected DNSKEY");
        };
        assert_eq!(key.public_key, [1, 2, 3, 4]);

        let too_long = vec!["a".repeat(63); 4].join(".");
        let record = format!("{too_long} 257 3 15 AQID");
        assert!(parse_dnskey(&record)
            .unwrap_err()
            .to_string()
            .contains("wire bytes"));
    }

    #[test]
    fn parses_standard_calendar_rrsig_times() {
        let record = Rrsig::parse(
            "example. DNSKEY 15 1 3600 20261203000000 20261202000000 12345 example. AQ==",
        )
        .unwrap();
        assert_eq!(record.expiration, 1_796_256_000);
        assert_eq!(record.inception, 1_796_169_600);
        assert!(Rrsig::parse(
            "example. DNSKEY 15 1 3600 20260230000000 20261202000000 12345 example. AQ=="
        )
        .is_err());
    }
}
