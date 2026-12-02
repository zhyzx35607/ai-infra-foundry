use std::io::BufRead;

#[derive(Clone, Debug)]
pub struct Limits {
    pub max_line_bytes: usize,
    pub max_input_bytes: usize,
    pub max_samples: usize,
    pub max_frames: usize,
    pub max_diagnostics: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_line_bytes: 1_048_576,
            max_input_bytes: 64 * 1_048_576,
            max_samples: 2_000_000,
            max_frames: 1024,
            max_diagnostics: 1000,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Sample {
    pub frames: Vec<String>,
    pub weight: f64,
    pub time: Option<String>,
    pub thread: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub line: usize,
    pub column: usize,
    pub kind: String,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ParseReport {
    pub samples: Vec<Sample>,
    pub diagnostics: Vec<Diagnostic>,
    pub diagnostics_dropped: usize,
    pub input_bytes: usize,
    pub lines: usize,
}

struct Collector {
    report: ParseReport,
    limit: usize,
}

impl Collector {
    fn diagnostic(&mut self, line: usize, column: usize, kind: &str, message: impl Into<String>) {
        if self.report.diagnostics.len() < self.limit {
            self.report.diagnostics.push(Diagnostic {
                line,
                column,
                kind: kind.to_owned(),
                message: message.into(),
            });
        } else {
            self.report.diagnostics_dropped += 1;
        }
    }
}

/// Parses folded stacks. A sample is `frame;frame weight`. Backslash escapes
/// the following character, allowing literal semicolons and backslashes.
/// Leading `time=<seconds>` and `thread=<name>` frames carry dimensions.
pub fn parse<R: BufRead>(mut reader: R, limits: &Limits) -> ParseReport {
    let mut collector = Collector {
        report: ParseReport::default(),
        limit: limits.max_diagnostics,
    };
    let mut line_buf = Vec::new();
    let mut total = 0usize;
    loop {
        line_buf.clear();
        let mut over_line = false;
        let mut got_any = false;
        loop {
            let available = match reader.fill_buf() {
                Ok(bytes) => bytes,
                Err(error) => {
                    collector.diagnostic(
                        collector.report.lines + 1,
                        1,
                        "io_error",
                        error.to_string(),
                    );
                    return collector.report;
                }
            };
            if available.is_empty() {
                break;
            }
            got_any = true;
            let newline = available.iter().position(|byte| *byte == b'\n');
            let take = newline.map_or(available.len(), |index| index + 1);
            let remaining = limits.max_input_bytes.saturating_sub(total);
            let accepted = take.min(remaining);
            if accepted > 0 {
                if line_buf.len().saturating_add(accepted) <= limits.max_line_bytes {
                    line_buf.extend_from_slice(&available[..accepted]);
                } else {
                    over_line = true;
                }
                total = total.saturating_add(accepted);
            }
            reader.consume(take);
            if accepted < take {
                collector.report.input_bytes = total;
                collector.diagnostic(
                    collector.report.lines + 1,
                    1,
                    "input_limit",
                    "input byte limit reached",
                );
                return collector.report;
            }
            if newline.is_some() {
                break;
            }
        }
        if !got_any {
            break;
        }
        collector.report.lines += 1;
        collector.report.input_bytes = total;
        if over_line {
            collector.diagnostic(
                collector.report.lines,
                limits.max_line_bytes + 1,
                "line_too_long",
                format!("line exceeds {} bytes", limits.max_line_bytes),
            );
            continue;
        }
        let line = line_buf.strip_suffix(b"\n").unwrap_or(&line_buf);
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        if collector.report.samples.len() >= limits.max_samples {
            collector.diagnostic(
                collector.report.lines,
                1,
                "sample_limit",
                format!("sample limit {} reached", limits.max_samples),
            );
            break;
        }
        match parse_line(line, limits.max_frames) {
            Ok(sample) => collector.report.samples.push(sample),
            Err((column, kind, message)) => {
                collector.diagnostic(collector.report.lines, column, kind, message)
            }
        }
    }
    collector.report.input_bytes = total;
    collector.report
}

fn parse_line(line: &[u8], max_frames: usize) -> Result<Sample, (usize, &'static str, String)> {
    let split = last_unescaped_whitespace(line).ok_or_else(|| {
        if line.last() == Some(&b'\\') {
            (
                line.len(),
                "dangling_escape",
                "backslash must escape a following character".to_owned(),
            )
        } else {
            (
                line.len() + 1,
                "missing_weight",
                "expected a stack followed by a weight".to_owned(),
            )
        }
    })?;
    let weight_start = line[split..]
        .iter()
        .position(|byte| !byte.is_ascii_whitespace())
        .map(|n| split + n)
        .unwrap_or(line.len());
    if weight_start == line.len() {
        return Err((
            line.len() + 1,
            "missing_weight",
            "expected a numeric sample weight".to_owned(),
        ));
    }
    let stack_end = trim_unescaped_space_end(line, split);
    let weight_text = std::str::from_utf8(&line[weight_start..]).map_err(|error| {
        (
            weight_start + error.valid_up_to() + 1,
            "invalid_utf8",
            "weight is not valid UTF-8".to_owned(),
        )
    })?;
    let weight = weight_text.parse::<f64>().map_err(|_| {
        (
            weight_start + 1,
            "invalid_weight",
            format!("invalid sample weight {weight_text:?}"),
        )
    })?;
    if !weight.is_finite() || weight <= 0.0 {
        return Err((
            weight_start + 1,
            "invalid_weight",
            "sample weight must be finite and greater than zero".to_owned(),
        ));
    }
    let raw_stack = &line[..stack_end];
    let stack_text = std::str::from_utf8(raw_stack).map_err(|error| {
        (
            error.valid_up_to() + 1,
            "invalid_utf8",
            "stack is not valid UTF-8".to_owned(),
        )
    })?;
    let frames = decode_frames(stack_text)?;
    if frames.len() > max_frames {
        return Err((
            1,
            "frame_limit",
            format!("stack has {} frames, limit is {max_frames}", frames.len()),
        ));
    }
    if frames.iter().any(String::is_empty) {
        let index = frames.iter().position(String::is_empty).unwrap_or(0);
        return Err((
            frame_column(stack_text, index),
            "empty_frame",
            "stack contains an empty frame".to_owned(),
        ));
    }
    let mut frames = frames.into_iter();
    let mut time = None;
    let mut thread = None;
    let mut remaining = Vec::new();
    let mut metadata_ended = false;
    for (frame_index, frame) in frames.by_ref().enumerate() {
        if !metadata_ended && frame.starts_with("time=") {
            if time.is_some() {
                return Err((
                    frame_column(stack_text, frame_index),
                    "duplicate_dimension",
                    "time dimension appears more than once".to_owned(),
                ));
            }
            let value = frame[5..].parse::<f64>().map_err(|_| {
                (
                    frame_column(stack_text, frame_index) + 5,
                    "invalid_time",
                    "time dimension must be numeric".to_owned(),
                )
            })?;
            if !value.is_finite() || value < 0.0 {
                return Err((
                    frame_column(stack_text, frame_index) + 5,
                    "invalid_time",
                    "time dimension must be finite and nonnegative".to_owned(),
                ));
            }
            time = Some(frame[5..].to_owned());
        } else if !metadata_ended && frame.starts_with("thread=") {
            if thread.is_some() {
                return Err((
                    frame_column(stack_text, frame_index),
                    "duplicate_dimension",
                    "thread dimension appears more than once".to_owned(),
                ));
            }
            let value = frame[7..].to_owned();
            if value.is_empty() {
                return Err((
                    frame_column(stack_text, frame_index) + 7,
                    "invalid_thread",
                    "thread dimension must not be empty".to_owned(),
                ));
            }
            thread = Some(value);
        } else {
            metadata_ended = true;
            remaining.push(frame);
        }
    }
    if remaining.is_empty() {
        return Err((
            1,
            "empty_stack",
            "stack must contain at least one frame".to_owned(),
        ));
    }
    Ok(Sample {
        frames: remaining,
        weight,
        time,
        thread,
    })
}

fn last_unescaped_whitespace(line: &[u8]) -> Option<usize> {
    let mut escaped = false;
    let mut last = None;
    for (index, byte) in line.iter().copied().enumerate() {
        if escaped {
            escaped = false;
        } else if byte == b'\\' {
            escaped = true;
        } else if byte.is_ascii_whitespace() {
            last = Some(index);
        }
    }
    last
}

fn trim_unescaped_space_end(line: &[u8], end: usize) -> usize {
    let mut stack_end = end;
    while stack_end > 0 && line[stack_end - 1].is_ascii_whitespace() {
        let mut backslashes = 0;
        let mut index = stack_end - 1;
        while index > 0 && line[index - 1] == b'\\' {
            backslashes += 1;
            index -= 1;
        }
        if backslashes % 2 == 1 {
            break;
        }
        stack_end -= 1;
    }
    stack_end
}

fn decode_frames(stack: &str) -> Result<Vec<String>, (usize, &'static str, String)> {
    let mut frames = Vec::new();
    let mut frame = String::new();
    let mut escaped = false;
    let mut escape_column = 0;
    for (index, character) in stack.char_indices() {
        if escaped {
            frame.push(character);
            escaped = false;
        } else if character == '\\' {
            escaped = true;
            escape_column = index + 1;
        } else if character == ';' {
            frames.push(std::mem::take(&mut frame));
        } else {
            frame.push(character);
        }
    }
    if escaped {
        return Err((
            escape_column,
            "dangling_escape",
            "backslash must escape a following character".to_owned(),
        ));
    }
    frames.push(frame);
    Ok(frames)
}

fn frame_column(stack: &str, target: usize) -> usize {
    let mut frame = 0;
    let mut escaped = false;
    for (index, byte) in stack.bytes().enumerate() {
        if escaped {
            escaped = false;
        } else if byte == b'\\' {
            escaped = true;
        } else if byte == b';' {
            frame += 1;
            if frame == target {
                return index + 2;
            }
        }
    }
    1
}

#[cfg(test)]
mod tests {
    use super::{parse, Limits};
    use std::io::Cursor;

    #[test]
    fn parses_weights_escaped_frames_and_dimensions() {
        let report = parse(
            Cursor::new(b"time=1.25;thread=worker\\;2;root;leaf\\;name 3.5\n"),
            &Limits::default(),
        );
        assert!(report.diagnostics.is_empty());
        assert_eq!(report.samples.len(), 1);
        assert_eq!(report.samples[0].frames, ["root", "leaf;name"]);
        assert_eq!(report.samples[0].weight, 3.5);
        assert_eq!(report.samples[0].time.as_deref(), Some("1.25"));
        assert_eq!(report.samples[0].thread.as_deref(), Some("worker;2"));
    }

    #[test]
    fn reports_precise_malformed_lines_and_enforces_bounds() {
        let input = b"root 0\nroot\\\nroot;leaf 1\n";
        let limits = Limits {
            max_frames: 1,
            ..Limits::default()
        };
        let report = parse(Cursor::new(input), &limits);
        assert_eq!(report.samples.len(), 0);
        assert_eq!(report.diagnostics[0].kind, "invalid_weight");
        assert_eq!(report.diagnostics[0].line, 1);
        assert_eq!(report.diagnostics[0].column, 6);
        assert_eq!(report.diagnostics[1].kind, "dangling_escape");
        assert_eq!(report.diagnostics[1].column, 5);
        assert_eq!(report.diagnostics[2].kind, "frame_limit");
    }

    #[test]
    fn escaped_space_is_part_of_a_frame() {
        let report = parse(Cursor::new(b"name\\ with\\ spaces 2\n"), &Limits::default());
        assert_eq!(report.samples[0].frames, ["name with spaces"]);
        assert_eq!(report.samples[0].weight, 2.0);
    }

    #[test]
    fn bounds_line_and_diagnostic_storage() {
        let limits = Limits {
            max_line_bytes: 4,
            max_diagnostics: 1,
            ..Limits::default()
        };
        let report = parse(Cursor::new(b"abcdef 1\ninvalid\n"), &limits);
        assert_eq!(report.diagnostics.len(), 1);
        assert_eq!(report.diagnostics[0].kind, "line_too_long");
        assert_eq!(report.diagnostics_dropped, 1);
    }
}
