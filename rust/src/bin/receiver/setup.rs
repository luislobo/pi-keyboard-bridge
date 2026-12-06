use crate::server;
use pi_bridge::protocol::{self, Result, SetupCode};
use rustls::{
    ServerConfig,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

const CONFIG: &str = "/etc/pi-kvm/config.json";
const INSTALL: &str = "/opt/pi-kvm/bin/pi-bridge-pi";
const GRANT_TTL: Duration = Duration::from_secs(300);
const KEYBOARD: &str = "05010906a101050719e029e71500250175019508810295017508810195057501050819012905910295017503910195067508150025650507190029658100c0";
const MOUSE: &str = "05010902a1010901a1000509190129051500250195057501810295017503810105010930093116008026ff7f75109502810609381581257f750895018106050c0a38021581257f750895018106c0c0";

#[derive(Deserialize, Serialize)]
pub struct ReceiverConfig {
    pub token: String,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default = "default_bind")]
    pub bind: String,
    #[serde(default = "enabled")]
    pub discovery: bool,
    cert: PathBuf,
    key: PathBuf,
}

fn default_bind() -> String {
    "0.0.0.0".into()
}
fn default_port() -> u16 {
    protocol::PORT
}
fn enabled() -> bool {
    true
}

impl ReceiverConfig {
    pub(super) fn load(path: &Path) -> Result<Self> {
        let config: Self =
            serde_json::from_slice(&fs::read(path)?).map_err(|_| "Invalid Pi receiver config")?;
        if config.port == 0 || config.token.trim().is_empty() {
            return Err("Pi config requires a nonzero port and pairing token".into());
        }
        Ok(config)
    }
    pub fn tls(&self) -> Result<ServerConfig> {
        let certs = CertificateDer::pem_file_iter(&self.cert)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let key = PrivateKeyDer::from_pem_file(&self.key)?;
        Ok(ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(certs, key)?)
    }
}

pub fn run() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let Some(action) = args.next() else {
        return usage();
    };
    let mut config = PathBuf::from(CONFIG);
    let mut headless = false;
    while let Some(option) = args.next() {
        if option == "--config" {
            config = args.next().ok_or("--config needs a file path")?.into();
        } else if option == "--headless" {
            headless = true;
        } else {
            return usage();
        }
    }
    if action == "serve" {
        server::serve(config.clone(), ReceiverConfig::load(&config)?, headless)
    } else if action == "pair" {
        println!("{}", issue_code(&config, &ReceiverConfig::load(&config)?)?);
        Ok(())
    } else if action == "gadget" {
        gadget()
    } else if action == "enable-usb-device" {
        enable_usb_device()
    } else if action == "init" {
        initialize(&config)
    } else if action == "install" && config == Path::new(CONFIG) {
        install(headless)
    } else {
        usage()
    }
}

fn usage() -> Result<()> {
    Err("Usage: pi-bridge-pi serve|pair|init [--config FILE] [--headless]  |  gadget  |  enable-usb-device  |  install [--headless]".into())
}

fn directory(config: &Path) -> &Path {
    config
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

fn private_directory(path: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
}

fn new_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut temp = tempfile::NamedTempFile::new_in(directory(path))?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(path)?;
    Ok(())
}

pub(super) fn initialize(config: &Path) -> Result<()> {
    if config.exists() {
        return Ok(());
    }
    let root = directory(config);
    private_directory(root)?;
    let cert = root.join("server.crt");
    let key = root.join("server.key");
    match (cert.try_exists()?, key.try_exists()?) {
        (false, false) => {
            let identity = rcgen::generate_simple_self_signed(vec!["pi-keyboard-bridge".into()])?;
            new_file(&key, identity.signing_key.serialize_pem().as_bytes())?;
            new_file(&cert, identity.cert.pem().as_bytes())?;
        }
        (true, true) => {}
        _ => return Err("Incomplete Pi TLS identity. Restore the existing certificate and key before continuing".into()),
    }
    let config_contents = ReceiverConfig {
        token: hex::encode(protocol::random::<32>()?),
        port: protocol::PORT,
        bind: default_bind(),
        discovery: true,
        cert,
        key,
    };
    config_contents.tls()?;
    new_file(config, &serde_json::to_vec_pretty(&config_contents)?)
}

fn grant_path(config: &Path, secret: &[u8; 24]) -> PathBuf {
    directory(config)
        .join("pairing")
        .join(format!("{}.grant", hex::encode(Sha256::digest(secret))))
}

pub(super) fn issue_code(config: &Path, receiver: &ReceiverConfig) -> Result<String> {
    let cert = CertificateDer::from_pem_file(&receiver.cert)?;
    let code = SetupCode {
        fingerprint: Sha256::digest(cert.as_ref()).into(),
        secret: protocol::random()?,
        port: receiver.port,
    };
    let grant = grant_path(config, &code.secret);
    let folder = directory(&grant);
    private_directory(folder)?;
    for file in fs::read_dir(folder)?.flatten() {
        if file.path().extension().is_some_and(|ext| ext == "grant")
            && file
                .metadata()
                .and_then(|metadata| metadata.modified())
                .is_ok_and(|modified| modified.elapsed().is_ok_and(|age| age >= GRANT_TTL))
        {
            let _ = fs::remove_file(file.path());
        }
    }
    new_file(&grant, b"")?;
    Ok(code.encode())
}

