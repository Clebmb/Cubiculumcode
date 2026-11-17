use std::{collections::HashMap, path::PathBuf, rc::Rc, sync::Arc};

use alacritty_terminal::{
    Term,
    grid::{Dimensions, Scroll},
    index::{Column, Direction, Line, Point, Side},
    selection::{Selection, SelectionType},
    term::{TermMode, search::RegexSearch, test::TermSize},
    vi_mode::ViMotion,
};
use anyhow::anyhow;
use floem::{
    keyboard::{Key, KeyEvent, Modifiers, NamedKey},
    reactive::{RwSignal, Scope, SignalGet, SignalUpdate, SignalWith},
    views::editor::text::SystemClipboard,
};
use lapce_core::{
    command::{EditCommand, FocusCommand, ScrollCommand},
    mode::{Mode, VisualMode},
    movement::{LinePosition, Movement},
    register::Clipboard,
};
use lapce_rpc::{
    dap_types::RunDebugConfig,
    terminal::{TermId, TerminalProfile},
};
use parking_lot::RwLock;
use url::Url;

use super::{
    event::TermEvent,
    raw::{EventProxy, RawTerminal},
    tab::SplitAxis,
};
use crate::{
    command::{CommandExecuted, CommandKind, InternalCommand},
    debug::{RunDebugMode, RunDebugProcess},
    keypress::{KeyPressFocus, condition::Condition},
    window_tab::CommonData,
    workspace::LapceWorkspace,
};

#[derive(Clone, Debug)]
pub struct TerminalData {
    pub scope: Scope,
    pub term_id: TermId,
    pub workspace: Arc<LapceWorkspace>,
    /// The profile this shell was launched with; run/debug processes have none.
    pub profile: Option<TerminalProfile>,
    pub title: RwSignal<String>,
    pub launch_error: RwSignal<Option<String>>,
    pub mode: RwSignal<Mode>,
    pub visual_mode: RwSignal<VisualMode>,
    pub raw: RwSignal<Arc<RwLock<RawTerminal>>>,
    pub run_debug: RwSignal<Option<RunDebugProcess>>,
    /// Running/waiting state for the terminal tab dot.
    pub status: RwSignal<TerminalStatus>,
    /// Query, start and end of the last scrollback match, so Enter advances in the
    /// chosen direction and Shift+Enter reverses.
    pub search_anchor: RwSignal<Option<(String, Point, Point)>>,
    /// Working directory last reported by the shell via OSC 7.
    pub current_dir: RwSignal<Option<PathBuf>>,
    /// A command reported by shell integration (OSC 133) is still running.
    pub command_running: RwSignal<bool>,
    /// The command line last reported by OSC 633 shell integration.
    pub last_command: RwSignal<Option<String>>,
    /// OSC 133 prompt starts, as `line - topmost` offsets so scrolling does not stale them.
    pub prompt_marks: RwSignal<Vec<i64>>,
    /// Whether the shell has supplied a title; until then the cwd is the tab title.
    pub title_from_shell: RwSignal<bool>,
    pub common: Rc<CommonData>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TerminalStatus {
    #[default]
    Idle,
    Running,
    Waiting,
    /// A run/debug process finished successfully.
    Done,
    /// A process ended with a non-zero code, or without reporting one.
    Exited,
}

impl TerminalStatus {
    /// Short text for the tab pill. The text itself is the accessible label;
    /// colour is only a second cue.
    pub fn label(self) -> &'static str {
        match self {
            TerminalStatus::Idle => "",
            TerminalStatus::Running => "running",
            TerminalStatus::Waiting => "waiting",
            TerminalStatus::Done => "done",
            TerminalStatus::Exited => "exited",
        }
    }

    pub fn from_exit_code(exit_code: Option<i32>) -> Self {
        match exit_code {
            Some(0) => TerminalStatus::Done,
            _ => TerminalStatus::Exited,
        }
    }

    /// Whether a terminal in this state may be interrupting work.
    pub fn needs_close_confirmation(self) -> bool {
        matches!(self, TerminalStatus::Running | TerminalStatus::Waiting)
    }
}

/// Which way terminal scrollback search walks from its last match.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchDirection {
    Forward,
    Backward,
}

const PROMPT_MARK_LIMIT: usize = 128;

impl KeyPressFocus for TerminalData {
    fn get_mode(&self) -> Mode {
        self.mode.get_untracked()
    }

    fn check_condition(&self, condition: Condition) -> bool {
        matches!(condition, Condition::TerminalFocus | Condition::PanelFocus)
    }

