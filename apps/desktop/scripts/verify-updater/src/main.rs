use base64::{Engine, engine::general_purpose::STANDARD};
use minisign_verify::{PublicKey, Signature};
use semver::Version;
use std::{env, error::Error, fs, io, path::Path, process::ExitCode};

const APP_CONFIG: &str = include_str!("../../../src-tauri/tauri.conf.json");

fn verify(
    public_key: &str,
    version: &str,
    asset: &[u8],
    signature: &str,
) -> Result<(), Box<dyn Error>> {
    let release = Version::parse(version).map_err(|_| "expected a numeric release triple")?;
    if !release.pre.is_empty() || !release.build.is_empty() {
        return Err("expected a numeric release triple".into());
    }

    // Match tauri-plugin-updater 2.14.1: outer standard Base64, UTF-8, then Minisign.
    let public_key = STANDARD.decode(public_key)?;
    let public_key = PublicKey::decode(std::str::from_utf8(&public_key)?)?;
    let signature = STANDARD.decode(signature)?;
    let signature = Signature::decode(std::str::from_utf8(&signature)?)?;
    public_key.verify(asset, &signature, true)?;

    // The global signature authenticates the tab-separated fields in the trusted comment.
    let signed_version = signature
        .trusted_comment()
        .split('\t')
        .find_map(|field| field.strip_prefix("version:"))
        .ok_or("signature is missing the signed version")?;
    if signed_version != version {
        return Err(format!("signature was not issued for release {version}").into());
    }
    Ok(())
}

fn run() -> Result<(), Box<dyn Error>> {
    let mut args = env::args_os().skip(1);
    let (Some(version), Some(asset), None) = (args.next(), args.next(), args.next()) else {
        return Err("usage: verify-updater VERSION ASSET < TAURI_SIGNATURE".into());
    };
    let version = version
        .to_str()
        .ok_or("expected a numeric release triple")?;
    let asset = Path::new(&asset);
    let config: serde_json::Value = serde_json::from_str(APP_CONFIG)?;
    let public_key = config["plugins"]["updater"]["pubkey"]
        .as_str()
        .ok_or("the app configuration is missing the updater public key")?;
    let signature = io::read_to_string(io::stdin().lock())?;
    verify(public_key, version, &fs::read(asset)?, &signature)?;
    println!(
        "Verified updater signature for {version} on {}.",
        asset.display()
    );
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Updater verification failed: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests;
