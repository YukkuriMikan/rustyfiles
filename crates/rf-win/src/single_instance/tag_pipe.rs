//! One request and one response per local connection. A desktop may be allowed
//! to read a request but not to open a second pipe created under SSH.
use std::fs::File;
use std::io::{Read, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT};
use windows::Win32::System::Pipes::{GetNamedPipeClientProcessId, GetNamedPipeServerProcessId, PeekNamedPipe};

use super::{TagPeer, cli_peer, listen, names_for, open_pipe};

pub(super) mod security;

const TIMEOUT: Duration = Duration::from_secs(12);
const LIMIT: usize = 60 * 1024;
const NO_REPLY: &str = "No complete reply on the tag connection. Verify current tags before retrying.";

fn write_frame(pipe: &mut File, text: &str) -> Result<(), &'static str> {
    if text.is_empty() || text.len() > LIMIT || text.contains(['\n', '\r']) {
        return Err("Invalid tag message size or line break.");
    }
    let mut data = text.as_bytes().to_vec();
    data.push(b'\n');
    pipe.write_all(&data).map_err(|_| "Tag pipe write failed. Verify current tags before retrying.")
}

// Both ends keep the pipe open for the answer. Require a complete frame before
// processing an edit, even if the caller has already gone away.
fn read_frame(pipe: &mut File) -> Result<String, &'static str> {
    let deadline = Instant::now() + TIMEOUT;
    let mut data = Vec::new();
    let mut buf = [0u8; 8192];
    while Instant::now() < deadline {
        let mut ready = 0;
        // SAFETY: the worker owns the synchronous pipe and is its only reader.
        unsafe { PeekNamedPipe(HANDLE(pipe.as_raw_handle()), None, 0, None, Some(&mut ready), None) }.map_err(|_| NO_REPLY)?;
        if ready == 0 {
            std::thread::sleep(Duration::from_millis(5));
            continue;
        }
        let count = buf.len().min(ready as usize);
        let n = pipe.read(&mut buf[..count]).map_err(|_| NO_REPLY)?;
        if n == 0 { return Err(NO_REPLY); }
        data.extend_from_slice(&buf[..n]);
        if data.last() == Some(&b'\n') {
            data.pop();
            if !data.is_empty() && data.len() <= LIMIT && !data.contains(&b'\n') && !data.contains(&b'\r') {
                return String::from_utf8(data).map_err(|_| "Invalid UTF-8 in tag message.");
            }
            break;
        }
        if data.len() > LIMIT { break; }
    }
    Err(NO_REPLY)
}

/// Validate the server before sending anything and never resubmit an edit.
pub fn request_cli(app: &str, request: &str) -> Result<String, String> {
    let mut session = 0;
    unsafe { windows::Win32::System::RemoteDesktop::ProcessIdToSessionId(std::process::id(), &mut session) }
        .map_err(|_| "Cannot determine the tag client session.")?;
    if session == 0 {
        security::allow_own_image_query().map_err(|e| format!("Cannot enable tag client identity check: {e}"))?;
    }
    let h = open_pipe(&names_for(app).1, GENERIC_READ.0 | GENERIC_WRITE.0, SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION)
        .map_err(|e| format!("Start the matching RustyFiles instance first. Tag pipe open failed ({:?}).", e.code()))?;
    // SAFETY: take ownership of this fresh handle exactly once, before any early returns.
    let mut pipe = unsafe { File::from_raw_handle(h.0) };
    let mut pid = 0;
    unsafe { GetNamedPipeServerProcessId(h, &mut pid) }.map_err(|_| "Cannot identify the RustyFiles tag server.")?;
    cli_peer(pid, TagPeer::Server).map_err(|why| format!("Start the matching RustyFiles instance first. Server check failed: {why}."))?;
    write_frame(&mut pipe, request)?;
    let response = read_frame(&mut pipe)?;
    if let Some(why) = response.strip_prefix("rejected: ") {
        return Err(format!("RustyFiles rejected the tag client: {why}. No command was run."));
    }
    Ok(response)
}

/// The UI gets only an in-process response sender. Pipe I/O stays on the
/// connection worker, including while a SQLite write is being committed.
pub fn serve_cli(app: &str, on_request: impl Fn(mpsc::Sender<String>, String) + Send + Sync + 'static) {
    listen(app, true, move |h| {
        // SAFETY: this worker owns the connected handle until the reply is written.
        // Closing it normally lets the client drain the reply. DisconnectNamedPipe
        // would discard bytes not yet read by the other process.
        let mut pipe = unsafe { File::from_raw_handle(h.0) };
        let mut pid = 0;
        let check = unsafe { GetNamedPipeClientProcessId(h, &mut pid) }
            .map_err(|_| "client PID unavailable").and_then(|_| cli_peer(pid, TagPeer::ClientOnUserOnlyPipe));
        if let Err(why) = check {
            log::warn!("tags: rejected client before dispatch: {why}");
            let _ = write_frame(&mut pipe, &format!("rejected: {why}"));
            return;
        }
        let Ok(text) = read_frame(&mut pipe) else {
            log::warn!("tags: incomplete or invalid request");
            return;
        };
        let (tx, rx) = mpsc::channel();
        on_request(tx, text);
        match rx.recv_timeout(TIMEOUT) {
            Ok(reply) => {
                if write_frame(&mut pipe, &reply).is_err() { log::warn!("tags: failed to send response"); }
            }
            Err(e) => log::warn!("tags: no response from the tag store: {e}"),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn tag_replies_stay_on_their_own_connection_and_a_command_runs_once() {
        let name = format!("rf-tags-test-{}", std::process::id());
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        serve_cli(&name, move |reply, msg| {
            count.fetch_add(1, Ordering::SeqCst);
            if msg == "drop" { return; }
            reply.send(msg).unwrap();
        });
        // The listener starts asynchronously. A probe that never sends a frame
        // must neither invoke the handler nor hold the next client up.
        let until = Instant::now() + Duration::from_secs(5);
        let h = loop {
            if let Ok(h) = open_pipe(&names_for(&name).1, GENERIC_WRITE.0, Default::default()) { break h; }
            assert!(Instant::now() < until, "tag pipe did not start");
            std::thread::sleep(Duration::from_millis(10));
        };
        let mut partial = unsafe { File::from_raw_handle(h.0) };
        partial.write_all(b"unfinished").unwrap();
        std::thread::scope(|scope| {
            for i in 0..6 {
                let name = &name;
                scope.spawn(move || {
                    let text = format!("{i}{}", "x".repeat(LIMIT - 1));
                    assert_eq!(request_cli(name, &text).unwrap(), text);
                });
            }
        });
        drop(partial);
        for invalid in ["", "first\nsecond", &"x".repeat(LIMIT + 1)] {
            assert!(request_cli(&name, invalid).is_err());
        }
        assert!(request_cli(&name, "drop").is_err());
        assert_eq!(request_cli(&name, "日本語").unwrap(), "日本語");
        assert_eq!(calls.load(Ordering::SeqCst), 8);
    }
}
