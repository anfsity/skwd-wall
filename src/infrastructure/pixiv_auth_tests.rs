use std::net::{SocketAddr, TcpListener};
use std::time::Duration;

use super::{CallbackArgs, deliver_callback, parse_callback_args, wait_for_callback};

#[test]
fn parses_cli_callback_arguments() {
    let none = parse_callback_args(&[String::from("--debug")]);
    assert!(none.is_none());

    let args = vec![
        String::from("--pixiv-callback"),
        String::from("--port"),
        String::from("41234"),
        String::from("--nonce"),
        String::from("deadbeef"),
        String::from("pixiv://account/login?code=xyz789&via=login"),
    ];
    assert_eq!(
        parse_callback_args(&args),
        Some(Ok(CallbackArgs {
            port: 41234,
            nonce: String::from("deadbeef"),
            uri: String::from("pixiv://account/login?code=xyz789&via=login"),
        }))
    );

    let bad_port = vec![
        String::from("--pixiv-callback"),
        String::from("--port"),
        String::from("0"),
        String::from("--nonce"),
        String::from("abc"),
        String::from("pixiv://account/login?code=1"),
    ];
    assert!(matches!(parse_callback_args(&bad_port), Some(Err(_))));
}

#[test]
fn delivers_and_verifies_loopback_callback() {
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).expect("bind");
    let port = listener.local_addr().expect("addr").port();
    listener.set_nonblocking(true).expect("nonblocking");

    let handle = std::thread::spawn(move || {
        // Send wrong nonce first, then valid nonce.
        let _ = deliver_callback(&CallbackArgs {
            port,
            nonce: String::from("wrong"),
            uri: String::from("pixiv://account/login?code=ignored"),
        });
        deliver_callback(&CallbackArgs {
            port,
            nonce: String::from("expected123"),
            uri: String::from("pixiv://account/login?code=real_code_42&via=login"),
        })
        .expect("deliver valid");
    });

    let code = wait_for_callback(&listener, "expected123", Duration::from_secs(5))
        .expect("receive code");
    handle.join().expect("sender joined");
    assert_eq!(code, "real_code_42");
}
