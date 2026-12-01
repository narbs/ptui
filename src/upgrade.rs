//! `ptui upgrade` (alias `self-update`): update ptui to the latest release
//! using the method it was installed with.
//!
//! - Homebrew -> brew upgrade narbs/tap/narbs-ptui
//! - Cargo    -> cargo install ptui --locked --force
//! - Script   -> download the release archive for this build's platform,
//!   verify its SHA256 against checksums.sha256, and replace the running
//!   binary. This covers AUR, manual downloads and anything else.
//!
//! The HTTP layer is blocking (ureq), so this fits ptui's synchronous main
//! loop without pulling in an async runtime.

use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::update_check::{self, REPO, Version, current_version, is_newer};

const BREW_FORMULA: &str = "narbs/tap/narbs-ptui";
const CRATE_NAME: &str = "ptui";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Brew,
    Cargo,
    Script,
}

impl Method {
    fn label(self) -> &'static str {
        match self {
            Method::Brew => "Homebrew",
            Method::Cargo => "cargo",
            Method::Script => "direct download",
        }
    }
}

#[derive(Debug, Default)]
pub struct UpgradeArgs {
    pub check: bool,
    pub yes: bool,
    pub force: bool,
    pub method: Option<Method>,
    pub to: Option<String>,
    pub timeout: u64,
}

pub fn build_command() -> clap::Command {
    use clap::{Arg, ArgAction, ArgGroup};
    clap::Command::new("upgrade")
        .visible_alias("self-update")
        .about("Update ptui to the latest release")
        .long_about(
            "Update ptui to the latest release, using the method it was installed with \
             (Homebrew, cargo, or a direct download). Detects the install method from the \
             running binary's own path; override it with --brew/--cargo/--script.",
        )
        .arg(
            Arg::new("check")
                .long("check")
                .action(ArgAction::SetTrue)
                .help("Only check whether a newer version exists; exit 1 if one does"),
        )
        .arg(
            Arg::new("yes")
                .long("yes")
                .short('y')
                .action(ArgAction::SetTrue)
                .help("Do not prompt for confirmation"),
        )
        .arg(
            Arg::new("force")
                .long("force")
                .action(ArgAction::SetTrue)
                .help("Reinstall even if already up to date"),
        )
        .arg(
            Arg::new("to")
                .long("to")
                .value_name("VERSION")
                .help("Install a specific version instead of the latest"),
        )
        .arg(
            Arg::new("brew")
                .long("brew")
                .action(ArgAction::SetTrue)
                .help("Force the Homebrew upgrade method"),
        )
        .arg(
            Arg::new("cargo")
                .long("cargo")
                .action(ArgAction::SetTrue)
                .help("Force the cargo install method"),
        )
        .arg(
            Arg::new("script")
                .long("script")
                .action(ArgAction::SetTrue)
                .help("Force the direct-download method"),
        )
        .group(ArgGroup::new("method").args(["brew", "cargo", "script"]))
        .arg(
            Arg::new("timeout")
                .long("timeout")
                .value_name("SECONDS")
                .value_parser(clap::value_parser!(u64))
                .help("Network timeout in seconds (default 30)"),
        )
}

pub fn from_arg_matches(m: &clap::ArgMatches) -> UpgradeArgs {
    let method = if m.get_flag("brew") {
        Some(Method::Brew)
    } else if m.get_flag("cargo") {
        Some(Method::Cargo)
    } else if m.get_flag("script") {
        Some(Method::Script)
    } else {
        None
    };
    UpgradeArgs {
        check: m.get_flag("check"),
        yes: m.get_flag("yes"),
        force: m.get_flag("force"),
        method,
        to: m
            .get_one::<String>("to")
            .map(|v| v.trim_start_matches('v').to_string()),
        timeout: m.get_one::<u64>("timeout").copied().unwrap_or(30),
    }
}

