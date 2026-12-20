//! `ptui upgrade` (alias `self-update`): update ptui to the latest release
//! using the method it was installed with.
//!
//! - Homebrew -> brew upgrade narbs/tap/narbs-ptui
//! - Cargo    -> cargo install --git <repo> --tag v<target> ptui --locked --force
//!   (ptui is not on crates.io: the `ptui` crate there is an unrelated library)
//! - Script   -> download the release archive for this build's platform,
//!   verify its SHA256 against checksums.sha256, and replace the running
//!   binary. This covers AUR, manual downloads and anything else.
//!
//! The HTTP layer is blocking (ureq), so this fits ptui's synchronous main
//! loop without pulling in an async runtime.
//!
//! User-facing strings go through the fluent `Localization` the caller builds
//! from the configured locale, so every message is translated.

use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use fluent::fluent_args;
use sha2::{Digest, Sha256};

use crate::localization::Localization;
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
    /// Localized label for this install method.
    fn label(self, loc: &Localization) -> String {
        match self {
            Method::Brew => loc.get("upgrade_method_brew"),
            Method::Cargo => loc.get("upgrade_method_cargo"),
            Method::Script => loc.get("upgrade_method_script"),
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
pub fn run(args: UpgradeArgs, loc: &Localization) -> Result<(), String> {
    let current = current_version();

    let exe = std::env::current_exe().map_err(|e| {
        loc.get_with_args(
            "upgrade_err_locate",
            Some(&fluent_args!["error" => e.to_string()]),
        )
    })?;
    let exe = exe.canonicalize().unwrap_or(exe);
    let detected = detect_method(&exe, &cargo_bin_dir());
    let method = args.method.unwrap_or(detected);

    if let Some(to) = &args.to {
        if Version::parse(to).is_none() {
            return Err(loc.get_with_args(
                "upgrade_invalid_to",
                Some(&fluent_args!["to" => to.as_str()]),
            ));
        }
        if method == Method::Brew {
            return Err(loc.get("upgrade_brew_no_to"));
        }
    }

    // Always ask GitHub (not the 24h cache): the user asked explicitly.
    let latest = if args.to.is_some() && !args.check {
        update_check::fetch_latest(Duration::from_secs(args.timeout)).ok()
    } else {
        Some(
            update_check::fetch_latest(Duration::from_secs(args.timeout)).map_err(|e| {
                loc.get_with_args("upgrade_err_fetch", Some(&fluent_args!["error" => e]))
            })?,
        )
    };
    let target = args
        .to
        .clone()
        .or_else(|| latest.clone())
        .ok_or_else(|| loc.get("upgrade_err_no_target"))?;
    let update_available = latest.as_deref().is_some_and(|l| is_newer(l, current));
    let differs = target != current;

    if args.check {
        if update_available {
            println!(
                "{}",
                loc.get_with_args(
                    "upgrade_available",
                    Some(&fluent_args!["target" => target.as_str(), "current" => current]),
                )
            );
            std::process::exit(1);
        } else {
            println!(
                "{}",
                loc.get_with_args(
                    "upgrade_up_to_date",
                    Some(&fluent_args!["current" => current])
                )
            );
        }
        return Ok(());
    }

    let wanted = (args.to.is_some() && differs) || is_newer(&target, current);
    if !wanted && !args.force {
        println!(
            "{}",
            loc.get_with_args(
                "upgrade_already_up_to_date",
                Some(&fluent_args!["current" => current]),
            )
        );
        if is_newer(current, &target) {
            println!(
                "{}",
                loc.get_with_args(
                    "upgrade_ahead",
                    Some(&fluent_args!["target" => target.as_str()])
                )
            );
        }
        return Ok(());
    }

    // -- Plan --
    let action = match method {
        Method::Brew => format!("brew upgrade {BREW_FORMULA}"),
        Method::Cargo => cargo_args(&target).join(" "),
        Method::Script => loc.get_with_args(
            "upgrade_plan_download",
            Some(&fluent_args![
                "asset" => asset_name(&target),
                "path" => exe.display().to_string()
            ]),
        ),
    };
    let confirm_prompt = if is_newer(current, &target) {
        loc.get("upgrade_confirm_downgrade")
    } else if differs {
        loc.get("upgrade_confirm_upgrade")
    } else {
        loc.get("upgrade_confirm_reinstall")
    };

    println!(
        "{}",
        loc.get_with_args(
            "upgrade_from_to",
            Some(&fluent_args!["current" => current, "target" => target.as_str()]),
        )
    );
    println!(
        "{}",
        loc.get_with_args(
            "upgrade_installed_via",
            Some(&fluent_args![
                "method" => detected.label(loc),
                "path" => exe.display().to_string()
            ]),
        )
    );
    if method != detected {
        eprintln!(
            "{}",
            loc.get_with_args(
                "upgrade_method_mismatch",
                Some(&fluent_args![
                    "detected" => detected.label(loc),
                    "method" => method.label(loc)
                ]),
            )
        );
    }
    println!(
        "{}",
        loc.get_with_args(
            "upgrade_will_run",
            Some(&fluent_args!["action" => action.as_str()])
        )
    );

    if !args.yes {
        if !std::io::stdin().is_terminal() {
            return Err(loc.get("upgrade_need_yes"));
        }
        if !confirm(&confirm_prompt, loc)? {
            println!("{}", loc.get("upgrade_cancelled"));
            return Ok(());
        }
    }

    // -- Execute --
    match method {
        Method::Brew => run_tool("brew", &["upgrade", BREW_FORMULA], loc)?,
        Method::Cargo => {
            let a = cargo_args(&target);
            let a: Vec<&str> = a.iter().map(String::as_str).collect();
            run_tool("cargo", &a, loc)?;
        }
        Method::Script => script_upgrade(&exe, &target, args.timeout, loc)?,
    }

    println!(
        "{}",
        loc.get_with_args(
            "upgrade_installed",
            Some(&fluent_args!["target" => target.as_str()])
        )
    );
    Ok(())
}

/// Simple y/N prompt on stdin.
fn confirm(prompt: &str, loc: &Localization) -> Result<bool, String> {
    print!("{prompt} [Y/n] ");
    std::io::stdout().flush().ok();
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).map_err(|e| {
        loc.get_with_args(
            "upgrade_err_read_confirm",
            Some(&fluent_args!["error" => e.to_string()]),
        )
    })?;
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

fn cargo_args(target: &str) -> Vec<String> {
    [
        "install",
        "--git",
        &format!("https://github.com/{REPO}"),
        "--tag",
        &format!("v{target}"),
        CRATE_NAME,
        "--locked",
        "--force",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// Run an external tool, streaming its output.
fn run_tool(program: &str, args: &[&str], loc: &Localization) -> Result<(), String> {
    let status = Command::new(program).args(args).status().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            loc.get_with_args(
                "upgrade_err_tool_not_found",
                Some(&fluent_args!["program" => program]),
            )
        } else {
            loc.get_with_args(
                "upgrade_err_tool_run",
                Some(&fluent_args!["program" => program, "error" => e.to_string()]),
            )
        }
    })?;
    if !status.success() {
        return Err(loc.get_with_args(
            "upgrade_err_tool_failed",
            Some(&fluent_args![
                "command" => format!("{program} {}", args.join(" ")),
                "status" => status.to_string()
            ]),
        ));
    }
    Ok(())
}

// -- Script (direct download) -------------------------------------------------

/// Release asset name, matching .github/workflows/release.yml.
pub fn asset_name(version: &str) -> String {
    asset_name_for(version, std::env::consts::OS, std::env::consts::ARCH)
}

/// Asset name for a given OS and Rust architecture name:
///   macOS:  ptui-<version>-mac-arm64.tar.gz | ptui-<version>-mac-x86_64.tar.gz
///   Linux:  ptui-<version>-x86_64.tar.gz    | ptui-<version>-aarch64.tar.gz
///
/// macOS assets use `uname -m` names, so Rust's "aarch64" is "arm64" there. (Up to 2.8.0
/// this used "aarch64" on macOS too, which matched no published asset; releases also
/// publish a mac-aarch64 copy so those versions can still upgrade.)
pub fn asset_name_for(version: &str, os: &str, arch: &str) -> String {
    match os {
        "macos" => {
            let arch = if arch == "aarch64" { "arm64" } else { arch };
            format!("ptui-{version}-mac-{arch}.tar.gz")
        }
        _ => format!("ptui-{version}-{arch}.tar.gz"),
    }
}

fn binary_name() -> &'static str {
    "ptui"
}

