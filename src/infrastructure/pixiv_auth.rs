use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use wall_proto::pixiv::{encode_base64url, extract_callback_code, login_url, pkce_challenge};

const CALLBACK_FLAG: &str = "--pixiv-callback";
const LOGIN_TIMEOUT: Duration = Duration::from_secs(180);
const POLL_INTERVAL: Duration = Duration::from_millis(100);
const IO_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_LINE_BYTES: usize = 4096;

static LOGIN_IN_PROGRESS: AtomicBool = AtomicBool::new(false);

struct LoginGuard;

impl LoginGuard {
    fn acquire() -> Result<Self, String> {
        LOGIN_IN_PROGRESS
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| Self)
            .map_err(|_| String::from("Pixiv sign-in is already in progress"))
    }
}

impl Drop for LoginGuard {
    fn drop(&mut self) {
        LOGIN_IN_PROGRESS.store(false, Ordering::Release);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CallbackArgs {
    pub port: u16,
    pub nonce: String,
    pub uri: String,
}

pub(crate) fn parse_callback_args(arguments: &[String]) -> Option<Result<CallbackArgs, String>> {
    if !arguments.iter().any(|arg| arg == CALLBACK_FLAG) {
        return None;
    }
    let mut port: Option<u16> = None;
    let mut nonce: Option<String> = None;
    let mut uri: Option<String> = None;
    let mut iter = arguments.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            CALLBACK_FLAG => {}
            "--port" => {
                let raw = iter.next().map(String::as_str).unwrap_or_default();
                let Ok(parsed) = raw.parse::<u16>() else {
                    return Some(Err(format!("invalid Pixiv callback port: {raw}")));
                };
                if parsed == 0 {
                    return Some(Err(String::from("Pixiv callback port must be non-zero")));
                }
                port = Some(parsed);
            }
            "--nonce" => {
                let value = iter.next().cloned().unwrap_or_default();
                if value.is_empty() {
                    return Some(Err(String::from("missing Pixiv callback nonce")));
                }
                nonce = Some(value);
            }
            other if !other.starts_with("--") && uri.is_none() => {
                uri = Some(other.to_string());
            }
            _ => {}
        }
    }
    let Some(port) = port else {
        return Some(Err(String::from("missing --port for Pixiv callback")));
    };
    let Some(nonce) = nonce else {
        return Some(Err(String::from("missing --nonce for Pixiv callback")));
    };
    let Some(uri) = uri else {
        return Some(Err(String::from("missing callback URI for Pixiv callback")));
    };
    Some(Ok(CallbackArgs { port, nonce, uri }))
}

pub fn try_handle_cli_callback(arguments: &[String]) -> Option<i32> {
    let parsed = parse_callback_args(arguments)?;
    match parsed.and_then(|args| deliver_callback(&args)) {
        Ok(()) => Some(0),
        Err(err) => {
            eprintln!("skwd-wall pixiv callback: {err}");
            Some(1)
        }
    }
}

pub(crate) fn deliver_callback(args: &CallbackArgs) -> Result<(), String> {
    let code = extract_callback_code(&args.uri)
        .ok_or_else(|| String::from("callback URI did not contain a valid Pixiv auth code"))?;
    let addr = SocketAddr::from(([127, 0, 0, 1], args.port));
    let mut stream = TcpStream::connect_timeout(&addr, IO_TIMEOUT)
        .map_err(|err| format!("connect to Pixiv login listener: {err}"))?;
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    writeln!(stream, "{}\t{code}", args.nonce)
        .map_err(|err| format!("send Pixiv auth code: {err}"))?;
    let _ = stream.flush();
    let mut reply = String::new();
    let _ = BufReader::new(stream).read_line(&mut reply);
    Ok(())
}

#[cfg(target_os = "windows")]
pub fn begin_login() -> Result<String, String> {
    let _guard = LoginGuard::acquire()?;
    let (verifier, challenge, nonce) = generate_pkce_and_nonce()?;
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .map_err(|err| format!("bind Pixiv callback listener: {err}"))?;
    let port = listener
        .local_addr()
        .map_err(|err| format!("read Pixiv listener port: {err}"))?
        .port();
    listener
        .set_nonblocking(true)
        .map_err(|err| format!("configure Pixiv callback listener: {err}"))?;

    let protocol = crate::infrastructure::windows::pixiv_protocol::install(port, &nonce)?;
    let url = login_url(&challenge);
    crate::infrastructure::browser::open_url(&url)
        .map_err(|err| format!("open Pixiv sign-in page: {err}"))?;

    let code = wait_for_callback(&listener, &nonce, LOGIN_TIMEOUT)?;
    drop(protocol);
    crate::infrastructure::windows::pixiv_exchange_code(&code, &verifier)
}

#[cfg(not(target_os = "windows"))]
pub fn begin_login() -> Result<String, String> {
    Err(String::from("automatic pixiv:// sign-in is only supported on Windows"))
}

#[cfg(target_os = "windows")]
fn generate_pkce_and_nonce() -> Result<(String, String, String), String> {
    let mut verifier_bytes = [0u8; 32];
    getrandom::fill(&mut verifier_bytes)
        .map_err(|err| format!("generate PKCE verifier entropy: {err}"))?;
    let verifier = encode_base64url(&verifier_bytes);
    let challenge = pkce_challenge(&verifier);

    let mut nonce_bytes = [0u8; 16];
    getrandom::fill(&mut nonce_bytes).map_err(|err| format!("generate callback nonce: {err}"))?;
    let mut nonce = String::with_capacity(32);
    for byte in nonce_bytes {
        use std::fmt::Write as _;
        let _ = write!(nonce, "{byte:02x}");
    }
    Ok((verifier, challenge, nonce))
}

pub(crate) fn wait_for_callback(
    listener: &TcpListener,
    expected_nonce: &str,
    timeout: Duration,
) -> Result<String, String> {
    let deadline = Instant::now() + timeout;
    loop {
        match listener.accept() {
            Ok((mut stream, _)) => {
                let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
                let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
                if let Some(code) = read_verified_code(&mut stream, expected_nonce) {
                    let _ = stream.write_all(b"OK\n");
                    let _ = stream.flush();
                    return Ok(code);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                if Instant::now() >= deadline {
                    return Err(String::from("Pixiv sign-in timed out"));
                }
                std::thread::sleep(POLL_INTERVAL);
            }
            Err(err) => return Err(format!("wait for Pixiv callback: {err}")),
        }
    }
}

fn read_verified_code(stream: &mut TcpStream, expected_nonce: &str) -> Option<String> {
    let mut line = Vec::with_capacity(256);
    let mut reader = BufReader::new(&*stream);
    let mut buf = [0u8; 256];
    loop {
        let Ok(read) = std::io::Read::read(&mut reader, &mut buf) else {
            break;
        };
        if read == 0 {
            break;
        }
        line.extend_from_slice(&buf[..read]);
        if line.contains(&b'\n') || line.len() >= MAX_LINE_BYTES {
            break;
        }
    }
    let text = String::from_utf8_lossy(&line);
    let first = text.lines().next()?.trim();
    let (nonce, code) = first.split_once('\t')?;
    let code = code.trim();
    if nonce == expected_nonce && !code.is_empty() { Some(code.to_string()) } else { None }
}

#[cfg(test)]
#[path = "pixiv_auth_tests.rs"]
mod tests;
