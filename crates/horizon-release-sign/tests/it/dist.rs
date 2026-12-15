//! Signed lists (`horizon_release_sign::dist`): the roles chain, list acceptance and records, with keys
//! made for each test.
use horizon_release_sign::SigningKey;
use horizon_release_sign::dist::{
    self, Body, Envelope, Kind, MAX_ENVELOPE, MAX_STEPS, Record, Roles, Root, WalkEnd,
};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn keys(n: usize) -> Vec<SigningKey> {
    (0..n).map(|_| SigningKey::generate().unwrap().0).collect()
}

fn public(keys: &[&SigningKey]) -> Vec<String> {
    keys.iter().map(|k| k.public_base64()).collect()
}

fn root(keys: &[&SigningKey], threshold: usize) -> Root {
    Root::new(keys.iter().map(|k| k.public()).collect(), threshold).unwrap()
}

/// Everything a roles file names.
struct Spec<'a> {
    root: &'a [&'a SigningKey],
    threshold: usize,
    releases: Vec<String>,
    launcher: Vec<String>,
    registry: Vec<String>,
    floors: (u64, u64),
}

fn roles_payload(epoch: u64, spec: &Spec) -> Vec<u8> {
    let body = json!({
        "root": {"keys": public(spec.root), "threshold": spec.threshold},
        "releases": spec.releases,
        "launcher": spec.launcher,
        "registry": spec.registry,
        "floors": {"releases": spec.floors.0, "registry": spec.floors.1},
    });
    dist::make_payload(
        Kind::Roles,
        epoch,
        0,
        "2026-12-07",
        body.to_string().as_bytes(),
    )
    .unwrap()
}

/// A roles payload as a signer could write it, without `make_payload`'s checks.
fn roles_payload_unchecked(epoch: u64, spec: &Spec) -> Vec<u8> {
    let body = json!({
        "format": 2, "role": "roles", "epoch": epoch, "seq": 0,
        "root": {"keys": public(spec.root), "threshold": spec.threshold},
        "releases": spec.releases,
        "launcher": spec.launcher,
        "registry": spec.registry,
        "floors": {"releases": spec.floors.0, "registry": spec.floors.1},
    });
    body.to_string().into_bytes()
}

fn signed(kind: Kind, payload: &[u8], signers: &[&SigningKey]) -> Vec<u8> {
    let mut envelope = Envelope::new(payload);
    for key in signers {
        envelope.sign(kind, key).unwrap();
    }
    envelope.to_bytes()
}

fn releases_payload(epoch: u64, seq: u64, title: &str) -> Vec<u8> {
    releases_payload_with(epoch, seq, title, "https://dl.example.com/{tag}/{file}")
}

fn releases_payload_with(epoch: u64, seq: u64, title: &str, base: &str) -> Vec<u8> {
    let body = json!({
        "tags": [{
            "tag": "launcher@0.2.109",
            "title": title,
            "sums": horizon_release_sign::sha256_hex(SUMS),
            "files": [{"name": "launcher.zip", "sha256": "ab".repeat(32), "size": 12}],
        }],
        "objects": {"horizon@d1e0845e1f6": {"sha256": "cd".repeat(32), "size": 3, "date": "2026-12-07"}},
        "links": {"discord": "https://discord.example.com"},
        "bases": [base],
    });
    dist::make_payload(
        Kind::Releases,
        epoch,
        seq,
        "2026-12-07",
        body.to_string().as_bytes(),
    )
    .unwrap()
}

const SUMS: &[u8] =
    b"abababababababababababababababababababababababababababababababab  launcher.zip\n";

/// A root of three keys (2 of 3), one releases, one launcher and one registry key.
struct World {
    root: Vec<SigningKey>,
    releases: SigningKey,
    launcher: SigningKey,
    registry: SigningKey,
}

impl World {
    fn new() -> Self {
        let mut k = keys(6);
        Self {
            registry: k.pop().unwrap(),
            launcher: k.pop().unwrap(),
            releases: k.pop().unwrap(),
            root: k,
        }
    }

    fn root_refs(&self) -> Vec<&SigningKey> {
        self.root.iter().collect()
    }

