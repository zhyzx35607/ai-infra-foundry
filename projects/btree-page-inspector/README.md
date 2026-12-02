# B-Tree Page Layout Inspector

This utility reads the format-neutral `BTPG` fixture format and emits a JSON report. All integers are little-endian. Version 1 uses a 16-byte file header followed by fixed-size pages.

The file header contains the four-byte magic `BTPG`, a `u16` version (1), two reserved bytes, a `u32` page size, and a `u32` page count. Each page begins with a 28-byte header: `u32` page ID, `u8` kind (`0` leaf, `1` internal), `u8` level, `u16` slot count, `u32` free-byte count, `u8` minimum occupancy percent, `u8` maximum occupancy percent, `u16` low-fence length, `u16` high-fence length, a `u32` final right-child page ID for internal pages, and six reserved bytes. Fence bytes immediately follow the page header.

Each slot is a 12-byte record containing `u32` key offset relative to the page start, `u16` key length, two reserved bytes, and `u32` child page ID. Keys are opaque byte strings compared lexicographically. Internal pages interpret each slot's child ID as the child to the left of its separator. Leaf pages ignore child IDs. A page's payload regions may not overlap its header, slot directory, fences, or other keys.

Occupancy is the percentage of payload capacity consumed by fence and key bytes. A page whose occupancy falls outside its declared minimum and maximum receives a diagnostic. Input length, page count, slot count, and diagnostic count are bounded.

Run `cargo run --manifest-path projects/btree-page-inspector/Cargo.toml -- projects/btree-page-inspector/fixtures/valid.btpg` to inspect a fixture. A report with diagnostics exits unsuccessfully and still writes the complete JSON report to stdout.
