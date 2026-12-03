use std::collections::HashMap;
use std::error::Error;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathError {
    path: String,
    reason: String,
}

impl PathError {
    fn new(path: &str, reason: impl Into<String>) -> Self {
        Self {
            path: path.to_owned(),
            reason: reason.into(),
        }
    }
}

impl fmt::Display for PathError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "invalid projection path {:?}: {}",
            self.path, self.reason
        )
    }
}

impl Error for PathError {}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Segment {
    Key(String),
    Index(usize),
    AnyIndex,
}

#[derive(Debug, Default)]
struct Node {
    object_children: HashMap<String, usize>,
    array_children: HashMap<usize, usize>,
    wildcard_child: Option<usize>,
    terminals: Vec<String>,
}

#[derive(Debug)]
pub struct Projection {
    nodes: Vec<Node>,
}

impl Projection {
    pub fn compile(paths: &[String]) -> Result<Self, PathError> {
        let mut projection = Self {
            nodes: vec![Node::default()],
        };

        for path in paths {
            let segments = Self::parse_path(path)?;
            let mut node_id = 0;

            for segment in segments {
                node_id = projection.child_for_segment(node_id, segment);
            }

            let labels = &mut projection.nodes[node_id].terminals;
            if !labels.contains(path) {
                labels.push(path.clone());
            }
        }

        Ok(projection)
    }

    fn parse_path(path: &str) -> Result<Vec<Segment>, PathError> {
        let bytes = path.as_bytes();
        if bytes.first() != Some(&b'$') {
            return Err(PathError::new(path, "a path must start with '$'"));
        }

        let mut segments = Vec::new();
        let mut position = 1;
        while position < bytes.len() {
            match bytes[position] {
                b'.' => {
                    if bytes.get(position + 1) == Some(&b'.') {
                        return Err(PathError::new(
                            path,
                            "recursive descent ('..') is not supported",
                        ));
                    }

                    position += 1;
                    let identifier_start = position;
                    if !bytes
                        .get(position)
                        .is_some_and(|byte| is_identifier_start(*byte))
                    {
                        return Err(PathError::new(path, "expected an identifier after '.'"));
                    }
                    position += 1;
                    while bytes
                        .get(position)
                        .is_some_and(|byte| is_identifier_continue(*byte))
                    {
                        position += 1;
                    }
                    let key = path[identifier_start..position].to_owned();
                    segments.push(Segment::Key(key));
                }
                b'[' => {
                    position += 1;
                    match bytes.get(position).copied() {
                        Some(b'?') => {
                            return Err(PathError::new(
                                path,
                                "filter expressions are not supported",
                            ));
                        }
                        Some(b'*') => {
                            position += 1;
                            expect_closing_bracket(path, bytes, &mut position)?;
                            segments.push(Segment::AnyIndex);
                        }
                        Some(b'\'' | b'"') => {
                            let quote = bytes[position];
                            position += 1;
                            let key = parse_quoted_key(path, bytes, &mut position, quote)?;
                            expect_closing_bracket(path, bytes, &mut position)?;
                            segments.push(Segment::Key(key));
                        }
                        Some(byte) if byte.is_ascii_digit() => {
                            let number_start = position;
                            while bytes
                                .get(position)
                                .is_some_and(|byte| byte.is_ascii_digit())
                            {
                                position += 1;
                            }
                            let index = path[number_start..position]
                                .parse::<usize>()
                                .map_err(|_| PathError::new(path, "array index is too large"))?;
                            expect_closing_bracket(path, bytes, &mut position)?;
                            segments.push(Segment::Index(index));
                        }
                        Some(_) => {
                            return Err(PathError::new(
                                path,
                                "expected an array index, '*', or quoted object key inside brackets",
                            ));
                        }
                        None => {
                            return Err(PathError::new(path, "unterminated bracket expression"));
                        }
                    }
                }
                _ => {
                    return Err(PathError::new(
                        path,
                        format!("unexpected character at byte {}", position),
                    ));
                }
            }
        }

        Ok(segments)
    }

    pub fn root_states(&self) -> Vec<usize> {
        vec![0]
    }

