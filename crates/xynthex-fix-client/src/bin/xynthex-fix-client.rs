//! `xynthex-fix-client <addr> <comp-id> <account> <password> <rounds>`:
//! the gate script over TCP (`docs/plan/x-m4.md` section 6 item 2, D12),
//! in its own process. Each received application message is one JSON line
//! on standard output; the exit code is 0 when the script completed.

use std::process::ExitCode;

use xynthex_fix_client::{Client, ClientConfig, Pace, gate_script};

/// No wait; each step is noted on standard error, with the time since the
/// logon, so a stalled script shows where it stopped.
struct Noted(std::time::Instant);

#[async_trait::async_trait]
impl Pace for Noted {
    async fn before(&self, step: usize) {
        eprintln!("xynthex-fix-client: step {step} at {:?}", self.0.elapsed());
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [addr, comp, account, password, rounds] = args.as_slice() else {
        eprintln!("usage: xynthex-fix-client <addr> <comp-id> <account> <password> <rounds>");
        return ExitCode::from(2);
    };
    let (Ok(addr), Ok(account), Ok(rounds)) = (
        addr.parse::<std::net::SocketAddr>(),
        account.parse::<u32>(),
        rounds.parse::<usize>(),
    ) else {
        eprintln!("bad arguments");
        return ExitCode::from(2);
    };
    let cfg = ClientConfig {
        comp_id: comp.clone(),
        target: "XYNTHEX".into(),
        account,
        password: password.clone(),
    };
    let Ok(rt) = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    else {
        eprintln!("no runtime");
        return ExitCode::FAILURE;
    };
    let result = rt.block_on(async {
        let client = Client::connect(&cfg, addr).await?;
        let noted = Noted(std::time::Instant::now());
        eprintln!("xynthex-fix-client: logged on");
        gate_script(client, rounds, &noted).await
    });
    match result {
        Ok(received) => {
            for m in &received {
                println!("{}", m.to_json());
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("xynthex-fix-client: {e}");
            ExitCode::FAILURE
        }
    }
}