    fn spec<'a>(&'a self, root: &'a [&'a SigningKey], floors: (u64, u64)) -> Spec<'a> {
        Spec {
            root,
            threshold: 2,
            releases: public(&[&self.releases]),
            launcher: public(&[&self.launcher]),
            registry: public(&[&self.registry]),
            floors,
        }
    }

    fn genesis(&self) -> Roles {
        Roles::from_root(root(&self.root_refs(), 2))
    }

    /// Roles at `epoch` with the same root, signed by its first two keys.
    fn roles_file(&self, epoch: u64, floors: (u64, u64)) -> Vec<u8> {
        let refs = self.root_refs();
        let payload = roles_payload(epoch, &self.spec(&refs, floors));
        signed(Kind::Roles, &payload, &refs[..2])
    }

    /// The verified roles at epoch 1.
    fn epoch_one(&self) -> Roles {
        self.genesis().next(&self.roles_file(1, (5, 1))).unwrap()
    }
}

#[test]
fn roles_take_the_next_epoch_only_with_the_root_threshold_of_distinct_keys() {
    let world = World::new();
    let refs = world.root_refs();
    let payload = roles_payload(1, &world.spec(&refs, (0, 0)));
    let genesis = world.genesis();
    let roles = genesis
        .next(&signed(Kind::Roles, &payload, &[refs[0], refs[2]]))
        .unwrap();
    assert_eq!(roles.epoch, 1);
    assert_eq!(roles.launcher, vec![world.launcher.public()]);
    // One custodian signing twice is still one key of the two needed.
    let twice = signed(Kind::Roles, &payload, &[refs[0], refs[0]]);
    assert!(genesis.next(&twice).is_err());
    assert!(
        genesis
            .next(&signed(Kind::Roles, &payload, &refs[..1]))
            .is_err()
    );
    // The epoch must be exactly the next one, whatever the signatures.
    let skip = roles_payload(2, &world.spec(&refs, (0, 0)));
    assert!(genesis.next(&signed(Kind::Roles, &skip, &refs)).is_err());
    assert!(roles.next(&signed(Kind::Roles, &payload, &refs)).is_err());
    // A roles payload signed under the releases prefix is not a roles signature.
    let mut as_list = Envelope::new(&payload);
    let message = Kind::Releases.message(&payload);
    let json = serde_json::to_value(&as_list).unwrap();
    as_list = serde_json::from_value(json!({
        "payload": json["payload"],
        "signatures": [refs[0].sign_bytes(&message), refs[1].sign_bytes(&message)],
    }))
    .unwrap();
    assert!(genesis.next(&as_list.to_bytes()).is_err());
}

#[test]
fn roles_of_another_format_or_role_are_refused_however_signed() {
    let world = World::new();
    let refs = world.root_refs();
    let payload = roles_payload(1, &world.spec(&refs, (0, 0)));
    for (field, value) in [("format", json!(1)), ("role", json!("releases"))] {
        let mut changed: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        changed[field] = value;
        let bytes = serde_json::to_vec(&changed).unwrap();
        let mut envelope = Envelope::new(&bytes);
        let message = Kind::Roles.message(&bytes);
        let json = serde_json::to_value(&envelope).unwrap();
        envelope = serde_json::from_value(json!({
            "payload": json["payload"],
            "signatures": [refs[0].sign_bytes(&message), refs[1].sign_bytes(&message)],
        }))
        .unwrap();
        assert!(
            world.genesis().next(&envelope.to_bytes()).is_err(),
            "{field}"
        );
    }
}

#[test]
fn a_root_rotation_needs_both_the_old_and_the_new_threshold() {
    let world = World::new();
    let one = world.epoch_one();
    let new_root = keys(3);
    let new_refs: Vec<&SigningKey> = new_root.iter().collect();
    let old_refs = world.root_refs();
    let payload = roles_payload(2, &world.spec(&new_refs, (0, 0)));
    let only_old = signed(Kind::Roles, &payload, &old_refs[..2]);
    let only_new = signed(Kind::Roles, &payload, &new_refs[..2]);
    let old_and_one_new = signed(
        Kind::Roles,
        &payload,
        &[old_refs[0], old_refs[1], new_refs[0]],
    );
    assert!(one.next(&only_old).is_err());
    assert!(one.next(&only_new).is_err());
    assert!(one.next(&old_and_one_new).is_err());
    let both = signed(
        Kind::Roles,
        &payload,
        &[old_refs[0], old_refs[1], new_refs[0], new_refs[2]],
    );
    let two = one.next(&both).unwrap();
    assert_eq!(two.epoch, 2);
    assert_eq!(two.root, root(&new_refs, 2));
}

