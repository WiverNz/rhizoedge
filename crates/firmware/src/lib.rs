//! Signed Node firmware: the manifest, its signatures, and the rules a Node
//! applies before it writes an image ([ADR-026], [ADR-028], [Node OTA]).
//!
//! One implementation for every place that checks: the Node firmware (through
//! `rhizo-node-app`), the simulator, and the Hub's registry. The Hub's check
//! only catches mistakes early. **The Node's check is the one that counts.**
//!
//! - A manifest is accepted only when **every** required algorithm has a valid
//!   signature by a key of the Node's own trust store: Ed25519 and
//!   SLH-DSA-SHA2-128s today. A key in the manifest is never trusted.
//! - SLH-DSA is used in its pure form with the fixed context
//!   [`SLH_DSA_CONTEXT`] (FIPS 205 §10.2).
//! - The signatures cover the exact bytes of the manifest. The manifest holds
//!   the image's size and SHA-256, so they cover the image too.
//! - There is no signing code here. Keys are made and used offline with
//!   OpenSSL (`scripts/firmware/firmware-release.py`).
//!
//! [ADR-026]: ../../../docs/adr/026-node-firmware-updates.md
//! [ADR-028]: ../../../docs/adr/028-cryptography-and-post-quantum-readiness.md
//! [Node OTA]: ../../../docs/architecture/node-ota.md

#![no_std]
#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

extern crate alloc;
#[cfg(feature = "std")]
extern crate std;

use alloc::string::String;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub mod diag;
#[cfg(feature = "test-signer")]
pub mod testing;
pub mod update;

/// The context string of every SLH-DSA manifest signature.
pub const SLH_DSA_CONTEXT: &[u8] = b"rhizo-edge/firmware-manifest/v1";
/// The manifest schema this code reads.
pub const SCHEMA: u16 = 1;
/// The product a Node accepts.
pub const PRODUCT: &str = "rhizo-node";
/// The largest signed manifest a Node or the Hub reads.
pub const MAX_SIGNED_BYTES: usize = 24 * 1024;
/// The first bytes of a firmware package (see [`Package`]).
pub const PACKAGE_MAGIC: &[u8; 7] = b"RHZFW1\n";
/// The slot layout of the two-slot ESP32 partition table (M13-026).
pub const LAYOUT_TWO_SLOT: u16 = 2;

/// The trust store compiled into every Node image and into the Hub.
///
/// Public keys only. The file is written by `firmware-release.py keygen`.
pub const TRUST_JSON: &str = include_str!("../keys/trust.json");

/// A signature algorithm. New algorithms are new entries, never a format
/// change ([ADR-028]).
///
/// [ADR-028]: ../../../docs/adr/028-cryptography-and-post-quantum-readiness.md
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Algorithm {
    /// Ed25519, pure (RFC 8032).
    #[serde(rename = "ed25519")]
    Ed25519,
    /// SLH-DSA-SHA2-128s, pure, with [`SLH_DSA_CONTEXT`] (FIPS 205).
    #[serde(rename = "slh-dsa-sha2-128s")]
    SlhDsaSha2_128s,
    /// A name this code does not know. Always refused.
    #[serde(other)]
    Unknown,
}

impl Algorithm {
    /// The wire name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Ed25519 => "ed25519",
            Self::SlhDsaSha2_128s => "slh-dsa-sha2-128s",
            Self::Unknown => "unknown",
        }
    }
}