    fn run_command(
        &self,
        command: &crate::command::LapceCommand,
        count: Option<usize>,
        _mods: Modifiers,
    ) -> crate::command::CommandExecuted {
        self.common.view_id.get_untracked().request_paint();
        let config = self.common.config.get_untracked();
        match &command.kind {
            CommandKind::Move(cmd) => {
                let movement = cmd.to_movement(count);
                let raw = self.raw.get_untracked();
                let mut raw = raw.write();
                let term = &mut raw.term;
                match movement {
                    Movement::Left => {
                        term.vi_motion(ViMotion::Left);
                    }
                    Movement::Right => {
                        term.vi_motion(ViMotion::Right);
                    }
                    Movement::Up => {
                        term.vi_motion(ViMotion::Up);
                    }
                    Movement::Down => {
                        term.vi_motion(ViMotion::Down);
                    }
                    Movement::FirstNonBlank => {
                        term.vi_motion(ViMotion::FirstOccupied);
                    }
                    Movement::StartOfLine => {
                        term.vi_motion(ViMotion::First);
                    }
                    Movement::EndOfLine => {
                        term.vi_motion(ViMotion::Last);
                    }
                    Movement::WordForward => {
                        term.vi_motion(ViMotion::SemanticRight);
                    }
                    Movement::WordEndForward => {
                        term.vi_motion(ViMotion::SemanticRightEnd);
                    }
                    Movement::WordBackward => {
                        term.vi_motion(ViMotion::SemanticLeft);
                    }
                    Movement::Line(line) => {
                        match line {
                            LinePosition::First => {
                                term.scroll_display(Scroll::Top);
                                term.vi_mode_cursor.point.line = term.topmost_line();
                            }
                            LinePosition::Last => {
                                term.scroll_display(Scroll::Bottom);
                                term.vi_mode_cursor.point.line =
                                    term.bottommost_line();
                            }
                            LinePosition::Line(_) => {}
                        };
                    }
                    _ => (),
                };
            }
            CommandKind::Edit(cmd) => match cmd {
                EditCommand::NormalMode => {
                    if !config.core.modal {
                        return CommandExecuted::Yes;
                    }
                    self.mode.set(Mode::Normal);
                    let raw = self.raw.get_untracked();
                    let mut raw = raw.write();
                    let term = &mut raw.term;
                    if !term.mode().contains(TermMode::VI) {
                        term.toggle_vi_mode();
                    }
                    term.selection = None;
                }
                EditCommand::ToggleVisualMode => {
                    self.toggle_visual(VisualMode::Normal);
                }
                EditCommand::ToggleLinewiseVisualMode => {
                    self.toggle_visual(VisualMode::Linewise);
                }
                EditCommand::ToggleBlockwiseVisualMode => {
                    self.toggle_visual(VisualMode::Blockwise);
                }
                EditCommand::InsertMode => {
                    self.mode.set(Mode::Terminal);
                    let raw = self.raw.get_untracked();
                    let mut raw = raw.write();
                    let term = &mut raw.term;
                    if term.mode().contains(TermMode::VI) {
                        term.toggle_vi_mode();
                    }
                    let scroll = alacritty_terminal::grid::Scroll::Bottom;
                    term.scroll_display(scroll);
                    term.selection = None;
                }
                EditCommand::ClipboardCopy => {
                    let mut clipboard = SystemClipboard::new();
                    if matches!(self.mode.get_untracked(), Mode::Visual(_)) {
                        self.mode.set(Mode::Normal);
                    }
                    let raw = self.raw.get_untracked();
                    let mut raw = raw.write();
                    let term = &mut raw.term;
                    if let Some(content) = term.selection_to_string() {
                        clipboard.put_string(content);
                    }
                    if self.mode.get_untracked() != Mode::Terminal {
                        term.selection = None;
                    }
                }
                EditCommand::ClipboardPaste => {
                    let mut clipboard = SystemClipboard::new();
                    let mut check_bracketed_paste: bool = false;
                    if self.mode.get_untracked() == Mode::Terminal {
                        let raw = self.raw.get_untracked();
                        let mut raw = raw.write();
                        let term = &mut raw.term;
                        term.selection = None;
                        if term.mode().contains(TermMode::BRACKETED_PASTE) {
                            check_bracketed_paste = true;
                        }
                    }
                    if let Some(s) = clipboard.get_string() {
                        self.receive_char(&paste_payload(&s, check_bracketed_paste));
                    }
                }
                _ => return CommandExecuted::No,
            },
            CommandKind::Scroll(cmd) => match cmd {
                ScrollCommand::PageUp => {
                    let raw = self.raw.get_untracked();
                    let mut raw = raw.write();
                    let term = &mut raw.term;
                    let scroll_lines = term.screen_lines() as i32 / 2;
                    term.vi_mode_cursor =
                        term.vi_mode_cursor.scroll(term, scroll_lines);

                    term.scroll_display(alacritty_terminal::grid::Scroll::Delta(
                        scroll_lines,
                    ));
                }
                ScrollCommand::PageDown => {
                    let raw = self.raw.get_untracked();
                    let mut raw = raw.write();
                    let term = &mut raw.term;
                    let scroll_lines = -(term.screen_lines() as i32 / 2);
                    term.vi_mode_cursor =
                        term.vi_mode_cursor.scroll(term, scroll_lines);

                    term.scroll_display(alacritty_terminal::grid::Scroll::Delta(
                        scroll_lines,
                    ));
                }
                _ => return CommandExecuted::No,
            },
            CommandKind::Focus(cmd) => match cmd {
                FocusCommand::SplitVertical => {
                    self.common.internal_command.send(
                        InternalCommand::SplitTerminal {
                            term_id: self.term_id,
                            axis: SplitAxis::Row,
                        },
                    );
                }
                FocusCommand::SplitHorizontal => {
                    self.common.internal_command.send(
                        InternalCommand::SplitTerminal {
                            term_id: self.term_id,
                            axis: SplitAxis::Column,
                        },
                    );
                }
                FocusCommand::SplitLeft => {
                    self.common.internal_command.send(
                        InternalCommand::SplitTerminalPrevious {
                            term_id: self.term_id,
                        },
                    );
                }
                FocusCommand::SplitRight => {
                    self.common.internal_command.send(
                        InternalCommand::SplitTerminalNext {
                            term_id: self.term_id,
                        },
                    );
                }
                FocusCommand::SplitExchange => {
                    self.common.internal_command.send(
                        InternalCommand::SplitTerminalExchange {
                            term_id: self.term_id,
                        },
                    );
                }
                FocusCommand::SplitUp => {
                    self.common.internal_command.send(
                        InternalCommand::SplitTerminalPrevious {
                            term_id: self.term_id,
                        },
                    );
                }
                FocusCommand::SplitDown => {
                    self.common.internal_command.send(
                        InternalCommand::SplitTerminalNext {
                            term_id: self.term_id,
                        },
                    );
                }
                FocusCommand::SplitClose => {
                    self.common
                        .internal_command
                        .send(InternalCommand::CloseTerminal {
                            term_id: self.term_id,
                        });
                }
                FocusCommand::SearchForward => {
                    // if let Some(search_string) = self.find.search_string.as_ref() {
                    //     let mut raw = self.terminal.raw.lock();
                    //     let term = &mut raw.term;
                    //     self.terminal.search_next(
                    //         term,
                    //         search_string,
                    //         Direction::Right,
                    //     );
                    // }
                }
                FocusCommand::SearchBackward => {
                    // if let Some(search_string) = self.find.search_string.as_ref() {
                    //     let mut raw = self.terminal.raw.lock();
                    //     let term = &mut raw.term;
                    //     self.terminal.search_next(
                    //         term,
                    //         search_string,
                    //         Direction::Left,
                    //     );
                    // }
                }
                _ => return CommandExecuted::No,
            },
            _ => return CommandExecuted::No,
        };
        CommandExecuted::Yes
    }

