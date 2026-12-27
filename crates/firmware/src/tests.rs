//! One test per rule of M13-025 that needs no board.
use super::*;
use alloc::string::ToString;
use alloc::vec;
use std::sync::OnceLock;

/// A manifest signed by OpenSSL with throwaway keys
/// (`tests/vectors/openssl.json`).
fn vector() -> &'static serde_json::Value {
    static V: OnceLock<serde_json::Value> = OnceLock::new();
    V.get_or_init(|| serde_json::from_str(include_str!("../tests/vectors/openssl.json")).unwrap())
}

fn openssl() -> (SignedManifest, TrustStore) {
    let v = vector();
    (
        serde_json::from_value(v["signed"].clone()).unwrap(),
        serde_json::from_value(v["trust"].clone()).unwrap(),
    )
}

/// Keys made from fixed seeds, for manifests a test changes before signing.
struct Signer {
    ed: ed25519_compact::KeyPair,
    slh: slh_dsa::SigningKey<slh_dsa::Sha2_128s>,
}

fn signer() -> &'static Signer {
    static S: OnceLock<Signer> = OnceLock::new();
    S.get_or_init(|| Signer {
        ed: ed25519_compact::KeyPair::from_seed(ed25519_compact::Seed::new([7; 32])),
        slh: slh_dsa::SigningKey::slh_keygen_internal(&[1; 16], &[2; 16], &[3; 16]),
    })
}

fn trust() -> TrustStore {
    let s = signer();
    let ed = s.ed.pk.as_ref().to_vec();
    let slh = s.slh.as_ref().to_bytes().to_vec();
    TrustStore {
        required: vec![Algorithm::Ed25519, Algorithm::SlhDsaSha2_128s],
        keys: vec![
            TrustedKey {
                alg: Algorithm::Ed25519,
                key_id: key_id(&ed),
                public: hex(&ed),
                label: None,
            },
            TrustedKey {
                alg: Algorithm::SlhDsaSha2_128s,
                key_id: key_id(&slh),
                public: hex(&slh),
                label: None,
            },
        ],
    }
}

fn manifest() -> Manifest {
    Manifest {
        schema: SCHEMA,
        product: PRODUCT.to_string(),
        version: "rhizo-node-0.1.7".to_string(),
        release: 10,
        security_epoch: 1,
        board: "devkitm1".to_string(),
        board_revisions: Vec::new(),
        chip: "esp32c3".to_string(),
        min_chip_revision: Some("0.3".to_string()),
        layout: LAYOUT_TWO_SLOT,
        size: 5,
        sha256: sha256_hex(b"hello"),
        min_hub_protocol: 1,
        state_schema: 1,
        signatures_required: vec![Algorithm::Ed25519, Algorithm::SlhDsaSha2_128s],
        build_id: None,
        git_commit: None,
        built_at: None,
        notes: None,
        experimental: false,
    }
}

fn sign_with(m: &Manifest, context: &[u8]) -> SignedManifest {
    let s = signer();
    let text = serde_json::to_string(m).unwrap();
    let ed = s.ed.sk.sign(text.as_bytes(), None);
    let slh = s
        .slh
        .try_sign_with_context(text.as_bytes(), context, None)
        .unwrap();
    let t = trust();
    SignedManifest {
        manifest: text,
        signatures: vec![
            SignatureEntry {
                alg: Algorithm::Ed25519,
                key_id: t.keys[0].key_id.clone(),
                value: hex(ed.as_ref()),
            },
            SignatureEntry {
                alg: Algorithm::SlhDsaSha2_128s,
                key_id: t.keys[1].key_id.clone(),
                value: hex(&slh.to_bytes()),
            },
        ],
    }
}

fn signed() -> &'static SignedManifest {
    static S: OnceLock<SignedManifest> = OnceLock::new();
    S.get_or_init(|| sign_with(&manifest(), SLH_DSA_CONTEXT))
}

fn running() -> Running<'static> {
    Running {
        board: "devkitm1",
        board_revision: None,
        chip: "esp32c3",
        chip_revision: Some("1.1"),
        layout: LAYOUT_TWO_SLOT,
        slot_size: 0x1e_0000,
        release: 9,
        security_epoch: 1,
        state_schema: 1,
        hub_protocol: 1,
    }
}

#[test]
fn openssl_signatures_verify_with_rustcrypto() {
    let (s, t) = openssl();
    let m = verify_parsed(&s, &t).unwrap();
    assert_eq!(m.notes.as_deref(), Some("OpenSSL test vector"));
    assert_eq!(check_image(&m, b"hello"), Ok(()));
}

#[test]
fn an_openssl_signature_with_another_context_is_refused() {
    let (mut s, t) = openssl();
    s.signatures[1].value = vector()["slh_other_context"].as_str().unwrap().to_string();
    assert_eq!(verify_parsed(&s, &t), Err(VerifyError::BadSignature));
}

#[test]
fn a_signature_with_another_context_is_refused() {
    let s = sign_with(&manifest(), b"rhizo-edge/something-else/v1");
    assert_eq!(verify_parsed(&s, &trust()), Err(VerifyError::BadSignature));
}

#[test]
fn a_changed_byte_in_the_manifest_is_refused() {
    let mut s = signed().clone();
    s.manifest = s.manifest.replace("\"release\":10", "\"release\":11");
    assert_eq!(verify_parsed(&s, &trust()), Err(VerifyError::BadSignature));
}

