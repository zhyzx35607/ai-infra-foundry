//! RFC 7541 Appendix B Huffman coding for HPACK string literals.
//!
//! The tables below are the standardized 257-symbol code, including EOS.

const CODES: [u32; 257] = [
    0x1ff8, 0x7fffd8, 0xfffffe2, 0xfffffe3, 0xfffffe4, 0xfffffe5, 0xfffffe6, 0xfffffe7, 0xfffffe8,
    0xffffea, 0x3ffffffc, 0xfffffe9, 0xfffffea, 0x3ffffffd, 0xfffffeb, 0xfffffec, 0xfffffed,
    0xfffffee, 0xfffffef, 0xffffff0, 0xffffff1, 0xffffff2, 0x3ffffffe, 0xffffff3, 0xffffff4,
    0xffffff5, 0xffffff6, 0xffffff7, 0xffffff8, 0xffffff9, 0xffffffa, 0xffffffb, 0x14, 0x3f8,
    0x3f9, 0xffa, 0x1ff9, 0x15, 0xf8, 0x7fa, 0x3fa, 0x3fb, 0xf9, 0x7fb, 0xfa, 0x16, 0x17, 0x18,
    0x0, 0x1, 0x2, 0x19, 0x1a, 0x1b, 0x1c, 0x1d, 0x1e, 0x1f, 0x5c, 0xfb, 0x7ffc, 0x20, 0xffb,
    0x3fc, 0x1ffa, 0x21, 0x5d, 0x5e, 0x5f, 0x60, 0x61, 0x62, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68,
    0x69, 0x6a, 0x6b, 0x6c, 0x6d, 0x6e, 0x6f, 0x70, 0x71, 0x72, 0xfc, 0x73, 0xfd, 0x1ffb, 0x7fff0,
    0x1ffc, 0x3ffc, 0x22, 0x7ffd, 0x3, 0x23, 0x4, 0x24, 0x5, 0x25, 0x26, 0x27, 0x6, 0x74, 0x75,
    0x28, 0x29, 0x2a, 0x7, 0x2b, 0x76, 0x2c, 0x8, 0x9, 0x2d, 0x77, 0x78, 0x79, 0x7a, 0x7b, 0x7ffe,
    0x7fc, 0x3ffd, 0x1ffd, 0xffffffc, 0xfffe6, 0x3fffd2, 0xfffe7, 0xfffe8, 0x3fffd3, 0x3fffd4,
    0x3fffd5, 0x7fffd9, 0x3fffd6, 0x7fffda, 0x7fffdb, 0x7fffdc, 0x7fffdd, 0x7fffde, 0xffffeb,
    0x7fffdf, 0xffffec, 0xffffed, 0x3fffd7, 0x7fffe0, 0xffffee, 0x7fffe1, 0x7fffe2, 0x7fffe3,
    0x7fffe4, 0x1fffdc, 0x3fffd8, 0x7fffe5, 0x3fffd9, 0x7fffe6, 0x7fffe7, 0xffffef, 0x3fffda,
    0x1fffdd, 0xfffe9, 0x3fffdb, 0x3fffdc, 0x7fffe8, 0x7fffe9, 0x1fffde, 0x7fffea, 0x3fffdd,
    0x3fffde, 0xfffff0, 0x1fffdf, 0x3fffdf, 0x7fffeb, 0x7fffec, 0x1fffe0, 0x1fffe1, 0x3fffe0,
    0x1fffe2, 0x7fffed, 0x3fffe1, 0x7fffee, 0x7fffef, 0xfffea, 0x3fffe2, 0x3fffe3, 0x3fffe4,
    0x7ffff0, 0x3fffe5, 0x3fffe6, 0x7ffff1, 0x3ffffe0, 0x3ffffe1, 0xfffeb, 0x7fff1, 0x3fffe7,
    0x7ffff2, 0x3fffe8, 0x1ffffec, 0x3ffffe2, 0x3ffffe3, 0x3ffffe4, 0x7ffffde, 0x7ffffdf,
    0x3ffffe5, 0xfffff1, 0x1ffffed, 0x7fff2, 0x1fffe3, 0x3ffffe6, 0x7ffffe0, 0x7ffffe1, 0x3ffffe7,
    0x7ffffe2, 0xfffff2, 0x1fffe4, 0x1fffe5, 0x3ffffe8, 0x3ffffe9, 0xffffffd, 0x7ffffe3, 0x7ffffe4,
    0x7ffffe5, 0xfffec, 0xfffff3, 0xfffed, 0x1fffe6, 0x3fffe9, 0x1fffe7, 0x1fffe8, 0x7ffff3,
    0x3fffea, 0x3fffeb, 0x1ffffee, 0x1ffffef, 0xfffff4, 0xfffff5, 0x3ffffea, 0x7ffff4, 0x3ffffeb,
    0x7ffffe6, 0x3ffffec, 0x3ffffed, 0x7ffffe7, 0x7ffffe8, 0x7ffffe9, 0x7ffffea, 0x7ffffeb,
    0xffffffe, 0x7ffffec, 0x7ffffed, 0x7ffffee, 0x7ffffef, 0x7fffff0, 0x3ffffee, 0x3fffffff,
];
const LENGTHS: [u8; 257] = [
    13, 23, 28, 28, 28, 28, 28, 28, 28, 24, 30, 28, 28, 30, 28, 28, 28, 28, 28, 28, 28, 28, 30, 28,
    28, 28, 28, 28, 28, 28, 28, 28, 6, 10, 10, 12, 13, 6, 8, 11, 10, 10, 8, 11, 8, 6, 6, 6, 5, 5,
    5, 6, 6, 6, 6, 6, 6, 6, 7, 8, 15, 6, 12, 10, 13, 6, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7,
    7, 7, 7, 7, 7, 7, 7, 7, 8, 7, 8, 13, 19, 13, 14, 6, 15, 5, 6, 5, 6, 5, 6, 6, 6, 5, 7, 7, 6, 6,
    6, 5, 6, 7, 6, 5, 5, 6, 7, 7, 7, 7, 7, 15, 11, 14, 13, 28, 20, 22, 20, 20, 22, 22, 22, 23, 22,
    23, 23, 23, 23, 23, 24, 23, 24, 24, 22, 23, 24, 23, 23, 23, 23, 21, 22, 23, 22, 23, 23, 24, 22,
    21, 20, 22, 22, 23, 23, 21, 23, 22, 22, 24, 21, 22, 23, 23, 21, 21, 22, 21, 23, 22, 23, 23, 20,
    22, 22, 22, 23, 22, 22, 23, 26, 26, 20, 19, 22, 23, 22, 25, 26, 26, 26, 27, 27, 26, 24, 25, 19,
    21, 26, 27, 27, 26, 27, 24, 21, 21, 26, 26, 28, 27, 27, 27, 20, 24, 20, 21, 22, 21, 21, 23, 22,
    22, 25, 25, 24, 24, 26, 23, 26, 27, 26, 26, 27, 27, 27, 27, 27, 28, 27, 27, 27, 27, 27, 26, 30,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HuffmanError {
    InvalidCode,
    InvalidPadding,
    EosSymbol,
    OutputLimit,
}

#[derive(Default)]
struct Node {
    children: [Option<usize>; 2],
    symbol: Option<u16>,
}

fn trie() -> &'static [Node] {
    use std::sync::OnceLock;
    static TRIE: OnceLock<Vec<Node>> = OnceLock::new();
    TRIE.get_or_init(|| {
        let mut nodes = vec![Node::default()];
        for (symbol, (&code, &length)) in CODES.iter().zip(&LENGTHS).enumerate() {
            let mut current = 0;
            for shift in (0..length).rev() {
                let bit = ((code >> shift) & 1) as usize;
                let next = match nodes[current].children[bit] {
                    Some(next) => next,
                    None => {
                        let next = nodes.len();
                        nodes.push(Node::default());
                        nodes[current].children[bit] = Some(next);
                        next
                    }
                };
                current = next;
            }
            nodes[current].symbol = Some(symbol as u16);
        }
        nodes
    })
}

