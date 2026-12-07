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

## Useful extras

- **Trade-size check.** Type a planned trade size (or use `--amount 500`,
  `?amount=500`) and Tailguard estimates how far selling that much would move
  the price, and lowers the score if the pool is too shallow. Every result also
  shows roughly how much the deepest pool can absorb for 1% and 3% impact.
  It uses the standard constant-product formula on the deepest pool, before
  fees, so it is a guide, not a quote.
- **Trend signals.** Price change over the last hour, the share of trades that
  were sells, and (after the server has seen a token twice, 5 minutes or more
  apart) how much pool money has left since the earlier look. A fast liquidity
  drain is the strongest rug-pull warning Tailguard has. That history is kept
  in memory and resets when the server restarts.
- **Watchlist.** In the web app, press "Watch this token" and use the
  Watchlist tab to re-check everything and see what got worse. That list stays
  in your browser. For alerts without opening the page, use the terminal:

  ```
  tailguard watch add <MINT> --label BONK
  tailguard watch run --every 15 --webhook <Discord or Slack webhook URL>
  ```

  `watch run` re-checks each token and alerts when the verdict gets worse, the
  score drops 15 points or more, or pool liquidity falls 30% or more since the
  last run. The list is a file next to your settings (`TAILGUARD_WATCHLIST` to
  move it). Treat the webhook address like a password.
- **Share cards.** "Copy share link" gives a `/share/<mint>` link whose preview
  shows the verdict and top warning in chat apps; "Download card (PNG)" saves a
  picture to post. The picture itself is also at `/card/<mint>` (SVG). Many
  chat apps ignore SVG previews, which is why the PNG download exists.
- **Show the API.** Every result can list which provider call produced which
  number and whether it worked this time. Data from CoinGecko carries the
  "Data by CoinGecko API" credit.

## Use it from an AI agent (MCP)

`tailguard mcp` speaks the Model Context Protocol over stdio and offers two
tools, `check_token` and `check_wallet`. Example for Claude Desktop or any
client that takes an `mcpServers` config:

```json
{ "mcpServers": { "tailguard": { "command": "tailguard", "args": ["mcp"] } } }
```

Keys come from your environment or the file saved by `tailguard init`. Use
`tailguard mcp --demo` to test the connection with invented data. An agent
skill that explains how to use the verdicts is in `skills/tailguard/SKILL.md`.

## Run it with Docker

```
cp .env.example .env     # add your keys
docker compose up
```

Then open <http://localhost:8080>.

## Deploy on Render

The repo includes a `render.yaml` blueprint for a free Render web service.

1. Push the repo to GitHub (commit `Cargo.lock` too: `git add Cargo.lock`).
2. In Render: **New > Blueprint**, choose the repo, and fill in
   `COINGECKO_API_KEY` and `SOLANA_RPC_URL` when asked. Blank values are
   treated as "not set". Render's disk is wiped on restart, so settings live in
   these dashboard variables, not in `tailguard init`.
3. Wait for the first build (a Rust release build; it can take several minutes).
   Open the `.onrender.com` address Render gives you.

**Free plan behaviour** (per Render's docs): the service sleeps after 15
minutes without traffic and takes about a minute to wake, and each workspace
gets 750 free instance hours a month. Open the site yourself shortly before
showing it to anyone.

**Set the proxy count so per-visitor limits work.** Render puts proxies in front
of your service, and its docs don't say how many, so until you set the number
every visitor shares one limit (safe, but one busy visitor can block everyone).
To measure it:

1. In Render, add the environment variable `TAILGUARD_DEBUG_CLIENT_IP=true` and let it redeploy.
2. Open `https://<your-service>.onrender.com/debug/client-ip` from your own
   device. Compare your real public IP (search "what is my IP") with the
   `resolved_by_hops` list.
3. Set `TAILGUARD_TRUSTED_PROXY_HOPS` to the **lowest** number whose address is
   yours. If none match, leave it at `0`.
4. **Delete `TAILGUARD_DEBUG_CLIENT_IP`** and redeploy.

A number that is too high lets visitors fake their address and dodge the limit,
so don't guess.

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
tailguard check <MINT> --amount 500    # also price a $500 sale
tailguard watch run                # re-check your watchlist
tailguard mcp                      # MCP server for AI agents
tailguard wallet <WALLET> --top 10
tailguard serve --addr 127.0.0.1:8080
tailguard backtest [dataset.json]
```

HTTP API (the same server that powers the app):

```sh
curl localhost:8080/check/<MINT>                    # full JSON report
curl -i 'localhost:8080/check/<MINT>?strict=true'   # HTTP 409 unless GO
curl 'localhost:8080/check/<MINT>?amount=500'      # price a $500 sale
curl localhost:8080/card/<MINT> > card.svg          # share card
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
| CoinGecko on-chain | DEX pool liquidity, pool count, age of newest/oldest pool, 1h price change, buy/sell counts |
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

- CoinGecko on-chain endpoint paths and fields (including the new price change
  and buy/sell counts) were written from documentation and have not been
  confirmed against a live Analyst key. If a field is missing the signal is
  simply left out.
- Trade-size estimates ignore fees and concentrated-liquidity pools. The
  liquidity trend only knows what this server has seen since it started.
- The share-card picture is an SVG and most chat apps will not preview it; the
  link preview is text only. The webhook message format (Discord and Slack
  style) and the MCP server have only been tested against Tailguard's own tests.
- Only the 20 largest token accounts are inspected for concentration, and
  centralised exchange wallets still count as concentrated holders.
- Penalty weights and cutoffs are hand-picked, not fitted to real data.
- The Docker image, release workflow and install script have not been run end
  to end yet. Test them once on a tag before relying on them.
- The Render blueprint and the Docker build have not been run end to end; the
  Render proxy count is not documented and has to be measured on your service.
- Rate limits live in memory in one process: they reset on restart, and
  several server instances would each count separately.
- Release binaries are unsigned, so Windows and macOS show a security warning
  on first run.
