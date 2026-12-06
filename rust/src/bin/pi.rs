#[cfg(target_os = "linux")]
#[path = "receiver/hardware.rs"]
mod hardware;
#[cfg(target_os = "linux")]
#[path = "receiver/server.rs"]
mod server;
#[cfg(target_os = "linux")]
#[path = "receiver/setup.rs"]
mod setup;

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    match setup::run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("The Pi receiver requires Linux and the USB gadget driver.");
    std::process::exit(1);
}
