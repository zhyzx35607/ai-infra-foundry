use std::fmt;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

const MAX_LEAF_BYTES: usize = 1024;
static COPIED_BYTES: AtomicU64 = AtomicU64::new(0);

/// Resets the process-wide counter of bytes copied into owned leaf strings.
///
/// This is intended for measuring single-threaded workloads. It excludes
/// metadata allocations and counts text copied while building and splitting
/// leaves.
pub fn reset_copied_bytes() {
    COPIED_BYTES.store(0, Ordering::Relaxed);
}

/// Returns the number of text bytes copied into owned leaf strings since the
/// last call to [`reset_copied_bytes`].
pub fn copied_bytes() -> u64 {
    COPIED_BYTES.load(Ordering::Relaxed)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Metrics {
    pub bytes: usize,
    pub scalars: usize,
    pub utf16_units: usize,
    pub newlines: usize,
    /// Height in nodes; the empty rope has height zero and a leaf has height one.
    pub height: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    Byte,
    Scalar,
    Utf16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Position {
    pub line: usize,
    pub character: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RopeError {
    OffsetOutOfBounds {
        offset: usize,
        length: usize,
    },
    InvalidUtf8Boundary {
        byte_offset: usize,
    },
    InvalidUtf16Boundary {
        unit_offset: usize,
    },
    InvalidLineEndingBoundary {
        byte_offset: usize,
    },
    InvalidRange {
        start: usize,
        end: usize,
    },
    InvalidPosition {
        line: usize,
        character: usize,
    },
    OverlappingEdits {
        first: Range<usize>,
        second: Range<usize>,
    },
}

impl fmt::Display for RopeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OffsetOutOfBounds { offset, length } => {
                write!(f, "offset {offset} is out of bounds for length {length}")
            }
            Self::InvalidUtf8Boundary { byte_offset } => {
                write!(f, "byte offset {byte_offset} is inside a UTF-8 scalar")
            }
            Self::InvalidUtf16Boundary { unit_offset } => {
                write!(f, "UTF-16 offset {unit_offset} is inside a surrogate pair")
            }
            Self::InvalidLineEndingBoundary { byte_offset } => write!(
                f,
                "byte offset {byte_offset} is between carriage return and line feed"
            ),
            Self::InvalidRange { start, end } => {
                write!(f, "invalid byte range {start}..{end}")
            }
            Self::InvalidPosition { line, character } => {
                write!(f, "invalid line/character position {line}:{character}")
            }
            Self::OverlappingEdits { first, second } => {
                write!(f, "edits {first:?} and {second:?} overlap")
            }
        }
    }
}

impl std::error::Error for RopeError {}

#[derive(Clone)]
struct Node {
    kind: NodeKind,
    metrics: Metrics,
}

#[derive(Clone)]
enum NodeKind {
    Leaf(String),
    Branch(Arc<Node>, Arc<Node>),
}

#[derive(Clone, Default)]
pub struct Rope {
    root: Option<Arc<Node>>,
}

impl fmt::Debug for Rope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Rope")
            .field("metrics", &self.metrics())
            .finish()
    }
}

impl fmt::Display for Rope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_text(self.root.as_deref(), f)
    }
}

impl Rope {
    pub fn new(text: &str) -> Self {
        Self {
            root: build_balanced(chunk_roots(text)),
        }
    }

    pub fn empty() -> Self {
        Self::default()
    }

    pub fn metrics(&self) -> Metrics {
        node_metrics(self.root.as_deref())
    }

    pub fn len_bytes(&self) -> usize {
        self.metrics().bytes
    }

    pub fn is_empty(&self) -> bool {
        self.root.is_none()
    }

    pub fn snapshot(&self) -> Snapshot {
        Snapshot { rope: self.clone() }
    }

