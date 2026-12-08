# Tailguard

**Check a Solana token or wallet before you trade it.** Paste an address and get a
**GO / CAUTION / NO-GO** verdict, a 0 to 100 safety score and plain-English reasons.
It runs as a web app, a command-line tool, an HTTP API and an MCP server for AI agents.

Built for the Long Tail hackathon (CoinGecko API x Superteam, Dec 2026).
**Live app: <https://tailguard.onrender.com/>** (free hosting: the first load after a
quiet period can take about a minute).

![A Tailguard verdict with a trade-size warning](docs/screenshots/verdict.png)

> Tailguard uses public market and on-chain data and simple rules. It can miss
> scams and it can flag honest projects. It is not financial advice.
> Screenshots in this README use invented demo data.

## Why

Long-tail tokens are where most of the money is lost: thin liquidity, a creator who
can print more supply, a handful of wallets holding almost everything. The facts are
public, but checking them means opening five sites and knowing what to look for.
Tailguard does the checking in one step and says what it found in plain language.

## What you get

| | |
| --- | --- |
| **Verdict and reasons** | GO / CAUTION / NO-GO, a score, and one sentence per warning sign explaining why it matters. |
| **Trade-size check** | Enter what you plan to trade and see how far selling that much would move the price. |
| **Trend signals** | 1-hour price move, the share of trades that were sells, and pool money leaving since the last look. |
| **Wallet check** | How much of a wallet's value sits in risky tokens. Unpriced tokens are listed separately. |
| **Watchlist and alerts** | Re-check a list of tokens; get told what got worse (in the app, or by Discord/Slack from the terminal). |
| **Share cards** | A picture and a link preview of any verdict, ready to post. |
| **Show the API** | Every result can list which provider call produced which number. |
| **MCP server** | `tailguard mcp` lets AI agents (Claude, Cursor, bots) check a token before they trade. |
| **Honest failures** | If a data source fails, the app says which one and that the score is less reliable. API keys never appear in errors. |
| **Backtest** | A labeled-token test that reports hit rates and ranking quality, with its limits spelled out. |

## Try it

**1. In your browser, no install:** <https://tailguard.onrender.com/>. Paste a token
address, optionally a planned trade size, and press **Check**.

**2. On your computer, no keys needed.** Download the program for your system from the
[Releases page](../../releases/latest), unzip it and run it:

- **Windows:** double-click `tailguard.exe`. If a blue "Windows protected your PC" box
  appears, click *More info*, then *Run anyway*.
- **Mac:** open Terminal in the folder and run `./tailguard`. If macOS blocks it, run
  `xattr -d com.apple.quarantine tailguard` first.
- **Linux:** `./tailguard`

Your browser opens the app. To look around with invented data first, run
`tailguard serve --demo --open`.

**3. From source:** `cargo build --release` (the binary is `target/release/tailguard`).
Or with Docker: `cp .env.example .env`, add your keys, then `docker compose up` and open
<http://localhost:8080>.

## Get full data (5 minutes, free tiers work)

Without keys Tailguard still runs, but data is limited and often rate-limited. Run the
guided setup:

```
tailguard init
```

It asks for two things, both optional:

1. A **CoinGecko API key** from <https://www.coingecko.com/en/api>. Choose `pro` if you
   have an Analyst plan or above, `demo` for the free Demo key.
2. A **Solana RPC URL** from Helius, QuickNode, Alchemy or Triton. The free public
   connection gets rate-limited quickly.

Then run `tailguard doctor`. It tells you what is wrong and how to fix it, in plain language.

## How the verdict works

