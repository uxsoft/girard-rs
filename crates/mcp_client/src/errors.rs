//! How a server can fail a request, and what a failed `server/discover`
//! says about the protocol era it speaks.

use anyhow::{Result, bail};
use serde_json::Value;

use crate::protocol::{self, MODERN};

/// The server asked for credentials Girard doesn't have (HTTP 401 or 403).
#[derive(Debug)]
pub struct NeedsAuth {
    pub status: u16,
}

impl std::fmt::Display for NeedsAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "The server needs a sign-in (HTTP {})",
            status(self.status)
        )
    }
}

impl std::error::Error for NeedsAuth {}

/// An HTTP server answered with an error status; its body may hold a
/// JSON-RPC error.
#[derive(Debug)]
pub struct HttpStatus {
    pub status: u16,
    pub body: String,
}

impl HttpStatus {
    /// The JSON-RPC error in the body, if it holds one.
    fn error(&self) -> Option<Value> {
        let body = serde_json::from_str::<Value>(&self.body).ok()?;
        body.get("error").cloned()
    }
}

impl std::fmt::Display for HttpStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let message = self
            .error()
            .and_then(|e| e["message"].as_str().map(str::to_string))
            .unwrap_or_else(|| self.body.clone());
        write!(f, "HTTP {}: {message}", status(self.status))
    }
}

impl std::error::Error for HttpStatus {}

/// The server can't be reached, or its process is gone: whatever it is
/// asked next can't get through either.
#[derive(Debug)]
pub(crate) struct Unreachable(pub(crate) String);

impl std::fmt::Display for Unreachable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Unreachable {}

/// `401 Unauthorized`, as reqwest names it.
fn status(code: u16) -> String {
    reqwest::StatusCode::from_u16(code).map_or_else(|_| code.to_string(), |s| s.to_string())
}

/// A JSON-RPC error a server answered with.
#[derive(Debug)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    pub data: Value,
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for RpcError {}

impl RpcError {
    fn of(err: &Value) -> Self {
        Self {
            code: err["code"].as_i64().unwrap_or_default(),
            message: err["message"]
                .as_str()
                .map_or_else(|| err.to_string(), str::to_owned),
            data: err["data"].clone(),
        }
    }
}

/// The result of a response, or its error.
pub(crate) fn outcome(msg: &Value) -> Result<Value> {
    match msg.get("error") {
        Some(err) => Err(RpcError::of(err).into()),
        None => Ok(msg["result"].clone()),
    }
}

/// An [`agent_core::rpc`] error as an [`RpcError`] when it carries the
/// server's JSON-RPC error; any other error as it is, its context kept.
pub(crate) fn from_rpc(err: anyhow::Error) -> anyhow::Error {
    match err
        .chain()
        .find_map(|e| e.downcast_ref::<agent_core::rpc::RpcError>())
    {
        Some(rpc) => RpcError {
            code: rpc.code,
            message: rpc.message.clone(),
            data: rpc.data.clone(),
        }
        .into(),
        None => err,
    }
}

/// The JSON-RPC error of the stateless revision `err` carries, if the
/// server sent one: a sign that it speaks that revision.
fn modern_error(err: &anyhow::Error) -> Option<RpcError> {
    let rpc = match err.downcast_ref::<RpcError>() {
        Some(rpc) => RpcError {
            code: rpc.code,
            message: rpc.message.clone(),
            data: rpc.data.clone(),
        },
        None => RpcError::of(&err.downcast_ref::<HttpStatus>()?.error()?),
    };
    protocol::is_modern_error(rpc.code).then_some(rpc)
}

/// What a `server/discover` `answer` shows (`None`: it timed out): the
/// result of a server of the stateless revision, `None` for one to try the
/// handshake with, or why the server can't be used.
pub(crate) fn discovered(answer: Option<Result<Value>>) -> Result<Option<Value>> {
    let Some(answer) = answer else {
        return Ok(None);
    };
    match answer {
        Ok(result)
            if result["supportedVersions"]
                .as_array()
                .is_some_and(|v| v.iter().any(|v| v == MODERN)) =>
        {
            Ok(Some(result))
        }
        Ok(_) => Ok(None),
        Err(err) if err.is::<NeedsAuth>() || err.is::<Unreachable>() => Err(err),
        Err(err) => match modern_error(&err) {
            // It speaks the stateless revision, but not ours.
            Some(rpc) if rpc.code == protocol::UNSUPPORTED_VERSION => {
                let supported = rpc.data["supported"]
                    .as_array()
                    .map(|v| {
                        v.iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_default();
                bail!("It speaks MCP {supported}, which Girard doesn't yet")
            }
            Some(rpc) => bail!("{}", rpc.message),
            // Anything else is the handshake era's: an error, a body that
            // isn't JSON-RPC, no body at all or a stream closed unanswered.
            None => Ok(None),
        },
    }
}
