use std::{path::PathBuf, sync::mpsc::Sender};

use alacritty_terminal::{
    Term,
    event::EventListener,
    grid::{Dimensions, Scroll},
    index::{Column, Direction, Line, Point},
    term::{
        cell::{Flags, LineLength},
        search::{Match, RegexIter, RegexSearch},
        test::TermSize,
    },
    vte::ansi,
};
use lapce_rpc::{proxy::ProxyRpcHandler, terminal::TermId};

use super::event::TermNotification;

pub struct EventProxy {
    term_id: TermId,
    proxy: ProxyRpcHandler,
    term_notification_tx: Sender<TermNotification>,
}

impl EventListener for EventProxy {
    fn send_event(&self, event: alacritty_terminal::event::Event) {
        match event {
            alacritty_terminal::event::Event::PtyWrite(s) => {
                self.proxy.terminal_write(self.term_id, s);
            }
            alacritty_terminal::event::Event::MouseCursorDirty => {
                if let Err(err) = self
                    .term_notification_tx
                    .send(TermNotification::RequestPaint)
                {
                    tracing::error!("{:?}", err);
                }
            }
            alacritty_terminal::event::Event::Bell => {
                if let Err(err) = self
                    .term_notification_tx
                    .send(TermNotification::Bell {
                        term_id: self.term_id,
                    })
                {
                    tracing::error!("{:?}", err);
                }
            }
            alacritty_terminal::event::Event::Title(s) => {
                if let Err(err) =
                    self.term_notification_tx.send(TermNotification::SetTitle {
                        term_id: self.term_id,
                        title: s,
                    })
                {
                    tracing::error!("{:?}", err);
                }
            }
            _ => (),
        }
    }
}

pub struct RawTerminal {
    pub parser: ansi::Processor,
    pub term: Term<EventProxy>,
    pub scroll_delta: f64,
    term_id: TermId,
    term_notification_tx: Sender<TermNotification>,
    osc: OscScanner,
}

impl RawTerminal {
    pub fn new(
        term_id: TermId,
        proxy: ProxyRpcHandler,
        term_notification_tx: Sender<TermNotification>,
    ) -> Self {
        let config = alacritty_terminal::term::Config {
            semantic_escape_chars: ",│`|\"' ()[]{}<>\t".to_string(),
            ..Default::default()
        };
        let event_proxy = EventProxy {
            term_id,
            proxy,
            term_notification_tx: term_notification_tx.clone(),
        };

        let size = TermSize::new(50, 30);
        let term = Term::new(config, &size, event_proxy);
        let parser = ansi::Processor::new();

        Self {
            parser,
            term,
            scroll_delta: 0.0,
            term_id,
            term_notification_tx,
            osc: OscScanner::default(),
        }
    }

    pub fn update_content(&mut self, content: Vec<u8>) {
        for byte in content {
            if let Some(event) = self.osc.feed(byte) {
                let notification = match event {
                    OscEvent::Cwd(cwd) => TermNotification::SetCwd {
                        term_id: self.term_id,
                        cwd,
                    },
                    OscEvent::PromptStart => TermNotification::PromptMark {
                        term_id: self.term_id,
                        offset: self.term.grid().cursor.point.line.0 as i64
                            - self.term.topmost_line().0 as i64,
                    },
                    OscEvent::CommandStarted => TermNotification::CommandStarted {
                        term_id: self.term_id,
                    },
                    OscEvent::CommandFinished => TermNotification::CommandFinished {
                        term_id: self.term_id,
                    },
                    OscEvent::CommandLine(command) => TermNotification::CommandLine {
                        term_id: self.term_id,
                        command,
                    },
                };
                if let Err(err) = self.term_notification_tx.send(notification) {
                    tracing::error!("{:?}", err);
                }
            }
            self.parser.advance(&mut self.term, byte);
        }
    }

    /// A bounded plain-text tail of the visible grid and scrollback, newest lines
    /// last. Control characters are dropped so replaying the text cannot execute
    /// terminal escape sequences.
    /// Draw pre-recorded plain text into the grid. Call before the PTY starts so the
    /// saved tail stays above the new shell's first prompt.
    pub fn feed_text(&mut self, text: &str) {
        for byte in text.as_bytes() {
            self.parser.advance(&mut self.term, *byte);
        }
        self.term.scroll_display(Scroll::Bottom);
    }

    pub fn scrollback_text(&self, max_lines: usize) -> String {
        const MAX_SCROLLBACK_BYTES: usize = 16 * 1024;
        let grid = self.term.grid();
        let mut lines = Vec::new();
        let mut bytes = 0usize;
        let mut seen_content = false;
        for line in (grid.topmost_line().0..=grid.bottommost_line().0)
            .map(Line)
            .rev()
        {
            let row = &grid[line];
            let mut text = String::new();
            for column in 0..row.line_length().0 {
                let c = row[Column(column)].c;
                if c == '\0' || (c.is_control() && c != '\t') {
                    continue;
                }
                text.push(c);
            }
            let text = text.trim_end_matches(' ').to_string();
            if text.is_empty() && !seen_content {
                continue;
            }
            seen_content = true;
            bytes += text.len() + 2;
            if bytes > MAX_SCROLLBACK_BYTES && !lines.is_empty() {
                break;
            }
            lines.push(text);
            if lines.len() >= max_lines {
                break;
            }
        }
        while lines.last().is_some_and(|line| line.is_empty()) {
            lines.pop();
        }
        lines.reverse();
        lines.join("\r\n")
    }

