//! Cases 22-28 and 44: a client that reads slowly, or not at all, never makes the daemon's memory
//! grow past its bounds, and a stream that does overflow ends cleanly.

use combine_protocol::{
    Ack, AttachmentId, ClientMessage, CloseReason, DaemonMessage, Resume, TermId,
};
use combined::core::{BackendCommand, CoreConfig, LogEnd, LogStats};
use futures::FutureExt;

use crate::common::request_options;
use crate::contract::client::{AckPolicy, Applied, Ending, ReadPolicy, View};
use crate::contract::generator::Payload;
use crate::contract::report::Progress;
use crate::contract::{Case, ClientSim, Failure, Fault, Harness, Outcome, Target};

const PIECE: usize = 65_536;
const SMALL_FRAMES: usize = 20_000;
const FRAME: usize = 16;
const FLOOD: usize = 2_000;
/// Case 25's first entry: acking it alone frees less than `credit_min_grant`.
const SMALL_ACK: usize = 1_024;
/// Case 24 reads its first frames one at a time: this many times the log's event bound.
const SINGLE_READS_PER_EVENT: usize = 2;
/// After those, case 24's client reads once per this many frames (1 KiB), emitted together.
const FRAMES_PER_READ: usize = 64;
/// Case 24 prints a progress line every this many reads.
const PROGRESS_EVERY: usize = 128;
/// Case 23 prints a progress line every this many frames.
const PROGRESS_FRAMES: usize = 2_000;

pub fn cases<T: Target>() -> Vec<Case<T>> {
    vec![
        Case {
            name: "slow_client_output_stays_bounded",
            needs: &[],
            heavy: false,
            run: |t| slow_client_output_stays_bounded(t).boxed_local(),
        },
        Case {
            name: "many_small_frames_to_a_paused_client_never_gap",
            needs: &[],
            heavy: false,
            run: |t| many_small_frames_to_a_paused_client_never_gap(t).boxed_local(),
        },
        Case {
            name: "client_reading_without_acks_is_held_back_not_gapped",
            needs: &[],
            heavy: false,
            run: |t| client_reading_without_acks_is_held_back_not_gapped(t).boxed_local(),
        },
        Case {
            name: "credit_is_granted_only_while_the_log_has_room",
            needs: &[],
            heavy: false,
            run: |t| credit_is_granted_only_while_the_log_has_room(t).boxed_local(),
        },
        Case {
            name: "event_flood_ends_with_a_final_gap_once_drained",
            needs: &[Fault::NoReplacementPaint, Fault::Observation],
            heavy: false,
            run: |t| event_flood_ends_with_a_final_gap_once_drained(t).boxed_local(),
        },
        Case {
            name: "blocked_client_is_disconnected_and_resume_gets_gap",
            needs: &[Fault::NoReplacementPaint],
            heavy: false,
            run: |t| blocked_client_is_disconnected_and_resume_gets_gap(t).boxed_local(),
        },
        Case {
            name: "backend_without_byte_credit_is_still_bounded",
            needs: &[Fault::NoByteCredit],
            heavy: false,
            run: |t| backend_without_byte_credit_is_still_bounded(t).boxed_local(),
        },
        Case {
            name: "exit_with_output_waiting_for_credit_still_finishes",
            needs: &[],
            heavy: false,
            run: |t| exit_with_output_waiting_for_credit_still_finishes(t).boxed_local(),
        },
    ]
}

fn view_of(c: &ClientSim, attachment: AttachmentId) -> Result<&View, Failure> {
    c.view(attachment)
        .ok_or_else(|| Failure::new("harness", "the client has no view of the attachment"))
}

fn stats_of<T: Target>(h: &Harness<'_, T>, attachment: AttachmentId) -> Result<LogStats, Failure> {
    h.stats(attachment)
        .ok_or_else(|| Failure::new("harness", "the daemon lost the attachment"))
}

