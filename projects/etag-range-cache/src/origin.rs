use bytes::Bytes;
use reqwest::header::{
    HeaderMap, HeaderName, HeaderValue, ACCEPT_ENCODING, CONTENT_ENCODING, CONTENT_LENGTH,
    CONTENT_RANGE, ETAG, IF_MATCH, RANGE, TRANSFER_ENCODING,
};
use reqwest::{Client, StatusCode, Url};
use std::ops::Range;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OriginMetadata {
    pub(crate) etag: String,
    pub(crate) len: u64,
}

#[derive(Clone, Debug, thiserror::Error, PartialEq, Eq)]
pub(crate) enum OriginError {
    #[error("origin object version changed during range fetch")]
    VersionChanged,
    #[error("invalid origin URL: {0}")]
    InvalidUrl(String),
    #[error("origin transport failed: {0}")]
    Transport(String),
    #[error("unsupported or malformed origin response: {0}")]
    InvalidResponse(String),
}

pub(crate) async fn metadata(client: &Client, url: &str) -> Result<OriginMetadata, OriginError> {
    let parsed_url = parse_http_url(url)?;
    let response = client
        .head(parsed_url.clone())
        .header(ACCEPT_ENCODING, "identity")
        .send()
        .await
        .map_err(|error| OriginError::Transport(error.to_string()))?;

    validate_response_url(&parsed_url, response.url())?;
    if response.status() != StatusCode::OK {
        return Err(OriginError::InvalidResponse(format!(
            "HEAD returned status {}",
            response.status()
        )));
    }

    let headers = response.headers();
    validate_identity_encoding(headers)?;
    if headers.contains_key(TRANSFER_ENCODING) {
        return Err(OriginError::InvalidResponse(
            "HEAD used Transfer-Encoding instead of a stable Content-Length".into(),
        ));
    }

    let etag = unique_header(headers, ETAG, "ETag")?;
    let etag = parse_strong_etag(etag)?;
    let len = parse_content_length(headers)?;

    Ok(OriginMetadata { etag, len })
}

pub(crate) async fn fetch_range(
    client: &Client,
    url: &str,
    expected: &OriginMetadata,
    range: Range<u64>,
) -> Result<Bytes, OriginError> {
    if range.start >= range.end || range.end > expected.len {
        return Err(OriginError::InvalidResponse(
            "requested origin range is outside the known object length".into(),
        ));
    }
    validate_strong_etag(&expected.etag)?;

    let parsed_url = parse_http_url(url)?;
    let range_header = format!("bytes={}-{}", range.start, range.end - 1);
    let range_value = HeaderValue::from_str(&range_header).map_err(|error| {
        OriginError::InvalidResponse(format!("could not construct Range header: {error}"))
    })?;
    let etag_value = HeaderValue::from_str(&expected.etag).map_err(|error| {
        OriginError::InvalidResponse(format!("could not construct If-Match header: {error}"))
    })?;

    let response = client
        .get(parsed_url.clone())
        .header(RANGE, range_value)
        .header(IF_MATCH, etag_value)
        .header(ACCEPT_ENCODING, "identity")
        .send()
        .await
        .map_err(|error| OriginError::Transport(error.to_string()))?;

    validate_response_url(&parsed_url, response.url())?;
    if response.status() == StatusCode::PRECONDITION_FAILED {
        return Err(OriginError::VersionChanged);
    }
    if response.status() != StatusCode::PARTIAL_CONTENT {
        return Err(OriginError::InvalidResponse(format!(
            "range GET returned status {} instead of 206 Partial Content",
            response.status()
        )));
    }

    let headers = response.headers();
    validate_identity_encoding(headers)?;

    let actual_etag = unique_header(headers, ETAG, "ETag")?;
    let actual_etag = parse_strong_etag(actual_etag)?;
    if actual_etag != expected.etag {
        return Err(OriginError::VersionChanged);
    }

    let content_range = unique_header(headers, CONTENT_RANGE, "Content-Range")?;
    validate_content_range(content_range, range.clone(), expected.len)?;

    let expected_body_len = usize::try_from(range.end - range.start).map_err(|_| {
        OriginError::InvalidResponse("requested range length exceeds this platform".into())
    })?;
    if let Some(content_length) = optional_content_length(headers)? {
        if content_length != expected_body_len as u64 {
            return Err(OriginError::InvalidResponse(format!(
                "Content-Length was {content_length}, expected {expected_body_len}"
            )));
        }
    }

    let body = response
        .bytes()
        .await
        .map_err(|error| OriginError::Transport(error.to_string()))?;
    if body.len() != expected_body_len {
        return Err(OriginError::InvalidResponse(format!(
            "range body contained {} bytes, expected {expected_body_len}",
            body.len()
        )));
    }
    Ok(body)
}

