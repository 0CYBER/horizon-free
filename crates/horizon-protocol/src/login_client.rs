//! The client's half of the 26.4 login (docs: `ClientHandshakePacketListenerImpl`):
//! switching on the connection options the server names. The client and the
//! proxy's connection to its game (where the proxy is the client) run this one code.
use crate::{
    Result,
    connection::Connection,
    crypto::{OPTION_COMPRESSION, OPTION_ENCRYPTION, SessionKeys, Side},
};

/// `ClientHandshakePacketListenerImpl.applyConnectionOptions`: each option applies
/// inbound, then `response` goes out, then it applies outbound. Both `ApplyOptions`
/// and `LoginFinished` use it.
pub fn apply_connection_options(
    c: &mut Connection,
    options: u8,
    pending_compression: Option<i32>,
    pending_keys: Option<&SessionKeys>,
    response: &[u8],
) -> Result<()> {
    let compression = if options & OPTION_COMPRESSION != 0 {
        Some(
            pending_compression
                .ok_or_else(|| crate::Error::new("compression was enabled without a threshold"))?,
        )
    } else {
        None
    };
    let encryption = if options & OPTION_ENCRYPTION != 0 {
        let keys = pending_keys
            .ok_or_else(|| crate::Error::new("encryption was enabled before the key exchange"))?;
        Some((keys.stream_keys(Side::B), keys.iv_pair()))
    } else {
        None
    };
    if let Some(threshold) = compression {
        c.set_compression_inbound(threshold);
    }
    if let Some(((inbound, _), (server_to_client, _))) = &encryption {
        c.enable_inbound_encryption(inbound, server_to_client);
    }
    c.send(response)?;
    if let Some(threshold) = compression {
        c.set_compression_outbound(threshold);
    }
    if let Some(((_, outbound), (_, client_to_server))) = &encryption {
        c.enable_outbound_encryption(outbound, client_to_server);
    }
    Ok(())
}
