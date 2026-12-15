//! Speech to text in the core, behind one trait.
//!
//! Apple's transcriber runs in the shell and its results arrive as `transcript.partial` and
//! `transcript.final` messages. An engine here (Voxtral Realtime, [`crate::voxtral`]) hears the
//! same audio the ears do and produces the same two events, numbered the same way: utterances
//! count up, each partial carries the whole utterance text so far, and a final closes the
//! utterance.

use wingsuit_proto::frame::AudioChunk;

/// What an engine heard. `t_ns` is `CLOCK_UPTIME_RAW` nanoseconds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SttEvent {
    /// The utterance so far (it may still change).
    Partial {
        utterance: u64,
        text: String,
        t_ns: u64,
    },
    /// The utterance's final text. The next words start the next utterance.
    Final {
        utterance: u64,
        text: String,
        t_ns: u64,
    },
}

/// A streaming speech-to-text engine. Every call returns at once: an engine that needs time
/// does its work elsewhere and hands results back on a later call.
pub trait Stt: Send {
    /// Takes the next chunk of 16 kHz mono PCM and returns whatever has been heard since the
    /// last call.
    fn push(&mut self, chunk: &AudioChunk) -> Vec<SttEvent>;

    /// The turn is over: close the current utterance. Its final comes from a later
    /// [`push`](Self::push) or [`poll`](Self::poll).
    fn end_utterance(&mut self);

    /// Whatever has been heard since the last call, without new audio (the mic may be closed
    /// while an utterance's final is still due).
    fn poll(&mut self) -> Vec<SttEvent> {
        Vec::new()
    }

    /// Why the engine stopped working, once it has. A failed engine hears nothing more.
    fn failure(&mut self) -> Option<String> {
        None
    }
}
