//! Single-instance guard.
//!
//! The first process binds a Unix socket and listens on it; later launches
//! connect to that socket, send a focus request and exit. If the socket cannot
//! be used for any reason the process just starts normally.

use std::path::PathBuf;

use tokio::sync::mpsc::UnboundedReceiver;

/// Request sent by a secondary instance.
const FOCUS_REQUEST: &[u8] = b"focus\n";

/// Outcome of [`acquire`].
pub enum Instance {
    /// This process owns the socket. Every message on the receiver is a
    /// request from another launch to bring the window to the front.
    Primary(UnboundedReceiver<()>),
    /// Another instance is running and has been asked to focus; exit now.
    Secondary,
    /// The socket is unavailable (unsupported platform, no permissions, ...).
    /// Start normally without single-instance behaviour.
    Unavailable,
}

/// Socket location: `$XDG_RUNTIME_DIR/termicrab.sock`, falling back to
/// `<tmp>/termicrab-<user>.sock` when the runtime dir is not set.
pub fn socket_path() -> PathBuf {
    match std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir).join("termicrab.sock"),
        None => {
            let user = std::env::var("USER").unwrap_or_else(|_| "user".into());
            std::env::temp_dir().join(format!("termicrab-{user}.sock"))
        }
    }
}

#[cfg(unix)]
pub fn acquire() -> Instance {
    use std::io::Write;
    use std::os::unix::net::{UnixListener, UnixStream};

    let path = socket_path();

    match UnixStream::connect(&path) {
        Ok(mut stream) => {
            return match stream.write_all(FOCUS_REQUEST) {
                Ok(()) => Instance::Secondary,
                Err(e) => {
                    log::warn!("singleton: could not send focus request: {e}");
                    Instance::Unavailable
                }
            };
        }
        // Nothing is listening: either no socket or a stale file left by a
        // crashed instance. Remove the stale file and take over.
        Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
            let _ = std::fs::remove_file(&path);
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            log::warn!("singleton: cannot connect to {}: {e}", path.display());
            return Instance::Unavailable;
        }
    }

    let listener = match UnixListener::bind(&path) {
        Ok(l) => l,
        // Lost a race with another instance that bound first.
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            if let Ok(mut stream) = UnixStream::connect(&path) {
                if stream.write_all(FOCUS_REQUEST).is_ok() {
                    return Instance::Secondary;
                }
            }
            return Instance::Unavailable;
        }
        Err(e) => {
            log::warn!("singleton: cannot bind {}: {e}", path.display());
            return Instance::Unavailable;
        }
    };

    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let spawned = std::thread::Builder::new()
        .name("termicrab-singleton".into())
        .spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(1)));
                let mut buf = [0u8; 16];
                if matches!(std::io::Read::read(&mut stream, &mut buf), Ok(n) if n > 0)
                    && tx.send(()).is_err()
                {
                    break;
                }
            }
        });
    if let Err(e) = spawned {
        log::warn!("singleton: cannot start listener thread: {e}");
        let _ = std::fs::remove_file(&path);
        return Instance::Unavailable;
    }
    Instance::Primary(rx)
}

#[cfg(not(unix))]
pub fn acquire() -> Instance {
    Instance::Unavailable
}

/// Remove the socket file. Call on clean shutdown of the primary instance.
pub fn release() {
    let _ = std::fs::remove_file(socket_path());
}
