use python_marker_resolver::{resolve, Environment, Requirement};
use std::io::{self, BufRead};

#[derive(serde::Deserialize)]
struct Input { environment: Environment, #[serde(default)] requirements: Vec<Requirement> }

fn main(){
    let mut failed=false;
    for (n,line) in io::stdin().lock().lines().enumerate(){
        let result=line.map_err(|e|e.to_string()).and_then(|s|serde_json::from_str::<Input>(&s).map_err(|e|e.to_string()));
        match result { Ok(input)=>{let out=resolve(&input.requirements,&input.environment);failed|=!out.diagnostics.is_empty();println!("{}",serde_json::to_string(&out).expect("serializable result"));}, Err(e)=>{failed=true;println!("{}",serde_json::json!({"line":n+1,"error":e}));} }
    }
    if failed{std::process::exit(1)}
}
