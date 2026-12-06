use pi_bridge::protocol::Result;
use std::{
    env, fs,
    net::IpAddr,
    path::{Path, PathBuf},
    process::{Child, Command},
};

const RECEIVER_URL: &str = "https://github.com/luislobo/pi-keyboard-bridge/releases/download/rust-pi-receiver-preview-1/pi-bridge-pi-armv6";
const RECEIVER_SHA256: &str = "b26b71c36f6bae543743c48a5a7194f7641440de156aea79f08d771fbbd2617f";

#[derive(Clone, Copy, Default)]
pub struct InstallOptions {
    pub headless: bool,
    pub prepare_usb: bool,
}

impl InstallOptions {
    pub fn command(self) -> String {
        let usb = if self.prepare_usb {
            r#"sudo "$work/pi-bridge-pi" enable-usb-device; "#
        } else {
            ""
        };
        let headless = if self.headless { " --headless" } else { "" };
        let script = format!(
            r#"set -eu; case "$(uname -m)" in armv6l|armv7l) ;; *) echo "This download requires 32-bit Raspberry Pi OS."; exit 1;; esac; umask 077; work=$(mktemp -d); trap 'rm -f -- "$work/pi-bridge-pi"; rmdir -- "$work"' EXIT; curl -fsSL --proto =https --proto-redir =https --connect-timeout 10 --retry 2 {RECEIVER_URL} -o "$work/pi-bridge-pi"; printf '%s  %s\n' {RECEIVER_SHA256} "$work/pi-bridge-pi" | sha256sum -c -; chmod 700 "$work/pi-bridge-pi"; {usb}sudo "$work/pi-bridge-pi" install{headless}; printf '\nCopy this setup code into Pi Keyboard Bridge:\n'; sudo /opt/pi-kvm/bin/pi-bridge-pi pair"#
        );
        format!("sh -c {}", shell_quote(&script))
    }
}

pub struct SshDetails<'a> {
    pub host: &'a str,
    pub user: &'a str,
    pub port: &'a str,
    pub key: &'a str,
}

impl SshDetails<'_> {
    pub fn launch(&self, options: InstallOptions) -> Result<String> {
        let (host, mut args) = self.arguments()?;
        let dir = tempfile::Builder::new()
            .prefix("pi-bridge-install-")
            .tempdir()?;
        let script = dir.path().join("pi-command.txt");
        fs::write(&script, options.command())?;
        args.extend([
            "-m".into(),
            script.to_string_lossy().into_owned(),
            "--".into(),
            host.clone(),
        ]);
        let mut terminal = launch_terminal(dir.path(), &args)?;
        // The interactive terminal removes these files after OpenSSH exits.
        let _ = dir.keep();
        std::thread::spawn(move || {
            let _ = terminal.wait();
        });
        Ok(host)
    }

    fn arguments(&self) -> Result<(String, Vec<String>)> {
        let host = self
            .host
            .trim()
            .trim_start_matches('[')
            .trim_end_matches(']');
        let hostname = !host.is_empty()
            && host.len() <= 253
            && host
                .split('.')
                .filter(|label| !label.is_empty())
                .all(|label| {
                    label
                        .as_bytes()
                        .first()
                        .is_some_and(u8::is_ascii_alphanumeric)
                        && label
                            .as_bytes()
                            .last()
                            .is_some_and(u8::is_ascii_alphanumeric)
                        && label
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || c == b'-')
                })
            && !host.starts_with('.')
            && !host.contains("..");
        if !hostname && host.parse::<IpAddr>().is_err() {
            return Err("Enter the Pi's IP address or hostname.".into());
        }
        let user = self.user.trim();
        if user.is_empty()
            || user.len() > 32
            || !user.as_bytes()[0].is_ascii_alphanumeric() && !user.starts_with('_')
            || !user
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
        {
            return Err("Enter the username you use to sign in to the Pi.".into());
        }
        let port = self
            .port
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|port| *port > 0)
            .ok_or("Enter an SSH port between 1 and 65535.")?;
        let mut args = vec![
            "-tt".into(),
            "-p".into(),
            port.to_string(),
            "-l".into(),
            user.into(),
            "-o".into(),
            "StrictHostKeyChecking=ask".into(),
            "-o".into(),
            "BatchMode=no".into(),
            "-o".into(),
            "ForwardAgent=no".into(),
            "-o".into(),
            "ClearAllForwardings=yes".into(),
            "-o".into(),
            "ConnectTimeout=10".into(),
        ];
        let key = self.key.trim().trim_matches('"');
        if !key.is_empty() {
            let path = expand_key(key)?;
            if !path.is_file() {
                return Err("The optional SSH private key file could not be found.".into());
            }
            args.extend([
                "-i".into(),
                path.to_string_lossy().into_owned(),
                "-o".into(),
                "IdentitiesOnly=yes".into(),
            ]);
        }
        Ok((host.into(), args))
    }
}

