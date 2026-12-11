//! SLIP-0010 hierarchical key derivation for Ed25519 (used by Sui and Solana) and ML-DSA-65
//! (Sui's post-quantum scheme, from the proposed extension satoshilabs/slips#1968).
//!
//! Both only support hardened children, so every level of the path must be hardened. They differ
//! only in the master key string, which keeps the two keys of one seed phrase unrelated.

use super::bip32::parse_path;
use super::hmac::hmac_sha512;
use super::secret::zeroize;

const HARDENED: u32 = 0x8000_0000;

/// Which signature algorithm the derived 32 bytes are the private key (or key seed) of.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Curve {
    Ed25519,
    MlDsa65,
}

impl Curve {
    fn master_key(self) -> &'static [u8] {
        match self {
            Curve::Ed25519 => b"ed25519 seed",
            Curve::MlDsa65 => b"ML-DSA-65 seed",
        }
    }
}

/// Sui's default account path (first account): `m/44'/784'/0'/0'/0'`.
pub const SUI_DEFAULT_PATH: &str = "m/44'/784'/0'/0'/0'";

/// Sui's default ML-DSA-65 account path (first account): `m/94'/784'/0'/0'/0'`.
pub const SUI_MLDSA65_PATH: &str = "m/94'/784'/0'/0'/0'";

/// Solana's default account path (first account), the one Phantom uses: `m/44'/501'/0'/0'`.
pub const SOLANA_DEFAULT_PATH: &str = "m/44'/501'/0'/0'";

pub struct HardenedNode {
    key: [u8; 32],
    chain_code: [u8; 32],
}

impl Drop for HardenedNode {
    fn drop(&mut self) {
        zeroize(&mut self.key);
        zeroize(&mut self.chain_code);
    }
}

impl HardenedNode {
    fn from_digest(mut digest: [u8; 64]) -> HardenedNode {
        let mut key = [0u8; 32];
        let mut chain_code = [0u8; 32];
        key.copy_from_slice(&digest[..32]);
        chain_code.copy_from_slice(&digest[32..]);
        zeroize(&mut digest);
        HardenedNode { key, chain_code }
    }

    pub fn from_seed(curve: Curve, seed: &[u8]) -> Result<HardenedNode, String> {
        if seed.len() < 16 || seed.len() > 64 {
            return Err("seed must be 16 to 64 bytes".to_string());
        }
        Ok(Self::from_digest(hmac_sha512(curve.master_key(), seed)))
    }

    pub fn private_key(&self) -> [u8; 32] {
        self.key
    }

    pub fn chain_code(&self) -> [u8; 32] {
        self.chain_code
    }

    pub fn derive_child(&self, index: u32) -> Result<HardenedNode, String> {
        if index < HARDENED {
            return Err("this derivation supports hardened indices only".to_string());
        }
        let mut data = Vec::with_capacity(37);
        data.push(0);
        data.extend_from_slice(&self.key);
        data.extend_from_slice(&index.to_be_bytes());
        let digest = hmac_sha512(&self.chain_code, &data);
        zeroize(&mut data);
        Ok(Self::from_digest(digest))
    }