    fn receive_char(&self, c: &str) {
        if self.mode.get_untracked() == Mode::Terminal {
            self.common
                .proxy
                .terminal_write(self.term_id, c.to_string());
            self.raw
                .get_untracked()
                .write()
                .term
                .scroll_display(Scroll::Bottom);
        }
    }
}

impl TerminalData {
    pub fn new(
        cx: Scope,
        workspace: Arc<LapceWorkspace>,
        profile: Option<TerminalProfile>,
        common: Rc<CommonData>,
    ) -> Self {
        Self::new_run_debug(cx, workspace, None, profile, common)
    }

    pub fn new_run_debug(
        cx: Scope,
        workspace: Arc<LapceWorkspace>,
        run_debug: Option<RunDebugProcess>,
        profile: Option<TerminalProfile>,
        common: Rc<CommonData>,
    ) -> Self {
        Self::new_run_debug_with_scrollback(cx, workspace, run_debug, profile, common, None)
    }

    /// Create a restored shell with its saved text already in the grid.
    pub fn new_restored(
        cx: Scope,
        workspace: Arc<LapceWorkspace>,
        profile: Option<TerminalProfile>,
        common: Rc<CommonData>,
        scrollback: &str,
    ) -> Self {
        Self::new_run_debug_with_scrollback(
            cx,
            workspace,
            None,
            profile,
            common,
            Some(scrollback),
        )
    }

    fn new_run_debug_with_scrollback(
        cx: Scope,
        workspace: Arc<LapceWorkspace>,
        run_debug: Option<RunDebugProcess>,
        profile: Option<TerminalProfile>,
        common: Rc<CommonData>,
        scrollback: Option<&str>,
    ) -> Self {
        let cx = cx.create_child();
        let term_id = TermId::next();

        let profile = if run_debug.is_none() {
            let mut profile = profile.unwrap_or_default();
            profile.ensure_session_key();
            Some(profile)
        } else {
            profile
        };
        let restore_profile = if run_debug.is_none() {
            profile.clone()
        } else {
            None
        };

        let title = if let Some(profile) = &profile {
            cx.create_rw_signal(profile.name.to_owned())
        } else {
            cx.create_rw_signal(String::from("Default"))
        };

        let launch_error = cx.create_rw_signal(None);

        let raw = Self::new_raw_terminal(
            &workspace,
            term_id,
            run_debug.as_ref(),
            profile,
            common.clone(),
            launch_error,
            scrollback,
        );

        let run_debug = cx.create_rw_signal(run_debug);
        let mode = cx.create_rw_signal(Mode::Terminal);
        let visual_mode = cx.create_rw_signal(VisualMode::Normal);
        let raw = cx.create_rw_signal(raw);
        let status = cx.create_rw_signal(TerminalStatus::Idle);
        let search_anchor = cx.create_rw_signal(None);
        let current_dir = cx.create_rw_signal(None);
        let command_running = cx.create_rw_signal(false);
        let last_command = cx.create_rw_signal(None);
        let prompt_marks = cx.create_rw_signal(Vec::new());
        let title_from_shell = cx.create_rw_signal(false);

        Self {
            scope: cx,
            term_id,
            workspace,
            profile: restore_profile,
            raw,
            title,
            status,
            search_anchor,
            current_dir,
            command_running,
            last_command,
            prompt_marks,
            title_from_shell,
            run_debug,
            mode,
            visual_mode,
            common,
            launch_error,
        }
    }

