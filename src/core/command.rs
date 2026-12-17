//! Command lifecycle state for one PTY session.
//!
//! The pinned libghostty-vt exposes semantic-prompt cell tags but no public
//! command start/finish or exit-code accessor, so this module observes the
//! OSC 133 stream on the PTY worker. The observer only reads the output
//! bytes; the VT receives them unchanged. Reported status is an untrusted
//! UI hint: it never affects input, output, or child processes. Command
//! strings are never stored.
use std::time::{Duration, Instant};

/// Result of the most recent command in a session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CommandStatus {
    /// No reliable shell integration, or synchronization was lost.
    #[default]
    Unknown,
    Running,
    Success,
    Failure,
    /// Exit 130 corroborated by a user Ctrl+C during that command.
    Interrupted,
    /// The PTY itself ended. Distinct from a command failure.
    Exited,
}

/// Latest command state published in the immutable snapshot.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CommandState {
    /// Stable identity of the PTY session. Never a tab index.
    pub session: u64,
    /// Number of commands started in this session.
    pub seq: u64,
    pub status: CommandStatus,
    pub exit_code: Option<i32>,
    pub started_at: Option<Instant>,
    pub duration: Option<Duration>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandEventKind {
    Started,
    Finished,
    /// Synchronization was lost; the status fell back to Unknown.
    Reset,
    Exited,
}

/// One preserved lifecycle transition. Carries no command text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandEvent {
    pub seq: u64,
    pub kind: CommandEventKind,
    pub status: CommandStatus,
    pub exit_code: Option<i32>,
    pub duration: Option<Duration>,
}

/// Format a duration for the status strip and for notifications.
pub fn duration_text(duration: Duration) -> String {
    let seconds = duration.as_secs_f32();
    if seconds < 10. {
        format!("{seconds:.1}s")
    } else {
        format!("{}s", seconds.round() as u64)
    }
}

/// A prompt or command marker reported by the shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MarkerKind {
    PromptStart,
    PromptEnd,
    CommandStart,
    /// The exit code is present only when the shell reported a valid one.
    CommandFinish(Option<i32>),
}

/// One marker with its position in the fed chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct MarkerHit {
    pub kind: MarkerKind,
    /// Byte offset just after the marker terminator.
    pub offset: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Phase {
    Ground,
    Escape,
    Csi,
    Osc,
    OscEscape,
    /// DCS, APC, SOS and PM strings. Their payloads are never scanned.
    Str,
    StrEscape,
}

const ESC: u8 = 0x1b;
/// OSC 133 payloads stay far below this. Larger payloads are consumed
/// to their terminator and then discarded without an event.
const MAX_PAYLOAD: usize = 256;

pub(super) struct Observer {
    state: CommandState,
    awaiting: bool,
    interrupted: bool,
    finished: bool,
    phase: Phase,
    payload: Vec<u8>,
    oversized: bool,
    hits: Vec<MarkerHit>,
}

impl Observer {
    pub(super) fn new(session: u64) -> Self {
        Self {
            state: CommandState {
                session,
                ..Default::default()
            },
            awaiting: false,
            interrupted: false,
            finished: false,
            phase: Phase::Ground,
            payload: Vec::new(),
            oversized: false,
            hits: Vec::new(),
        }
    }

    /// Markers found in the last chunk, with their byte offsets.
    pub(super) fn take_hits(&mut self) -> Vec<MarkerHit> {
        std::mem::take(&mut self.hits)
    }

    pub(super) fn state(&self) -> CommandState {
        self.state
    }

    /// Record a user Ctrl+C for the running command. This only corroborates
    /// an exit code of 130 at finish time; an application that returns 130
    /// on its own still reads as a failure.
    pub(super) fn note_interrupt(&mut self) {
        if self.awaiting {
            self.interrupted = true;
        }
    }

    pub(super) fn mark_exited(&mut self, now: Instant) -> Option<CommandEvent> {
        if self.state.status == CommandStatus::Exited {
            return None;
        }
        if self.awaiting {
            self.state.duration = self
                .state
                .started_at
                .map(|started| now.duration_since(started));
            self.state.started_at = None;
        }
        self.awaiting = false;
        self.interrupted = false;
        self.finished = false;
        self.state.status = CommandStatus::Exited;
        Some(self.event(CommandEventKind::Exited))
    }