    pub fn output(&self, line_num: usize) -> Vec<String> {
        let grid = self.term.grid();
        let mut lines = Vec::with_capacity(5);
        let mut rows = Vec::new();
        for line in (grid.topmost_line().0..=grid.bottommost_line().0)
            .map(Line)
            .rev()
        {
            let row_cell = &grid[line];
            if row_cell[Column(row_cell.len() - 1)]
                .flags
                .contains(Flags::WRAPLINE)
            {
                rows.push(row_cell);
            } else {
                if !rows.is_empty() {
                    let mut new_line = Vec::new();
                    std::mem::swap(&mut rows, &mut new_line);
                    let line_str: String = new_line
                        .into_iter()
                        .rev()
                        .flat_map(|x| {
                            x.into_iter().take(x.line_length().0).map(|x| x.c)
                        })
                        .collect();
                    lines.push(line_str);
                    if lines.len() >= line_num {
                        break;
                    }
                }
                rows.push(row_cell);
            }
        }
        for line in &lines {
            tracing::info!("{}", line);
        }
        lines
    }
}

pub fn visible_regex_match_iter<'a, EventProxy>(
    term: &'a Term<EventProxy>,
    regex: &'a mut RegexSearch,
) -> impl Iterator<Item = Match> + 'a {
    let viewport_start = Line(-(term.grid().display_offset() as i32));
    let viewport_end = viewport_start + term.bottommost_line();
    let mut start = term.line_search_left(Point::new(viewport_start, Column(0)));
    let mut end = term.line_search_right(Point::new(viewport_end, Column(0)));
    start.line = start.line.max(viewport_start - MAX_SEARCH_LINES);
    end.line = end.line.min(viewport_end + MAX_SEARCH_LINES);

    RegexIter::new(start, end, Direction::Right, term, regex)
        .skip_while(move |rm| rm.end().line < viewport_start)
        .take_while(move |rm| rm.start().line <= viewport_end)
}
/// todo:should be improved
pub const MAX_SEARCH_LINES: usize = 100;

/// Scans the byte stream for OSC 7 (`ESC ] 7 ; file://... ST`), which shells
/// emit to report their working directory.
#[derive(Default)]
struct OscScanner {
    state: OscState,
    buffer: Vec<u8>,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum OscState {
    #[default]
    Normal,
    Esc,
    Osc,
    OscEsc,
}

#[derive(Debug, PartialEq, Eq)]
enum OscEvent {
    Cwd(PathBuf),
    PromptStart,
    CommandStarted,
    CommandFinished,
    CommandLine(String),
}

impl OscScanner {
    fn feed(&mut self, byte: u8) -> Option<OscEvent> {
        match self.state {
            OscState::Normal => {
                if byte == 0x1b {
                    self.state = OscState::Esc;
                }
            }
            OscState::Esc => match byte {
                b']' => {
                    self.buffer.clear();
                    self.state = OscState::Osc;
                }
                0x1b => {}
                _ => self.state = OscState::Normal,
            },
            OscState::Osc => match byte {
                0x07 => {
                    self.state = OscState::Normal;
                    return self.payload();
                }
                0x1b => self.state = OscState::OscEsc,
                _ => self.push(byte),
            },
            OscState::OscEsc => {
                if byte == b'\\' {
                    self.state = OscState::Normal;
                    return self.payload();
                }
                self.state = OscState::Osc;
                self.push(0x1b);
                self.push(byte);
            }
        }
        None
    }

    fn push(&mut self, byte: u8) {
        if self.buffer.len() >= 4096 {
            self.buffer.clear();
            self.state = OscState::Normal;
        } else {
            self.buffer.push(byte);
        }
    }

