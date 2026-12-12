<div align="center">

# agent-saifu

**The all-in-one crypto wallet for AI agents.**<br>
Built from the ground up in Rust. Driven entirely through MCP.

</div>

<br>

<div align="center">

## Blockchain coverage

| Blockchain | Status |
|------------|--------|
| Ethereum | ✅ Fully covered |
| ETH Layer 2s (Base, Arbitrum, Optimism and any EVM network you add) | ✅ Fully covered |
| Sui (mainnet, testnet, devnet; swaps on mainnet via Cetus) | ✅ Fully Covered |
| Solana (mainnet, devnet, testnet; swaps on mainnet via Jupiter) | ✅ Fully Covered |
| Bitcoin (mainnet, testnet4, signet; native SegWit) | ✅ Fully Covered |

Optional UI for humans is being built 🔨
<br>



</div>

<p align="center">
  <img src="promo-images/03-mcp-tools.svg" alt="An agent calls MCP tools such as get_wallet_balances, get_swap_quote, simulate_transaction and swap_tokens and receives structured results" width="860">
</p>

## Secure by design

Every wallet lives in its own encrypted vault. An agent unlocks exactly one wallet for exactly one action, and it locks again the moment the call returns.

<p align="center">
  <img src="promo-images/01-wallet-vault.svg" alt="An agent unlocks the Trading wallet for a single call while the Travel and Reserve wallets stay locked, then Trading relocks" width="860">
</p>

## Swap tokens with confidence

Preview a swap, compare routes through OpenOcean, and submit it. The wallet decodes and verifies the transaction before signing anything.

<p align="center">
  <img src="promo-images/02-best-price-swap.svg" alt="OpenOcean compares same-chain exchange quotes, selects the best quoted output, and submits the swap" width="860">
</p>

## Connect to any dapp (Ethereum, Sui & Solana)

Pair with Uniswap, OpenSea, Aave and more over WalletConnect v2. The agent reviews every proposal and request before anything is approved or signed.

<p align="center">
  <img src="promo-images/04-walletconnect.svg" alt="The agent pairs with a browser dapp using wc_pair, reviews the proposal and approves the session with wc_approve_session" width="860">
</p>


## Setup + Learn more



To setup the latest version, just send this to your agent:

```
Complete the following:
- Download the latest agent-saifu release here & extract it: https://github.com/daniel-j-dev/agent-saifu/releases
- Read the extracted `SKILL.md` and `spec.md` files for context
```



After, ask your agents create a wallet, show your balance, send, swap & more (a few examples below). 

<br>

> [!NOTE]
> If you want to use the codebase instead of the faster compiled release, feel free to clone the repo instead. Agents can still use the full MCP functionality - just tell them to read the `SKILL.md` and `spec.md` files.


### Example prompts for your agent
- `List all my wallets`
- `Create a new Sui wallet called Demo with the password demo-password-123`
- `Check the Demo wallet's balance`
- `Add the USDC token to Demo`
- `I gave it some USDC. Send 20 USDC here: 0x0ee53b569620c2f9608c0...`
-  `Connect to this dapp: wc:4ee067614de2f533c...` (walletconnect link)
- `Approve the Cetus transaction`
- `Export a backup of my Demo wallet`

Layer 2 examples (ETH wallets only)
- `Add the Arbitrum network to the eth wallet`
- `Send 20 USDC on arbitrum from my eth wallet to 0xc2F69890A...`

### Example chat


User prompt:

```
Send all the USDC and eth to 0x47b48420a2C6E57017F25Fe6709677cd62c09305
```


Agent output:

```
Task completed:

I sent all the USDC and nearly all the ETH from Demo to 0x47b48420a2C6E57017F25Fe6709677cd62c09305 on Arbitrum One. Both transactions show success. Demo held nothing on Ethereum mainnet, so Arbitrum was the only place to send from.

USDC: 9.127654, the full balance. Transaction 0x73ff…05fe.
ETH: 0.002319996 ETH. Transaction 0x6bbd…470c.
What's left in Demo: about 0.0000012 ETH, which is 1,171,052,026,000 wei. I couldn't send exactly everything because a transfer needs gas. I held back about 0.0000016 ETH so a fee swing wouldn't make the send fail, and the actual fee came to less.
Pending record: the pending-transaction folder was empty after both sends.
```