#[test]
fn a_client_that_missed_two_root_rotations_catches_up_through_the_chain() {
    let world = World::new();
    let first = world.root_refs();
    let second = keys(3);
    let third = keys(3);
    let second_refs: Vec<&SigningKey> = second.iter().collect();
    let third_refs: Vec<&SigningKey> = third.iter().collect();
    let file = |epoch, new: &[&SigningKey], old: &[&SigningKey]| {
        let payload = roles_payload(epoch, &world.spec(new, (0, 0)));
        let signers: Vec<&SigningKey> = old[..2].iter().chain(&new[..2]).copied().collect();
        signed(Kind::Roles, &payload, &signers)
    };
    let chain = [
        world.roles_file(1, (0, 0)),
        file(2, &second_refs, &first),
        file(3, &third_refs, &second_refs),
    ];
    let start = world.genesis().next(&chain[0]).unwrap();
    let walk = dist::walk(start, |epoch| {
        chain.get(epoch as usize - 1).cloned().into_iter().collect()
    });
    assert_eq!(walk.end, WalkEnd::Current);
    assert_eq!((walk.roles.epoch, walk.steps), (3, 2));
    assert_eq!(walk.roles.root, root(&third_refs, 2));
    assert_eq!(walk.roles.bytes, chain[2]);
}

#[test]
fn a_walk_stops_at_the_cap_and_resumes_from_its_last_epoch() {
    let world = World::new();
    let last = MAX_STEPS as u64 + 6;
    let chain: Vec<Vec<u8>> = (1..=last).map(|e| world.roles_file(e, (0, 0))).collect();
    let fetch = |epoch: u64| -> Vec<Vec<u8>> {
        chain.get(epoch as usize - 1).cloned().into_iter().collect()
    };
    let first = dist::walk(world.genesis(), fetch);
    assert_eq!(first.end, WalkEnd::Capped);
    assert_eq!(
        (first.roles.epoch, first.steps),
        (MAX_STEPS as u64, MAX_STEPS)
    );
    let second = dist::walk(first.roles, fetch);
    assert_eq!(second.end, WalkEnd::Current);
    assert_eq!((second.roles.epoch, second.steps), (last, 6));
}

#[test]
fn a_refused_epoch_keeps_the_last_verified_roles_and_a_good_copy_still_wins() {
    let world = World::new();
    let good = world.roles_file(2, (0, 0));
    let refs = world.root_refs();
    let forged = signed(
        Kind::Roles,
        &roles_payload(2, &world.spec(&refs, (0, 0))),
        &refs[..1],
    );
    let walk = dist::walk(world.epoch_one(), |epoch| {
        if epoch == 2 {
            vec![forged.clone()]
        } else {
            Vec::new()
        }
    });
    assert!(matches!(walk.end, WalkEnd::Refused(ref why) if why.contains("roles-2.json")));
    assert_eq!((walk.roles.epoch, walk.steps), (1, 0));
    let walk = dist::walk(world.epoch_one(), |epoch| {
        if epoch == 2 {
            vec![forged.clone(), good.clone()]
        } else {
            Vec::new()
        }
    });
    assert_eq!((walk.roles.epoch, walk.end), (2, WalkEnd::Current));
}

