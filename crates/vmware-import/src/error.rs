//! The error type of every call of this crate.

use xapi::Fingerprint;

/// Result alias of this crate.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Everything that can go wrong talking to a vSphere server.
///
/// No variant ever holds the password or the session cookie.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The address could not be understood.
    #[error("invalid server address: {0}")]
    InvalidAddress(String),

    /// The server's certificate is not the trusted one. Show `fingerprint`
    /// to the user and connect again with it once confirmed.
    #[error("the certificate presented by {host} is not trusted (SHA-256 {fingerprint})")]
    UntrustedCertificate {
        host: String,
        fingerprint: Fingerprint,
    },

    /// The TLS settings could not be built.
    #[error("TLS setup failed: {0}")]
    TlsSetup(String),

    /// Network or HTTP failure.
    #[error("could not talk to the server: {0}")]
    Transport(#[source] reqwest::Error),

    /// The server did not answer in time.
    #[error("the server did not answer in time")]
    Timeout,

    /// Something answers at this address, but not a vSphere server.
    #[error("this is not a vSphere server ({0})")]
    NotVsphere(String),

    /// The server is too old.
    #[error("vSphere {version} is not supported (6.7 or later is needed)")]
    UnsupportedVersion { version: String },

    /// Wrong user name or password.
    #[error("wrong user name or password")]
    WrongLogin,

    /// The user may not do this. vSphere names the missing privilege for
    /// SOAP calls, not for files.
    #[error("the user has no permission for this{}", privilege.as_deref().map(|p| format!(" ({p})")).unwrap_or_default())]
    NoPermission { privilege: Option<String> },

    /// The session ended (idle too long, closed by an administrator, or
    /// logged out): connect again.
    #[error("the session on the vSphere server has expired")]
    SessionExpired,

    /// Any other failure reported by the server.
    #[error("the vSphere server reported an error: {message} ({kind})")]
    Fault {
        /// The vim25 fault type, such as `InvalidProperty`.
        kind: String,
        message: String,
    },

    /// An answer is larger than this client accepts.
    #[error("the answer to {0} is too large")]
    ResponseTooLarge(&'static str),

    /// An answer could not be understood.
    #[error("unexpected answer from the server: {0}")]
    Protocol(String),

    /// A path is not of the form `[datastore] folder/file`.
    #[error("not a usable datastore path: {0}")]
    BadDatastorePath(String),

    /// The file does not exist on the datastore.
    #[error("{file} was not found on the datastore")]
    FileNotFound { file: String },

    /// The server refused a file with this HTTP status. ESXi answers 500 for
    /// a file in use, such as a disk of a running VM.
    #[error("the server answered HTTP {status} for {file}")]
    Http { status: u16, file: String },

    /// The server sent the file from its start instead of the wanted part.
    #[error("the server does not support reading parts of {file}")]
    RangeIgnored { file: String },

    /// The size of the file changed while it was read.
    #[error("{file} changed while it was being read")]
    FileChanged { file: String },

    /// The connection kept failing while reading a file.
    #[error("reading {file} failed at byte {offset}, after {attempts} attempts: {last}")]
    Interrupted {
        file: String,
        offset: u64,
        attempts: u32,
        #[source]
        last: Box<Error>,
    },

    /// The connection was closed before the whole answer came.
    #[error("the connection was closed too early")]
    ClosedEarly,

    /// The disk is of a kind that cannot be read here.
    #[error("the disk {file} cannot be read: {problem}")]
    UnsupportedDisk { file: String, problem: DiskProblem },
}

impl Error {
    /// Whether trying the same request again can help.
    pub(crate) fn is_transient(&self) -> bool {
        match self {
            Error::Transport(_) | Error::Timeout | Error::ClosedEarly => true,
            Error::Http { status, .. } => matches!(status, 408 | 425 | 429 | 500 | 502..=504),
            _ => false,
        }
    }
}

/// Why a disk's descriptor is refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DiskProblem {
    /// The file is not a text disk descriptor.
    #[error("the file is not a disk descriptor")]
    NotADescriptor,
    /// The descriptor could not be understood.
    #[error("the disk descriptor is damaged ({0})")]
    Damaged(String),
    /// The disk is a snapshot or a linked clone.
    #[error("it depends on a parent disk")]
    HasParent,
    /// The disk is encrypted.
    #[error("it is encrypted")]
    Encrypted,
    /// The data is in a format other than flat; it holds the extent type of
    /// the descriptor (`SPARSE`, `VMFSSPARSE`, `SESPARSE`, `VMFSRDM`, …).
    #[error("its data is in the format {0}")]
    ExtentKind(String),
    /// The data is not a file next to the descriptor (vSAN and vVol disks).
    #[error("its data is not in a file ({0})")]
    NotAFile(String),
    /// The extent's file is smaller than the descriptor says.
    #[error("its data file {0} is too short")]
    ExtentTooShort(String),
}
