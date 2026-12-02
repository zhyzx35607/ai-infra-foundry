use crate::{
    crypto,
    records::{DnsKey, Ds, Rrsig},
};
use serde::Serialize;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LinkStatus {
    Valid,
    MissingDs,
    MissingDnskey,
    UnsupportedAlgorithm,
    DigestMismatch,
    SignatureInvalid,
    Expired,
    NotYetValid,
    InvalidEvidence,
}

#[derive(Debug, Clone, Serialize)]
pub struct LinkReport {
    pub zone: String,
    pub status: LinkStatus,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ValidationReport {
    pub trusted: bool,
    pub links: Vec<LinkReport>,
}

#[derive(Debug, Clone, Default)]
pub struct Evidence {
    pub dnskeys: Vec<DnsKey>,
    pub ds: Vec<Ds>,
    pub signatures: Vec<Rrsig>,
}

fn fail(
    zone: &str,
    status: LinkStatus,
    reason: impl Into<String>,
    mut links: Vec<LinkReport>,
) -> ValidationReport {
    links.push(LinkReport {
        zone: zone.into(),
        status,
        reason: reason.into(),
    });
    ValidationReport {
        trusted: false,
        links,
    }
}

fn labels(name: &str) -> Vec<&str> {
    name.trim_end_matches('.')
        .split('.')
        .filter(|s| !s.is_empty())
        .collect()
}

fn wire_name(name: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    if name == "." {
        return Ok(vec![0]);
    }
    for label in labels(name) {
        if label.len() > 63 {
            return Err(format!("invalid DNS label in {name}"));
        }
        out.push(label.len() as u8);
        out.extend(label.as_bytes().iter().map(u8::to_ascii_lowercase));
    }
    out.push(0);
    if out.len() > 255 {
        return Err(format!("DNS name exceeds 255 wire bytes: {name}"));
    }
    Ok(out)
}

fn dnskey_rdata(key: &DnsKey) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + key.public_key.len());
    out.extend_from_slice(&key.flags.to_be_bytes());
    out.push(key.protocol);
    out.push(key.algorithm);
    out.extend_from_slice(&key.public_key);
    out
}
fn ds_rdata(ds: &Ds) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + ds.digest.len());
    out.extend_from_slice(&ds.key_tag.to_be_bytes());
    out.push(ds.algorithm);
    out.push(ds.digest_type);
    out.extend_from_slice(&ds.digest);
    out
}
fn type_code(covered: &str) -> Option<u16> {
    match covered {
        "DNSKEY" => Some(48),
        "DS" => Some(43),
        _ => None,
    }
}

fn canonical_owner(owner: &str, labels_count: u8) -> Result<Vec<u8>, String> {
    let parts = labels(owner);
    let owner_wire = if parts.len() > usize::from(labels_count) {
        let keep = &parts[parts.len() - usize::from(labels_count)..];
        let mut wildcard = vec![1, b'*'];
        wildcard.extend(wire_name(&format!("{}.", keep.join(".")))?);
        wildcard
    } else {
        wire_name(owner)?
    };
    Ok(owner_wire)
}

fn signed_data(
    owner: &str,
    rrsig: &Rrsig,
    records: &[(String, Vec<u8>)],
) -> Result<Vec<u8>, String> {
    let covered = type_code(&rrsig.type_covered)
        .ok_or_else(|| format!("unsupported signed RR type {}", rrsig.type_covered))?;
    let mut out = Vec::new();
    out.extend_from_slice(&covered.to_be_bytes());
    out.push(rrsig.algorithm);
    out.push(rrsig.labels);
    out.extend_from_slice(&rrsig.original_ttl.to_be_bytes());
    out.extend_from_slice(&rrsig.expiration.to_be_bytes());
    out.extend_from_slice(&rrsig.inception.to_be_bytes());
    out.extend_from_slice(&rrsig.key_tag.to_be_bytes());
    out.extend(wire_name(&rrsig.signer_name)?);
    let owner_wire = canonical_owner(owner, rrsig.labels)?;
    let mut sorted = records.to_vec();
    sorted.sort_by(|a, b| a.1.cmp(&b.1));
    for (_, rdata) in sorted {
        if rdata.len() > u16::MAX as usize {
            return Err("RR RDATA exceeds 65535 bytes".into());
        }
        out.extend_from_slice(&owner_wire);
        out.extend_from_slice(&covered.to_be_bytes());
        out.extend_from_slice(&1u16.to_be_bytes());
        out.extend_from_slice(&rrsig.original_ttl.to_be_bytes());
        out.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
        out.extend_from_slice(&rdata);
    }
    Ok(out)
}

fn time_status(sig: &Rrsig, now: u32) -> Option<(LinkStatus, String)> {
    // RFC 1982 serial arithmetic handles the 32-bit wraparound in DNSSEC times.
    if now.wrapping_sub(sig.inception) >= 0x8000_0000 {
        return Some((
            LinkStatus::NotYetValid,
            format!("signature is not valid until {}", sig.inception),
        ));
    }
    if sig.expiration.wrapping_sub(now) >= 0x8000_0000 {
        return Some((
            LinkStatus::Expired,
            format!("signature expired at {}", sig.expiration),
        ));
    }
    None
}