#[test]
fn a_changed_byte_in_the_image_is_refused() {
    let m = verify_parsed(signed(), &trust()).unwrap();
    assert_eq!(check_image(&m, b"hellp"), Err(ImageError::Hash));
    assert_eq!(check_image(&m, b"hello!"), Err(ImageError::Size));
}

#[test]
fn one_of_two_signatures_is_refused() {
    for keep in 0..2 {
        let mut s = signed().clone();
        s.signatures.retain(|_| false);
        s.signatures.push(signed().signatures[keep].clone());
        assert_eq!(
            verify_parsed(&s, &trust()),
            Err(VerifyError::MissingAlgorithm)
        );
    }
}

#[test]
fn no_signature_unknown_algorithm_unknown_key_and_wrong_key_use_are_refused() {
    let t = trust();
    let mut s = signed().clone();
    s.signatures.clear();
    assert_eq!(verify_parsed(&s, &t), Err(VerifyError::NoSignatures));

    let mut s = signed().clone();
    s.signatures[0].alg = Algorithm::Unknown;
    assert_eq!(verify_parsed(&s, &t), Err(VerifyError::UnknownAlgorithm));
    let parsed: SignatureEntry =
        serde_json::from_str(r#"{"alg":"rsa-pss","key_id":"x","value":"00"}"#).unwrap();
    assert_eq!(parsed.alg, Algorithm::Unknown);

    let mut s = signed().clone();
    s.signatures[0].key_id = "0011223344556677".to_string();
    assert_eq!(verify_parsed(&s, &t), Err(VerifyError::UnknownKey));

    // The Ed25519 key named for an SLH-DSA signature.
    let mut s = signed().clone();
    s.signatures[1].key_id = t.keys[0].key_id.clone();
    assert_eq!(verify_parsed(&s, &t), Err(VerifyError::WrongKeyAlgorithm));
}

#[test]
fn two_signatures_by_the_same_key_are_refused() {
    let mut s = signed().clone();
    let again = s.signatures[0].clone();
    s.signatures.push(again);
    assert_eq!(verify_parsed(&s, &trust()), Err(VerifyError::DuplicateKey));
}

#[test]
fn keys_in_the_manifest_are_never_trusted() {
    // A manifest that carries a key field of its own is judged only by the
    // trust store: an attacker key there changes nothing.
    let mut m = manifest();
    m.notes = Some(r#"{"public":"ff"}"#.to_string());
    let attacker = ed25519_compact::KeyPair::from_seed(ed25519_compact::Seed::new([9; 32]));
    let mut s = sign_with(&m, SLH_DSA_CONTEXT);
    s.signatures[0].value = hex(attacker.sk.sign(s.manifest.as_bytes(), None).as_ref());
    assert_eq!(verify_parsed(&s, &trust()), Err(VerifyError::BadSignature));
}

#[test]
fn a_manifest_that_asks_for_fewer_algorithms_is_refused() {
    let mut m = manifest();
    m.signatures_required = vec![Algorithm::Ed25519];
    let s = sign_with(&m, SLH_DSA_CONTEXT);
    assert_eq!(
        verify_parsed(&s, &trust()),
        Err(VerifyError::RequiredSetShrinks)
    );
}

#[test]
fn an_empty_trust_store_refuses_everything() {
    let t = TrustStore {
        required: vec![Algorithm::Ed25519, Algorithm::SlhDsaSha2_128s],
        keys: Vec::new(),
    };
    assert_eq!(verify_parsed(signed(), &t), Err(VerifyError::NoTrustStore));
}

#[test]
fn the_built_in_trust_store_parses_and_holds_both_algorithms() {
    let t = TrustStore::built_in();
    assert!(t.is_usable(), "crates/firmware/keys/trust.json lacks a key");
    for k in &t.keys {
        assert_eq!(key_id(&unhex(&k.public).unwrap()), k.key_id);
    }
}

#[test]
fn install_rules() {
    let m = manifest();
    assert_eq!(check_install(&m, &running()), Ok(()));
    let refuse = |change: fn(&mut Running<'static>), why| {
        let mut r = running();
        change(&mut r);
        assert_eq!(check_install(&m, &r), Err(why));
    };
    refuse(|r| r.board = "xiao-esp32c6", Incompatible::Board);
    refuse(|r| r.chip = "esp32c6", Incompatible::Chip);
    refuse(
        |r| r.chip_revision = Some("0.2"),
        Incompatible::ChipRevision,
    );
    refuse(|r| r.layout = 1, Incompatible::Layout);
    refuse(|r| r.slot_size = 4, Incompatible::TooLarge);
    refuse(|r| r.release = 10, Incompatible::NotNewer);
    refuse(|r| r.release = 11, Incompatible::NotNewer);
    refuse(|r| r.security_epoch = 2, Incompatible::EpochLower);
    refuse(|r| r.state_schema = 2, Incompatible::StateSchema);
    refuse(|r| r.hub_protocol = 0, Incompatible::HubProtocol);
    let mut m = manifest();
    m.board_revisions = vec!["1.0".to_string()];
    assert_eq!(
        check_install(&m, &running()),
        Err(Incompatible::BoardRevision)
    );
}

#[test]
fn a_package_round_trips_and_a_broken_one_is_refused() {
    let bytes = Package::encode(b"{}", b"image");
    let p = Package::parse(&bytes).unwrap();
    assert_eq!((p.signed, p.image), (&b"{}"[..], &b"image"[..]));
    assert_eq!(Package::parse(b"RHZFW0\n"), Err(VerifyError::Malformed));
    let mut long = bytes.clone();
    long[7..11].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(Package::parse(&long), Err(VerifyError::Malformed));
}

#[test]
fn hex_round_trips() {
    assert_eq!(
        unhex(&hex(&[0, 1, 0xab, 0xff])).unwrap(),
        vec![0, 1, 0xab, 0xff]
    );
    assert!(unhex("abc").is_none());
    assert!(unhex("zz").is_none());
}

/// The update lifecycle with a fake slot (M13-027 scenarios without hardware).
mod update_flow {
    use super::*;
    use crate::update::*;
    use rhizo_mqtt_contract::payload::{
        FirmwareDownload, ManageAction, ManageCommand, UpdateReport, UpdateState,
    };
    use rhizo_mqtt_contract::{CommandId, UtcMillis};

    const NOW: UtcMillis = UtcMillis(1_800_000_000_000);

    #[derive(Debug, Default)]
    struct Slot {
        running: u8,
        next: Option<u8>,
        next_trial: bool,
        pending: bool,
        other_valid: bool,
        begun: bool,
        written: Vec<u8>,
        aborts: u32,
        rejected: bool,
        confirmed: bool,
        broken_finish: bool,
    }
    impl FirmwareSlot for Slot {
        fn inactive_size(&self) -> u32 {
            0x1e_0000
        }
        fn begin(&mut self, _size: u32) -> Result<(), SlotError> {
            self.begun = true;
            self.written.clear();
            Ok(())
        }
        fn write(&mut self, bytes: &[u8]) -> Result<(), SlotError> {
            self.written.extend_from_slice(bytes);
            Ok(())
        }
        fn finish(&mut self) -> Result<(), SlotError> {
            if self.broken_finish {
                Err(SlotError("image_check_failed"))
            } else {
                Ok(())
            }
        }
        fn abort(&mut self) {
            self.aborts += 1;
            self.begun = false;
        }
        fn activate(&mut self) -> Result<(), SlotError> {
            self.next = Some(1 - self.running);
            self.next_trial = true;
            Ok(())
        }
        fn confirm(&mut self) -> Result<(), SlotError> {
            self.pending = false;
            self.confirmed = true;
            Ok(())
        }
        fn reject(&mut self) -> Result<(), SlotError> {
            self.rejected = true;
            Ok(())
        }
        fn pending_verify(&self) -> bool {
            self.pending
        }
        fn other_valid(&self) -> bool {
            self.other_valid
        }
        fn select_other(&mut self) -> Result<(), SlotError> {
            self.next = Some(1 - self.running);
            self.next_trial = false;
            Ok(())
        }
        fn running_slot(&self) -> String {
            alloc::format!("ota_{}", self.running)
        }
    }
    impl Slot {
        /// A start: the selected slot runs on trial; a rejected or crashed
        /// trial image goes back to the other one, like the ESP-IDF bootloader.
        fn restart(&mut self) {
            if self.rejected || (self.pending && !self.confirmed) {
                self.running = 1 - self.running;
                self.pending = false;
                self.rejected = false;
            } else if let Some(n) = self.next.take() {
                self.pending = self.next_trial;
                self.running = n;
                self.other_valid = true;
            }
            self.next = None;
            self.confirmed = false;
            self.begun = false;
        }
    }

    #[derive(Debug, Default)]
    struct Store {
        record: Option<OtaRecord>,
        writes: u32,
    }
    impl RecordStore for Store {
        fn load_record(&self) -> Option<OtaRecord> {
            self.record.clone()
        }
        fn store_record(&mut self, record: &OtaRecord) -> Result<(), SlotError> {
            self.record = Some(record.clone());
            self.writes += 1;
            Ok(())
        }
    }

    fn image() -> Vec<u8> {
        (0..100_000u32).map(|i| (i % 251) as u8).collect()
    }

    fn release_manifest(release: u32, board: &str) -> Manifest {
        let img = image();
        let mut m = manifest();
        m.release = release;
        m.board = board.to_string();
        m.size = img.len() as u32;
        m.sha256 = sha256_hex(&img);
        m.version = alloc::format!("rhizo-node-r{release}");
        m
    }

    fn signed_bytes(m: &Manifest) -> Vec<u8> {
        serde_json::to_vec(&sign_with(m, SLH_DSA_CONTEXT)).unwrap()
    }

    fn good() -> &'static Vec<u8> {
        static B: OnceLock<Vec<u8>> = OnceLock::new();
        B.get_or_init(|| signed_bytes(&release_manifest(10, "devkitm1")))
    }

    fn command(n: u8, action: ManageAction, signed: &[u8], release: u32) -> ManageCommand {
        ManageCommand {
            command_id: CommandId::from_uuid(uuid_n(n)),
            action,
            update: (action == ManageAction::Update).then(|| FirmwareDownload {
                release_id: "devkitm1-r10".into(),
                version: alloc::format!("rhizo-node-r{release}"),
                release,
                size: image().len() as u32,
                manifest_sha256: sha256_hex(signed),
                port: 8091,
                manifest_path: "/ingest/v1/firmware/x/manifest".into(),
                image_path: "/ingest/v1/firmware/x/image".into(),
                token: "t".into(),
            }),
            log_level: None,
            issued_at_ms: NOW,
            expires_at_ms: UtcMillis(NOW.0 + 120_000),
        }
    }

    fn uuid_n(n: u8) -> uuid::Uuid {
        uuid::Uuid::from_bytes([n; 16])
    }

    const OLD: Image<'static> = Image {
        version: "rhizo-node-r9",
        release: 9,
    };
    const NEW: Image<'static> = Image {
        version: "rhizo-node-r10",
        release: 10,
    };
    const IDLE: Activity = Activity {
        pump_on: false,
        dose_open: false,
    };
    const HEALTHY: Health = Health {
        state_ok: true,
        mqtt_connected: true,
        hub_time: true,
    };

    fn updater(store: &mut Store, slot: &Slot, running: Image<'_>) -> Updater {
        Updater::boot(store, slot, running, trust(), 0)
    }

    fn state(u: &Updater) -> (UpdateState, Option<String>) {
        let r: UpdateReport = u.report().unwrap();
        (r.state, r.reason)
    }

    /// Accepts, downloads and selects; returns the updater before the restart.
    fn install(store: &mut Store, slot: &mut Slot, signed: &[u8]) -> Result<Updater, &'static str> {
        let mut u = updater(store, slot, OLD);
        let d = u.command(
            &command(1, ManageAction::Update, signed, 10),
            Some(NOW),
            0,
            IDLE,
            OLD,
            store,
            slot,
        );
        assert!(matches!(d, Decision::Download(_)), "{d:?}");
        assert!(u.blocks_pump());
        u.manifest(signed, &running(), store, slot)?;
        for piece in image().chunks(4096) {
            u.chunk(piece, store, slot)?;
        }
        u.image_done(OLD, store, slot)?;
        Ok(u)
    }

    #[test]
    fn a_successful_update_confirms_after_the_self_test() {
        let (mut store, mut slot) = (Store::default(), Slot::default());
        let u = install(&mut store, &mut slot, good()).unwrap();
        assert_eq!(state(&u).0, UpdateState::Restarting);
        assert_eq!(slot.written, image());
        slot.restart();
        let mut u = updater(&mut store, &slot, NEW);
        assert!(
            u.on_trial() && u.blocks_pump(),
            "the pump stays disabled on trial"
        );
        let unhealthy = Health {
            hub_time: false,
            ..HEALTHY
        };
        assert_eq!(
            u.tick(Some(NOW), 1000, unhealthy, &mut store, &mut slot),
            Tick::Nothing
        );
        assert_eq!(
            u.tick(Some(NOW), 2000, HEALTHY, &mut store, &mut slot),
            Tick::Changed
        );
        assert!(slot.confirmed && !u.blocks_pump());
        assert_eq!(state(&u), (UpdateState::Confirmed, None));
        let record = store.record.clone().unwrap();
        assert_eq!(record.previous.unwrap().release, 9);
        assert!(record.trial.is_none());
    }

    #[test]
    fn an_incompatible_release_is_refused_before_anything_is_written() {
        let (mut store, mut slot) = (Store::default(), Slot::default());
        let other = signed_bytes(&release_manifest(10, "xiao-esp32c6"));
        assert_eq!(
            install(&mut store, &mut slot, &other).err(),
            Some("wrong_board")
        );
        assert!(!slot.begun && slot.written.is_empty());
        let u = updater(&mut store, &slot, OLD);
        assert_eq!(
            state(&u),
            (UpdateState::Refused, Some("wrong_board".into()))
        );
        assert!(!u.blocks_pump());
    }

    #[test]
    fn a_bad_signature_or_a_changed_manifest_is_refused() {
        let (mut store, mut slot) = (Store::default(), Slot::default());
        let mut forged: SignedManifest = serde_json::from_slice(good()).unwrap();
        forged.manifest = forged.manifest.replace("r10", "r11");
        let forged = serde_json::to_vec(&forged).unwrap();
        assert_eq!(
            install(&mut store, &mut slot, &forged).err(),
            Some("signature_invalid")
        );
        assert!(slot.written.is_empty());
    }

    #[test]
    fn a_manifest_other_than_the_one_the_hub_named_is_refused() {
        let (mut store, mut slot) = (Store::default(), Slot::default());
        let mut u = updater(&mut store, &slot, OLD);
        let _ = u.command(
            &command(1, ManageAction::Update, good(), 10),
            Some(NOW),
            0,
            IDLE,
            OLD,
            &mut store,
            &mut slot,
        );
        let other = signed_bytes(&release_manifest(11, "devkitm1"));
        assert_eq!(
            u.manifest(&other, &running(), &mut store, &mut slot),
            Err("manifest_hash_mismatch")
        );
    }

    #[test]
    fn a_corrupted_image_fails_and_leaves_the_running_image_selected() {
        let (mut store, mut slot) = (Store::default(), Slot::default());
        let mut u = updater(&mut store, &slot, OLD);
        let _ = u.command(
            &command(1, ManageAction::Update, good(), 10),
            Some(NOW),
            0,
            IDLE,
            OLD,
            &mut store,
            &mut slot,
        );
        u.manifest(good(), &running(), &mut store, &mut slot)
            .unwrap();
        let mut bad = image();
        bad[500] ^= 1;
        for piece in bad.chunks(4096) {
            u.chunk(piece, &mut store, &mut slot).unwrap();
        }
        assert_eq!(
            u.image_done(OLD, &mut store, &mut slot),
            Err("image_hash_mismatch")
        );
        assert!(slot.next.is_none() && slot.aborts == 1 && !u.blocks_pump());
        assert_eq!(state(&u).0, UpdateState::Failed);
        assert!(store.record.as_ref().unwrap().trial.is_none());
    }

    #[test]
    fn an_interrupted_download_fails_and_a_new_command_starts_from_zero() {
        let (mut store, mut slot) = (Store::default(), Slot::default());
        let mut u = updater(&mut store, &slot, OLD);
        let _ = u.command(
            &command(1, ManageAction::Update, good(), 10),
            Some(NOW),
            0,
            IDLE,
            OLD,
            &mut store,
            &mut slot,
        );
        u.manifest(good(), &running(), &mut store, &mut slot)
            .unwrap();
        u.chunk(&image()[..4096], &mut store, &mut slot).unwrap();
        u.fail("connection_lost", &mut store, &mut slot);
        assert_eq!(
            state(&u),
            (UpdateState::Failed, Some("connection_lost".into()))
        );
        assert!(slot.next.is_none() && !u.blocks_pump());
        let d = u.command(
            &command(2, ManageAction::Update, good(), 10),
            Some(NOW),
            0,
            IDLE,
            OLD,
            &mut store,
            &mut slot,
        );
        assert!(matches!(d, Decision::Download(_)));
        u.manifest(good(), &running(), &mut store, &mut slot)
            .unwrap();
        assert!(
            slot.written.is_empty(),
            "the slot is written from its start again"
        );
    }

    #[test]
    fn a_power_loss_while_downloading_restarts_on_the_old_image() {
        let (mut store, mut slot) = (Store::default(), Slot::default());
        let mut u = updater(&mut store, &slot, OLD);
        let _ = u.command(
            &command(1, ManageAction::Update, good(), 10),
            Some(NOW),
            0,
            IDLE,
            OLD,
            &mut store,
            &mut slot,
        );
        u.manifest(good(), &running(), &mut store, &mut slot)
            .unwrap();
        u.chunk(&image()[..4096], &mut store, &mut slot).unwrap();
        slot.restart();
        let u = updater(&mut store, &slot, OLD);
        assert!(!u.blocks_pump() && slot.running == 0);
        // The Hub learns the end at once instead of waiting for silence.
        let report = u.report().unwrap();
        assert_eq!(report.state, UpdateState::Failed);
        assert_eq!(report.reason.as_deref(), Some("interrupted"));
    }

    #[test]
    fn a_repeated_command_does_nothing_again() {
        let (mut store, mut slot) = (Store::default(), Slot::default());
        let mut u = updater(&mut store, &slot, OLD);
        let c = command(1, ManageAction::Update, good(), 10);
        assert!(matches!(
            u.command(&c, Some(NOW), 0, IDLE, OLD, &mut store, &mut slot),
            Decision::Download(_)
        ));
        assert_eq!(
            u.command(&c, Some(NOW), 0, IDLE, OLD, &mut store, &mut slot),
            Decision::Repeat
        );
        // The ids survive a restart.
        let mut u = updater(&mut store, &slot, OLD);
        assert_eq!(
            u.command(&c, Some(NOW), 0, IDLE, OLD, &mut store, &mut slot),
            Decision::Repeat
        );
        // A second update while one runs is refused.
        let mut u2 = updater(&mut Store::default(), &slot, OLD);
        let _ = u2.command(&c, Some(NOW), 0, IDLE, OLD, &mut store, &mut slot);
        let d = u2.command(
            &command(2, ManageAction::Update, good(), 10),
            Some(NOW),
            0,
            IDLE,
            OLD,
            &mut store,
            &mut slot,
        );
        assert_eq!(d, Decision::Refused("update_running"));
        assert_eq!(
            state(&u2).0,
            UpdateState::Accepted,
            "the running update keeps its report"
        );
    }

    #[test]
    fn an_update_is_refused_while_watering_late_or_unsynchronised_or_older() {
        let (mut store, mut slot) = (Store::default(), Slot::default());
        let mut u = updater(&mut store, &slot, OLD);
        let busy = Activity {
            pump_on: true,
            dose_open: true,
        };
        let mut n = 0;
        let mut try_with = |u: &mut Updater, now, activity, release| {
            n += 1;
            u.command(
                &command(n, ManageAction::Update, good(), release),
                now,
                0,
                activity,
                OLD,
                &mut store,
                &mut slot,
            )
        };
        assert_eq!(
            try_with(&mut u, Some(NOW), busy, 10),
            Decision::Refused("pump_running")
        );
        let open = Activity {
            pump_on: false,
            dose_open: true,
        };
        assert_eq!(
            try_with(&mut u, Some(NOW), open, 10),
            Decision::Refused("dose_open")
        );
        assert_eq!(
            try_with(&mut u, None, IDLE, 10),
            Decision::Refused("clock_unsynced")
        );
        assert_eq!(
            try_with(&mut u, Some(UtcMillis(NOW.0 + 120_001)), IDLE, 10),
            Decision::Refused("expired")
        );
        assert_eq!(
            try_with(&mut u, Some(NOW), IDLE, 9),
            Decision::Refused("not_newer")
        );
        assert!(!u.blocks_pump());
    }

    #[test]
    fn a_failed_self_test_returns_to_the_old_image_and_says_why() {
        let (mut store, mut slot) = (Store::default(), Slot::default());
        install(&mut store, &mut slot, good()).unwrap();
        slot.restart();
        let mut u = updater(&mut store, &slot, NEW);
        let no_hub = Health {
            hub_time: false,
            ..HEALTHY
        };
        assert_eq!(
            u.tick(Some(NOW), TRIAL_LIMIT_MS, no_hub, &mut store, &mut slot),
            Tick::Nothing
        );
        assert_eq!(
            u.tick(Some(NOW), TRIAL_LIMIT_MS + 1, no_hub, &mut store, &mut slot),
            Tick::Restart
        );
        assert!(slot.rejected);
        slot.restart();
        let u = updater(&mut store, &slot, OLD);
        assert_eq!(
            state(&u),
            (UpdateState::RolledBack, Some("trial_timeout".into()))
        );
        assert!(!u.blocks_pump() && slot.running == 0);
    }

    #[test]
    fn unreadable_stored_state_fails_the_self_test_at_once() {
        let (mut store, mut slot) = (Store::default(), Slot::default());
        install(&mut store, &mut slot, good()).unwrap();
        slot.restart();
        let mut u = updater(&mut store, &slot, NEW);
        let broken = Health {
            state_ok: false,
            ..HEALTHY
        };
        assert_eq!(
            u.tick(Some(NOW), 10, broken, &mut store, &mut slot),
            Tick::Restart
        );
        assert_eq!(
            state(&u),
            (UpdateState::RolledBack, Some("state_unreadable".into()))
        );
    }

    #[test]
    fn a_crash_of_the_new_image_is_rolled_back_by_the_bootloader() {
        let (mut store, mut slot) = (Store::default(), Slot::default());
        install(&mut store, &mut slot, good()).unwrap();
        slot.restart();
        let _ = updater(&mut store, &slot, NEW);
        slot.restart(); // a panic or watchdog before the confirmation
        let u = updater(&mut store, &slot, OLD);
        assert_eq!(
            state(&u),
            (
                UpdateState::RolledBack,
                Some("new_image_did_not_start".into())
            )
        );
    }

    #[test]
    fn a_rollback_returns_to_the_confirmed_previous_image_once() {
        let (mut store, mut slot) = (Store::default(), Slot::default());
        let mut u = updater(&mut store, &slot, OLD);
        let d = u.command(
            &command(7, ManageAction::Rollback, &[], 0),
            Some(NOW),
            0,
            IDLE,
            OLD,
            &mut store,
            &mut slot,
        );
        assert_eq!(d, Decision::Refused("no_previous_image"));
        install(&mut store, &mut slot, good()).unwrap();
        slot.restart();
        let mut u = updater(&mut store, &slot, NEW);
        u.tick(Some(NOW), 1, HEALTHY, &mut store, &mut slot);
        slot.restart();
        let mut u = updater(&mut store, &slot, NEW);
        let busy = Activity {
            pump_on: true,
            dose_open: false,
        };
        let d = u.command(
            &command(8, ManageAction::Rollback, &[], 0),
            Some(NOW),
            0,
            busy,
            NEW,
            &mut store,
            &mut slot,
        );
        assert_eq!(d, Decision::Refused("pump_running"));
        let d = u.command(
            &command(9, ManageAction::Rollback, &[], 0),
            Some(NOW),
            0,
            IDLE,
            NEW,
            &mut store,
            &mut slot,
        );
        assert_eq!(d, Decision::Restart);
        slot.restart();
        let mut u = updater(&mut store, &slot, OLD);
        assert_eq!(
            state(&u),
            (UpdateState::RolledBack, Some("requested".into()))
        );
        let d = u.command(
            &command(10, ManageAction::Rollback, &[], 0),
            Some(NOW),
            0,
            IDLE,
            OLD,
            &mut store,
            &mut slot,
        );
        assert_eq!(d, Decision::Refused("no_previous_image"));
    }

    #[test]
    fn a_rollback_that_comes_back_on_the_same_image_is_failed() {
        let (mut store, mut slot) = (Store::default(), Slot::default());
        install(&mut store, &mut slot, good()).unwrap();
        slot.restart();
        let mut u = updater(&mut store, &slot, NEW);
        u.tick(Some(NOW), 1, HEALTHY, &mut store, &mut slot);
        slot.restart();
        let mut u = updater(&mut store, &slot, NEW);
        let d = u.command(
            &command(9, ManageAction::Rollback, &[], 0),
            Some(NOW),
            0,
            IDLE,
            NEW,
            &mut store,
            &mut slot,
        );
        assert_eq!(d, Decision::Restart);
        // Measured on a Pico 2 W: the restart came back on the new image.
        let u = updater(&mut store, &slot, NEW);
        assert_eq!(
            state(&u),
            (UpdateState::Failed, Some("rollback_did_not_start".into()))
        );
        // And it stays failed on later starts.
        let u = updater(&mut store, &slot, NEW);
        assert_eq!(
            state(&u),
            (UpdateState::Failed, Some("rollback_did_not_start".into()))
        );
    }

    #[test]
    fn no_rollback_into_a_slot_a_failed_download_overwrote() {
        let (mut store, mut slot) = (Store::default(), Slot::default());
        install(&mut store, &mut slot, good()).unwrap();
        slot.restart();
        let mut u = updater(&mut store, &slot, NEW);
        u.tick(Some(NOW), 1, HEALTHY, &mut store, &mut slot);
        assert!(store.record.as_ref().unwrap().previous.is_some());
        let newer = signed_bytes(&release_manifest(11, "devkitm1"));
        let _ = u.command(
            &command(5, ManageAction::Update, &newer, 11),
            Some(NOW),
            0,
            IDLE,
            NEW,
            &mut store,
            &mut slot,
        );
        u.manifest(&newer, &running_r10(), &mut store, &mut slot)
            .unwrap();
        u.fail("connection_lost", &mut store, &mut slot);
        let d = u.command(
            &command(6, ManageAction::Rollback, &[], 0),
            Some(NOW),
            0,
            IDLE,
            NEW,
            &mut store,
            &mut slot,
        );
        assert_eq!(d, Decision::Refused("no_previous_image"));
    }

    fn running_r10() -> Running<'static> {
        let mut r = running();
        r.release = 10;
        r
    }

    #[test]
    fn a_download_can_be_cancelled_but_not_after_the_slot_is_selected() {
        let (mut store, mut slot) = (Store::default(), Slot::default());
        let mut u = updater(&mut store, &slot, OLD);
        let _ = u.command(
            &command(1, ManageAction::Update, good(), 10),
            Some(NOW),
            0,
            IDLE,
            OLD,
            &mut store,
            &mut slot,
        );
        u.manifest(good(), &running(), &mut store, &mut slot)
            .unwrap();
        let d = u.command(
            &command(2, ManageAction::CancelUpdate, &[], 0),
            Some(NOW),
            0,
            IDLE,
            OLD,
            &mut store,
            &mut slot,
        );
        assert_eq!(d, Decision::Cancelled);
        assert_eq!(state(&u).0, UpdateState::Cancelled);
        install(&mut Store::default(), &mut slot, good()).unwrap();
        slot.restart();
        let mut u = updater(&mut store, &slot, NEW);
        assert!(u.on_trial() || store.record.as_ref().unwrap().trial.is_none());
        let d = u.command(
            &command(3, ManageAction::CancelUpdate, &[], 0),
            Some(NOW),
            0,
            IDLE,
            NEW,
            &mut store,
            &mut slot,
        );
        assert!(matches!(d, Decision::Refused(_)));
    }

    #[test]
    fn a_slow_download_times_out() {
        let (mut store, mut slot) = (Store::default(), Slot::default());
        let mut u = updater(&mut store, &slot, OLD);
        let _ = u.command(
            &command(1, ManageAction::Update, good(), 10),
            Some(NOW),
            0,
            IDLE,
            OLD,
            &mut store,
            &mut slot,
        );
        assert_eq!(
            u.tick(
                Some(NOW),
                DOWNLOAD_LIMIT_MS + 1,
                HEALTHY,
                &mut store,
                &mut slot
            ),
            Tick::Changed
        );
        assert_eq!(
            state(&u),
            (UpdateState::Failed, Some("download_timeout".into()))
        );
    }

    #[test]
    fn an_unknown_action_is_refused_and_diagnostics_are_rate_limited() {
        let (mut store, mut slot) = (Store::default(), Slot::default());
        let mut u = updater(&mut store, &slot, OLD);
        let d = u.command(
            &command(1, ManageAction::Unknown, &[], 0),
            Some(NOW),
            0,
            IDLE,
            OLD,
            &mut store,
            &mut slot,
        );
        assert_eq!(d, Decision::Refused("unsupported"));
        let d = u.command(
            &command(2, ManageAction::Diagnostics, &[], 0),
            Some(NOW),
            0,
            IDLE,
            OLD,
            &mut store,
            &mut slot,
        );
        assert_eq!(d, Decision::Diagnostics);
        let d = u.command(
            &command(3, ManageAction::Diagnostics, &[], 0),
            Some(NOW),
            30_000,
            IDLE,
            OLD,
            &mut store,
            &mut slot,
        );
        assert_eq!(d, Decision::DiagnosticsLater);
    }

    #[test]
    fn identify_is_answered_once_and_a_repeat_does_nothing_again() {
        let (mut store, mut slot) = (Store::default(), Slot::default());
        let mut u = updater(&mut store, &slot, OLD);
        let writes = store.writes;
        let ask = |u: &mut Updater, store: &mut Store, slot: &mut Slot| {
            u.command(
                &command(7, ManageAction::Identify, &[], 0),
                Some(NOW),
                0,
                IDLE,
                OLD,
                store,
                slot,
            )
        };
        assert_eq!(ask(&mut u, &mut store, &mut slot), Decision::Identify);
        assert_eq!(ask(&mut u, &mut store, &mut slot), Decision::Repeat);
        assert_eq!(store.writes, writes, "identify stores nothing");
        // Even during a dose: it touches no actuator.
        let d = u.command(
            &command(8, ManageAction::Identify, &[], 0),
            Some(NOW),
            0,
            Activity {
                pump_on: true,
                dose_open: true,
            },
            OLD,
            &mut store,
            &mut slot,
        );
        assert_eq!(d, Decision::Identify);
    }

    #[test]
    fn an_image_without_a_trust_store_refuses_every_update() {
        let (mut store, mut slot) = (Store::default(), Slot::default());
        let empty = TrustStore {
            required: vec![Algorithm::Ed25519],
            keys: Vec::new(),
        };
        let mut u = Updater::boot(&mut store, &slot, OLD, empty, 0);
        let d = u.command(
            &command(1, ManageAction::Update, good(), 10),
            Some(NOW),
            0,
            IDLE,
            OLD,
            &mut store,
            &mut slot,
        );
        assert_eq!(d, Decision::Refused("trust_store_empty"));
    }

    #[test]
    fn the_release_number_parses_at_compile_time() {
        // A build without the variable is release 0, older than any signed one.
        use crate::update::parse_release;
        assert_eq!(parse_release(None), 0);
        assert_eq!(parse_release(Some("513000")), 513_000);
        assert_eq!(parse_release(Some("12x")), 0);
    }
}