fn parse_http_url(url: &str) -> Result<Url, OriginError> {
    let parsed = Url::parse(url).map_err(|error| OriginError::InvalidUrl(error.to_string()))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(OriginError::InvalidUrl(
            "only HTTP and HTTPS URLs are supported".into(),
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(OriginError::InvalidUrl(
            "URLs containing credentials are unsupported".into(),
        ));
    }
    Ok(parsed)
}

fn validate_response_url(requested: &Url, actual: &Url) -> Result<(), OriginError> {
    if requested != actual {
        return Err(OriginError::InvalidResponse(format!(
            "origin redirected the request to {actual}"
        )));
    }
    Ok(())
}

fn unique_header<'a>(
    headers: &'a HeaderMap,
    name: HeaderName,
    display_name: &str,
) -> Result<&'a HeaderValue, OriginError> {
    let mut values = headers.get_all(&name).iter();
    let value = values
        .next()
        .ok_or_else(|| OriginError::InvalidResponse(format!("response omitted {display_name}")))?;
    if values.next().is_some() {
        return Err(OriginError::InvalidResponse(format!(
            "response contained multiple {display_name} headers"
        )));
    }
    Ok(value)
}

fn parse_strong_etag(value: &HeaderValue) -> Result<String, OriginError> {
    let bytes = value.as_bytes();
    if bytes.len() < 2 || bytes.first() != Some(&b'"') || bytes.last() != Some(&b'"') {
        return Err(OriginError::InvalidResponse(
            "ETag must be a strong quoted entity tag".into(),
        ));
    }
    if !bytes[1..bytes.len() - 1]
        .iter()
        .all(|byte| *byte == 0x21 || (0x23..=0x7e).contains(byte))
    {
        return Err(OriginError::InvalidResponse(
            "ETag contains unsupported or invalid bytes".into(),
        ));
    }
    String::from_utf8(bytes.to_vec())
        .map_err(|_| OriginError::InvalidResponse("ETag is not ASCII".into()))
}

fn validate_strong_etag(etag: &str) -> Result<(), OriginError> {
    let value = HeaderValue::from_str(etag)
        .map_err(|error| OriginError::InvalidResponse(format!("invalid expected ETag: {error}")))?;
    parse_strong_etag(&value).map(|_| ())
}

fn parse_content_length(headers: &HeaderMap) -> Result<u64, OriginError> {
    let value = unique_header(headers, CONTENT_LENGTH, "Content-Length")?;
    parse_decimal_header(value, "Content-Length")
}

fn optional_content_length(headers: &HeaderMap) -> Result<Option<u64>, OriginError> {
    let mut values = headers.get_all(CONTENT_LENGTH).iter();
    let Some(value) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(OriginError::InvalidResponse(
            "response contained multiple Content-Length headers".into(),
        ));
    }
    parse_decimal_header(value, "Content-Length").map(Some)
}

fn parse_decimal_header(value: &HeaderValue, name: &str) -> Result<u64, OriginError> {
    let text = value.to_str().map_err(|_| {
        OriginError::InvalidResponse(format!("{name} was not a valid decimal number"))
    })?;
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(OriginError::InvalidResponse(format!(
            "{name} was not a valid decimal number"
        )));
    }
    text.parse::<u64>()
        .map_err(|_| OriginError::InvalidResponse(format!("{name} exceeded u64")))
}

fn validate_content_range(
    value: &HeaderValue,
    requested: Range<u64>,
    expected_total: u64,
) -> Result<(), OriginError> {
    let text = value
        .to_str()
        .map_err(|_| OriginError::InvalidResponse("Content-Range was not valid ASCII".into()))?;
    let Some(range) = text.strip_prefix("bytes ") else {
        return Err(OriginError::InvalidResponse(
            "Content-Range did not use the bytes unit".into(),
        ));
    };
    let Some((bounds, total)) = range.split_once('/') else {
        return Err(OriginError::InvalidResponse(
            "Content-Range omitted the complete length".into(),
        ));
    };
    let Some((first, last)) = bounds.split_once('-') else {
        return Err(OriginError::InvalidResponse(
            "Content-Range omitted the byte interval".into(),
        ));
    };
    let first = parse_decimal_text(first, "Content-Range start")?;
    let last = parse_decimal_text(last, "Content-Range end")?;
    let total = parse_decimal_text(total, "Content-Range total")?;
    let actual_end = last
        .checked_add(1)
        .ok_or_else(|| OriginError::InvalidResponse("Content-Range end exceeded u64".into()))?;
    if first != requested.start || actual_end != requested.end || total != expected_total {
        return Err(OriginError::InvalidResponse(format!(
            "Content-Range described {first}-{last}/{total}, expected {}-{}/{expected_total}",
            requested.start,
            requested.end - 1
        )));
    }
    Ok(())
}

fn parse_decimal_text(text: &str, name: &str) -> Result<u64, OriginError> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(OriginError::InvalidResponse(format!(
            "{name} was not a valid decimal number"
        )));
    }
    text.parse::<u64>()
        .map_err(|_| OriginError::InvalidResponse(format!("{name} exceeded u64")))
}

fn validate_identity_encoding(headers: &HeaderMap) -> Result<(), OriginError> {
    let mut values = headers.get_all(CONTENT_ENCODING).iter();
    let Some(value) = values.next() else {
        return Ok(());
    };
    if values.next().is_some() {
        return Err(OriginError::InvalidResponse(
            "response contained multiple Content-Encoding headers".into(),
        ));
    }
    if !value
        .to_str()
        .is_ok_and(|encoding| encoding.eq_ignore_ascii_case("identity"))
    {
        return Err(OriginError::InvalidResponse(
            "origin returned a non-identity Content-Encoding".into(),
        ));
    }
    Ok(())
}