fn find_key<'a>(keys: &'a [DnsKey], owner: &str, tag: u16, alg: u8) -> Option<&'a DnsKey> {
    keys.iter().find(|key| {
        key.owner == owner && key.algorithm == alg && crypto::key_tag(&dnskey_rdata(key)) == tag
    })
}

fn verify_set(
    owner: &str,
    rrtype: &str,
    records: &[(String, Vec<u8>)],
    signer: &DnsKey,
    sigs: &[Rrsig],
    now: u32,
) -> Result<(), (LinkStatus, String)> {
    let sig = sigs
        .iter()
        .find(|sig| {
            sig.owner == owner
                && sig.type_covered == rrtype
                && sig.signer_name == signer.owner
                && sig.key_tag == crypto::key_tag(&dnskey_rdata(signer))
                && sig.algorithm == signer.algorithm
        })
        .ok_or((
            LinkStatus::SignatureInvalid,
            format!(
                "missing {rrtype} RRSIG by key {}",
                crypto::key_tag(&dnskey_rdata(signer))
            ),
        ))?;
    if let Some(err) = time_status(sig, now) {
        return Err(err);
    }
    let data = signed_data(owner, sig, records).map_err(|e| (LinkStatus::InvalidEvidence, e))?;
    crypto::verify_rrsig(signer.algorithm, &signer.public_key, &data, &sig.signature).map_err(
        |error| {
            let status = if matches!(error, crypto::CryptoError::UnsupportedAlgorithm(_)) {
                LinkStatus::UnsupportedAlgorithm
            } else {
                LinkStatus::SignatureInvalid
            };
            (
                status,
                format!("{rrtype} signature verification failed: {error}"),
            )
        },
    )
}

fn zone_chain(anchor: &str, target: &str) -> Result<Vec<String>, String> {
    let a = labels(anchor);
    let t = labels(target);
    if t.len() < a.len() || (!a.is_empty() && t[t.len() - a.len()..] != a[..]) {
        return Err(format!(
            "target zone {target} is outside trust anchor {anchor}"
        ));
    }
    let mut chain = vec![anchor.to_string()];
    for n in (a.len() + 1)..=t.len() {
        chain.push(format!("{}.", t[t.len() - n..].join(".")));
    }
    Ok(chain)
}

