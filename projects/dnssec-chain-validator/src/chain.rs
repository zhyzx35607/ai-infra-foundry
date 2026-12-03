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
    DnskeyMismatch,
    UnsupportedAlgorithm,
    UnsupportedDigest,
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
    let name = name.strip_suffix('.').unwrap_or(name);
    if name.is_empty() {
        Vec::new()
    } else {
        name.split('.').collect()
    }
}

fn canonical_name(name: &str) -> Result<String, String> {
    if name == "." {
        return Ok(".".into());
    }
    let raw = name.strip_suffix('.').unwrap_or(name);
    if raw.is_empty() {
        return Err("DNS name is empty".into());
    }
    let mut wire_len = 1usize;
    for label in raw.split('.') {
        if label.is_empty() || label.len() > 63 || !label.is_ascii() {
            return Err(format!("invalid DNS label in {name}"));
        }
        wire_len = wire_len
            .checked_add(label.len() + 1)
            .ok_or_else(|| format!("DNS name exceeds 255 wire bytes: {name}"))?;
    }
    if wire_len > 255 {
        return Err(format!("DNS name exceeds 255 wire bytes: {name}"));
    }
    Ok(format!("{}.", raw.to_ascii_lowercase()))
}

fn same_name(left: &str, right: &str) -> bool {
    canonical_name(left).is_ok_and(|left| canonical_name(right).is_ok_and(|right| left == right))
}

fn wire_name(name: &str) -> Result<Vec<u8>, String> {
    let canonical = canonical_name(name)?;
    if canonical == "." {
        return Ok(vec![0]);
    }
    let mut out = Vec::new();
    for label in labels(&canonical) {
        out.push(label.len() as u8);
        out.extend_from_slice(label.as_bytes());
    }
    out.push(0);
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
    let owner = canonical_name(owner)?;
    let parts = labels(&owner);
    if usize::from(labels_count) > parts.len() {
        return Err(format!(
            "RRSIG Labels field {} exceeds owner label count {}",
            labels_count,
            parts.len()
        ));
    }
    let owner_wire = if parts.len() > usize::from(labels_count) {
        let keep = &parts[parts.len() - usize::from(labels_count)..];
        let mut wildcard = vec![1, b'*'];
        let suffix = if keep.is_empty() {
            ".".to_string()
        } else {
            format!("{}.", keep.join("."))
        };
        wildcard.extend(wire_name(&suffix)?);
        wildcard
    } else {
        wire_name(&owner)?
    };
    Ok(owner_wire)
}