    /// Feed one read chunk of PTY output. Chunk boundaries are irrelevant:
    /// sequences split across writes keep their parser state.
    pub(super) fn feed(&mut self, bytes: &[u8], now: Instant) -> Vec<CommandEvent> {
        let mut events = Vec::new();
        for (index, &byte) in bytes.iter().enumerate() {
            match self.phase {
                Phase::Ground => {
                    if byte == ESC {
                        self.phase = Phase::Escape;
                    }
                }
                Phase::Escape => match byte {
                    b'[' => self.phase = Phase::Csi,
                    b']' => {
                        self.phase = Phase::Osc;
                        self.payload.clear();
                        self.oversized = false;
                    }
                    b'P' | b'_' | b'X' | 0x5e => self.phase = Phase::Str,
                    ESC => {}
                    _ => self.phase = Phase::Ground,
                },
                Phase::Csi => match byte {
                    ESC => self.phase = Phase::Escape,
                    0x18 | 0x1a => self.phase = Phase::Ground,
                    0x40..=0x7e => self.phase = Phase::Ground,
                    _ => {}
                },
                Phase::Osc => match byte {
                    0x07 | 0x9c => {
                        self.finish(index + 1, now, &mut events);
                        self.phase = Phase::Ground;
                    }
                    ESC => self.phase = Phase::OscEscape,
                    0x18 | 0x1a => {
                        self.payload.clear();
                        self.oversized = false;
                        self.phase = Phase::Ground;
                    }
                    _ => {
                        if self.payload.len() < MAX_PAYLOAD {
                            self.payload.push(byte);
                        } else {
                            self.oversized = true;
                        }
                    }
                },
                Phase::OscEscape => match byte {
                    b'\\' | 0x07 | 0x9c => {
                        self.finish(index + 1, now, &mut events);
                        self.phase = Phase::Ground;
                    }
                    ESC => {}
                    _ => {
                        self.payload.clear();
                        self.oversized = false;
                        self.phase = Phase::Ground;
                    }
                },
                Phase::Str => match byte {
                    ESC => self.phase = Phase::StrEscape,
                    0x18 | 0x1a => self.phase = Phase::Ground,
                    _ => {}
                },
                Phase::StrEscape => match byte {
                    b'\\' => self.phase = Phase::Ground,
                    ESC => {}
                    _ => self.phase = Phase::Ground,
                },
            }
        }
        events
    }

    fn finish(&mut self, offset: usize, now: Instant, events: &mut Vec<CommandEvent>) {
        let payload = std::mem::take(&mut self.payload);
        let oversized = self.oversized;
        self.oversized = false;
        if oversized {
            return;
        }
        if let Some(marker) = parse(&payload) {
            self.hits.push(MarkerHit {
                kind: marker,
                offset,
            });
            self.apply(marker, now, events);
        }
    }

    fn event(&self, kind: CommandEventKind) -> CommandEvent {
        CommandEvent {
            seq: self.state.seq,
            kind,
            status: self.state.status,
            exit_code: self.state.exit_code,
            duration: self.state.duration,
        }
    }

    fn lose_sync(&mut self, events: &mut Vec<CommandEvent>) {
        if !self.awaiting {
            return;
        }
        self.awaiting = false;
        self.interrupted = false;
        self.state.status = CommandStatus::Unknown;
        self.state.exit_code = None;
        self.state.started_at = None;
        self.state.duration = None;
        events.push(self.event(CommandEventKind::Reset));
    }

    fn apply(&mut self, marker: MarkerKind, now: Instant, events: &mut Vec<CommandEvent>) {
        match marker {
            MarkerKind::PromptStart | MarkerKind::PromptEnd => {
                // A prompt marker while a command is still running means
                // its finish marker was lost.
                self.lose_sync(events);
                self.finished = false;
            }
            MarkerKind::CommandStart => {
                // Duplicate starts (a pipeline can trigger several hooks)
                // belong to the same command.
                if self.awaiting {
                    return;
                }
                self.finished = false;
                self.interrupted = false;
                self.state.seq += 1;
                self.state.status = CommandStatus::Running;
                self.state.exit_code = None;
                self.state.duration = None;
                self.state.started_at = Some(now);
                self.awaiting = true;
                events.push(self.event(CommandEventKind::Started));
            }
            MarkerKind::CommandFinish(code) => {
                if !self.awaiting {
                    if self.finished {
                        // A duplicate finish for the same command.
                        return;
                    }
                    self.state.status = CommandStatus::Unknown;
                    self.state.exit_code = None;
                    self.state.started_at = None;
                    self.state.duration = None;
                    return;
                }
                self.awaiting = false;
                self.finished = true;
                self.state.duration = self
                    .state
                    .started_at
                    .map(|started| now.duration_since(started));
                self.state.started_at = None;
                self.state.status = match code {
                    Some(130) if self.interrupted => CommandStatus::Interrupted,
                    Some(0) => CommandStatus::Success,
                    Some(_) => CommandStatus::Failure,
                    None => CommandStatus::Unknown,
                };
                self.state.exit_code = code;
                self.interrupted = false;
                events.push(self.event(CommandEventKind::Finished));
            }
        }
    }
}

