//! Talks to a panel as a device or an exit does and prints what it says. It is
//! for building and testing, and never in a package.
//!
//!   ask key                         a new client key: the seed, and the public key for a panel
//!   ask halves                      MPX_CLIENT_KEY as a build takes it
//!   ask sub <link> <device> [release|late]
//!   ask header <link> <device>
//!   ask sync <address>              the report on standard input

use mpx::crypto::{hex, random, unhex};
use mpx::fleet::api::{now, token};
use mpx::seal::{Exit, GET, RELEASE, Request};
use ring::signature::{Ed25519KeyPair, KeyPair};
use std::io::{Read, Write};

type Outcome = Result<(), String>;

fn device(text: &str) -> Result<[u8; 32], String> {
    unhex(text).and_then(|b| b.try_into().ok()).ok_or("64 hexadecimal digits are needed".into())
}

/// Prints the opened answer. Whatever is not sealed for us is an error.
async fn send(address: &str, authorization: Option<String>, body: Option<Vec<u8>>, open: impl Fn(&[u8]) -> Option<Vec<u8>>) -> Outcome {
    let answer = mpx::http::ask(address.to_owned(), authorization, body, 8 << 20).await?;
    let plain = open(&answer.body).ok_or(format!("plain HTTP {}", answer.status))?;
    std::io::stdout().write_all(&plain).map_err(|e| e.to_string())
}

async fn ask(args: &[&str]) -> Outcome {
    const NO_KEY: &str = "this program was built without a client key";
    match args {
        ["key"] => {
            let seed = random::<32>();
            let pair = Ed25519KeyPair::from_seed_unchecked(&seed).map_err(|e| e.to_string())?;
            println!("{} {}", hex(&seed), hex(pair.public_key().as_ref()));
        }
        ["halves"] => {
            let seed = device(std::env::var("MPX_CLIENT_KEY").unwrap_or_default().trim())?;
            let half = random::<32>();
            let other: Vec<u8> = seed.iter().zip(half).map(|(a, b)| a ^ b).collect();
            println!("MPX_CLIENT_KEY_A={} MPX_CLIENT_KEY_B={}", hex(&half), hex(&other));
        }
        ["sub", link, id, more @ ..] => {
            let op = if *more == ["release"] { RELEASE } else { GET };
            let at = if *more == ["late"] { now() - 3600 } else { now() };
            let q = Request::new(device(id)?, &token(link), op, "linux", "test", at).ok_or(NO_KEY)?;
            return send(link, Some(q.header.clone()), None, |a| q.open(a)).await;
        }
        ["header", link, id] => println!("{}", Request::new(device(id)?, &token(link), GET, "linux", "test", now()).ok_or(NO_KEY)?.header),
        ["sync", address] => {
            let mut report = Vec::new();
            std::io::stdin().read_to_end(&mut report).map_err(|e| e.to_string())?;
            let (address, secret) = address.split_once('#').unwrap_or((address, ""));
            let exit = Exit::new(secret);
            let body = exit.seal(&report);
            return send(address, None, Some(body.clone()), |a| exit.open(&body, a)).await;
        }
        _ => return Err("ask key | halves | sub <link> <device> [release|late] | header <link> <device> | sync <address>".into()),
    }
    Ok(())
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(e) = ask(&args.iter().map(String::as_str).collect::<Vec<_>>()).await {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