#[test]
fn a_list_needs_its_roles_key_its_kind_the_current_epoch_and_the_floor() {
    let world = World::new();
    let roles = world.epoch_one();
    let at_floor = releases_payload(1, 5, "Launcher 0.2.109");
    let list = dist::check_list(
        Kind::Releases,
        &signed(Kind::Releases, &at_floor, &[&world.releases]),
        &roles,
    )
    .unwrap();
    assert_eq!((list.epoch, list.seq), (1, 5));
    assert_eq!(list.issued_at.as_deref(), Some("2026-12-07"));
    let Body::Releases(body) = &list.body else {
        panic!("a releases body")
    };
    assert_eq!(body.tags[0].files[0].size, 12);
    assert_eq!(body.objects["horizon@d1e0845e1f6"].size, 3);
    // Below the floor.
    let below = releases_payload(1, 4, "Launcher 0.2.109");
    let below = signed(Kind::Releases, &below, &[&world.releases]);
    assert!(dist::check_list(Kind::Releases, &below, &roles).is_err());
    // Signed by a key of another role, or by a root key.
    for key in [&world.registry, &world.launcher, &world.root[0]] {
        let other = signed(Kind::Releases, &at_floor, &[key]);
        assert!(dist::check_list(Kind::Releases, &other, &roles).is_err());
    }
    // The right key under another kind's prefix.
    let mut envelope = Envelope::new(&at_floor);
    let json = serde_json::to_value(&envelope).unwrap();
    let message = Kind::Registry.message(&at_floor);
    envelope = serde_json::from_value(json!({
        "payload": json["payload"],
        "signatures": [world.releases.sign_bytes(&message)],
    }))
    .unwrap();
    assert!(dist::check_list(Kind::Releases, &envelope.to_bytes(), &roles).is_err());
    // A releases payload checked as a registry list, signed for that kind by its key.
    let mut as_registry = Envelope::new(&at_floor);
    let json = serde_json::to_value(&as_registry).unwrap();
    let message = Kind::Registry.message(&at_floor);
    as_registry = serde_json::from_value(json!({
        "payload": json["payload"],
        "signatures": [world.registry.sign_bytes(&message)],
    }))
    .unwrap();
    assert!(dist::check_list(Kind::Registry, &as_registry.to_bytes(), &roles).is_err());
    // A payload that reads as both kinds, signed by the registry key for a registry list, but
    // saying it is the releases list.
    let mut both: serde_json::Value = serde_json::from_slice(&at_floor).unwrap();
    both["index"] = json!({"sha256": "ab".repeat(32), "size": 1});
    let both = serde_json::to_vec(&both).unwrap();
    let message = Kind::Registry.message(&both);
    let json = serde_json::to_value(Envelope::new(&both)).unwrap();
    let mislabelled: Envelope = serde_json::from_value(json!({
        "payload": json["payload"],
        "signatures": [world.registry.sign_bytes(&message)],
    }))
    .unwrap();
    assert!(dist::check_list(Kind::Registry, &mislabelled.to_bytes(), &roles).is_err());
    // Roles are never a list.
    assert!(dist::check_list(Kind::Roles, &roles.bytes, &roles).is_err());
}

#[test]
fn a_registry_list_needs_the_registry_key_and_its_own_floor() {
    let world = World::new();
    let roles = world.epoch_one();
    let payload = |seq| {
        let body = json!({"index": {"sha256": "ef".repeat(32), "size": 42},
                          "bases": ["https://dl.example.com/{tag}/{file}"]});
        dist::make_payload(Kind::Registry, 1, seq, "t", body.to_string().as_bytes()).unwrap()
    };
    let list = dist::check_list(
        Kind::Registry,
        &signed(Kind::Registry, &payload(1), &[&world.registry]),
        &roles,
    )
    .unwrap();
    let Body::Registry(body) = list.body else {
        panic!("a registry body")
    };
    assert_eq!((body.index.sha256, body.index.size), ("ef".repeat(32), 42));
    // The releases floor (5) is not the registry's (1); 0 is below it.
    let below = signed(Kind::Registry, &payload(0), &[&world.registry]);
    assert!(dist::check_list(Kind::Registry, &below, &roles).is_err());
    let by_releases = signed(Kind::Registry, &payload(1), &[&world.releases]);
    assert!(dist::check_list(Kind::Registry, &by_releases, &roles).is_err());
}

#[test]
fn a_list_of_another_format_is_refused() {
    let world = World::new();
    let roles = world.epoch_one();
    let mut payload: serde_json::Value =
        serde_json::from_slice(&releases_payload(1, 5, "t")).unwrap();
    payload["format"] = json!(1);
    let bytes = serde_json::to_vec(&payload).unwrap();
    let mut envelope = Envelope::new(&bytes);
    envelope.sign(Kind::Releases, &world.releases).unwrap();
    assert!(dist::check_list(Kind::Releases, &envelope.to_bytes(), &roles).is_err());
}

#[test]
fn an_old_epoch_list_signed_by_a_key_the_new_roles_still_list_is_refused() {
    let world = World::new();
    let one = world.epoch_one();
    let two = one.next(&world.roles_file(2, (0, 0))).unwrap();
    assert_eq!(two.releases, one.releases);
    let old = signed(
        Kind::Releases,
        &releases_payload(1, 9, "t"),
        &[&world.releases],
    );
    assert!(dist::check_list(Kind::Releases, &old, &one).is_ok());
    assert!(dist::check_list(Kind::Releases, &old, &two).is_err());
    // A list can't claim a newer epoch than its roles either.
    let ahead = signed(
        Kind::Releases,
        &releases_payload(2, 9, "t"),
        &[&world.releases],
    );
    assert!(dist::check_list(Kind::Releases, &ahead, &one).is_err());
}

