use bounded_hpack_codec::{Decoder, Encoder, Header, Limits};
use serde_json::{json, Value};
use std::env;
use std::io::{self, Read};
use std::process::ExitCode;

fn usage() -> &'static str {
    "Usage:\n  bounded-hpack-codec decode <hex|->\n  bounded-hpack-codec encode <json|->\n  bounded-hpack-codec verify [--rfc-vectors] [--seed N] [--cases N] [--exercise-table-resizing] [--exercise-invalid-huffman]"
}

fn parse_hex(source: &str) -> Result<Vec<u8>, String> {
    let digits: Vec<char> = source
        .chars()
        .filter(|c| !c.is_ascii_whitespace() && *c != ':')
        .collect();
    if !digits.len().is_multiple_of(2) {
        return Err("hex input must contain an even number of digits".into());
    }
    digits
        .chunks(2)
        .map(|pair| {
            let high = pair[0]
                .to_digit(16)
                .ok_or_else(|| format!("invalid hex digit {:?}", pair[0]))?;
            let low = pair[1]
                .to_digit(16)
                .ok_or_else(|| format!("invalid hex digit {:?}", pair[1]))?;
            Ok(((high << 4) | low) as u8)
        })
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

fn read_argument(value: &str) -> Result<String, String> {
    if value == "-" {
        let mut input = String::new();
        io::stdin()
            .read_to_string(&mut input)
            .map_err(|error| error.to_string())?;
        Ok(input)
    } else {
        Ok(value.to_owned())
    }
}

fn header_json(header: &Header) -> Value {
    json!({
        "name": String::from_utf8_lossy(&header.name),
        "value": String::from_utf8_lossy(&header.value),
        "name_hex": hex(&header.name),
        "value_hex": hex(&header.value),
        "sensitive": header.sensitive,
    })
}

fn parse_headers(source: &str) -> Result<Vec<Header>, String> {
    let value: Value = serde_json::from_str(source).map_err(|error| error.to_string())?;
    let entries = value
        .as_array()
        .ok_or_else(|| "JSON input must be an array of header objects".to_owned())?;
    entries
        .iter()
        .map(|entry| {
            let name = entry
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| "each header needs a string 'name'".to_owned())?;
            let value = entry
                .get("value")
                .and_then(Value::as_str)
                .ok_or_else(|| "each header needs a string 'value'".to_owned())?;
            let sensitive = entry
                .get("sensitive")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Ok(if sensitive {
                Header::sensitive(name.as_bytes().to_vec(), value.as_bytes().to_vec())
            } else {
                Header::new(name.as_bytes().to_vec(), value.as_bytes().to_vec())
            })
        })
        .collect()
}

fn decode_json(block: &[u8]) -> Result<String, String> {
    let mut decoder = Decoder::new(Limits::default());
    let headers = decoder.decode(block).map_err(|error| error.to_string())?;
    serde_json::to_string_pretty(&headers.iter().map(header_json).collect::<Vec<Value>>())
        .map_err(|error| error.to_string())
}

fn equal_headers(actual: &[Header], expected: &[(&[u8], &[u8])]) -> bool {
    actual.len() == expected.len()
        && actual
            .iter()
            .zip(expected)
            .all(|(a, (name, value))| a.name == *name && a.value == *value)
}

