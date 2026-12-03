use hpack_header_codec::{decode_block, Decoder, Encoder, HeaderField, HpackError, Limits};
use std::env;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut rfc = false;
    let mut fragmented = false;
    let mut malformed = false;
    let mut json = false;
    let mut seed = 47u64;
    let mut args = env::args().skip(1);
    if args.next().as_deref() != Some("verify") {
        eprintln!("usage: hpack-header-codec verify --rfc7541 --seed N --fragment-every-byte --malformed --json");
        return ExitCode::from(2);
    }
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--rfc7541" => rfc = true,
            "--fragment-every-byte" => fragmented = true,
            "--malformed" => malformed = true,
            "--json" => json = true,
            "--seed" => match args.next().and_then(|value| value.parse::<u64>().ok()) {
                Some(value) => seed = value,
                None => {
                    eprintln!("--seed requires an unsigned integer");
                    return ExitCode::from(2);
                }
            },
            unknown => {
                eprintln!("unknown argument: {unknown}");
                return ExitCode::from(2);
            }
        }
    }

    let result = (|| -> Result<(usize, usize, usize), String> {
        let rfc_count = if rfc { verify_rfc(fragmented)? } else { 0 };
        let round_trip_count = verify_generated(seed, fragmented)?;
        let malformed_count = if malformed { verify_malformed()? } else { 0 };
        Ok((rfc_count, round_trip_count, malformed_count))
    })();

    match result {
        Ok((rfc_count, round_trip_count, malformed_count)) => {
            if json {
                println!(
                    "{{\"passed\":true,\"rfc_examples\":{rfc_count},\"round_trip_blocks\":{round_trip_count},\"malformed_cases\":{malformed_count},\"seed\":{seed},\"fragmented\":{fragmented}}}"
                );
            } else {
                println!("verified {rfc_count} RFC examples, {round_trip_count} round-trip blocks, and {malformed_count} malformed cases");
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            if json {
                println!("{{\"passed\":false,\"error\":\"{}\"}}", escape_json(&error));
            } else {
                eprintln!("verification failed: {error}");
            }
            ExitCode::FAILURE
        }
    }
}

fn verify_rfc(fragmented: bool) -> Result<usize, String> {
    let mut count = 0;
    let single_examples = [
        ("82", vec![HeaderField::new(":method", "GET")]),
        (
            "400a637573746f6d2d6b65790d637573746f6d2d686561646572",
            vec![HeaderField::new("custom-key", "custom-header")],
        ),
        (
            "040c2f73616d706c652f70617468",
            vec![HeaderField::new(":path", "/sample/path")],
        ),
        (
            "100870617373776f726406736563726574",
            vec![HeaderField::sensitive("password", "secret")],
        ),
    ];
    for (encoded, expected) in single_examples {
        let mut decoder = Decoder::new(Limits::default());
        let decoded = decode_with_fragments(&mut decoder, &from_hex(encoded)?, fragmented)?;
        equal_fields(&decoded, &expected, "RFC literal/indexed example")?;
        count += 1;
    }

    let request_sequences = [
        (
            [
                "828684410f7777772e6578616d706c652e636f6d",
                "828684be58086e6f2d6361636865",
                "828785bf400a637573746f6d2d6b65790c637573746f6d2d76616c7565",
            ],
            [
                vec![
                    HeaderField::new(":method", "GET"),
                    HeaderField::new(":scheme", "http"),
                    HeaderField::new(":path", "/"),
                    HeaderField::new(":authority", "www.example.com"),
                ],
                vec![
                    HeaderField::new(":method", "GET"),
                    HeaderField::new(":scheme", "http"),
                    HeaderField::new(":path", "/"),
                    HeaderField::new(":authority", "www.example.com"),
                    HeaderField::new("cache-control", "no-cache"),
                ],
                vec![
                    HeaderField::new(":method", "GET"),
                    HeaderField::new(":scheme", "https"),
                    HeaderField::new(":path", "/index.html"),
                    HeaderField::new(":authority", "www.example.com"),
                    HeaderField::new("custom-key", "custom-value"),
                ],
            ],
        ),
        (
            [
                "828684418cf1e3c2e5f23a6ba0ab90f4ff",
                "828684be5886a8eb10649cbf",
                "828785bf408825a849e95ba97d7f8925a849e95bb8e8b4bf",
            ],
            [
                vec![
                    HeaderField::new(":method", "GET"),
                    HeaderField::new(":scheme", "http"),
                    HeaderField::new(":path", "/"),
                    HeaderField::new(":authority", "www.example.com"),
                ],
                vec![
                    HeaderField::new(":method", "GET"),
                    HeaderField::new(":scheme", "http"),
                    HeaderField::new(":path", "/"),
                    HeaderField::new(":authority", "www.example.com"),
                    HeaderField::new("cache-control", "no-cache"),
                ],
                vec![
                    HeaderField::new(":method", "GET"),
                    HeaderField::new(":scheme", "https"),
                    HeaderField::new(":path", "/index.html"),
                    HeaderField::new(":authority", "www.example.com"),
                    HeaderField::new("custom-key", "custom-value"),
                ],
            ],
        ),
    ];
    for (blocks, expected_blocks) in request_sequences {
        let mut decoder = Decoder::new(Limits::default());
        for (block, expected) in blocks.into_iter().zip(expected_blocks) {
            let decoded = decode_with_fragments(&mut decoder, &from_hex(block)?, fragmented)?;
            equal_fields(&decoded, &expected, "RFC request sequence")?;
            count += 1;
        }
    }
    Ok(count)
}

