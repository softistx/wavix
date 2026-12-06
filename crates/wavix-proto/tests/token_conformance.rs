//! Reads the fixtures `packages/wavix-server`'s conformance spec reads too, so
//! the two languages cannot drift on what a token means.

use serde::Deserialize;
use wavix_proto::{Jwks, VerifyOptions, path_matches, verify};

#[derive(Deserialize)]
struct Fixture {
    audience: String,
    now: u64,
    jwks: serde_json::Value,
    cases: Vec<Case>,
    paths: Vec<PathCase>,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    token: String,
    expect: String,
}

#[derive(Deserialize)]
struct PathCase {
    pattern: String,
    path: String,
    matches: bool,
}

fn fixture() -> Fixture {
    let text =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/tokens.json"))
            .unwrap();
    serde_json::from_str(&text).unwrap()
}

#[test]
fn every_token_case_gets_its_expected_answer() {
    let fixture = fixture();
    let jwks = Jwks::parse(&fixture.jwks.to_string()).unwrap();
    let options = VerifyOptions::new(&fixture.audience);
    assert!(!fixture.cases.is_empty());
    for case in &fixture.cases {
        let got = verify(&case.token, &jwks, &options, fixture.now);
        match (case.expect.as_str(), got) {
            ("ok", Ok(claims)) => assert_eq!(claims.iss, "pilot", "{}", case.name),
            ("ok", Err(e)) => panic!("{}: expected ok, got {e}", case.name),
            (reason, Err(e)) => assert_eq!(e.reason(), reason, "{}", case.name),
            (reason, Ok(_)) => panic!("{}: expected {reason}, got ok", case.name),
        }
    }
}

#[test]
fn every_path_case_gets_its_expected_answer() {
    for case in fixture().paths {
        assert_eq!(
            path_matches(&case.pattern, &case.path),
            case.matches,
            "{} vs {}",
            case.pattern,
            case.path
        );
    }
}