    fn payload(&self) -> Option<OscEvent> {
        let text = std::str::from_utf8(&self.buffer).ok()?;
        if let Some(rest) = text.strip_prefix("7;") {
            return cwd_from_osc7(rest).map(OscEvent::Cwd);
        }
        if let Some(rest) = text.strip_prefix("133;") {
            return match rest.as_bytes().first().copied()? {
                b'A' => Some(OscEvent::PromptStart),
                b'C' => Some(OscEvent::CommandStarted),
                b'D' => Some(OscEvent::CommandFinished),
                _ => None,
            };
        }
        if let Some(rest) = text.strip_prefix("633;E;") {
            let command = rest.trim();
            if !command.is_empty() {
                return Some(OscEvent::CommandLine(command.to_string()));
            }
        }
        None
    }
}

/// Turn an OSC 7 `file://` payload into a local path. Shells commonly report
/// `file://<hostname>/...`, which `Url::to_file_path` rejects; accept the local
/// hostname (and `localhost`) by dropping the host before conversion.
fn cwd_from_osc7(payload: &str) -> Option<PathBuf> {
    let mut url = url::Url::parse(payload).ok()?;
    if url.scheme() != "file" {
        return None;
    }
    if let Some(host) = url.host_str() {
        if !is_local_host(host) {
            return None;
        }
        url.set_host(None).ok()?;
    }
    url.to_file_path().ok()
}

fn is_local_host(host: &str) -> bool {
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    ["COMPUTERNAME", "HOSTNAME"]
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .any(|name| name.eq_ignore_ascii_case(host))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan_osc(sequence: &[u8]) -> Option<OscEvent> {
        let mut scanner = OscScanner::default();
        sequence.iter().filter_map(|byte| scanner.feed(*byte)).last()
    }

    #[test]
    fn osc7_reports_the_working_directory() {
        let path = std::env::temp_dir().join("cubiculumcode osc7");
        let url = url::Url::from_file_path(&path).unwrap();

        let bel = format!("\x1b]7;{url}\x07");
        assert_eq!(scan_osc(bel.as_bytes()), Some(OscEvent::Cwd(path.clone())));

        let st = format!("\x1b]7;{url}\x1b\\");
        assert_eq!(scan_osc(st.as_bytes()), Some(OscEvent::Cwd(path)));
    }

    #[test]
    fn osc633_reports_the_command_line() {
        assert_eq!(
            scan_osc(b"]633;E;cargo test"),
            Some(OscEvent::CommandLine("cargo test".to_string()))
        );
    }

    #[test]
    fn osc133_reports_command_lifecycle() {
        assert_eq!(
            scan_osc(b"\x1b]133;A\x07"),
            Some(OscEvent::PromptStart)
        );
        assert_eq!(
            scan_osc(b"\x1b]133;C\x07"),
            Some(OscEvent::CommandStarted)
        );
        assert_eq!(
            scan_osc(b"\x1b]133;D;0\x07"),
            Some(OscEvent::CommandFinished)
        );
    }

    #[test]
    fn osc7_accepts_a_local_hostname() {
        let path = std::env::temp_dir().join("cubiculumcode host");
        let url = url::Url::from_file_path(&path).unwrap();
        let local = url.as_str().replacen("file:///", "file://localhost/", 1);
        let sequence = format!("\x1b]7;{local}\x07");
        assert_eq!(scan_osc(sequence.as_bytes()), Some(OscEvent::Cwd(path)));

        let remote = "file://remote.invalid/tmp/cubiculumcode";
        let sequence = format!("\x1b]7;{remote}\x07");
        assert_eq!(scan_osc(sequence.as_bytes()), None);
    }

    #[test]
    fn osc_sequences_can_split_across_chunks() {
        let path = std::env::temp_dir().join("cubiculumcode split");
        let url = url::Url::from_file_path(&path).unwrap();
        let sequence = format!("\x1b]7;{url}\x07");
        let mut scanner = OscScanner::default();
        let mut events = Vec::new();
        for byte in sequence.bytes() {
            if let Some(event) = scanner.feed(byte) {
                events.push(event);
            }
        }
        assert_eq!(events, vec![OscEvent::Cwd(path)]);
    }

    #[test]
    fn osc_scanner_recovers_from_malformed_and_oversized_payloads() {
        assert_eq!(scan_osc(b"\x1b]7;not a url\x07"), None);

        let mut scanner = OscScanner::default();
        let mut events = Vec::new();
        for byte in b"\x1b]133;E" {
            if let Some(event) = scanner.feed(*byte) {
                events.push(event);
            }
        }
        for byte in std::iter::repeat(b'x').take(5000) {
            if let Some(event) = scanner.feed(byte) {
                events.push(event);
            }
        }
        for byte in b"\x07\x1b]133;D;0\x07" {
            if let Some(event) = scanner.feed(*byte) {
                events.push(event);
            }
        }
        assert_eq!(events, vec![OscEvent::CommandFinished]);
    }

    #[test]
    fn feed_text_stays_before_new_output() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut raw = RawTerminal::new(TermId::next(), ProxyRpcHandler::new(), tx);
        raw.feed_text("old output\r\n");
        raw.update_content(b"new output\r\n".to_vec());
        assert_eq!(raw.scrollback_text(10), "old output\r\nnew output");
    }

    #[test]
    fn scrollback_text_keeps_the_recent_tail() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut raw = RawTerminal::new(TermId::next(), ProxyRpcHandler::new(), tx);
        for line in 0..40 {
            raw.update_content(format!("line {line}\r\n").into_bytes());
        }
        let text = raw.scrollback_text(10);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 10);
        assert_eq!(lines.last(), Some(&"line 39"));
        assert!(!text.contains('\u{1b}'));
    }
}
