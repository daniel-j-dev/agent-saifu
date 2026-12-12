//! Which network a Sui or Solana wallet uses.
//!
//! The key and the address are the same on every network of these chains. The wallet's current
//! network is kept inside its encrypted vault and changed with `switch_network`; a call may also
//! name a network for itself, like an Ethereum call names a chain ID.

use super::*;

/// Forgets the call's network when the call ends, however it ends.
struct CallNetwork<'a>(&'a RefCell<Option<String>>);

impl Drop for CallNetwork<'_> {
    fn drop(&mut self) {
        self.0.take();
    }
}

/// The `list_networks` entries of a wallet, each marked as the current one or not.
pub(super) fn network_list(networks: &[(Value, bool)]) -> Value {
    Value::Array(
        networks
            .iter()
            .map(|(network, current)| {
                merge(network.clone(), vec![("current", Value::Bool(*current))])
            })
            .collect(),
    )
}

/// Checks that wallets on `chain` can change network, and gives the network's plain name.
fn parse_for(chain: Blockchain, network: &str) -> Result<&'static str, String> {
    match chain {
        Blockchain::Sui => SuiNetwork::parse(network).map(|n| n.id()),
        Blockchain::Solana => SolanaNetwork::parse(network).map(|n| n.id()),
        Blockchain::Ethereum => Err(
            "'network' is for Sui and Solana wallets; an Ethereum wallet uses every network it has, chosen per call with chain_id"
                .to_string(),
        ),
        Blockchain::Bitcoin => Err(
            "'network' is for Sui and Solana wallets; a Bitcoin wallet is bound to the network it was created for, because its addresses differ per network"
                .to_string(),
        ),
    }
}

impl WalletService {
    /// Runs one operation of a Sui or Solana wallet on `network` instead of the wallet's current
    /// network. Nothing is saved: the next call uses the wallet's own network again.
    pub fn on_network<T>(
        &self,
        name: &str,
        password: &str,
        network: &str,
        operation: impl FnOnce(&WalletService) -> Result<T, String>,
    ) -> Result<T, String> {
        let network = parse_for(self.chain_of(name, password)?, network)?;
        self.call_network.replace(Some(network.to_string()));
        let _reset = CallNetwork(&self.call_network);
        operation(self)
    }

    /// Changes the network a Sui or Solana wallet uses from now on.
    pub fn switch_network(
        &self,
        name: &str,
        password: &str,
        network: &str,
    ) -> Result<Value, String> {
        let chain = self.chain_of(name, password)?;
        let wanted = parse_for(chain, network)?;
        let (mut record, previous, resealed) = match chain {
            Blockchain::Sui => {
                let (record, mut vault) = self.unlock_sui(name, password)?;
                let previous = vault.network.id();
                vault.network = SuiNetwork::parse(wanted)?;
                let sealed = (previous != wanted)
                    .then(|| vault.seal(password, self.iterations))
                    .transpose()?;
                (record, previous, sealed)
            }
            _ => {
                let (record, mut vault) = self.unlock_solana(name, password)?;
                let previous = vault.network.id();
                vault.network = SolanaNetwork::parse(wanted)?;
                let sealed = (previous != wanted)
                    .then(|| vault.seal(password, self.iterations))
                    .transpose()?;
                (record, previous, sealed)
            }
        };
        if let Some(vault) = resealed {
            record.vault = vault;
            self.store.save(&record)?;
        }
        let note = if wanted == "mainnet" {
            "This wallet now uses mainnet: payments spend real funds."
        } else {
            "This wallet now uses a test network, whose coins have no value. Funds on mainnet are untouched; switch back to see and use them."
        };
        Ok(Value::object(vec![
            ("name", Value::String(record.name)),
            ("blockchain", Value::str(chain.display_name())),
            ("previous_network", Value::str(previous)),
            ("network", Value::str(wanted)),
            ("note", Value::str(note)),
        ]))
    }
}