/// Entry point for the `upgrade` subcommand.
pub fn run(args: UpgradeArgs) -> Result<(), String> {
    let current = current_version();

    let exe = std::env::current_exe().map_err(|e| format!("cannot locate the running ptui binary: {e}"))?;
    let exe = exe.canonicalize().unwrap_or(exe);
    let detected = detect_method(&exe, &cargo_bin_dir());
    let method = args.method.unwrap_or(detected);

    if let Some(to) = &args.to {
        if Version::parse(to).is_none() {
            return Err(format!("not a valid version: {to}"));
        }
        if method == Method::Brew {
            return Err("--to is not supported with Homebrew; brew always installs the latest".into());
        }
    }

    // Always ask GitHub (not the 24h cache): the user asked explicitly.
    let latest = if args.to.is_some() && !args.check {
        update_check::fetch_latest(Duration::from_secs(args.timeout)).ok()
    } else {
        Some(update_check::fetch_latest(Duration::from_secs(args.timeout))?)
    };
    let target = args
        .to
        .clone()
        .or_else(|| latest.clone())
        .ok_or("could not determine a target version")?;
    let update_available = latest.as_deref().is_some_and(|l| is_newer(l, current));
    let differs = target != current;

    if args.check {
        if update_available {
            println!("A new version of ptui is available: {target} (you have {current})");
            std::process::exit(1);
        } else {
            println!("ptui {current} is up to date");
        }
        return Ok(());
    }

    let wanted = (args.to.is_some() && differs) || is_newer(&target, current);
    if !wanted && !args.force {
        println!("ptui {current} is already up to date");
        if is_newer(current, &target) {
            println!("(you are ahead of the latest release {target})");
        }
        return Ok(());
    }

    // -- Plan --
    let action = match method {
        Method::Brew => format!("brew upgrade {BREW_FORMULA}"),
        Method::Cargo => cargo_args(args.to.as_deref()).join(" "),
        Method::Script => format!(
            "download {} and replace {}",
            asset_name(&target),
            exe.display()
        ),
    };
    let confirm_prompt = if is_newer(current, &target) {
        "Downgrade ptui?"
    } else if differs {
        "Upgrade ptui?"
    } else {
        "Reinstall ptui?"
    };

    println!("ptui {current} -> {target}");
    println!("Installed via {} ({})", detected.label(), exe.display());
    if method != detected {
        eprintln!(
            "warning: detected install method is {}, but using {}",
            detected.label(),
            method.label()
        );
    }
    println!("Will run: {action}");

    if !args.yes {
        if !std::io::stdin().is_terminal() {
            return Err("not a terminal; re-run with --yes to proceed non-interactively".into());
        }
        if !confirm(confirm_prompt)? {
            println!("Cancelled.");
            return Ok(());
        }
    }

    // -- Execute --
    match method {
        Method::Brew => run_tool("brew", &["upgrade", BREW_FORMULA])?,
        Method::Cargo => {
            let a = cargo_args(args.to.as_deref());
            let a: Vec<&str> = a.iter().map(String::as_str).collect();
            run_tool("cargo", &a)?;
        }
        Method::Script => script_upgrade(&exe, &target, args.timeout)?,
    }

    println!("Installed ptui {target}");
    Ok(())
}

/// Simple y/N prompt on stdin.
fn confirm(prompt: &str) -> Result<bool, String> {
    print!("{prompt} [Y/n] ");
    std::io::stdout().flush().ok();
    let mut line = String::new();
    std::io::stdin()
        .read_line(&mut line)
        .map_err(|e| format!("reading confirmation: {e}"))?;
    let a = line.trim().to_lowercase();
    Ok(a.is_empty() || a == "y" || a == "yes")
}

// -- Detection ----------------------------------------------------------------

fn cargo_bin_dir() -> Option<PathBuf> {
    let home = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(".cargo")))?;
    let bin = home.join("bin");
    Some(bin.canonicalize().unwrap_or(bin))
}

/// Infer how the binary at exe (already canonicalised) was installed.
pub fn detect_method(exe: &Path, cargo_bin: &Option<PathBuf>) -> Method {
    let s = exe.to_string_lossy().replace('\\', "/");
    if ["/Cellar/", "/opt/homebrew/", "/linuxbrew/", "/.linuxbrew/"]
        .iter()
        .any(|m| s.contains(m))
    {
        return Method::Brew;
    }
    if let Some(bin) = cargo_bin
        && exe.parent() == Some(bin.as_path())
    {
        return Method::Cargo;
    }
    Method::Script
}

// -- Brew / cargo -------------------------------------------------------------

fn cargo_args(to: Option<&str>) -> Vec<String> {
    let mut a = vec![
        "install".to_string(),
        CRATE_NAME.to_string(),
        "--locked".to_string(),
        "--force".to_string(),
    ];
    if let Some(v) = to {
        a.push("--version".into());
        a.push(v.into());
    }
    a
}