/// What a release says about itself. Signed as exact bytes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// Manifest schema, [`SCHEMA`].
    pub schema: u16,
    /// Always [`PRODUCT`].
    pub product: String,
    /// The version string the image reports, for example `rhizo-node-0.1.6`.
    pub version: String,
    /// Strictly increasing number of this build. A Node accepts only a higher one.
    pub release: u32,
    /// Never lower than the highest one a Node has confirmed.
    pub security_epoch: u32,
    /// Board profile, for example `devkitm1`.
    pub board: String,
    /// Board revisions the image is for; empty means every revision.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub board_revisions: Vec<String>,
    /// Chip, for example `esp32c3`.
    pub chip: String,
    /// Lowest silicon revision, `major.minor`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_chip_revision: Option<String>,
    /// Partition layout the image was built for, [`LAYOUT_TWO_SLOT`].
    pub layout: u16,
    /// Image size in bytes.
    pub size: u32,
    /// SHA-256 of the image, lowercase hex.
    pub sha256: String,
    /// Lowest MQTT protocol version of the Hub.
    pub min_hub_protocol: u16,
    /// Version of the stored-state format the image reads and writes.
    pub state_schema: u16,
    /// Algorithms that must all have a valid signature. Can only grow.
    pub signatures_required: Vec<Algorithm>,
    /// Build identifier, for example the CI run or the build time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_id: Option<String>,
    /// Git commit of the source, with `-dirty` for uncommitted changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_commit: Option<String>,
    /// Build time, RFC 3339 UTC.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub built_at: Option<String>,
    /// Release notes, short.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// Marked for experimental Nodes only. The Hub refuses it for other Nodes.
    #[serde(default, skip_serializing_if = "core::ops::Not::not")]
    pub experimental: bool,
}

/// One signature over the manifest bytes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignatureEntry {
    /// Algorithm.
    pub alg: Algorithm,
    /// Key of the trust store, see [`key_id`].
    pub key_id: String,
    /// The signature, lowercase hex.
    pub value: String,
}

/// The manifest as exact bytes with its signatures, as a Node downloads it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedManifest {
    /// The manifest JSON, exactly as signed.
    pub manifest: String,
    /// One signature per required algorithm, or more.
    pub signatures: Vec<SignatureEntry>,
}

/// A public key the Node trusts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedKey {
    /// Algorithm the key may be used for, and only that one.
    pub alg: Algorithm,
    /// See [`key_id`].
    pub key_id: String,
    /// Raw public key, lowercase hex (32 bytes for both algorithms).
    pub public: String,
    /// A note for people, such as when and where the key was made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// The keys and the algorithms a Node requires.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustStore {
    /// Every one must have a valid signature.
    pub required: Vec<Algorithm>,
    /// Current and next key of each algorithm.
    pub keys: Vec<TrustedKey>,
}

impl TrustStore {
    /// The store compiled in from [`TRUST_JSON`]. Empty when the file holds no
    /// keys yet: then every manifest is refused.
    #[must_use]
    pub fn built_in() -> Self {
        serde_json::from_str(TRUST_JSON).unwrap_or(Self {
            required: alloc::vec![Algorithm::Ed25519, Algorithm::SlhDsaSha2_128s],
            keys: Vec::new(),
        })
    }

    /// Whether a key exists for every required algorithm.
    #[must_use]
    pub fn is_usable(&self) -> bool {
        !self.required.is_empty()
            && self
                .required
                .iter()
                .all(|a| self.keys.iter().any(|k| k.alg == *a))
    }
}

/// The key id: the first 8 bytes of the SHA-256 of the raw public key, hex.
#[must_use]
pub fn key_id(public: &[u8]) -> String {
    hex(&Sha256::digest(public)[..8])
}

/// Why a signed manifest is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerifyError {
    /// Not JSON of the expected shape, or larger than [`MAX_SIGNED_BYTES`].
    Malformed,
    /// No signature at all.
    NoSignatures,
    /// A signature names an algorithm this code does not know.
    UnknownAlgorithm,
    /// A signature names a key that is not in the trust store.
    UnknownKey,
    /// A key signed for an algorithm it is not trusted for.
    WrongKeyAlgorithm,
    /// Two signatures by the same key.
    DuplicateKey,
    /// A signature does not verify.
    BadSignature,
    /// A required algorithm has no valid signature.
    MissingAlgorithm,
    /// The manifest asks for fewer algorithms than the Node requires.
    RequiredSetShrinks,
    /// The signed manifest is not a valid manifest of this product.
    BadManifest,
    /// The trust store lacks a key for a required algorithm.
    NoTrustStore,
}