    /// Returns the count in `unit` before a UTF-8 scalar boundary.
    pub fn byte_to_unit(&self, byte_offset: usize, unit: Unit) -> Result<usize, RopeError> {
        validate_byte_boundary(self.root.as_deref(), byte_offset)?;
        Ok(prefix_metrics(self.root.as_deref(), byte_offset).count(unit))
    }

    /// Converts a global unit offset to a byte offset, rejecting offsets inside
    /// a UTF-8 scalar or UTF-16 surrogate pair.
    pub fn unit_to_byte(&self, offset: usize, unit: Unit) -> Result<usize, RopeError> {
        let length = self.metrics().count(unit);
        if offset > length {
            return Err(RopeError::OffsetOutOfBounds { offset, length });
        }
        unit_offset_to_byte(self.root.as_deref(), offset, unit, 0, 0)
    }

    pub fn byte_to_position(&self, byte_offset: usize) -> Result<Position, RopeError> {
        validate_byte_boundary(self.root.as_deref(), byte_offset)?;
        if byte_offset > 0
            && byte_at(self.root.as_deref(), byte_offset - 1) == Some(b'\r')
            && byte_at(self.root.as_deref(), byte_offset) == Some(b'\n')
        {
            return Err(RopeError::InvalidLineEndingBoundary { byte_offset });
        }
        let prefix = prefix_metrics(self.root.as_deref(), byte_offset);
        let line = prefix.newlines;
        let line_start = if line == 0 {
            0
        } else {
            newline_byte_offset(self.root.as_deref(), line - 1) + 1
        };
        let character =
            prefix.utf16_units - prefix_metrics(self.root.as_deref(), line_start).utf16_units;
        Ok(Position { line, character })
    }

    pub fn position_to_byte(&self, position: Position) -> Result<usize, RopeError> {
        let metrics = self.metrics();
        if position.line > metrics.newlines {
            return Err(RopeError::InvalidPosition {
                line: position.line,
                character: position.character,
            });
        }
        let line_start = if position.line == 0 {
            0
        } else {
            newline_byte_offset(self.root.as_deref(), position.line - 1) + 1
        };
        let line_end = if position.line < metrics.newlines {
            let newline = newline_byte_offset(self.root.as_deref(), position.line);
            if newline > 0 && byte_at(self.root.as_deref(), newline - 1) == Some(b'\r') {
                newline - 1
            } else {
                newline
            }
        } else {
            metrics.bytes
        };
        let line_start_units = prefix_metrics(self.root.as_deref(), line_start).utf16_units;
        let Some(target_units) = line_start_units.checked_add(position.character) else {
            return Err(RopeError::InvalidPosition {
                line: position.line,
                character: position.character,
            });
        };
        let byte = match self.unit_to_byte(target_units, Unit::Utf16) {
            Ok(byte) if byte <= line_end => byte,
            Ok(_) => {
                return Err(RopeError::InvalidPosition {
                    line: position.line,
                    character: position.character,
                })
            }
            Err(RopeError::InvalidUtf16Boundary { unit_offset }) => {
                return Err(RopeError::InvalidUtf16Boundary { unit_offset })
            }
            Err(_) => {
                return Err(RopeError::InvalidPosition {
                    line: position.line,
                    character: position.character,
                })
            }
        };
        Ok(byte)
    }

    pub fn split_at_byte(&self, byte_offset: usize) -> Result<(Self, Self), RopeError> {
        validate_byte_boundary(self.root.as_deref(), byte_offset)?;
        let (left, right) = split_node(self.root.clone(), byte_offset);
        Ok((Self { root: left }, Self { root: right }))
    }

    /// Joins two ropes by rebuilding only the path needed to restore balance.
    pub fn concat(&self, other: &Self) -> Self {
        Self {
            root: join(self.root.clone(), other.root.clone()),
        }
    }

    pub fn insert(&self, byte_offset: usize, text: &str) -> Result<Self, RopeError> {
        let (left, right) = self.split_at_byte(byte_offset)?;
        Ok(left.concat(&Self::new(text)).concat(&right))
    }

