//! The server's half of the 26.4 login (docs: `ServerLoginPacketListenerImpl` and
//! `SessionKeyExchange`): the key packet, the client's key and signature, then
//! the connection options. The LAN host and the proxy both run this one code.
use crate::{
    Result,
    connection::Connection,
    crypto::{
        KeyExchange, OPTION_ENCRYPTION, Peer, SessionInfo, SessionKeys, Side, public_key_from_der,
    },
    packets::login,
};

/// `ServerLoginPacketListenerImpl`: send `ClientboundKeyPacket`, read the
/// client's `ServerboundKeyPacket`, agree on the shared secret and verify the
/// client's signature. `hasJoinedServer` runs between this and
/// [`apply_encryption`], so a refused login goes out unencrypted.
pub fn key_exchange(
    c: &mut Connection,
    exchange: &KeyExchange,
    server_der: &[u8],
    name: &str,
) -> Result<SessionKeys> {
    let mut salt_bytes = [0u8; 8];
    crate::crypto::random_bytes(&mut salt_bytes)?;
    let salt = i64::from_be_bytes(salt_bytes);
    c.send(
        &login::Clientbound::Key(login::Key {
            salt,
            server_id: "server".into(),
            public_key: server_der.to_vec(),
            should_authenticate: true,
        })
        .encode(),
    )?;
    let (id, payload) = c.recv()?;
    let (client_key_der, signature) = match login::Serverbound::decode(id, &payload)? {
        login::Serverbound::Key(k) => (k.client_key, k.signature),
        _ => return Err(crate::Error::new("unexpected packet during login")),
    };
    let client_key = public_key_from_der(&client_key_der)?;
    let shared = exchange.agree(&client_key)?;
    let keys = SessionKeys::derive(
        &shared,
        SessionInfo {
            protocol: crate::PROTOCOL_VERSION,
            salt,
            authentication_requested: true,
        },
        Peer {
            name: "server",
            key_der: server_der,
        },
        Peer {
            name,
            key_der: &client_key_der,
        },
    );
    if !keys.verify_integrity_digest(&signature) {
        return Err(crate::Error::new("signature mismatch"));
    }
    Ok(keys)
}

/// `ServerLoginPacketListenerImpl`: send `ApplyOptions(ENCRYPTION)`, read the
/// client's `OptionsApplied`, then switch encryption on.
pub fn apply_encryption(c: &mut Connection, keys: &SessionKeys) -> Result<()> {
    c.send(
        &login::Clientbound::ApplyOptions(login::ApplyOptions {
            options: OPTION_ENCRYPTION,
        })
        .encode(),
    )?;
    let (id, payload) = c.recv()?;
    match login::Serverbound::decode(id, &payload)? {
        login::Serverbound::OptionsApplied(_) => {}
        _ => return Err(crate::Error::new("unexpected packet during login")),
    }
    let (inbound, outbound) = keys.stream_keys(Side::A);
    let (server_to_client, client_to_server) = keys.iv_pair();
    c.enable_encryption_keys(
        (&inbound, &client_to_server),
        (&outbound, &server_to_client),
    );
    Ok(())
}