/// Encode octets using the RFC 7541 Huffman code and EOS-one padding.
pub(crate) fn encode(input: &[u8]) -> Vec<u8> {
    let mut output = Vec::with_capacity(input.len());
    let mut accumulator = 0u64;
    let mut pending = 0u8;
    for &byte in input {
        let length = LENGTHS[usize::from(byte)];
        accumulator = (accumulator << length) | u64::from(CODES[usize::from(byte)]);
        pending += length;
        while pending >= 8 {
            pending -= 8;
            output.push((accumulator >> pending) as u8);
            accumulator &= (1u64 << pending) - 1;
        }
    }
    if pending != 0 {
        let padding = 8 - pending;
        output.push(((accumulator << padding) | ((1u64 << padding) - 1)) as u8);
    }
    output
}

/// Incremental decoder for a single complete HPACK Huffman string.
///
/// Calls to [`HuffmanDecoder::push`] may provide any fragment sizes, including
/// one byte at a time. Call `finish` once the string's declared byte length is
/// exhausted so EOS padding can be checked.
pub(crate) struct HuffmanDecoder {
    output: Vec<u8>,
    max_output: usize,
    current: usize,
    pending_bits: u8,
    pending_all_ones: bool,
    failed: bool,
    finished: bool,
}

impl HuffmanDecoder {
    pub(crate) fn new(max_output: usize) -> Self {
        Self {
            output: Vec::new(),
            max_output,
            current: 0,
            pending_bits: 0,
            pending_all_ones: true,
            failed: false,
            finished: false,
        }
    }

