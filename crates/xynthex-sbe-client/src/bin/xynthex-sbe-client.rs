//! `xynthex-sbe-client <order-addr> <md-addr> <account> <secret> <rounds>`:
//! the gate script of item 9 over FIXP (`docs/plan/x-m4.md` section 6 item
//! 9; D3 (b)) in its own process. It reads its instruments from the SBE
//! definitions feed at `md-addr` with the account's secret as its token,
//! then negotiates and establishes at `order-addr` (cancel on disconnect
//! off) and runs the script. Each live fill is one line on standard
//! output, `fill <session> <seq.index> <instrument>`; the exit code is 0
//! when the script completed.

use std::process::ExitCode;

use xynthex_sbe_client::{
    COD_OFF, Client, ClientConfig, Pace, gate_script, instruments_from_market_data,
};

/// No wait; each step is noted on standard error, with the time since the
/// session opened, so a stalled script shows where it stopped.
struct Noted(std::time::Instant);

#[async_trait::async_trait]
impl Pace for Noted {
    async fn before(&self, step: usize) {
        eprintln!("xynthex-sbe-client: step {step} at {:?}", self.0.elapsed());
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [order, md, account, secret, rounds] = args.as_slice() else {
        eprintln!("usage: xynthex-sbe-client <order-addr> <md-addr> <account> <secret> <rounds>");
        return ExitCode::from(2);
    };
    let (Ok(order), Ok(md), Ok(account), Ok(rounds)) = (
        order.parse::<std::net::SocketAddr>(),
        md.parse::<std::net::SocketAddr>(),
        account.parse::<u32>(),
        rounds.parse::<usize>(),
    ) else {
        eprintln!("bad arguments");
        return ExitCode::from(2);
    };
    let Ok(rt) = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    else {
        eprintln!("no runtime");
        return ExitCode::FAILURE;
    };
    let secret = secret.as_bytes().to_vec();
    let result = rt.block_on(async {
        let ids = instruments_from_market_data(md, &secret).await?;
        eprintln!("xynthex-sbe-client: instruments {ids:?}");
        let cfg = ClientConfig {
            account,
            cod: COD_OFF,
            secret,
            session: *b"xynthex-sbe-live",
        };
        let client = Client::connect(&cfg, order).await?;
        let noted = Noted(std::time::Instant::now());
        eprintln!("xynthex-sbe-client: established");
        gate_script(client, ids, rounds, &noted).await
    });
    match result {
        Ok(received) => {
            for (session, exec, instrument) in xynthex_sbe_client::fills(&received) {
                println!("fill {session} {exec} {instrument}");
            }
            if xynthex_sbe_client::admission_rejected(&received) {
                println!("rejected");
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("xynthex-sbe-client: {e}");
            ExitCode::FAILURE
        }
    }
}