mod restart_flow {
    use super::*;
    use crate::update::*;
    use rhizo_mqtt_contract::payload::{ManageAction, ManageCommand, UpdateState};
    use rhizo_mqtt_contract::{CommandId, UtcMillis};

    #[derive(Default)]
    struct Store(Option<OtaRecord>);
    impl RecordStore for Store {
        fn load_record(&self) -> Option<OtaRecord> {
            self.0.clone()
        }
        fn store_record(&mut self, r: &OtaRecord) -> Result<(), SlotError> {
            self.0 = Some(r.clone());
            Ok(())
        }
    }
    #[derive(Default)]
    struct Slot;
    impl FirmwareSlot for Slot {
        fn inactive_size(&self) -> u32 {
            0x1e_0000
        }
        fn begin(&mut self, _: u32) -> Result<(), SlotError> {
            Ok(())
        }
        fn write(&mut self, _: &[u8]) -> Result<(), SlotError> {
            Ok(())
        }
        fn finish(&mut self) -> Result<(), SlotError> {
            Ok(())
        }
        fn abort(&mut self) {}
        fn activate(&mut self) -> Result<(), SlotError> {
            Ok(())
        }
        fn confirm(&mut self) -> Result<(), SlotError> {
            Ok(())
        }
        fn reject(&mut self) -> Result<(), SlotError> {
            Ok(())
        }
        fn pending_verify(&self) -> bool {
            false
        }
        fn other_valid(&self) -> bool {
            false
        }
        fn select_other(&mut self) -> Result<(), SlotError> {
            Ok(())
        }
        fn running_slot(&self) -> String {
            "ota_0".into()
        }
    }
    const IMG: Image<'static> = Image {
        version: "v",
        release: 1,
    };
    fn cmd(n: u8, at: i64) -> ManageCommand {
        ManageCommand {
            command_id: CommandId::from_uuid(uuid::Uuid::from_bytes([n; 16])),
            action: ManageAction::Restart,
            update: None,
            log_level: None,
            issued_at_ms: UtcMillis(at),
            expires_at_ms: UtcMillis(at + 120_000),
        }
    }
    const IDLE: Activity = Activity {
        pump_on: false,
        dose_open: false,
    };

    #[test]
    fn a_restart_is_acknowledged_before_and_completed_after_and_rate_limited() {
        let (mut store, mut slot) = (Store::default(), Slot);
        let mut u = Updater::boot(&mut store, &slot, IMG, trust(), 0);
        let open = Activity {
            pump_on: false,
            dose_open: true,
        };
        assert_eq!(
            u.command(
                &cmd(1, 1_000),
                Some(UtcMillis(1_000)),
                0,
                open,
                IMG,
                &mut store,
                &mut slot
            ),
            Decision::Refused("dose_open")
        );
        assert_eq!(
            u.command(
                &cmd(2, 1_000),
                Some(UtcMillis(1_000)),
                0,
                IDLE,
                IMG,
                &mut store,
                &mut slot
            ),
            Decision::Restart
        );
        assert_eq!(
            store.0.as_ref().unwrap().report.as_ref().unwrap().state,
            UpdateState::Restarting
        );
        // After the restart the same record says it happened.
        let mut u = Updater::boot(&mut store, &slot, IMG, trust(), 0);
        let r = u.report().unwrap();
        assert_eq!(
            (r.action, r.state),
            (ManageAction::Restart, UpdateState::Completed)
        );
        // A repeat does nothing; a new one within two minutes is refused.
        assert_eq!(
            u.command(
                &cmd(2, 1_000),
                Some(UtcMillis(1_000)),
                0,
                IDLE,
                IMG,
                &mut store,
                &mut slot
            ),
            Decision::Repeat
        );
        assert_eq!(
            u.command(
                &cmd(3, 60_000),
                Some(UtcMillis(60_000)),
                0,
                IDLE,
                IMG,
                &mut store,
                &mut slot
            ),
            Decision::Refused("restart_too_soon")
        );
        assert_eq!(
            u.command(
                &cmd(4, 200_000),
                Some(UtcMillis(200_000)),
                0,
                IDLE,
                IMG,
                &mut store,
                &mut slot
            ),
            Decision::Restart
        );
    }
}

#[test]
fn the_download_host_comes_from_any_broker_setting() {
    use crate::broker_host;
    assert_eq!(broker_host("192.168.178.83"), "192.168.178.83");
    assert_eq!(broker_host("mqtt://192.168.178.83:1883"), "192.168.178.83");
    assert_eq!(broker_host("mqtts://hub.local:8883/"), "hub.local");
    assert_eq!(broker_host("hub.local:1883"), "hub.local");
    assert_eq!(broker_host("mqtt://[fd00::5]:1883"), "[fd00::5]");
}
