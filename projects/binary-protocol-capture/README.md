# Binary Protocol Capture

A bounded-memory decoder for captures containing consecutive frames. Each frame is a fixed header followed by a payload. The configured length field gives the payload length in bytes. Header bytes before the length field are ignored.

```sh
cargo run --manifest-path projects/binary-protocol-capture/Cargo.toml -- capture.bin 1048576 big 0 4
```

Arguments are input path, maximum payload length, endianness (`big` or `little`), length-field offset, and length-field width. The last three arguments are optional and default to `big`, `0`, and `4`. Width must be between one and eight bytes.

Output is version 1 JSON Lines. `frame` records contain zero-based frame index, inclusive start and exclusive end offsets, payload length, and lowercase SHA-256 digest. `error` records contain a stable code, offset, message, and fatality. Each malformed record that causes a recovery decision is followed by a `recovery` record. Frames with an oversized but readable length are skipped exactly and decoding resumes. Truncated frames and truncated length fields stop decoding because the next boundary cannot be established.

The decoder reads only its header and fixed-size payload chunks, so memory use does not grow with capture or frame size. I/O failures are returned to the caller.