    fn new_raw_terminal(
        workspace: &LapceWorkspace,
        term_id: TermId,
        run_debug: Option<&RunDebugProcess>,
        profile: Option<TerminalProfile>,
        common: Rc<CommonData>,
        launch_error: RwSignal<Option<String>>,
        scrollback: Option<&str>,
    ) -> Arc<RwLock<RawTerminal>> {
        // A terminal belongs to the project that was active when it was created.
        // Until a project has its own proxy this resolves to the window's proxy.
        let proxy = common
            .project
            .get_untracked()
            .and_then(|project| common.proxies.get_untracked().get(project).cloned())
            .unwrap_or_else(|| common.proxy.clone());

        let raw = Arc::new(RwLock::new(RawTerminal::new(
            term_id,
            proxy.clone(),
            common.term_notification_tx.clone(),
        )));

        if let Some(scrollback) = scrollback {
            if !scrollback.is_empty() {
                raw.write().feed_text(scrollback);
            }
        }

        let mut profile = profile.unwrap_or_default();

        if profile.workdir.is_none() {
            if let Some(workdir) = terminal_workdir(workspace) {
                profile.workdir = url::Url::from_file_path(workdir).ok();
            }
        }

        let exp_run_debug = run_debug
            .as_ref()
            .map(|run_debug| {
                ExpandedRunDebug::expand(
                    workspace,
                    &run_debug.config,
                    run_debug.is_prelaunch,
                )
            })
            .transpose();

        let exp_run_debug = exp_run_debug.unwrap_or_else(|e| {
            let r_name = run_debug
                .as_ref()
                .map(|r| r.config.name.as_str())
                .unwrap_or("Unknown");
            launch_error.set(Some(format!(
                "Failed to expand variables in run debug definition {r_name}: {e}"
            )));
            None
        });

        if let Some(run_debug) = exp_run_debug {
            if let Some(work_dir) = run_debug.work_dir {
                profile.workdir = Some(work_dir);
            }

            profile.environment = run_debug.env;

            profile.command = Some(run_debug.program);
            profile.arguments = run_debug.args;
        }

        {
            let raw = raw.clone();
            if let Err(err) =
                common.term_tx.send((term_id, TermEvent::NewTerminal(raw)))
            {
                tracing::error!("{:?}", err);
            }
            proxy.new_terminal(term_id, profile);
        }

        raw
    }

    pub fn send_keypress(&self, key: &KeyEvent) -> bool {
        if let Some(command) = Self::resolve_key_event(key) {
            self.receive_char(command);
            true
        } else if key.modifiers == Modifiers::ALT
            && matches!(&key.key.logical_key, Key::Character(_))
        {
            if let Key::Character(c) = &key.key.logical_key {
                // In terminal emulators, when the Alt key is combined with another character
                // (such as Alt+a), a leading ESC (Escape, ASCII code 0x1B) character is usually
                // sent followed by a sequence of that character. For example,
                // Alt+a sends \x1Ba.
                self.receive_char("\x1b");
                self.receive_char(c.as_str());
            }
            true
        } else {
            false
        }
    }