/// The log's peaks stay inside the configured bounds, counting the slot and bytes it keeps
/// for a final gap.
fn within_bounds(stats: &LogStats, config: &CoreConfig) -> Outcome {
    ensure!(
        "bounded-bytes",
        stats.peak_accounted_bytes <= config.log_max_bytes,
        "peak accounted bytes {} exceed {}",
        stats.peak_accounted_bytes,
        config.log_max_bytes
    );
    ensure!(
        "bounded-events",
        stats.peak_events < config.log_max_events,
        "peak events {} reach {}",
        stats.peak_events,
        config.log_max_events
    );
    Ok(())
}

fn not_gapped(stats: &LogStats) -> Outcome {
    ensure!(
        "no-gap",
        stats.ended != Some(LogEnd::Gap),
        "the log ended with a gap"
    );
    Ok(())
}

/// Attaches a client and has it measure from a marker, then leaves it reading automatically.
async fn marked_client<T: Target>(
    h: &mut Harness<'_, T>,
    term: &TermId,
) -> Result<(ClientSim, AttachmentId), Failure> {
    let mut c = h.client();
    let att = h
        .attach(&mut c, term, request_options(80, 24, false))
        .await?;
    h.mark(term, &mut [&mut c]).await?;
    Ok((c, att))
}

fn credits(journal: &[BackendCommand]) -> usize {
    journal
        .iter()
        .filter(|command| matches!(command, BackendCommand::Credit { .. }))
        .count()
}

/// Emits `payload` in frames of `frame` bytes, with a progress line every `PROGRESS_FRAMES`
/// frames: on herdr-core each emit is a round trip, and case 23's 20,000 take about 140 s.
async fn emit_frames<T: Target>(
    h: &mut Harness<'_, T>,
    term: &TermId,
    payload: &Payload,
    frame: usize,
    case: &'static str,
) -> Outcome {
    let frames = payload.len().div_ceil(frame);
    let progress = Progress::start(case, format_args!("frames={frames}"));
    for (index, chunk) in payload.pieces(frame).enumerate() {
        h.emit(term, chunk).await?;
        if (index + 1) % PROGRESS_FRAMES == 0 || index + 1 == frames {
            progress.note(format_args!("frames={}/{frames}", index + 1));
        }
    }
    Ok(())
}

/// The client reads again and acks.
fn resume_reading(c: &mut ClientSim) {
    c.read = ReadPolicy::Auto;
    c.ack = AckPolicy::AfterEachRead;
}

async fn settle_through<T: Target>(
    h: &mut Harness<'_, T>,
    c: &mut ClientSim,
    att: AttachmentId,
    total: u64,
) -> Outcome {
    h.settle_until(&mut [&mut *c], "all the output", |clients| {
        clients.iter().all(|client| {
            client
                .view(att)
                .is_some_and(|view| view.measured_len == total)
        })
    })
    .await
}

fn exact(view: &View, payload: &Payload) -> Outcome {
    ensure!(
        "payload-length",
        view.measured_len == payload.len() as u64,
        "measured {} bytes, expected {}",
        view.measured_len,
        payload.len()
    );
    ensure!(
        "payload-sha256",
        view.measured_sha256() == payload.sha256(),
        "the measured bytes are not the payload"
    );
    Ok(())
}

