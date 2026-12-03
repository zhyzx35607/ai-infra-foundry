//! Streaming reconstruction for one optional list of optional `i64` values.
//!
//! The leaf has maximum repetition level 1 and maximum definition level 3:
//! definition 0 is a null list, 1 is an empty list, 2 is a null element, and
//! 3 is a populated element. A repetition level of 0 starts a row. A level of
//! 1 continues the current non-empty list.

use std::error::Error;
use std::fmt;

/// The supported nested schema, written as an explicit contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SchemaContract {
    pub root_field: &'static str,
    pub list_container: &'static str,
    pub element: &'static str,
    pub max_repetition_level: u32,
    pub max_definition_level: u32,
}

/// Optional list of optional signed 64-bit values.
pub const OPTIONAL_LIST_OPTIONAL_I64: SchemaContract = SchemaContract {
    root_field: "optional",
    list_container: "repeated",
    element: "optional i64",
    max_repetition_level: 1,
    max_definition_level: 3,
};

pub const DEF_NULL_LIST: u32 = 0;
pub const DEF_EMPTY_LIST: u32 = 1;
pub const DEF_NULL_ELEMENT: u32 = 2;
pub const DEF_VALUE: u32 = 3;

/// Columnar result for [`OPTIONAL_LIST_OPTIONAL_I64`].
///
/// `offsets` has one more entry than `list_validity`. Element validity covers
/// every list slot, including null elements. `values` is dense and contains
/// only slots whose element validity is true.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NestedColumn {
    pub offsets: Vec<usize>,
    pub list_validity: Vec<bool>,
    pub element_validity: Vec<bool>,
    pub values: Vec<i64>,
}

impl NestedColumn {
    /// Expand the buffers to logical rows, checking that public buffers still
    /// satisfy the nested-column invariants.
    pub fn logical_rows(&self) -> Result<Vec<Option<Vec<Option<i64>>>>, AssembleError> {
        if self.offsets.len() != self.list_validity.len().saturating_add(1) {
            return Err(AssembleError::MalformedOutput(
                "offset and list-validity lengths differ",
            ));
        }
        if self.offsets.first().copied() != Some(0) {
            return Err(AssembleError::MalformedOutput("offsets must start at zero"));
        }
        if self.offsets.last().copied() != Some(self.element_validity.len()) {
            return Err(AssembleError::MalformedOutput(
                "final offset does not cover all elements",
            ));
        }
        let populated_count = self.element_validity.iter().filter(|valid| **valid).count();
        if populated_count != self.values.len() {
            return Err(AssembleError::MalformedOutput(
                "dense values do not match element validity",
            ));
        }

        let mut rows = Vec::with_capacity(self.list_validity.len());
        let mut dense_index = 0usize;
        for (row_index, list_valid) in self.list_validity.iter().copied().enumerate() {
            let start = self.offsets[row_index];
            let end = self.offsets[row_index + 1];
            if start > end || end > self.element_validity.len() {
                return Err(AssembleError::MalformedOutput(
                    "offsets must be monotonic and in bounds",
                ));
            }
            if !list_valid {
                if start != end {
                    return Err(AssembleError::MalformedOutput(
                        "null lists cannot contain elements",
                    ));
                }
                rows.push(None);
                continue;
            }

            let mut elements = Vec::with_capacity(end - start);
            for element_index in start..end {
                if self.element_validity[element_index] {
                    let value = self.values.get(dense_index).copied().ok_or(
                        AssembleError::MalformedOutput("dense value index is out of bounds"),
                    )?;
                    dense_index += 1;
                    elements.push(Some(value));
                } else {
                    elements.push(None);
                }
            }
            rows.push(Some(elements));
        }
        if dense_index != self.values.len() {
            return Err(AssembleError::MalformedOutput(
                "not all dense values were consumed",
            ));
        }
        Ok(rows)
    }
}

/// A malformed page or an invalid output buffer shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssembleError {
    LevelLengthMismatch {
        repetitions: usize,
        definitions: usize,
    },
    ValueCountMismatch {
        expected: usize,
        actual: usize,
    },
    RepetitionOutOfRange {
        index: usize,
        level: u32,
    },
    DefinitionOutOfRange {
        index: usize,
        level: u32,
    },
    ContinuationWithoutRow {
        index: usize,
    },
    ContinuationWithoutListElement {
        index: usize,
        definition: u32,
    },
    ArithmeticOverflow,
    AllocationFailed,
    MalformedOutput(&'static str),
}