#[test]
fn a_record_only_rises_and_the_same_seq_must_be_the_same_bytes() {
    let world = World::new();
    let roles = world.epoch_one();
    let list = |seq, title| {
        signed(
            Kind::Releases,
            &releases_payload(1, seq, title),
            &[&world.releases],
        )
    };
    let record = dist::accept(Kind::Releases, &list(7, "a"), &roles, None).unwrap();
    assert_eq!(
        record.digest,
        horizon_release_sign::sha256_hex(&list(7, "a"))
    );
    // Same seq, same bytes: still the record.
    assert_eq!(
        dist::accept(Kind::Releases, &record.bytes, &roles, Some(&record)).unwrap(),
        record
    );
    // Same seq, other bytes: refused, and the caller keeps its record.
    let conflict = dist::accept(Kind::Releases, &list(7, "b"), &roles, Some(&record));
    assert!(conflict.unwrap_err().contains("differs"));
    // Older: refused. Newer: the new record.
    assert!(dist::accept(Kind::Releases, &list(6, "a"), &roles, Some(&record)).is_err());
    let newer = dist::accept(Kind::Releases, &list(8, "a"), &roles, Some(&record)).unwrap();
    assert_eq!(newer.seq, 8);
    // A new epoch outranks any seq of the old one.
    let two = roles.next(&world.roles_file(2, (0, 0))).unwrap();
    let next_epoch = signed(
        Kind::Releases,
        &releases_payload(2, 0, "a"),
        &[&world.releases],
    );
    assert_eq!(
        dist::accept(Kind::Releases, &next_epoch, &two, Some(&newer))
            .unwrap()
            .epoch,
        2
    );
}

#[test]
fn a_stored_record_reads_back_current_superseded_or_damaged() {
    let world = World::new();
    let one = world.epoch_one();
    let bytes = signed(
        Kind::Releases,
        &releases_payload(1, 5, "a"),
        &[&world.releases],
    );
    let Record::Current(list) = dist::read_record(Kind::Releases, &bytes, &one) else {
        panic!("an intact record is current")
    };
    assert_eq!(list.bytes, bytes);
    let mut damaged = bytes.clone();
    let at = damaged.len() / 2;
    damaged[at] ^= 1;
    assert!(matches!(
        dist::read_record(Kind::Releases, &damaged, &one),
        Record::Damaged(_)
    ));
    assert!(matches!(
        dist::read_record(Kind::Releases, b"", &one),
        Record::Damaged(_)
    ));
    // Read as the other kind, it is damaged, never superseded.
    assert!(matches!(
        dist::read_record(Kind::Registry, &bytes, &one),
        Record::Damaged(_)
    ));
    let two = one.next(&world.roles_file(2, (0, 0))).unwrap();
    assert_eq!(
        dist::read_record(Kind::Releases, &bytes, &two),
        Record::Superseded { epoch: 1 }
    );
    assert!(matches!(
        dist::read_record(Kind::Registry, &bytes, &two),
        Record::Damaged(_)
    ));
}

#[test]
fn a_launcher_needs_its_list_pin_and_the_launcher_key() {
    let world = World::new();
    let roles = world.epoch_one();
    let list = dist::check_list(
        Kind::Releases,
        &signed(
            Kind::Releases,
            &releases_payload(1, 5, "t"),
            &[&world.releases],
        ),
        &roles,
    )
    .unwrap();
    let Body::Releases(body) = list.body else {
        panic!("a releases body")
    };
    let tag = body.tag("launcher@0.2.109").unwrap();
    assert!(body.tag("launcher@0.2.110").is_none());
    assert_eq!(tag.file("launcher.zip").unwrap().size, 12);
    let pin = tag.file("launcher.zip").unwrap();
    let by_launcher = world.launcher.sign(&tag.tag, SUMS);
    tag.check_launcher_sums(pin, SUMS, &by_launcher, &roles)
        .unwrap();
    // An authentic, launcher-signed SHA256SUMS, but a pin the releases list alone vouches for.
    for (name, sha256) in [
        ("launcher.zip", "cd".repeat(32)),
        ("other.zip", "ab".repeat(32)),
    ] {
        let conflicting = dist::File {
            name: name.into(),
            sha256,
            size: 12,
        };
        assert!(
            tag.check_launcher_sums(&conflicting, SUMS, &by_launcher, &roles)
                .is_err()
        );
    }
    // Signed by the launcher key and listing the pinned file, but not the SHA256SUMS the list pins.
    let other = [
        SUMS,
        b"cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd  extra.zip\n",
    ]
    .concat();
    let other = other.as_slice();
    let other_sig = world.launcher.sign(&tag.tag, other);
    assert!(
        tag.check_launcher_sums(pin, other, &other_sig, &roles)
            .is_err()
    );
    assert!(tag.check_sums(other).is_err());
    tag.check_sums(SUMS).unwrap();
    // The pinned SHA256SUMS signed by the releases key, or for another tag.
    let by_releases = world.releases.sign(&tag.tag, SUMS);
    assert!(
        tag.check_launcher_sums(pin, SUMS, &by_releases, &roles)
            .is_err()
    );
    let other_tag = world.launcher.sign("launcher@0.2.108", SUMS);
    assert!(
        tag.check_launcher_sums(pin, SUMS, &other_tag, &roles)
            .is_err()
    );
}

