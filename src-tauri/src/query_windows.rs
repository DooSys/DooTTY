//! Bounded, finite queries. Callers supply only fixed read-only command forms.
use std::{
    io::Read,
    os::windows::process::CommandExt,
    process::{ChildStdout, Command, ExitStatus, Stdio},
    time::{Duration, Instant},
};
pub fn query(args: &[String], timeout: Duration) -> Result<String, String> {
    let (status, bytes) = query_bytes(args, timeout, 256 * 1024)?;
    if !status.success() {
        return Err(format!("WSL query failed ({:?})", status.code()));
    }
    Ok(dootty::management::decode_output(&bytes))
}

pub fn query_bytes(
    args: &[String],
    timeout: Duration,
    max_bytes: usize,
) -> Result<(ExitStatus, Vec<u8>), String> {
    let (status, bytes) = query_stdout(args, timeout, move |mut stdout| {
        let mut bytes = Vec::new();
        (&mut stdout)
            .take(max_bytes as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        std::io::copy(&mut stdout, &mut std::io::sink()).map_err(|e| e.to_string())?;
        if bytes.len() > max_bytes {
            return Err(format!("WSL query output exceeds {} KiB", max_bytes / 1024));
        }
        Ok(bytes)
    })?;
    Ok((status, bytes?))
}

pub fn query_stdout<T: Send + 'static>(
    args: &[String],
    timeout: Duration,
    read: impl FnOnce(ChildStdout) -> Result<T, String> + Send + 'static,
) -> Result<(ExitStatus, Result<T, String>), String> {
    let mut child = Command::new(super::wsl_path()?)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(0x08000000)
        .spawn()
        .map_err(|e| e.to_string())?;
    let stdout = child.stdout.take().ok_or("WSL output unavailable")?;
    let reader = std::thread::spawn(move || read(stdout));
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(25)),
            result => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(match result {
                    Err(e) => e.to_string(),
                    _ => "WSL query timed out".into(),
                });
            }
        }
    };
    Ok((
        status,
        reader.join().map_err(|_| "WSL query reader failed")?,
    ))
}
