use pi_bridge::{Config, probe};
use std::{env, error::Error, fs, process::ExitCode};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let usage = "Usage: pi-bridge probe CONFIG [HOST]";
    if args.len() == 1 && (args[0] == "--help" || args[0] == "-h") {
        println!("{usage}");
        return Ok(());
    }
    let [command, path, rest @ ..] = args.as_slice() else {
        return Err(usage.into());
    };
    if command != "probe" || rest.len() > 1 {
        return Err(usage.into());
    }
    let host = rest
        .first()
        .map(|value| value.to_str().ok_or("HOST must be valid UTF-8"))
        .transpose()?;
    let config = Config::from_json(&fs::read(path)?)?;
    let status = probe(&config, host)?;
    println!("{}", serde_json::to_string(&status)?);
    Ok(())
}