#[test]
fn keys_and_signatures_are_capped_before_anything_is_trusted() {
    let world = World::new();
    let refs = world.root_refs();
    // Nine root keys, or nine releases keys: refused even when the trusted root signed.
    let nine = keys(dist::MAX_KEYS + 1);
    let nine_refs: Vec<&SigningKey> = nine.iter().collect();
    let mut spec = world.spec(&nine_refs, (0, 0));
    assert!(Root::new(nine.iter().map(|k| k.public()).collect(), 1).is_err());
    let payload = roles_payload_unchecked(1, &spec);
    let capped = |payload: &[u8], signers: &[&SigningKey]| {
        world
            .genesis()
            .next(&signed(Kind::Roles, payload, signers))
            .unwrap_err()
    };
    let error = capped(&payload, &refs[..2]);
    assert!(error.contains("more than 8 keys"), "{error}");
    // Signed by nobody the trusted root lists, it is refused before its key lists are read.
    let error = capped(&payload, &[&nine[0]]);
    assert!(error.contains("root signatures"), "{error}");
    spec.root = &refs[..];
    spec.releases = public(&nine_refs);
    let payload = roles_payload_unchecked(1, &spec);
    let error = capped(&payload, &refs[..2]);
    assert!(error.contains("more than 8 keys"), "{error}");
    // Each entry is one key: nine keys packed into one entry are refused, and so is an empty one.
    for entry in [public(&nine_refs).join("\n"), String::new()] {
        spec.releases = vec![entry];
        let payload = roles_payload_unchecked(1, &spec);
        let error = capped(&payload, &refs[..2]);
        assert!(error.contains("is not exactly one public key"), "{error}");
    }
    // Eight of each still work.
    let eight_refs = &nine_refs[..dist::MAX_KEYS];
    spec.root = eight_refs;
    spec.releases = public(eight_refs);
    spec.threshold = 1;
    let payload = roles_payload_unchecked(1, &spec);
    let signers = [refs[0], refs[1], eight_refs[0]];
    assert!(
        world
            .genesis()
            .next(&signed(Kind::Roles, &payload, &signers))
            .is_ok()
    );
    // One signature too many is refused before any is checked.
    let mut envelope = Envelope::new(&releases_payload(1, 5, "t"));
    for _ in 0..dist::MAX_SIGNATURES {
        envelope.sign(Kind::Releases, &world.releases).unwrap();
    }
    assert!(Envelope::parse(&envelope.to_bytes()).is_ok());
    envelope.sign(Kind::Releases, &world.releases).unwrap();
    assert!(Envelope::parse(&envelope.to_bytes()).is_err());
}

#[test]
fn bodies_need_https_bases_and_lowercase_digests() {
    for base in [
        "http://dl.example.com/{tag}/{file}",
        "https://dl.example.com/{file}",
        "https://dl.example.com/{tag}/",
    ] {
        let body = json!({"tags": [], "bases": [base]});
        assert!(
            dist::make_payload(Kind::Releases, 1, 1, "t", body.to_string().as_bytes()).is_err(),
            "{base}"
        );
    }
    for hex in ["AB".repeat(32), "ab".repeat(31), "zz".repeat(32)] {
        let body = json!({"index": {"sha256": hex, "size": 1}, "bases": ["https://d.example.com/{tag}/{file}"]});
        assert!(
            dist::make_payload(Kind::Registry, 1, 1, "t", body.to_string().as_bytes()).is_err()
        );
    }
    let body = json!({"index": {"sha256": "ab".repeat(32), "size": 1}, "bases": ["https://d.example.com/{tag}/{file}"], "later": 1});
    assert!(dist::make_payload(Kind::Registry, 1, 1, "t", body.to_string().as_bytes()).is_ok());
    // The header is the tool's, never the body's.
    let body = json!({"index": {"sha256": "ab".repeat(32), "size": 1}, "bases": [], "seq": 9});
    assert!(dist::make_payload(Kind::Registry, 1, 1, "t", body.to_string().as_bytes()).is_err());
}

