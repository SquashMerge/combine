//! Which requests are questions that wait for the user, and the one line each is listed with.

use combined::core::{
    add_request, finish_send, open_questions, respond, short_line, take_prompt, OpenQuestion,
    Response, ResponsePhase, SendOutcome,
};
use combined::model::{SpaceId, Thread};

fn thread() -> Thread {
    Thread::new(SpaceId("/work".to_owned()), "p".to_owned())
}

fn sent(thread: &mut Thread, id: u64) {
    add_request(thread, id, "why?", None, None, id).unwrap();
    take_prompt(thread, "Checks", 16_384).unwrap();
    finish_send(thread, id, 0, SendOutcome::Sent);
}

fn answer(thread: &mut Thread, id: u64, phase: ResponsePhase, text: &str, at: u64) {
    let response = Response {
        requests: vec![id],
        phase,
        text: Some(text.to_owned()),
        by: None,
    };
    respond(thread, &response, at).unwrap();
}

#[test]
fn only_a_request_that_waits_for_the_user_is_a_question() {
    let mut thread = thread();
    for id in 1..=5 {
        sent(&mut thread, id);
    }
    answer(&mut thread, 2, ResponsePhase::Progress, "working", 10);
    answer(&mut thread, 3, ResponsePhase::NeedsReply, "First?", 20);
    answer(&mut thread, 4, ResponsePhase::Reply, "Here", 30);
    answer(&mut thread, 5, ResponsePhase::NeedsReply, "Which?", 40);
    answer(&mut thread, 5, ResponsePhase::Done, "Never mind", 50);

    let open: Vec<OpenQuestion> = open_questions(&thread).collect();

    assert_eq!(
        open,
        [OpenQuestion {
            request: 3,
            text: "First?".to_owned(),
            asked_ms: 20
        }]
    );
}

#[test]
fn a_question_is_one_short_line() {
    assert_eq!(short_line("  a\n\n b\t\u{1b}c \u{2028}d ", 20), "a b c d");
    assert_eq!(short_line("abcdef", 6), "abcdef");
    assert_eq!(short_line("abcdefg", 6), "abc…");
    // A character is never cut.
    assert_eq!(short_line("éééé", 6), "é…");
    assert_eq!(short_line("", 6), "");
}
