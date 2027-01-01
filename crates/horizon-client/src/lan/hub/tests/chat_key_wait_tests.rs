//! A player's chat while the services' keys are still being fetched: the server ticks on, and the
//! chat is handled in the order it came once they are here.
use super::*;
use crate::lan::{SecureChat, guest::InboxItem};
use horizon_protocol::rsa::{RsaPrivateKey, RsaPublicKey, SignatureHash};
use horizon_protocol::secure_chat::{Body, Encoder};
use std::sync::mpsc;

const BOB: u128 = 1;
const SESSION: u128 = 77;

/// A hub with Bob placed in it, and what ends its key fetch.
fn waiting_hub() -> (
    Hub,
    mpsc::Receiver<crate::lan::Out>,
    mpsc::Sender<Vec<RsaPublicKey>>,
) {
    let (answer, fetched) = mpsc::channel::<Vec<RsaPublicKey>>();
    let secure = SecureChat::new(false, move || fetched.recv().unwrap_or_default());
    let (mut hub, rx) = hub_with_secure_chat(SyncData::empty(), Some(Arc::new(secure)));
    hub.guests.update(0, |g| g.placed = true);
    (hub, rx, answer)
}

fn answer(hub: &Hub, sender: &mpsc::Sender<Vec<RsaPublicKey>>, keys: Vec<RsaPublicKey>) {
    sender.send(keys).unwrap();
    let secure = hub.lan.shared.config.secure_chat.as_deref().unwrap();
    let _ = secure.keys();
}

fn session(services: &RsaPrivateKey, player: &RsaPrivateKey) -> S {
    let (expires_at, key) = (i64::MAX / 2, player.public_der());
    let mut signed = BOB.to_be_bytes().to_vec();
    signed.extend(expires_at.to_be_bytes());
    signed.extend(&key);
    S::ChatSessionUpdate(play::ChatSessionUpdate {
        session: SESSION,
        expires_at,
        key,
        key_signature: services.sign(SignatureHash::Sha1, &signed).unwrap(),
    })
}

fn said(text: &str, signature: Option<Vec<u8>>, timestamp: i64) -> S {
    S::Chat(play::Chat {
        message: text.into(),
        timestamp,
        salt: 5,
        signature,
        last_seen: play::LastSeenUpdate {
            offset: 0,
            acknowledged: [0; 3],
            checksum: 0,
        },
    })
}

fn queue(hub: &mut Hub, packets: impl IntoIterator<Item = S>) {
    hub.guests.update(0, |g| {
        g.inbox
            .extend(packets.into_iter().map(InboxItem::uncredited));
    });
}

fn tick(hub: &mut Hub) -> Vec<HostEvent> {
    let mut events = Vec::new();
    let mut world = World::new(horizon_world::registry::BlockStateId(0), 0);
    let border = crate::worldborder::WorldBorder::default();
    let mut next = 100;
    let mut ctx = make_ctx(&mut world, &mut next, &border);
    hub.process_inbox(
        0,
        &mut ctx,
        &mut events,
        true,
        &mut false,
        &mut false,
        &mut false,
        &mut false,
    );
    events
}

/// Each chat line, and whether it is secure.
fn lines(events: &[HostEvent]) -> Vec<(&str, bool)> {
    events
        .iter()
        .filter_map(|e| match e {
            HostEvent::Chat { line, secure } => Some((line.as_str(), *secure)),
            _ => None,
        })
        .collect()
}

