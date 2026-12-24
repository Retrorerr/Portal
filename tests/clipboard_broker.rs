//! Host-side tests for the inner Plasma <-> Android clipboard broker.

#[path = "../src/core/clipboard_broker.rs"]
#[allow(dead_code)]
mod broker;

use std::io::Cursor;

use broker::{
    base64_encoded_len, decode_base64, encode_ack, encode_base64, encode_clear_event,
    encode_value_event, read_request, AuthToken, BrokerState, ClientRequest, CodecError,
    HostEchoSuppressor, RequestKind, MAX_TEXT_BYTES, TOKEN_BYTES,
};

#[test]
fn token_roundtrip_and_constant_time_comparison_cover_lengths() {
    let token = AuthToken::from_bytes([0x5a; TOKEN_BYTES]);
    let encoded = token.to_hex();
    assert_eq!(encoded.len(), 64);
    assert_eq!(AuthToken::from_hex(&encoded), Ok(token.clone()));
    assert_eq!(
        AuthToken::from_hex(&encoded.to_ascii_uppercase()),
        Ok(token.clone())
    );
    assert!(token.constant_time_eq(&[0x5a; TOKEN_BYTES]));
    assert!(token.constant_time_eq_token(&token));
    assert!(!token.constant_time_eq(&[0x5a; TOKEN_BYTES - 1]));
    assert!(!token.constant_time_eq(&[0x5a; TOKEN_BYTES + 1]));
    assert!(!token.constant_time_eq(&[0x5b; TOKEN_BYTES]));
    assert_eq!(AuthToken::from_hex("00"), Err(CodecError::InvalidToken));
    assert_eq!(
        AuthToken::from_hex(&"g".repeat(64)),
        Err(CodecError::InvalidToken)
    );
}

#[test]
fn base64_codec_is_canonical_and_roundtrips_utf8() {
    for (raw, encoded) in [
        (b"f".as_slice(), "Zg=="),
        (b"fo".as_slice(), "Zm8="),
        (b"foo".as_slice(), "Zm9v"),
        ("clipboard 🙂".as_bytes(), "Y2xpcGJvYXJkIPCfmYI="),
    ] {
        assert_eq!(base64_encoded_len(raw.len()), Some(encoded.len()));
        assert_eq!(encode_base64(raw), Ok(encoded.to_owned()));
        assert_eq!(
            decode_base64(encoded.as_bytes(), raw.len()),
            Ok(raw.to_vec())
        );
    }
    assert_eq!(decode_base64(b"Zh==", 1), Err(CodecError::InvalidBase64));
    assert_eq!(decode_base64(b"Zm9=", 3), Err(CodecError::InvalidBase64));
    assert_eq!(decode_base64(b"Zg==\n", 1), Err(CodecError::InvalidBase64));
    assert_eq!(decode_base64(b"", 0), Err(CodecError::LengthOutOfRange));
    assert_eq!(decode_base64(b"Zm9v", 2), Err(CodecError::InvalidBase64));
}

#[test]
fn request_codec_preserves_clear_as_distinct_from_text() {
    let token = AuthToken::from_bytes([7; TOKEN_BYTES]);
    let hello = format!("LDCL/1 HELLO {}\n", token.to_hex());
    assert_eq!(
        read_request(&mut Cursor::new(hello)),
        Ok(ClientRequest::Hello(token))
    );
    assert_eq!(
        read_request(&mut Cursor::new(b"LDCL/1 SUBSCRIBE\n")),
        Ok(ClientRequest::Subscribe)
    );
    let push = "LDCL/1 PUSH 17\nbGluZSBvbmUKbGluZSB0d28=\n";
    assert_eq!(
        read_request(&mut Cursor::new(push)),
        Ok(ClientRequest::Push("line one\nline two".to_owned()))
    );
    assert_eq!(
        read_request(&mut Cursor::new(b"LDCL/1 CLEAR\n")),
        Ok(ClientRequest::Clear)
    );
    assert_eq!(
        read_request(&mut Cursor::new(b"LDCL/1 CLEAR extra\n".as_slice())),
        Err(CodecError::UnexpectedPayload)
    );
    assert_eq!(
        read_request(&mut Cursor::new(b"LDCL/2 SUBSCRIBE\n".as_slice())),
        Err(CodecError::UnsupportedVersion)
    );
    assert_eq!(
        read_request(&mut Cursor::new(b"LDCL/1 PUSH 4\nZm9v".as_slice())),
        Err(CodecError::MissingTerminator)
    );
}