impl VerifyError {
    /// The wire code, for a refusal.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Malformed => "manifest_malformed",
            Self::NoSignatures => "signature_missing",
            Self::UnknownAlgorithm => "signature_algorithm_unknown",
            Self::UnknownKey => "signature_key_unknown",
            Self::WrongKeyAlgorithm => "signature_key_algorithm",
            Self::DuplicateKey => "signature_key_repeated",
            Self::BadSignature => "signature_invalid",
            Self::MissingAlgorithm => "signature_missing",
            Self::RequiredSetShrinks => "signature_set_shrinks",
            Self::BadManifest => "manifest_invalid",
            Self::NoTrustStore => "trust_store_empty",
        }
    }
}

/// Checks a signed manifest against a trust store and returns the manifest.
///
/// # Errors
/// The first reason for refusal; see [`VerifyError`].
pub fn verify(signed: &[u8], trust: &TrustStore) -> Result<Manifest, VerifyError> {
    if signed.len() > MAX_SIGNED_BYTES {
        return Err(VerifyError::Malformed);
    }
    let signed: SignedManifest =
        serde_json::from_slice(signed).map_err(|_| VerifyError::Malformed)?;
    verify_parsed(&signed, trust)
}

/// [`verify`] for an already parsed signed manifest.
///
/// # Errors
/// The first reason for refusal; see [`VerifyError`].
pub fn verify_parsed(signed: &SignedManifest, trust: &TrustStore) -> Result<Manifest, VerifyError> {
    if !trust.is_usable() {
        return Err(VerifyError::NoTrustStore);
    }
    if signed.signatures.is_empty() {
        return Err(VerifyError::NoSignatures);
    }
    let message = signed.manifest.as_bytes();
    let mut used: Vec<&str> = Vec::new();
    let mut valid: Vec<Algorithm> = Vec::new();
    for s in &signed.signatures {
        if s.alg == Algorithm::Unknown {
            return Err(VerifyError::UnknownAlgorithm);
        }
        let key = trust
            .keys
            .iter()
            .find(|k| k.key_id == s.key_id)
            .ok_or(VerifyError::UnknownKey)?;
        if key.alg != s.alg {
            return Err(VerifyError::WrongKeyAlgorithm);
        }
        if used.contains(&key.key_id.as_str()) {
            return Err(VerifyError::DuplicateKey);
        }
        used.push(&key.key_id);
        let public = unhex(&key.public).ok_or(VerifyError::UnknownKey)?;
        let value = unhex(&s.value).ok_or(VerifyError::BadSignature)?;
        check_one(s.alg, &public, message, &value)?;
        valid.push(s.alg);
    }
    if trust.required.iter().any(|a| !valid.contains(a)) {
        return Err(VerifyError::MissingAlgorithm);
    }
    let manifest: Manifest =
        serde_json::from_slice(message).map_err(|_| VerifyError::BadManifest)?;
    if trust
        .required
        .iter()
        .any(|a| !manifest.signatures_required.contains(a))
    {
        return Err(VerifyError::RequiredSetShrinks);
    }
    if manifest
        .signatures_required
        .iter()
        .any(|a| !valid.contains(a))
    {
        return Err(VerifyError::MissingAlgorithm);
    }
    if manifest.schema != SCHEMA
        || manifest.product != PRODUCT
        || manifest.size == 0
        || unhex(&manifest.sha256).is_none_or(|h| h.len() != 32)
    {
        return Err(VerifyError::BadManifest);
    }
    Ok(manifest)
}

fn check_one(
    alg: Algorithm,
    public: &[u8],
    message: &[u8],
    value: &[u8],
) -> Result<(), VerifyError> {
    match alg {
        Algorithm::Ed25519 => {
            let key = ed25519_compact::PublicKey::from_slice(public)
                .map_err(|_| VerifyError::UnknownKey)?;
            let signature = ed25519_compact::Signature::from_slice(value)
                .map_err(|_| VerifyError::BadSignature)?;
            key.verify(message, &signature)
                .map_err(|_| VerifyError::BadSignature)
        }
        Algorithm::SlhDsaSha2_128s => {
            use slh_dsa::{Sha2_128s, Signature, VerifyingKey};
            let key =
                VerifyingKey::<Sha2_128s>::try_from(public).map_err(|_| VerifyError::UnknownKey)?;
            // About 7.9 KB: boxed, so the check needs no large stack frame.
            let signature = alloc::boxed::Box::new(
                Signature::<Sha2_128s>::try_from(value).map_err(|_| VerifyError::BadSignature)?,
            );
            key.try_verify_with_context(message, SLH_DSA_CONTEXT, &signature)
                .map_err(|_| VerifyError::BadSignature)
        }
        Algorithm::Unknown => Err(VerifyError::UnknownAlgorithm),
    }
}