#[test]
fn an_oversized_envelope_is_refused_before_it_is_read() {
    let mut bytes = b"{\"payload\": \"\", \"signatures\": []}".to_vec();
    assert!(Envelope::parse(&bytes).is_ok());
    bytes.resize(MAX_ENVELOPE, b' ');
    assert!(Envelope::parse(&bytes).is_ok());
    bytes.push(b' ');
    assert!(Envelope::parse(&bytes).is_err());
}

#[test]
fn a_roles_file_past_its_own_cap_is_refused() {
    let world = World::new();
    let mut bytes = world.roles_file(1, (0, 0));
    bytes.resize(dist::MAX_ROLES_ENVELOPE, b' ');
    assert!(world.genesis().next(&bytes).is_ok());
    bytes.push(b' ');
    let error = world.genesis().next(&bytes).unwrap_err();
    assert!(error.contains("larger than"), "{error}");
}

#[test]
fn a_key_signs_only_the_kind_its_payload_says() {
    let world = World::new();
    let mut envelope = Envelope::new(&releases_payload(1, 1, "t"));
    assert!(envelope.sign(Kind::Registry, &world.registry).is_err());
    assert!(envelope.sign(Kind::Roles, &world.root[0]).is_err());
    envelope.sign(Kind::Releases, &world.releases).unwrap();
}

#[test]
fn roots_refuse_repeated_keys_and_impossible_thresholds() {
    let k = keys(2);
    let [a, b] = [k[0].public(), k[1].public()];
    assert!(Root::new(vec![a, b], 2).is_ok());
    assert!(Root::new(vec![a, b], 3).is_err());
    assert!(Root::new(vec![a, b], 0).is_err());
    assert!(Root::new(vec![a, a], 1).is_err());
    let text = format!(
        "# root\nthreshold 2\n{}\n\n{}\n",
        k[0].public_base64(),
        k[1].public_base64()
    );
    assert_eq!(
        Root::parse(&text).unwrap(),
        Root::new(vec![a, b], 2).unwrap()
    );
    assert!(Root::parse(&format!("{}\n", k[0].public_base64())).is_err());
    assert!(
        Root::parse(&format!(
            "threshold 1\nthreshold 1\n{}\n",
            k[0].public_base64()
        ))
        .is_err()
    );
}

#[test]
fn a_base_is_filled_with_percent_encoded_parts() {
    assert_eq!(
        dist::fill(
            "https://dl.example.com/{tag}/{file}",
            "launcher@0.2.109",
            "a b/../c.zip"
        ),
        "https://dl.example.com/launcher@0.2.109/a%20b%2F..%2Fc.zip"
    );
}

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("horizon-dist-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn tool(args: &[&str], dir: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_horizon-release-sign"))
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
}