    pub fn delete(&self, range: Range<usize>) -> Result<Self, RopeError> {
        if range.start > range.end {
            return Err(RopeError::InvalidRange {
                start: range.start,
                end: range.end,
            });
        }
        let (left, tail) = self.split_at_byte(range.start)?;
        let (_, right) = tail.split_at_byte(range.end - range.start)?;
        Ok(left.concat(&right))
    }
}

#[derive(Clone, Debug)]
pub struct Snapshot {
    rope: Rope,
}

impl Snapshot {
    pub fn rope(&self) -> &Rope {
        &self.rope
    }

    pub fn metrics(&self) -> Metrics {
        self.rope.metrics()
    }

    pub fn byte_to_unit(&self, byte_offset: usize, unit: Unit) -> Result<usize, RopeError> {
        self.rope.byte_to_unit(byte_offset, unit)
    }

    pub fn unit_to_byte(&self, offset: usize, unit: Unit) -> Result<usize, RopeError> {
        self.rope.unit_to_byte(offset, unit)
    }

    pub fn byte_to_position(&self, byte_offset: usize) -> Result<Position, RopeError> {
        self.rope.byte_to_position(byte_offset)
    }

    pub fn position_to_byte(&self, position: Position) -> Result<usize, RopeError> {
        self.rope.position_to_byte(position)
    }
}

impl fmt::Display for Snapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.rope, f)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub range: Range<usize>,
    pub replacement: String,
}

impl Edit {
    pub fn new(range: Range<usize>, replacement: impl Into<String>) -> Self {
        Self {
            range,
            replacement: replacement.into(),
        }
    }
}

pub struct Transaction;

impl Transaction {
    /// Applies edits expressed against one original snapshot. Validation runs
    /// before any result is built; duplicate insertion points are rejected as
    /// ambiguous overlaps.
    pub fn apply(snapshot: &Snapshot, edits: &[Edit]) -> Result<Snapshot, RopeError> {
        let mut ordered: Vec<&Edit> = edits.iter().collect();
        ordered.sort_by_key(|edit| (edit.range.start, edit.range.end));

        for edit in &ordered {
            if edit.range.start > edit.range.end {
                return Err(RopeError::InvalidRange {
                    start: edit.range.start,
                    end: edit.range.end,
                });
            }
            snapshot.rope.byte_to_unit(edit.range.start, Unit::Byte)?;
            snapshot.rope.byte_to_unit(edit.range.end, Unit::Byte)?;
        }
        for pair in ordered.windows(2) {
            let first = &pair[0].range;
            let second = &pair[1].range;
            if second.start < first.end
                || (first.is_empty() && second.is_empty() && first.start == second.start)
            {
                return Err(RopeError::OverlappingEdits {
                    first: first.clone(),
                    second: second.clone(),
                });
            }
        }

        let mut result = snapshot.rope.clone();
        for edit in ordered.into_iter().rev() {
            result = result
                .delete(edit.range.clone())?
                .insert(edit.range.start, &edit.replacement)?;
        }
        Ok(result.snapshot())
    }
}

impl Metrics {
    fn count(self, unit: Unit) -> usize {
        match unit {
            Unit::Byte => self.bytes,
            Unit::Scalar => self.scalars,
            Unit::Utf16 => self.utf16_units,
        }
    }
}

fn node_metrics(node: Option<&Node>) -> Metrics {
    node.map_or(Metrics::default(), |node| node.metrics)
}

fn leaf(text: String) -> Arc<Node> {
    let metrics = Metrics {
        bytes: text.len(),
        scalars: text.chars().count(),
        utf16_units: text.encode_utf16().count(),
        newlines: text.bytes().filter(|byte| *byte == b'\n').count(),
        height: 1,
    };
    Arc::new(Node {
        kind: NodeKind::Leaf(text),
        metrics,
    })
}