fn parse(payload: &[u8]) -> Option<MarkerKind> {
    let text = std::str::from_utf8(payload).ok()?;
    let rest = text.strip_prefix("133;")?;
    let mut fields = rest.split(';');
    match fields.next()? {
        "A" => Some(MarkerKind::PromptStart),
        "B" => Some(MarkerKind::PromptEnd),
        "C" => Some(MarkerKind::CommandStart),
        "D" => Some(MarkerKind::CommandFinish(
            fields.next().and_then(parse_exit),
        )),
        _ => None,
    }
}

fn parse_exit(field: &str) -> Option<i32> {
    let code: i32 = field.parse().ok()?;
    // Exit codes are small. Anything wild is treated as missing.
    ((-4096)..=65535).contains(&code).then_some(code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn osc(payload: &str) -> Vec<u8> {
        format!("\x1b]133;{payload}\x07").into_bytes()
    }

    fn feed_all(observer: &mut Observer, chunks: &[Vec<u8>], now: Instant) -> Vec<CommandEvent> {
        let mut events = Vec::new();
        for chunk in chunks {
            events.extend(observer.feed(chunk, now));
        }
        events
    }

    #[test]
    fn durations_are_short_and_stable() {
        assert_eq!(duration_text(Duration::from_millis(0)), "0.0s");
        assert_eq!(duration_text(Duration::from_millis(1234)), "1.2s");
        assert_eq!(duration_text(Duration::from_millis(9876)), "9.9s");
        assert_eq!(duration_text(Duration::from_millis(10_200)), "10s");
        assert_eq!(duration_text(Duration::from_secs(65)), "65s");
    }

    #[test]
    fn lifecycle_survives_byte_by_byte_fragmentation() {
        let mut observer = Observer::new(7);
        assert_eq!(observer.state().session, 7);
        assert_eq!(observer.state().status, CommandStatus::Unknown);
        let now = Instant::now();
        let mut stream = osc("A");
        stream.extend(osc("B"));
        stream.extend(osc("C"));
        stream.extend(b"output");
        stream.extend(osc("D;0"));
        let events = feed_all(
            &mut observer,
            &stream.iter().map(|b| vec![*b]).collect::<Vec<_>>(),
            now + Duration::from_millis(5),
        );
        let state = observer.state();
        assert_eq!(state.status, CommandStatus::Success);
        assert_eq!(state.exit_code, Some(0));
        assert_eq!(state.seq, 1);
        assert_eq!(state.duration, Some(Duration::ZERO));
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].kind, CommandEventKind::Started);
        assert_eq!(events[1].kind, CommandEventKind::Finished);
    }

    #[test]
    fn st_terminator_and_silent_failure() {
        let mut observer = Observer::new(1);
        let now = Instant::now();
        let mut stream = osc("C");
        stream.extend(b"\x1b]133;D;101\x1b\\");
        observer.feed(&stream, now);
        assert_eq!(observer.state().status, CommandStatus::Failure);
        assert_eq!(observer.state().exit_code, Some(101));
    }

    #[test]
    fn prompt_redraw_and_typing_keep_the_last_result() {
        let mut observer = Observer::new(1);
        let now = Instant::now();
        let mut stream = osc("C");
        stream.extend(osc("D;3"));
        observer.feed(&stream, now);
        let mut redraw = osc("A");
        redraw.extend(osc("B"));
        redraw.extend(b"typing at the next prompt");
        observer.feed(&redraw, now);
        assert_eq!(observer.state().status, CommandStatus::Failure);
        assert_eq!(observer.state().exit_code, Some(3));
    }

    #[test]
    fn start_clears_the_previous_code_and_missing_code_is_unknown() {
        let mut observer = Observer::new(1);
        let now = Instant::now();
        let mut stream = osc("C");
        stream.extend(osc("D;9"));
        observer.feed(&stream, now);
        observer.feed(&osc("C"), now);
        let running = observer.state();
        assert_eq!(running.status, CommandStatus::Running);
        assert_eq!(running.exit_code, None);
        observer.feed(&osc("D"), now);
        let state = observer.state();
        assert_eq!(state.status, CommandStatus::Unknown);
        assert_eq!(state.exit_code, None);
    }

    #[test]
    fn stray_and_duplicate_finishes_do_not_rewrite_state() {
        let mut observer = Observer::new(1);
        let now = Instant::now();
        observer.feed(&osc("D;5"), now);
        assert_eq!(observer.state().status, CommandStatus::Unknown);
        let mut stream = osc("C");
        stream.extend(osc("D;3"));
        stream.extend(osc("D;3"));
        let events = observer.feed(&stream, now);
        assert_eq!(observer.state().status, CommandStatus::Failure);
        assert_eq!(observer.state().exit_code, Some(3));
        assert_eq!(events.len(), 2);
    }

    #[test]
    fn prompt_marker_while_running_loses_sync() {
        let mut observer = Observer::new(1);
        let now = Instant::now();
        observer.feed(&osc("C"), now);
        let events = observer.feed(&osc("A"), now);
        assert_eq!(observer.state().status, CommandStatus::Unknown);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, CommandEventKind::Reset);
    }

    #[test]
    fn interrupt_needs_corroboration() {
        let now = Instant::now();
        let mut confirmed = Observer::new(1);
        confirmed.feed(&osc("C"), now);
        confirmed.note_interrupt();
        let mut stream = osc("D;130");
        confirmed.feed(&stream, now);
        assert_eq!(confirmed.state().status, CommandStatus::Interrupted);
        assert_eq!(confirmed.state().exit_code, Some(130));

        let mut plain = Observer::new(1);
        plain.feed(&osc("C"), now);
        stream = osc("D;130");
        plain.feed(&stream, now);
        assert_eq!(plain.state().status, CommandStatus::Failure);
    }

    #[test]
    fn markers_inside_other_strings_are_ignored() {
        let mut observer = Observer::new(1);
        let now = Instant::now();
        observer.feed(&osc("C"), now);
        // OSC 133 bytes inside a DCS string, an APC string and a CSI
        // sequence must not finish the command.
        let mut nested = b"\x1bPz\x1b]133;D;9\x07\x1b\\".to_vec();
        nested.extend(b"\x1b_Gi=1;\x1b]133;D;9\x07\x1b\\");
        nested.extend(b"\x1b[?133;9h");
        // CAN aborts an unterminated string, so the real finish counts.
        nested.extend(b"\x1bPunterminated\x18");
        observer.feed(&nested, now);
        assert_eq!(observer.state().status, CommandStatus::Running);
        observer.feed(&osc("D;0"), now);
        assert_eq!(observer.state().status, CommandStatus::Success);
    }

    #[test]
    fn oversized_and_invalid_payloads_are_discarded() {
        let mut observer = Observer::new(1);
        let now = Instant::now();
        observer.feed(&osc("C"), now);
        let mut big = b"\x1b]133;D;".to_vec();
        big.extend(std::iter::repeat_n(b'9', 600));
        big.push(0x07);
        observer.feed(&big, now);
        assert_eq!(observer.state().status, CommandStatus::Running);
        // An invalid exit field counts as a missing code.
        observer.feed(&osc("D;abc"), now);
        assert_eq!(observer.state().status, CommandStatus::Unknown);
    }

    #[test]
    fn rapid_completions_keep_every_event() {
        let mut observer = Observer::new(1);
        let now = Instant::now();
        let mut stream = osc("C");
        stream.extend(osc("D;0"));
        stream.extend(osc("C"));
        stream.extend(osc("D;7"));
        let events = observer.feed(&stream, now);
        assert_eq!(events.len(), 4);
        assert_eq!(observer.state().seq, 2);
        assert_eq!(observer.state().status, CommandStatus::Failure);
        assert_eq!(observer.state().exit_code, Some(7));
    }

    #[test]
    fn exited_is_distinct_from_the_last_result() {
        let mut observer = Observer::new(1);
        let now = Instant::now();
        let mut stream = osc("C");
        stream.extend(osc("D;0"));
        observer.feed(&stream, now);
        let event = observer.mark_exited(now).unwrap();
        assert_eq!(event.kind, CommandEventKind::Exited);
        assert_eq!(observer.state().status, CommandStatus::Exited);
        assert_eq!(observer.state().exit_code, Some(0));
        assert!(observer.mark_exited(now).is_none());
    }
}