/// Case 22. Its output coalesces into a few large entries, so the log never comes near the
/// event bound; case 26 (`event_flood_ends_with_a_final_gap_once_drained`) is the case that
/// stresses it.
pub async fn slow_client_output_stays_bounded<T: Target>(t: &mut T) -> Outcome {
    let mut h = Harness::new(t, Harness::<T>::small_caps())?;
    let term = h.spawn("p", 80, 24).await?;
    let signals = h.driver.backend().capabilities().resync_signal;
    let (mut c, att) = marked_client(&mut h, &term).await?;
    c.read = ReadPolicy::Paused;
    c.ack = AckPolicy::Never;

    let payload = Payload::new(22, 8 * 1_048_576);
    for chunk in payload.pieces(PIECE) {
        h.emit(&term, chunk).await?;
        h.settle(&mut [&mut c]).await?;
        let stats = stats_of(&h, att)?;
        within_bounds(&stats, &h.config)?;
        not_gapped(&stats)?;
    }

    resume_reading(&mut c);
    h.settle(&mut [&mut c]).await?;
    let view = view_of(&c, att)?;
    ensure!(
        "no-gap",
        view.ending.is_none(),
        "the stream ended with {:?}",
        view.ending
    );
    let transcript = &view.transcript;
    let resynced = transcript
        .iter()
        .position(|item| *item == Applied::Resynced);
    if signals {
        ensure!(
            "resynced",
            resynced.is_some(),
            "the backend resynced in band, so Resynced should have been applied"
        );
        let before: Vec<u8> = transcript
            .iter()
            .take(resynced.unwrap_or(transcript.len()))
            .filter_map(|item| match item {
                Applied::Bytes(bytes) => Some(bytes.as_slice()),
                _ => None,
            })
            .flatten()
            .copied()
            .collect();
        ensure!(
            "order-intact",
            payload.bytes().starts_with(&before),
            "the output before the resync is not a prefix of the payload"
        );
    } else {
        ensure!(
            "resynced",
            resynced.is_none(),
            "the backend has no resync signal, but Resynced was applied"
        );
        let measured = view.bytes();
        let painted = h
            .target
            .paint_start()
            .and_then(|start| measured.windows(start.len()).position(|w| w == start));
        match painted {
            Some(at) => {
                ensure!(
                    "order-intact",
                    payload.bytes().starts_with(&measured[..at]),
                    "the output before the repaint is not a prefix of the payload"
                );
                ensure!(
                    "screen-ends-right",
                    measured.ends_with(&payload.bytes()[payload.len() - PIECE..]),
                    "the stream does not end with the payload's last {PIECE} bytes"
                );
            }
            None => exact(view, &payload)?,
        }
    }
    within_bounds(&stats_of(&h, att)?, &h.config)?;
    h.finish(&[&c])
}

/// Case 23.
pub async fn many_small_frames_to_a_paused_client_never_gap<T: Target>(t: &mut T) -> Outcome {
    let mut h = Harness::new(t, Harness::<T>::small_caps())?;
    let term = h.spawn("p", 80, 24).await?;
    let (mut c, att) = marked_client(&mut h, &term).await?;
    c.read = ReadPolicy::Paused;

    let payload = Payload::new(23, SMALL_FRAMES * FRAME);
    emit_frames(
        &mut h,
        &term,
        &payload,
        FRAME,
        "many_small_frames_to_a_paused_client_never_gap",
    )
    .await?;
    h.settle(&mut [&mut c]).await?;
    let stats = stats_of(&h, att)?;
    ensure!(
        "coalesced",
        stats.events <= 1,
        "{SMALL_FRAMES} small frames left {} entries; they should coalesce into one",
        stats.events
    );
    within_bounds(&stats, &h.config)?;
    not_gapped(&stats)?;

    resume_reading(&mut c);
    settle_through(&mut h, &mut c, att, payload.len() as u64).await?;
    exact(view_of(&c, att)?, &payload)?;
    h.finish(&[&c])
}

