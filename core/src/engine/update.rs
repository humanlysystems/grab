//! Updating yt-dlp (spec §11.3): where releases come from, which asset fits
//! this machine, the signed checksum list and the OpenPGP signature check.
//! The install itself is in [`super::install`].

use std::fmt::Write as _;
use std::io;

use pgp::composed::{Deserializable, DetachedSignature, SignedPublicKey};
use sha2::{Digest, Sha256};
use thiserror::Error;

/// The yt-dlp release signing key, shipped inside grab so an update never
/// trusts a key fetched over the network.
pub const YT_DLP_PUBLIC_KEY: &str = include_str!("../../keys/yt-dlp-public.key");

/// Checksum list published with every yt-dlp release.
pub const SUMS_ASSET: &str = "SHA2-256SUMS";
/// Detached OpenPGP signature of [`SUMS_ASSET`].
pub const SIGNATURE_ASSET: &str = "SHA2-256SUMS.sig";

#[derive(Debug, Error)]
pub enum UpdateError {
    #[error("yt-dlp publishes no build for this system")]
    NoBuild,
    #[error("another update is running")]
    Busy,
    #[error("cannot reach the yt-dlp releases: {0}")]
    Network(String),
    #[error("release {tag} has no {asset}")]
    MissingAsset { tag: String, asset: &'static str },
    #[error("the shipped yt-dlp key cannot be read: {0}")]
    PublicKey(String),
    #[error("the checksum list's signature is not valid: {0}")]
    Signature(String),
    #[error("the signed checksum list does not name {0}")]
    NotListed(&'static str),
    #[error("the downloaded {0} does not match its signed checksum")]
    HashMismatch(&'static str),
    #[error("the new yt-dlp does not run: {0}")]
    NewBinaryFails(String),
    #[error("the new yt-dlp reports version {found}, expected {expected}")]
    WrongVersion { expected: String, found: String },
    #[error("cannot write the engine folder: {0}")]
    Io(#[from] io::Error),
}

/// One published release: its tag and downloadable files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    pub assets: Vec<ReleaseAsset>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub name: String,
    pub url: String,
}

impl Release {
    pub fn asset_url(&self, name: &'static str) -> Result<&str, UpdateError> {
        self.assets
            .iter()
            .find(|asset| asset.name == name)
            .map(|asset| asset.url.as_str())
            // copy: cold error path
            .ok_or_else(|| UpdateError::MissingAsset {
                tag: self.tag.clone(),
                asset: name,
            })
    }
}

/// Where releases come from: GitHub in grab, a local fake in tests.
pub trait ReleaseSource {
    /// The newest stable release.
    fn latest(&self) -> Result<Release, UpdateError>;
    fn download(&self, url: &str) -> Result<Vec<u8>, UpdateError>;
}

/// One of yt-dlp's folder builds: the zip published with every release, and
/// the executable at its top level, next to `_internal/`.
///
/// grab uses the folder builds, not the single files: a single file unpacks
/// its Python libraries into a new temporary folder on every run, and virus
/// scanners check each of them before they load. On macOS that made every
/// start take about 20 seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FolderBuild {
    /// Release asset name, such as `yt-dlp_linux.zip`.
    pub asset: &'static str,
    /// The executable's file name inside the zip, such as `yt-dlp_linux`.
    pub executable: &'static str,
}

/// The folder build for an OS and CPU, as named in `std::env::consts`.
/// `musl` picks the musl build on Linux. `None` when yt-dlp publishes no
/// build for the pair.
pub fn folder_build(os: &str, arch: &str, musl: bool) -> Option<FolderBuild> {
    let (asset, executable) = match (os, arch, musl) {
        ("macos", "x86_64" | "aarch64", _) => ("yt-dlp_macos.zip", "yt-dlp_macos"),
        ("windows", "x86_64", _) => ("yt-dlp_win.zip", "yt-dlp.exe"),
        ("windows", "x86", _) => ("yt-dlp_win_x86.zip", "yt-dlp_x86.exe"),
        ("windows", "aarch64", _) => ("yt-dlp_win_arm64.zip", "yt-dlp_arm64.exe"),
        ("linux", "x86_64", false) => ("yt-dlp_linux.zip", "yt-dlp_linux"),
        ("linux", "aarch64", false) => ("yt-dlp_linux_aarch64.zip", "yt-dlp_linux_aarch64"),
        ("linux", "x86_64", true) => ("yt-dlp_musllinux.zip", "yt-dlp_musllinux"),
        ("linux", "aarch64", true) => ("yt-dlp_musllinux_aarch64.zip", "yt-dlp_musllinux_aarch64"),
        _ => return None,
    };
    Some(FolderBuild { asset, executable })
}

/// The folder build for the machine and C library grab itself runs with.
pub fn current_folder_build() -> Option<FolderBuild> {
    use std::env::consts::{ARCH, OS};
    folder_build(OS, ARCH, cfg!(target_env = "musl"))
}

/// `(hash, file name)` pairs of a `sha256sum`-style list, borrowed from
/// `text`. A `*` before the name marks binary mode and is dropped.
pub fn parse_sums(text: &str) -> impl Iterator<Item = (&str, &str)> {
    text.lines().filter_map(|line| {
        let (hash, name) = line.trim_end().split_once(char::is_whitespace)?;
        let name = name.trim_start();
        let name = name.strip_prefix('*').unwrap_or(name);
        let is_sha256 = hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit());
        (is_sha256 && !name.is_empty()).then_some((hash, name))
    })
}

/// The listed hash of `asset`, if the list names it.
pub fn sum_for<'a>(text: &'a str, asset: &str) -> Option<&'a str> {
    parse_sums(text).find_map(|(hash, name)| (name == asset).then_some(hash))
}

