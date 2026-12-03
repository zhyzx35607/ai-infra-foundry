use serde::{Deserialize, Serialize};

const MANIFEST_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChunkRef {
    pub digest: String,
    pub length: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub version: u32,
    pub total_length: u64,
    pub chunks: Vec<ChunkRef>,
}

impl Manifest {
    pub fn new(total_length: u64, chunks: Vec<ChunkRef>) -> Result<Self, String> {
        let manifest = Self {
            version: MANIFEST_VERSION,
            total_length,
            chunks,
        };
        manifest.validate()?;
        Ok(manifest)
    }

    pub fn encode(&self) -> Result<Vec<u8>, String> {
        self.validate()?;
        serde_json::to_vec(self).map_err(|error| format!("encode manifest: {error}"))
    }

    pub fn decode(
        bytes: &[u8],
        max_manifest_bytes: usize,
        max_chunks: usize,
        max_total_length: u64,
    ) -> Result<Self, String> {
        if bytes.len() > max_manifest_bytes {
            return Err("manifest exceeds max_manifest_bytes".into());
        }

        let manifest: Self = serde_json::from_slice(bytes)
            .map_err(|error| format!("decode manifest JSON: {error}"))?;
        manifest.validate()?;
        if manifest.chunks.len() > max_chunks {
            return Err("manifest exceeds max_chunks".into());
        }
        if manifest.total_length > max_total_length {
            return Err("manifest exceeds max_total_length".into());
        }
        Ok(manifest)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.version != MANIFEST_VERSION {
            return Err(format!("unsupported manifest version {}", self.version));
        }

        let mut length_sum = 0u64;
        for (index, chunk) in self.chunks.iter().enumerate() {
            if chunk.length == 0 {
                return Err(format!("chunk {index} has zero length"));
            }
            if chunk.digest.len() != 64
                || !chunk
                    .digest
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            {
                return Err(format!("chunk {index} has an invalid SHA-256 digest"));
            }
            length_sum = length_sum
                .checked_add(chunk.length)
                .ok_or_else(|| "manifest chunk lengths overflow u64".to_string())?;
        }

        if length_sum != self.total_length {
            return Err(format!(
                "manifest chunk lengths total {length_sum}, expected {}",
                self.total_length
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{ChunkRef, Manifest};

    fn sample() -> Manifest {
        Manifest::new(
            7,
            vec![
                ChunkRef {
                    digest: "ab".repeat(32),
                    length: 3,
                },
                ChunkRef {
                    digest: "01".repeat(32),
                    length: 4,
                },
            ],
        )
        .unwrap()
    }

    #[test]
    fn round_trip_and_empty_file() {
        let manifest = sample();
        let encoded = manifest.encode().unwrap();
        let decoded = Manifest::decode(&encoded, 4096, 2, 7).unwrap();
        assert_eq!(decoded, manifest);

        let empty = Manifest::new(0, Vec::new()).unwrap();
        assert_eq!(
            Manifest::decode(&empty.encode().unwrap(), 4096, 0, 0).unwrap(),
            empty
        );
    }

    #[test]
    fn rejects_bad_lengths_digests_versions_and_limits() {
        let bad_sum = br#"{"version":1,"total_length":2,"chunks":[{"digest":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","length":1}]}"#;
        assert!(Manifest::decode(bad_sum, 4096, 2, 10).is_err());

        let bad_digest = br#"{"version":1,"total_length":1,"chunks":[{"digest":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA","length":1}]}"#;
        assert!(Manifest::decode(bad_digest, 4096, 2, 10).is_err());

        let unknown_version = br#"{"version":2,"total_length":0,"chunks":[]}"#;
        assert!(Manifest::decode(unknown_version, 4096, 2, 10).is_err());

        let manifest = sample();
        let encoded = manifest.encode().unwrap();
        assert!(Manifest::decode(&encoded, encoded.len() - 1, 2, 7).is_err());
        assert!(Manifest::decode(&encoded, 4096, 1, 7).is_err());
        assert!(Manifest::decode(&encoded, 4096, 2, 6).is_err());
    }
}