impl fmt::Display for AssembleError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LevelLengthMismatch { repetitions, definitions } => write!(
                formatter,
                "repetition/definition length mismatch ({repetitions} vs {definitions})"
            ),
            Self::ValueCountMismatch { expected, actual } => write!(
                formatter,
                "physical value count mismatch (expected {expected}, got {actual})"
            ),
            Self::RepetitionOutOfRange { index, level } => write!(
                formatter,
                "repetition level {level} at entry {index} exceeds maximum {}",
                OPTIONAL_LIST_OPTIONAL_I64.max_repetition_level
            ),
            Self::DefinitionOutOfRange { index, level } => write!(
                formatter,
                "definition level {level} at entry {index} exceeds maximum {}",
                OPTIONAL_LIST_OPTIONAL_I64.max_definition_level
            ),
            Self::ContinuationWithoutRow { index } => {
                write!(formatter, "continuation at entry {index} has no open row")
            }
            Self::ContinuationWithoutListElement { index, definition } => write!(
                formatter,
                "continuation at entry {index} has definition level {definition}, which does not describe a list element"
            ),
            Self::ArithmeticOverflow => write!(formatter, "nested-column size arithmetic overflow"),
            Self::AllocationFailed => write!(formatter, "could not reserve nested-column storage"),
            Self::MalformedOutput(reason) => write!(formatter, "malformed nested-column buffers: {reason}"),
        }
    }
}

impl Error for AssembleError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingRow {
    Null,
    Empty,
    NonEmpty,
}

/// Incrementally assembles pages while retaining the final partial row.
///
/// A page may end on any leaf entry. The next page can therefore begin with a
/// repetition level of 1, continuing the still-open row from the prior page.
#[derive(Debug, Clone)]
pub struct NestedColumnAssembler {
    column: NestedColumn,
    pending_row: Option<PendingRow>,
}

impl Default for NestedColumnAssembler {
    fn default() -> Self {
        Self::new()
    }
}

impl NestedColumnAssembler {
    pub fn new() -> Self {
        Self {
            column: NestedColumn {
                offsets: vec![0],
                list_validity: Vec::new(),
                element_validity: Vec::new(),
                values: Vec::new(),
            },
            pending_row: None,
        }
    }

    /// Consume one page's level streams and physical values.
    ///
    /// Validation and capacity reservation happen before logical buffers are
    /// changed, so a rejected page leaves the assembler reusable as-is.
    pub fn push_page(
        &mut self,
        repetitions: &[u32],
        definitions: &[u32],
        values: &[i64],
    ) -> Result<(), AssembleError> {
        if repetitions.len() != definitions.len() {
            return Err(AssembleError::LevelLengthMismatch {
                repetitions: repetitions.len(),
                definitions: definitions.len(),
            });
        }

        let expected_values = definitions
            .iter()
            .filter(|level| **level == DEF_VALUE)
            .count();
        if values.len() != expected_values {
            return Err(AssembleError::ValueCountMismatch {
                expected: expected_values,
                actual: values.len(),
            });
        }

        let mut simulated_row = self.pending_row;
        let mut rows_to_finalize = 0usize;
        let mut elements_to_add = 0usize;
        for (index, (&repetition, &definition)) in repetitions.iter().zip(definitions).enumerate() {
            if repetition > OPTIONAL_LIST_OPTIONAL_I64.max_repetition_level {
                return Err(AssembleError::RepetitionOutOfRange {
                    index,
                    level: repetition,
                });
            }
            if definition > OPTIONAL_LIST_OPTIONAL_I64.max_definition_level {
                return Err(AssembleError::DefinitionOutOfRange {
                    index,
                    level: definition,
                });
            }

            if repetition == 0 {
                if simulated_row.is_some() {
                    rows_to_finalize = rows_to_finalize
                        .checked_add(1)
                        .ok_or(AssembleError::ArithmeticOverflow)?;
                }
                simulated_row = Some(pending_row_for_definition(definition));
            } else {
                let Some(row) = simulated_row else {
                    return Err(AssembleError::ContinuationWithoutRow { index });
                };
                if definition < DEF_NULL_ELEMENT || row != PendingRow::NonEmpty {
                    return Err(AssembleError::ContinuationWithoutListElement {
                        index,
                        definition,
                    });
                }
            }

            if definition >= DEF_NULL_ELEMENT {
                elements_to_add = elements_to_add
                    .checked_add(1)
                    .ok_or(AssembleError::ArithmeticOverflow)?;
                if repetition == 0 {
                    simulated_row = Some(PendingRow::NonEmpty);
                }
            }
        }

        self.column
            .list_validity
            .len()
            .checked_add(rows_to_finalize)
            .ok_or(AssembleError::ArithmeticOverflow)?;
        self.column
            .offsets
            .len()
            .checked_add(rows_to_finalize)
            .ok_or(AssembleError::ArithmeticOverflow)?;
        let resulting_element_count = self
            .column
            .element_validity
            .len()
            .checked_add(elements_to_add)
            .ok_or(AssembleError::ArithmeticOverflow)?;
        self.column
            .values
            .len()
            .checked_add(expected_values)
            .ok_or(AssembleError::ArithmeticOverflow)?;

        self.column
            .list_validity
            .try_reserve(rows_to_finalize)
            .map_err(|_| AssembleError::AllocationFailed)?;
        self.column
            .offsets
            .try_reserve(rows_to_finalize)
            .map_err(|_| AssembleError::AllocationFailed)?;
        self.column
            .element_validity
            .try_reserve(elements_to_add)
            .map_err(|_| AssembleError::AllocationFailed)?;
        self.column
            .values
            .try_reserve(expected_values)
            .map_err(|_| AssembleError::AllocationFailed)?;

        let mut dense_index = 0usize;
        for (&repetition, &definition) in repetitions.iter().zip(definitions) {
            if repetition == 0 {
                self.finalize_pending_row();
                self.pending_row = Some(pending_row_for_definition(definition));
            }
            if definition >= DEF_NULL_ELEMENT {
                self.column.element_validity.push(definition == DEF_VALUE);
                if definition == DEF_VALUE {
                    self.column.values.push(values[dense_index]);
                    dense_index += 1;
                }
                if repetition == 0 {
                    self.pending_row = Some(PendingRow::NonEmpty);
                }
            }
        }
        debug_assert_eq!(dense_index, values.len());
        debug_assert_eq!(self.column.element_validity.len(), resulting_element_count);
        Ok(())
    }

