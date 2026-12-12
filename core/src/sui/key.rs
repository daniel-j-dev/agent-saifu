//! The signing key of a Sui wallet: Ed25519, or ML-DSA-65 (FIPS 204) for post-quantum wallets.
//!
//! Both sign the same 32-byte intent digest and serialize as `flag || signature || public key`;
//! only the flag and the sizes differ, so everything above this module treats them alike.

use sui_crypto::ed25519::{Ed25519PrivateKey, Ed25519VerifyingKey};
use sui_crypto::mldsa65::MlDsa65PrivateKey;
use sui_crypto::{SuiRandomizedSigner, SuiSigner, SuiVerifier};
use sui_sdk_types::{Address, PersonalMessage, Transaction, UserSignature};

use crate::crypto::base64;
use crate::crypto::random::OsRandom;
use crate::crypto::secret::{SecretBytes, SecretString, zeroize, zeroize_string};
use crate::signature_scheme::SignatureScheme;

/// Both schemes have 32-byte private keys (for ML-DSA-65, the seed the key pair expands from).
pub const KEY_LEN: usize = 32;
const ED25519_FLAG: u8 = 0x00;
pub const MLDSA65_FLAG: u8 = 0x07;

/// The byte Sui puts in front of keys and signatures to name their scheme.
pub fn scheme_flag(scheme: SignatureScheme) -> Result<u8, String> {
    match scheme {
        SignatureScheme::Ed25519 => Ok(ED25519_FLAG),
        SignatureScheme::MlDsa65 => Ok(MLDSA65_FLAG),
        SignatureScheme::Secp256k1 => Err(unsupported()),
    }
}

fn unsupported() -> String {
    "Sui wallets use \"ed25519\" or \"mldsa65\" (post-quantum) keys".to_string()
}

/// Wipes itself when dropped.
pub enum SuiKey {
    // Boxed because the expanded keys are large (about 6 KB for ML-DSA-65).
    Ed25519(Box<Ed25519PrivateKey>),
    MlDsa65(Box<MlDsa65PrivateKey>),
}

impl SuiKey {
    pub fn new(scheme: SignatureScheme, bytes: &[u8]) -> Result<SuiKey, String> {
        let mut array = <[u8; KEY_LEN]>::try_from(bytes)
            .map_err(|_| "private key must be 32 bytes".to_string())?;
        let key = match scheme {
            SignatureScheme::Ed25519 => {
                Ok(SuiKey::Ed25519(Box::new(Ed25519PrivateKey::new(array))))
            }
            SignatureScheme::MlDsa65 => {
                Ok(SuiKey::MlDsa65(Box::new(MlDsa65PrivateKey::new(array))))
            }
            SignatureScheme::Secp256k1 => Err(unsupported()),
        };
        zeroize(&mut array);
        key
    }

    /// A `suiprivkey1...` string, whose flag byte says which scheme it is.
    pub fn from_suiprivkey(text: &str) -> Result<SuiKey, String> {
        if let Ok(key) = Ed25519PrivateKey::from_suiprivkey(text) {
            return Ok(SuiKey::Ed25519(Box::new(key)));
        }
        MlDsa65PrivateKey::from_suiprivkey(text)
            .map(|key| SuiKey::MlDsa65(Box::new(key)))
            .map_err(|_| {
                "not a valid suiprivkey (only Ed25519 and ML-DSA-65 keys are supported)".to_string()
            })
    }

    /// The Sui CLI keystore's base64 `flag || key`.
    pub fn from_keystore_base64(text: &str) -> Result<SuiKey, String> {
        if let Ok(key) = Ed25519PrivateKey::from_base64(text) {
            return Ok(SuiKey::Ed25519(Box::new(key)));
        }
        MlDsa65PrivateKey::from_base64(text)
            .map(|key| SuiKey::MlDsa65(Box::new(key)))
            .map_err(|_| "not a valid Sui keystore key".to_string())
    }

    pub fn scheme(&self) -> SignatureScheme {
        match self {
            SuiKey::Ed25519(_) => SignatureScheme::Ed25519,
            SuiKey::MlDsa65(_) => SignatureScheme::MlDsa65,
        }
    }