/// Lower-case hex SHA-256 of `bytes`, as written in the checksum list.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        // Writing to a String cannot fail.
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// Checks a detached signature (binary or ASCII-armored) of `signed` against
/// the armored public key. The primary key or any bound subkey may have made
/// the signature.
pub fn verify_signature(
    public_key_armored: &str,
    signed: &[u8],
    signature: &[u8],
) -> Result<(), UpdateError> {
    let key = read_public_key(public_key_armored)?;
    let signature = if signature.trim_ascii_start().starts_with(b"-----BEGIN") {
        DetachedSignature::from_armor_single(signature).map(|(signature, _)| signature)
    } else {
        DetachedSignature::from_bytes(signature)
    }
    .map_err(|error| UpdateError::Signature(error.to_string()))?;
    let primary = signature.verify(&key, signed);
    if primary.is_ok()
        || key
            .public_subkeys
            .iter()
            .any(|subkey| signature.verify(subkey, signed).is_ok())
    {
        return Ok(());
    }
    // The primary key's error is the one worth showing; subkey errors repeat it.
    Err(UpdateError::Signature(
        primary
            .err()
            .map(|error| error.to_string())
            .unwrap_or_default(),
    ))
}

/// Parses the key and checks its self-signatures, so a subkey only counts
/// when the primary key has bound it.
fn read_public_key(armored: &str) -> Result<SignedPublicKey, UpdateError> {
    let (key, _headers) = SignedPublicKey::from_armor_single(armored.as_bytes())
        .map_err(|error| UpdateError::PublicKey(error.to_string()))?;
    key.verify_bindings()
        .map_err(|error| UpdateError::PublicKey(error.to_string()))?;
    Ok(key)
}

#[cfg(test)]
pub(crate) mod test_key {
    //! A throwaway signing key generated per test run.

    use pgp::composed::{
        ArmorOptions, DetachedSignature, KeyType, SecretKeyParamsBuilder, SignedPublicKey,
        SignedSecretKey,
    };
    use pgp::crypto::hash::HashAlgorithm;
    use pgp::types::Password;
    use rand::thread_rng;

    pub struct TestKey {
        secret: SignedSecretKey,
    }

    impl TestKey {
        pub fn generate() -> Self {
            let params = SecretKeyParamsBuilder::default()
                .key_type(KeyType::Ed25519Legacy)
                .can_certify(true)
                .can_sign(true)
                .primary_user_id("grab test <test@invalid>".into())
                .build()
                .unwrap();
            Self {
                secret: params.generate(thread_rng()).unwrap(),
            }
        }

        pub fn public_armored(&self) -> String {
            SignedPublicKey::from(self.secret.clone())
                .to_armored_string(ArmorOptions::default())
                .unwrap()
        }

        /// A binary detached signature, as yt-dlp publishes it.
        pub fn sign(&self, data: &[u8]) -> Vec<u8> {
            let signature = DetachedSignature::sign_binary_data(
                thread_rng(),
                &self.secret.primary_key,
                &Password::empty(),
                HashAlgorithm::Sha256,
                data,
            )
            .unwrap();
            pgp::ser::Serialize::to_bytes(&signature).unwrap()
        }

        pub fn sign_armored(&self, data: &[u8]) -> String {
            let signature = DetachedSignature::sign_binary_data(
                thread_rng(),
                &self.secret.primary_key,
                &Password::empty(),
                HashAlgorithm::Sha256,
                data,
            )
            .unwrap();
            signature
                .to_armored_string(ArmorOptions::default())
                .unwrap()
        }
    }
}

