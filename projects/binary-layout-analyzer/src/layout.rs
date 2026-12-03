use crate::schema::{FieldDef, Profile, Schema};
use std::collections::{BTreeMap, BTreeSet};

const MAX_LAYOUT_DEPTH: usize = 64;
const MAX_EXPANDED_FIELDS: usize = 50_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordLayout {
    pub record: String,
    pub profile: String,
    pub size: u64,
    pub alignment: u64,
    pub fields: Vec<FieldLayout>,
    pub padding: Vec<PaddingRange>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldLayout {
    pub name: String,
    pub ty: String,
    pub offset: u64,
    pub size: u64,
    pub count: u64,
    pub element_stride: u64,
    pub natural_alignment: u64,
    pub effective_alignment: u64,
    pub nested: Option<Box<RecordLayout>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaddingRange {
    pub offset: u64,
    pub size: u64,
    pub kind: String,
    pub repeat_count: Option<u64>,
    pub stride: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: String,
    pub message: String,
    pub record: Option<String>,
    pub field: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldDifference {
    pub path: String,
    pub kind: String,
    pub left_offset: Option<u64>,
    pub right_offset: Option<u64>,
    pub left_size: Option<u64>,
    pub right_size: Option<u64>,
    pub left_alignment: Option<u64>,
    pub right_alignment: Option<u64>,
}

impl Diagnostic {
    fn new(
        code: &str,
        message: impl Into<String>,
        record: Option<&str>,
        field: Option<&str>,
    ) -> Self {
        Self {
            code: code.to_owned(),
            message: message.into(),
            record: record.map(str::to_owned),
            field: field.map(str::to_owned),
        }
    }
}

struct LayoutState<'a> {
    schema: &'a Schema,
    profile: &'a Profile,
    profile_name: &'a str,
    record_stack: Vec<String>,
    expanded_fields: usize,
}

#[derive(Clone, Copy)]
struct TypeLayout {
    size: u64,
    alignment: u64,
}

/// Computes a record's ABI layout. Packing and `max_alignment` cap both natural
/// and explicit field alignment; `align` is a minimum alignment before those
/// profile caps are applied. Endianness is reported alongside the profile by
/// the caller and does not affect offsets or sizes.
pub fn layout_record(
    schema: &Schema,
    record_name: &str,
    profile_name: &str,
) -> Result<RecordLayout, Vec<Diagnostic>> {
    let Some(profile) = schema.profiles.get(profile_name) else {
        return Err(vec![Diagnostic::new(
            "unknown_profile",
            format!("profile `{profile_name}` is not defined"),
            Some(record_name),
            None,
        )]);
    };
    if !schema.records.contains_key(record_name) {
        return Err(vec![Diagnostic::new(
            "unknown_record",
            format!("record `{record_name}` is not defined"),
            Some(record_name),
            None,
        )]);
    }

    let mut state = LayoutState {
        schema,
        profile,
        profile_name,
        record_stack: Vec::new(),
        expanded_fields: 0,
    };
    state.layout(record_name)
}

impl LayoutState<'_> {
    fn layout(&mut self, record_name: &str) -> Result<RecordLayout, Vec<Diagnostic>> {
        if self.record_stack.len() >= MAX_LAYOUT_DEPTH {
            return Err(vec![Diagnostic::new(
                "layout_depth_exceeded",
                format!("record nesting exceeds the limit of {MAX_LAYOUT_DEPTH}"),
                Some(record_name),
                None,
            )]);
        }
        if self.record_stack.iter().any(|item| item == record_name) {
            let mut chain = self.record_stack.join(" -> ");
            if !chain.is_empty() {
                chain.push_str(" -> ");
            }
            chain.push_str(record_name);
            return Err(vec![Diagnostic::new(
                "recursive_layout",
                format!("recursive record layout detected: {chain}"),
                Some(record_name),
                None,
            )]);
        }
        let Some(record) = self.schema.records.get(record_name) else {
            return Err(vec![Diagnostic::new(
                "unknown_record",
                format!("record `{record_name}` is not defined"),
                Some(record_name),
                None,
            )]);
        };

        self.record_stack.push(record_name.to_owned());
        let result = self.layout_record_fields(record_name, record);
        self.record_stack.pop();
        result
    }

    fn layout_record_fields(
        &mut self,
        record_name: &str,
        record: &crate::schema::RecordDef,
    ) -> Result<RecordLayout, Vec<Diagnostic>> {
        let mut cursor = 0_u64;
        let mut record_alignment = 1_u64;
        let mut fields = Vec::with_capacity(record.fields.len());
        let mut padding = Vec::new();
        let mut diagnostics = Vec::new();

        for field in &record.fields {
            self.expanded_fields = self.expanded_fields.saturating_add(1);
            if self.expanded_fields > MAX_EXPANDED_FIELDS {
                return Err(vec![Diagnostic::new(
                    "layout_complexity_exceeded",
                    format!("expanded layout exceeds {MAX_EXPANDED_FIELDS} fields"),
                    Some(record_name),
                    Some(&field.name),
                )]);
            }

            let (type_layout, nested) = self.field_type_layout(record_name, field)?;
            let natural_alignment = type_layout.alignment.max(1);
            let field_alignment = effective_alignment(natural_alignment, field.align, self.profile);
            let field_offset = align_up(cursor, field_alignment).ok_or_else(|| {
                vec![Diagnostic::new(
                    "layout_overflow",
                    format!(
                        "offset alignment overflows while placing field `{}`",
                        field.name
                    ),
                    Some(record_name),
                    Some(&field.name),
                )]
            })?;
            if field_offset > cursor {
                padding.push(PaddingRange {
                    offset: cursor,
                    size: field_offset - cursor,
                    kind: "inter_field".to_owned(),
                    repeat_count: None,
                    stride: None,
                });
            }

            if natural_alignment > 1 && field_offset % natural_alignment != 0 {
                diagnostics.push(Diagnostic::new(
                    "unaligned_field",
                    format!(
                        "field `{}` starts at offset {field_offset}, not aligned to its natural alignment of {natural_alignment}",
                        field.name
                    ),
                    Some(record_name),
                    Some(&field.name),
                ));
            }

            let count = field.count.unwrap_or(1);
            if count == 0 {
                return Err(vec![Diagnostic::new(
                    "invalid_array_count",
                    format!("field `{}` has a zero-length array", field.name),
                    Some(record_name),
                    Some(&field.name),
                )]);
            }
            let element_alignment = effective_alignment(natural_alignment, None, self.profile);
            let element_stride =
                align_up(type_layout.size, element_alignment).ok_or_else(|| {
                    vec![Diagnostic::new(
                        "layout_overflow",
                        format!("element stride overflows for field `{}`", field.name),
                        Some(record_name),
                        Some(&field.name),
                    )]
                })?;
            let repeated_size = element_stride.checked_mul(count - 1).ok_or_else(|| {
                vec![Diagnostic::new(
                    "layout_overflow",
                    format!("array size overflows for field `{}`", field.name),
                    Some(record_name),
                    Some(&field.name),
                )]
            })?;
            let field_size = type_layout.size.checked_add(repeated_size).ok_or_else(|| {
                vec![Diagnostic::new(
                    "layout_overflow",
                    format!("array size overflows for field `{}`", field.name),
                    Some(record_name),
                    Some(&field.name),
                )]
            })?;
            if element_stride > type_layout.size && count > 1 {
                let first_gap = field_offset.checked_add(type_layout.size).ok_or_else(|| {
                    vec![Diagnostic::new(
                        "layout_overflow",
                        format!("array padding offset overflows for field `{}`", field.name),
                        Some(record_name),
                        Some(&field.name),
                    )]
                })?;
                padding.push(PaddingRange {
                    offset: first_gap,
                    size: element_stride - type_layout.size,
                    kind: "array_stride".to_owned(),
                    repeat_count: Some(count - 1),
                    stride: Some(element_stride),
                });
            }
            let next = field_offset.checked_add(field_size).ok_or_else(|| {
                vec![Diagnostic::new(
                    "layout_overflow",
                    format!("field end overflows for field `{}`", field.name),
                    Some(record_name),
                    Some(&field.name),
                )]
            })?;

            if let Some(nested_layout) = nested.as_ref() {
                let repeats = if count > 1 {
                    vec![(count, element_stride)]
                } else {
                    Vec::new()
                };
                collect_nested_unaligned(
                    nested_layout,
                    field_offset,
                    &field.name,
                    &repeats,
                    record_name,
                    &mut diagnostics,
                )?;
            }
            fields.push(FieldLayout {
                name: field.name.clone(),
                ty: field.ty.clone(),
                offset: field_offset,
                size: field_size,
                count,
                element_stride,
                natural_alignment,
                effective_alignment: field_alignment,
                nested,
            });
            cursor = next;
            record_alignment = record_alignment.max(field_alignment);
        }

        let size = align_up(cursor, record_alignment).ok_or_else(|| {
            vec![Diagnostic::new(
                "layout_overflow",
                "record tail alignment overflows",
                Some(record_name),
                None,
            )]
        })?;
        if size > cursor {
            padding.push(PaddingRange {
                offset: cursor,
                size: size - cursor,
                kind: "tail".to_owned(),
                repeat_count: None,
                stride: None,
            });
        }

        padding.sort_by_key(|range| (range.offset, range.kind.clone()));
        Ok(RecordLayout {
            record: record_name.to_owned(),
            profile: self.profile_name.to_owned(),
            size,
            alignment: record_alignment,
            fields,
            padding,
            diagnostics,
        })
    }

    fn field_type_layout(
        &mut self,
        record_name: &str,
        field: &FieldDef,
    ) -> Result<(TypeLayout, Option<Box<RecordLayout>>), Vec<Diagnostic>> {
        if let Some((size, alignment)) = primitive_layout(&field.ty) {
            return Ok((TypeLayout { size, alignment }, None));
        }
        if self.schema.records.contains_key(&field.ty) {
            let nested = self.layout(&field.ty)?;
            let layout = TypeLayout {
                size: nested.size,
                alignment: nested.alignment,
            };
            return Ok((layout, Some(Box::new(nested))));
        }
        Err(vec![Diagnostic::new(
            "unknown_type",
            format!(
                "field `{}` in record `{record_name}` has unknown type `{}`",
                field.name, field.ty
            ),
            Some(record_name),
            Some(&field.name),
        )])
    }
}

/// Nested layout offsets are relative to their record. Check their absolute
/// positions at the containing record's base, including repeated array
/// elements, so packed nested records cannot hide misalignment.
fn collect_nested_unaligned(
    layout: &RecordLayout,
    base_offset: u64,
    prefix: &str,
    repeats: &[(u64, u64)],
    containing_record: &str,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<(), Vec<Diagnostic>> {
    for field in &layout.fields {
        let offset = base_offset.checked_add(field.offset).ok_or_else(|| {
            vec![Diagnostic::new(
                "layout_overflow",
                format!(
                    "absolute offset overflows for nested field `{prefix}.{}`",
                    field.name
                ),
                Some(containing_record),
                Some(prefix),
            )]
        })?;
        let path = format!("{prefix}.{}", field.name);
        let mut positions = repeats.to_vec();
        if field.count > 1 {
            positions.push((field.count, field.element_stride));
        }
        let bad_offset = first_unaligned_offset(offset, field.natural_alignment, &positions)
            .map_err(|()| {
                vec![Diagnostic::new(
                    "layout_overflow",
                    format!("absolute array offset overflows for nested field `{path}`"),
                    Some(containing_record),
                    Some(&path),
                )]
            })?;
        if let Some(bad_offset) = bad_offset {
            diagnostics.push(Diagnostic::new(
                "unaligned_field",
                format!(
                    "nested field `{path}` has an element at offset {bad_offset} that is not aligned to its natural alignment of {}",
                    field.natural_alignment
                ),
                Some(containing_record),
                Some(&path),
            ));
        }

        if let Some(nested) = field.nested.as_deref() {
            collect_nested_unaligned(
                nested,
                offset,
                &path,
                &positions,
                containing_record,
                diagnostics,
            )?;
        }
    }
    Ok(())
}

fn first_unaligned_offset(
    offset: u64,
    alignment: u64,
    repeats: &[(u64, u64)],
) -> Result<Option<u64>, ()> {
    let alignment = alignment.max(1);
    if !offset.is_multiple_of(alignment) {
        return Ok(Some(offset));
    }
    for (count, stride) in repeats {
        if *count > 1 && *stride % alignment != 0 {
            return offset.checked_add(*stride).map(Some).ok_or(());
        }
    }
    Ok(None)
}

/// Reports all top-level and nested field path changes in stable path order.
pub fn compare_layouts(left: &RecordLayout, right: &RecordLayout) -> Vec<FieldDifference> {
    let mut left_fields = BTreeMap::new();
    let mut right_fields = BTreeMap::new();
    collect_field_paths(left, 0, "", &mut left_fields);
    collect_field_paths(right, 0, "", &mut right_fields);

    let mut paths = BTreeSet::new();
    paths.extend(left_fields.keys().cloned());
    paths.extend(right_fields.keys().cloned());
    let mut differences = Vec::new();

    for path in paths {
        match (left_fields.get(&path), right_fields.get(&path)) {
            (Some(left_field), Some(right_field)) => {
                if left_field.offset != right_field.offset {
                    differences.push(FieldDifference {
                        path: path.clone(),
                        kind: "offset".to_owned(),
                        left_offset: Some(left_field.offset),
                        right_offset: Some(right_field.offset),
                        left_size: None,
                        right_size: None,
                        left_alignment: None,
                        right_alignment: None,
                    });
                }
                if left_field.size != right_field.size {
                    differences.push(FieldDifference {
                        path: path.clone(),
                        kind: "size".to_owned(),
                        left_offset: None,
                        right_offset: None,
                        left_size: Some(left_field.size),
                        right_size: Some(right_field.size),
                        left_alignment: None,
                        right_alignment: None,
                    });
                }
                if left_field.alignment != right_field.alignment {
                    differences.push(FieldDifference {
                        path,
                        kind: "alignment".to_owned(),
                        left_offset: None,
                        right_offset: None,
                        left_size: None,
                        right_size: None,
                        left_alignment: Some(left_field.alignment),
                        right_alignment: Some(right_field.alignment),
                    });
                }
            }
            (Some(left_field), None) => differences.push(FieldDifference {
                path,
                kind: "removed".to_owned(),
                left_offset: Some(left_field.offset),
                right_offset: None,
                left_size: Some(left_field.size),
                right_size: None,
                left_alignment: Some(left_field.alignment),
                right_alignment: None,
            }),
            (None, Some(right_field)) => differences.push(FieldDifference {
                path,
                kind: "added".to_owned(),
                left_offset: None,
                right_offset: Some(right_field.offset),
                left_size: None,
                right_size: Some(right_field.size),
                left_alignment: None,
                right_alignment: Some(right_field.alignment),
            }),
            (None, None) => unreachable!("path came from one of the layout maps"),
        }
    }

    if left.size != right.size {
        differences.push(FieldDifference {
            path: "$record".to_owned(),
            kind: "size".to_owned(),
            left_offset: None,
            right_offset: None,
            left_size: Some(left.size),
            right_size: Some(right.size),
            left_alignment: None,
            right_alignment: None,
        });
    }
    if left.alignment != right.alignment {
        differences.push(FieldDifference {
            path: "$record".to_owned(),
            kind: "alignment".to_owned(),
            left_offset: None,
            right_offset: None,
            left_size: None,
            right_size: None,
            left_alignment: Some(left.alignment),
            right_alignment: Some(right.alignment),
        });
    }
    differences
}

#[derive(Clone, Copy)]
struct ComparedField {
    offset: u64,
    size: u64,
    alignment: u64,
}

fn collect_field_paths(
    record: &RecordLayout,
    base_offset: u64,
    prefix: &str,
    output: &mut BTreeMap<String, ComparedField>,
) {
    for field in &record.fields {
        let element_label = if field.count > 1 { "[]" } else { "" };
        let path = if prefix.is_empty() {
            format!("{}{}", field.name, element_label)
        } else {
            format!("{prefix}.{}{}", field.name, element_label)
        };
        let absolute_offset = base_offset.saturating_add(field.offset);
        output.insert(
            path.clone(),
            ComparedField {
                offset: absolute_offset,
                size: field.size,
                alignment: field.effective_alignment,
            },
        );
        if let Some(nested) = &field.nested {
            collect_field_paths(nested, absolute_offset, &path, output);
        }
    }
}

fn effective_alignment(natural: u64, explicit: Option<u64>, profile: &Profile) -> u64 {
    let requested = natural.max(explicit.unwrap_or(1));
    let mut result = requested;
    if let Some(packing) = profile.packing {
        result = result.min(packing);
    }
    if let Some(max_alignment) = profile.max_alignment {
        result = result.min(max_alignment);
    }
    result.max(1)
}

fn align_up(value: u64, alignment: u64) -> Option<u64> {
    let alignment = alignment.max(1);
    let remainder = value % alignment;
    if remainder == 0 {
        Some(value)
    } else {
        value.checked_add(alignment - remainder)
    }
}

fn primitive_layout(name: &str) -> Option<(u64, u64)> {
    let width = match name {
        "bool" | "u8" | "i8" => 1,
        "u16" | "i16" => 2,
        "u32" | "i32" | "f32" => 4,
        "u64" | "i64" | "f64" => 8,
        "u128" | "i128" => 16,
        _ => return None,
    };
    Some((width, width))
}