/// Run an external tool, streaming its output.
fn run_tool(program: &str, args: &[&str]) -> Result<(), String> {
    let status = Command::new(program).args(args).status().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            format!("{program} is not installed or not on PATH")
        } else {
            format!("failed to run {program}: {e}")
        }
    })?;
    if !status.success() {
        return Err(format!("{program} {} failed ({status})", args.join(" ")));
    }
    Ok(())
}

// -- Script (direct download) -------------------------------------------------

/// Release asset name, matching release.sh / release-mac.sh.
/// Linux:  ptui-<version>-x86_64.tar.gz
/// macOS:  ptui-<version>-mac-<arch>.tar.gz
pub fn asset_name(version: &str) -> String {
    if cfg!(target_os = "macos") {
        let arch = std::env::consts::ARCH; // "x86_64" or "aarch64"
        format!("ptui-{version}-mac-{arch}.tar.gz")
    } else {
        format!("ptui-{version}-x86_64.tar.gz")
    }
}

fn binary_name() -> &'static str {
    "ptui"
}

/// Find the SHA256 for asset in a checksums.sha256 file.
pub fn find_checksum<'a>(checksums: &'a str, asset: &str) -> Option<&'a str> {
    checksums.lines().find_map(|line| {
        let mut parts = line.split_whitespace();
        let sum = parts.next()?;
        let name = parts.next()?.trim_start_matches('*');
        (name == asset).then_some(sum)
    })
}

fn script_upgrade(exe: &Path, version: &str, timeout: u64) -> Result<(), String> {
    let dir = exe
        .parent()
        .ok_or("the running binary has no parent directory")?;
    ensure_writable(dir, exe)?;

    let asset = asset_name(version);
    let base = format!("https://github.com/{REPO}/releases/download/v{version}");
    let timeout = Duration::from_secs(timeout.max(120));

    eprintln!("Downloading {asset}...");
    let checksums = http_get_string(&format!("{base}/checksums.sha256"), timeout)
        .map_err(|e| format!("downloading checksums.sha256: {e}"))?;
    let archive = http_get_bytes(&format!("{base}/{asset}"), timeout).map_err(|e| {
        format!(
            "downloading {asset}: {e} (there may be no release asset for this platform in v{version})"
        )
    })?;

    let expected = find_checksum(&checksums, &asset)
        .ok_or_else(|| format!("{asset} is not listed in checksums.sha256"))?;
    let actual = format!("{:x}", Sha256::digest(&archive));
    if !expected.eq_ignore_ascii_case(&actual) {
        return Err(format!(
            "checksum mismatch for {asset}: expected {expected}, got {actual}"
        ));
    }

    let tmp = tempfile::tempdir().map_err(|e| format!("creating temp dir: {e}"))?;
    let archive_path = tmp.path().join(&asset);
    std::fs::write(&archive_path, &archive).map_err(|e| format!("writing archive: {e}"))?;
    extract(&archive_path, tmp.path())?;
    let new_bin = tmp.path().join(binary_name());
    if !new_bin.is_file() {
        return Err(format!("{asset} does not contain a {} binary", binary_name()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&new_bin, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("setting permissions: {e}"))?;
    }

    replace_binary(exe, &new_bin)?;
    Ok(())
}

/// Replace the running binary. Move the old one aside first (an executable can
/// be renamed while running on both Unix and Windows), then move the new one
/// into place; restore the old one if that fails.
fn replace_binary(exe: &Path, new_bin: &Path) -> Result<(), String> {
    let aside = exe.with_extension("old");
    let _ = std::fs::remove_file(&aside);
    std::fs::rename(exe, &aside).map_err(|e| format!("moving the old binary aside: {e}"))?;
    match std::fs::rename(new_bin, exe).or_else(|_| std::fs::copy(new_bin, exe).map(|_| ())) {
        Ok(()) => {
            let _ = std::fs::remove_file(&aside);
            Ok(())
        }
        Err(e) => {
            let _ = std::fs::rename(&aside, exe);
            Err(format!("installing the new binary: {e}"))
        }
    }
}

/// Extract with the system tar. GNU tar handles Linux .tar.gz; bsdtar (macOS)
/// also reads it.
fn extract(archive: &Path, into: &Path) -> Result<(), String> {
    let status = Command::new("tar")
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(into)
        .status()
        .map_err(|e| format!("running tar to extract the archive: {e}"))?;
    if !status.success() {
        return Err(format!("extracting {} failed ({status})", archive.display()));
    }
    Ok(())
}

/// Fail early, with a useful hint, if we cannot replace the binary.
fn ensure_writable(dir: &Path, exe: &Path) -> Result<(), String> {
    match tempfile::Builder::new()
        .prefix(".ptui-upgrade-")
        .tempfile_in(dir)
    {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Err(format!(
            "cannot write to {}: try re-running with sudo, e.g. sudo ptui upgrade (binary at {})",
            dir.display(),
            exe.display()
        )),
        Err(e) => Err(format!("cannot write to {}: {e}", dir.display())),
    }
}

// -- Blocking HTTP (ureq) -----------------------------------------------------

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(timeout)
        .user_agent(&format!("ptui/{}", current_version()))
        .build()
}