fn signed_data(
    owner: &str,
    rrsig: &Rrsig,
    records: &[(String, Vec<u8>)],
) -> Result<Vec<u8>, String> {
    const MAX_RRSET_RECORDS: usize = 100_000;
    const MAX_SIGNED_DATA_BYTES: usize = 16 * 1024 * 1024;
    if records.is_empty() {
        return Err("cannot verify an empty RRset".into());
    }
    if records.len() > MAX_RRSET_RECORDS {
        return Err(format!(
            "RRset exceeds the {MAX_RRSET_RECORDS}-record validation limit"
        ));
    }
    let owner = canonical_name(owner)?;
    let covered = type_code(&rrsig.type_covered.to_ascii_uppercase())
        .ok_or_else(|| format!("unsupported signed RR type {}", rrsig.type_covered))?;
    let mut prefix = Vec::new();
    prefix.extend_from_slice(&covered.to_be_bytes());
    prefix.push(rrsig.algorithm);
    prefix.push(rrsig.labels);
    prefix.extend_from_slice(&rrsig.original_ttl.to_be_bytes());
    prefix.extend_from_slice(&rrsig.expiration.to_be_bytes());
    prefix.extend_from_slice(&rrsig.inception.to_be_bytes());
    prefix.extend_from_slice(&rrsig.key_tag.to_be_bytes());
    prefix.extend(wire_name(&rrsig.signer_name)?);
    let owner_wire = canonical_owner(&owner, rrsig.labels)?;
    let mut rrset_bytes = 0usize;
    for (rr_owner, rdata) in records {
        if canonical_name(rr_owner)? != owner {
            return Err(format!("RRset contains owner {rr_owner}, expected {owner}"));
        }
        if rdata.len() > u16::MAX as usize {
            return Err("RR RDATA exceeds 65535 bytes".into());
        }
        rrset_bytes = rrset_bytes
            .checked_add(owner_wire.len() + 10 + rdata.len())
            .ok_or_else(|| "canonical RRset size overflow".to_string())?;
    }
    let total = prefix
        .len()
        .checked_add(rrset_bytes)
        .ok_or_else(|| "canonical signed data size overflow".to_string())?;
    if total > MAX_SIGNED_DATA_BYTES {
        return Err(format!(
            "canonical signed data exceeds {MAX_SIGNED_DATA_BYTES} bytes"
        ));
    }
    let mut sorted: Vec<_> = records.iter().collect();
    sorted.sort_by(|a, b| a.1.cmp(&b.1));
    sorted.dedup_by(|a, b| a.1 == b.1);
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&prefix);
    for (_, rdata) in sorted {
        out.extend_from_slice(&owner_wire);
        out.extend_from_slice(&covered.to_be_bytes());
        out.extend_from_slice(&1u16.to_be_bytes());
        out.extend_from_slice(&rrsig.original_ttl.to_be_bytes());
        out.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
        out.extend_from_slice(rdata);
    }
    Ok(out)
}

