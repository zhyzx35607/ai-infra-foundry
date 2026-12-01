use serde::Serialize;
use std::{fs, path::Path, process::Command, sync::atomic::{AtomicU64, Ordering}};

const MAX_FILE: usize = 4 * 1024 * 1024;
const MAX_CERTS: usize = 32;
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub code: String,
    pub severity: String,
    pub status: String,
    pub message: String,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub result: String,
    pub hostname: Option<String>,
    pub certificates: usize,
    pub findings: Vec<Finding>,
}

impl Report {
    fn add(&mut self, code: &str, severity: &str, status: &str, message: impl Into<String>) {
        self.findings.push(Finding { code: code.into(), severity: severity.into(), status: status.into(), message: message.into() });
    }

    fn finish(&mut self) {
        self.findings.sort_by(|a, b| (&a.code, &a.message).cmp(&(&b.code, &b.message)));
        self.result = if self.findings.iter().any(|f| f.status == "invalid") { "invalid" }
            else if self.findings.iter().any(|f| f.status == "indeterminate") { "indeterminate" }
            else if self.findings.iter().any(|f| f.severity == "warning") { "policy_warning" }
            else { "valid" }.into();
    }
}

fn read_bounded(path: &Path) -> Result<Vec<u8>, String> {
    let metadata = fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if metadata.len() as usize > MAX_FILE { return Err(format!("{} exceeds {MAX_FILE} byte limit", path.display())); }
    fs::read(path).map_err(|e| format!("{}: {e}", path.display()))
}

fn decode_certs(data: &[u8], name: &str) -> Result<Vec<Vec<u8>>, String> {
    if data.len() > MAX_FILE { return Err(format!("{name} exceeds size limit")); }
    let text = std::str::from_utf8(data).ok();
    if let Some(text) = text.filter(|s| s.contains("-----BEGIN CERTIFICATE-----")) {
        let mut certs = Vec::new();
        let mut rest = text;
        while let Some(start) = rest.find("-----BEGIN CERTIFICATE-----") {
            rest = &rest[start + 27..];
            let end = rest.find("-----END CERTIFICATE-----").ok_or_else(|| format!("{name} has unterminated PEM certificate"))?;
            let b64: String = rest[..end].chars().filter(|c| !c.is_whitespace()).collect();
            let der = decode_base64(&b64).ok_or_else(|| format!("{name} has invalid PEM base64"))?;
            validate_der(&der).map_err(|e| format!("{name}: {e}"))?;
            certs.push(der);
            if certs.len() > MAX_CERTS { return Err(format!("{name} exceeds {MAX_CERTS} certificate limit")); }
            rest = &rest[end + 25..];
        }
        if certs.is_empty() { return Err(format!("{name} contains no certificates")); }
        return Ok(certs);
    }
    validate_der(data).map_err(|e| format!("{name}: {e}"))?;
    Ok(vec![data.to_vec()])
}

fn decode_base64(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let mut acc = 0u32;
    let mut bits = 0;
    for c in s.bytes() {
        if c == b'=' { break; }
        let v = match c { b'A'..=b'Z' => c-b'A', b'a'..=b'z' => c-b'a'+26, b'0'..=b'9' => c-b'0'+52, b'+' => 62, b'/' => 63, _ => return None };
        acc = (acc << 6) | u32::from(v); bits += 6;
        if bits >= 8 { bits -= 8; out.push((acc >> bits) as u8); }
    }
    Some(out)
}

fn validate_der(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() < 4 || bytes[0] != 0x30 { return Err("input is not a DER certificate".into()); }
    let (length, header) = match bytes[1] { n @ 0..=127 => (n as usize, 2), 0x81 if bytes.len() >= 3 => (bytes[2] as usize, 3), 0x82 if bytes.len() >= 4 => (usize::from(u16::from_be_bytes([bytes[2], bytes[3]])), 4), _ => return Err("unsupported or malformed DER length".into()) };
    if header + length != bytes.len() { return Err("DER length does not match input".into()); }
    Ok(())
}

fn temp_path(label: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("tls-cert-auditor-{}-{}-{label}.pem", std::process::id(), NEXT_TEMP.fetch_add(1, Ordering::Relaxed)))
}

fn write_certs(path: &Path, certs: &[Vec<u8>]) -> Result<(), String> {
    let mut pem = String::new();
    for der in certs {
        pem.push_str("-----BEGIN CERTIFICATE-----\n");
        let encoded = encode_base64(der);
        for line in encoded.as_bytes().chunks(64) { pem.push_str(std::str::from_utf8(line).unwrap()); pem.push('\n'); }
        pem.push_str("-----END CERTIFICATE-----\n");
    }
    fs::write(path, pem).map_err(|e| e.to_string())
}

