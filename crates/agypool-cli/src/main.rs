use std::env;
use std::process::ExitCode;

use agypool_core::config::PoolConfig;
use agypool_daemon::DaemonRuntime;

fn print_usage() {
    println!(
        "agypool {} — Native ACP multi-account router for Google Antigravity\n\
         \n\
         Usage:\n\
         \x20 agypool --version          Print version (or delegate to official antigravity)\n\
         \x20 agypool acp [args...]      Run transparent multi-account ACP stdio multiplexer\n\
         \x20 agypool usage --json       Print aggregated quota snapshot\n\
         \x20 agypool daemon             Start the resident pool daemon\n\
         \x20 agypool account <cmd>      Manage isolated Antigravity accounts\n\
         \x20 agypool doctor             Verify runtime, isolation, and T3 Code integration\n\
         \n\
         Status: repository scaffold (see todo/04-plan.md for Phase 1 implementation).",
        env!("CARGO_PKG_VERSION"),
    );
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None | Some("-h" | "--help" | "help") => {
            print_usage();
            ExitCode::SUCCESS
        }
        Some("-V" | "--version") => {
            println!("agypool {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some("daemon") => {
            let runtime = DaemonRuntime::new(PoolConfig::default());
            println!(
                "agypool daemon scaffold initialized (default strategy: {:?}). Phase 1 pending.",
                runtime.config().strategy
            );
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("agypool: command `{other}` is planned for Phase 1 (see todo/04-plan.md).");
            ExitCode::from(2)
        }
    }
}