/// Case 24.
///
/// The client reads but never acks, so every entry it has read stays in the log. What fills the
/// log is the reads, not the bytes: a frame the client reads on its own (an emit, then a
/// settle) is sealed into an entry of its own, 64 bytes of overhead and one event, while frames
/// emitted between two reads coalesce into the one open entry. So the first
/// `SINGLE_READS_PER_EVENT * log_max_events` frames (1,024 with `small_caps`) are each read on
/// their own. A daemon that sent the open entry on every read would overflow within the first
/// half of them: by the event bound (512) at the latest, and with byte credit on these caps by
/// bytes first (on the fake, such a daemon loses the attachment at read 259). One that holds
/// the open entry back once the log's headroom is under half the reserve or half the events has
/// engaged by then (read 131 on the fake), and the second half shows it keeps holding while the
/// client keeps reading.
///
/// The rest of the 20,000-frame payload then goes out 64 frames per emit, with a read after
/// each, so the held-back entry still grows to the whole 320,000 bytes and the client asks about
/// 300 more times. Emitting those frames one by one between two reads would change nothing in
/// the log, since they coalesce into the open entry either way, but on a real core every emit
/// and settle is a round trip (together about 36 ms): reading each of the 20,000 frames on its
/// own took about 730 s on herdr-core (#167); this takes about 50 s, and prints a progress line
/// every `PROGRESS_EVERY` reads.
pub async fn client_reading_without_acks_is_held_back_not_gapped<T: Target>(t: &mut T) -> Outcome {
    let mut h = Harness::new(t, Harness::<T>::small_caps())?;
    let term = h.spawn("p", 80, 24).await?;
    let (mut c, att) = marked_client(&mut h, &term).await?;
    c.ack = AckPolicy::Never;

    let payload = Payload::new(24, SMALL_FRAMES * FRAME);
    let single = (SINGLE_READS_PER_EVENT * h.config.log_max_events).min(SMALL_FRAMES);
    let (singly, batched) = payload.bytes().split_at(single * FRAME);
    let reads = single + batched.len().div_ceil(FRAME * FRAMES_PER_READ);
    let progress = Progress::start(
        "client_reading_without_acks_is_held_back_not_gapped",
        format_args!(
            "frames={SMALL_FRAMES} reads={reads} ({single} of one frame, then {FRAMES_PER_READ} \
             frames each)"
        ),
    );
    let mut held_back = false;
    let mut sent = 0;
    let pieces = singly
        .chunks(FRAME)
        .chain(batched.chunks(FRAME * FRAMES_PER_READ));
    for (read, chunk) in pieces.enumerate() {
        h.emit(&term, chunk).await?;
        h.settle(&mut [&mut c]).await?;
        held_back |= stats_of(&h, att)?.held_back;
        sent += chunk.len() / FRAME;
        if (read + 1) % PROGRESS_EVERY == 0 || read + 1 == reads {
            progress.note(format_args!(
                "reads={}/{reads} frames={sent}/{SMALL_FRAMES} held_back={held_back}",
                read + 1
            ));
        }
    }
    ensure!(
        "held-back",
        held_back,
        "a client that reads without acking was never held back"
    );
    let stats = stats_of(&h, att)?;
    within_bounds(&stats, &h.config)?;
    not_gapped(&stats)?;

    resume_reading(&mut c);
    settle_through(&mut h, &mut c, att, payload.len() as u64).await?;
    exact(view_of(&c, att)?, &payload)?;
    h.finish(&[&c])
}

