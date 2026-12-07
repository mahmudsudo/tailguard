---
name: tailguard
description: Check a Solana token or wallet for rug-pull and liquidity risk before buying, swapping or recommending it. Use whenever a task involves trading or evaluating a long-tail Solana token.
---

# Tailguard

Tailguard returns a GO / CAUTION / NO-GO verdict, a 0-100 score and plain-English reasons for a Solana token mint, using CoinGecko market and pool data plus Solana RPC data.

## How to call it

- MCP (preferred): run `tailguard mcp` as a stdio server and call `check_token` or `check_wallet`.
- CLI: `tailguard check <MINT> --amount <USD> --json`. Exit code 0 = GO, 10 = CAUTION, 20 = NO-GO.
- HTTP: `GET /check/<MINT>?amount=<USD>` (add `&strict=true` to get HTTP 409 unless GO).

Pass the planned trade size (`trade_usd` / `--amount` / `amount`) so the result includes the estimated price impact of selling that much.

## How to use the answer

- NO-GO: do not trade. Tell the user why, using the `reasons` list.
- CAUTION: tell the user the main concerns and let them decide; consider a smaller size.
- GO: no major red flags were found. This is not a guarantee.
- If `warnings` is non-empty, some data could not be loaded and the score is less reliable. Say so.
- The result is not financial advice. Show "Data by CoinGecko API" wherever you show the data.
