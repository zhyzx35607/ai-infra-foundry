use dp_budget_accountant::{compose,parse};
use std::{env,fs,io::{self,Read}};
fn main(){if let Err(e)=run(){eprintln!("error: {e}");std::process::exit(2)}}
fn run()->Result<(),Box<dyn std::error::Error>>{let a:Vec<String>=env::args().collect(); if a.len()<2||a.len()>3{return Err("usage: dp-accountant <schedule.json|-> [basic|renyi]".into())} let mut input=String::new(); if a[1]=="-"{io::stdin().read_to_string(&mut input)?;}else{input=fs::read_to_string(&a[1])?} let s=parse(&input)?; let r=compose(&s,a.get(2).map(String::as_str).unwrap_or("renyi"))?; println!("{}",serde_json::to_string_pretty(&r)?); Ok(())}
