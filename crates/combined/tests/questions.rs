//! Which requests are questions that wait for the user, with all that was asked.

use combined::core::{
    add_request, answer_question, cut_text, finish_send, open_questions, question_title, respond,
    short_line, take_prompt, OpenQuestion, Response, ResponsePhase, SendOutcome, ThreadRefusal,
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
    answer(
        &mut thread,
        3,
        ResponsePhase::NeedsReply,
        "First?\n\n- one\n- two",
        20,
    );
    answer(&mut thread, 4, ResponsePhase::Reply, "Here", 30);
    answer(&mut thread, 5, ResponsePhase::NeedsReply, "Which?", 40);
    answer(&mut thread, 5, ResponsePhase::Done, "Never mind", 50);

    let open: Vec<OpenQuestion> = open_questions(&thread).collect();

    assert_eq!(
        open,
        [OpenQuestion {
            request: 3,
            asking: 1,
            text: "First?\n\n- one\n- two".to_owned(),
            asked_ms: 20
        }]
    );

    // The next one of the same request, asked at the same time, is another.
    answer(&mut thread, 3, ResponsePhase::NeedsReply, "Sure?", 20);
    let asked = open_questions(&thread).next().unwrap();
    assert_eq!((asked.request, asked.asking), (3, 2));
    let stale = answer_question(&mut thread, 3, Some(1), "yes", None, 21);
    assert_eq!(stale, Err(ThreadRefusal::AnotherQuestion));
    answer_question(&mut thread, 3, Some(2), "yes", None, 21).unwrap();
    answer(&mut thread, 3, ResponsePhase::NeedsReply, "Really?", 22);
    assert_eq!(open_questions(&thread).next().unwrap().asking, 4);
}

#[test]
fn a_title_with_nothing_to_see_is_none() {
    assert_eq!(
        question_title("  Release\u{202e}notes "),
        Some("Release notes".into())
    );
    for blank in ["", "   ", "\u{202e}\u{2066}", "\u{200b}\u{feff}\n"] {
        assert_eq!(question_title(blank), None, "{blank:?}");
    }
    assert_eq!(
        question_title(&"x".repeat(300)).map(|title| title.len()),
        Some(200)
    );
}

#[test]
fn a_title_is_one_short_line() {
    assert_eq!(short_line("  a\n\n b\t\u{1b}c \u{2028}d ", 20), "a b c d");
    assert_eq!(short_line("abcdef", 6), "abcdef");
    assert_eq!(short_line("abcdefg", 6), "abc…");
    // A character is never cut.
    assert_eq!(short_line("éééé", 6), "é…");
    assert_eq!(short_line("", 6), "");
}

#[test]
fn a_text_keeps_its_start() {
    assert_eq!(cut_text("a\nbcd", 5), None);
    assert_eq!(cut_text("a\nbcde", 5), Some("a\n…".to_owned()));
    // A character is never cut.
    assert_eq!(cut_text("éééé", 6), Some("é…".to_owned()));
}