fn check_rfc_vectors() -> Result<usize, String> {
    let mut count = 0;
    let mut simple_decoder = Decoder::new(Limits::default());

    let indexed = simple_decoder.decode(&[0x82]).map_err(|e| e.to_string())?;
    if !equal_headers(&indexed, &[(b":method", b"GET")]) {
        return Err("RFC 7541 C.2.4 indexed-field vector did not decode".into());
    }
    count += 1;

    let literal_indexing = simple_decoder
        .decode(&parse_hex(
            "400a 6375 7374 6f6d 2d6b 6579 0d63 7573 746f 6d2d 6865 6164 6572",
        )?)
        .map_err(|e| e.to_string())?;
    if !equal_headers(&literal_indexing, &[(b"custom-key", b"custom-header")]) {
        return Err("RFC 7541 C.2.1 literal-with-indexing vector did not decode".into());
    }
    count += 1;

    let indexed_name = simple_decoder
        .decode(&parse_hex("040c 2f73 616d 706c 652f 7061 7468")?)
        .map_err(|e| e.to_string())?;
    if !equal_headers(&indexed_name, &[(b":path", b"/sample/path")]) {
        return Err("RFC 7541 C.2.2 indexed-name vector did not decode".into());
    }
    count += 1;

    let never_indexed = simple_decoder
        .decode(&parse_hex("1008 7061 7373 776f 7264 0673 6563 7265 74")?)
        .map_err(|e| e.to_string())?;
    if !equal_headers(&never_indexed, &[(b"password", b"secret")]) || !never_indexed[0].sensitive {
        return Err("RFC 7541 C.2.3 never-indexed vector did not decode as sensitive".into());
    }
    count += 1;

    let mut request_decoder = Decoder::new(Limits::default());
    let first_request = request_decoder
        .decode(&parse_hex(
            "8286 8441 0f77 7777 2e65 7861 6d70 6c65 2e63 6f6d",
        )?)
        .map_err(|e| e.to_string())?;
    if !equal_headers(
        &first_request,
        &[
            (b":method", b"GET"),
            (b":scheme", b"http"),
            (b":path", b"/"),
            (b":authority", b"www.example.com"),
        ],
    ) {
        return Err("RFC 7541 C.3.1 request vector did not decode".into());
    }
    count += 1;

    let second_request = request_decoder
        .decode(&parse_hex("8286 84be 5808 6e6f 2d63 6163 6865")?)
        .map_err(|e| e.to_string())?;
    if !equal_headers(
        &second_request,
        &[
            (b":method", b"GET"),
            (b":scheme", b"http"),
            (b":path", b"/"),
            (b":authority", b"www.example.com"),
            (b"cache-control", b"no-cache"),
        ],
    ) {
        return Err("RFC 7541 C.3.2 dynamic-table request vector did not decode".into());
    }
    count += 1;

    let third_request = request_decoder
        .decode(&parse_hex(
            "8287 85bf 400a 6375 7374 6f6d 2d6b 6579 0c63 7573 746f 6d2d 7661 6c75 65",
        )?)
        .map_err(|e| e.to_string())?;
    if !equal_headers(
        &third_request,
        &[
            (b":method", b"GET"),
            (b":scheme", b"https"),
            (b":path", b"/index.html"),
            (b":authority", b"www.example.com"),
            (b"custom-key", b"custom-value"),
        ],
    ) {
        return Err("RFC 7541 C.3.3 request vector did not decode".into());
    }
    count += 1;

    let mut huffman_decoder = Decoder::new(Limits::default());
    let huffman_first = huffman_decoder
        .decode(&parse_hex("8286 8441 8cf1 e3c2 e5f2 3a6b a0ab 90f4 ff")?)
        .map_err(|e| e.to_string())?;
    if !equal_headers(
        &huffman_first,
        &[
            (b":method", b"GET"),
            (b":scheme", b"http"),
            (b":path", b"/"),
            (b":authority", b"www.example.com"),
        ],
    ) {
        return Err("RFC 7541 C.4.1 Huffman vector did not decode".into());
    }
    count += 1;

    let huffman_second = huffman_decoder
        .decode(&parse_hex("8286 84be 5886 a8eb 1064 9cbf")?)
        .map_err(|e| e.to_string())?;
    if !equal_headers(
        &huffman_second,
        &[
            (b":method", b"GET"),
            (b":scheme", b"http"),
            (b":path", b"/"),
            (b":authority", b"www.example.com"),
            (b"cache-control", b"no-cache"),
        ],
    ) {
        return Err("RFC 7541 C.4.2 Huffman vector did not decode".into());
    }
    count += 1;

    let huffman_third = huffman_decoder
        .decode(&parse_hex(
            "8287 85bf 4088 25a8 49e9 5ba9 7d7f 8925 a849 e95b b8e8 b4bf",
        )?)
        .map_err(|e| e.to_string())?;
    if !equal_headers(
        &huffman_third,
        &[
            (b":method", b"GET"),
            (b":scheme", b"https"),
            (b":path", b"/index.html"),
            (b":authority", b"www.example.com"),
            (b"custom-key", b"custom-value"),
        ],
    ) {
        return Err("RFC 7541 C.4.3 Huffman vector did not decode".into());
    }
    count += 1;
    Ok(count)
}

fn independent_string(out: &mut Vec<u8>, bytes: &[u8]) -> Result<(), String> {
    if bytes.len() >= 127 {
        return Err("fixture string is too long for this compact writer".into());
    }
    out.push(bytes.len() as u8);
    out.extend_from_slice(bytes);
    Ok(())
}

