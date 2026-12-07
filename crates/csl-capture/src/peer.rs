//! Who may drive the recorder over its named pipe (SEC-205).
//!
//! The pipe DACL already limits access to the current user, but any process of that user
//! (including one started later by malware running as the user) could otherwise race the
//! desktop app to connect. After `ConnectNamedPipe` the recorder therefore checks the client
//! against the supervisor that launched it:
//!
//! * the client PID (`GetNamedPipeClientProcessId`) equals the expected supervisor PID
//!   (`csl-recorder --parent-pid`, else the recorder's actual parent process);
//! * the client is in the recorder's Windows session (`GetNamedPipeClientSessionId`);
//! * the client process was created no later than the recorder (it launched us), so a
//!   process that reused the supervisor's PID after it exited is refused.
//!
//! The facts are gathered by the Windows transport (`win::pipe`); the decision lives here so
//! it is unit-tested on every platform. Any fact that cannot be read fails closed.

/// What the recorder learned about a connected pipe client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeerFacts {
    pub pid: u32,
    pub session: u32,
    /// Process creation time (FILETIME ticks).
    pub created: u64,
}

/// The client the recorder expects: its supervisor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExpectedPeer {
    pub pid: u32,
    pub session: u32,
    /// The recorder's own creation time (FILETIME ticks); the supervisor started first.
    pub created_not_after: u64,
}

/// Why a pipe client was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PeerRejected {
    #[error("pipe client is process {actual}, expected the supervisor {expected}")]
    WrongProcess { actual: u32, expected: u32 },
    #[error("pipe client is in session {actual}, expected {expected}")]
    WrongSession { actual: u32, expected: u32 },
    #[error("pipe client process {pid} started after the recorder (PID reuse)")]
    StartedAfterRecorder { pid: u32 },
    #[error("could not identify the pipe client: {0}")]
    Unidentified(String),
}

/// Decide whether `facts` describe the expected supervisor.
pub fn verify(facts: &PeerFacts, expected: &ExpectedPeer) -> Result<(), PeerRejected> {
    if facts.pid == 0 || facts.pid != expected.pid {
        return Err(PeerRejected::WrongProcess {
            actual: facts.pid,
            expected: expected.pid,
        });
    }
    if facts.session != expected.session {
        return Err(PeerRejected::WrongSession {
            actual: facts.session,
            expected: expected.session,
        });
    }
    if facts.created == 0 || facts.created > expected.created_not_after {
        return Err(PeerRejected::StartedAfterRecorder { pid: facts.pid });
    }
    Ok(())
}

/// How many refused clients the recorder tolerates before giving up on the session (each
/// refusal disconnects that client and listens again).
pub const MAX_REJECTED_CLIENTS: u32 = 3;

#[cfg(test)]
mod tests {
    use super::*;

    const EXPECTED: ExpectedPeer = ExpectedPeer {
        pid: 4242,
        session: 1,
        created_not_after: 1_000,
    };

    fn facts(pid: u32, session: u32, created: u64) -> PeerFacts {
        PeerFacts {
            pid,
            session,
            created,
        }
    }

    #[test]
    fn only_the_supervisor_in_our_session_is_accepted() {
        assert_eq!(verify(&facts(4242, 1, 999), &EXPECTED), Ok(()));
        assert_eq!(verify(&facts(4242, 1, 1_000), &EXPECTED), Ok(()));
        assert!(matches!(
            verify(&facts(31337, 1, 10), &EXPECTED),
            Err(PeerRejected::WrongProcess { actual: 31337, .. })
        ));
        assert!(matches!(
            verify(&facts(0, 1, 10), &EXPECTED),
            Err(PeerRejected::WrongProcess { .. })
        ));
        assert!(matches!(
            verify(&facts(4242, 2, 10), &EXPECTED),
            Err(PeerRejected::WrongSession { .. })
        ));
        // A process that reused the supervisor's PID was created after the recorder.
        assert!(matches!(
            verify(&facts(4242, 1, 1_001), &EXPECTED),
            Err(PeerRejected::StartedAfterRecorder { pid: 4242 })
        ));
        assert!(matches!(
            verify(&facts(4242, 1, 0), &EXPECTED),
            Err(PeerRejected::StartedAfterRecorder { .. })
        ));
    }
}
