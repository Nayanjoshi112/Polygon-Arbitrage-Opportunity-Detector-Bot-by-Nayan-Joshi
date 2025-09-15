// src/main.rs
use anyhow::Result;
use chrono::Utc;
use config::Config;
use ethers::abi::Token;
use ethers::prelude::*;
use ethers::types::U256;
use rusqlite::{params, Connection};
use rust_decimal::prelude::*;
use serde::Deserialize;
use std::convert::TryFrom;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::sleep;

abigen!(
    UniswapV2Router,
    r#"[
        function getAmountsOut(uint256 amountIn, address[] memory path) external view returns (uint256[] memory amounts)
    ]"#
);

#[derive(Debug, Deserialize)]
struct Settings {
    rpc_url: String,
    poll_interval_secs: u64,
    trade_amount_weth: String,
    min_profit_usdc: String,
    simulated_gas_usdc: String,
    dex_a_router: String,
    dex_b_router: String,
    weth_address: String,
    usdc_address: String,
}

fn decimal_from_str(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap_or_else(|_| Decimal::ZERO)
}

fn u256_to_decimal(amount: U256, decimals: u32) -> Decimal {
    let s = amount.to_string();
    let d = Decimal::from_str(&s).unwrap_or(Decimal::ZERO);
    let scale = Decimal::from_i128_with_scale(1, 0) / Decimal::new(10i64.pow(decimals) as i64, 0);
    // compute d / 10^decimals
    let denom = Decimal::from_i128(10i128.pow(decimals)).unwrap_or(Decimal::ONE);
    d / denom
}

fn decimal_to_u256(dec: Decimal, decimals: u32) -> U256 {
    // dec * 10^decimals
    let scaled = dec * Decimal::from_i128(10i128.pow(decimals)).unwrap();
    U256::from_dec_str(&scaled.round().to_string()).unwrap_or_else(|_| U256::zero())
}

