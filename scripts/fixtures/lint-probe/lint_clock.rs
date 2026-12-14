// Probe for scripts/lint-selftest.sh: copied into xynthex-core of a scratch
// copy of the workspace. Every line marked `// ban:` uses one item of the
// known upstream wall clock surface (CORE 10.2) that the core's clippy.toml
// bans; clippy must report each of them, as a call or as a function value.
#![allow(dead_code, unused_imports, deprecated, clippy::let_underscore_untyped)]

use expiration_date::ExpirationDate;
use option_chain_orderbook::OptionOrderBook;

type Book = orderbook_rs::OrderBook<()>;

fn chrono_clock() {
    let _ = chrono::Utc::now(); // ban: chrono::Utc::now
    let _ = chrono::Utc::today(); // ban: chrono::Utc::today
    let _ = chrono::Local::now(); // ban: chrono::Local::now
    let _ = chrono::Local::today(); // ban: chrono::Local::today
    let _: Option<chrono::Local> = None; // ban: chrono::Local
}

fn expiration_dates(e: &ExpirationDate) {
    let _ = e.get_date(); // ban: expiration_date::ExpirationDate::get_date
    let _ = e.get_date_with_options(false); // ban: expiration_date::ExpirationDate::get_date_with_options
    let _ = e.get_date_string(); // ban: expiration_date::ExpirationDate::get_date_string
    let _ = e.get_days(); // ban: expiration_date::ExpirationDate::get_days
    let _ = ExpirationDate::get_years(e); // ban: expiration_date::ExpirationDate::get_years
    let _ = e.get_years_with_convention(expiration_date::conventions::Actual365Fixed); // ban: expiration_date::ExpirationDate::get_years_with_convention
    ExpirationDate::set_reference_datetime(None); // ban: expiration_date::ExpirationDate::set_reference_datetime
    let _ = ExpirationDate::get_reference_datetime(); // ban: expiration_date::ExpirationDate::get_reference_datetime
}

fn optionstratlib() {
    let _ = optionstratlib_core::model::Trade::new; // ban: optionstratlib_core::model::Trade::new
    let _ = optionstratlib_core::utils::time::get_today_formatted(); // ban: optionstratlib_core::utils::time::get_today_formatted
    let _ = optionstratlib_core::utils::time::get_tomorrow_formatted(); // ban: optionstratlib_core::utils::time::get_tomorrow_formatted
    let _ = optionstratlib_core::utils::time::get_today_or_tomorrow_formatted(); // ban: optionstratlib_core::utils::time::get_today_or_tomorrow_formatted
    let _ = optionstratlib_core::utils::time::get_x_days_formatted(1); // ban: optionstratlib_core::utils::time::get_x_days_formatted
    let _ = optionstratlib_core::utils::time::get_x_days_formatted_pos; // ban: optionstratlib_core::utils::time::get_x_days_formatted_pos
}

fn orderbook() {
    let _ = orderbook_rs::current_time_millis(); // ban: orderbook_rs::current_time_millis
    let _ = orderbook_rs::try_current_time_millis(); // ban: orderbook_rs::try_current_time_millis
    let _ = Book::new("P"); // ban: orderbook_rs::OrderBook::new
    let _ = Book::with_clock; // ban: orderbook_rs::OrderBook::with_clock
    let _ = Book::with_stp_mode; // ban: orderbook_rs::OrderBook::with_stp_mode
    let _ = Book::with_trade_listener; // ban: orderbook_rs::OrderBook::with_trade_listener
    let _ = Book::with_trade_and_price_level_listener; // ban: orderbook_rs::OrderBook::with_trade_and_price_level_listener
    let _: Option<orderbook_rs::BookManagerStd<()>> = None; // ban: orderbook_rs::BookManagerStd
    let _: Option<orderbook_rs::BookManagerTokio<()>> = None; // ban: orderbook_rs::BookManagerTokio
}

fn option_chain(leaf: &OptionOrderBook) {
    let _ = leaf.symbol_hash(); // ban: option_chain_orderbook::OptionOrderBook::symbol_hash
    let _ = option_chain_orderbook::calculate_tte_years; // ban: option_chain_orderbook::calculate_tte_years
    let _ = option_chain_orderbook::wire_feed_to_calculator; // ban: option_chain_orderbook::wire_feed_to_calculator
    let _: Option<option_chain_orderbook::GreeksEngine> = None; // ban: option_chain_orderbook::GreeksEngine
    let _: Option<option_chain_orderbook::GreeksAggregator> = None; // ban: option_chain_orderbook::GreeksAggregator
    let _: Option<option_chain_orderbook::MarkPriceCalculator> = None; // ban: option_chain_orderbook::MarkPriceCalculator
    let _: Option<option_chain_orderbook::StaticPriceFeed> = None; // ban: option_chain_orderbook::StaticPriceFeed
    let _: Option<option_chain_orderbook::MockPriceFeed> = None; // ban: option_chain_orderbook::MockPriceFeed
    let _: Option<option_chain_orderbook::ExpiryLifecycleManager> = None; // ban: option_chain_orderbook::ExpiryLifecycleManager
    let _: Option<option_chain_orderbook::ExpiryScheduler> = None; // ban: option_chain_orderbook::ExpiryScheduler
    let _: Option<option_chain_orderbook::StrikeGenerator> = None; // ban: option_chain_orderbook::StrikeGenerator
    let _: Option<option_chain_orderbook::SymbolIndex> = None; // ban: option_chain_orderbook::SymbolIndex
}
