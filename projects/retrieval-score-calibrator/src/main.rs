use retrieval_score_calibrator::{calibrate, parse_input, Constraint, Method, Options};
use std::io::{self, Read};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut options = Options::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--method" => {
                options.method = match args.next().as_deref() {
                    Some("quantile") => Method::Quantile { knots: 16 },
                    Some("piecewise") => Method::PiecewiseLinear,
                    _ => return Err("--method must be quantile or piecewise".into()),
                }
            }
            "--constraint" => {
                let name = args.next().ok_or("--constraint requires a value")?;
                let value = args
                    .next()
                    .ok_or("--constraint requires a numeric value")?
                    .parse::<f64>()?;
                options.constraint = match name.as_str() {
                    "precision" => Constraint::MinPrecision(value),
                    "recall" => Constraint::MinRecall(value),
                    "cost" => Constraint::MaxCost(value),
                    _ => return Err("constraint must be precision, recall, or cost".into()),
                };
            }
            "--fp-cost" => {
                options.false_positive_cost =
                    args.next().ok_or("--fp-cost requires a value")?.parse()?
            }
            "--fn-cost" => {
                options.false_negative_cost =
                    args.next().ok_or("--fn-cost requires a value")?.parse()?
            }
            _ => return Err(format!("unknown argument: {arg}").into()),
        }
    }
    let mut input = Vec::new();
    io::stdin()
        .take((1024_u64 * 1024 * 1024) + 1)
        .read_to_end(&mut input)?;
    if input.len() > 1024 * 1024 * 1024 {
        return Err("input exceeds 1 GiB".into());
    }
    let records = parse_input(&input[..])?;
    let report = calibrate(&records, &options)?;
    println!("{}", serde_json::to_string(&report)?);
    Ok(())
}