#[test]
fn request_codec_rejects_oversized_or_non_utf8_payloads_before_accepting_them() {
    let oversized = format!("LDCL/1 PUSH {}\n", MAX_TEXT_BYTES + 1);
    assert_eq!(
        read_request(&mut Cursor::new(oversized.into_bytes())),
        Err(CodecError::LengthOutOfRange)
    );

    // One decoded byte with a non-UTF-8 value is rejected after the bounded
    // base64 decode, rather than being handed to the Android clipboard.
    assert_eq!(
        read_request(&mut Cursor::new(b"LDCL/1 PUSH 1\n/w==\n".as_slice())),
        Err(CodecError::InvalidUtf8)
    );
    assert_eq!(
        read_request(&mut Cursor::new(b"LDCL/1 PUSH 1\nZg!!\n".as_slice())),
        Err(CodecError::InvalidBase64)
    );

    let mut unterminated = Cursor::new(vec![b'x'; broker::MAX_HEADER_BYTES + 4096]);
    assert_eq!(
        read_request(&mut unterminated),
        Err(CodecError::LengthOutOfRange)
    );
    assert_eq!(unterminated.position(), broker::MAX_HEADER_BYTES as u64);
}

#[test]
fn events_carry_values_acknowledgements_and_an_explicit_clear() {
    assert_eq!(
        encode_value_event("Android → Plasma"),
        Ok(b"VALUE 18\nQW5kcm9pZCDihpIgUGxhc21h\n".to_vec())
    );
    assert_eq!(encode_value_event(""), Err(CodecError::EmptyText));
    assert_eq!(encode_clear_event(), b"CLEAR\n");
    assert_eq!(encode_ack(RequestKind::Push), b"ACK PUSH\n");
}

#[test]
fn broker_state_reports_real_changes_and_rejects_empty_values() {
    let mut state = BrokerState::default();
    assert_eq!(state.value(), None);
    assert_eq!(state.apply(Some("hello")), Ok(true));
    assert_eq!(state.value(), Some("hello"));
    assert_eq!(state.apply(Some("hello")), Ok(false));
    assert_eq!(state.apply(None), Ok(true));
    assert_eq!(state.value(), None);
    assert_eq!(state.apply(Some("")), Err(CodecError::EmptyText));
}

#[test]
fn host_echo_suppression_ignores_replacement_clear_and_applied_value() {
    let mut suppressor = HostEchoSuppressor::default();
    suppressor.mark_host_update(Some("old"), Some("new host text"));
    assert!(!suppressor.should_forward_guest_observation(None));
    assert!(!suppressor.should_forward_guest_observation(Some("new host text")));
    assert!(suppressor.should_forward_guest_observation(Some("real guest copy")));

    suppressor.mark_host_update(Some("new host text"), None);
    assert!(!suppressor.should_forward_guest_observation(None));
    assert!(suppressor.should_forward_guest_observation(Some("after clear")));
}

#[test]
fn host_echo_suppression_ignores_a_restored_previous_value() {
    let mut suppressor = HostEchoSuppressor::default();
    suppressor.mark_host_update(Some("before"), Some("android copy"));
    // Klipper restoring the replaced value is not a user copy.
    assert!(!suppressor.should_forward_guest_observation(Some("before")));
    assert!(!suppressor.should_forward_guest_observation(Some("android copy")));
    // Once the echo landed, copying the old text again is real.
    assert!(suppressor.should_forward_guest_observation(Some("before")));
}

#[test]
fn guest_helpers_require_inner_wayland_and_ext_capable_clipboard_tools() {
    let push = include_str!("../assets/localdesktop-clipboard-push.sh");
    let sync = include_str!("../assets/localdesktop-clipboard-sync.sh");
    assert!(push.contains("/dev/tcp/$host/$port_number"));
    assert!(push.contains("LDCL/1 HELLO"));
    assert!(push.contains("MAX_TEXT_BYTES + 1"));
    assert!(sync.contains("WAYLAND_DISPLAY"));
    assert!(sync.contains("XDG_RUNTIME_DIR"));
    assert!(sync.contains("wl-paste --version"));
    assert!(sync.contains("version_minor < 3"));
    assert!(sync.contains("--watch"));
    assert!(sync.contains("--foreground"));
    assert!(sync.contains("cmp -s \"$decoded_file\" \"$current_file\""));
    assert!(!sync.contains("WAYLAND_DISPLAY=wayland-1"));
}