    pub fn object_children(&self, states: &[usize], key: &str) -> Vec<usize> {
        let mut children = Vec::new();
        for state in states {
            if let Some(child) = self.nodes[*state].object_children.get(key) {
                push_unique(&mut children, *child);
            }
        }
        children
    }

    pub fn array_children(&self, states: &[usize], index: usize) -> Vec<usize> {
        let mut children = Vec::new();
        for state in states {
            let node = &self.nodes[*state];
            if let Some(child) = node.array_children.get(&index) {
                push_unique(&mut children, *child);
            }
            if let Some(child) = node.wildcard_child {
                push_unique(&mut children, child);
            }
        }
        children
    }

    pub fn terminals(&self, states: &[usize]) -> Vec<String> {
        let mut paths = Vec::new();
        for state in states {
            for path in &self.nodes[*state].terminals {
                if !paths.contains(path) {
                    paths.push(path.clone());
                }
            }
        }
        paths
    }

    fn child_for_segment(&mut self, parent_id: usize, segment: Segment) -> usize {
        match segment {
            Segment::Key(key) => {
                if let Some(child) = self.nodes[parent_id].object_children.get(&key) {
                    return *child;
                }
                let child = self.nodes.len();
                self.nodes.push(Node::default());
                self.nodes[parent_id].object_children.insert(key, child);
                child
            }
            Segment::Index(index) => {
                if let Some(child) = self.nodes[parent_id].array_children.get(&index) {
                    return *child;
                }
                let child = self.nodes.len();
                self.nodes.push(Node::default());
                self.nodes[parent_id].array_children.insert(index, child);
                child
            }
            Segment::AnyIndex => {
                if let Some(child) = self.nodes[parent_id].wildcard_child {
                    return child;
                }
                let child = self.nodes.len();
                self.nodes.push(Node::default());
                self.nodes[parent_id].wildcard_child = Some(child);
                child
            }
        }
    }
}

fn push_unique(values: &mut Vec<usize>, value: usize) {
    if !values.contains(&value) {
        values.push(value);
    }
}

fn expect_closing_bracket(path: &str, bytes: &[u8], position: &mut usize) -> Result<(), PathError> {
    if bytes.get(*position) != Some(&b']') {
        return Err(PathError::new(
            path,
            format!("expected ']' at byte {}", *position),
        ));
    }
    *position += 1;
    Ok(())
}

fn parse_quoted_key(
    path: &str,
    bytes: &[u8],
    position: &mut usize,
    quote: u8,
) -> Result<String, PathError> {
    let mut decoded = String::new();
    while let Some(byte) = bytes.get(*position).copied() {
        match byte {
            value if value == quote => {
                *position += 1;
                return Ok(decoded);
            }
            b'\\' => {
                *position += 1;
                let escaped = bytes.get(*position).copied().ok_or_else(|| {
                    PathError::new(path, "unterminated escape in quoted object key")
                })?;
                *position += 1;
                match escaped {
                    b'"' => decoded.push('"'),
                    b'\'' => decoded.push('\''),
                    b'\\' => decoded.push('\\'),
                    b'/' => decoded.push('/'),
                    b'b' => decoded.push('\u{0008}'),
                    b'f' => decoded.push('\u{000c}'),
                    b'n' => decoded.push('\n'),
                    b'r' => decoded.push('\r'),
                    b't' => decoded.push('\t'),
                    b'u' => {
                        let first = parse_hex_quad(path, bytes, position)?;
                        let scalar = if (0xd800..=0xdbff).contains(&first) {
                            if bytes.get(*position..*position + 2) != Some(&b"\\u"[..]) {
                                return Err(PathError::new(
                                    path,
                                    "high surrogate must be followed by a low surrogate",
                                ));
                            }
                            *position += 2;
                            let second = parse_hex_quad(path, bytes, position)?;
                            if !(0xdc00..=0xdfff).contains(&second) {
                                return Err(PathError::new(
                                    path,
                                    "high surrogate must be followed by a low surrogate",
                                ));
                            }
                            0x10000
                                + ((u32::from(first) - 0xd800) << 10)
                                + (u32::from(second) - 0xdc00)
                        } else if (0xdc00..=0xdfff).contains(&first) {
                            return Err(PathError::new(path, "unpaired low surrogate in key"));
                        } else {
                            u32::from(first)
                        };
                        let character = char::from_u32(scalar)
                            .ok_or_else(|| PathError::new(path, "invalid Unicode escape"))?;
                        decoded.push(character);
                    }
                    _ => {
                        return Err(PathError::new(
                            path,
                            format!("unsupported escape sequence \\{}", escaped as char),
                        ));
                    }
                }
            }
            0..=0x1f => {
                return Err(PathError::new(
                    path,
                    "unescaped control character in quoted object key",
                ));
            }
            _ => {
                let remainder = std::str::from_utf8(&bytes[*position..])
                    .map_err(|_| PathError::new(path, "path contains invalid UTF-8"))?;
                let character = remainder
                    .chars()
                    .next()
                    .ok_or_else(|| PathError::new(path, "unterminated quoted object key"))?;
                decoded.push(character);
                *position += character.len_utf8();
            }
        }
    }
    Err(PathError::new(path, "unterminated quoted object key"))
}

