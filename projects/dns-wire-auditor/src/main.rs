use dns_wire_auditor::{parse, synthetic_cases, Config, Record};
use std::{
    env, fs,
    io::{self, Read},
    process,
};
fn main() {
    if let Err(e) = run() {
        eprintln!("dns-wire-auditor: {e}");
        process::exit(2)
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let (mut cfg, mut path, mut fixtures) = (Config::default(), None, false);
    let mut args = env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--max-packet" => {
                cfg.max_packet_bytes = args.next().ok_or("--max-packet needs a value")?.parse()?
            }
            "--max-records" => {
                cfg.max_records = args.next().ok_or("--max-records needs a value")?.parse()?
            }
            "--max-pointer-depth" => {
                cfg.max_pointer_depth = args
                    .next()
                    .ok_or("--max-pointer-depth needs a value")?
                    .parse()?
            }
            "--fixtures" => fixtures = true,
            "-h" | "--help" => {
                println!("Usage: dns-wire-auditor [--fixtures] [--max-packet N] [--max-records N] [--max-pointer-depth N] [FILE]");
                return Ok(());
            }
            _ if path.is_none() => path = Some(a),
            _ => return Err("unexpected argument".into()),
        }
    }
    if fixtures {
        for (name, bytes) in synthetic_cases() {
            println!(
                "{}",
                serde_json::json!({"version":1,"kind":"fixture","name":name,"packet_hex":hex(&bytes)})
            );
        }
        if path.is_none() {
            return Ok(());
        }
    }
    let mut packet = Vec::new();
    if let Some(p) = path {
        packet = fs::read(p)?
    } else {
        io::stdin()
            .take(cfg.max_packet_bytes.saturating_add(1) as u64)
            .read_to_end(&mut packet)?;
    }
    match parse(&packet, &cfg) {
        Ok(p) => {
            let qs=p.questions.iter().map(|q|serde_json::json!({"name":q.name.value,"start":q.name.start,"wire_len":q.name.wire_len,"type":q.qtype,"class":q.qclass})).collect::<Vec<_>>();
            let section = |v: &[Record]| {
                v.iter().map(|r|serde_json::json!({"name":r.name.value,"type":r.rr_type,"class":r.class,"ttl":r.ttl,"rdata_hex":hex(&r.rdata),"rdata_offset":r.rdata_offset})).collect::<Vec<_>>()
            };
            println!(
                "{}",
                serde_json::json!({"version":1,"kind":"packet","id":p.header.id,"flags":p.header.flags,"qr":p.header.flags&0x8000!=0,"tc":p.header.flags&0x0200!=0,"counts":{"questions":p.header.qdcount,"answers":p.header.ancount,"authorities":p.header.nscount,"additionals":p.header.arcount},"questions":qs,"answers":section(&p.answers),"authorities":section(&p.authorities),"additionals":section(&p.additionals),"consumed":p.consumed,"findings":p.findings.iter().map(|f|serde_json::json!({"code":f.code,"message":f.message})).collect::<Vec<_>>()})
            );
        }
        Err(e) => println!(
            "{}",
            serde_json::json!({"version":1,"kind":"error","code":e.code,"offset":e.offset,"message":e.message})
        ),
    }
    Ok(())
}
fn hex(b: &[u8]) -> String {
    const H: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push(H[(x >> 4) as usize] as char);
        s.push(H[(x & 15) as usize] as char)
    }
    s
}