    pub fn resolve_key_event(key: &KeyEvent) -> Option<&str> {
        let key = key.clone();

        // Generates a `Modifiers` value to check against.
        macro_rules! modifiers {
            (ctrl) => {
                Modifiers::CONTROL
            };

            (alt) => {
                Modifiers::ALT
            };

            (shift) => {
                Modifiers::SHIFT
            };

            ($mod:ident $(| $($mods:ident)|+)?) => {
                modifiers!($mod) $(| modifiers!($($mods)|+) )?
            };
        }

        // Generates modifier values for ANSI sequences.
        macro_rules! modval {
            (shift) => {
                // 1
                "2"
            };
            (alt) => {
                // 2
                "3"
            };
            (alt | shift) => {
                // 1 + 2
                "4"
            };
            (ctrl) => {
                // 4
                "5"
            };
            (ctrl | shift) => {
                // 1 + 4
                "6"
            };
            (alt | ctrl) => {
                // 2 + 4
                "7"
            };
            (alt | ctrl | shift) => {
                // 1 + 2 + 4
                "8"
            };
        }

        // Generates ANSI sequences to move the cursor by one position.
        macro_rules! term_sequence {
            // Generate every modifier combination (except meta)
            ([all], $evt:ident, $no_mod:literal, $pre:literal, $post:literal) => {
                {
                    term_sequence!([], $evt, $no_mod);
                    term_sequence!([shift, alt, ctrl], $evt, $pre, $post);
                    term_sequence!([alt | shift, ctrl | shift, alt | ctrl], $evt, $pre, $post);
                    term_sequence!([alt | ctrl | shift], $evt, $pre, $post);
                    return None;
                }
            };
            // No modifiers
            ([], $evt:ident, $no_mod:literal) => {
                if $evt.modifiers.is_empty() {
                    return Some($no_mod);
                }
            };
            // A single modifier combination
            ([$($mod:ident)|+], $evt:ident, $pre:literal, $post:literal) => {
                if $evt.modifiers == modifiers!($($mod)|+) {
                    return Some(concat!($pre, modval!($($mod)|+), $post));
                }
            };
            // Break down multiple modifiers into a series of single combination branches
            ([$($($mod:ident)|+),+], $evt:ident, $pre:literal, $post:literal) => {
                $(
                    term_sequence!([$($mod)|+], $evt, $pre, $post);
                )+
            };
        }

        match key.key.logical_key {
            Key::Character(ref c) => {
                if key.modifiers == Modifiers::CONTROL {
                    // Convert the character into its index (into a control character).
                    // In essence, this turns `ctrl+h` into `^h`
                    let str = match c.as_str() {
                        "@" => "\x00",
                        "a" => "\x01",
                        "b" => "\x02",
                        "c" => "\x03",
                        "d" => "\x04",
                        "e" => "\x05",
                        "f" => "\x06",
                        "g" => "\x07",
                        "h" => "\x08",
                        "i" => "\x09",
                        "j" => "\x0a",
                        "k" => "\x0b",
                        "l" => "\x0c",
                        "m" => "\x0d",
                        "n" => "\x0e",
                        "o" => "\x0f",
                        "p" => "\x10",
                        "q" => "\x11",
                        "r" => "\x12",
                        "s" => "\x13",
                        "t" => "\x14",
                        "u" => "\x15",
                        "v" => "\x16",
                        "w" => "\x17",
                        "x" => "\x18",
                        "y" => "\x19",
                        "z" => "\x1a",
                        "[" => "\x1b",
                        "\\" => "\x1c",
                        "]" => "\x1d",
                        "^" => "\x1e",
                        "_" => "\x1f",
                        _ => return None,
                    };

                    Some(str)
                } else {
                    None
                }
            }
            Key::Named(NamedKey::Backspace) => {
                Some(if key.modifiers.control() {
                    "\x08" // backspace
                } else if key.modifiers.alt() {
                    "\x1b\x7f"
                } else {
                    "\x7f"
                })
            }

            Key::Named(NamedKey::Tab) => Some("\x09"),
            Key::Named(NamedKey::Enter) => Some("\r"),
            Key::Named(NamedKey::Escape) => Some("\x1b"),

            // The following either expands to `\x1b[X` or `\x1b[1;NX` where N is a modifier value
            Key::Named(NamedKey::ArrowUp) => {
                term_sequence!([all], key, "\x1b[A", "\x1b[1;", "A")
            }
            Key::Named(NamedKey::ArrowDown) => {
                term_sequence!([all], key, "\x1b[B", "\x1b[1;", "B")
            }
            Key::Named(NamedKey::ArrowRight) => {
                term_sequence!([all], key, "\x1b[C", "\x1b[1;", "C")
            }
            Key::Named(NamedKey::ArrowLeft) => {
                term_sequence!([all], key, "\x1b[D", "\x1b[1;", "D")
            }
            Key::Named(NamedKey::Home) => {
                term_sequence!([all], key, "\x1bOH", "\x1b[1;", "H")
            }
            Key::Named(NamedKey::End) => {
                term_sequence!([all], key, "\x1bOF", "\x1b[1;", "F")
            }
            Key::Named(NamedKey::Insert) => {
                term_sequence!([all], key, "\x1b[2~", "\x1b[2;", "~")
            }
            Key::Named(NamedKey::Delete) => {
                term_sequence!([all], key, "\x1b[3~", "\x1b[3;", "~")
            }
            Key::Named(NamedKey::PageUp) => {
                term_sequence!([all], key, "\x1b[5~", "\x1b[5;", "~")
            }
            Key::Named(NamedKey::PageDown) => {
                term_sequence!([all], key, "\x1b[6~", "\x1b[6;", "~")
            }
            _ => None,
        }
    }

    pub fn wheel_scroll(&self, delta: f64) {
        let config = self.common.config.get_untracked();
        let step = config.terminal_line_height() as f64;
        let raw = self.raw.get_untracked();
        let mut raw = raw.write();
        raw.scroll_delta -= delta;
        let delta = (raw.scroll_delta / step) as i32;
        raw.scroll_delta -= delta as f64 * step;
        if delta != 0 {
            let scroll = alacritty_terminal::grid::Scroll::Delta(delta);
            raw.term.scroll_display(scroll);
        }
    }

    fn toggle_visual(&self, visual_mode: VisualMode) {
        let config = self.common.config.get_untracked();
        if !config.core.modal {
            return;
        }

        match self.mode.get_untracked() {
            Mode::Normal => {
                self.mode.set(Mode::Visual(visual_mode));
                self.visual_mode.set(visual_mode);
            }
            Mode::Visual(_) => {
                if self.visual_mode.get_untracked() == visual_mode {
                    self.mode.set(Mode::Normal);
                } else {
                    self.visual_mode.set(visual_mode);
                }
            }
            _ => (),
        }

        let raw = self.raw.get_untracked();
        let mut raw = raw.write();
        let term = &mut raw.term;
        if !term.mode().contains(TermMode::VI) {
            term.toggle_vi_mode();
        }
        let ty = match visual_mode {
            VisualMode::Normal => SelectionType::Simple,
            VisualMode::Linewise => SelectionType::Lines,
            VisualMode::Blockwise => SelectionType::Block,
        };
        let point = term.renderable_content().cursor.point;
        self.toggle_selection(
            term,
            ty,
            point,
            alacritty_terminal::index::Side::Left,
        );
        if let Some(selection) = term.selection.as_mut() {
            selection.include_all();
        }
    }