Tailguard starts every token at 100 and subtracts a penalty for each warning sign.
**70 or more is GO, 40 to 69 is CAUTION, under 40 is NO-GO.** Penalties are hand-picked,
not fitted to data (see [Backtest](#backtest)).

| Check | Penalty |
| --- | --- |
| 24h volume unknown / under $50k / under $1k | 15 / 20 / 40 |
| 24h volume over 2x market cap (possible wash trading) | 15 |
| Listed under 30 days / under 7 days | 10 / 20 |
| Traded on one venue or fewer | 10 |
| Price moved more than 50% in 24h | 15 |
| Mint authority unknown / still active (5 if an established asset) | 15 / 20 |
| Freeze authority active (5 if an established asset) | 15 |
| Top-10 holders unknown / over 50% / over 80% of supply | 10 / 10 / 25 |
| No DEX pools / liquidity unknown / under $100k / under $10k | 30 / 10 / 10 / 30 |
| A new pool in the last 24h (skipped for established or deep, many-pool tokens) | 10 |
| 75%+ of the last 24h's trades were sells (needs 50+ trades) | 10 |
| Price fell 20%+ in the last hour | 10 |
| Pool liquidity fell 25%+ / 50%+ since the last look | 15 / 30 |
| Your planned trade would move the price 3%+ / 10%+ | 10 / 25 |

"Established" means a market cap of $500M or more on 10+ venues, so stablecoins whose
issuer keeps mint and freeze authority don't read as rugs. Holder concentration ignores
the burn address and any account owned by a program-derived address, so DEX vaults,
escrows and vesting contracts don't inflate it.

## Data sources

| Source | What Tailguard reads |
| --- | --- |
| **CoinGecko API** `GET /coins/solana/contract/{mint}` | ticker, market cap, 24h volume, listing date, number of venues, 24h price change |
| **CoinGecko API (onchain)** `GET /onchain/networks/solana/tokens/{mint}/pools` | pool liquidity and count, pool ages, 1h price change, buy and sell counts |
| **CoinGecko API** `GET /simple/token_price/solana` | prices for the tokens in a wallet |
| **Solana RPC** | mint and freeze authority, supply, the largest holders, a wallet's token accounts |

Data by [CoinGecko API](https://www.coingecko.com/en/api). Results that use it carry that
credit in the app, the CLI, the JSON and the share cards.

## How it fits together

```mermaid
flowchart LR
  B[Browser app] --> S
  C[CLI] --> S
  A[AI agent via MCP] --> S
  H[HTTP clients] --> S
  S[Tailguard core in Rust] --> CG[CoinGecko API: market + onchain pools]
  S --> R[Solana RPC]
  S --> Sc[Scoring rules: pure functions, no I/O]
  S --> Ca[60 second cache + liquidity history]
```

One crate: the scoring is pure and unit-tested, the data fetchers are separate modules,
and the web server, CLI and MCP server are thin layers over the same `Tailguard::check`.

## Features in detail

### Trade-size check
Type a planned trade size in the app, or use `--amount 500` / `?amount=500`. Tailguard
estimates how far selling that much would move the price in the deepest pool, using the
standard constant-product formula, and lowers the score if the pool is too shallow.
Every result also shows roughly how much the pool can absorb for 1% and 3% impact. It
ignores fees and concentrated-liquidity pools, so it is a guide, not a quote.

### Trend signals
The 1-hour price move and the buy/sell split come from CoinGecko's pool data. Liquidity
change comes from Tailguard's own memory: after the server has seen a token twice,
5 minutes or more apart, it can say "pool liquidity fell 62% in the last 3h". A fast
drain is the strongest rug-pull warning Tailguard has. That history is kept in memory
and resets when the server restarts.

### Watchlist and alerts
In the app, press **Watch this token**, then use the **Watchlist** tab to re-check the
list and see what got worse. That list stays in your browser.

![The watchlist flagging a token that got worse](docs/screenshots/watchlist.png)

For alerts without opening the page, use the terminal:

```
tailguard watch add <MINT> --label BONK
tailguard watch run --every 15 --webhook <Discord or Slack webhook URL>
```

`watch run` re-checks each token and alerts when the verdict gets worse, the score
drops 15 points or more, or pool liquidity falls 30% or more since the last run. The
list is a file next to your settings (`TAILGUARD_WATCHLIST` moves it). Treat the
webhook address like a password.

### Share cards
**Copy share link** gives a `/share/<mint>` link whose preview shows the verdict and top
warning in chat apps. **Download card (PNG)** saves a picture to post. The picture is
also at `/card/<mint>` (SVG). Many chat apps ignore SVG previews, which is why the PNG
download exists.

![A share card](docs/screenshots/share-card.png)

### Show the API
Under each result, **Show the API** lists which provider call produced which number and
whether it worked this time.

### Use it from an AI agent (MCP)
`tailguard mcp` speaks the Model Context Protocol over stdio and offers two tools,
`check_token` (with an optional `trade_usd`) and `check_wallet`. For Claude Desktop or any
client that takes an `mcpServers` config:

```json
{ "mcpServers": { "tailguard": { "command": "tailguard", "args": ["mcp"] } } }
```

Keys come from your environment or the file saved by `tailguard init`. Use
`tailguard mcp --demo` to test the connection with invented data. An agent skill that
explains how to use the verdicts is in `skills/tailguard/SKILL.md`.

## For developers and AI agents

```sh
tailguard check <MINT>              # exit code: 0 GO, 10 CAUTION, 20 NO-GO
tailguard check <MINT> --json
tailguard check <MINT> --amount 500 # also price a $500 sale
tailguard wallet <WALLET> --top 10
tailguard watch run                 # re-check your watchlist
tailguard mcp                       # MCP server for AI agents
tailguard serve --addr 127.0.0.1:8080
tailguard backtest                  # see Backtest below
```

HTTP API (the same server that powers the app):

```sh
curl localhost:8080/check/<MINT>                    # full JSON report
curl 'localhost:8080/check/<MINT>?amount=500'       # price a $500 sale
curl -i 'localhost:8080/check/<MINT>?strict=true'   # HTTP 409 unless GO
curl localhost:8080/card/<MINT> > card.svg          # share card
curl localhost:8080/wallet/<WALLET>
curl localhost:8080/info                            # how the server is configured
```

Settings come from, in order: environment variables, a `.env` file in the current
folder, then the file saved by `tailguard init` (`COINGECKO_API_KEY`, `COINGECKO_TIER`,
`SOLANA_RPC_URL`, `TAILGUARD_ADDR`, `TAILGUARD_CACHE_TTL_SECS`). Never commit a `.env`
file; `.env.example` shows the shape.

## Deploy on Render

The repo includes a `render.yaml` blueprint for a free Render web service.

1. Push the repo to GitHub (commit `Cargo.lock` too: `git add Cargo.lock`).
2. In Render: **New > Blueprint**, choose the repo, and fill in `COINGECKO_API_KEY` and
   `SOLANA_RPC_URL` when asked. Blank values are treated as "not set". Render's disk is
   wiped on restart, so settings live in these dashboard variables, not in `tailguard init`.
3. Wait for the first build (a Rust release build; it can take several minutes). Open the
   `.onrender.com` address Render gives you.

**Free plan behaviour** (per Render's docs): the service sleeps after 15 minutes without
traffic and takes about a minute to wake, and each workspace gets 750 free instance hours
a month. Open the site yourself shortly before showing it to anyone.

**Set the proxy count so per-visitor limits work.** Render puts proxies in front of your
service, and its docs don't say how many, so until you set the number every visitor
shares one limit (safe, but one busy visitor can block everyone). To measure it:

1. In Render, add the environment variable `TAILGUARD_DEBUG_CLIENT_IP=true` and let it redeploy.
2. Open `https://<your-service>.onrender.com/debug/client-ip` from your own device. Compare
   your real public IP (search "what is my IP") with the `resolved_by_hops` list.
3. Set `TAILGUARD_TRUSTED_PROXY_HOPS` to the **lowest** number whose address is yours. If
   none match, leave it at `0`.
4. **Delete `TAILGUARD_DEBUG_CLIENT_IP`** and redeploy.

A number that is too high lets visitors fake their address and dodge the limit, so don't guess.

## Rate limits and public hosting

`/check`, `/card`, `/share` and `/wallet` spend your CoinGecko and RPC quota, so they are
limited per visitor (the page itself, `/info` and `/health` are not). Defaults: 30 token
checks and 6 wallet lookups a minute per visitor. Change them with `--rate-limit` /
`--wallet-rate-limit` (or `TAILGUARD_RATE_LIMIT` / `TAILGUARD_WALLET_RATE_LIMIT`); `0`
turns a limit off. Over the limit, the app shows a "slow down" message and the API answers
`429` with a `Retry-After` header. Demo mode is never limited. IPv6 visitors share one
limit per /64 network. The limiter is built on [`rate_rs`](https://github.com/mahmudsudo/rate_rs).
Behind a host's proxy, tell Tailguard how many proxies to trust with
`--trusted-proxy-hops` (see the Render section above).

## Backtest

`tailguard backtest` checks how well the verdicts separate rugs from healthy tokens. It
works in two steps:

```sh
# 1. Fetch live data for the hand-labeled mints in data/labels.json and score them.
#    Needs your CoinGecko key and RPC. Takes about a minute.
tailguard backtest --collect data/labels.json --markdown

# 2. Re-score a saved dataset (backtest_dataset.json) without touching the network.
tailguard backtest backtest_dataset.json
```

It reports how many rugs were flagged, how many healthy tokens were wrongly flagged, and
a ranking score (**AUC**: the chance a random safe token scores higher than a random rug;
1.00 is perfect, 0.50 is a coin flip), plus every case with its main reason.

**Labels** are in `data/labels.json`: real mints, each marked `rug` or `safe`. A `rug`
label needs a public source link. At collection time each mint's ticker is checked against
CoinGecko, so a mistyped mint or a copycat token with a famous name is skipped, not
mislabeled. Cases where a data source failed (for example a rate limit) are skipped too,
because they would look falsely risky.

**What this does and doesn't show.** A collected dataset is a snapshot of today's data.
For a token that has already rugged, today's pools are often empty, which makes it easy to
flag. So the `rug` side measures "does Tailguard flag dead tokens", not "would it have
warned before the rug". The `safe` side (does it avoid false alarms on healthy tokens) is
unaffected. The current rug list is short, because a label needs a mint I can source and
copycat tokens make guessing dangerous. To test before-the-rug behaviour, collect at launch
time and label the outcome later. Add more labeled mints in the same format and re-run.

`data/backtest_sample.json` is **synthetic**; it only guards against scoring regressions.

### Results

<!-- BACKTEST-RESULTS-START -->
Results pending: run `tailguard backtest --collect data/labels.json --markdown` and paste
the output here.
<!-- BACKTEST-RESULTS-END -->

## Known gaps

- CoinGecko on-chain endpoint paths and fields (including the price change and buy/sell
  counts) were written from documentation and have not been confirmed against a live
  Analyst key. If a field is missing the signal is simply left out.
- Penalty weights and cutoffs are hand-picked, not fitted to real data.
- Only the 20 largest token accounts are inspected for concentration, and centralised
  exchange wallets still count as concentrated holders.
- Trade-size estimates ignore fees and concentrated-liquidity pools. The liquidity trend
  only knows what this server has seen since it started.
- The share-card picture is an SVG and most chat apps will not preview it; the link preview
  is text only. The webhook message format (Discord and Slack style) has only been tested
  against Tailguard's own tests.
- The Docker image, release workflow and install script have not been run end to end yet.
  Test them once on a tag before relying on them.
- Rate limits live in memory in one process: they reset on restart, and several server
  instances would each count separately.
- Release binaries are unsigned, so Windows and macOS show a security warning on first run.

## License

MIT. See [LICENSE](LICENSE). Data by [CoinGecko API](https://www.coingecko.com/en/api).