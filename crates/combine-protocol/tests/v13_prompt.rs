//! Protocol version 13: `send_prompt`, `prompt_sent` and the `not_supported`,
//! `no_agent_status` and `terminal_busy` error codes.

use combine_protocol::*;

const SEND: &str = r#"{"type":"send_prompt","request":41,"terminal":"hc:t8","text":"Please build a panel.\nA table of open PRs"}"#;
const SENT: &str = r#"{"type":"prompt_sent","request":41,"outcome":"sent"}"#;
const BUSY: &str = r#"{"type":"error","code":"terminal_busy","message":"a prompt is already being typed into this terminal; try again shortly","request":41,"attachment":null}"#;

#[test]
fn round_trips_the_spec_examples() {
    let send = ClientMessage::SendPrompt(SendPrompt {
        request: RequestId(41),
        terminal: TermId("hc:t8".into()),
        text: "Please build a panel.\nA table of open PRs".into(),
    });
    assert_eq!(send.type_name(), "send_prompt");
    let bytes = send.encode().unwrap();
    assert_eq!(&bytes[5..], SEND.as_bytes());
    assert_eq!(ClientMessage::decode(&bytes).unwrap(), (send, bytes.len()));

    for (outcome, name) in [
        (PromptOutcome::Sent, "sent"),
        (PromptOutcome::Held, "held"),
        (PromptOutcome::Unsubmitted, "unsubmitted"),
    ] {
        let reply = DaemonMessage::PromptSent(PromptSent {
            request: RequestId(41),
            outcome,
        });
        assert_eq!(reply.type_name(), "prompt_sent");
        let bytes = reply.encode().unwrap();
        assert_eq!(
            std::str::from_utf8(&bytes[5..]).unwrap(),
            SENT.replace("sent\"}", &format!("{name}\"}}"))
        );
        assert_eq!(DaemonMessage::decode(&bytes).unwrap(), (reply, bytes.len()));
    }
}

fn framed(json: &str) -> Vec<u8> {
    let mut bytes = ((json.len() + 1) as u32).to_be_bytes().to_vec();
    bytes.push(1);
    bytes.extend_from_slice(json.as_bytes());
    bytes
}

#[test]
fn unknown_outcome_or_missing_field_is_malformed() {
    for json in [
        r#"{"type":"prompt_sent","request":41,"outcome":"queued"}"#,
        r#"{"type":"prompt_sent","request":41}"#,
        r#"{"type":"prompt_sent","outcome":"sent"}"#,
    ] {
        assert!(
            matches!(
                DaemonMessage::decode(&framed(json)),
                Err(DecodeError::BadJson { .. })
            ),
            "{json}"
        );
    }
    for json in [
        r#"{"type":"send_prompt","request":41,"terminal":"hc:t8"}"#,
        r#"{"type":"send_prompt","request":41,"text":"x"}"#,
        r#"{"type":"send_prompt","terminal":"hc:t8","text":"x"}"#,
    ] {
        assert!(
            matches!(
                ClientMessage::decode(&framed(json)),
                Err(DecodeError::BadJson { .. })
            ),
            "{json}"
        );
    }
}

#[test]
fn new_error_codes_spell_as_in_spec() {
    for (code, name) in [
        (ErrorCode::NotSupported, "not_supported"),
        (ErrorCode::NoAgentStatus, "no_agent_status"),
        (ErrorCode::TerminalBusy, "terminal_busy"),
    ] {
        assert_eq!(serde_json::to_string(&code).unwrap(), format!("\"{name}\""));
    }
    let busy = DaemonMessage::Error(ErrorMessage {
        code: ErrorCode::TerminalBusy,
        message: "a prompt is already being typed into this terminal; try again shortly".into(),
        request: Some(RequestId(41)),
        attachment: None,
    });
    let bytes = busy.encode().unwrap();
    assert_eq!(std::str::from_utf8(&bytes[5..]).unwrap(), BUSY);
    assert_eq!(DaemonMessage::decode(&bytes).unwrap(), (busy, bytes.len()));
}