pub fn consume_code(config: &Path, secret: &str) -> bool {
    let mut bytes = [0; 24];
    if hex::decode_to_slice(secret, &mut bytes).is_err() {
        return false;
    }
    let grant = grant_path(config, &bytes);
    let Ok(modified) = fs::metadata(&grant).and_then(|metadata| metadata.modified()) else {
        return false;
    };
    // Only one concurrent redemption can unlink the grant successfully.
    fs::remove_file(grant).is_ok() && modified.elapsed().is_ok_and(|age| age < GRANT_TTL)
}

fn checked(command: &str, args: &[&str]) -> Result<()> {
    let status = Command::new(command).args(args).status()?;
    if !status.success() {
        return Err(format!("{command} failed with {status}").into());
    }
    Ok(())
}

fn replace_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let permissions = fs::metadata(path)?.permissions();
    let mut temp = tempfile::NamedTempFile::new_in(directory(path))?;
    temp.write_all(bytes)?;
    temp.as_file().set_permissions(permissions)?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}

fn enable_usb_device() -> Result<()> {
    if unsafe { libc::geteuid() } != 0 {
        return Err("Run enable-usb-device as root on the Pi".into());
    }
    let wireless = Command::new("ip")
        .args(["-4", "-o", "addr", "show", "dev", "wlan0"])
        .output()?;
    if !wireless.status.success()
        || !String::from_utf8_lossy(&wireless.stdout)
            .split_whitespace()
            .any(|field| field == "inet")
    {
        return Err("wlan0 has no IPv4 address. Confirm Wi-Fi SSH access first".into());
    }
    for usb in fs::read_dir("/sys/bus/usb/devices")?.flatten() {
        let vendor = fs::read_to_string(usb.path().join("idVendor")).unwrap_or_default();
        let product = fs::read_to_string(usb.path().join("idProduct")).unwrap_or_default();
        if matches!(
            (vendor.trim(), product.trim()),
            ("1a40", "0101") | ("0bda", "8152")
        ) {
            return Err(
                "Unplug the USB hub or Ethernet adapter from the Pi data port first".into(),
            );
        }
    }
    let boot = ["/boot/firmware/config.txt", "/boot/config.txt"]
        .into_iter()
        .map(Path::new)
        .find(|path| path.is_file())
        .ok_or("Could not locate the Pi boot configuration")?;
    let modules = Path::new("/etc/modules");
    let boot_text = fs::read_to_string(boot)?;
    let module_text = fs::read_to_string(modules)?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis();
    let backup = PathBuf::from(format!("/var/backups/pi-kvm/usb-device-{stamp}"));
    private_directory(&backup)?;
    fs::copy(boot, backup.join("config.txt"))?;
    fs::copy(modules, backup.join("modules"))?;
    if !boot_text
        .lines()
        .any(|line| line.trim() == "dtoverlay=dwc2,dr_mode=peripheral")
    {
        replace_file(
            boot,
            format!("{boot_text}\n[all]\ndtoverlay=dwc2,dr_mode=peripheral\n").as_bytes(),
        )?;
    }
    if !module_text
        .lines()
        .any(|line| line.trim() == "libcomposite")
    {
        replace_file(modules, format!("{module_text}\nlibcomposite\n").as_bytes())?;
    }
    println!(
        "USB device mode prepared. Reboot to apply it. Backups: {}",
        backup.display()
    );
    Ok(())
}

