//! Why a request to a host did not do what the co-admin asked.

use serde::Serialize;
use ts_rs::TS;

use crate::sync_host::NOT_HOSTING;

/// What sort of refusal or failure it was, for a caller that acts on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum AdminProblemKind {
    /// Nothing answered at the address.
    Unreachable,
    /// It was reached, but the answer did not come. The change may have been
    /// made all the same.
    NoAnswer,
    /// The address sends its visitors on to another one.
    Redirected,
    /// The token is wrong or revoked.
    TokenRefused,
    /// The token is known, and its role does not allow this.
    NotAllowed,
    /// Something else is going on at the host, or it has nothing to do this to.
    Conflict,
    /// Somebody changed what the request was based on.
    Changed,
    /// The host does not have this route.
    Unsupported,
    /// The host serves no server at this address at the moment.
    NotHosting,
    /// The host refused what was sent, and said why.
    Refused,
    /// The host failed.
    HostFailed,
    /// The co-admin called it off.
    Cancelled,
    /// It failed on this computer, before the host was asked.
    Local,
}

/// A failed request. `message` is the host's own error where it gave one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AdminProblem {
    pub kind: AdminProblemKind,
    pub message: String,
}

impl AdminProblem {
    pub fn new(kind: AdminProblemKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub fn local(message: impl Into<String>) -> Self {
        Self::new(AdminProblemKind::Local, message)
    }

    /// The same problem in words for somebody who does not know what a token
    /// store, a role or a status code is, and with what they can do about it.
    pub fn explained(self) -> Self {
        use AdminProblemKind::*;
        let message = match self.kind {
            TokenRefused => "The host does not accept your token. It was mistyped, or the \
                 server's owner has revoked it. Ask the owner for a new one."
                .to_string(),
            NotAllowed => format!(
                "Your token does not allow this. The server's owner decides what each co-admin \
                 may do. The host says: {}",
                self.message
            ),
            Changed => "Somebody else has changed what is staged since this page last read it, so \
                 nothing was done. The page now shows it as it is. Look at it again first."
                .to_string(),
            Unsupported => "The host cannot do this. It runs an older version of Lerevar, which \
                 the server's owner can update, or there is no Lerevar host at this address."
                .to_string(),
            NotHosting if self.message == NOT_HOSTING => "The host answers, but it serves no \
                 server right now. The server's owner can start it."
                .to_string(),
            Unreachable => format!(
                "{} Check your own connection first. The host may be down, or have another \
                 address by now.",
                self.message
            ),
            NoAnswer => format!(
                "{} What you asked for may have been done all the same. Refresh the page in a \
                 while to see.",
                self.message
            ),
            // It says which server it is about, and what is the matter.
            NotHosting => self.message,
            Redirected | Conflict | Refused | HostFailed | Cancelled | Local => self.message,
        };
        Self {
            kind: self.kind,
            message,
        }
    }
}

impl std::fmt::Display for AdminProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// For the command line. That a host does not have a route is said in plain words, as an
/// empty `404` tells nobody anything.
impl From<AdminProblem> for String {
    fn from(problem: AdminProblem) -> Self {
        match problem.kind {
            AdminProblemKind::Unsupported => problem.explained().message,
            _ => problem.message,
        }
    }
}