fn time_status(sig: &Rrsig, now: u32) -> Option<(LinkStatus, String)> {
    // RFC 1982 serial arithmetic handles the 32-bit wraparound in DNSSEC times.
    if sig.expiration.wrapping_sub(sig.inception) == 0
        || sig.expiration.wrapping_sub(sig.inception) >= 0x8000_0000
    {
        return Some((
            LinkStatus::InvalidEvidence,
            "RRSIG expiration must follow inception within the 32-bit serial-time window".into(),
        ));
    }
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

fn verify_set(
    owner: &str,
    rrtype: &str,
    records: &[(String, Vec<u8>)],
    signers: &[DnsKey],
    sigs: &[Rrsig],
    now: u32,
) -> Result<(), (LinkStatus, String)> {
    let owner = canonical_name(owner).map_err(|e| (LinkStatus::InvalidEvidence, e))?;
    let rrtype = rrtype.to_ascii_uppercase();
    let mut matching: Vec<_> = sigs
        .iter()
        .filter(|sig| {
            same_name(&sig.owner, &owner) && sig.type_covered.eq_ignore_ascii_case(&rrtype)
        })
        .collect();
    matching.sort_by(|left, right| {
        (
            left.algorithm,
            left.key_tag,
            &left.signer_name,
            left.inception,
            left.expiration,
            &left.signature,
        )
            .cmp(&(
                right.algorithm,
                right.key_tag,
                &right.signer_name,
                right.inception,
                right.expiration,
                &right.signature,
            ))
    });
    if matching.is_empty() {
        let signer_names = signers
            .iter()
            .map(|key| crypto::key_tag(&dnskey_rdata(key)).to_string())
            .collect::<Vec<_>>()
            .join(", ");
        return Err((
            LinkStatus::SignatureInvalid,
            format!("missing {rrtype} RRSIG (trusted key tags: {signer_names})"),
        ));
    }
    let mut last_error = None;
    for sig in matching {
        let signer_name = match canonical_name(&sig.signer_name) {
            Ok(name) => name,
            Err(reason) => {
                last_error = Some((LinkStatus::InvalidEvidence, reason));
                continue;
            }
        };
        let mut matching_signers: Vec<_> = signers
            .iter()
            .filter(|key| {
                key.protocol == 3
                    && key.flags & 0x0100 != 0
                    && same_name(&key.owner, &signer_name)
                    && key.algorithm == sig.algorithm
                    && crypto::key_tag(&dnskey_rdata(key)) == sig.key_tag
            })
            .collect();
        matching_signers.sort_by_key(|key| dnskey_rdata(key));
        if matching_signers.is_empty() {
            if !crypto::is_supported_algorithm(sig.algorithm) {
                last_error = Some((
                    LinkStatus::UnsupportedAlgorithm,
                    format!(
                        "unsupported DNSSEC algorithm {} in {rrtype} RRSIG",
                        sig.algorithm
                    ),
                ));
            }
            continue;
        }
        let data = match signed_data(&owner, sig, records) {
            Ok(data) => data,
            Err(reason) => {
                last_error = Some((LinkStatus::InvalidEvidence, reason));
                continue;
            }
        };
        for signer in matching_signers {
            match crypto::verify_rrsig(signer.algorithm, &signer.public_key, &data, &sig.signature)
            {
                Ok(()) => {
                    if let Some(error) = time_status(sig, now) {
                        last_error = Some(error);
                    } else {
                        return Ok(());
                    }
                }
                Err(error) => {
                    let status = if matches!(error, crypto::CryptoError::UnsupportedAlgorithm(_)) {
                        LinkStatus::UnsupportedAlgorithm
                    } else {
                        LinkStatus::SignatureInvalid
                    };
                    last_error = Some((
                        status,
                        format!("{rrtype} signature verification failed: {error}"),
                    ));
                }
            }
        }
    }
    Err(last_error.unwrap_or_else(|| {
        (
            LinkStatus::SignatureInvalid,
            format!("no {rrtype} RRSIG matches an authenticated signer key"),
        )
    }))
}

fn zone_chain(anchor: &str, target: &str) -> Result<Vec<String>, String> {
    let anchor = canonical_name(anchor)?;
    let target = canonical_name(target)?;
    let a = labels(&anchor);
    let t = labels(&target);
    if t.len() < a.len() || (!a.is_empty() && t[t.len() - a.len()..] != a[..]) {
        return Err(format!(
            "target zone {target} is outside trust anchor {anchor}"
        ));
    }
    let mut chain = vec![anchor.clone()];
    for n in (a.len() + 1)..=t.len() {
        chain.push(format!("{}.", t[t.len() - n..].join(".")));
    }
    Ok(chain)
}

pub fn validate(anchor: &DnsKey, target: &str, evidence: &Evidence, now: u32) -> ValidationReport {
    let anchor_owner = match canonical_name(&anchor.owner) {
        Ok(owner) => owner,
        Err(reason) => return fail(&anchor.owner, LinkStatus::InvalidEvidence, reason, vec![]),
    };
    let target = match canonical_name(target) {
        Ok(target) => target,
        Err(reason) => return fail(target, LinkStatus::InvalidEvidence, reason, vec![]),
    };
    let chain = match zone_chain(&anchor_owner, &target) {
        Ok(v) => v,
        Err(reason) => return fail(&target, LinkStatus::InvalidEvidence, reason, vec![]),
    };
    if anchor.protocol != 3 || anchor.flags & 0x0100 == 0 {
        return fail(
            &anchor_owner,
            LinkStatus::InvalidEvidence,
            "trust anchor DNSKEY must use protocol 3 and have the zone-key flag set",
            vec![],
        );
    }
    let anchor_rrset: Vec<_> = evidence
        .dnskeys
        .iter()
        .filter(|key| same_name(&key.owner, &anchor_owner))
        .map(|key| (key.owner.clone(), dnskey_rdata(key)))
        .collect();
    let mut links = Vec::new();
    let mut trusted_keys = vec![anchor.clone()];
    if !anchor_rrset.is_empty() {
        if !anchor_rrset
            .iter()
            .any(|(_, rdata)| *rdata == dnskey_rdata(anchor))
        {
            return fail(
                &anchor_owner,
                LinkStatus::InvalidEvidence,
                "supplied trust-anchor DNSKEY RRset omits the configured trust anchor",
                links,
            );
        }
        let anchor_sigs: Vec<_> = evidence
            .signatures
            .iter()
            .filter(|sig| {
                same_name(&sig.owner, &anchor_owner)
                    && sig.type_covered.eq_ignore_ascii_case("DNSKEY")
            })
            .cloned()
            .collect();
        if let Err((status, reason)) = verify_set(
            &anchor_owner,
            "DNSKEY",
            &anchor_rrset,
            std::slice::from_ref(anchor),
            &anchor_sigs,
            now,
        ) {
            return fail(&anchor_owner, status, reason, links);
        }
        trusted_keys = evidence
            .dnskeys
            .iter()
            .filter(|key| same_name(&key.owner, &anchor_owner))
            .cloned()
            .collect();
        trusted_keys.sort_by_key(dnskey_rdata);
    }
    links.push(LinkReport {
        zone: anchor_owner.clone(),
        status: LinkStatus::Valid,
        reason: if anchor_rrset.is_empty() {
            "trust anchor accepted".into()
        } else {
            "trust anchor and DNSKEY RRset verified".into()
        },
    });
    for child in chain.iter().skip(1) {
        let ds_records: Vec<_> = evidence
            .ds
            .iter()
            .filter(|ds| same_name(&ds.owner, child))
            .collect();
        if ds_records.is_empty() {
            return fail(
                child,
                LinkStatus::MissingDs,
                format!(
                    "no DS record links parent {} to {child}",
                    trusted_keys[0].owner
                ),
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
            .filter(|s| same_name(&s.owner, child) && s.type_covered == "DS")
            .cloned()
            .collect();
        if let Err((status, reason)) =
            verify_set(child, "DS", &ds_rrs, &trusted_keys, &relevant, now)
        {
            return fail(child, status, reason, links);
        }
        let child_keys: Vec<_> = evidence
            .dnskeys
            .iter()
            .filter(|key| same_name(&key.owner, child))
            .collect();
        if child_keys.is_empty() {
            return fail(
                child,
                LinkStatus::MissingDnskey,
                format!("DS exists but no DNSKEY records supplied for {child}"),
                links,
            );
        }
        let mut selected = Vec::new();
        let mut unsupported_digest = None;
        let mut unsupported_algorithm = None;
        let mut matching_dnskey = false;
        let mut evaluated_digest = false;
        for ds in &ds_records {
            if !crypto::is_supported_algorithm(ds.algorithm) {
                unsupported_algorithm = Some(ds.algorithm);
                continue;
            }
            let matching_keys: Vec<_> = child_keys
                .iter()
                .filter(|key| {
                    key.protocol == 3
                        && key.flags & 0x0100 != 0
                        && key.algorithm == ds.algorithm
                        && crypto::key_tag(&dnskey_rdata(key)) == ds.key_tag
                })
                .collect();
            if matching_keys.is_empty() {
                continue;
            }
            matching_dnskey = true;
            let owner = match wire_name(child) {
                Ok(v) => v,
                Err(e) => return fail(child, LinkStatus::InvalidEvidence, e, links),
            };
            for key in matching_keys {
                match crypto::ds_digest(&owner, &dnskey_rdata(key), ds.digest_type) {
                    Ok(digest) => {
                        evaluated_digest = true;
                        if crypto::digest_matches(&ds.digest, &digest)
                            && !selected.iter().any(|selected_key: &DnsKey| {
                                dnskey_rdata(selected_key) == dnskey_rdata(key)
                            })
                        {
                            selected.push((*key).clone());
                        }
                    }
                    Err(crypto::CryptoError::UnsupportedDigest(n)) => unsupported_digest = Some(n),
                    Err(_) => {}
                }
            }
        }
        if selected.is_empty() {
            let (status, reason) = if evaluated_digest {
                (
                    LinkStatus::DigestMismatch,
                    "no supplied DNSKEY matches the DS digest".into(),
                )
            } else if let Some(digest_type) = unsupported_digest {
                (
                    LinkStatus::UnsupportedDigest,
                    format!("unsupported DS digest type {digest_type}"),
                )
            } else if !matching_dnskey {
                if let Some(algorithm) = unsupported_algorithm {
                    (
                        LinkStatus::UnsupportedAlgorithm,
                        format!("unsupported DNSSEC algorithm {algorithm} in DS record"),
                    )
                } else {
                    (
                        LinkStatus::DnskeyMismatch,
                        "no supplied DNSKEY matches a DS key tag and algorithm".into(),
                    )
                }
            } else {
                (
                    LinkStatus::UnsupportedAlgorithm,
                    "no supported DS algorithm could be matched to a supplied DNSKEY".into(),
                )
            };
            return fail(child, status, reason, links);
        }
        selected.sort_by_key(dnskey_rdata);
        let key_rrs: Vec<_> = child_keys
            .iter()
            .map(|key| (key.owner.clone(), dnskey_rdata(key)))
            .collect();
        let key_sigs: Vec<_> = evidence
            .signatures
            .iter()
            .filter(|s| same_name(&s.owner, child) && s.type_covered == "DNSKEY")
            .cloned()
            .collect();
        if let Err((status, reason)) =
            verify_set(child, "DNSKEY", &key_rrs, &selected, &key_sigs, now)
        {
            return fail(child, status, reason, links);
        }
        let selected_tags = selected
            .iter()
            .map(|key| crypto::key_tag(&dnskey_rdata(key)).to_string())
            .collect::<Vec<_>>()
            .join(", ");
        links.push(LinkReport {
            zone: child.clone(),
            status: LinkStatus::Valid,
            reason: format!(
                "DS verified by parent and DNSKEY RRset verified by DS-matched key(s) {selected_tags}"
            ),
        });
        trusted_keys = child_keys.into_iter().cloned().collect();
        trusted_keys.sort_by_key(dnskey_rdata);
    }
    ValidationReport {
        trusted: true,
        links,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::rand::SystemRandom;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    fn key(_seed: u8, owner: &str, flags: u16) -> (DnsKey, Ed25519KeyPair) {
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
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

    fn ds_record(owner: &str, key: &DnsKey) -> Ds {
        Ds {
            owner: owner.into(),
            key_tag: crypto::key_tag(&dnskey_rdata(key)),
            algorithm: key.algorithm,
            digest_type: 2,
            digest: crypto::ds_digest(&wire_name(owner).unwrap(), &dnskey_rdata(key), 2).unwrap(),
        }
    }

    fn rrset(keys: &[DnsKey]) -> Vec<(String, Vec<u8>)> {
        keys.iter()
            .map(|key| (key.owner.clone(), dnskey_rdata(key)))
            .collect()
    }

    #[test]
    fn authenticates_parent_zone_signing_keys_before_following_the_next_ds() {
        let (root, root_pair) = key(1, ".", 257);
        let (example_ksk, example_ksk_pair) = key(2, "example.", 257);
        let (example_zsk, example_zsk_pair) = key(3, "example.", 256);
        let (leaf, leaf_pair) = key(4, "sub.example.", 257);

        let example_ds = ds_record("example.", &example_ksk);
        let sub_ds = ds_record("sub.example.", &leaf);
        let example_ds_rr = vec![(example_ds.owner.clone(), ds_rdata(&example_ds))];
        let sub_ds_rr = vec![(sub_ds.owner.clone(), ds_rdata(&sub_ds))];
        let example_keys = vec![example_ksk.clone(), example_zsk.clone()];
        let leaf_keys = vec![leaf.clone()];
        let signatures = vec![
            signature("example.", "DS", &example_ds_rr, &root, &root_pair, 10, 200),
            signature(
                "example.",
                "DNSKEY",
                &rrset(&example_keys),
                &example_ksk,
                &example_ksk_pair,
                10,
                200,
            ),
            signature(
                "sub.example.",
                "DS",
                &sub_ds_rr,
                &example_zsk,
                &example_zsk_pair,
                10,
                200,
            ),
            signature(
                "sub.example.",
                "DNSKEY",
                &rrset(&leaf_keys),
                &leaf,
                &leaf_pair,
                10,
                200,
            ),
        ];
        let report = validate(
            &root,
            "sub.example.",
            &Evidence {
                dnskeys: [example_keys, leaf_keys].concat(),
                ds: vec![example_ds, sub_ds],
                signatures,
            },
            100,
        );

        assert!(report.trusted, "{report:?}");
        assert_eq!(report.links.len(), 3);
        assert_eq!(report.links[1].zone, "example.");
        assert_eq!(report.links[2].zone, "sub.example.");
    }

    #[test]
    fn validates_generated_ed25519_chain_and_reports_failures_at_the_link() {
        let (root, good) = evidence();
        let report = validate(&root, "example.", &good, 100);
        assert!(report.trusted, "{report:?}");
        assert_eq!(report.links.last().unwrap().status, LinkStatus::Valid);

        let mut duplicated = good.clone();
        duplicated.dnskeys.push(duplicated.dnskeys[0].clone());
        duplicated.ds.push(duplicated.ds[0].clone());
        let report = validate(&root, "example.", &duplicated, 100);
        assert!(
            report.trusted,
            "duplicate RRs must not change the signed RRset"
        );

        let mut alternate_signature = good.clone();
        let mut invalid_signature = good.signatures[0].clone();
        invalid_signature.signature[0] ^= 0x80;
        alternate_signature.signatures.push(invalid_signature);
        let report = validate(&root, "example.", &alternate_signature, 100);
        assert!(report.trusted, "a later valid RRSIG should be tried");

        let mut broken = good.clone();
        broken.signatures[0].signature[0] ^= 0x80;
        let report = validate(&root, "example.", &broken, 100);
        assert_eq!(
            report.links.last().unwrap().status,
            LinkStatus::SignatureInvalid
        );

        let report = validate(&root, "example.", &good, 201);
        assert_eq!(report.links.last().unwrap().status, LinkStatus::Expired);

        let report = validate(&root, "example.", &good, 9);
        assert_eq!(report.links.last().unwrap().status, LinkStatus::NotYetValid);

        let mut missing = good;
        missing.ds.clear();
        let report = validate(&root, "example.", &missing, 100);
        assert_eq!(report.links.last().unwrap().status, LinkStatus::MissingDs);
    }

    #[test]
    fn reports_unsupported_ds_algorithms_and_digest_types() {
        let (root, root_pair) = key(1, ".", 257);
        let (child, _) = key(2, "example.", 257);
        for (algorithm, digest_type, expected) in [
            (99, 2, LinkStatus::UnsupportedAlgorithm),
            (15, 99, LinkStatus::UnsupportedDigest),
        ] {
            let ds = Ds {
                owner: "example.".into(),
                key_tag: crypto::key_tag(&dnskey_rdata(&child)),
                algorithm,
                digest_type,
                digest: vec![0x5a; 32],
            };
            let ds_rr = vec![(ds.owner.clone(), ds_rdata(&ds))];
            let sig = signature("example.", "DS", &ds_rr, &root, &root_pair, 10, 200);
            let report = validate(
                &root,
                "example.",
                &Evidence {
                    dnskeys: vec![child.clone()],
                    ds: vec![ds],
                    signatures: vec![sig],
                },
                100,
            );
            assert_eq!(report.links.last().unwrap().status, expected);
        }
    }
}