fn gadget() -> Result<()> {
    let Some(controller) = fs::read_dir("/sys/class/udc")?.next().transpose()? else {
        println!("USB device controller unavailable. Enable USB peripheral mode first.");
        return Ok(());
    };
    checked("modprobe", &["libcomposite"])?;
    let configfs = Path::new("/sys/kernel/config");
    if !fs::read_to_string("/proc/self/mountinfo")?
        .lines()
        .any(|line| {
            line.split_whitespace().nth(4) == Some("/sys/kernel/config")
                && line.contains(" - configfs ")
        })
    {
        checked("mount", &["-t", "configfs", "none", "/sys/kernel/config"])?;
    }
    let root = configfs.join("usb_gadget/pi-kvm");
    if root.exists() && !fs::read_to_string(root.join("UDC"))?.trim().is_empty() {
        return Ok(());
    }
    fs::create_dir_all(root.join("strings/0x409"))?;
    let cpuinfo = fs::read_to_string("/proc/cpuinfo")?;
    let serial = cpuinfo
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find_map(|(label, value)| (label.trim() == "Serial").then(|| value.trim()))
        .unwrap_or("pizero-kvm");
    fs::create_dir_all(root.join("configs/c.1/strings/0x409"))?;
    for (name, value) in [
        ("idVendor", "0x1d6b"),
        ("idProduct", "0x0104"),
        ("bcdDevice", "0x0100"),
        ("bcdUSB", "0x0200"),
        ("strings/0x409/serialnumber", serial),
        ("strings/0x409/manufacturer", "Personal Pi Bridge"),
        ("strings/0x409/product", "Pi Keyboard and Mouse Bridge"),
        (
            "configs/c.1/strings/0x409/configuration",
            "Keyboard + Mouse",
        ),
        ("configs/c.1/MaxPower", "500"),
        ("configs/c.1/bmAttributes", "0x80"),
    ] {
        fs::write(root.join(name), value)?;
    }
    for (name, protocol, subclass, length, descriptor) in [
        ("hid.keyboard", "1", "1", "8", KEYBOARD),
        ("hid.mouse", "0", "0", "7", MOUSE),
    ] {
        let function = root.join("functions").join(name);
        fs::create_dir_all(&function)?;
        fs::write(function.join("protocol"), protocol)?;
        fs::write(function.join("subclass"), subclass)?;
        fs::write(function.join("report_length"), length)?;
        fs::write(function.join("report_desc"), hex::decode(descriptor)?)?;
        let link = root.join("configs/c.1").join(name);
        if !link.is_symlink() {
            symlink(&function, &link)?;
        }
    }
    fs::write(root.join("UDC"), controller.file_name().as_encoded_bytes())?;
    Ok(())
}

fn install(headless: bool) -> Result<()> {
    if unsafe { libc::geteuid() } != 0 {
        return Err("Run install as root on the Pi".into());
    }
    initialize(Path::new(CONFIG))?;
    ReceiverConfig::load(Path::new(CONFIG))?.tls()?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis();
    let backup = PathBuf::from(format!("/var/backups/pi-kvm/rust-{stamp}"));
    private_directory(&backup)?;
    let gadget_unit = Path::new("/etc/systemd/system/pi-kvm-gadget.service");
    let bridge_unit = Path::new("/etc/systemd/system/pi-kvm.service");
    let binary = Path::new(INSTALL);
    for path in [gadget_unit, bridge_unit, binary] {
        if path.exists() {
            fs::copy(path, backup.join(path.file_name().unwrap()))?;
        }
    }
    println!("Previous Pi Bridge files saved in {}", backup.display());
    fs::create_dir_all(directory(binary))?;
    let mut staged = tempfile::NamedTempFile::new_in(directory(binary))?;
    io::copy(&mut fs::File::open(env::current_exe()?)?, &mut staged)?;
    staged
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o755))?;
    staged.as_file().sync_all()?;
    staged.persist(binary)?;
    private_directory(Path::new("/etc/pi-kvm/pairing"))?;
    fs::write(
        gadget_unit,
        format!(
            "[Unit]\nDescription=Pi USB HID gadget\nAfter=systemd-modules-load.service\nBefore=pi-kvm.service\n\
         [Service]\nType=oneshot\nExecStart={INSTALL} gadget\nRemainAfterExit=yes\n\
         [Install]\nWantedBy=multi-user.target\n"
        ),
    )?;
    let mode = if headless { " --headless" } else { "" };
    fs::write(
        bridge_unit,
        format!(
            "[Unit]\nDescription=Pi Keyboard Bridge receiver\nWants=network-online.target pi-kvm-gadget.service\nAfter=network-online.target pi-kvm-gadget.service rc-local.service\n\
         [Service]\nExecStart={INSTALL} serve{mode}\nRestart=on-failure\nRestartSec=3\nTimeoutStopSec=5\nUMask=0077\n\
         NoNewPrivileges=yes\nProtectHome=yes\nProtectSystem=full\nReadWritePaths=/etc/pi-kvm/pairing\n\
         [Install]\nWantedBy=multi-user.target\n"
        ),
    )?;
    checked("systemctl", &["daemon-reload"])?;
    checked(
        "systemctl",
        &["enable", "pi-kvm-gadget.service", "pi-kvm.service"],
    )?;
    checked(
        "systemctl",
        &["restart", "pi-kvm-gadget.service", "pi-kvm.service"],
    )?;
    println!("To issue a setup code, run sudo {INSTALL} pair");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn receiver_identity_and_single_use_pairing() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("config.json");
        initialize(&path)?;
        let config = ReceiverConfig::load(&path)?;
        config.tls()?;
        let setup = SetupCode::decode(&issue_code(&path, &config)?)?;
        let secret = hex::encode(setup.secret);
        assert!(consume_code(&path, &secret));
        assert!(!consume_code(&path, &secret));
        initialize(&path)?;
        assert_eq!(ReceiverConfig::load(&path)?.token, config.token);
        Ok(())
    }
}