    /// The 32 raw bytes of the key (Ed25519 gives them only inside its `flag || key` base64).
    pub fn secret_bytes(&self) -> Result<SecretBytes, String> {
        let key = match self {
            SuiKey::MlDsa65(key) => return Ok(SecretBytes::new(key.seed().to_vec())),
            SuiKey::Ed25519(key) => key,
        };
        let mut encoded = key.to_base64();
        let decoded = base64::decode(&encoded);
        zeroize_string(&mut encoded);
        let mut raw = decoded.map_err(|_| "private key is corrupted".to_string())?;
        let result = match raw.split_first() {
            Some((&ED25519_FLAG, rest)) if rest.len() == KEY_LEN => {
                Ok(SecretBytes::new(rest.to_vec()))
            }
            _ => Err("private key is corrupted".to_string()),
        };
        zeroize(&mut raw);
        result
    }

    pub fn to_suiprivkey(&self) -> Result<SecretString, String> {
        match self {
            SuiKey::Ed25519(key) => key.to_suiprivkey(),
            SuiKey::MlDsa65(key) => key.to_suiprivkey(),
        }
        .map(SecretString::new)
        .map_err(|_| "cannot encode the private key".to_string())
    }

    pub fn address(&self) -> Address {
        match self {
            SuiKey::Ed25519(key) => key.public_key().derive_address(),
            SuiKey::MlDsa65(key) => key.public_key().derive_address(),
        }
    }

    /// `flag || public key`, how Sui names a public key: 33 bytes, or 1,953 for ML-DSA-65.
    pub fn flagged_public_key(&self) -> Vec<u8> {
        let (flag, key) = match self {
            SuiKey::Ed25519(key) => (ED25519_FLAG, key.public_key().as_bytes().to_vec()),
            SuiKey::MlDsa65(key) => (MLDSA65_FLAG, key.public_key().inner().to_vec()),
        };
        let mut out = Vec::with_capacity(1 + key.len());
        out.push(flag);
        out.extend_from_slice(&key);
        out
    }

    /// ML-DSA-65 signs in hedged mode (fresh randomness per signature), as the Sui CLI does, so
    /// signing twice gives two different, equally valid signatures.
    pub fn sign_transaction(&self, transaction: &Transaction) -> Result<UserSignature, String> {
        let signature = match self {
            SuiKey::Ed25519(key) => key.sign_transaction(transaction),
            SuiKey::MlDsa65(key) => key.sign_transaction_with_rng(&mut OsRandom, transaction),
        }
        .map_err(|_| signing_failed())?;
        self.verify_transaction(transaction, &signature)?;
        Ok(signature)
    }

    pub fn sign_personal_message(&self, message: &[u8]) -> Result<UserSignature, String> {
        let wrapped = PersonalMessage(message.into());
        let signature = match self {
            SuiKey::Ed25519(key) => key.sign_personal_message(&wrapped),
            SuiKey::MlDsa65(key) => key.sign_personal_message_with_rng(&mut OsRandom, &wrapped),
        }
        .map_err(|_| signing_failed())?;
        self.verify_personal_message(message, &signature)?;
        Ok(signature)
    }

    /// Checks a signature against this key. Signing runs it on every result, so a fault in the
    /// signing code can never hand out a signature that does not belong to the wallet.
    pub fn verify_transaction(
        &self,
        transaction: &Transaction,
        signature: &UserSignature,
    ) -> Result<(), String> {
        self.verifier()?
            .verify_transaction(transaction, signature)
            .map_err(|_| signing_failed())
    }

    pub fn verify_personal_message(
        &self,
        message: &[u8],
        signature: &UserSignature,
    ) -> Result<(), String> {
        self.verifier()?
            .verify_personal_message(&PersonalMessage(message.into()), signature)
            .map_err(|_| signing_failed())
    }

    fn verifier(&self) -> Result<Box<dyn SuiVerifier>, String> {
        Ok(match self {
            SuiKey::Ed25519(key) => {
                Box::new(Ed25519VerifyingKey::new(&key.public_key()).map_err(|_| signing_failed())?)
            }
            SuiKey::MlDsa65(key) => Box::new(key.verifying_key()),
        })
    }
}

