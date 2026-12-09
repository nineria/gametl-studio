//! `gametl-engine api`: the engine the window talks to, one JSON message per line on stdin/stdout. Any other first
//! argument is the command line (cli.rs).
mod adapters;
mod api;
mod cli;
mod keystore;
mod library;
mod pictures;
mod play;
mod project;
mod pyjson;
mod pystr;
mod secrets;
mod sessionlog;
mod settings;
mod store;
mod tasks;
mod text;
mod translation;

use serde_json::Value;
use std::io::BufRead;

const USAGE: &str = "usage: gametl-engine api (or gametl-engine help)";

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.first().map(String::as_str) {
        Some("api") => serve(),
        Some(cmd) => cli::main(cmd, &args[1..]),
        None => {
            eprintln!("{USAGE}");
            2
        }
    };
    std::process::ExitCode::from(code as u8)
}

fn serve() -> i32 {
    let hub = tasks::Hub::new();
    sessionlog::start("Desktop window");
    let mut server = api::Server::new(hub.clone());
    let stdin = std::io::stdin();
    let mut r = stdin.lock();
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match r.read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let line = String::from_utf8_lossy(&buf);
        let line = line.trim_end_matches(['\r', '\n']);
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(line) {
            Ok(req) => hub.send(&server.handle(&req)),
            Err(_) => {
                let error = "the request is not JSON";
                sessionlog::write("ERROR", error);
                hub.send_json(&serde_json::json!({"id": null, "error": error}));
            }
        }
    }
    // the window closed: let a running task finish saving, then stop
    hub.finish();
    0
}