    /// Continue decoding with another fragment of the encoded string.
    pub(crate) fn push(&mut self, fragment: &[u8]) -> Result<(), HuffmanError> {
        if self.failed || self.finished {
            return Err(HuffmanError::InvalidCode);
        }
        let nodes = trie();
        for &byte in fragment {
            for shift in (0..8).rev() {
                let bit = usize::from((byte >> shift) & 1);
                self.pending_bits += 1;
                self.pending_all_ones &= bit == 1;
                let Some(next) = nodes[self.current].children[bit] else {
                    self.failed = true;
                    return Err(HuffmanError::InvalidCode);
                };
                self.current = next;
                if let Some(symbol) = nodes[self.current].symbol {
                    if symbol == 256 {
                        self.failed = true;
                        return Err(HuffmanError::EosSymbol);
                    }
                    if self.output.len() >= self.max_output {
                        self.failed = true;
                        return Err(HuffmanError::OutputLimit);
                    }
                    self.output.push(symbol as u8);
                    self.current = 0;
                    self.pending_bits = 0;
                    self.pending_all_ones = true;
                }
            }
        }
        Ok(())
    }

    /// Finish the string and validate that trailing bits are an EOS prefix.
    pub(crate) fn finish(&mut self) -> Result<Vec<u8>, HuffmanError> {
        if self.failed || self.finished {
            return Err(HuffmanError::InvalidCode);
        }
        self.finished = true;
        if self.current != 0 && (self.pending_bits > 7 || !self.pending_all_ones) {
            self.failed = true;
            return Err(HuffmanError::InvalidPadding);
        }
        Ok(std::mem::take(&mut self.output))
    }
}

/// Decode one complete HPACK Huffman string using a bounded output buffer.
pub(crate) fn decode(input: &[u8], max_output: usize) -> Result<Vec<u8>, HuffmanError> {
    let mut decoder = HuffmanDecoder::new(max_output);
    decoder.push(input)?;
    decoder.finish()
}

#[cfg(test)]
mod tests {
    use super::{decode, encode, HuffmanDecoder, HuffmanError};

    #[test]
    fn rfc_example_and_fragment_boundaries() {
        let source = b"www.example.com";
        let encoded = [
            0xf1, 0xe3, 0xc2, 0xe5, 0xf2, 0x3a, 0x6b, 0xa0, 0xab, 0x90, 0xf4, 0xff,
        ];
        assert_eq!(encode(source), encoded);
        let mut fragmented = HuffmanDecoder::new(source.len());
        for byte in encoded {
            fragmented.push(&[byte]).unwrap();
        }
        assert_eq!(fragmented.finish(), Ok(source.to_vec()));
        assert_eq!(decode(&encoded, source.len()), Ok(source.to_vec()));
    }

    #[test]
    fn rejects_eos_bad_padding_and_expansion_overflow() {
        assert_eq!(
            decode(&[0xff, 0xff, 0xff, 0xff], 1),
            Err(HuffmanError::EosSymbol)
        );
        assert_eq!(decode(&[0x00], 8), Err(HuffmanError::InvalidPadding));
        assert_eq!(decode(&encode(b"abc"), 2), Err(HuffmanError::OutputLimit));
    }
}