    /// Finish the stream and return buffers with the last row committed.
    pub fn finish(mut self) -> Result<NestedColumn, AssembleError> {
        if self.pending_row.is_some() {
            self.column
                .list_validity
                .try_reserve(1)
                .map_err(|_| AssembleError::AllocationFailed)?;
            self.column
                .offsets
                .try_reserve(1)
                .map_err(|_| AssembleError::AllocationFailed)?;
            self.finalize_pending_row();
        }
        Ok(self.column)
    }

    fn finalize_pending_row(&mut self) {
        if let Some(row) = self.pending_row.take() {
            self.column.list_validity.push(row != PendingRow::Null);
            self.column.offsets.push(self.column.element_validity.len());
        }
    }
}

fn pending_row_for_definition(definition: u32) -> PendingRow {
    match definition {
        DEF_NULL_LIST => PendingRow::Null,
        DEF_EMPTY_LIST => PendingRow::Empty,
        DEF_NULL_ELEMENT | DEF_VALUE => PendingRow::NonEmpty,
        _ => unreachable!("definition levels are checked before conversion"),
    }
}

#[cfg(test)]
mod tests {
    use super::{AssembleError, NestedColumnAssembler};

    #[test]
    fn preserves_null_empty_null_element_and_value_across_page_splits() {
        let mut assembler = NestedColumnAssembler::new();
        assembler.push_page(&[0, 0], &[0, 1], &[]).unwrap();
        assembler.push_page(&[0, 1], &[2, 3], &[41]).unwrap();
        assembler.push_page(&[0], &[3], &[-7]).unwrap();
        let rows = assembler.finish().unwrap().logical_rows().unwrap();
        assert_eq!(
            rows,
            vec![
                None,
                Some(vec![]),
                Some(vec![None, Some(41)]),
                Some(vec![Some(-7)])
            ]
        );
    }

    #[test]
    fn rejects_bad_continuations_atomically() {
        let mut assembler = NestedColumnAssembler::new();
        assembler.push_page(&[0], &[1], &[]).unwrap();
        let err = assembler.push_page(&[1], &[2], &[]).unwrap_err();
        assert_eq!(
            err,
            AssembleError::ContinuationWithoutListElement {
                index: 0,
                definition: 2
            }
        );
        let rows = assembler.finish().unwrap().logical_rows().unwrap();
        assert_eq!(rows, vec![Some(vec![])]);
    }

    #[test]
    fn rejects_a_page_that_starts_with_a_continuation() {
        let mut assembler = NestedColumnAssembler::new();
        assert_eq!(
            assembler.push_page(&[1], &[3], &[5]).unwrap_err(),
            AssembleError::ContinuationWithoutRow { index: 0 }
        );
    }
}