/// Case 25.
pub async fn credit_is_granted_only_while_the_log_has_room<T: Target>(t: &mut T) -> Outcome {
    let mut h = Harness::new(t, Harness::<T>::small_caps())?;
    let term = h.spawn("p", 80, 24).await?;
    let byte_credit = h.driver.backend().capabilities().byte_credit;
    let (mut c, att) = marked_client(&mut h, &term).await?;
    c.read = ReadPolicy::Paused;
    c.ack = AckPolicy::Never;
    h.journal();

    // The client takes a small first entry and holds back its ack, so that acking it later
    // frees less than `credit_min_grant`.
    h.emit(&term, Payload::new(125, SMALL_ACK).bytes()).await?;
    h.read_until(&mut c, |message| matches!(message, DaemonMessage::Data(_)))
        .await?;
    let small = view_of(&c, att)?
        .last_applied
        .ok_or_else(|| Failure::new("harness", "nothing was applied"))?;

    let payload = Payload::new(25, 8 * PIECE);
    for chunk in payload.pieces(PIECE) {
        h.emit(&term, chunk).await?;
        h.settle(&mut [&mut c]).await?;
        let stats = stats_of(&h, att)?;
        ensure!(
            "bounded-bytes",
            stats.accounted_bytes <= h.config.log_max_bytes,
            "accounted bytes {} exceed {}",
            stats.accounted_bytes,
            h.config.log_max_bytes
        );
    }
    let early = credits(&h.journal());
    ensure!(
        "credit-room",
        early == 0,
        "credit was granted {early} time(s) while the log had no room"
    );

    h.send(&mut c, ClientMessage::Ack(Ack { cursor: small }))
        .await?;
    h.settle(&mut [&mut c]).await?;
    let journal = h.journal();
    if byte_credit {
        // The room `take_credit` saw after the ack: the bytes outside the reserve that were
        // neither retained nor outstanding, before any grant it made.
        let granted: u64 = journal
            .iter()
            .filter_map(|command| match command {
                BackendCommand::Credit { bytes, .. } => Some(u64::from(*bytes)),
                _ => None,
            })
            .sum();
        let accounted = stats_of(&h, att)?.accounted_bytes;
        let room = h.config.log_max_bytes as i128 - h.config.credit_reserve as i128
            + i128::from(granted)
            - accounted as i128;
        if room <= 0 || room >= i128::from(h.config.credit_min_grant) {
            return Err(Failure::new(
                "harness",
                format!(
                    "the partial ack should leave room under credit_min_grant {}; it left {room}",
                    h.config.credit_min_grant
                ),
            ));
        }
    }
    let partial = credits(&journal);
    ensure!(
        "credit-min-grant",
        partial == 0,
        "an ack that freed less than credit_min_grant brought {partial} credit grant(s)"
    );

    resume_reading(&mut c);
    h.settle(&mut [&mut c]).await?;
    let later = credits(&h.journal());
    ensure!(
        "credit-room",
        (later > 0) == byte_credit,
        "after the client acked, {later} credit grant(s) went out (byte credit: {byte_credit})"
    );
    within_bounds(&stats_of(&h, att)?, &h.config)?;
    h.finish(&[&c])
}

/// Sends a client that owns the terminal's size 2,000 alternating resizes, which the backend
/// answers with `Resized` events and no paint, and never reads them.
async fn flood_of_resizes<T: Target>(
    h: &mut Harness<'_, T>,
    term: &TermId,
) -> Result<(ClientSim, AttachmentId), Failure> {
    h.target.set_paint_after_resize(false)?;
    let mut c = h.client();
    let att = h
        .attach(&mut c, term, request_options(80, 24, false))
        .await?;
    h.request_ownership(&mut c, att).await?;
    h.settle(&mut [&mut c]).await?;
    h.mark(term, &mut [&mut c]).await?;
    c.read = ReadPolicy::Paused;
    for i in 0..FLOOD {
        let cols = if i % 2 == 0 { 81 } else { 80 };
        h.resize(&mut c, att, cols, 24).await?;
        h.settle(&mut [&mut c]).await?;
    }
    Ok((c, att))
}

/// Case 26.
pub async fn event_flood_ends_with_a_final_gap_once_drained<T: Target>(t: &mut T) -> Outcome {
    let mut h = Harness::new(t, Harness::<T>::small_caps())?;
    let term = h.spawn("p", 80, 24).await?;
    let (mut c, att) = flood_of_resizes(&mut h, &term).await?;

    within_bounds(&stats_of(&h, att)?, &h.config)?;
    let halves = h.target.open_halves(&term)?;
    ensure!(
        "halves-closed",
        halves == 0,
        "the backend still has {halves} open half(s) after the overflow"
    );

    resume_reading(&mut c);
    h.settle_until(&mut [&mut c], "the final gap", |clients| {
        clients
            .iter()
            .all(|client| client.view(att).is_some_and(|view| view.ending.is_some()))
    })
    .await?;
    let ending = view_of(&c, att)?.ending.clone();
    ensure!(
        "final-gap",
        ending == Some(Ending::Gap),
        "the drained stream should end with a gap; it ended with {ending:?}"
    );

    let cursor = view_of(&c, att)?
        .last_applied
        .ok_or_else(|| Failure::new("harness", "nothing was applied"))?;
    let request = c.next_request();
    h.send(
        &mut c,
        ClientMessage::Resume(Resume {
            request,
            cursor,
            instance: None,
        }),
    )
    .await?;
    h.settle(&mut [&mut c]).await?;
    ensure!(
        "resume-gap",
        c.resume_refused(att),
        "a later resume should get a gap with the request; got {:?}",
        c.controls
    );
    h.finish(&[&c])
}