// This tiny reference writer deliberately does not call Encoder: it emits only
// literal-without-indexing fields, the simplest independent wire fixture.
fn independent_fixture(headers: &[Header]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    for header in headers {
        if header.name.len() >= 127 || header.value.len() >= 127 {
            return Err("generated fixture field exceeds compact writer limit".into());
        }
        out.push(0x00);
        independent_string(&mut out, &header.name)?;
        independent_string(&mut out, &header.value)?;
    }
    Ok(out)
}

fn next_random(state: &mut u64) -> u64 {
    *state = state
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    *state
}

fn random_ascii(state: &mut u64, min_len: usize, max_len: usize) -> Vec<u8> {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789-_.";
    let len = min_len + (next_random(state) as usize % (max_len - min_len + 1));
    (0..len)
        .map(|_| ALPHABET[next_random(state) as usize % ALPHABET.len()])
        .collect()
}

fn check_generated_cases(seed: u64, cases: usize) -> Result<(), String> {
    let mut state = seed;
    for case in 0..cases {
        let count = 1 + (next_random(&mut state) as usize % 4);
        let mut expected = Vec::with_capacity(count);
        for _ in 0..count {
            expected.push(Header::new(
                random_ascii(&mut state, 1, 20),
                random_ascii(&mut state, 0, 48),
            ));
        }

        let fixture = independent_fixture(&expected)?;
        let mut fixture_decoder = Decoder::new(Limits::default());
        let decoded = fixture_decoder
            .decode(&fixture)
            .map_err(|error| format!("generated fixture {case} failed to decode: {error}"))?;
        if decoded != expected {
            return Err(format!("generated fixture {case} decoded differently"));
        }

        let mut encoder = Encoder::new(Limits::default());
        let encoded = encoder
            .encode(&expected)
            .map_err(|error| format!("generated encode {case} failed: {error}"))?;
        let mut roundtrip = Decoder::new(Limits::default());
        let actual = roundtrip
            .decode(&encoded)
            .map_err(|error| format!("generated round trip {case} failed: {error}"))?;
        if actual != expected {
            return Err(format!("generated round trip {case} changed its headers"));
        }
    }
    Ok(())
}

fn check_table_resizing() -> Result<(), String> {
    // Resize to 40, insert a 34-byte entry, then use its dynamic index. A
    // separate empty block lowers capacity to zero and proves that the entry
    // was evicted before the following block tries to reference it.
    let mut decoder = Decoder::new(Limits::default());
    let inserted = decoder
        .decode(&parse_hex("3f09 40 01 78 01 79 be")?)
        .map_err(|error| error.to_string())?;
    if !equal_headers(&inserted, &[(b"x", b"y"), (b"x", b"y")]) {
        return Err("dynamic-table insertion/reference fixture failed".into());
    }
    decoder.decode(&[0x20]).map_err(|error| error.to_string())?;
    if decoder.decode(&[0xbe]).is_ok() {
        return Err("dynamic table retained an entry after resizing to zero".into());
    }

    let mut limited = Decoder::new(Limits {
        max_dynamic_table_size: 39,
        ..Limits::default()
    });
    if !matches!(
        limited.decode(&[0x3f, 0x09]),
        Err(bounded_hpack_codec::Error::TableSizeExceeded {
            requested: 40,
            allowed: 39,
        })
    ) {
        return Err("configured dynamic-table size limit was not enforced".into());
    }
    Ok(())
}

fn check_invalid_huffman() -> Result<(), String> {
    // Literal name "x" followed by a one-byte Huffman string containing eight
    // one bits. EOS padding may contain at most seven bits.
    let invalid = parse_hex("00 01 78 81 ff")?;
    let mut decoder = Decoder::new(Limits::default());
    if decoder.decode(&invalid).is_ok() {
        return Err("invalid all-ones Huffman padding was accepted".into());
    }
    Ok(())
}

fn check_never_indexed_sensitive() -> Result<(), String> {
    let limits = Limits::default();
    let mut encoder = Encoder::new(limits.clone());
    let mut decoder = Decoder::new(limits);
    let headers = [
        Header::sensitive(b"x-private".to_vec(), b"fixture-value".to_vec()),
        Header::new(b"Authorization".to_vec(), b"fixture-value".to_vec()),
        Header::new(b"Cookie".to_vec(), b"fixture-value".to_vec()),
    ];

    for header in headers {
        let block = encoder
            .encode(std::slice::from_ref(&header))
            .map_err(|error| error.to_string())?;
        if block[0] & 0xf0 != 0x10 {
            return Err("sensitive field was not encoded as never-indexed".into());
        }
        let decoded = decoder.decode(&block).map_err(|error| error.to_string())?;
        if decoded.len() != 1
            || decoded[0].name != header.name
            || decoded[0].value != header.value
            || !decoded[0].sensitive
        {
            return Err("never-indexed field changed or lost its sensitive marker".into());
        }
    }
    if encoder.dynamic_table_size() != 0 || decoder.dynamic_table_size() != 0 {
        return Err("sensitive field was retained in a dynamic table".into());
    }
    Ok(())
}

