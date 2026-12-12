//! Private authenticated request/reply channel to the launching editor.

use std::time::Duration;

use nng::{
    Protocol, Socket,
    options::{Options, RecvTimeout, SendTimeout, protocol::reqrep::ResendTime},
};
use prost::Message;
use prost_types::Any;

pub(super) struct Client {
    socket: Socket,
    identity: Header,
}

// Never surface socket paths, tokens, untrusted server strings or raw NNG errors.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub(super) enum Failure {
    #[error("KiCad did not respond in time. Wait for the PCB to load and reconnect.")]
    Timeout,
    #[error("KiCad is busy. Finish loading the board, close any modal dialog and reconnect.")]
    Busy,
    #[error("The launching KiCad session ended. Launch BoardProof again from that editor.")]
    Session,
    #[error("This KiCad server does not support the requested operation.")]
    Unsupported,
    #[error("KiCad could not process the request for this PCB.")]
    BadRequest,
    #[error("KiCad rejected the request. Check the active PCB and reconnect.")]
    Rejected,
    #[error("Unexpected KiCad response. Verify the editor version and reconnect.")]
    Protocol,
    #[error("KiCad IPC disconnected. Reconnect or launch BoardProof from the PCB Editor toolbar.")]
    Closed,
}

impl From<Failure> for String {
    fn from(error: Failure) -> String {
        error.to_string()
    }
}

impl From<nng::Error> for Failure {
    fn from(error: nng::Error) -> Self {
        match error {
            nng::Error::TimedOut => Self::Timeout,
            _ => Self::Closed,
        }
    }
}

#[derive(Clone, Message)]
struct Header {
    #[prost(string, tag = "1")]
    token: String,
    #[prost(string, tag = "2")]
    client: String,
}

#[derive(Clone, Message)]
struct Request {
    #[prost(message, required, tag = "1")]
    identity: Header,
    #[prost(message, required, tag = "2")]
    command: Any,
}

#[derive(Clone, Message)]
struct Response {
    #[prost(message, required, tag = "1")]
    identity: Header,
    #[prost(message, required, tag = "2")]
    status: Status,
    #[prost(message, optional, tag = "3")]
    payload: Option<Any>,
}

#[derive(Clone, Message)]
struct Status {
    #[prost(int32, tag = "1")]
    code: i32,
}

pub(super) const PREFIX: &str = "type.googleapis.com/kiapi.common.commands.";

impl Client {
    pub(super) fn dial(uri: &str, token: String, timeout: Duration) -> Result<Self, Failure> {
        let socket = Socket::new(Protocol::Req0)?;
        socket.set_opt::<SendTimeout>(Some(timeout))?;
        socket.set_opt::<RecvTimeout>(Some(timeout))?;
        // A positive timer also replays a pending request immediately on pipe
        // loss. Never repeat an uncertain save, even if KiCad reconnects.
        socket.set_opt::<ResendTime>(None)?;
        socket.dial_async(uri)?;
        Ok(Self {
            socket,
            identity: Header {
                token,
                client: format!("org.boardproof.kicad-{}", std::process::id()),
            },
        })
    }

    fn exchange(&self, name: &str, body: impl Message) -> Result<Response, Failure> {
        let packet = Request {
            identity: self.identity.clone(),
            command: Any {
                type_url: format!("{PREFIX}{name}"),
                value: body.encode_to_vec(),
            },
        }
        .encode_to_vec();
        self.socket.send(packet.as_slice()).map_err(|(_, e)| e)?;
        let message = self.socket.recv()?;
        Response::decode(message.as_slice()).map_err(|_| Failure::Protocol)
    }

    pub(super) fn request(&self, name: &str, body: impl Message) -> Result<Any, Failure> {
        let reply = self.exchange(name, body)?;
        if reply.identity.token != self.identity.token {
            return Err(Failure::Session);
        }
        match reply.status.code {
            1 => reply.payload.ok_or(Failure::Protocol),
            2 => Err(Failure::Timeout),
            3 => Err(Failure::BadRequest),
            4 | 7 => Err(Failure::Busy),
            5 | 8 => Err(Failure::Unsupported),
            6 => Err(Failure::Session),
            _ => Err(Failure::Rejected),
        }
    }

    pub(super) fn query<T: Message + Default>(
        &self,
        name: &str,
        body: impl Message,
        reply: &str,
    ) -> Result<T, Failure> {
        let payload = self.request(name, body)?;
        if payload.type_url.strip_prefix(PREFIX) != Some(reply) {
            return Err(Failure::Protocol);
        }
        T::decode(payload.value.as_slice()).map_err(|_| Failure::Protocol)
    }
}

// A disposable live-test editor is launched by the harness, not the toolbar.
// The shipped action always requires its own launch token from KiCad.
#[cfg(test)]
pub(super) fn launch_token(uri: &str) -> Result<String, Failure> {
    if !uri
        .strip_prefix("ipc://")
        .is_some_and(|path| !path.is_empty() && !path.contains("://"))
    {
        return Err(Failure::Protocol);
    }
    let client = Client::dial(uri, String::new(), Duration::from_secs(3))?;
    let reply = client.exchange("GetVersion", ())?;
    if reply.status.code != 1
        || reply.identity.token.trim().is_empty()
        || reply
            .payload
            .as_ref()
            .and_then(|p| p.type_url.strip_prefix(PREFIX))
            != Some("GetVersionResponse")
    {
        return Err(Failure::Session);
    }
    Ok(reply.identity.token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_editor_connection_is_local_only() {
        for uri in ["", "ipc://", "tcp://localhost:9000", "ipc://tcp://other"] {
            assert_eq!(launch_token(uri), Err(Failure::Protocol));
        }
    }

    #[test]
    fn disconnect_must_not_replay_an_unacknowledged_save() {
        let client = Client::dial(
            "inproc://boardproof-no-retry",
            "test".into(),
            Duration::from_secs(1),
        )
        .unwrap();
        assert_eq!(client.socket.get_opt::<ResendTime>().unwrap(), None);
    }
}