fn encode_base64(data: &[u8]) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in data.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 { out.push(if i > c.len() { '=' } else { TABLE[((n >> (18 - i * 6)) & 63) as usize] as char }); }
    }
    out
}

fn openssl(args: &[&str]) -> Result<String, String> {
    let out = Command::new("openssl").args(args).output().map_err(|e| format!("cannot run OpenSSL: {e}"))?;
    Ok(format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
}

pub fn audit(chain_path: &Path, roots_path: &Path, hostname: Option<&str>, at: Option<&str>) -> Result<Report, String> {
    let chain = decode_certs(&read_bounded(chain_path)?, "chain")?;
    let roots = decode_certs(&read_bounded(roots_path)?, "trust roots")?;
    let leaf = temp_path("leaf"); let untrusted = temp_path("untrusted"); let root = temp_path("roots");
    write_certs(&leaf, &chain[..1])?; write_certs(&untrusted, &chain[1..])?; write_certs(&root, &roots)?;
    let mut report = Report { result: String::new(), hostname: hostname.map(str::to_owned), certificates: chain.len(), findings: Vec::new() };
    let mut verify_args = vec!["verify", "-purpose", "sslserver", "-no-CAfile", "-no-CApath", "-CAfile", root.to_str().ok_or("invalid temp path")?];
    if chain.len() > 1 { verify_args.extend(["-untrusted", untrusted.to_str().ok_or("invalid temp path")?]); }
    if let Some(host) = hostname { verify_args.extend(["-verify_hostname", host]); }
    if let Some(time) = at { verify_args.extend(["-attime", time]); }
    verify_args.push(leaf.to_str().ok_or("invalid temp path")?);
    let verified = openssl(&verify_args)?;
    if !verified.contains(": OK") {
        let lower = verified.to_ascii_lowercase();
        let (code, status) = if lower.contains("expired") || lower.contains("not yet valid") { ("CERT_VALIDITY", "invalid") }
            else if lower.contains("hostname") || lower.contains("host name") { ("HOSTNAME_MISMATCH", "invalid") }
            else if lower.contains("key usage") || lower.contains("unsupported certificate purpose") { ("KEY_USAGE", "invalid") }
            else if lower.contains("permitted subtree") || lower.contains("excluded subtree") { ("NAME_CONSTRAINTS", "invalid") }
            else if lower.contains("unable to get local issuer") || lower.contains("self-signed") { ("UNTRUSTED_CHAIN", "invalid") }
            else if lower.contains("certificate signature failure") || lower.contains("certificate verify failed") { ("CHAIN_SIGNATURE", "invalid") }
            else { ("VERIFY_INDETERMINATE", "indeterminate") };
        report.add(code, "error", status, verified.trim());
    }
    if chain.len() > 1 {
        for pair in chain.windows(2) {
            let child = temp_path("child"); let parent = temp_path("parent");
            write_certs(&child, &pair[..1])?; write_certs(&parent, &pair[1..])?;
            let child_s = child.to_str().ok_or("invalid temp path")?; let parent_s = parent.to_str().ok_or("invalid temp path")?;
            let issuer = openssl(&["x509", "-in", child_s, "-noout", "-issuer"])?;
            let subject = openssl(&["x509", "-in", parent_s, "-noout", "-subject"])?;
            if issuer.trim_start_matches("issuer=").trim() != subject.trim_start_matches("subject=").trim() {
                report.add("CHAIN_ORDER", "error", "invalid", "adjacent certificates do not have matching issuer and subject names");
            }
            let _ = fs::remove_file(child); let _ = fs::remove_file(parent);
        }
    }
    for cert in &chain {
        let cert_path = temp_path("inspect"); write_certs(&cert_path, std::slice::from_ref(cert))?;
        let cert_s = cert_path.to_str().ok_or("invalid temp path")?;
        let info = openssl(&["x509", "-in", cert_s, "-noout", "-text"])?;
        if info.contains("Public-Key: (1024 bit)") { report.add("WEAK_KEY", "warning", "policy_warning", "certificate uses a 1024-bit public key"); }
        if info.contains("Signature Algorithm: md5WithRSAEncryption") || info.contains("Signature Algorithm: sha1WithRSAEncryption") { report.add("WEAK_SIGNATURE", "warning", "policy_warning", "certificate uses MD5 or SHA-1 signature algorithm"); }
        let _ = fs::remove_file(cert_path);
    }
    for path in [&leaf, &untrusted, &root] { let _ = fs::remove_file(path); }
    report.finish();
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn base64_roundtrip() { let data = b"certificate bytes"; assert_eq!(decode_base64(&encode_base64(data)).unwrap(), data); }
    #[test]
    fn rejects_truncated_der() { assert!(validate_der(&[0x30, 0x03, 0x01]).is_err()); }
}
