//! Classification of `client` login/session exit errors into `api::lifecycle` enums.

use api::lifecycle::{SessionEndCause, TransportFailure};
use client::client::client::SessionExitReason;
use client::client::{LoginStage, LoginTransportError};

/// Classify a client login transport error into `api::lifecycle::TransportFailure`.
pub const fn classify_transport_failure(error: &LoginTransportError) -> TransportFailure {
    match error.stage {
        LoginStage::Connect => TransportFailure::Connect,
        LoginStage::SendHello | LoginStage::SendLogin => TransportFailure::Write,
        LoginStage::ReadHello
        | LoginStage::ReadSeed
        | LoginStage::ReadResponse
        | LoginStage::ReadTransferDelay
        | LoginStage::ReadAccept => {
            if matches!(error.kind, std::io::ErrorKind::UnexpectedEof) {
                TransportFailure::Closed
            } else {
                TransportFailure::Read
            }
        }
    }
}

/// Classify a client session exit reason into `api::lifecycle::SessionEndCause`.
pub fn classify_session_end(reason: &SessionExitReason) -> SessionEndCause {
    match reason {
        SessionExitReason::ServerLogout { .. } => SessionEndCause::ServerLogout,
        SessionExitReason::ReadEof => SessionEndCause::ReadEof,
        SessionExitReason::ReadError { .. } => SessionEndCause::ReadError,
        SessionExitReason::WriteError { .. } => SessionEndCause::WriteError,
        SessionExitReason::WebSocketClose { .. } => SessionEndCause::WebSocketClose,
        SessionExitReason::TlsError { .. } => SessionEndCause::TlsError,
        SessionExitReason::DeadServerDeadline { .. } => SessionEndCause::DeadServerDeadline,
        SessionExitReason::ProtocolError { .. } => SessionEndCause::ProtocolError,
        SessionExitReason::ConnectionLost => SessionEndCause::ConnectionLost,
    }
}