fn parse_hex_quad(path: &str, bytes: &[u8], position: &mut usize) -> Result<u16, PathError> {
    let end = position
        .checked_add(4)
        .ok_or_else(|| PathError::new(path, "invalid Unicode escape"))?;
    let digits = bytes
        .get(*position..end)
        .ok_or_else(|| PathError::new(path, "incomplete Unicode escape"))?;
    let mut value = 0_u16;
    for digit in digits {
        value = value
            .checked_mul(16)
            .and_then(|value| value.checked_add(u16::from(hex_value(*digit)?)))
            .ok_or_else(|| PathError::new(path, "invalid Unicode escape"))?;
    }
    *position = end;
    Ok(value)
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn is_identifier_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

fn is_identifier_continue(byte: u8) -> bool {
    is_identifier_start(byte) || byte.is_ascii_digit()
}

#[cfg(test)]
mod tests {
    use super::Projection;

    #[test]
    fn compiles_shared_prefixes_and_combines_array_branches() {
        let paths = [
            "$.items[*].name".to_owned(),
            "$.items[2].id".to_owned(),
            "$['items'][2].name".to_owned(),
            "$.items[*].name".to_owned(),
        ];
        let projection = Projection::compile(&paths).expect("valid paths");
        let items = projection.object_children(&projection.root_states(), "items");
        assert_eq!(items.len(), 1);

        let item_two = projection.array_children(&items, 2);
        assert_eq!(item_two.len(), 2);

        let names = projection.object_children(&item_two, "name");
        assert_eq!(
            projection.terminals(&names),
            vec!["$['items'][2].name", "$.items[*].name"]
        );
    }

    #[test]
    fn parses_quoted_keys_and_unicode_escapes() {
        let paths = ["$['a.b'][\"x\\uD83D\\uDE80\"]".to_owned()];
        let projection = Projection::compile(&paths).expect("valid quoted keys");
        let first = projection.object_children(&projection.root_states(), "a.b");
        let second = projection.object_children(&first, "x🚀");
        assert_eq!(
            projection.terminals(&second),
            vec!["$['a.b'][\"x\\uD83D\\uDE80\"]"]
        );
    }

    #[test]
    fn explicitly_rejects_recursive_descent_and_filters() {
        let recursive = Projection::parse_path("$.store..title").expect_err("recursive descent");
        let filter = Projection::parse_path("$.items[?(@.active)]").expect_err("filter");
        assert!(recursive.to_string().contains("recursive descent"));
        assert!(filter.to_string().contains("filter expressions"));
    }

    #[test]
    fn rejects_invalid_indices_and_incomplete_quoted_keys() {
        let invalid_index = Projection::parse_path("$[2x]").expect_err("bad index");
        let incomplete_key = Projection::parse_path("$['name]").expect_err("bad quote");
        assert!(invalid_index.to_string().contains("expected ']'"));
        assert!(incomplete_key.to_string().contains("unterminated"));
    }
}
