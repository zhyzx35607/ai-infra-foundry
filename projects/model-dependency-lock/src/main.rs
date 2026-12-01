use model_dependency_lock::{
    canonical, parse_manifest, parse_registry, resolve, verify, Error, Registry,
};
use std::{env, fs, path::PathBuf, process};
fn run() -> Result<(), Error> {
    let a: Vec<String> = env::args().skip(1).collect();
    if a.is_empty() {
        return Err(Error::Invalid("usage: model-lock resolve MANIFEST REGISTRY... --out LOCK | inspect LOCK | verify LOCK REGISTRY...".into()));
    }
    match a[0].as_str() {
        "resolve" => {
            if a.len() < 5 {
                return Err(Error::Invalid(
                    "resolve requires MANIFEST REGISTRY... --out LOCK".into(),
                ));
            }
            let outpos = a
                .iter()
                .position(|x| x == "--out")
                .ok_or_else(|| Error::Invalid("missing --out".into()))?;
            if outpos < 3 || outpos + 1 >= a.len() {
                return Err(Error::Invalid("invalid resolve arguments".into()));
            }
            let m = parse_manifest(&PathBuf::from(&a[1]))?;
            let rs = a[2..outpos]
                .iter()
                .map(|x| parse_registry(&PathBuf::from(x)))
                .collect::<Result<Vec<_>, _>>()?;
            let lock = resolve(&m, &rs)?;
            fs::write(&a[outpos + 1], canonical(&lock)?)?;
        }
        "inspect" => {
            if a.len() != 2 {
                return Err(Error::Invalid("inspect requires LOCK".into()));
            }
            let bytes = fs::read(&a[1])?;
            let lock: serde_json::Value = serde_json::from_slice(&bytes)?;
            println!("{}", serde_json::to_string_pretty(&lock)?);
        }
        "verify" => {
            if a.len() < 3 {
                return Err(Error::Invalid("verify requires LOCK REGISTRY...".into()));
            }
            let rs: Vec<Registry> = a[2..]
                .iter()
                .map(|x| parse_registry(&PathBuf::from(x)))
                .collect::<Result<_, _>>()?;
            let lock = verify(&PathBuf::from(&a[1]), &rs)?;
            println!("verified {} artifacts", lock.artifacts.len());
        }
        x => return Err(Error::Invalid(format!("unknown operation {x}"))),
    }
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        process::exit(2)
    }
}
