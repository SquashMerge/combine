//! What a panel tool says about the Mermaid blocks of a Markdown panel (SPEC.md, Feedback). It
//! only advises: the note is shown already, and nothing here fails or changes it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use serde::Serialize;

use super::api::PanelApi;
use crate::core::{
    mermaid_blocks, one_line_message, BLOCK_SOURCE_REFUSED, DIAGRAMS_REFUSED, NOTE_DIAGRAM_LIMITS,
    NOTE_SOURCE_REFUSED, NOTE_SVG_REFUSED,
};
use crate::ports::{BlockAnswer, BlockCheck, DiagramCheckError, DiagramFailure, FailureCode};

/// The failures one answer names.
const FAILED_MAX: usize = 10;

/// The `diagrams` of a tool result.
#[derive(Debug, Serialize)]
pub(super) struct NoteDiagrams {
    /// The blocks with a verdict. The rest are past the time or the document's limits.
    checked: usize,
    of: usize,
    failed: Vec<FailedBlock>,
}

#[derive(Debug, Serialize)]
struct FailedBlock {
    /// The document's.
    line: usize,
    code: &'static str,
    message: String,
}

impl NoteDiagrams {
    fn fail(&mut self, line: usize, code: FailureCode, message: impl Into<String>) {
        if self.failed.len() < FAILED_MAX {
            self.failed.push(FailedBlock {
                line,
                code: code.as_str(),
                message: message.into(),
            });
        }
    }

    fn fail_block(&mut self, fence: usize, failure: &DiagramFailure) {
        // Pele counts from the block's first line, the one after its fence.
        let within = failure.line.map_or(0, |line| line as usize);
        let message = one_line_message(&failure.message);
        self.fail(fence + within, failure.code, message);
    }
}

/// The channel closed: nobody waits for an answer.
pub(super) struct ChannelClosed;

/// Checks the blocks of `text` in order, one at a time, until `deadline`. `None` when there are
/// none, or when no engine runs.
pub(super) fn check_note(
    text: &str,
    api: &dyn PanelApi,
    deadline: Instant,
    poll: Duration,
    closed: &AtomicBool,
) -> Result<Option<NoteDiagrams>, ChannelClosed> {
    let limits = NOTE_DIAGRAM_LIMITS;
    // The scan of a long document ends with the wait or the channel, and then nothing is known.
    let go_on = || !closed.load(Ordering::SeqCst) && Instant::now() < deadline;
    let Some(scan) = mermaid_blocks(text, go_on) else {
        return match closed.load(Ordering::SeqCst) {
            true => Err(ChannelClosed),
            false => Ok(None),
        };
    };
    let blocks = scan.blocks;
    if blocks.is_empty() {
        return Ok(None);
    }
    let mut found = NoteDiagrams {
        checked: 0,
        of: blocks.len(),
        failed: Vec::new(),
    };
    let (mut source_bytes, mut svg_chars) = (0, 0);
    for (index, block) in blocks.into_iter().enumerate() {
        let line = block.line;
        if index == limits.diagrams {
            found.fail(line, FailureCode::Limit, DIAGRAMS_REFUSED);
            break;
        }
        if block.source.len() > limits.block.source_bytes as usize {
            found.checked += 1;
            found.fail(line, FailureCode::TooLarge, BLOCK_SOURCE_REFUSED);
            continue;
        }
        source_bytes += block.source.len();
        if source_bytes > limits.source_bytes {
            found.fail(line, FailureCode::Limit, NOTE_SOURCE_REFUSED);
            break;
        }
        if closed.load(Ordering::SeqCst) {
            return Err(ChannelClosed);
        }
        let reply = api.check_block(BlockCheck {
            source: block.source,
            limits: limits.block,
            within: deadline.saturating_duration_since(Instant::now()),
        });
        let answer = loop {
            if closed.load(Ordering::SeqCst) {
                return Err(ChannelClosed);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            match reply.recv_timeout(poll.min(left)) {
                Ok(answer) => break answer,
                Err(RecvTimeoutError::Disconnected) => return Ok(None),
                Err(RecvTimeoutError::Timeout) if left.is_zero() => return Ok(Some(found)),
                Err(RecvTimeoutError::Timeout) => {}
            }
        };
        match answer {
            Ok(BlockAnswer::Drawn { svg_chars: more }) => {
                svg_chars += more;
                if svg_chars > limits.svg_chars {
                    found.fail(line, FailureCode::Limit, NOTE_SVG_REFUSED);
                    break;
                }
                found.checked += 1;
            }
            Ok(BlockAnswer::Failed(failure)) => {
                found.checked += 1;
                found.fail_block(line, &failure);
            }
            Ok(BlockAnswer::Unfinished) | Err(DiagramCheckError::NoVerdict(_)) => {}
            Err(DiagramCheckError::Unavailable(_)) => return Ok(None),
        }
    }
    Ok(Some(found))
}