fn copied_leaf(text: &str) -> Arc<Node> {
    COPIED_BYTES.fetch_add(text.len() as u64, Ordering::Relaxed);
    leaf(text.to_owned())
}

fn branch(left: Arc<Node>, right: Arc<Node>) -> Arc<Node> {
    let left_metrics = left.metrics;
    let right_metrics = right.metrics;
    Arc::new(Node {
        kind: NodeKind::Branch(left, right),
        metrics: Metrics {
            bytes: left_metrics.bytes + right_metrics.bytes,
            scalars: left_metrics.scalars + right_metrics.scalars,
            utf16_units: left_metrics.utf16_units + right_metrics.utf16_units,
            newlines: left_metrics.newlines + right_metrics.newlines,
            height: 1 + left_metrics.height.max(right_metrics.height),
        },
    })
}

fn chunk_roots(text: &str) -> Vec<Arc<Node>> {
    let mut roots = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let mut end = (start + MAX_LEAF_BYTES).min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        if end == start {
            end = text[start..]
                .char_indices()
                .nth(1)
                .map_or(text.len(), |(offset, _)| start + offset);
        }
        roots.push(copied_leaf(&text[start..end]));
        start = end;
    }
    roots
}

fn build_balanced(roots: Vec<Arc<Node>>) -> Option<Arc<Node>> {
    fn build(slice: &[Arc<Node>]) -> Option<Arc<Node>> {
        match slice.len() {
            0 => None,
            1 => Some(slice[0].clone()),
            len => {
                let mid = len / 2;
                Some(branch(
                    build(&slice[..mid]).unwrap(),
                    build(&slice[mid..]).unwrap(),
                ))
            }
        }
    }
    build(&roots)
}

fn join(left: Option<Arc<Node>>, right: Option<Arc<Node>>) -> Option<Arc<Node>> {
    match (left, right) {
        (None, node) | (node, None) => node,
        (Some(left), Some(right)) => {
            if left.metrics.height > right.metrics.height + 1 {
                let NodeKind::Branch(left_left, left_right) = &left.kind else {
                    unreachable!("a leaf cannot exceed another tree's height by two")
                };
                Some(balance(
                    left_left.clone(),
                    join(Some(left_right.clone()), Some(right)).unwrap(),
                ))
            } else if right.metrics.height > left.metrics.height + 1 {
                let NodeKind::Branch(right_left, right_right) = &right.kind else {
                    unreachable!("a leaf cannot exceed another tree's height by two")
                };
                Some(balance(
                    join(Some(left), Some(right_left.clone())).unwrap(),
                    right_right.clone(),
                ))
            } else {
                Some(branch(left, right))
            }
        }
    }
}

fn balance(left: Arc<Node>, right: Arc<Node>) -> Arc<Node> {
    let left_height = left.metrics.height;
    let right_height = right.metrics.height;
    if left_height > right_height + 1 {
        let NodeKind::Branch(left_left, left_right) = &left.kind else {
            unreachable!("unbalanced left leaf")
        };
        if left_left.metrics.height >= left_right.metrics.height {
            branch(left_left.clone(), branch(left_right.clone(), right))
        } else {
            let NodeKind::Branch(middle_left, middle_right) = &left_right.kind else {
                unreachable!("double rotation requires a branch")
            };
            branch(
                branch(left_left.clone(), middle_left.clone()),
                branch(middle_right.clone(), right),
            )
        }
    } else if right_height > left_height + 1 {
        let NodeKind::Branch(right_left, right_right) = &right.kind else {
            unreachable!("unbalanced right leaf")
        };
        if right_right.metrics.height >= right_left.metrics.height {
            branch(branch(left, right_left.clone()), right_right.clone())
        } else {
            let NodeKind::Branch(middle_left, middle_right) = &right_left.kind else {
                unreachable!("double rotation requires a branch")
            };
            branch(
                branch(left, middle_left.clone()),
                branch(middle_right.clone(), right_right.clone()),
            )
        }
    } else {
        branch(left, right)
    }
}

