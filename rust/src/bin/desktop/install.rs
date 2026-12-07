use pi_bridge::{
    client::{self, Config},
    protocol::{self, Result, SetupCode, Status},
};
use std::{
    env, fs,
    net::{IpAddr, TcpStream, ToSocketAddrs},
    path::{Path, PathBuf},
    process::{Child, Command},
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::{Duration, Instant},
};

const RECEIVER_URL: &str = "https://github.com/luislobo/pi-keyboard-bridge/releases/download/rust-pi-receiver-preview-2/pi-bridge-pi-armv6";
const RECEIVER_SHA256: &str = "6dd2e37b58a0cf945248692fa05d05f0ad57eb8c94ae44ebd843a6c315672e02";
const RESULT_PREFIX: &str = "PIBRIDGE_INSTALLED ";
const RETRY: Duration = Duration::from_secs(1);
const STABLE_BOOT: Duration = Duration::from_secs(5);

pub enum Update {
    Progress(String),
    Finished(Result<Config>),
}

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
            r#"{}{usb}sudo "$work/pi-bridge-pi" install{headless}; printf '\nCopy this setup code into Pi Keyboard Bridge:\n'; sudo /opt/pi-kvm/bin/pi-bridge-pi pair"#,
            download_script()
        );
        format!("sh -c {}", shell_quote(&script))
    }

    fn automated(self) -> String {
        let setup_usb = if self.prepare_usb {
            r#""$1" enable-usb-device; "#
        } else {
            ""
        };
        let headless = if self.headless { " --headless" } else { "" };
        let root = format!(
            r#"set -eu; {setup_usb}"$1" install{headless}; boot=$(cat /proc/sys/kernel/random/boot_id); code=$(/opt/pi-kvm/bin/pi-bridge-pi pair); systemd-run --on-active=10s --timer-property=AccuracySec=1s /usr/bin/systemctl reboot; printf '\n{RESULT_PREFIX}%s %s\n' "$boot" "$code""#
        );
        let script = format!(
            "{}sudo -p {} sh -c {} pi-bridge-install \"$work/pi-bridge-pi\"",
            download_script(),
            shell_quote("Enter the Pi sudo password, then press Enter.\n"),
            shell_quote(&root),
        );
        format!("sh -c {}", shell_quote(&script))
    }
}

fn download_script() -> String {
    format!(
        r#"set -eu; case "$(uname -m)" in armv6l|armv7l) ;; *) echo "This download requires 32-bit Raspberry Pi OS."; exit 1;; esac; umask 077; work=$(mktemp -d); trap 'rm -f -- "$work/pi-bridge-pi"; rmdir -- "$work"' EXIT; curl -fsSL --proto =https --proto-redir =https --connect-timeout 10 --retry 2 {RECEIVER_URL} -o "$work/pi-bridge-pi"; printf '%s  %s\n' {RECEIVER_SHA256} "$work/pi-bridge-pi" | sha256sum -c -; chmod 700 "$work/pi-bridge-pi"; "#
    )
}

pub struct SshDetails<'a> {
    pub host: &'a str,
    pub user: &'a str,
    pub port: &'a str,
    pub key: &'a str,
}

impl SshDetails<'_> {
    pub fn start(&self, options: InstallOptions) -> Result<Receiver<Update>> {
        let (host, port, args) = self.arguments()?;
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let result = automate(&host, port, args, options, &sender);
            let _ = sender.send(Update::Finished(result));
        });
        Ok(receiver)
    }

    fn arguments(&self) -> Result<(String, u16, Vec<String>)> {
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
        Ok((host.into(), port, args))
    }
}

fn progress(sender: &Sender<Update>, message: String) -> Result<()> {
    sender
        .send(Update::Progress(message))
        .map_err(|_| "Setup was closed")?;
    Ok(())
}