    pub fn toggle_selection(
        &self,
        term: &mut Term<EventProxy>,
        ty: SelectionType,
        point: alacritty_terminal::index::Point,
        side: alacritty_terminal::index::Side,
    ) {
        match &mut term.selection {
            Some(selection) if selection.ty == ty && !selection.is_empty() => {
                term.selection = None;
            }
            Some(selection) if !selection.is_empty() => {
                selection.ty = ty;
            }
            _ => self.start_selection(term, ty, point, side),
        }
    }

    fn start_selection(
        &self,
        term: &mut Term<EventProxy>,
        ty: SelectionType,
        point: alacritty_terminal::index::Point,
        side: alacritty_terminal::index::Side,
    ) {
        term.selection = Some(Selection::new(ty, point, side));
    }

    pub fn new_process(&self, run_debug: Option<RunDebugProcess>) {
        let (width, height) = {
            let raw = self.raw.get_untracked();
            let raw = raw.read();
            let width = raw.term.columns();
            let height = raw.term.screen_lines();
            (width, height)
        };

        let raw = Self::new_raw_terminal(
            &self.workspace,
            self.term_id,
            run_debug.as_ref(),
            None,
            self.common.clone(),
            self.launch_error,
            None,
        );

        self.raw.set(raw);
        self.run_debug.set(run_debug);
        self.status.set(TerminalStatus::Running);

        let term_size = TermSize::new(width, height);
        self.raw.get_untracked().write().term.resize(term_size);
        self.common
            .proxy
            .terminal_resize(self.term_id, width, height);
    }

    pub fn stop(&self) {
        if let Some(dap_id) = self.run_debug.with_untracked(|x| {
            if let Some(process) = x {
                if !process.is_prelaunch && process.mode == RunDebugMode::Debug {
                    return Some(process.config.dap_id);
                }
            }
            None
        }) {
            self.common.proxy.dap_stop(dap_id);
        }
        self.common.proxy.terminal_close(self.term_id);
    }

    /// Whether closing this terminal would interrupt something: a command reported by
    /// shell integration (OSC 133) or a run/debug process this app launched.
    pub fn needs_close_confirmation(&self) -> bool {
        self.command_running.get_untracked()
            || (self.status.get_untracked().needs_close_confirmation()
                && self
                    .run_debug
                    .with_untracked(|run_debug| run_debug.is_some()))
    }

    pub fn set_command_line(&self, command: String) {
        self.last_command.set(Some(command));
    }

    pub fn set_command_running(&self, running: bool) {
        self.command_running.set(running);
        if self.title_from_shell.get_untracked() {
            return;
        }
        if running {
            if let Some(title) = self
                .last_command
                .get_untracked()
                .as_deref()
                .and_then(command_title)
            {
                self.title.set(title);
            }
        } else if let Some(cwd) = self.current_dir.get_untracked() {
            self.title.set(title_for_cwd(&cwd));
        }
    }

    pub fn set_cwd(&self, cwd: PathBuf) {
        if !self.title_from_shell.get_untracked() {
            self.title.set(title_for_cwd(&cwd));
        }
        self.current_dir.set(Some(cwd));
    }

    pub fn add_prompt_mark(&self, offset: i64) {
        self.prompt_marks.update(|marks| {
            if marks.last() == Some(&offset) {
                return;
            }
            marks.push(offset);
            if marks.len() > PROMPT_MARK_LIMIT {
                marks.remove(0);
            }
        });
        if self.command_running.get_untracked() {
            self.set_command_running(false);
        }
    }

    /// Scroll to the nearest prompt mark above or below the viewport.
    pub fn jump_to_prompt(&self, direction: SearchDirection) -> bool {
        let raw = self.raw.get_untracked();
        let mut raw = raw.write();
        let term = &mut raw.term;
        let top = term.topmost_line().0;
        let viewport_top = -(term.grid().display_offset() as i32);
        let Some(target) = prompt_target(
            &self.prompt_marks.get_untracked(),
            top,
            viewport_top,
            direction,
        ) else {
            return false;
        };
        term.scroll_to_point(Point::new(Line(target), Column(0)));
        self.common.view_id.get_untracked().request_paint();
        true
    }

    /// Find `query` from the last match in `direction` and scroll to it. A new query
    /// starts at the top going forward, or at the bottom going backward.
    pub fn search(&self, query: &str, direction: SearchDirection) -> bool {
        if query.is_empty() {
            return false;
        }
        let Ok(mut regex) = RegexSearch::new(&regex::escape(query)) else {
            return false;
        };
        let raw = self.raw.get_untracked();
        let mut raw = raw.write();
        let term = &mut raw.term;
        let start = search_start(
            self.search_anchor.get_untracked().as_ref(),
            query,
            direction,
            term.topmost_line(),
            term.bottommost_line(),
            term.last_column(),
        );
        let Some(found) = term.search_next(
            &mut regex,
            start,
            match direction {
                SearchDirection::Forward => Direction::Right,
                SearchDirection::Backward => Direction::Left,
            },
            match direction {
                SearchDirection::Forward => Side::Left,
                SearchDirection::Backward => Side::Right,
            },
            None,
        ) else {
            self.search_anchor.set(None);
            return false;
        };
        self.search_anchor.set(Some((
            query.to_string(),
            *found.start(),
            *found.end(),
        )));
        term.scroll_to_point(*found.start());
        let mut selection = Selection::new(SelectionType::Simple, *found.start(), Side::Left);
        selection.update(*found.end(), Side::Right);
        selection.include_all();
        term.selection = Some(selection);
        true
    }
}