/// What a Node runs, as far as an update cares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Running<'a> {
    /// Board profile.
    pub board: &'a str,
    /// Board revision, when known.
    pub board_revision: Option<&'a str>,
    /// Chip.
    pub chip: &'a str,
    /// Silicon revision `major.minor`, when known.
    pub chip_revision: Option<&'a str>,
    /// Partition layout.
    pub layout: u16,
    /// Size of the slot that would receive the image.
    pub slot_size: u32,
    /// Release of the running image.
    pub release: u32,
    /// Highest security epoch the Node has confirmed.
    pub security_epoch: u32,
    /// Stored-state format of the running image.
    pub state_schema: u16,
    /// Protocol version the Hub speaks.
    pub hub_protocol: u16,
}

/// Why a valid release does not fit this Node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Incompatible {
    /// Another board profile.
    Board,
    /// Another board revision.
    BoardRevision,
    /// Another chip.
    Chip,
    /// The chip revision is older than the image needs.
    ChipRevision,
    /// Another partition layout.
    Layout,
    /// The image does not fit the slot.
    TooLarge,
    /// Not newer than the running release.
    NotNewer,
    /// A lower security epoch than the Node has confirmed.
    EpochLower,
    /// The image would not read the stored state.
    StateSchema,
    /// The Hub speaks an older protocol than the image needs.
    HubProtocol,
}

impl Incompatible {
    /// The wire code, for a refusal.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Board => "wrong_board",
            Self::BoardRevision => "wrong_board_revision",
            Self::Chip => "wrong_chip",
            Self::ChipRevision => "chip_revision_too_old",
            Self::Layout => "wrong_layout",
            Self::TooLarge => "image_too_large",
            Self::NotNewer => "not_newer",
            Self::EpochLower => "security_epoch_lower",
            Self::StateSchema => "state_schema_older",
            Self::HubProtocol => "hub_protocol_too_old",
        }
    }
}

/// Whether a verified manifest may be installed on this Node.
///
/// # Errors
/// The first mismatch; see [`Incompatible`].
pub fn check_install(m: &Manifest, r: &Running<'_>) -> Result<(), Incompatible> {
    check_hardware(m, r)?;
    if m.release <= r.release {
        return Err(Incompatible::NotNewer);
    }
    if m.security_epoch < r.security_epoch {
        return Err(Incompatible::EpochLower);
    }
    if m.state_schema < r.state_schema {
        return Err(Incompatible::StateSchema);
    }
    if m.min_hub_protocol > r.hub_protocol {
        return Err(Incompatible::HubProtocol);
    }
    Ok(())
}

/// The hardware part of [`check_install`]: board, chip, layout and size.
///
/// # Errors
/// The first mismatch.
pub fn check_hardware(m: &Manifest, r: &Running<'_>) -> Result<(), Incompatible> {
    if m.board != r.board {
        return Err(Incompatible::Board);
    }
    if !m.board_revisions.is_empty()
        && !r
            .board_revision
            .is_some_and(|rev| m.board_revisions.iter().any(|x| x == rev))
    {
        return Err(Incompatible::BoardRevision);
    }
    if m.chip != r.chip {
        return Err(Incompatible::Chip);
    }
    if let (Some(need), Some(have)) = (m.min_chip_revision.as_deref(), r.chip_revision)
        && revision(have) < revision(need)
    {
        return Err(Incompatible::ChipRevision);
    }
    if m.layout != r.layout {
        return Err(Incompatible::Layout);
    }
    if m.size > r.slot_size {
        return Err(Incompatible::TooLarge);
    }
    Ok(())
}