/// GET a URL and return the body as a String. Follows redirects (ureq does so
/// by default), which GitHub release asset URLs rely on.
pub fn http_get_string(url: &str, timeout: Duration) -> Result<String, String> {
    agent(timeout)
        .get(url)
        .set("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| e.to_string())?
        .into_string()
        .map_err(|e| e.to_string())
}

/// GET a URL and return the raw body bytes.
pub fn http_get_bytes(url: &str, timeout: Duration) -> Result<Vec<u8>, String> {
    let resp = agent(timeout).get(url).call().map_err(|e| e.to_string())?;
    let len: usize = resp
        .header("Content-Length")
        .and_then(|l| l.parse().ok())
        .unwrap_or(0);
    let mut buf = Vec::with_capacity(len);
    resp.into_reader()
        .read_to_end(&mut buf)
        .map_err(|e| e.to_string())?;
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_homebrew_paths() {
        for p in [
            "/opt/homebrew/Cellar/ptui/2.7.6/bin/ptui",
            "/usr/local/Cellar/ptui/2.7.6/bin/ptui",
            "/home/linuxbrew/.linuxbrew/Cellar/ptui/2.7.6/bin/ptui",
            "/home/me/.linuxbrew/bin/ptui",
        ] {
            assert_eq!(detect_method(Path::new(p), &None), Method::Brew, "{p}");
        }
    }

    #[test]
    fn detects_cargo_bin() {
        let bin = Some(PathBuf::from("/home/me/.cargo/bin"));
        assert_eq!(
            detect_method(Path::new("/home/me/.cargo/bin/ptui"), &bin),
            Method::Cargo
        );
        assert_eq!(
            detect_method(Path::new("/home/me/.cargo/bin/sub/ptui"), &bin),
            Method::Script
        );
    }

    #[test]
    fn everything_else_is_script() {
        let bin = Some(PathBuf::from("/home/me/.cargo/bin"));
        for p in ["/usr/local/bin/ptui", "/home/me/.local/bin/ptui"] {
            assert_eq!(detect_method(Path::new(p), &bin), Method::Script, "{p}");
        }
    }

    #[test]
    fn asset_name_matches_release_scripts() {
        let v = "2.7.6";
        let name = asset_name(v);
        if cfg!(target_os = "macos") {
            assert!(name.starts_with("ptui-2.7.6-mac-"));
            assert!(name.ends_with(".tar.gz"));
        } else {
            assert_eq!(name, "ptui-2.7.6-x86_64.tar.gz");
        }
    }

    #[test]
    fn finds_checksums() {
        let sums = "aaa  ptui-1.0.0-x86_64.tar.gz\n\
                    bbb *ptui-1.0.0-mac-aarch64.tar.gz\n";
        assert_eq!(find_checksum(sums, "ptui-1.0.0-x86_64.tar.gz"), Some("aaa"));
        assert_eq!(
            find_checksum(sums, "ptui-1.0.0-mac-aarch64.tar.gz"),
            Some("bbb")
        );
        assert_eq!(find_checksum(sums, "ptui-9.9.9-x86_64.tar.gz"), None);
    }

    #[test]
    fn cargo_args_pin_version() {
        assert_eq!(
            cargo_args(Some("2.7.5")),
            ["install", "ptui", "--locked", "--force", "--version", "2.7.5"]
        );
        assert!(!cargo_args(None).contains(&"--version".to_string()));
    }

    #[test]
    fn method_group_is_exclusive() {
        let r = build_command().try_get_matches_from(["upgrade", "--brew", "--script"]);
        assert!(r.is_err());
        let m = build_command()
            .try_get_matches_from(["upgrade", "--cargo", "--to", "v2.7.5"])
            .unwrap();
        let a = from_arg_matches(&m);
        assert_eq!(a.method, Some(Method::Cargo));
        assert_eq!(a.to.as_deref(), Some("2.7.5"));
    }
}