fn check_incremental_and_limits() -> Result<(), String> {
    let block = parse_hex("8286 8441 8cf1 e3c2 e5f2 3a6b a0ab 90f4 ff")?;
    let mut decoder = Decoder::new(Limits::default());
    let mut headers = Vec::new();
    for byte in &block {
        headers.extend(
            decoder
                .feed(std::slice::from_ref(byte))
                .map_err(|e| e.to_string())?,
        );
    }
    headers.extend(decoder.finish().map_err(|e| e.to_string())?);
    if !equal_headers(
        &headers,
        &[
            (b":method", b"GET"),
            (b":scheme", b"http"),
            (b":path", b"/"),
            (b":authority", b"www.example.com"),
        ],
    ) {
        return Err("byte-at-a-time Huffman block input changed the headers".into());
    }

    let mut truncated = Decoder::new(Limits::default());
    truncated.feed(&[0x40]).map_err(|e| e.to_string())?;
    if truncated.finish().is_ok() {
        return Err("truncated literal representation was accepted".into());
    }

    let compressed_limit = Limits {
        max_compressed_bytes: 1,
        ..Limits::default()
    };
    if Decoder::new(compressed_limit).decode(&[0x82, 0x86]).is_ok() {
        return Err("compressed byte limit was not enforced".into());
    }

    let decoded_limit = Limits {
        max_decoded_bytes: 33,
        ..Limits::default()
    };
    if Decoder::new(decoded_limit).decode(&[0x82]).is_ok() {
        return Err("decoded header-list limit was not enforced".into());
    }
    Ok(())
}

fn verify(args: &[String]) -> Result<(), String> {
    let mut seed = 1708_u64;
    let mut cases = 2000_usize;
    let mut rfc = false;
    let mut table_resizing = false;
    let mut invalid_huffman = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--rfc-vectors" => rfc = true,
            "--exercise-table-resizing" => table_resizing = true,
            "--exercise-invalid-huffman" => invalid_huffman = true,
            "--seed" | "--cases" => {
                let name = args[i].clone();
                let value = args
                    .get(i + 1)
                    .ok_or_else(|| format!("missing value for {name}"))?;
                if name == "--seed" {
                    seed = value
                        .parse()
                        .map_err(|_| format!("invalid seed {value:?}"))?;
                } else {
                    cases = value
                        .parse()
                        .map_err(|_| format!("invalid case count {value:?}"))?;
                }
                i += 1;
            }
            option => return Err(format!("unknown verify option {option}\n{}", usage())),
        }
        i += 1;
    }

    let rfc_count = if rfc { check_rfc_vectors()? } else { 0 };
    check_generated_cases(seed, cases)?;
    check_incremental_and_limits()?;
    check_never_indexed_sensitive()?;
    if table_resizing {
        check_table_resizing()?;
    }
    if invalid_huffman {
        check_invalid_huffman()?;
    }
    println!(
        "{}",
        json!({
            "ok": true,
            "rfc_vectors": rfc_count,
            "seed": seed,
            "generated_cases": cases,
            "table_resizing": table_resizing,
            "invalid_huffman": invalid_huffman,
            "never_indexed_sensitive": true,
        })
    );
    Ok(())
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("decode") => {
            let source = args.get(1).ok_or_else(|| usage().to_owned())?;
            if args.len() != 2 {
                return Err(usage().into());
            }
            let bytes = parse_hex(&read_argument(source)?)?;
            println!("{}", decode_json(&bytes)?);
            Ok(())
        }
        Some("encode") => {
            let source = args.get(1).ok_or_else(|| usage().to_owned())?;
            if args.len() != 2 {
                return Err(usage().into());
            }
            let json_input = read_argument(source)?;
            let headers = parse_headers(&json_input)?;
            let mut encoder = Encoder::new(Limits::default());
            let bytes = encoder
                .encode(&headers)
                .map_err(|error| error.to_string())?;
            println!("{}", hex(&bytes));
            Ok(())
        }
        Some("verify") => verify(&args[1..]),
        _ => Err(usage().into()),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}
