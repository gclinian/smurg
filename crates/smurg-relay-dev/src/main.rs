//! `smurg-relay-dev`: runs the native dev relay in the foreground.

use smurg_proto::ids::UserId;
use smurg_relay_core::plan::plan_id;
use smurg_relay_dev::{DevRelayConfig, generate_signing_key, jwks_json, parse_signing_key, spawn};
use std::net::IpAddr;
use std::process::ExitCode;

const USAGE: &str =
    "usage: smurg-relay-dev [--port <n>] [--host <ip>] [--issuer <url>] [--web-origin <url>] [--no-dev-login]
                       [--print-keys] [--plan-id]

  --port <n>        port to listen on (default 8787; 0 picks a free one)
  --host <ip>       address to bind (default 127.0.0.1)
  --issuer <url>    the relay's public origin (default http://<host>:<port>)
  --web-origin <u>  an origin of the web app (its pages may use a browser's login here)
  --no-dev-login    turn the dev login (POST /api/dev/login) off
  --print-keys      print a new signing key (hex, for SMURG_RELAY_SIGNING_KEY or the Worker's
                    RELAY_SIGNING_KEY secret) and its JWKS, then exit
  --plan-id         read an account's id from the input and print its hash for the Worker's
                    PLAN_FREE_ACCOUNTS secret, then exit

The signing key comes from SMURG_RELAY_SIGNING_KEY (64 hex characters) when set, otherwise a new key
is made at every start (tokens of an earlier run are then invalid).";

fn main() -> ExitCode {
    let mut config = DevRelayConfig {
        port: 8787,
        ..DevRelayConfig::default()
    };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut value = |name: &str| args.next().ok_or_else(|| format!("{name} needs a value"));
        let r: Result<(), String> = match a.as_str() {
            "--port" => value("--port").and_then(|v| {
                config.port = v.parse().map_err(|_| "bad --port".to_string())?;
                Ok(())
            }),
            "--host" => value("--host").and_then(|v| {
                config.host = v.parse::<IpAddr>().map_err(|_| "bad --host".to_string())?;
                Ok(())
            }),
            "--issuer" => value("--issuer").map(|v| config.issuer = Some(v)),
            "--web-origin" => value("--web-origin").map(|v| {
                config
                    .web_origins
                    .extend(smurg_relay_core::RelayConfig::parse_web_origins(&v));
            }),
            "--no-dev-login" => {
                config.dev_login = false;
                Ok(())
            }
            "--print-keys" => {
                return match generate_signing_key() {
                    Ok(k) => {
                        println!("signing key (secret, 64 hex): {}", hex_of(&k));
                        println!("{}", jwks_json(&k));
                        ExitCode::SUCCESS
                    }
                    Err(e) => {
                        eprintln!("error: random: {e}");
                        ExitCode::FAILURE
                    }
                };
            }
            // From the input, not as an argument: an account's id is not for the shell's history.
            "--plan-id" => {
                let mut id = String::new();
                let read = std::io::stdin().read_line(&mut id);
                return match read.ok().and_then(|_| UserId::new(id.trim()).ok()) {
                    Some(user) => {
                        println!("{}", plan_id(&user));
                        ExitCode::SUCCESS
                    }
                    None => {
                        eprintln!("error: usage: write the account's id to the input");
                        ExitCode::from(2)
                    }
                };
            }
            "-h" | "--help" => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            other => Err(format!("unknown argument {other}")),
        };
        if let Err(e) = r {
            eprintln!("error: usage: {e}\n{USAGE}");
            return ExitCode::from(2);
        }
    }
    if let Ok(k) = std::env::var("SMURG_RELAY_SIGNING_KEY") {
        match parse_signing_key(&k) {
            Some(k) => config.signing_key = Some(k),
            None => {
                eprintln!("error: SMURG_RELAY_SIGNING_KEY is not 64 hex characters");
                return ExitCode::from(2);
            }
        }
    }
    let rt = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("error: runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    rt.block_on(async move {
        let dev = config.dev_login;
        let handle = match spawn(config).await {
            Ok(h) => h,
            Err(e) => {
                eprintln!("error: cannot listen: {e}");
                return ExitCode::FAILURE;
            }
        };
        println!(
            "smurg-relay-dev listening on {} (dev login {})",
            handle.url,
            if dev { "on" } else { "off" }
        );
        let _ = tokio::signal::ctrl_c().await;
        println!("shutting down");
        handle.shutdown().await;
        ExitCode::SUCCESS
    })
}

fn hex_of(k: &smurg_proto::SigningKey) -> String {
    hex::encode(k.to_bytes())
}