#[test]
fn chat_waits_in_order_for_the_services_keys_and_the_tick_does_not() {
    let (mut hub, _rx, sender) = waiting_hub();
    let services = RsaPrivateKey::generate(1024).unwrap();
    let player = RsaPrivateKey::generate(2048).unwrap();
    let now = crate::lan::hub::chat::now_millis();
    let mut encoder = Encoder::new(BOB, SESSION);
    let mut signed = |text: &str| {
        let body = Body {
            content: text,
            timestamp: now,
            salt: 5,
            last_seen: &[],
        };
        let signature = encoder.sign(&player, &body).unwrap();
        said(text, Some(signature.to_vec()), now)
    };
    let (one, two, three) = (signed("one"), signed("two"), signed("three"));

    queue(
        &mut hub,
        [said("before", None, now), session(&services, &player), one],
    );
    queue(&mut hub, [S::PlayerInput(play::PlayerInput { flags: 32 })]);
    let events = tick(&mut hub);
    assert_eq!(lines(&events), [("<Bob> before", false)]);
    assert!(
        hub.guests[0].input == 32,
        "the packets behind the chat are handled"
    );
    queue(&mut hub, [two]);
    assert_eq!(lines(&tick(&mut hub)), []);

    answer(&hub, &sender, vec![services.public.clone()]);
    queue(&mut hub, [three]);
    let events = tick(&mut hub);
    assert_eq!(
        lines(&events),
        [
            ("<Bob> one", true),
            ("<Bob> two", true),
            ("<Bob> three", true)
        ]
    );
    assert!(hub.guests[0].chain.session().is_some());
    assert!(hub.guests[0].left_reason.is_empty(), "not kicked");
}

#[test]
fn chat_goes_out_unsigned_when_the_services_do_not_answer() {
    let (mut hub, _rx, sender) = waiting_hub();
    let services = RsaPrivateKey::generate(1024).unwrap();
    let player = RsaPrivateKey::generate(1024).unwrap();
    queue(
        &mut hub,
        [session(&services, &player), said("hello", None, 0)],
    );
    assert_eq!(lines(&tick(&mut hub)), []);
    answer(&hub, &sender, Vec::new());
    let events = tick(&mut hub);
    assert_eq!(lines(&events), [("<Bob> hello", false)]);
    assert!(events.iter().any(|e| matches!(e, HostEvent::Warn(why)
        if why == "Ignoring chat session from Bob due to missing Services public key")));
    assert!(hub.guests[0].chain.session().is_none());
}

/// Frozen for a hand-over, the waiting chat is dropped as any other, with its acknowledgements
/// taken; the session still waits for the keys.
#[test]
fn a_freeze_takes_the_waiting_acknowledgements() {
    let (mut hub, _rx, _sender) = waiting_hub();
    let services = RsaPrivateKey::generate(1024).unwrap();
    let player = RsaPrivateKey::generate(1024).unwrap();
    hub.guests.update(0, |g| {
        g.last_seen
            .add_pending(&[7; horizon_protocol::secure_chat::SIGNATURE_BYTES]);
    });
    let ack = S::ChatAck(play::ChatAck { offset: 1 });
    queue(
        &mut hub,
        [session(&services, &player), ack, said("hello", None, 0)],
    );
    tick(&mut hub);
    assert_eq!(hub.guests[0].chat_waits.len(), 3);
    assert_eq!(hub.guests[0].last_seen.tracked_count(), 21);
    hub.keep_acknowledgements(0, &mut Vec::new());
    assert_eq!(hub.guests[0].last_seen.tracked_count(), 20);
    assert_eq!(hub.guests[0].chat_waits.len(), 1);
    assert!(hub.guests[0].left_reason.is_empty(), "not kicked");
}

#[test]
fn worlds_share_a_key_fetch_until_it_fails() {
    use std::sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    };
    static FETCHES: AtomicUsize = AtomicUsize::new(0);
    let slot = Mutex::new(None);
    let services = RsaPrivateKey::generate(1024).unwrap();
    let open = |keys: Vec<RsaPublicKey>| {
        let secure = SecureChat::shared(&slot, move || {
            FETCHES.fetch_add(1, Ordering::Relaxed);
            keys
        });
        let _ = secure.keys();
        secure
    };
    assert!(open(Vec::new()).keys().is_empty());
    assert_eq!(open(vec![services.public.clone()]).keys().len(), 1);
    assert_eq!(FETCHES.load(Ordering::Relaxed), 2);
    assert_eq!(open(Vec::new()).keys().len(), 1);
    assert_eq!(FETCHES.load(Ordering::Relaxed), 2);
}

#[test]
fn a_key_fetch_that_panics_has_no_keys() {
    let secure = SecureChat::new(true, || panic!("no keys"));
    assert!(secure.keys().is_empty());
    assert!(secure.ready() && !secure.enforced());
}
