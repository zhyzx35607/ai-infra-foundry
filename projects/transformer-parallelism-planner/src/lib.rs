pub mod cost;
pub mod model;

use model::{Input, ResultRow};

pub fn plan(input: &Input) -> Result<Vec<ResultRow>, String> {
    input.validate()?;
    let mut results = Vec::with_capacity(input.candidates.len());
    for candidate in &input.candidates {
        results.push(cost::evaluate(input, candidate)?);
    }
    results.sort_by(|a, b| {
        a.feasible
            .cmp(&b.feasible)
            .reverse()
            .then_with(|| {
                a.estimated_step_seconds
                    .total_cmp(&b.estimated_step_seconds)
            })
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(results)
}
