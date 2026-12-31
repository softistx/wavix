mod modes;
mod serving;
mod sources;

use super::*;

fn args(list: &[&str]) -> impl Iterator<Item = String> {
    list.iter()
        .map(|s| s.to_string())
        .collect::<Vec<_>>()
        .into_iter()
}

fn parse_with(list: &[&str], env: &[(&str, &str)], file: Option<&str>) -> anyhow::Result<Mode> {
    let env: Vec<(String, String)> = env
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let file = file.map(str::to_string);
    let mut list = list.to_vec();
    if file.is_some() {
        list.push("--config");
        list.push("relay.toml");
    }
    parse_layered(
        args(&list),
        &move |name| env.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone()),
        &move |_| file.clone().ok_or_else(|| anyhow::anyhow!("no file")),
    )
}

const KEYS: [&str; 5] = [
    "--jwks",
    "k.json",
    "--audience",
    "https://r",
    "--tls-self-signed",
];

fn production(list: &[&str], env: &[(&str, &str)], file: Option<&str>) -> Production {
    match parse_with(list, env, file).unwrap() {
        Mode::Production(p) => *p,
        other => panic!("not production: {other:?}"),
    }
}