fn automate(
    host: &str,
    port: u16,
    mut args: Vec<String>,
    options: InstallOptions,
    sender: &Sender<Update>,
) -> Result<Config> {
    progress(
        sender,
        format!("Waiting for SSH at {host}. Leave the Pi powered on."),
    )?;
    let host = find_ssh_host(host, port)?;
    let dir = tempfile::Builder::new()
        .prefix("pi-bridge-install-")
        .tempdir()?;
    let script = dir.path().join("pi-command.txt");
    fs::write(&script, options.automated())?;
    args.extend([
        "-m".into(),
        script.to_string_lossy().into_owned(),
        "--".into(),
        host.clone(),
    ]);
    progress(
        sender,
        format!("Found {host}. Follow any sign-in prompts in the terminal."),
    )?;
    let mut terminal = launch_terminal(dir.path(), &args)?;
    thread::spawn(move || {
        let _ = terminal.wait();
    });

    let result = wait_for_install(&dir.path().join("result"))?;
    let (boot_before, code) = parse_install_result(&result)?;
    progress(
        sender,
        "Receiver installed. Waiting for the Pi to reboot and pair.".into(),
    )?;

    // The SSH command schedules a reboot. Try pairing after the shutdown
    // begins to avoid redeeming the one-time code on a closing connection.
    thread::sleep(Duration::from_secs(12));
    let deadline = Instant::now() + Duration::from_secs(220);
    let candidate =
        loop {
            match client::pair(&host, code) {
                Ok(config) => break config,
                Err(_) if Instant::now() < deadline => thread::sleep(RETRY),
                Err(_) => return Err(
                    "The Pi did not return to pair. Check Wi-Fi and use Pair only if it is online."
                        .into(),
                ),
            }
        };
    progress(
        sender,
        "Pi paired. Checking that the receiver is running after reboot.".into(),
    )?;
    let mut stable_since = None;
    loop {
        let status = client::probe(&candidate, None).ok();
        if stable_reboot(&mut stable_since, status, boot_before, Instant::now()) {
            return Ok(candidate);
        }
        if Instant::now() >= deadline {
            return Err("Pairing succeeded, but a Pi reboot could not be verified. Check the Pi before trying again.".into());
        }
        thread::sleep(RETRY);
    }
}

fn find_ssh_host(host: &str, port: u16) -> Result<String> {
    let local = (!host.contains('.') && !host.contains(':')).then(|| format!("{host}.local"));
    let deadline = Instant::now() + Duration::from_secs(150);
    loop {
        for name in local.as_deref().into_iter().chain(std::iter::once(host)) {
            if (name, port).to_socket_addrs().is_ok_and(|mut addresses| {
                addresses.by_ref().take(4).any(|address| {
                    TcpStream::connect_timeout(&address, Duration::from_millis(600)).is_ok()
                })
            }) {
                return Ok(name.to_owned());
            }
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "SSH did not appear at {host}. Check Wi-Fi and SSH, or enter the Pi's IP address."
            )
            .into());
        }
        thread::sleep(RETRY);
    }
}

fn wait_for_install(path: &Path) -> Result<String> {
    let deadline = Instant::now() + Duration::from_secs(600);
    loop {
        match fs::read_to_string(path) {
            Ok(output) => return Ok(output),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        if Instant::now() >= deadline {
            return Err(
                "SSH setup timed out. Check the terminal for the installation result.".into(),
            );
        }
        thread::sleep(Duration::from_millis(250));
    }
}

fn parse_install_result(result: &str) -> Result<(&str, &str)> {
    let payload = result
        .trim()
        .strip_prefix(RESULT_PREFIX)
        .ok_or("SSH installation did not finish. Check the terminal message.")?;
    let (boot, code) = payload
        .split_once(' ')
        .ok_or("Incomplete SSH installation result")?;
    if !protocol::valid_boot_id(boot) {
        return Err("The installer did not return a valid Pi boot ID.".into());
    }
    SetupCode::decode(code)?;
    Ok((boot, code))
}

fn verified_reboot(status: &Status, boot_before: &str) -> bool {
    status.connected
        && status.boot_id.as_deref().is_some_and(|boot| {
            protocol::valid_boot_id(boot) && !boot.eq_ignore_ascii_case(boot_before)
        })
}

fn stable_reboot(
    stable_since: &mut Option<(String, Instant)>,
    status: Option<Status>,
    boot_before: &str,
    now: Instant,
) -> bool {
    let Some(boot) = status
        .filter(|status| verified_reboot(status, boot_before))
        .and_then(|status| status.boot_id)
    else {
        *stable_since = None;
        return false;
    };
    if let Some((current, since)) = stable_since
        && *current == boot
    {
        return now.duration_since(*since) >= STABLE_BOOT;
    }
    *stable_since = Some((boot, now));
    false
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
    let pending = quote(&dir.join("result.pending").to_string_lossy());
    let result = quote(&dir.join("result").to_string_lossy());
    let command = format!(
        r#"& ssh.exe {invocation} | ForEach-Object {{
            $line = $_.Trim()
            if ($line.StartsWith('{RESULT_PREFIX}')) {{
                [IO.File]::WriteAllText({pending}, $line)
                [IO.File]::Move({pending}, {result})
            }} else {{
                Write-Host $_
            }}
        }}
        if (!(Test-Path -LiteralPath {result})) {{
            [IO.File]::WriteAllText({pending}, 'failed')
            [IO.File]::Move({pending}, {result})
            Read-Host 'SSH installation did not finish. Check the message above and press Enter'
        }}"#
    );
    Ok(Command::new("powershell.exe")
        .args(["-NoLogo", "-NoProfile", "-Command", &command])
        .creation_flags(CREATE_NEW_CONSOLE)
        .spawn()?)
}