/// The SHA256 of `data` as lowercase hex, the form checksums.sha256 uses.
///
/// Formatted byte by byte: since sha2 0.11 the digest type no longer implements LowerHex,
/// so `format!("{:x}", digest)` does not compile.
pub fn sha256_hex(data: &[u8]) -> String {
    use std::fmt::Write;
    Sha256::digest(data)
        .iter()
        .fold(String::with_capacity(64), |mut hex, b| {
            let _ = write!(hex, "{b:02x}");
            hex
        })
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

fn script_upgrade(
    exe: &Path,
    version: &str,
    timeout: u64,
    loc: &Localization,
) -> Result<(), String> {
    let dir = exe
        .parent()
        .ok_or_else(|| loc.get("upgrade_err_no_parent"))?;
    ensure_writable(dir, exe, loc)?;

    let asset = asset_name(version);
    let base = format!("https://github.com/{REPO}/releases/download/v{version}");
    let timeout = Duration::from_secs(timeout.max(120));

    eprintln!(
        "{}",
        loc.get_with_args(
            "upgrade_downloading",
            Some(&fluent_args!["asset" => asset.as_str()])
        )
    );
    let checksums = http_get_string(&format!("{base}/checksums.sha256"), timeout).map_err(|e| {
        loc.get_with_args(
            "upgrade_err_download_checksums",
            Some(&fluent_args!["error" => e]),
        )
    })?;
    let archive = http_get_bytes(&format!("{base}/{asset}"), timeout).map_err(|e| {
        loc.get_with_args(
            "upgrade_err_download_asset",
            Some(&fluent_args!["asset" => asset.as_str(), "error" => e, "version" => version]),
        )
    })?;

    let expected = find_checksum(&checksums, &asset).ok_or_else(|| {
        loc.get_with_args(
            "upgrade_err_checksum_missing",
            Some(&fluent_args!["asset" => asset.as_str()]),
        )
    })?;
    let actual = sha256_hex(&archive);
    if !expected.eq_ignore_ascii_case(&actual) {
        return Err(loc.get_with_args(
            "upgrade_err_checksum_mismatch",
            Some(&fluent_args![
                "asset" => asset.as_str(),
                "expected" => expected,
                "actual" => actual.as_str()
            ]),
        ));
    }

    let tmp = tempfile::tempdir().map_err(|e| {
        loc.get_with_args(
            "upgrade_err_temp_dir",
            Some(&fluent_args!["error" => e.to_string()]),
        )
    })?;
    let archive_path = tmp.path().join(&asset);
    std::fs::write(&archive_path, &archive).map_err(|e| {
        loc.get_with_args(
            "upgrade_err_write_archive",
            Some(&fluent_args!["error" => e.to_string()]),
        )
    })?;
    extract(&archive_path, tmp.path(), loc)?;
    let new_bin = tmp.path().join(binary_name());
    if !new_bin.is_file() {
        return Err(loc.get_with_args(
            "upgrade_err_archive_no_binary",
            Some(&fluent_args!["asset" => asset.as_str(), "binary" => binary_name()]),
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&new_bin, std::fs::Permissions::from_mode(0o755)).map_err(
            |e| {
                loc.get_with_args(
                    "upgrade_err_permissions",
                    Some(&fluent_args!["error" => e.to_string()]),
                )
            },
        )?;
    }

    replace_binary(exe, &new_bin, loc)?;
    Ok(())
}

/// Replace the running binary. Move the old one aside first (an executable can
/// be renamed while running on both Unix and Windows), then move the new one
/// into place; restore the old one if that fails.
fn replace_binary(exe: &Path, new_bin: &Path, loc: &Localization) -> Result<(), String> {
    let aside = exe.with_extension("old");
    let _ = std::fs::remove_file(&aside);
    std::fs::rename(exe, &aside).map_err(|e| {
        loc.get_with_args(
            "upgrade_err_move_aside",
            Some(&fluent_args!["error" => e.to_string()]),
        )
    })?;
    match std::fs::rename(new_bin, exe).or_else(|_| std::fs::copy(new_bin, exe).map(|_| ())) {
        Ok(()) => {
            let _ = std::fs::remove_file(&aside);
            Ok(())
        }
        Err(e) => {
            let _ = std::fs::rename(&aside, exe);
            Err(loc.get_with_args(
                "upgrade_err_install_new",
                Some(&fluent_args!["error" => e.to_string()]),
            ))
        }
    }
}

/// Extract with the system tar. GNU tar handles Linux .tar.gz; bsdtar (macOS)
/// also reads it.
fn extract(archive: &Path, into: &Path, loc: &Localization) -> Result<(), String> {
    let status = Command::new("tar")
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(into)
        .status()
        .map_err(|e| {
            loc.get_with_args(
                "upgrade_err_extract_run",
                Some(&fluent_args!["error" => e.to_string()]),
            )
        })?;
    if !status.success() {
        return Err(loc.get_with_args(
            "upgrade_err_extract_failed",
            Some(&fluent_args!["archive" => archive.display().to_string(), "status" => status.to_string()]),
        ));
    }
    Ok(())
}

/// Fail early, with a useful hint, if we cannot replace the binary.
fn ensure_writable(dir: &Path, exe: &Path, loc: &Localization) -> Result<(), String> {
    match tempfile::Builder::new()
        .prefix(".ptui-upgrade-")
        .tempfile_in(dir)
    {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Err(loc.get_with_args(
            "upgrade_err_no_permission",
            Some(&fluent_args!["dir" => dir.display().to_string(), "exe" => exe.display().to_string()]),
        )),
        Err(e) => Err(loc.get_with_args(
            "upgrade_err_no_permission_other",
            Some(&fluent_args!["dir" => dir.display().to_string(), "error" => e.to_string()]),
        )),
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

    /// FIPS 180-2 test vectors: the hex must be exact, since `ptui upgrade` compares it
    /// against checksums.sha256 to decide whether to install a download.
    #[test]
    fn sha256_hex_matches_the_standard_test_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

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
            assert!(name.starts_with("ptui-2.7.6-"));
        }
    }

    /// Exactly the names release.yml publishes. Apple Silicon is "arm64", not Rust's
    /// "aarch64": that mismatch broke `ptui upgrade` on Apple Silicon up to 2.8.0.
    #[test]
    fn asset_names_match_the_published_assets() {
        let v = "2.9.0";
        assert_eq!(
            asset_name_for(v, "macos", "aarch64"),
            "ptui-2.9.0-mac-arm64.tar.gz"
        );
        assert_eq!(
            asset_name_for(v, "macos", "x86_64"),
            "ptui-2.9.0-mac-x86_64.tar.gz"
        );
        assert_eq!(
            asset_name_for(v, "linux", "x86_64"),
            "ptui-2.9.0-x86_64.tar.gz"
        );
        assert_eq!(
            asset_name_for(v, "linux", "aarch64"),
            "ptui-2.9.0-aarch64.tar.gz"
        );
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
    fn cargo_args_install_from_git_tag() {
        assert_eq!(
            cargo_args("2.7.5"),
            [
                "install",
                "--git",
                "https://github.com/narbs/ptui",
                "--tag",
                "v2.7.5",
                "ptui",
                "--locked",
                "--force"
            ]
        );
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

    /// Every upgrade string must exist (not merely fall back to English) in
    /// every shipped locale, with its placeholders substituted.
    #[test]
    fn upgrade_strings_translated_in_every_locale() {
        const KEYS: &[&str] = &[
            "upgrade_available",
            "upgrade_up_to_date",
            "upgrade_already_up_to_date",
            "upgrade_ahead",
            "upgrade_from_to",
            "upgrade_installed_via",
            "upgrade_will_run",
            "upgrade_method_mismatch",
            "upgrade_method_brew",
            "upgrade_method_cargo",
            "upgrade_method_script",
            "upgrade_confirm_upgrade",
            "upgrade_confirm_downgrade",
            "upgrade_confirm_reinstall",
            "upgrade_plan_download",
            "upgrade_downloading",
            "upgrade_cancelled",
            "upgrade_installed",
            "upgrade_invalid_to",
            "upgrade_brew_no_to",
            "upgrade_need_yes",
            "upgrade_err_no_target",
            "upgrade_err_locate",
            "upgrade_err_fetch",
            "upgrade_err_tool_not_found",
            "upgrade_err_tool_run",
            "upgrade_err_tool_failed",
            "upgrade_err_no_parent",
            "upgrade_err_download_checksums",
            "upgrade_err_download_asset",
            "upgrade_err_checksum_missing",
            "upgrade_err_checksum_mismatch",
            "upgrade_err_temp_dir",
            "upgrade_err_write_archive",
            "upgrade_err_archive_no_binary",
            "upgrade_err_permissions",
            "upgrade_err_move_aside",
            "upgrade_err_install_new",
            "upgrade_err_extract_run",
            "upgrade_err_extract_failed",
            "upgrade_err_no_permission",
            "upgrade_err_no_permission_other",
            "upgrade_err_read_confirm",
            "upgrade_notice",
        ];
        // Fill every placeholder any key uses so none leak into the output.
        let args = fluent_args![
            "target" => "X", "current" => "X", "method" => "X", "path" => "X",
            "action" => "X", "detected" => "X", "asset" => "X", "to" => "X",
            "error" => "X", "program" => "X", "command" => "X", "status" => "X",
            "version" => "X", "expected" => "X", "actual" => "X", "binary" => "X",
            "dir" => "X", "exe" => "X", "archive" => "X", "latest" => "X"
        ];
        for locale in ["en", "de", "es", "fr", "ja", "zh"] {
            let loc = Localization::new(locale).unwrap();
            for key in KEYS {
                let s = loc.get_with_args(key, Some(&args));
                assert_ne!(s, *key, "{locale}: missing {key}");
                assert!(!s.is_empty(), "{locale}: empty {key}");
                assert!(
                    !s.contains("{$"),
                    "{locale}: unfilled placeholder in {key}: {s}"
                );
            }
        }
    }
}