fn split_node(
    node: Option<Arc<Node>>,
    byte_offset: usize,
) -> (Option<Arc<Node>>, Option<Arc<Node>>) {
    let Some(node) = node else {
        return (None, None);
    };
    match &node.kind {
        NodeKind::Leaf(text) => {
            if byte_offset == 0 {
                (None, Some(node))
            } else if byte_offset == text.len() {
                (Some(node), None)
            } else {
                (
                    Some(copied_leaf(&text[..byte_offset])),
                    Some(copied_leaf(&text[byte_offset..])),
                )
            }
        }
        NodeKind::Branch(left, right) => {
            let left_bytes = left.metrics.bytes;
            if byte_offset < left_bytes {
                let (split_left, remainder) = split_node(Some(left.clone()), byte_offset);
                (split_left, join(remainder, Some(right.clone())))
            } else if byte_offset == left_bytes {
                (Some(left.clone()), Some(right.clone()))
            } else {
                let (remainder, split_right) =
                    split_node(Some(right.clone()), byte_offset - left_bytes);
                (join(Some(left.clone()), remainder), split_right)
            }
        }
    }
}

fn write_text(node: Option<&Node>, output: &mut fmt::Formatter<'_>) -> fmt::Result {
    if let Some(node) = node {
        match &node.kind {
            NodeKind::Leaf(text) => output.write_str(text)?,
            NodeKind::Branch(left, right) => {
                write_text(Some(left), output)?;
                write_text(Some(right), output)?;
            }
        }
    }
    Ok(())
}

fn validate_byte_boundary(node: Option<&Node>, byte_offset: usize) -> Result<(), RopeError> {
    let length = node_metrics(node).bytes;
    if byte_offset > length {
        return Err(RopeError::OffsetOutOfBounds {
            offset: byte_offset,
            length,
        });
    }
    let Some(node) = node else {
        return Ok(());
    };
    match &node.kind {
        NodeKind::Leaf(text) => {
            if text.is_char_boundary(byte_offset) {
                Ok(())
            } else {
                Err(RopeError::InvalidUtf8Boundary { byte_offset })
            }
        }
        NodeKind::Branch(left, right) => {
            if byte_offset < left.metrics.bytes {
                validate_byte_boundary(Some(left), byte_offset)
            } else {
                validate_byte_boundary(Some(right), byte_offset - left.metrics.bytes)
            }
        }
    }
}

fn prefix_metrics(node: Option<&Node>, byte_offset: usize) -> Metrics {
    let Some(node) = node else {
        return Metrics::default();
    };
    match &node.kind {
        NodeKind::Leaf(text) => {
            let prefix = &text[..byte_offset];
            Metrics {
                bytes: byte_offset,
                scalars: prefix.chars().count(),
                utf16_units: prefix.encode_utf16().count(),
                newlines: prefix.bytes().filter(|byte| *byte == b'\n').count(),
                height: 0,
            }
        }
        NodeKind::Branch(left, right) => {
            if byte_offset <= left.metrics.bytes {
                prefix_metrics(Some(left), byte_offset)
            } else {
                add_prefix(
                    left.metrics,
                    prefix_metrics(Some(right), byte_offset - left.metrics.bytes),
                )
            }
        }
    }
}

fn add_prefix(mut left: Metrics, right: Metrics) -> Metrics {
    left.bytes += right.bytes;
    left.scalars += right.scalars;
    left.utf16_units += right.utf16_units;
    left.newlines += right.newlines;
    left
}