pub fn validate(anchor: &DnsKey, target: &str, evidence: &Evidence, now: u32) -> ValidationReport {
    let chain = match zone_chain(&anchor.owner, target) {
        Ok(v) => v,
        Err(reason) => return fail(target, LinkStatus::InvalidEvidence, reason, vec![]),
    };
    let mut links = vec![LinkReport {
        zone: anchor.owner.clone(),
        status: LinkStatus::Valid,
        reason: "trust anchor accepted".into(),
    }];
    if anchor.protocol != 3 {
        return fail(
            &anchor.owner,
            LinkStatus::InvalidEvidence,
            "trust anchor DNSKEY protocol must be 3",
            vec![],
        );
    }
    let mut trusted = anchor.clone();
    for child in chain.iter().skip(1) {
        let ds_records: Vec<_> = evidence.ds.iter().filter(|ds| ds.owner == *child).collect();
        if ds_records.is_empty() {
            return fail(
                child,
                LinkStatus::MissingDs,
                format!("no DS record links parent {} to {child}", trusted.owner),
                links,
            );
        }
        let ds_rrs: Vec<_> = ds_records
            .iter()
            .map(|ds| (ds.owner.clone(), ds_rdata(ds)))
            .collect();
        let relevant: Vec<_> = evidence
            .signatures
            .iter()
            .filter(|s| s.owner == *child && s.type_covered == "DS")
            .cloned()
            .collect();
        if let Err((status, reason)) = verify_set(child, "DS", &ds_rrs, &trusted, &relevant, now) {
            return fail(child, status, reason, links);
        }
        let child_keys: Vec<_> = evidence
            .dnskeys
            .iter()
            .filter(|key| key.owner == *child)
            .collect();
        if child_keys.is_empty() {
            return fail(
                child,
                LinkStatus::MissingDnskey,
                format!("DS exists but no DNSKEY records supplied for {child}"),
                links,
            );
        }
        let mut selected = None;
        let mut unsupported = None;
        let mut unsupported_algorithm = None;
        for ds in &ds_records {
            if !matches!(ds.algorithm, 8 | 13 | 15) {
                unsupported_algorithm = Some(ds.algorithm);
            }
            let Some(key) = find_key(&evidence.dnskeys, child, ds.key_tag, ds.algorithm) else {
                continue;
            };
            let owner = match wire_name(child) {
                Ok(v) => v,
                Err(e) => return fail(child, LinkStatus::InvalidEvidence, e, links),
            };
            match crypto::ds_digest(&owner, &dnskey_rdata(key), ds.digest_type) {
                Ok(digest) if digest == ds.digest => {
                    selected = Some(key.clone());
                    break;
                }
                Err(crypto::CryptoError::UnsupportedDigest(n)) => {
                    unsupported = Some(format!("unsupported DS digest type {n}"))
                }
                _ => {}
            }
        }
        let Some(child_key) = selected else {
            let reason = unsupported.unwrap_or_else(|| {
                unsupported_algorithm
                    .map(|alg| format!("unsupported DNSSEC algorithm {alg} in DS record"))
                    .unwrap_or_else(|| {
                        "no supplied DNSKEY matches the DS key tag, algorithm, and digest".into()
                    })
            });
            let status = if reason.starts_with("unsupported") {
                LinkStatus::UnsupportedAlgorithm
            } else {
                LinkStatus::DigestMismatch
            };
            return fail(child, status, reason, links);
        };
        let key_rrs: Vec<_> = child_keys
            .iter()
            .map(|key| (key.owner.clone(), dnskey_rdata(key)))
            .collect();
        let key_sigs: Vec<_> = evidence
            .signatures
            .iter()
            .filter(|s| s.owner == *child && s.type_covered == "DNSKEY")
            .cloned()
            .collect();
        if let Err((status, reason)) =
            verify_set(child, "DNSKEY", &key_rrs, &child_key, &key_sigs, now)
        {
            return fail(child, status, reason, links);
        }
        links.push(LinkReport {
            zone: child.clone(),
            status: LinkStatus::Valid,
            reason: format!(
                "DS verified by parent and DNSKEY RRset verified by key {}",
                crypto::key_tag(&dnskey_rdata(&child_key))
            ),
        });
        trusted = child_key;
    }
    ValidationReport {
        trusted: true,
        links,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    fn key(seed: u8, owner: &str, flags: u16) -> (DnsKey, Ed25519KeyPair) {
        let pair = Ed25519KeyPair::from_seed_unchecked(&[seed; 32]).unwrap();
        (
            DnsKey {
                owner: owner.into(),
                flags,
                protocol: 3,
                algorithm: 15,
                public_key: pair.public_key().as_ref().to_vec(),
            },
            pair,
        )
    }

    fn signature(
        owner: &str,
        kind: &str,
        records: &[(String, Vec<u8>)],
        signer: &DnsKey,
        pair: &Ed25519KeyPair,
        inception: u32,
        expiration: u32,
    ) -> Rrsig {
        let mut sig = Rrsig {
            owner: owner.into(),
            type_covered: kind.into(),
            algorithm: 15,
            labels: labels(owner).len() as u8,
            original_ttl: 3600,
            expiration,
            inception,
            key_tag: crypto::key_tag(&dnskey_rdata(signer)),
            signer_name: signer.owner.clone(),
            signature: vec![0; 64],
        };
        let data = signed_data(owner, &sig, records).unwrap();
        sig.signature = pair.sign(&data).as_ref().to_vec();
        sig
    }

    fn evidence() -> (DnsKey, Evidence) {
        let (root, root_pair) = key(1, ".", 257);
        let (child, child_pair) = key(2, "example.", 257);
        let mut ds = Ds {
            owner: "example.".into(),
            key_tag: crypto::key_tag(&dnskey_rdata(&child)),
            algorithm: 15,
            digest_type: 2,
            digest: vec![],
        };
        ds.digest =
            crypto::ds_digest(&wire_name("example.").unwrap(), &dnskey_rdata(&child), 2).unwrap();
        let ds_rr = vec![(ds.owner.clone(), ds_rdata(&ds))];
        let key_rr = vec![(child.owner.clone(), dnskey_rdata(&child))];
        let sig_ds = signature("example.", "DS", &ds_rr, &root, &root_pair, 10, 200);
        let sig_key = signature("example.", "DNSKEY", &key_rr, &child, &child_pair, 10, 200);
        (
            root,
            Evidence {
                dnskeys: vec![child],
                ds: vec![ds],
                signatures: vec![sig_ds, sig_key],
            },
        )
    }

    #[test]
    fn validates_generated_ed25519_chain_and_reports_failures_at_the_link() {
        let (root, good) = evidence();
        let report = validate(&root, "example.", &good, 100);
        assert!(report.trusted, "{report:?}");
        assert_eq!(report.links.last().unwrap().status, LinkStatus::Valid);

        let mut broken = good.clone();
        broken.signatures[0].signature[0] ^= 0x80;
        let report = validate(&root, "example.", &broken, 100);
        assert_eq!(
            report.links.last().unwrap().status,
            LinkStatus::SignatureInvalid
        );

        let report = validate(&root, "example.", &good, 201);
        assert_eq!(report.links.last().unwrap().status, LinkStatus::Expired);

        let mut missing = good;
        missing.ds.clear();
        let report = validate(&root, "example.", &missing, 100);
        assert_eq!(report.links.last().unwrap().status, LinkStatus::MissingDs);
    }
}