/// The next search origin. Reversing starts just before the previous match instead of
/// just after it, and either direction wraps to the opposite end of scrollback.
fn search_start(
    anchor: Option<&(String, Point, Point)>,
    query: &str,
    direction: SearchDirection,
    topmost: Line,
    bottommost: Line,
    last_column: Column,
) -> Point {
    match (anchor, direction) {
        (Some((cached, _, end)), SearchDirection::Forward) if cached == query => {
            let mut point = *end;
            if point.column.0 < last_column.0 {
                point.column.0 += 1;
            } else if point.line.0 < bottommost.0 {
                point.column = Column(0);
                point.line.0 += 1;
            } else {
                point = Point::new(topmost, Column(0));
            }
            point
        }
        (Some((cached, start, _)), SearchDirection::Backward) if cached == query => {
            let mut point = *start;
            if point.column.0 > 0 {
                point.column.0 -= 1;
            } else if point.line.0 > topmost.0 {
                point.line.0 -= 1;
                point.column = last_column;
            } else {
                point = Point::new(bottommost, last_column);
            }
            point
        }
        (_, SearchDirection::Forward) => Point::new(topmost, Column(0)),
        (_, SearchDirection::Backward) => Point::new(bottommost, last_column),
    }
}

fn terminal_workdir(workspace: &LapceWorkspace) -> Option<PathBuf> {
    workspace.path.clone().or_else(|| {
        std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(PathBuf::from)
    })
}

fn command_title(command: &str) -> Option<String> {
    command
        .split_whitespace()
        .find(|word| !word.contains('=') && !word.starts_with('-'))
        .map(|word| word.to_string())
        .filter(|word| !word.is_empty())
}

fn title_for_cwd(cwd: &PathBuf) -> String {
    cwd.file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| cwd.display().to_string())
}

fn prompt_target(
    marks: &[i64],
    top: i32,
    viewport_top: i32,
    direction: SearchDirection,
) -> Option<i32> {
    let lines = || marks.iter().map(move |offset| top + *offset as i32);
    match direction {
        SearchDirection::Backward => {
            lines().filter(|line| *line < viewport_top).max()
        }
        SearchDirection::Forward => {
            lines().filter(|line| *line > viewport_top).min()
        }
    }
}

/// Wrap clipboard text for a PTY that enabled bracketed paste, removing embedded ESC
/// bytes so the text cannot terminate the paste. A PTY without the mode receives the
/// clipboard unchanged.
fn paste_payload(text: &str, bracketed: bool) -> String {
    if bracketed {
        format!("\x1b[200~{}\x1b[201~", text.replace('\x1b', ""))
    } else {
        text.to_string()
    }
}

/// [`RunDebugConfig`] with expanded out program/arguments/etc. Used for creating the terminal.
#[derive(Debug, Clone)]
pub struct ExpandedRunDebug {
    pub work_dir: Option<Url>,
    pub env: Option<HashMap<String, String>>,
    pub program: String,
    pub args: Option<Vec<String>>,
}
impl ExpandedRunDebug {
    pub fn expand(
        workspace: &LapceWorkspace,
        run_debug: &RunDebugConfig,
        is_prelaunch: bool,
    ) -> anyhow::Result<Self> {
        // Get the current working directory variable, which can container ${workspace}
        let work_dir = Self::expand_work_dir(workspace, run_debug);

        let prelaunch = is_prelaunch
            .then_some(run_debug.prelaunch.as_ref())
            .flatten();

        let env = run_debug.env.clone();

        // TODO: replace some variables in the args
        let (program, mut args) =
            if let Some(debug_command) = run_debug.debug_command.as_ref() {
                let mut args = debug_command.to_owned();
                let command = args.first().cloned().unwrap_or_default();
                if !args.is_empty() {
                    args.remove(0);
                }

                let args = if !args.is_empty() { Some(args) } else { None };
                (command, args)
            } else if let Some(prelaunch) = prelaunch {
                (prelaunch.program.clone(), prelaunch.args.clone())
            } else {
                (run_debug.program.clone(), run_debug.args.clone())
            };
        let mut program = if program == "${lapce}" {
            std::env::current_exe()
                .map_err(|e| {
                    anyhow!(
                        "Failed to get current exe for ${{lapce}} run and debug: {e}"
                    )
                })?
                .to_str()
                .ok_or_else(|| anyhow!("Failed to convert ${{lapce}} path to str"))?
                .to_string()
        } else {
            program
        };

        if program.contains("${workspace}") {
            if let Some(workspace) = workspace.path.as_ref().and_then(|x| x.to_str())
            {
                program = program.replace("${workspace}", workspace);
            }
        }

        if let Some(args) = &mut args {
            for arg in args {
                // Replace all mentions of ${workspace} with the current workspace path
                if arg.contains("${workspace}") {
                    if let Some(workspace) =
                        workspace.path.as_ref().and_then(|x| x.to_str())
                    {
                        *arg = arg.replace("${workspace}", workspace);
                    }
                }
            }
        }

        Ok(ExpandedRunDebug {
            work_dir,
            env,
            program,
            args,
        })
    }

