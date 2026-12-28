//! Signing with fixed test keys, for tests of the Hub and the simulator only
//! (feature `test-signer`, never in a released binary). Real releases are signed
//! offline with OpenSSL by `scripts/firmware/firmware-release.py`.
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::{
    Algorithm, LAYOUT_TWO_SLOT, Manifest, PRODUCT, Package, SCHEMA, SLH_DSA_CONTEXT,
    SignatureEntry, SignedManifest, TrustStore, TrustedKey, hex, key_id, sha256_hex,
};

fn ed() -> ed25519_compact::KeyPair {
    ed25519_compact::KeyPair::from_seed(ed25519_compact::Seed::new([0x5a; 32]))
}

fn slh() -> slh_dsa::SigningKey<slh_dsa::Sha2_128s> {
    slh_dsa::SigningKey::slh_keygen_internal(&[0x11; 16], &[0x22; 16], &[0x33; 16])
}

/// The trust store of the test keys.
#[must_use]
pub fn trust() -> TrustStore {
    let ed = ed().pk.as_ref().to_vec();
    let slh = slh().as_ref().to_bytes().to_vec();
    TrustStore {
        required: vec![Algorithm::Ed25519, Algorithm::SlhDsaSha2_128s],
        keys: vec![
            TrustedKey {
                alg: Algorithm::Ed25519,
                key_id: key_id(&ed),
                public: hex(&ed),
                label: Some("test".into()),
            },
            TrustedKey {
                alg: Algorithm::SlhDsaSha2_128s,
                key_id: key_id(&slh),
                public: hex(&slh),
                label: Some("test".into()),
            },
        ],
    }
}

/// A manifest for `image` with the usual fields of a `devkitm1` release.
#[must_use]
pub fn manifest(board: &str, release: u32, image: &[u8]) -> Manifest {
    Manifest {
        schema: SCHEMA,
        product: PRODUCT.to_string(),
        version: alloc::format!("rhizo-node-test-r{release}"),
        release,
        security_epoch: 1,
        board: board.to_string(),
        board_revisions: Vec::new(),
        chip: "esp32c3".to_string(),
        min_chip_revision: None,
        layout: LAYOUT_TWO_SLOT,
        size: image.len() as u32,
        sha256: sha256_hex(image),
        min_hub_protocol: 1,
        state_schema: 1,
        signatures_required: vec![Algorithm::Ed25519, Algorithm::SlhDsaSha2_128s],
        build_id: Some("test".to_string()),
        git_commit: Some("0000000".to_string()),
        built_at: Some("2026-12-24T00:00:00Z".to_string()),
        notes: None,
        experimental: false,
    }
}

/// The signed manifest file, both signatures by the test keys.
///
/// # Panics
/// Never for a manifest that serialises.
#[must_use]
pub fn signed(m: &Manifest) -> Vec<u8> {
    let text: String = serde_json::to_string(m).unwrap_or_default();
    let t = trust();
    let ed_sig = ed().sk.sign(text.as_bytes(), None);
    let slh_sig = slh()
        .try_sign_with_context(text.as_bytes(), SLH_DSA_CONTEXT, None)
        .map(|s| s.to_bytes().to_vec())
        .unwrap_or_default();
    let s = SignedManifest {
        manifest: text,
        signatures: vec![
            SignatureEntry {
                alg: Algorithm::Ed25519,
                key_id: t.keys[0].key_id.clone(),
                value: hex(ed_sig.as_ref()),
            },
            SignatureEntry {
                alg: Algorithm::SlhDsaSha2_128s,
                key_id: t.keys[1].key_id.clone(),
                value: hex(&slh_sig),
            },
        ],
    };
    serde_json::to_vec(&s).unwrap_or_default()
}

/// A whole package as the Hub imports it.
#[must_use]
pub fn package(m: &Manifest, image: &[u8]) -> Vec<u8> {
    Package::encode(&signed(m), image)
}
