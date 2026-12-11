//! Creating, importing, sealing and unsealing Sui wallets.
//!
//! Keys are Ed25519 (Sui's default scheme) or ML-DSA-65 (post-quantum). Seed phrases derive with
//! SLIP-0010 at `m/44'/784'/0'/0'/0'` (Ed25519) or `m/94'/784'/0'/0'/0'` (ML-DSA-65), the paths
//! the Sui CLI and SDKs use, so one phrase gives a different address per scheme. The vault is encrypted exactly like
//! the Ethereum wallets' (MetaMask's scheme) and its plaintext follows the same keyring layout
//! (`HD Key Tree` / `Simple Key Pair`), plus the network the wallet is using.
//!
//! The vault records the scheme in the derivation path (seed phrases) or in the key's flag byte
//! (imported keys). Versions of this wallet without ML-DSA-65 refuse both, rather than opening
//! the wallet as Ed25519 with a wrong address.

use sui_sdk_types::Address;

use super::key::{KEY_LEN, MLDSA65_FLAG, SuiKey, scheme_flag};
use super::network::SuiNetwork;
use crate::crypto::secret::{SecretBytes, SecretString, zeroize};
use crate::crypto::slip10::{Curve, HardenedNode, SUI_DEFAULT_PATH, SUI_MLDSA65_PATH};
use crate::crypto::{base64, bip39, hex};
use crate::json::{self, Value};
use crate::signature_scheme::SignatureScheme;
use crate::vault::{self, EncryptedVault};

const HD_TYPE: &str = "HD Key Tree";
const SIMPLE_TYPE: &str = "Simple Key Pair";
/// MetaMask stores the path without the account index; the account index is always 0 here.
const HD_PATH_PREFIX: &str = "m/44'/784'/0'/0'";
const MLDSA65_HD_PATH_PREFIX: &str = "m/94'/784'/0'/0'";

pub enum Keyring {
    Hd { mnemonic: SecretString },
    Simple { private_key: SecretBytes },
}

pub struct SuiVault {
    pub keyring: Keyring,
    pub scheme: SignatureScheme,
    pub network: SuiNetwork,
}

impl std::fmt::Debug for SuiVault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SuiVault(<redacted>)")
    }
}

/// Accepts the formats Sui wallets export: a `suiprivkey1...` Bech32 string (what Slush and the
/// Sui CLI show), the CLI keystore's base64 `flag || key`, or 64 hex characters.
///
/// The first two name their scheme, which must be the `wanted` one if given. Hex does not, so it
/// is an Ed25519 key unless `wanted` says otherwise.
pub fn parse_private_key(
    input: &str,
    wanted: Option<SignatureScheme>,
) -> Result<(SignatureScheme, SecretBytes), String> {
    let text = input.trim();
    if text.len() > 200 {
        return Err("private key is too long".to_string());
    }
    let digits = hex::strip_prefix(text);
    if !text.starts_with("suiprivkey") && digits.len() == 64 {
        let scheme = wanted.unwrap_or(SignatureScheme::Ed25519);
        scheme_flag(scheme)?;
        let mut bytes = hex::decode_fixed::<KEY_LEN>(digits)
            .map_err(|_| "private key contains invalid hex".to_string())?;
        let secret = SecretBytes::new(bytes.to_vec());
        zeroize(&mut bytes);
        return Ok((scheme, secret));
    }
    let key = if text.starts_with("suiprivkey") {
        SuiKey::from_suiprivkey(text)?
    } else {
        SuiKey::from_keystore_base64(text).map_err(|_| {
            "private key must be a suiprivkey string, base64 (flag + key) or 64 hex characters (Ed25519 or ML-DSA-65)"
                .to_string()
        })?
    };
    match wanted {
        Some(w) if w != key.scheme() => Err(format!(
            "this is an {} private key, not {}; leave out signature_scheme or set it to match the key",
            key.scheme().id(),
            w.id()
        )),
        _ => Ok((key.scheme(), key.secret_bytes()?)),
    }
}