fn expand_key(value: &str) -> Result<PathBuf> {
    if let Some(relative) = value
        .strip_prefix("~/")
        .or_else(|| value.strip_prefix("~\\"))
    {
        let home = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        return Ok(
            PathBuf::from(env::var_os(home).ok_or("Could not locate your home folder.")?)
                .join(relative),
        );
    }
    Ok(fs::canonicalize(value)
        .map_err(|_| "The optional SSH private key file could not be found.")?)
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

#[cfg(windows)]
fn launch_terminal(dir: &Path, args: &[String]) -> Result<Child> {
    use std::os::windows::process::CommandExt;
    const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
    let quote = |s: &str| format!("'{}'", s.replace('\'', "''"));
    let invocation = args
        .iter()
        .map(|arg| quote(arg))
        .collect::<Vec<_>>()
        .join(" ");
    let file = quote(&dir.join("pi-command.txt").to_string_lossy());
    let directory = quote(&dir.to_string_lossy());
    let command = format!(
        "try {{ & ssh.exe {invocation}; if ($LASTEXITCODE -ne 0) {{ Write-Host 'SSH installation did not finish. Check the message above.' }} }} finally {{ Remove-Item -LiteralPath {file} -ErrorAction SilentlyContinue; Remove-Item -LiteralPath {directory} -ErrorAction SilentlyContinue }}"
    );
    Ok(Command::new("powershell.exe")
        .args(["-NoLogo", "-NoProfile", "-NoExit", "-Command", &command])
        .creation_flags(CREATE_NEW_CONSOLE)
        .spawn()?)
}

#[cfg(unix)]
fn launch_terminal(dir: &Path, args: &[String]) -> Result<Child> {
    use std::os::unix::fs::PermissionsExt;
    let launcher = dir.join("Pi Bridge install.command");
    let remote = dir.join("pi-command.txt");
    let invocation = args
        .iter()
        .map(|arg| shell_quote(arg))
        .collect::<Vec<_>>()
        .join(" ");
    let body = format!(
        "#!/bin/sh\nssh {invocation}\nstatus=$?\nrm -f -- {} {}\nrmdir -- {}\nif [ \"$status\" -ne 0 ]; then printf '\\nSSH installation did not finish. Check the message above.\\n'; fi\nprintf '\\nPress Enter to close this terminal. '\nread -r done\nexit \"$status\"\n",
        shell_quote(&remote.to_string_lossy()),
        shell_quote(&launcher.to_string_lossy()),
        shell_quote(&dir.to_string_lossy()),
    );
    fs::write(&launcher, body)?;
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700))?;

    #[cfg(target_os = "macos")]
    {
        Ok(Command::new("open")
            .args(["-a", "Terminal"])
            .arg(launcher)
            .spawn()?)
    }
    #[cfg(not(target_os = "macos"))]
    {
        for (terminal, flag) in [
            ("x-terminal-emulator", "-e"),
            ("gnome-terminal", "--"),
            ("konsole", "-e"),
            ("xterm", "-e"),
        ] {
            match Command::new(terminal)
                .args([flag, "sh"])
                .arg(&launcher)
                .spawn()
            {
                Ok(child) => return Ok(child),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        Err("No supported terminal found. Copy the command and run it on the Pi.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_checks_binary_before_running_sudo_and_adds_options() {
        let plain = InstallOptions::default().command();
        assert!(plain.contains(RECEIVER_URL));
        assert!(plain.contains(RECEIVER_SHA256));
        assert!(plain.find("sha256sum") < plain.find("sudo"));
        assert!(!plain.contains("--headless"));
        assert!(!plain.contains("enable-usb-device"));
        let options = InstallOptions {
            headless: true,
            prepare_usb: true,
        }
        .command();
        assert!(options.contains("enable-usb-device"));
        assert!(options.contains("install --headless"));
        assert!(options.contains("pi-bridge-pi pair"));
    }

    #[test]
    fn ssh_accepts_normal_connection_details_without_shell_options() -> Result<()> {
        let mut details = SshDetails {
            host: "[fe80::1]",
            user: "pi-user",
            port: "2222",
            key: "",
        };
        let (host, args) = details.arguments()?;
        assert_eq!(host, "fe80::1");
        assert!(args.windows(2).any(|pair| pair == ["-p", "2222"]));
        assert!(args.contains(&"StrictHostKeyChecking=ask".into()));
        details.host = "-oProxyCommand=anything";
        assert!(details.arguments().is_err());
        details.host = "raspberrypi.local";
        details.user = "pi; anything";
        assert!(details.arguments().is_err());
        details.user = "pi";
        details.port = "0";
        assert!(details.arguments().is_err());
        Ok(())
    }
}