fn unit_offset_to_byte(
    node: Option<&Node>,
    offset: usize,
    unit: Unit,
    bytes_before: usize,
    units_before: usize,
) -> Result<usize, RopeError> {
    let Some(node) = node else {
        return Ok(bytes_before);
    };
    match &node.kind {
        NodeKind::Leaf(text) => {
            let mut seen = 0;
            if offset == 0 {
                return Ok(bytes_before);
            }
            for (byte, ch) in text.char_indices() {
                let width = match unit {
                    Unit::Byte => ch.len_utf8(),
                    Unit::Scalar => 1,
                    Unit::Utf16 => ch.len_utf16(),
                };
                if offset == seen {
                    return Ok(bytes_before + byte);
                }
                if offset < seen + width {
                    return match unit {
                        Unit::Utf16 => Err(RopeError::InvalidUtf16Boundary {
                            unit_offset: units_before + offset,
                        }),
                        Unit::Byte => Err(RopeError::InvalidUtf8Boundary {
                            byte_offset: bytes_before + offset,
                        }),
                        Unit::Scalar => unreachable!("scalar offsets cannot split a scalar"),
                    };
                }
                seen += width;
            }
            if offset == seen {
                Ok(bytes_before + text.len())
            } else {
                Err(RopeError::OffsetOutOfBounds {
                    offset,
                    length: seen,
                })
            }
        }
        NodeKind::Branch(left, right) => {
            let left_count = left.metrics.count(unit);
            if offset < left_count {
                unit_offset_to_byte(Some(left), offset, unit, bytes_before, units_before)
            } else {
                unit_offset_to_byte(
                    Some(right),
                    offset - left_count,
                    unit,
                    bytes_before + left.metrics.bytes,
                    units_before + left_count,
                )
            }
        }
    }
}

fn newline_byte_offset(node: Option<&Node>, index: usize) -> usize {
    let node = node.expect("newline index requires a nonempty rope");
    match &node.kind {
        NodeKind::Leaf(text) => {
            let mut seen = 0;
            for (byte, ch) in text.char_indices() {
                if ch == '\n' {
                    if seen == index {
                        return byte;
                    }
                    seen += 1;
                }
            }
            unreachable!("newline count cache is consistent")
        }
        NodeKind::Branch(left, right) => {
            if index < left.metrics.newlines {
                newline_byte_offset(Some(left), index)
            } else {
                left.metrics.bytes + newline_byte_offset(Some(right), index - left.metrics.newlines)
            }
        }
    }
}

fn byte_at(node: Option<&Node>, byte_offset: usize) -> Option<u8> {
    let node = node?;
    if byte_offset >= node.metrics.bytes {
        return None;
    }
    match &node.kind {
        NodeKind::Leaf(text) => Some(text.as_bytes()[byte_offset]),
        NodeKind::Branch(left, right) => {
            if byte_offset < left.metrics.bytes {
                byte_at(Some(left), byte_offset)
            } else {
                byte_at(Some(right), byte_offset - left.metrics.bytes)
            }
        }
    }
}

#[cfg(test)]
mod internal_tests {
    use super::*;

    #[test]
    fn joins_remain_balanced_after_repeated_edge_edits() {
        let mut rope = Rope::empty();
        for _ in 0..300 {
            rope = rope.insert(0, &"x".repeat(300)).unwrap();
        }
        assert_eq!(rope.to_string().len(), 90_000);
        let metrics = rope.metrics();
        let leaf_count = metrics.bytes.div_ceil(MAX_LEAF_BYTES);
        assert!(
            metrics.height <= 2 * (usize::BITS as usize - leaf_count.leading_zeros() as usize) + 1
        );
        assert_eq!(validate_tree(rope.root.as_deref()), metrics.height);
    }

    fn validate_tree(node: Option<&Node>) -> usize {
        match node.map(|node| &node.kind) {
            None => 0,
            Some(NodeKind::Leaf(text)) => {
                assert!(text.len() <= MAX_LEAF_BYTES);
                1
            }
            Some(NodeKind::Branch(left, right)) => {
                let left_height = validate_tree(Some(left));
                let right_height = validate_tree(Some(right));
                assert!(left_height.abs_diff(right_height) <= 1);
                1 + left_height.max(right_height)
            }
        }
    }
}
