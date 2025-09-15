# Polygon Arbitrage Opportunity Detector Bot

## Overview
A Rust-based bot that periodically queries two UniswapV2-style DEX routers on Polygon to detect potential arbitrage opportunities for a given token pair (example: WETH/USDC). This project simulates profit for a fixed trade size and logs opportunities to an SQLite database.

**Important**: This is a simulation-only tool. It does not execute trades.

## Features
- Periodic polling of two DEX routers (UniswapV2-style).
- Simulated arbitrage detection when net profit (after simplified gas) exceeds threshold.
- SQLite persistence of detected opportunities.
- Configurable RPC, routers, token addresses, trade amount, thresholds via `Config.toml` or environment variables.

## Requirements
- Rust >= 1.70
- `cargo` toolchain
- Internet access to a Polygon RPC node (set in Config or env)

## Quickstart
1. Clone repository.
2. Create `Config.toml` (see example in repo).
3. `cargo build --release`
4. `cargo run --release`

Default outputs are console logs and an `opportunities.db` SQLite file.

## Important configuration fields (Config.toml)
- `rpc_url`: Polygon RPC endpoint
- `poll_interval_secs`: polling frequency
- `trade_amount_weth`: the WETH amount used in simulation (string decimal)
- `min_profit_usdc`: minimum net profit in USDC to log
- `simulated_gas_usdc`: simplified simulated gas cost (USDC)
- `dex_a_router`, `dex_b_router`: router contract addresses
- `weth_address`, `usdc_address`: token addresses

## Notes & improvements
- For production-grade arbitrage, compute `getAmountsIn` for buy cost, include swap fees and slippage, and estimate gas via RPC or Etherscan gas oracle.
- Do not run live trading without full safety audits.

## License
Nayan Joshi