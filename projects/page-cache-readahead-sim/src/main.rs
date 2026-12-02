use std::io::{self, Read};
fn main() -> Result<(), Box<dyn std::error::Error>> { let mut s=String::new(); io::stdin().read_to_string(&mut s)?; println!("{}",page_cache_readahead_sim::run_json(&s)?); Ok(()) }
