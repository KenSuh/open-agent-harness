use super::*;

// Public fixtures produced by Tauri CLI 2.12.5 with disposable keys.
const KEY: &str = "untrusted comment: minisign public key: 82CB949F2462FC2D\n\
RWQt/GIkn5TLgkvUSQvlsMtDCAATQdnhx33hogZXEzXHKJO6HpJ7TgH4\n";
const OTHER_KEY: &str = "untrusted comment: minisign public key: 1D77970B1554938B\n\
RWSLk1QVC5d3HUGCuP1nGvFwB0vATS9oTlQ6SIxSlLKvWuckj2ky/7eR\n";
const ASSET: &[u8] = b"oah synthetic updater asset\n";
const SIGNED: &str = "untrusted comment: signature from tauri secret key\n\
RUQt/GIkn5TLgjqfQcTP1rIjhR98PKi8FuJNSBL785Zyfe9yn4EXUD4qpIuHy+0uKM+PqgkIBU+WqJemDSSMYWah9Mb6l1DnMww=\n\
trusted comment: timestamp:1797335127\tfile:signed\tversion:1.2.3\n\
E3X5cNcHQfpmG36x5bRyD5jMQP04Deat6/CdizhzC6W6VoYWM/L141OzgE6K5bh4whFlIuGOP+fJVcW6QhIGDw==\n";
const LEGACY: &str = "untrusted comment: signature from tauri secret key\n\
RUQt/GIkn5TLgh+rZsVYnTDnQteJMruvxTx0dcExIzDR0KntxyzoUScxDUb7XVc7e1jSuISbTCsWeERBKFgVUuj4aIaUd3tA5Aw=\n\
trusted comment: timestamp:1797335127\tfile:legacy\n\
eqNakPWte37I6MGbhrp4+xkTKlJ3zqaXwPxLTEP2vkefjK2bw4UJysTLQEjE2kbWQOwUZWjBUjPr2vJdHwS3Dw==\n";

fn check(key: &str, version: &str, asset: &[u8], signature: &str) -> Result<(), Box<dyn Error>> {
    verify(
        &STANDARD.encode(key),
        version,
        asset,
        &STANDARD.encode(signature),
    )
}

#[test]
fn accepts_signed_release() {
    check(KEY, "1.2.3", ASSET, SIGNED).unwrap();
}

#[test]
fn rejects_altered_asset_and_wrong_key() {
    let error = check(KEY, "1.2.3", b"altered asset", SIGNED).unwrap_err();
    assert!(matches!(
        error.downcast_ref(),
        Some(minisign_verify::Error::InvalidSignature)
    ));

    let error = check(OTHER_KEY, "1.2.3", ASSET, SIGNED).unwrap_err();
    assert!(matches!(
        error.downcast_ref(),
        Some(minisign_verify::Error::UnexpectedKeyId)
    ));
}

#[test]
fn rejects_missing_and_wrong_signed_version() {
    let error = check(KEY, "1.2.3", ASSET, LEGACY).unwrap_err();
    assert_eq!(error.to_string(), "signature is missing the signed version");

    let error = check(KEY, "1.2.4", ASSET, SIGNED).unwrap_err();
    assert_eq!(
        error.to_string(),
        "signature was not issued for release 1.2.4"
    );
}

#[test]
fn rejects_tampered_trusted_comment() {
    let altered = SIGNED.replace("version:1.2.3", "version:1.2.4");
    let error = check(KEY, "1.2.4", ASSET, &altered).unwrap_err();
    assert!(matches!(
        error.downcast_ref(),
        Some(minisign_verify::Error::InvalidSignature)
    ));
}

#[test]
fn requires_a_numeric_release_triple_and_standard_base64() {
    for version in ["v1.2.3", "1.2.3-beta.1", "1.2.3+build", "01.2.3"] {
        let error = check(KEY, version, ASSET, SIGNED).unwrap_err();
        assert_eq!(error.to_string(), "expected a numeric release triple");
    }

    let error = verify(&STANDARD.encode(KEY), "1.2.3", ASSET, "%%%").unwrap_err();
    assert!(error.is::<base64::DecodeError>());
}
