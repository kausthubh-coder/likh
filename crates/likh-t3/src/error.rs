use std::fmt;

/// Everything that can go wrong talking to T3. Every message is safe to show
/// the person and to log: none of them carries a token, a code or a verifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum T3Error {
    /// No T3 server answers at that address, or none is running here.
    NotRunning(String),
    /// Likh has no saved sign-in for this server. Run [`crate::SignIn`].
    NotSignedIn,
    /// T3 no longer accepts the saved sign-in (revoked in Settings →
    /// Connections, or past its 30 days). Forget it and sign in again.
    Expired,
    /// The sign-in didn't finish: declined, timed out, or T3 refused the code.
    SignIn(String),
    /// T3 refused because of what the person approved (read-only access, a
    /// Labs setting that is off, a mode above the approved ceiling).
    Denied(String),
    /// T3 refused the operation itself. `code` is T3's own failure code.
    Refused { code: String, message: String },
    /// The thread changed since the caller looked (another run, no run,
    /// another group). Nothing was sent.
    Changed(String),
    /// The caller passed something this crate won't send.
    Invalid(String),
    /// T3 answered with something this crate doesn't understand.
    Protocol(String),
    /// The OS credential store failed.
    Store(String),
}

impl fmt::Display for T3Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            T3Error::NotRunning(why) => write!(f, "T3 Code isn't reachable: {why}"),
            T3Error::NotSignedIn => write!(f, "Likh isn't connected to T3 Code yet."),
            T3Error::Expired => write!(f, "T3 Code no longer accepts Likh's sign-in. Connect again to approve it."),
            T3Error::SignIn(why) => write!(f, "Connecting to T3 Code didn't finish: {why}"),
            T3Error::Denied(why) => write!(f, "T3 Code refused: {why}"),
            T3Error::Refused { message, .. } => write!(f, "T3 Code refused: {message}"),
            T3Error::Changed(why) => write!(f, "{why} Nothing was sent."),
            T3Error::Invalid(why) => write!(f, "{why}"),
            T3Error::Protocol(why) => write!(f, "T3 Code answered unexpectedly: {why}"),
            T3Error::Store(why) => write!(f, "The credential store failed: {why}"),
        }
    }
}

impl std::error::Error for T3Error {}

pub type Result<T> = std::result::Result<T, T3Error>;