fn signing_failed() -> String {
    "signing failed".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::{hex, sha2::sha256};

    // Addresses, keys, public-key hashes and the signature below come from Mysten's TypeScript
    // SDK (@mysten/sui 3.1.2, whose ML-DSA is the separate noble-post-quantum implementation).
    const ADDRESS: &str = "0xd7447469cf708f6f243c2242b3b1605d0a56da7a8017683a2d1da8c9687995f3";
    const SUIPRIVKEY: &str =
        "suiprivkey1qug3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zpmnxkx";
    const PUBLIC_KEY_SHA256: &str =
        "0575d15a041b8b573635522018f2d25d0cc1c1d6d5295da66c52e12bc29402fc";
    /// By the seed phrase `abandon ... art`, over the message below.
    const TS_SIGNATURE: &str = include_str!("mldsa65_personal_message.b64");
    const TS_SIGNER_SUIPRIVKEY: &str =
        "suiprivkey1qu7w73yarqvlqvk8e2th0nzl6h9njs72u9j6le6y7p8a80ulkenuwy3gddv";
    const TS_MESSAGE: &[u8] = b"hello from agent-saifu";

    fn pq() -> SuiKey {
        SuiKey::new(SignatureScheme::MlDsa65, &[0x11; 32]).unwrap()
    }

    fn ed() -> SuiKey {
        SuiKey::new(SignatureScheme::Ed25519, &[0x11; 32]).unwrap()
    }

    #[test]
    fn mldsa65_keys_match_the_typescript_sdk() {
        let key = pq();
        assert_eq!(key.address().to_string(), ADDRESS);
        assert_eq!(key.to_suiprivkey().unwrap().expose(), SUIPRIVKEY);
        let public = key.flagged_public_key();
        assert_eq!((public.len(), public[0]), (1953, 0x07));
        assert_eq!(hex::encode(&sha256(&public[1..])), PUBLIC_KEY_SHA256);
    }

    #[test]
    fn a_signature_from_the_typescript_sdk_verifies() {
        let signer = SuiKey::from_suiprivkey(TS_SIGNER_SUIPRIVKEY).unwrap();
        let signature = UserSignature::from_base64(TS_SIGNATURE.trim()).unwrap();
        signer
            .verify_personal_message(TS_MESSAGE, &signature)
            .unwrap();
        assert!(
            signer
                .verify_personal_message(b"hello from agent-saifU", &signature)
                .is_err()
        );
        assert!(
            pq().verify_personal_message(TS_MESSAGE, &signature)
                .is_err()
        );
    }

    #[test]
    fn mldsa65_signatures_have_sui_s_layout_and_are_hedged() {
        let key = pq();
        let first = key.sign_personal_message(b"hi").unwrap();
        let second = key.sign_personal_message(b"hi").unwrap();
        assert_ne!(first, second, "fresh randomness goes into every signature");
        for signature in [first, second] {
            key.verify_personal_message(b"hi", &signature).unwrap();
            let bytes = signature.to_bytes();
            // flag || 3,309-byte signature || 1,952-byte public key
            assert_eq!((bytes.len(), bytes[0]), (1 + 3309 + 1952, 0x07));
            assert_eq!(&bytes[1 + 3309..], &key.flagged_public_key()[1..]);
        }
    }

    #[test]
    fn a_tampered_mldsa65_signature_is_rejected() {
        let key = pq();
        let mut bytes = key.sign_personal_message(b"hi").unwrap().to_bytes();
        bytes[100] ^= 1;
        let tampered = UserSignature::from_bytes(&bytes).unwrap();
        assert!(key.verify_personal_message(b"hi", &tampered).is_err());
    }

    #[test]
    fn the_schemes_never_accept_each_other() {
        assert_ne!(pq().address(), ed().address());
        let signature = ed().sign_personal_message(b"hi").unwrap();
        assert!(pq().verify_personal_message(b"hi", &signature).is_err());
        let signature = pq().sign_personal_message(b"hi").unwrap();
        assert!(ed().verify_personal_message(b"hi", &signature).is_err());
    }

    #[test]
    fn secrets_round_trip_in_both_encodings() {
        for key in [ed(), pq()] {
            let scheme = key.scheme();
            assert_eq!(key.secret_bytes().unwrap().expose(), &[0x11; 32]);
            let text = key.to_suiprivkey().unwrap();
            let back = SuiKey::from_suiprivkey(text.expose()).unwrap();
            assert_eq!((back.scheme(), back.address()), (scheme, key.address()));
            let mut flagged = vec![scheme_flag(scheme).unwrap()];
            flagged.extend_from_slice(&[0x11; 32]);
            let back = SuiKey::from_keystore_base64(&base64::encode(&flagged)).unwrap();
            assert_eq!((back.scheme(), back.address()), (scheme, key.address()));
        }
    }

    #[test]
    fn other_schemes_and_lengths_are_refused() {
        assert!(SuiKey::new(SignatureScheme::Secp256k1, &[1; 32]).is_err());
        assert!(scheme_flag(SignatureScheme::Secp256k1).is_err());
        assert!(SuiKey::new(SignatureScheme::MlDsa65, &[1; 31]).is_err());
        assert!(SuiKey::from_suiprivkey("suiprivkey1qqqq").is_err());
    }
}
