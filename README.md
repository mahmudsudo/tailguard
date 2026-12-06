# Tailguard

Check a Solana token or wallet before you trade it. Paste an address, get a
**GO / CAUTION / NO-GO** verdict with plain-English reasons.

Built for the Long Tail hackathon (CoinGecko API x Superteam, Dec 2026).

> Tailguard uses public market and on-chain data and simple rules. It can miss
> scams and it can flag honest projects. It is not financial advice.

## Try it in 30 seconds (no keys needed)

Download the program for your computer from the
[Releases page](../../releases/latest), unzip it, and run it:

- **Windows:** double-click `tailguard.exe`. If a blue "Windows protected your
  PC" box appears, click *More info*, then *Run anyway*.
- **Mac:** open Terminal in the folder and run `./tailguard`. If macOS blocks
  it, run `xattr -d com.apple.quarantine tailguard` first.
- **Linux:** `./tailguard`

Your browser opens the app. Paste a token address and press **Check**. To
look around with invented data first, run `tailguard serve --demo --open`.

macOS and Linux can also install with one line:
`curl -fsSL https://raw.githubusercontent.com/mahmudsudo/tailguard/main/install.sh | TAILGUARD_REPO=mahmudsudo/tailguard sh`

## Get full data (5 minutes, free tiers work)

Without keys Tailguard still runs, but data is limited and often rate-limited.
Run the guided setup:

```
tailguard init
```

It asks for two things, both optional:

1. A **CoinGecko API key** from <https://www.coingecko.com/en/api>. Choose
   `pro` if you have an Analyst plan or above, `demo` for the free Demo key.
2. A **Solana RPC URL** from Helius, QuickNode, Alchemy or Triton. The free
   public connection gets rate-limited quickly.

Then check that everything works:

```
tailguard doctor
```

`doctor` tells you what is wrong and how to fix it, in plain language.

## What the app shows

- **Token tab:** a verdict, a 0 to 100 safety score, each warning sign with a
  one-sentence explanation, and the raw numbers behind it.
- **Wallet tab:** how much of a wallet's value sits in risky tokens. Tokens
  that can't be priced are listed separately, because they are often the
  riskiest. Native SOL is not included.

Addresses in the page's URL are shareable: `http://localhost:8080/#token=<address>`.

## Run it with Docker

```
cp .env.example .env     # add your keys
docker compose up
```

Then open <http://localhost:8080>.

## Rate limits and public hosting

`/check` and `/wallet` spend your CoinGecko and RPC quota, so they are limited
per visitor (the page itself, `/info` and `/health` are not). Defaults: 30 token
checks and 6 wallet lookups a minute per visitor. Change them with
`--rate-limit` / `--wallet-rate-limit` (or `TAILGUARD_RATE_LIMIT` /
`TAILGUARD_WALLET_RATE_LIMIT`); `0` turns a limit off. Over the limit, the app
shows a "slow down" message and the API answers `429` with a `Retry-After`
header. Demo mode is never limited.

**Behind a host's proxy** (Render, Fly.io, Cloud Run and similar), every visitor
looks like the proxy's address, so they would all share one limit. Tell
Tailguard how many proxies sit in front of it:

```
tailguard serve --trusted-proxy-hops 1     # or TAILGUARD_TRUSTED_PROXY_HOPS=1
```

Check your host's docs for the right number. Only set it above 0 when a proxy
really is in front, otherwise visitors can fake their address and dodge the
limit. IPv6 visitors share one limit per /64 network. The built-in limiter is
powered by [`rate_rs`](https://github.com/mahmudsudo/rate_rs).

## For developers and AI agents

```sh
tailguard check <MINT>            # exit code: 0 GO, 10 CAUTION, 20 NO-GO
tailguard check <MINT> --json
tailguard wallet <WALLET> --top 10
tailguard serve --addr 127.0.0.1:8080
tailguard backtest [dataset.json]
```

HTTP API (the same server that powers the app):

```sh
curl localhost:8080/check/<MINT>                    # full JSON report
curl -i 'localhost:8080/check/<MINT>?strict=true'   # HTTP 409 unless GO
curl localhost:8080/wallet/<WALLET>
curl localhost:8080/info                            # how the server is configured
```

Settings come from, in order: environment variables, a `.env` file in the
current folder, then the file saved by `tailguard init`
(`COINGECKO_API_KEY`, `COINGECKO_TIER`, `SOLANA_RPC_URL`, `TAILGUARD_ADDR`,
`TAILGUARD_CACHE_TTL_SECS`).

Build from source: `cargo build --release` (the binary is `target/release/tailguard`).

### Signals

| Source | Signal |
| --- | --- |
| CoinGecko | market cap, 24h volume, listing age, number of venues, 24h price change |
| CoinGecko on-chain | DEX pool liquidity, pool count, age of newest/oldest pool |
| Solana RPC | mint authority, freeze authority, top-10 holder concentration |

Holder concentration ignores the burn address and any token account owned by a
program-derived address, so DEX pool vaults, escrows and vesting contracts
don't inflate it. Large established assets (market cap of $500M or more on 10+
venues) get reduced penalties for issuer-held mint/freeze authority, so
stablecoins don't read as rugs. Verdicts are cached for 60 seconds, and API
calls retry on rate limits with backoff.

### Backtest

`tailguard backtest` scores a labeled dataset and reports how many rugs were
flagged and how many safe tokens were wrongly flagged. The bundled
`data/backtest_sample.json` is **synthetic**: it guards against scoring
regressions and says nothing about real-world accuracy. Build a dataset of real
labeled mints in the same format to tune the thresholds.

## Known gaps

- CoinGecko on-chain endpoint paths and fields were written from documentation
  and have not been confirmed against a live Analyst key.
- Only the 20 largest token accounts are inspected for concentration, and
  centralised exchange wallets still count as concentrated holders.
- Penalty weights and cutoffs are hand-picked, not fitted to real data.
- The Docker image, release workflow and install script have not been run end
  to end yet. Test them once on a tag before relying on them.
- Rate limits live in memory in one process: they reset on restart, and
  several server instances would each count separately.
- Release binaries are unsigned, so Windows and macOS show a security warning
  on first run.