/// The full path of the first account, for a seed phrase with this scheme.
pub fn derivation_path(scheme: SignatureScheme) -> &'static str {
    match scheme {
        SignatureScheme::MlDsa65 => SUI_MLDSA65_PATH,
        _ => SUI_DEFAULT_PATH,
    }
}

fn hd_path_prefix(scheme: SignatureScheme) -> &'static str {
    match scheme {
        SignatureScheme::MlDsa65 => MLDSA65_HD_PATH_PREFIX,
        _ => HD_PATH_PREFIX,
    }
}

fn scheme_of_hd_path(path: &str) -> Option<SignatureScheme> {
    [SignatureScheme::Ed25519, SignatureScheme::MlDsa65]
        .into_iter()
        .find(|s| hd_path_prefix(*s) == path)
}

/// First Sui account of a mnemonic.
pub fn derive_account_key(mnemonic: &str, scheme: SignatureScheme) -> Result<SecretBytes, String> {
    let curve = match scheme {
        SignatureScheme::MlDsa65 => Curve::MlDsa65,
        _ => Curve::Ed25519,
    };
    let seed = bip39::mnemonic_to_seed(mnemonic, "")?;
    let master = HardenedNode::from_seed(curve, seed.expose())?;
    let account = master.derive_path(derivation_path(scheme))?;
    Ok(SecretBytes::new(account.private_key().to_vec()))
}

impl SuiVault {
    pub fn create_new(network: SuiNetwork, scheme: SignatureScheme) -> Result<SuiVault, String> {
        scheme_flag(scheme)?;
        Ok(SuiVault {
            keyring: Keyring::Hd {
                mnemonic: bip39::generate_mnemonic()?,
            },
            scheme,
            network,
        })
    }

    /// Imports a 24-word seed phrase (checksum-validated).
    pub fn from_mnemonic(
        phrase: &str,
        network: SuiNetwork,
        scheme: SignatureScheme,
    ) -> Result<SuiVault, String> {
        scheme_flag(scheme)?;
        let mnemonic = bip39::validate_mnemonic(phrase, bip39::REQUIRED_WORD_COUNT)?;
        Ok(SuiVault {
            keyring: Keyring::Hd { mnemonic },
            scheme,
            network,
        })
    }

    /// `wanted` is needed only to import hex as ML-DSA-65; see `parse_private_key`.
    pub fn from_private_key(
        input: &str,
        network: SuiNetwork,
        wanted: Option<SignatureScheme>,
    ) -> Result<SuiVault, String> {
        let (scheme, private_key) = parse_private_key(input, wanted)?;
        Ok(SuiVault {
            keyring: Keyring::Simple { private_key },
            scheme,
            network,
        })
    }

    pub fn mnemonic(&self) -> Option<&SecretString> {
        match &self.keyring {
            Keyring::Hd { mnemonic } => Some(mnemonic),
            Keyring::Simple { .. } => None,
        }
    }

    /// The account's 32-byte private key.
    pub fn private_key(&self) -> Result<SecretBytes, String> {
        match &self.keyring {
            Keyring::Simple { private_key } => Ok(private_key.clone()),
            Keyring::Hd { mnemonic } => derive_account_key(mnemonic.expose(), self.scheme),
        }
    }

    /// The signing key; it wipes itself when dropped.
    pub fn signer(&self) -> Result<SuiKey, String> {
        SuiKey::new(self.scheme, self.private_key()?.expose())
    }

    pub fn address(&self) -> Result<Address, String> {
        Ok(self.signer()?.address())
    }

    /// The key in the `suiprivkey1...` format that Sui wallets and the CLI import.
    pub fn suiprivkey(&self) -> Result<SecretString, String> {
        self.signer()?.to_suiprivkey()
    }

    /// An imported key as the vault stores it: hex for Ed25519 (as always), the keystore's
    /// base64 `flag || key` for ML-DSA-65.
    fn stored_key(&self, private_key: &SecretBytes) -> String {
        if self.scheme != SignatureScheme::MlDsa65 {
            return hex::encode(private_key.expose());
        }
        let mut flagged = vec![MLDSA65_FLAG];
        flagged.extend_from_slice(private_key.expose());
        let text = base64::encode(&flagged);
        zeroize(&mut flagged);
        text
    }

