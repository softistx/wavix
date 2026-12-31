//! `wavix-agent health`: exits 1 when the agent does not answer, 2 on a bad
//! argument.

use wavix_agent::health;

/// Probes the running agent; `args` are the words after `health`.
pub async fn run(args: impl Iterator<Item = String>) -> anyhow::Result<()> {
    let env = |n: &str| std::env::var(n).ok();
    match health::address(args, &env) {
        Ok(addr) => match health::check(addr).await {
            Ok(()) => Ok(()),
            Err(error) => {
                eprintln!("unhealthy: {error}");
                std::process::exit(1);
            }
        },
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(2);
        }
    }
}