/// Case 27.
pub async fn blocked_client_is_disconnected_and_resume_gets_gap<T: Target>(t: &mut T) -> Outcome {
    let mut h = Harness::new(t, Harness::<T>::small_caps())?;
    let term = h.spawn("p", 80, 24).await?;
    let (mut c, att) = flood_of_resizes(&mut h, &term).await?;

    let connection = c
        .connection
        .ok_or_else(|| Failure::new("harness", "the client has no connection"))?;
    let closed = h.advance(10_001).await?;
    ensure!(
        "disconnected",
        closed.contains(&connection),
        "the blocked client's connection was not closed; closed {closed:?}"
    );

    h.drop_connection(&mut c);
    h.reconnect(&mut c).await?;
    ensure!(
        "resume-gap",
        c.resume_refused(att),
        "resuming after the disconnect should get a gap with the request; got {:?}",
        c.controls
    );
    h.finish(&[&c])
}

/// Case 28.
pub async fn backend_without_byte_credit_is_still_bounded<T: Target>(t: &mut T) -> Outcome {
    t.disable_byte_credit()?;
    let mut h = Harness::new(t, Harness::<T>::small_caps())?;
    let term = h.spawn("p", 80, 24).await?;
    let (mut c, att) = marked_client(&mut h, &term).await?;
    c.read = ReadPolicy::Paused;

    let payload = Payload::new(28, 4 * 1_048_576);
    for chunk in payload.pieces(PIECE) {
        h.emit(&term, chunk).await?;
        h.settle(&mut [&mut c]).await?;
        within_bounds(&stats_of(&h, att)?, &h.config)?;
    }
    let stats = stats_of(&h, att)?;
    ensure!(
        "gap",
        stats.ended == Some(LogEnd::Gap),
        "output beyond the log's bounds should end it with a gap; it ended {:?}",
        stats.ended
    );
    h.finish(&[&c])
}

/// Case 44: the program exits while the client has not yet taken its output, so output is
/// still waiting for byte credit. Once the client reads again, all of it arrives, then exactly
/// one `Closed(Exited)` and no more.
pub async fn exit_with_output_waiting_for_credit_still_finishes<T: Target>(t: &mut T) -> Outcome {
    let mut h = Harness::new(t, Harness::<T>::small_caps())?;
    let term = h.spawn("p", 80, 24).await?;
    let (mut c, att) = marked_client(&mut h, &term).await?;
    c.read = ReadPolicy::Paused;
    c.ack = AckPolicy::Never;

    let payload = Payload::new(44, 1_048_576);
    for chunk in payload.pieces(PIECE) {
        h.emit(&term, chunk).await?;
        h.settle(&mut [&mut c]).await?;
    }
    h.driver
        .backend()
        .kill(&term)
        .await
        .map_err(|error| Failure::new("kill", format!("kill failed: {error}")))?;
    h.settle(&mut [&mut c]).await?;
    not_gapped(&stats_of(&h, att)?)?;

    resume_reading(&mut c);
    h.settle(&mut [&mut c]).await?;
    let view = view_of(&c, att)?;
    ensure!(
        "closed",
        view.ending == Some(Ending::Closed(CloseReason::Exited)),
        "the stream should end with Closed(Exited); it ended with {:?}",
        view.ending
    );
    exact(view, &payload)?;
    let closes = view
        .transcript
        .iter()
        .filter(|item| matches!(item, Applied::Closed(_)))
        .count();
    ensure!(
        "closed-once",
        closes == 1 && view.transcript.last() == Some(&Applied::Closed(CloseReason::Exited)),
        "the transcript should end with exactly one Closed(Exited); it has {closes} Closed items"
    );
    h.finish(&[&c])
}