#[cfg(test)]
mod tests {
    use pgp::composed::{Deserializable, SignedPublicKey};
    use pgp::types::KeyDetails;

    use super::test_key::TestKey;
    use super::{
        UpdateError, YT_DLP_PUBLIC_KEY, folder_build, parse_sums, sha256_hex, sum_for,
        verify_signature,
    };

    /// Names as published in yt-dlp's releases; each executable name is the
    /// one inside its zip.
    #[test]
    fn folder_build_table_matches_yt_dlp_release_names() {
        let cases = [
            (
                ("macos", "aarch64", false),
                Some(("yt-dlp_macos.zip", "yt-dlp_macos")),
            ),
            (
                ("macos", "x86_64", false),
                Some(("yt-dlp_macos.zip", "yt-dlp_macos")),
            ),
            (
                ("windows", "x86_64", false),
                Some(("yt-dlp_win.zip", "yt-dlp.exe")),
            ),
            (
                ("windows", "x86", false),
                Some(("yt-dlp_win_x86.zip", "yt-dlp_x86.exe")),
            ),
            (
                ("windows", "aarch64", false),
                Some(("yt-dlp_win_arm64.zip", "yt-dlp_arm64.exe")),
            ),
            (
                ("linux", "x86_64", false),
                Some(("yt-dlp_linux.zip", "yt-dlp_linux")),
            ),
            (
                ("linux", "aarch64", false),
                Some(("yt-dlp_linux_aarch64.zip", "yt-dlp_linux_aarch64")),
            ),
            (
                ("linux", "x86_64", true),
                Some(("yt-dlp_musllinux.zip", "yt-dlp_musllinux")),
            ),
            (
                ("linux", "aarch64", true),
                Some(("yt-dlp_musllinux_aarch64.zip", "yt-dlp_musllinux_aarch64")),
            ),
            (("linux", "riscv64", false), None),
            (("freebsd", "x86_64", false), None),
        ];
        for ((os, arch, musl), expected) in cases {
            let found = folder_build(os, arch, musl).map(|build| (build.asset, build.executable));
            assert_eq!(found, expected, "{os} {arch} {musl}");
        }
    }

    const HASH_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const HASH_B: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn sums_accept_text_and_binary_markers() {
        let text = format!("{HASH_A}  yt-dlp\n{HASH_B} *yt-dlp_macos\nnot a line\n\n");
        let pairs: Vec<_> = parse_sums(&text).collect();
        assert_eq!(pairs, [(HASH_A, "yt-dlp"), (HASH_B, "yt-dlp_macos")]);
        assert_eq!(sum_for(&text, "yt-dlp_macos"), Some(HASH_B));
        assert_eq!(sum_for(&text, "yt-dlp_linux"), None);
    }

    #[test]
    fn sha256_hex_matches_a_known_digest() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn a_good_signature_verifies_in_both_encodings() {
        let key = TestKey::generate();
        let data = b"sums";
        verify_signature(&key.public_armored(), data, &key.sign(data)).unwrap();
        verify_signature(
            &key.public_armored(),
            data,
            key.sign_armored(data).as_bytes(),
        )
        .unwrap();
    }

    #[test]
    fn tampered_data_is_rejected() {
        let key = TestKey::generate();
        let signature = key.sign(b"sums");
        let error = verify_signature(&key.public_armored(), b"sumz", &signature).unwrap_err();
        assert!(matches!(error, UpdateError::Signature(_)), "{error}");
    }

    #[test]
    fn another_key_is_rejected() {
        let signer = TestKey::generate();
        let other = TestKey::generate();
        let signature = signer.sign(b"sums");
        let error = verify_signature(&other.public_armored(), b"sums", &signature).unwrap_err();
        assert!(matches!(error, UpdateError::Signature(_)), "{error}");
    }

    #[test]
    fn garbage_signature_is_rejected() {
        let key = TestKey::generate();
        assert!(verify_signature(&key.public_armored(), b"sums", b"not a signature").is_err());
    }

    #[test]
    fn shipped_key_is_the_yt_dlp_release_key() {
        let (key, _) = SignedPublicKey::from_armor_single(YT_DLP_PUBLIC_KEY.as_bytes()).unwrap();
        key.verify_bindings().unwrap();
        assert_eq!(
            format!("{:X}", key.fingerprint()),
            "AC0CBBE6848D6A873464AF4E57CF65933B5A7581"
        );
    }
}