    pub fn to_plaintext(&self) -> SecretBytes {
        let keyring = match &self.keyring {
            Keyring::Hd { mnemonic } => Value::object(vec![
                ("type", Value::str(HD_TYPE)),
                (
                    "data",
                    Value::object(vec![
                        ("mnemonic", Value::str(mnemonic.expose())),
                        ("numberOfAccounts", Value::int(1)),
                        ("hdPath", Value::str(hd_path_prefix(self.scheme))),
                    ]),
                ),
            ]),
            Keyring::Simple { private_key } => Value::object(vec![
                ("type", Value::str(SIMPLE_TYPE)),
                (
                    "data",
                    Value::Array(vec![Value::String(self.stored_key(private_key))]),
                ),
            ]),
        };
        let mut doc = Value::object(vec![
            ("keyrings", Value::Array(vec![keyring])),
            ("suiNetwork", Value::str(self.network.id())),
        ]);
        let text = doc.to_json();
        doc.wipe();
        SecretBytes::new(text.into_bytes())
    }

    pub fn from_plaintext(bytes: &[u8]) -> Result<SuiVault, String> {
        let text =
            std::str::from_utf8(bytes).map_err(|_| "vault contents are corrupted".to_string())?;
        let mut doc = json::parse(text).map_err(|_| "vault contents are corrupted".to_string())?;
        let result = Self::from_value(&doc);
        doc.wipe();
        result
    }

    fn from_value(doc: &Value) -> Result<SuiVault, String> {
        let keyrings = doc
            .get("keyrings")
            .and_then(Value::as_array)
            .ok_or("vault has no keyrings")?;
        if keyrings.len() != 1 {
            return Err("vault must contain exactly one keyring".to_string());
        }
        let keyring = &keyrings[0];
        let data = keyring.get("data").ok_or("keyring has no data")?;
        let (scheme, keyring) = match keyring.get("type").and_then(Value::as_str) {
            Some(HD_TYPE) => {
                let scheme = data
                    .get("hdPath")
                    .and_then(Value::as_str)
                    .and_then(scheme_of_hd_path)
                    .ok_or("vault uses an unexpected derivation path")?;
                let phrase = data
                    .get("mnemonic")
                    .and_then(Value::as_str)
                    .ok_or("keyring has no mnemonic")?;
                let mnemonic = bip39::validate_mnemonic(phrase, bip39::REQUIRED_WORD_COUNT)?;
                (scheme, Keyring::Hd { mnemonic })
            }
            Some(SIMPLE_TYPE) => {
                let key = data
                    .as_array()
                    .and_then(|a| a.first())
                    .and_then(Value::as_str)
                    .ok_or("keyring has no private key")?;
                let (scheme, private_key) = parse_private_key(key, None)?;
                (scheme, Keyring::Simple { private_key })
            }
            _ => return Err("unknown keyring type".to_string()),
        };
        let network = doc
            .get("suiNetwork")
            .and_then(Value::as_str)
            .ok_or("vault has no network")
            .and_then(|n| SuiNetwork::parse(n).map_err(|_| "vault has an unknown network"))?;
        Ok(SuiVault {
            keyring,
            scheme,
            network,
        })
    }

    pub fn seal(&self, password: &str, iterations: u32) -> Result<EncryptedVault, String> {
        let plaintext = self.to_plaintext();
        vault::encrypt(password, plaintext.expose(), iterations)
    }