#[cfg(unix)]
fn launch_terminal(dir: &Path, args: &[String]) -> Result<Child> {
    use std::os::unix::fs::PermissionsExt;
    let launcher = dir.join("Pi Bridge install.command");
    let pending = shell_quote(&dir.join("result.pending").to_string_lossy());
    let result = shell_quote(&dir.join("result").to_string_lossy());
    let invocation = args
        .iter()
        .map(|arg| shell_quote(arg))
        .collect::<Vec<_>>()
        .join(" ");
    let body = format!(
        r#"#!/bin/sh
ssh {invocation} | while IFS= read -r line || [ -n "$line" ]; do
    case "$line" in
        "{RESULT_PREFIX}"*) printf '%s\n' "$line" > {pending}; mv -- {pending} {result};;
        *) printf '%s\n' "$line";;
    esac
done
if [ ! -f {result} ]; then
    printf '%s\n' failed > {pending}; mv -- {pending} {result}
    printf '\nSSH installation did not finish. Check the message above, then press Enter. '
    read -r done
fi
"#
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
        let (host, port, args) = details.arguments()?;
        assert_eq!(host, "fe80::1");
        assert_eq!(port, 2222);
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

    #[test]
    fn install_result_requires_valid_boot_id_and_one_time_code() -> Result<()> {
        let boot = "a12e5d3b-f151-45a3-b171-1209c2082d42";
        let code = SetupCode {
            fingerprint: [0; 32],
            secret: [0; 24],
            port: 24850,
        }
        .encode();
        let result = format!("{RESULT_PREFIX}{boot} {code}\r\n");
        assert_eq!(parse_install_result(&result)?, (boot, code.as_str()));
        assert!(parse_install_result("failed").is_err());
        assert!(parse_install_result(&format!("{RESULT_PREFIX}wrong {code}")).is_err());
        assert!(parse_install_result(&format!("{RESULT_PREFIX}{boot} partial")).is_err());
        Ok(())
    }

    #[test]
    fn verifies_new_boot_even_without_a_usb_host() {
        let boot = "a12e5d3b-f151-45a3-b171-1209c2082d42";
        let mut status = Status {
            target: protocol::Target::Local,
            ready: false,
            connected: true,
            fault: String::new(),
            boot_id: Some(boot.into()),
        };
        assert!(!verified_reboot(&status, boot));
        status.boot_id = None;
        assert!(!verified_reboot(&status, boot));
        status.boot_id = Some("40ad6f21-f151-45a3-b171-1209c2082d42".into());
        assert!(verified_reboot(&status, boot));
        status.connected = false;
        assert!(!verified_reboot(&status, boot));
    }

    #[test]
    fn temporary_post_boot_connection_does_not_verify_setup() {
        let old = "a12e5d3b-f151-45a3-b171-1209c2082d42";
        let status = Status {
            target: protocol::Target::Local,
            ready: false,
            connected: true,
            fault: String::new(),
            boot_id: Some("40ad6f21-f151-45a3-b171-62213154af44".into()),
        };
        let mut seen = None;
        let first = Instant::now();
        assert!(!stable_reboot(&mut seen, Some(status.clone()), old, first));
        assert!(!stable_reboot(&mut seen, None, old, first + RETRY));
        let recovered = first + STABLE_BOOT;
        assert!(!stable_reboot(
            &mut seen,
            Some(status.clone()),
            old,
            recovered
        ));
        assert!(stable_reboot(
            &mut seen,
            Some(status),
            old,
            recovered + STABLE_BOOT
        ));
    }
}