fn ok(out: Output) -> Vec<u8> {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

#[test]
#[ignore = "daily"]
fn the_tool_makes_signs_and_verifies_a_dist_folder() {
    let dir = folder("cli");
    // k0-k2 are the root, k3 the releases key: test keys, as `keygen` prints them.
    let mut secrets = Vec::new();
    for i in 0..4 {
        let (key, secret) = SigningKey::generate().unwrap();
        std::fs::write(dir.join(format!("k{i}.key")), &secret).unwrap();
        secrets.push(key);
    }
    let root_text = format!(
        "threshold 2\n{}\n{}\n{}\n",
        secrets[0].public_base64(),
        secrets[1].public_base64(),
        secrets[2].public_base64()
    );
    std::fs::write(dir.join("root-keys.txt"), root_text).unwrap();
    let roles_body = json!({
        "root": {"keys": public(&[&secrets[0], &secrets[1], &secrets[2]]), "threshold": 2},
        "releases": [secrets[3].public_base64()], "launcher": [], "registry": [],
        "floors": {"releases": 2, "registry": 0},
    });
    std::fs::write(dir.join("roles-body.json"), roles_body.to_string()).unwrap();
    let make = |kind: &str, seq: &str, body: &str, out: &str| {
        let bytes = ok(tool(
            &[
                "make-list",
                "--role",
                kind,
                "--epoch",
                "1",
                "--seq",
                seq,
                "--issued-at",
                "2026-12-07",
                body,
            ],
            &dir,
        ));
        std::fs::write(dir.join(out), bytes).unwrap();
    };
    make("roles", "0", "roles-body.json", "roles-1.json");
    for key in ["k0.key", "k2.key"] {
        ok(tool(
            &[
                "sign-list",
                "--role",
                "roles",
                "--key-file",
                key,
                "roles-1.json",
            ],
            &dir,
        ));
    }
    let releases_body = json!({"tags": [], "bases": ["https://dl.example.com/{tag}/{file}"]});
    std::fs::write(dir.join("releases-body.json"), releases_body.to_string()).unwrap();
    make("releases", "2", "releases-body.json", "releases.json");
    // A key signs only the kind it is told, and only a payload of that kind.
    assert!(
        !tool(
            &[
                "sign-list",
                "--role",
                "registry",
                "--key-file",
                "k3.key",
                "releases.json"
            ],
            &dir
        )
        .status
        .success()
    );
    ok(tool(
        &[
            "sign-list",
            "--role",
            "releases",
            "--key-file",
            "k3.key",
            "releases.json",
        ],
        &dir,
    ));
    let out = String::from_utf8(ok(tool(
        &["verify-list", "--root", "root-keys.txt", "."],
        &dir,
    )))
    .unwrap();
    assert_eq!(out, "roles: epoch 1\nreleases: epoch 1 seq 2\n");
    // A next roles file that can't be read fails the check rather than ending the chain.
    std::fs::create_dir(dir.join("roles-2.json")).unwrap();
    assert!(
        !tool(&["verify-list", "--root", "root-keys.txt", "."], &dir)
            .status
            .success()
    );
    std::fs::remove_dir(dir.join("roles-2.json")).unwrap();
    // Signed by a key the roles don't list for releases.
    make("releases", "3", "releases-body.json", "releases.json");
    ok(tool(
        &[
            "sign-list",
            "--role",
            "releases",
            "--key-file",
            "k0.key",
            "releases.json",
        ],
        &dir,
    ));
    assert!(
        !tool(&["verify-list", "--root", "root-keys.txt", "."], &dir)
            .status
            .success()
    );
    // Roles signed by one custodian of two.
    make("roles", "0", "roles-body.json", "roles-1.json");
    ok(tool(
        &[
            "sign-list",
            "--role",
            "roles",
            "--key-file",
            "k1.key",
            "roles-1.json",
        ],
        &dir,
    ));
    let refused = tool(&["verify-list", "--root", "root-keys.txt", "."], &dir);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("roles-1.json refused"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn releases_tag_reads_minecraft_and_minecraft_version_with_fallback() {
    let k = keys(2);
    let r = Roles::from_root(root(&[&k[0]], 1))
        .next(&signed(
            Kind::Roles,
            &roles_payload(
                1,
                &Spec {
                    root: &[&k[0]],
                    threshold: 1,
                    releases: public(&[&k[1]]),
                    launcher: vec![],
                    registry: vec![],
                    floors: (1, 0),
                },
            ),
            &[&k[0]],
        ))
        .unwrap();
    let sums = horizon_release_sign::sha256_hex(SUMS);
    let file = json!({"name": "game.zip", "sha256": "ab".repeat(32), "size": 12});
    let body = json!({
        "tags": [
            {
                "tag": "nightly-2026-12-15-aaaaaaa",
                "title": "Nightly 2026-12-15 · aaaaaaa",
                "sums": sums,
                "files": [file],
                "minecraft": "26.4",
            },
            {
                "tag": "nightly-2026-12-13-bbbbbbb",
                "title": "Nightly 2026-12-13 · bbbbbbb",
                "sums": sums,
                "files": [file],
                "minecraft_version": "26.3",
            },
            {
                "tag": "nightly-2026-11-22-ccccccc",
                "title": "Nightly 2026-11-22 · ccccccc",
                "sums": sums,
                "files": [file],
            },
        ],
        "bases": ["https://dl.example.com/{tag}/{file}"],
    });
    let payload = dist::make_payload(
        Kind::Releases,
        1,
        1,
        "2026-12-15T18:00:00Z",
        body.to_string().as_bytes(),
    )
    .unwrap();
    let list = dist::check_list(
        Kind::Releases,
        &signed(Kind::Releases, &payload, &[&k[1]]),
        &r,
    )
    .unwrap();
    let Body::Releases(releases) = list.body else {
        panic!("expected Releases body");
    };
    assert_eq!(releases.tags[0].minecraft.as_deref(), Some("26.4"));
    assert_eq!(releases.tags[1].minecraft.as_deref(), Some("26.3"));
    assert_eq!(releases.tags[2].minecraft, None);
}