<br>
Having problems? If your agent is confused about anything, remind it to read the `SKILL.md` and `spec.md` files for context. This is included in the release zip files.

<br>

See [**spec.md**](spec.md) for every tool, the full security design, setup instructions, and worked examples. Agents and humans alike should start there. Always use the latest [release](https://github.com/daniel-j-dev/agent-saifu/releases) or main branch commit.

## Features

- **Agent-native:** every capability is an MCP tool over stdio JSON-RPC, with structured results.
- **Vaults you can trust:** MetaMask-compatible encryption (PBKDF2-HMAC-SHA256 and AES-256-GCM) with 24-word BIP39 seed phrases.
- **Per-action unlock:** one wallet at a time, locked again after every call. Addresses and balances stay hidden until unlocked.
- **Multiple wallets:** create or import wallets, each with its own password, networks and tokens.
- **Ethereum and layer 2s:** add custom networks per wallet and check balances across all of them, with USDC values.
- **Sui:** new wallets are post-quantum (ML-DSA-65, beta) by default, with standard Ed25519 as an option; import either kind (the same 24-word phrases and `suiprivkey` keys as Slush and the Sui CLI), switch a wallet between mainnet, testnet and devnet at any time (or name the network for one call), built on the official Sui Rust SDK. Send any coin, optionally with your own gas budget, sign transactions and messages (Wallet Standard equivalents), and swap through the Cetus aggregator.
- **Solana:** create or import Ed25519 wallets following Phantom (the same 24-word phrases at `m/44'/501'/0'/0'`, and the same base58 private keys), and switch a wallet between mainnet, testnet and devnet at any time (or name the network for one call). Send SOL and any SPL or Token-2022 token, optionally with your own priority fee, sign transactions (decoded and simulated first) and messages, and swap through Jupiter. Solana has no layer 2s to add.
- **Bitcoin:** create or import wallets with one native SegWit (`bc1q...`) address at the BIP 84 path `m/84'/0'/0'/0/0` (so the same 24-word phrase gives the same address in Sparrow, Ledger or Trezor), bound to mainnet, testnet4 or signet. Send BTC with Bitcoin Core's wallet rules (replaceable BIP 143 transactions, dust and maximum-fee limits, anti-fee-sniping lock time, signatures verified before use), estimate fees, dry-run payments, sign messages with BIP 322, and read balances, transactions and history through an Esplora API. One address per wallet, no swaps or WalletConnect. estimate fees, simulate before signing, decode approvals, and revoke them when finished.
- **Token swaps:** quotes and swaps through OpenOcean (Ethereum), Jupiter (Solana, keyless) and Cetus (Sui), with local verification and slippage protection.
- **WalletConnect v2:** connect to any dapp (Ethereum, Sui or Solana), review the expected outcome of each request, then approve or reject it.
- **No double payments:** signed transactions are recorded before broadcast, so a lost response is never paid twice.
- **Minimal dependencies:** hashing, ABI, RLP, EIP-712, BIP32/39 and WalletConnect logic are implemented in-repo and tested against published vectors.
- **Encrypted export:** back up a wallet as a ZIP protected with MetaMask's vault scheme, and restore it with `import_wallet_export` (or the app's import screen).
- **Optional app:** [`ui/`](ui) is a Dioxus app (desktop, Android, iOS) on top of the same wallet engine, for people who want to use the wallet themselves. It is a separate crate; the MCP server in `core/` works on its own.

## Disclaimer

agent-saifu is experimental software provided "as is", without warranty of any kind. It has not been independently audited. Use it at your own risk, and never with funds you cannot afford to lose.

The author and contributors are not responsible or liable for any loss or damage of any kind, including but not limited to lost, stolen, or misdirected funds, lost or leaked seed phrases, private keys, or passwords, failed or incorrect transactions, bugs, or actions taken by AI agents using this software. You are solely responsible for backing up your seed phrases and keeping your passwords safe. This is not financial advice.

Depending on what blockchain you use, there may be a small fee for swaps (usually well under 1%). This covers DEX aggregator fees and project maintenance. The swap MCP tool, in exchange, saves you countless tokens by giving you an easy & secure one-shot way to swap tokens. This removes the need to parse & navigate complex DEX UIs to manually swap as an agent.