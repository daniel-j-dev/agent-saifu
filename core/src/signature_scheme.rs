//! The signature scheme behind a wallet's address, and whether it resists quantum computers.
//!
//! The scheme is not a secret and reveals neither the address nor a balance, so it is the one
//! fact besides the name and blockchain that can be shown while a wallet is locked.

use crate::blockchain::Blockchain;
use crate::json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureScheme {
    Secp256k1,
    Ed25519,
    /// ML-DSA-65 (FIPS 204, security category 3).
    MlDsa65,
}

impl SignatureScheme {
    /// The scheme a new wallet gets unless another one is asked for: post-quantum where the
    /// blockchain has it.
    pub fn for_new_wallet(chain: Blockchain) -> SignatureScheme {
        match chain {
            Blockchain::Sui => SignatureScheme::MlDsa65,
            other => SignatureScheme::default_for(other),
        }
    }

    /// The blockchain's original scheme. A wallet file without a label, a seed phrase and a hex
    /// key mean this one, because those that predate ML-DSA-65 cannot say otherwise.
    pub fn default_for(chain: Blockchain) -> SignatureScheme {
        match chain {
            Blockchain::Ethereum | Blockchain::Bitcoin => SignatureScheme::Secp256k1,
            Blockchain::Sui | Blockchain::Solana => SignatureScheme::Ed25519,
        }
    }

    /// Whether wallets on this chain can use the scheme.
    pub fn works_on(self, chain: Blockchain) -> bool {
        self == SignatureScheme::default_for(chain)
            || (chain == Blockchain::Sui && self == SignatureScheme::MlDsa65)
    }

    /// Accepts the identifiers in any letter case, and ML-DSA-65 with its dashes.
    pub fn parse(input: &str) -> Result<SignatureScheme, String> {
        match input.trim().to_ascii_lowercase().as_str() {
            "secp256k1" => Ok(SignatureScheme::Secp256k1),
            "ed25519" => Ok(SignatureScheme::Ed25519),
            "mldsa65" | "ml-dsa-65" => Ok(SignatureScheme::MlDsa65),
            _ => Err(
                "unknown signature scheme; Sui wallets use \"ed25519\" or \"mldsa65\" (post-quantum)"
                    .to_string(),
            ),
        }
    }

    /// The name the Sui CLI uses.
    pub fn id(self) -> &'static str {
        match self {
            SignatureScheme::Secp256k1 => "secp256k1",
            SignatureScheme::Ed25519 => "ed25519",
            SignatureScheme::MlDsa65 => "mldsa65",
        }
    }

    /// Whether a large quantum computer could not forge this wallet's signatures.
    pub fn is_post_quantum(self) -> bool {
        match self {
            SignatureScheme::Secp256k1 | SignatureScheme::Ed25519 => false,
            SignatureScheme::MlDsa65 => true,
        }
    }

    /// The two fields every tool that describes a wallet reports.
    pub fn fields(self) -> Vec<(&'static str, Value)> {
        vec![
            ("signature_scheme", Value::str(self.id())),
            ("post_quantum", Value::Bool(self.is_post_quantum())),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHAINS: [Blockchain; 4] = [
        Blockchain::Ethereum,
        Blockchain::Sui,
        Blockchain::Solana,
        Blockchain::Bitcoin,
    ];
    const SCHEMES: [SignatureScheme; 3] = [
        SignatureScheme::Secp256k1,
        SignatureScheme::Ed25519,
        SignatureScheme::MlDsa65,
    ];

    #[test]
    fn identifiers_round_trip() {
        for scheme in SCHEMES {
            assert_eq!(SignatureScheme::parse(scheme.id()), Ok(scheme));
        }
        for text in ["MLDSA65", " ml-dsa-65 ", "ML-DSA-65"] {
            assert_eq!(SignatureScheme::parse(text), Ok(SignatureScheme::MlDsa65));
        }
        for bad in ["", "mldsa44", "mldsa87", "falcon", "secp256r1"] {
            let err = SignatureScheme::parse(bad).unwrap_err();
            assert!(err.contains("mldsa65"), "{err}");
        }
    }

    #[test]
    fn only_mldsa65_is_post_quantum_and_only_sui_has_it() {
        for scheme in SCHEMES {
            assert_eq!(scheme.is_post_quantum(), scheme == SignatureScheme::MlDsa65);
        }
        for chain in CHAINS {
            let default = SignatureScheme::default_for(chain);
            assert!(default.works_on(chain) && !default.is_post_quantum());
            assert_eq!(
                SignatureScheme::MlDsa65.works_on(chain),
                chain == Blockchain::Sui
            );
        }
        assert!(!SignatureScheme::Secp256k1.works_on(Blockchain::Sui));
        assert!(!SignatureScheme::Ed25519.works_on(Blockchain::Ethereum));
    }

    #[test]
    fn new_wallets_are_post_quantum_where_possible() {
        for chain in CHAINS {
            let scheme = SignatureScheme::for_new_wallet(chain);
            assert!(scheme.works_on(chain));
            assert_eq!(scheme.is_post_quantum(), chain == Blockchain::Sui);
        }
    }

    #[test]
    fn fields_name_the_scheme_and_the_verdict() {
        let v = Value::object(SignatureScheme::MlDsa65.fields());
        assert_eq!(
            v.to_json(),
            r#"{"signature_scheme":"mldsa65","post_quantum":true}"#
        );
    }
}
