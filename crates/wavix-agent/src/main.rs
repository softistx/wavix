//! The Wavix agent: serves the control API and runs voice sessions.

mod boot;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1).peekable();
    // `wavix-agent health`: the container's probe of a running agent.
    if args.next_if(|a| a == "health").is_some() {
        return boot::probe::run(args).await;
    }
    boot::run(args).await
}