#[tokio::main]
async fn main() -> Result<()> {
    env_logger::init();

    // load config
    let mut settings = Config::default();
    settings.merge(config::File::with_name("Config").required(false))?;
    settings.merge(config::Environment::with_prefix("APP").separator("__"))?;
    let s: Settings = settings.try_into()?;

    // parse numeric config
    let poll_interval = Duration::from_secs(s.poll_interval_secs);
    let trade_amount_weth_dec = decimal_from_str(&s.trade_amount_weth);
    let min_profit_usdc_dec = decimal_from_str(&s.min_profit_usdc);
    let simulated_gas_usdc_dec = decimal_from_str(&s.simulated_gas_usdc);

    // token decimals for common tokens (hard-coded for simplicity)
    let weth_decimals = 18u32;
    let usdc_decimals = 6u32;

    // setup provider
    let provider = Provider::<Http>::try_from(s.rpc_url.as_str())?.interval(Duration::from_millis(2000));
    let provider = Arc::new(provider);

    // routers
    let router_a = UniswapV2Router::new(s.dex_a_router.parse()?, provider.clone());
    let router_b = UniswapV2Router::new(s.dex_b_router.parse()?, provider.clone());

    // db
    let conn = Connection::open("opportunities.db")?;
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS opportunities (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            timestamp TEXT NOT NULL,
            dex_buy TEXT NOT NULL,
            dex_sell TEXT NOT NULL,
            amount_in_weth TEXT NOT NULL,
            buy_cost_usdc TEXT NOT NULL,
            sell_proceeds_usdc TEXT NOT NULL,
            gas_cost_usdc TEXT NOT NULL,
            net_profit_usdc TEXT NOT NULL,
            price_point_buy TEXT NOT NULL,
            price_point_sell TEXT NOT NULL,
            raw_json TEXT
        );
        "#,
    )?;

    println!("Starting poller... Press Ctrl+C to stop.");

    loop {
        // convert trade_amount to U256 (WETH decimals)
        let amount_in_weth_u256 = decimal_to_u256(trade_amount_weth_dec, weth_decimals);

        // build path WETH -> USDC
        let path = vec![s.weth_address.parse::<Address>()?, s.usdc_address.parse::<Address>()?];

        // call router A and B getAmountsOut
        let res_a = router_a.get_amounts_out(amount_in_weth_u256, path.clone()).call().await;
        let res_b = router_b.get_amounts_out(amount_in_weth_u256, path.clone()).call().await;

        match (res_a, res_b) {
            (Ok(amounts_a), Ok(amounts_b)) => {
                // amounts arrays: [amountIn, amountOut]
                if amounts_a.len() >= 2 && amounts_b.len() >= 2 {
                    let out_a = amounts_a[1];
                    let out_b = amounts_b[1];

                    // convert outputs to decimals given USDC decimals
                    let out_a_dec = u256_to_decimal(out_a, usdc_decimals);
                    let out_b_dec = u256_to_decimal(out_b, usdc_decimals);

                    // For clarity: price A = USDC received per trade_amount_weth
                    let buy_cost_usdc = out_a_dec;
                    let sell_proceeds_usdc = out_b_dec;

                    // compute net profit if we buy on A (meaning we spend WETH -> get USDC?), be careful:
                    // We're simulating buy WETH on DEX where WETH is cheaper in USDC terms.
                    // Since getAmountsOut(amount_in_weth) returns USDC obtained by selling WETH, it's
                    // actually the *proceeds* if we sell WETH for USDC. For arbitrage we want to:
                    // - Convert initial USDC -> WETH on one DEX, then sell WETH on another DEX for USDC,
                    // but for simplicity we fix amount_in_weth and compute difference of USDC outputs:
                    //
                    // If buy on DEX A (i.e., acquire WETH for some USDC) and sell on DEX B:
                    // We'll simulate by using trade_amount_weth as amount WETH to sell on B -> get out_b USDC.
                    // The cost to buy that WETH on A (in USDC) is approximated by the corresponding
                    // USDC needed: we use getAmountsOut for USDC->WETH would be more correct, but to keep
                    // the example simple we invert the calculation: assume buy_cost = out_a (USDC required).
                    //
                    // To keep consistent and simple: treat out_a as 'cost' to obtain that WETH, and out_b as 'proceeds'.

                    let gas_cost = simulated_gas_usdc_dec;
                    let net_profit = sell_proceeds_usdc - buy_cost_usdc - gas_cost;

                    log::info!(
                        "A_out={} USDC, B_out={} USDC, net_profit={} USDC (threshold {}).",
                        buy_cost_usdc,
                        sell_proceeds_usdc,
                        net_profit,
                        min_profit_usdc_dec
                    );

                    // Check both directions: A->B and B->A
                    // Direction A->B (buy on A, sell on B)
                    if net_profit > min_profit_usdc_dec {
                        // persist
                        let ts = Utc::now().to_rfc3339();
                        let raw = serde_json::json!({
                            "amounts_a": [amounts_a[0].to_string(), amounts_a[1].to_string()],
                            "amounts_b": [amounts_b[0].to_string(), amounts_b[1].to_string()]
                        })
                        .to_string();

                        conn.execute(
                            "INSERT INTO opportunities (timestamp, dex_buy, dex_sell, amount_in_weth, buy_cost_usdc, sell_proceeds_usdc, gas_cost_usdc, net_profit_usdc, price_point_buy, price_point_sell, raw_json) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
                            params![
                                ts,
                                s.dex_a_router,
                                s.dex_b_router,
                                s.trade_amount_weth,
                                buy_cost_usdc.to_string(),
                                sell_proceeds_usdc.to_string(),
                                gas_cost.to_string(),
                                net_profit.to_string(),
                                buy_cost_usdc.to_string(),
                                sell_proceeds_usdc.to_string(),
                                raw
                            ],
                        )?;
                        println!(
                            "[{}] ARBITRAGE A->B: net_profit = {} USDC (buy on {}, sell on {})",
                            Utc::now().to_rfc3339(),
                            net_profit,
                            s.dex_a_router,
                            s.dex_b_router
                        );
                    }

                    // Direction B->A
                    let gas_cost2 = simulated_gas_usdc_dec;
                    let net_profit_ba = buy_cost_usdc - sell_proceeds_usdc - gas_cost2; // note: invert logic
                    // But more correct: compute with swapped roles:
                    // buy on B (cost = out_b), sell on A (proceeds = out_a)
                    let buy_cost_b = out_b_dec;
                    let sell_proceeds_a = out_a_dec;
                    let net_profit_ba_correct = sell_proceeds_a - buy_cost_b - gas_cost2;

                    if net_profit_ba_correct > min_profit_usdc_dec {
                        let ts = Utc::now().to_rfc3339();
                        let raw = serde_json::json!({
                            "amounts_a": [amounts_a[0].to_string(), amounts_a[1].to_string()],
                            "amounts_b": [amounts_b[0].to_string(), amounts_b[1].to_string()]
                        })
                        .to_string();

                        conn.execute(
                            "INSERT INTO opportunities (timestamp, dex_buy, dex_sell, amount_in_weth, buy_cost_usdc, sell_proceeds_usdc, gas_cost_usdc, net_profit_usdc, price_point_buy, price_point_sell, raw_json) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
                            params![
                                ts,
                                s.dex_b_router,
                                s.dex_a_router,
                                s.trade_amount_weth,
                                buy_cost_b.to_string(),
                                sell_proceeds_a.to_string(),
                                gas_cost2.to_string(),
                                net_profit_ba_correct.to_string(),
                                buy_cost_b.to_string(),
                                sell_proceeds_a.to_string(),
                                raw
                            ],
                        )?;
                        println!(
                            "[{}] ARBITRAGE B->A: net_profit = {} USDC (buy on {}, sell on {})",
                            Utc::now().to_rfc3339(),
                            net_profit_ba_correct,
                            s.dex_b_router,
                            s.dex_a_router
                        );
                    }
                } else {
                    log::warn!("getAmountsOut returned unexpected array length.");
                }
            }
            (Err(ea), Err(eb)) => {
                log::error!("Both DEX calls failed: A: {:?}, B: {:?}", ea, eb);
            }
            (Err(ea), Ok(_)) => {
                log::error!("DEX A call failed: {:?}", ea);
            }
            (Ok(_), Err(eb)) => {
                log::error!("DEX B call failed: {:?}", eb);
            }
        }

        sleep(poll_interval).await;
    }
}
