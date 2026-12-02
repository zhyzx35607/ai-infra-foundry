use context_budget_planner::{plan, ContextItem, Utility};
use std::{env, fs, io::{self, BufRead}};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 { return Err("usage: context-budget-planner <items.jsonl> <budget | sweep:START:END:STEP> [priority|power:EXPONENT]".into()); }
    let input = if args[1] == "-" { io::stdin().lock().lines().collect::<Result<Vec<_>,_>>()?.join("\n") } else { fs::read_to_string(&args[1])? };
    let items: Vec<ContextItem> = input.lines().filter(|l| !l.trim().is_empty()).map(serde_json::from_str).collect::<Result<_,_>>()?;
    let utility = match args.get(3).map(String::as_str).unwrap_or("priority") { "priority" => Utility::default(), s if s.starts_with("power:") => Utility::PriorityPower { exponent: s[6..].parse()? }, _ => return Err("utility must be priority or power:EXPONENT".into()) };
    if let Some(spec) = args[2].strip_prefix("sweep:") {
        let nums: Vec<usize> = spec.split(':').map(str::parse).collect::<Result<_,_>>()?;
        if nums.len()!=3 || nums[2]==0 || nums[0]>nums[1] { return Err("sweep must be sweep:START:END:POSITIVE_STEP".into()); }
        let mut reports=Vec::new(); let mut b=nums[0]; loop { reports.push(plan(&items,b,&utility)?); if nums[1]-b<nums[2] { break; } b+=nums[2]; }
        println!("{}",serde_json::to_string_pretty(&reports)?);
    } else { let budget= args[2].parse()?; println!("{}",serde_json::to_string_pretty(&plan(&items,budget,&utility)?)?); }
    Ok(())
}
