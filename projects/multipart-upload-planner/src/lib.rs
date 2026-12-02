use serde::{Deserialize, Serialize};

pub mod trace;

/// Provider-neutral service limits for a multipart upload.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProviderProfile {
    pub min_part_size_bytes: u64,
    pub max_part_size_bytes: u64,
    pub max_parts: u32,
    pub max_object_size_bytes: u64,
    #[serde(default = "default_final_min")]
    pub min_final_part_size_bytes: u64,
}

fn default_final_min() -> u64 {
    1
}

impl ProviderProfile {
    /// Returns all profile configuration errors, in stable order.
    pub fn diagnostics(&self) -> Vec<String> {
        let mut errors = Vec::new();
        if self.min_part_size_bytes == 0 {
            errors.push("min_part_size_bytes must be positive".into());
        }
        if self.max_part_size_bytes < self.min_part_size_bytes {
            errors.push("max_part_size_bytes must be at least min_part_size_bytes".into());
        }
        if self.max_parts == 0 {
            errors.push("max_parts must be positive".into());
        }
        if self.max_object_size_bytes == 0 {
            errors.push("max_object_size_bytes must be positive".into());
        }
        if self.min_final_part_size_bytes == 0
            || self.min_final_part_size_bytes > self.max_part_size_bytes
        {
            errors.push(
                "min_final_part_size_bytes must be positive and no larger than max_part_size_bytes"
                    .into(),
            );
        }
        errors
    }

    pub fn validate(&self) -> Result<(), String> {
        let errors = self.diagnostics();
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Part {
    pub number: u32,
    pub offset_bytes: u64,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UploadPlan {
    pub object_size_bytes: u64,
    pub part_size_bytes: u64,
    pub concurrency: usize,
    pub parts: Vec<Part>,
    /// Part uploads plus one completion request.
    pub request_count: u64,
    /// Bytes that can be retained if the upload is interrupted after any part.
    pub recoverable_work_bytes: u64,
}

/// Selects the largest legal uniform part size, which minimizes part count.
/// The final part may be shorter than the provider's non-final minimum.
pub fn plan_upload(
    profile: &ProviderProfile,
    object_size: u64,
    concurrency: usize,
) -> Result<UploadPlan, String> {
    profile.validate()?;
    if object_size == 0 {
        return Err("object_size_bytes must be positive".into());
    }
    if object_size > profile.max_object_size_bytes {
        return Err(format!(
            "object size {object_size} exceeds provider maximum {}",
            profile.max_object_size_bytes
        ));
    }
    if concurrency == 0 {
        return Err("concurrency must be positive".into());
    }
    let count = ceil_div(object_size, profile.max_part_size_bytes);
    if count > u64::from(profile.max_parts) {
        return Err(format!(
            "upload requires {count} parts, exceeding provider maximum {}",
            profile.max_parts
        ));
    }
    let count = count as u32;
    let minimum_total = u64::from(count - 1)
        .checked_mul(profile.min_part_size_bytes)
        .and_then(|value| value.checked_add(profile.min_final_part_size_bytes))
        .ok_or_else(|| "minimum part-size total overflows".to_owned())?;
    if object_size < minimum_total {
        return Err("object cannot be partitioned within provider part-size bounds".into());
    }
    let mut offset = 0_u64;
    let mut remaining = object_size;
    let mut parts = Vec::with_capacity(count as usize);
    for index in 0..count {
        let slots_after = u64::from(count - index - 1);
        let minimum_after = if slots_after == 0 {
            0
        } else {
            (slots_after - 1) * profile.min_part_size_bytes + profile.min_final_part_size_bytes
        };
        let minimum_here = if index + 1 == count {
            profile.min_final_part_size_bytes
        } else {
            profile.min_part_size_bytes
        };
        let size = remaining
            .saturating_sub(minimum_after)
            .min(profile.max_part_size_bytes);
        if size < minimum_here {
            return Err("object cannot be partitioned within provider part-size bounds".into());
        }
        parts.push(Part {
            number: index + 1,
            offset_bytes: offset,
            size_bytes: size,
        });
        offset += size;
        remaining -= size;
    }
    Ok(UploadPlan {
        object_size_bytes: object_size,
        part_size_bytes: parts.iter().map(|part| part.size_bytes).max().unwrap_or(0),
        concurrency: concurrency.min(count as usize),
        request_count: u64::from(count) + 1,
        recoverable_work_bytes: object_size
            .saturating_sub(parts.last().map_or(object_size, |p| p.size_bytes)),
        parts,
    })
}

fn ceil_div(n: u64, d: u64) -> u64 {
    n / d + u64::from(!n.is_multiple_of(d))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn profile() -> ProviderProfile {
        ProviderProfile {
            min_part_size_bytes: 5,
            max_part_size_bytes: 10,
            max_parts: 10,
            max_object_size_bytes: 100,
            min_final_part_size_bytes: 1,
        }
    }

    #[test]
    fn partition_minimizes_count_and_covers_each_byte_once() {
        let plan = plan_upload(&profile(), 23, 8).unwrap();
        assert_eq!(plan.parts.len(), 3);
        assert_eq!(plan.concurrency, 3);
        assert_eq!(plan.parts.iter().map(|p| p.size_bytes).sum::<u64>(), 23);
        assert!(plan
            .parts
            .windows(2)
            .all(|w| w[0].offset_bytes + w[0].size_bytes == w[1].offset_bytes));
        let mut high_minimum = profile();
        high_minimum.min_part_size_bytes = 8;
        let edge = plan_upload(&high_minimum, 21, 2).unwrap();
        assert_eq!(
            edge.parts.iter().map(|p| p.size_bytes).collect::<Vec<_>>(),
            vec![10, 10, 1]
        );
    }

    #[test]
    fn validates_profile_and_minimum_boundaries() {
        let mut p = profile();
        assert!(plan_upload(&p, 5, 1).is_ok());
        assert!(plan_upload(&p, 4, 1).is_ok()); // one-part final is exempt from non-final minimum
        p.min_part_size_bytes = 11;
        assert!(p.validate().is_err());
        p = profile();
        p.max_parts = 1;
        assert!(plan_upload(&p, 11, 1).is_err());
    }
}