    fn expand_work_dir(
        workspace: &LapceWorkspace,
        run_debug: &RunDebugConfig,
    ) -> Option<Url> {
        let path = run_debug.cwd.as_ref()?;

        if path.contains("${workspace}") {
            if let Some(workspace) = workspace.path.as_ref().and_then(|x| x.to_str())
            {
                let path = path.replace("${workspace}", workspace);
                if let Ok(as_url) = Url::from_file_path(PathBuf::from(path)) {
                    return Some(as_url);
                }
            }
        }

        Url::from_file_path(PathBuf::from(path)).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_pill_labels_and_exit_codes() {
        assert_eq!(TerminalStatus::Idle.label(), "");
        assert_eq!(TerminalStatus::Running.label(), "running");
        assert_eq!(TerminalStatus::Waiting.label(), "waiting");
        assert_eq!(TerminalStatus::Done.label(), "done");
        assert_eq!(TerminalStatus::Exited.label(), "exited");
        assert_eq!(TerminalStatus::from_exit_code(Some(0)), TerminalStatus::Done);
        assert_eq!(TerminalStatus::from_exit_code(Some(1)), TerminalStatus::Exited);
        assert_eq!(TerminalStatus::from_exit_code(None), TerminalStatus::Exited);
        assert!(TerminalStatus::Running.needs_close_confirmation());
        assert!(TerminalStatus::Waiting.needs_close_confirmation());
        assert!(!TerminalStatus::Idle.needs_close_confirmation());
        assert!(!TerminalStatus::Done.needs_close_confirmation());
        assert!(!TerminalStatus::Exited.needs_close_confirmation());
    }

    #[test]
    fn terminal_workdir_prefers_the_workspace_path() {
        let workspace = LapceWorkspace {
            path: Some(PathBuf::from("C:/src")),
            ..Default::default()
        };
        assert_eq!(
            terminal_workdir(&workspace),
            Some(PathBuf::from("C:/src"))
        );
    }

    #[test]
    fn command_title_uses_the_program_name() {
        assert_eq!(command_title("cargo test"), Some("cargo".to_string()));
        assert_eq!(
            command_title("RUST_LOG=debug claude --resume"),
            Some("claude".to_string())
        );
        assert_eq!(command_title("   "), None);
    }

    #[test]
    fn cwd_sets_a_fallback_tab_title() {
        let path = std::env::temp_dir().join("cubiculumcode title");
        assert_eq!(title_for_cwd(&path), "cubiculumcode title");
    }

    #[test]
    fn prompt_target_picks_nearest_mark() {
        let marks = [0, 3, 9];
        assert_eq!(
            prompt_target(&marks, -10, -5, SearchDirection::Backward),
            Some(-7)
        );
        assert_eq!(
            prompt_target(&marks, -10, -5, SearchDirection::Forward),
            Some(-1)
        );
        assert_eq!(prompt_target(&marks, -10, 0, SearchDirection::Forward), None);
        assert_eq!(prompt_target(&[], 0, 0, SearchDirection::Backward), None);
    }

    #[test]
    fn terminal_search_moves_forward_and_backward() {
        let anchor = (
            "needle".to_string(),
            Point::new(Line(4), Column(2)),
            Point::new(Line(4), Column(7)),
        );
        let forward = search_start(
            Some(&anchor),
            "needle",
            SearchDirection::Forward,
            Line(0),
            Line(9),
            Column(80),
        );
        assert_eq!((forward.line.0, forward.column.0), (4, 8));

        let backward = search_start(
            Some(&anchor),
            "needle",
            SearchDirection::Backward,
            Line(0),
            Line(9),
            Column(80),
        );
        assert_eq!((backward.line.0, backward.column.0), (4, 1));

        let at_end = (
            "needle".to_string(),
            Point::new(Line(9), Column(78)),
            Point::new(Line(9), Column(80)),
        );
        let wrapped = search_start(
            Some(&at_end),
            "needle",
            SearchDirection::Forward,
            Line(0),
            Line(9),
            Column(80),
        );
        assert_eq!((wrapped.line.0, wrapped.column.0), (0, 0));

        let at_top = (
            "needle".to_string(),
            Point::new(Line(0), Column(0)),
            Point::new(Line(0), Column(3)),
        );
        let wrapped = search_start(
            Some(&at_top),
            "needle",
            SearchDirection::Backward,
            Line(0),
            Line(9),
            Column(80),
        );
        assert_eq!((wrapped.line.0, wrapped.column.0), (9, 80));
    }

    #[test]
    fn bracketed_paste_wraps_and_removes_embedded_escapes() {
        assert_eq!(paste_payload("plain\nlines", false), "plain\nlines");
        assert_eq!(
            paste_payload("safe\x1b[31mtext", true),
            "\x1b[200~safe[31mtext\x1b[201~"
        );
    }
}
