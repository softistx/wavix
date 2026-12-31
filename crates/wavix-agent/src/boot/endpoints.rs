//! The brains and sinks an operator configured, each said on stderr with its
//! origin, and whether its bearer crosses a private network in clear.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use url::Url;
use wavix_agent::brain::{self, Brain};
use wavix_agent::config::Config;
use wavix_agent::sink::{self, Sink};

pub fn brains(config: &Config) -> anyhow::Result<HashMap<String, Arc<dyn Brain>>> {
    let brains = brain::directory(
        &config.brains,
        brain::Limits::default(),
        &config.brain_plaintext_hosts,
    )?;
    for b in &config.brains {
        say(
            "brain",
            &b.name,
            &b.url,
            b.secret_file.as_deref(),
            &config.brain_plaintext_hosts,
        );
    }
    Ok(brains)
}

pub fn sinks(config: &Config) -> anyhow::Result<HashMap<String, Arc<dyn Sink>>> {
    let sinks = sink::directory(&config.sinks, &config.sink_plaintext_hosts)?;
    for s in &config.sinks {
        say(
            "sink",
            &s.name,
            &s.url,
            s.secret_file.as_deref(),
            &config.sink_plaintext_hosts,
        );
    }
    Ok(sinks)
}

/// The start-up lines of one endpoint; `kind` is `brain` or `sink`.
fn say(kind: &str, name: &str, url: &Url, secret_file: Option<&Path>, plaintext: &[String]) {
    eprintln!(
        "wavix-agent: {kind} {name} at {}",
        url.origin().ascii_serialization()
    );
    if secret_file.is_some() && brain::is_listed_plaintext_host(url, plaintext) {
        eprintln!(
            "wavix-agent: {kind} {name} gets its bearer over plain http to {} (private network)",
            url.host_str().unwrap_or_default()
        );
    }
}