fn verify_generated(seed: u64, fragmented: bool) -> Result<usize, String> {
    let table_sizes = [0, 32, 64, 128, 4096];
    let mut block_count = 0;
    let mut state = seed;
    for capacity in table_sizes {
        let limits = Limits {
            max_dynamic_table_size: capacity,
            ..Limits::default()
        };
        let mut encoder = Encoder::new(capacity);
        let mut decoder = Decoder::new(limits);
        for sequence in 0..24 {
            let field_count = 1 + next_random(&mut state) as usize % 8;
            let mut fields = Vec::with_capacity(field_count);
            for index in 0..field_count {
                let random = next_random(&mut state);
                let name = match random % 5 {
                    0 => "x-repeated".to_owned(),
                    1 => "accept".to_owned(),
                    2 => "content-type".to_owned(),
                    3 => format!("x-sequence-{sequence}"),
                    _ => format!("x-field-{index}"),
                };
                let value = if random & 8 != 0 {
                    format!("common-{}", sequence % 3)
                } else {
                    format!("value-{sequence}-{index}-{}", random % 97)
                };
                let mut field = HeaderField::new(name, value);
                if random & 0x100 != 0 {
                    field.never_index = true;
                }
                fields.push(field);
            }
            if sequence % 4 == 0 {
                fields.push(HeaderField::new("x-repeated", "common-0"));
            }
            let encoded = encoder
                .encode_block(&fields)
                .map_err(|error| error.to_string())?;
            let decoded = decode_with_fragments(&mut decoder, &encoded, fragmented)?;
            equal_fields(&decoded, &fields, "generated round trip")?;
            block_count += 1;
        }
    }

    // A repeated field must become a dynamic index after its first insertion.
    let mut encoder = Encoder::new(128);
    let mut decoder = Decoder::new(Limits {
        max_dynamic_table_size: 128,
        ..Limits::default()
    });
    let repeated = vec![HeaderField::new("x-repeat", "value")];
    let first = encoder
        .encode_block(&repeated)
        .map_err(|error| error.to_string())?;
    let second = encoder
        .encode_block(&repeated)
        .map_err(|error| error.to_string())?;
    let _ = decode_with_fragments(&mut decoder, &first, fragmented)?;
    equal_fields(
        &decode_with_fragments(&mut decoder, &second, fragmented)?,
        &repeated,
        "dynamic reuse",
    )?;
    if second != [0xbe] {
        return Err(format!(
            "expected dynamic indexed representation, got {}",
            to_hex(&second)
        ));
    }
    Ok(block_count + 2)
}

fn verify_malformed() -> Result<usize, String> {
    let cases: Vec<(Vec<u8>, Limits, HpackError)> = vec![
        (vec![0x80], Limits::default(), HpackError::InvalidIndex(0)),
        (
            vec![0x82, 0x20],
            Limits::default(),
            HpackError::TableSizeUpdateAfterField,
        ),
        (
            vec![0x3f, 0xe2, 0x1f],
            Limits::default(),
            HpackError::TableSizeUpdateTooLarge {
                requested: 4097,
                allowed: 4096,
            },
        ),
        (
            vec![0x00, 0x01, b'x', 0x84, 0xff, 0xff, 0xff, 0xff],
            Limits::default(),
            HpackError::HuffmanEos,
        ),
        (
            vec![0x00, 0x01, b'x', 0x81, 0x00],
            Limits::default(),
            HpackError::InvalidHuffmanPadding,
        ),
        (
            vec![0x00, 0x01, b'x', 0x05, b'a', b'b', b'c', b'd', b'e'],
            Limits {
                max_header_list_size: 35,
                ..Limits::default()
            },
            HpackError::HeaderListTooLarge { limit: 35 },
        ),
    ];
    for (block, limits, expected) in &cases {
        let mut decoder = Decoder::new(*limits);
        match decode_block(&mut decoder, block) {
            Err(error)
                if error == *expected
                    || matches!(expected, HpackError::HeaderListTooLarge { .. })
                        && matches!(error, HpackError::HeaderListTooLarge { .. }) => {}
            other => {
                return Err(format!(
                    "malformed block accepted or misclassified: {other:?}, expected {expected:?}"
                ))
            }
        }
    }
    Ok(cases.len())
}

fn decode_with_fragments(
    decoder: &mut Decoder,
    bytes: &[u8],
    fragmented: bool,
) -> Result<Vec<HeaderField>, String> {
    if !fragmented || bytes.len() < 2 {
        return decode_block(decoder, bytes).map_err(|error| error.to_string());
    }
    let mut fields = Vec::new();
    for (index, byte) in bytes.iter().enumerate() {
        fields.extend(
            decoder
                .feed(&[*byte], index + 1 == bytes.len())
                .map_err(|error| error.to_string())?,
        );
    }
    Ok(fields)
}

fn equal_fields(
    actual: &[HeaderField],
    expected: &[HeaderField],
    context: &str,
) -> Result<(), String> {
    if actual == expected {
        Ok(())
    } else {
        Err(format!("{context}: expected {expected:?}, got {actual:?}"))
    }
}

fn from_hex(value: &str) -> Result<Vec<u8>, String> {
    if value.len() & 1 != 0 {
        return Err(format!("odd-length hex vector: {value}"));
    }
    value
        .as_bytes()
        .chunks(2)
        .map(|pair| {
            let pair = std::str::from_utf8(pair).map_err(|error| error.to_string())?;
            u8::from_str_radix(pair, 16).map_err(|error| error.to_string())
        })
        .collect()
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn next_random(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

fn escape_json(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}