    pub fn unseal(vault: &EncryptedVault, password: &str) -> Result<SuiVault, String> {
        let plaintext = vault::decrypt(password, vault)?;
        SuiVault::from_plaintext(plaintext.expose())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::MIN_ITERATIONS;

    // A 12-word phrase from Sui's SDK tests; the address was also derived independently with
    // Python (PBKDF2 + SLIP-0010 + Ed25519 + BLAKE2b-256).
    const SDK_PHRASE: &str = "result crisp session latin must fruit genuine question prevent start coconut brave speak student dismiss";
    const SDK_ADDRESS: &str = "0x936accb491f0facaac668baaedcf4d0cfc6da1120b66f77fa6a43af718669973";

    const ED: SignatureScheme = SignatureScheme::Ed25519;
    const PQ: SignatureScheme = SignatureScheme::MlDsa65;

    fn abandon_art() -> String {
        format!("{}art", "abandon ".repeat(23))
    }

    #[test]
    fn derives_the_published_sui_address_from_a_known_phrase() {
        let key = derive_account_key(SDK_PHRASE, ED).unwrap();
        let signer = SuiKey::new(ED, key.expose()).unwrap();
        assert_eq!(signer.address().to_string(), SDK_ADDRESS);
    }

    #[test]
    fn created_wallets_are_24_words_and_unique() {
        let a = SuiVault::create_new(SuiNetwork::Mainnet, ED).unwrap();
        let b = SuiVault::create_new(SuiNetwork::Mainnet, ED).unwrap();
        let (ma, mb) = (a.mnemonic().unwrap(), b.mnemonic().unwrap());
        assert_eq!(ma.expose().split_whitespace().count(), 24);
        assert_ne!(ma.expose(), mb.expose());
        assert_ne!(a.address().unwrap(), b.address().unwrap());
    }

    #[test]
    fn imports_only_24_word_checksummed_phrases() {
        assert!(SuiVault::from_mnemonic(&abandon_art(), SuiNetwork::Mainnet, ED).is_ok());
        assert!(SuiVault::from_mnemonic(SDK_PHRASE, SuiNetwork::Mainnet, ED).is_err());
        let bad = format!("{}abandon", "abandon ".repeat(23));
        assert!(SuiVault::from_mnemonic(&bad, SuiNetwork::Mainnet, ED).is_err());
    }

    #[test]
    fn private_key_formats_all_give_the_same_key() {
        let vault = SuiVault::from_mnemonic(&abandon_art(), SuiNetwork::Mainnet, ED).unwrap();
        let raw = vault.private_key().unwrap();
        let bech32 = vault.suiprivkey().unwrap();
        assert!(bech32.expose().starts_with("suiprivkey1"));
        let hex_key = hex::encode(raw.expose());
        let mut flagged = vec![0u8];
        flagged.extend_from_slice(raw.expose());
        let base64_key = base64::encode(&flagged);
        for text in [
            bech32.expose().to_string(),
            hex_key.clone(),
            format!("0x{hex_key}"),
            format!("  {base64_key}\n"),
        ] {
            let imported = SuiVault::from_private_key(&text, SuiNetwork::Mainnet, None).unwrap();
            assert_eq!(
                imported.private_key().unwrap().expose(),
                raw.expose(),
                "{text}"
            );
            assert_eq!(imported.address().unwrap(), vault.address().unwrap());
        }
    }

    #[test]
    fn rejects_bad_private_keys() {
        let secp_flag = {
            let mut v = vec![1u8];
            v.extend_from_slice(&[7u8; 32]);
            base64::encode(&v)
        };
        for bad in [
            "",
            "0x1234",
            &"zz".repeat(32),
            "suiprivkey1qqqqqqqq",
            &secp_flag,
            &"a".repeat(300),
            "not a key",
        ] {
            let err = SuiVault::from_private_key(bad, SuiNetwork::Mainnet, None).unwrap_err();
            assert!(!err.contains("zzzz"), "errors must not echo the input");
        }
    }

    #[test]
    fn plaintext_round_trip_for_both_keyrings() {
        let hd = SuiVault::from_mnemonic(&abandon_art(), SuiNetwork::Testnet, ED).unwrap();
        let back = SuiVault::from_plaintext(hd.to_plaintext().expose()).unwrap();
        assert_eq!(back.network, SuiNetwork::Testnet);
        assert_eq!(back.mnemonic().unwrap().expose(), abandon_art());
        assert_eq!(back.address().unwrap(), hd.address().unwrap());

        let simple =
            SuiVault::from_private_key(&"11".repeat(32), SuiNetwork::Devnet, None).unwrap();
        let back = SuiVault::from_plaintext(simple.to_plaintext().expose()).unwrap();
        assert_eq!(back.network, SuiNetwork::Devnet);
        assert!(back.mnemonic().is_none());
        assert_eq!(back.address().unwrap(), simple.address().unwrap());
    }

    #[test]
    fn plaintext_uses_metamasks_keyring_layout() {
        let hd = SuiVault::from_mnemonic(&abandon_art(), SuiNetwork::Mainnet, ED).unwrap();
        let text = String::from_utf8(hd.to_plaintext().expose().to_vec()).unwrap();
        assert!(text.contains("\"HD Key Tree\"") && text.contains("m/44'/784'/0'/0'"));
        let simple =
            SuiVault::from_private_key(&"11".repeat(32), SuiNetwork::Mainnet, None).unwrap();
        let text = String::from_utf8(simple.to_plaintext().expose().to_vec()).unwrap();
        assert!(text.contains("\"Simple Key Pair\""));
    }

    #[test]
    fn corrupted_plaintext_is_rejected() {
        let good = SuiVault::from_mnemonic(&abandon_art(), SuiNetwork::Mainnet, ED)
            .unwrap()
            .to_plaintext();
        let text = String::from_utf8(good.expose().to_vec()).unwrap();
        for bad in [
            "not json".to_string(),
            "{}".to_string(),
            r#"{"keyrings":[],"suiNetwork":"mainnet"}"#.to_string(),
            text.replace("mainnet", "nowhere"),
            text.replace("m/44'/784'/0'/0'", "m/44'/60'/0'/0"),
            text.replace("HD Key Tree", "Mystery"),
            text.replace(",\"suiNetwork\":\"mainnet\"", ""),
        ] {
            assert!(SuiVault::from_plaintext(bad.as_bytes()).is_err(), "{bad}");
        }
        assert!(SuiVault::from_plaintext(&[0xff, 0xfe]).is_err());
    }

    #[test]
    fn seal_and_unseal() {
        let vault = SuiVault::from_mnemonic(&abandon_art(), SuiNetwork::Mainnet, ED).unwrap();
        let sealed = vault.seal("correct horse", MIN_ITERATIONS).unwrap();
        assert!(!sealed.data.contains("abandon"));
        let opened = SuiVault::unseal(&sealed, "correct horse").unwrap();
        assert_eq!(opened.address().unwrap(), vault.address().unwrap());
        assert_eq!(
            SuiVault::unseal(&sealed, "wrong").unwrap_err(),
            vault::WRONG_PASSWORD
        );
    }

    #[test]
    fn signatures_verify_for_the_wallets_address() {
        for scheme in [ED, PQ] {
            let vault =
                SuiVault::from_mnemonic(&abandon_art(), SuiNetwork::Mainnet, scheme).unwrap();
            let signer = vault.signer().unwrap();
            let signature = signer.sign_personal_message(b"hello").unwrap();
            signer
                .verify_personal_message(b"hello", &signature)
                .unwrap();
            assert!(
                signer
                    .verify_personal_message(b"hellO", &signature)
                    .is_err()
            );
        }
    }

    #[test]
    fn mldsa65_accounts_match_the_typescript_sdk() {
        // `MLDSA65Keypair.deriveKeypair` of @mysten/sui 3.1.2 for the same phrase.
        let vault = SuiVault::from_mnemonic(&abandon_art(), SuiNetwork::Mainnet, PQ).unwrap();
        assert_eq!(
            vault.address().unwrap().to_string(),
            "0xd672cd88f96f9316b522778ce0a318c1c1c8067337c8a8d484b0d9497996169e"
        );
        assert_eq!(
            vault.suiprivkey().unwrap().expose(),
            "suiprivkey1qu7w73yarqvlqvk8e2th0nzl6h9njs72u9j6le6y7p8a80ulkenuwy3gddv"
        );
        assert_eq!(derivation_path(PQ), "m/94'/784'/0'/0'/0'");
        let classical = SuiVault::from_mnemonic(&abandon_art(), SuiNetwork::Mainnet, ED).unwrap();
        assert_ne!(vault.address().unwrap(), classical.address().unwrap());
    }

    #[test]
    fn created_post_quantum_wallets_are_24_words() {
        let vault = SuiVault::create_new(SuiNetwork::Mainnet, PQ).unwrap();
        assert_eq!(vault.scheme, PQ);
        assert_eq!(
            vault
                .mnemonic()
                .unwrap()
                .expose()
                .split_whitespace()
                .count(),
            24
        );
    }

    #[test]
    fn imported_keys_tell_their_own_scheme() {
        let hex_key = "11".repeat(32);
        let import =
            |text: &str, wanted| SuiVault::from_private_key(text, SuiNetwork::Mainnet, wanted);
        assert_eq!(import(&hex_key, None).unwrap().scheme, ED);
        let pq = import(&hex_key, Some(PQ)).unwrap();
        assert_eq!(pq.scheme, PQ);
        let mut flagged = vec![7u8];
        flagged.extend_from_slice(&[0x11; 32]);
        let bech32 = pq.suiprivkey().unwrap().expose().to_string();
        for text in [bech32.clone(), base64::encode(&flagged)] {
            for wanted in [None, Some(PQ)] {
                let vault = import(&text, wanted).unwrap();
                assert_eq!(vault.scheme, PQ);
                assert_eq!(vault.address().unwrap(), pq.address().unwrap());
            }
            let err = import(&text, Some(ED)).unwrap_err();
            assert!(err.contains("mldsa65") && !err.contains(&text), "{err}");
        }
        let classical = import(&hex_key, None).unwrap().suiprivkey().unwrap();
        assert!(import(classical.expose(), Some(PQ)).is_err());
    }

    #[test]
    fn schemes_sui_wallets_do_not_use_are_refused() {
        let k1 = SignatureScheme::Secp256k1;
        assert!(SuiVault::create_new(SuiNetwork::Mainnet, k1).is_err());
        assert!(SuiVault::from_mnemonic(&abandon_art(), SuiNetwork::Mainnet, k1).is_err());
        assert!(
            SuiVault::from_private_key(&"11".repeat(32), SuiNetwork::Mainnet, Some(k1)).is_err()
        );
    }

    #[test]
    fn post_quantum_vaults_round_trip_and_older_versions_refuse_them() {
        let hd = SuiVault::from_mnemonic(&abandon_art(), SuiNetwork::Testnet, PQ).unwrap();
        let simple =
            SuiVault::from_private_key(&"11".repeat(32), SuiNetwork::Testnet, Some(PQ)).unwrap();
        for vault in [&hd, &simple] {
            let back = SuiVault::from_plaintext(vault.to_plaintext().expose()).unwrap();
            assert_eq!((back.scheme, back.network), (PQ, SuiNetwork::Testnet));
            assert_eq!(back.address().unwrap(), vault.address().unwrap());
            assert_eq!(back.mnemonic().is_some(), vault.mnemonic().is_some());
        }
        // Older versions accept only the Ed25519 path, and only hex or Ed25519-flagged keys.
        let text = String::from_utf8(hd.to_plaintext().expose().to_vec()).unwrap();
        assert!(text.contains("m/94'/784'/0'/0'") && !text.contains("m/44'"));
        let text = String::from_utf8(simple.to_plaintext().expose().to_vec()).unwrap();
        assert!(!text.contains(&"11".repeat(32)));
        let doc = json::parse(&text).unwrap();
        let stored = doc.get("keyrings").unwrap().as_array().unwrap()[0]
            .get("data")
            .unwrap()
            .as_array()
            .unwrap()[0]
            .as_str()
            .unwrap()
            .to_string();
        assert!(sui_crypto::ed25519::Ed25519PrivateKey::from_base64(&stored).is_err());
    }

    #[test]
    fn debug_output_never_shows_secrets() {
        let vault = SuiVault::from_mnemonic(&abandon_art(), SuiNetwork::Mainnet, ED).unwrap();
        assert!(!format!("{vault:?}").contains("abandon"));
    }
}