    pub fn derive_path(&self, path: &str) -> Result<HardenedNode, String> {
        let indices = parse_path(path)?;
        let mut current = HardenedNode {
            key: self.key,
            chain_code: self.chain_code,
        };
        for index in indices {
            current = current.derive_child(index)?;
        }
        Ok(current)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::hex;

    fn seed() -> Vec<u8> {
        hex::decode("000102030405060708090a0b0c0d0e0f").unwrap()
    }

    // Test vector 1 from the SLIP-0010 specification.
    #[test]
    fn slip10_test_vector_1() {
        let m = HardenedNode::from_seed(Curve::Ed25519, &seed()).unwrap();
        assert_eq!(
            hex::encode(&m.private_key()),
            "2b4be7f19ee27bbf30c667b642d5f4aa69fd169872f8fc3059c08ebae2eb19e7"
        );
        assert_eq!(
            hex::encode(&m.chain_code()),
            "90046a93de5380a72b5e45010748567d5ea02bbf6522f979e05c0d8d8ca9fffb"
        );
        let c = m.derive_path("m/0'").unwrap();
        assert_eq!(
            hex::encode(&c.private_key()),
            "68e0fe46dfb67e368c75379acec591dad19df3cde26e63b93a8e704f1dade7a3"
        );
        assert_eq!(
            hex::encode(&c.chain_code()),
            "8b59aa11380b624e81507a27fedda59fea6d0b779a778918a2fd3590e16e9c69"
        );
        let deep = m.derive_path("m/0'/1'/2'/2'/1000000000'").unwrap();
        assert_eq!(
            hex::encode(&deep.private_key()),
            "8f94d394a8e8fd6b1bc2f3f49f5c47e385281d5c17e65324b0f62483e37e8793"
        );
    }

    // Test vector 1 for ml-dsa-65 from the SLIP-0010 extension. Its public keys start with rho,
    // which FIPS 204 expands from the 32-byte seed, so they pin the derived seed as well.
    #[test]
    fn slip10_mldsa65_test_vector_1() {
        use sui_crypto::mldsa65::MlDsa65PrivateKey;
        let m = HardenedNode::from_seed(Curve::MlDsa65, &seed()).unwrap();
        for (path, chain_code, public_start) in [
            (
                "m",
                "7e74b6275f92cc4fb2cbdac0c63cb5e7ac2bce1ded2b7dbc7bf2232f772578d5",
                "2165122a18adecfcfaae985fcfe34c2f0705e0fea03c0db22826ae66e83976d5",
            ),
            (
                "m/0'",
                "d8b27c87ec212d6501629199262a9d0d66ec26deab313c26a474bc4ddd5dce7c",
                "9c1de4633ccf1b108b39b47e9667935d713636dd7de779fa64f881d6476c8bd9",
            ),
            (
                "m/0'/1'",
                "60219beef857bd0bc7870424c4f60464decb097a18ae37b035df22ebaa7515b9",
                "706e10d57ffa3c414081804f98838b7fc6a5a99743bf70c59b8349cf90c6689d",
            ),
        ] {
            let node = if path == "m" {
                HardenedNode::from_seed(Curve::MlDsa65, &seed()).unwrap()
            } else {
                m.derive_path(path).unwrap()
            };
            assert_eq!(hex::encode(&node.chain_code()), chain_code, "{path}");
            let public = MlDsa65PrivateKey::new(node.private_key()).public_key();
            assert_eq!(hex::encode(&public.inner()[..32]), public_start, "{path}");
        }
    }

    #[test]
    fn the_two_algorithms_derive_unrelated_keys() {
        let ed = HardenedNode::from_seed(Curve::Ed25519, &seed()).unwrap();
        let pq = HardenedNode::from_seed(Curve::MlDsa65, &seed()).unwrap();
        assert_ne!(ed.private_key(), pq.private_key());
        assert_ne!(ed.chain_code(), pq.chain_code());
    }

    #[test]
    fn non_hardened_levels_are_refused() {
        let m = HardenedNode::from_seed(Curve::Ed25519, &seed()).unwrap();
        assert!(m.derive_path("m/0'/1").is_err());
        assert!(m.derive_child(5).is_err());
    }

    #[test]
    fn rejects_bad_paths_and_seeds() {
        let m = HardenedNode::from_seed(Curve::Ed25519, &seed()).unwrap();
        assert!(m.derive_path("0'/1'").is_err());
        assert!(m.derive_path("m/x'").is_err());
        assert!(HardenedNode::from_seed(Curve::Ed25519, &[1u8; 8]).is_err());
        assert!(HardenedNode::from_seed(Curve::Ed25519, &[1u8; 65]).is_err());
    }

    #[test]
    fn sui_default_path_is_all_hardened() {
        let indices = parse_path(SUI_DEFAULT_PATH).unwrap();
        assert_eq!(indices.len(), 5);
        assert!(indices.iter().all(|i| *i >= HARDENED));
        assert_eq!(indices[1], 784 | HARDENED);
        let indices = parse_path(SUI_MLDSA65_PATH).unwrap();
        assert_eq!(indices.len(), 5);
        assert!(indices.iter().all(|i| *i >= HARDENED));
        assert_eq!(indices[..2], [94 | HARDENED, 784 | HARDENED]);
    }

    #[test]
    fn solana_default_path_is_all_hardened() {
        let indices = parse_path(SOLANA_DEFAULT_PATH).unwrap();
        assert_eq!(indices.len(), 4);
        assert!(indices.iter().all(|i| *i >= HARDENED));
        assert_eq!(indices[1], 501 | HARDENED);
    }
}