/// `major.minor` as a pair; anything unreadable as `(0, 0)`.
fn revision(text: &str) -> (u32, u32) {
    let mut parts = text.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    (parts.next().unwrap_or(0), parts.next().unwrap_or(0))
}

/// Streaming SHA-256 of an image.
#[derive(Clone, Default)]
pub struct ImageDigest(Sha256);

impl ImageDigest {
    /// Adds bytes.
    pub fn update(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    /// The digest, lowercase hex.
    #[must_use]
    pub fn finish_hex(self) -> String {
        hex(&self.0.finalize())
    }
}

/// SHA-256 of bytes, lowercase hex.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// A firmware package as the Hub imports it: [`PACKAGE_MAGIC`], the length of
/// the signed manifest as 4 bytes little-endian, the signed manifest, the image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Package<'a> {
    /// The signed manifest JSON.
    pub signed: &'a [u8],
    /// The image.
    pub image: &'a [u8],
}

impl<'a> Package<'a> {
    /// Splits a package.
    ///
    /// # Errors
    /// When the magic or the length is wrong.
    pub fn parse(bytes: &'a [u8]) -> Result<Self, VerifyError> {
        let rest = bytes
            .strip_prefix(PACKAGE_MAGIC.as_slice())
            .ok_or(VerifyError::Malformed)?;
        let (len, rest) = rest
            .split_first_chunk::<4>()
            .ok_or(VerifyError::Malformed)?;
        let len = u32::from_le_bytes(*len) as usize;
        if len > MAX_SIGNED_BYTES || len > rest.len() {
            return Err(VerifyError::Malformed);
        }
        let (signed, image) = rest.split_at(len);
        Ok(Self { signed, image })
    }

    /// Builds the package bytes.
    #[must_use]
    pub fn encode(signed: &[u8], image: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(PACKAGE_MAGIC.len() + 4 + signed.len() + image.len());
        out.extend_from_slice(PACKAGE_MAGIC);
        out.extend_from_slice(&(signed.len() as u32).to_le_bytes());
        out.extend_from_slice(signed);
        out.extend_from_slice(image);
        out
    }
}

/// Why an image does not match its manifest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageError {
    /// Another length.
    Size,
    /// Another SHA-256.
    Hash,
}

impl ImageError {
    /// The wire code.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Size => "image_size_mismatch",
            Self::Hash => "image_hash_mismatch",
        }
    }
}

/// Checks a whole image against its manifest.
///
/// # Errors
/// On another length or hash.
pub fn check_image(m: &Manifest, image: &[u8]) -> Result<(), ImageError> {
    if image.len() != m.size as usize {
        return Err(ImageError::Size);
    }
    if sha256_hex(image) != m.sha256 {
        return Err(ImageError::Hash);
    }
    Ok(())
}

/// Lowercase hex.
#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(char::from(DIGITS[usize::from(b >> 4)]));
        out.push(char::from(DIGITS[usize::from(b & 0x0f)]));
    }
    out
}

/// Bytes from hex, upper or lower case; `None` for anything else.
#[must_use]
pub fn unhex(text: &str) -> Option<Vec<u8>> {
    fn digit(c: u8) -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    }
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| Some(digit(pair[0])? << 4 | digit(pair[1])?))
        .collect()
}

/// The bare host of a provisioned broker setting, which may be a host
/// (`192.168.1.5`) or a full URL (`mqtt://192.168.1.5:1883`). The download
/// comes from the same host on the Hub's Node-facing port, so the scheme, the
/// broker port and any path are dropped. IPv6 literals keep their brackets.
#[must_use]
pub fn broker_host(setting: &str) -> &str {
    let rest = setting.trim();
    let rest = rest.split_once("://").map_or(rest, |(_, r)| r);
    let rest = rest.split(['/', '?']).next().unwrap_or_default();
    let rest = rest.rsplit_once('@').map_or(rest, |(_, r)| r);
    if rest.starts_with('[') {
        return rest.find(']').map_or(rest, |end| &rest[..=end]);
    }
    rest.split(':').next().unwrap_or_default()
}

#[cfg(test)]
mod tests;
