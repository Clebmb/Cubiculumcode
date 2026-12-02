use std::{collections::HashMap, path::PathBuf, rc::Rc, sync::Arc};

use floem::{
    ext_event::create_ext_action,
    reactive::{Memo, RwSignal, Scope, SignalGet, SignalUpdate, SignalWith},
};
use lapce_core::mode::Mode;
use lapce_rpc::{
    dap_types::{
        self, DapId, RunDebugConfig, StackFrame, Stopped, ThreadId, Variable,
    },
    proxy::ProxyResponse,
    terminal::{TermId, TerminalProfile},
};

use url::Url;
use indexmap::IndexMap;

use super::{
    data::{SearchDirection, TerminalData, TerminalStatus},
    tab::{SplitAxis, TerminalTabData},
};
use crate::{
    alert::AlertButton,
    command::InternalCommand,
    debug::{
        DapData, DapVariable, RunDebugConfigs, RunDebugData, RunDebugMode,
        RunDebugProcess, ScopeOrVar,
    },
    id::TerminalTabId,
    keypress::{EventRef, KeyPressData, KeyPressFocus, KeyPressHandle},
    main_split::MainSplitData,
    panel::kind::PanelKind,
    project::WorkspaceId,
    window_tab::{CommonData, Focus},
    workspace::{
        LapceWorkspace, TerminalPaneSnapshot, TerminalSplitSnapshot,
        TerminalTabSnapshot,
    },
};

use crate::surface::{Dock, Surface, SurfaceId, SurfaceKind, TabStrip};

pub struct TerminalTabInfo {
    pub active: usize,
    pub tabs: im::Vector<(RwSignal<usize>, TerminalTabData)>,
}

/// Where a tab dropped on a tab bar lands.
///
/// `from` and `hovered` index the panel's tab list, which is what a group bar renders, and
/// `after` says which half of the hovered tab the pointer was on. The result is the final
/// index after remove-then-insert, which is what [`TerminalTabInfo::reorder`] takes; `None`
/// means the drop would not change anything. A drop on the near half of a direct neighbour
/// is a no-op, so a wiggle in place never reorders a strip.
pub fn reorder_target(
    len: usize,
    from: usize,
    hovered: usize,
    after: bool,
) -> Option<usize> {
    if len < 2 || from >= len || hovered >= len || from == hovered {
        return None;
    }
    let to = match (after, from < hovered) {
        // Removing the dragged tab first shifts everything after it left by one.
        (false, true) => hovered - 1,
        (false, false) => hovered,
        (true, true) => hovered,
        (true, false) => hovered + 1,
    };
    (to < len && to != from).then_some(to)
}

impl TerminalTabInfo {
    /// Project the terminal tabs into a surface strip, mirroring the editor side.
    ///
    /// The tabs stay authoritative; identity, order and focus come from the strip.
    pub fn surface_strip(&self) -> TabStrip {
        let surfaces = self.tabs.iter().map(|(_, tab)| {
            Surface::new(Self::surface_id(tab), SurfaceKind::Terminal, String::new())
        });
        TabStrip::from_ordered(Dock::Bottom, surfaces, self.active)
    }

    /// Surface identity for one terminal tab.
    ///
    /// Defined once so the tab list, the dock strips and the tab bar can never disagree
    /// about which tab a surface id means.
    pub fn surface_id(tab: &TerminalTabData) -> SurfaceId {
        SurfaceId::from_parts(SurfaceKind::Terminal, tab.terminal_tab_id.to_raw())
    }

    /// Move the tab at `from` to `to`.
    ///
    /// This is the panel's tab list, which every group bar renders (a group is the list
    /// filtered by dock), so a reorder is a list move and nothing is rebuilt. Focus follows
    /// the tab's identity rather than its index, exactly like `TabStrip::reorder`.
    pub fn reorder(&mut self, from: usize, to: usize) -> bool {
        if from >= self.tabs.len() || to >= self.tabs.len() || from == to {
            return false;
        }
        let active = self
            .tabs
            .get(self.active)
            .map(|(_, tab)| tab.terminal_tab_id);
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        self.active = active
            .and_then(|id| {
                self.tabs
                    .iter()
                    .position(|(_, tab)| tab.terminal_tab_id == id)
            })
            .unwrap_or(0);
        true
    }

    /// The surface ids of the open tabs, in tab order.
    pub fn surface_ids(&self) -> Vec<SurfaceId> {
        self.tabs
            .iter()
            .map(|(_, tab)| Self::surface_id(tab))
            .collect()
    }

    /// The terminal group one dock shows.
    ///
    /// `dock_strip` comes from `DockSet`, which knows which dock holds a terminal surface
    /// and in what order; these tabs decide which surfaces still exist. That is step 1 of
    /// `docs/terminal-groups.md`: a dock can render its own group, and a tab that moved
    /// between docks keeps its id, so nothing is rebuilt and no PTY is touched.
    pub fn strip_in_dock(&self, dock_strip: &TabStrip) -> TabStrip {
        let open = self.surface_ids();
        dock_strip.filtered(|id| open.contains(&id))
    }
}

/// The terminal panels of one window, one per workspace.
///
/// A workspace's terminals live in its own panel, so switching workspace only changes
/// which panel is visible. The panels and their views stay mounted: `terminal_view`
/// closes the PTY when its view is dropped, so a switch must never rebuild them
/// (`docs/layout.md`).
///
/// The window's own panel is the fallback for a window with no workspace model (a
/// path-less or remote window); it is never shown while a workspace is active.
#[derive(Clone)]
pub struct TerminalPanels {
    window: TerminalPanelData,
    by_workspace: IndexMap<WorkspaceId, TerminalPanelData>,
}

impl TerminalPanels {
    pub fn new(window: TerminalPanelData) -> Self {
        Self {
            window,
            by_workspace: IndexMap::new(),
        }
    }

    pub fn window(&self) -> &TerminalPanelData {
        &self.window
    }

    pub fn get(&self, workspace: WorkspaceId) -> Option<&TerminalPanelData> {
        self.by_workspace.get(&workspace)
    }

    /// Drop a workspace's panel and its terminals. Explicit close is the only caller;
    /// switching must never remove a panel, or the terminal view would be rebuilt.
    pub fn remove(&mut self, workspace: WorkspaceId) -> Option<TerminalPanelData> {
        self.by_workspace.shift_remove(&workspace)
    }

    /// Panels in creation order, so the view list is stable across renders.
    pub fn iter(&self) -> impl Iterator<Item = (WorkspaceId, &TerminalPanelData)> {
        self.by_workspace.iter().map(|(id, panel)| (*id, panel))
    }

    /// The workspace that owns `term_id`, used to mark activity in the rail.
    pub fn workspace_for_term(&self, term_id: &TermId) -> Option<WorkspaceId> {
        self.by_workspace
            .iter()
            .find(|(_, panel)| panel.get_terminal(term_id).is_some())
            .map(|(id, _)| *id)
    }

    pub fn set_cwd(&self, term_id: &TermId, cwd: PathBuf) {
        if let Some(workspace) = self.workspace_for_term(term_id) {
            if let Some(panel) = self.get(workspace) {
                panel.set_cwd(term_id, cwd);
            }
        } else {
            self.window.set_cwd(term_id, cwd);
        }
    }

    pub fn set_command_running(&self, term_id: &TermId, running: bool) {
        if let Some(workspace) = self.workspace_for_term(term_id) {
            if let Some(panel) = self.get(workspace) {
                panel.set_command_running(term_id, running);
            }
        } else {
            self.window.set_command_running(term_id, running);
        }
    }

    pub fn set_command_line(&self, term_id: &TermId, command: String) {
        if let Some(workspace) = self.workspace_for_term(term_id) {
            if let Some(panel) = self.get(workspace) {
                panel.set_command_line(term_id, command);
            }
        } else {
            self.window.set_command_line(term_id, command);
        }
    }

    pub fn set_prompt_mark(&self, term_id: &TermId, offset: i64) {
        if let Some(workspace) = self.workspace_for_term(term_id) {
            if let Some(panel) = self.get(workspace) {
                panel.set_prompt_mark(term_id, offset);
            }
        } else {
            self.window.set_prompt_mark(term_id, offset);
        }
    }

    /// The panel for `workspace`, created on first activation.
    ///
    /// Creation is lazy so a launch with several restored workspaces starts one shell
    /// (the active workspace's), not one per workspace.
    pub fn ensure(
        &mut self,
        workspace: WorkspaceId,
        make: impl FnOnce() -> TerminalPanelData,
    ) -> &TerminalPanelData {
        self.by_workspace.entry(workspace).or_insert_with(make)
    }
}

#[derive(Clone)]
pub struct TerminalPanelData {
    pub cx: Scope,
    pub workspace: Arc<LapceWorkspace>,
    pub tab_info: RwSignal<TerminalTabInfo>,
    pub debug: RunDebugData,
    pub breakline: Memo<Option<(usize, PathBuf)>>,
    pub common: Rc<CommonData>,
    pub main_split: MainSplitData,
}

impl TerminalPanelData {
    pub fn new(
        workspace: Arc<LapceWorkspace>,
        common: Rc<CommonData>,
        main_split: MainSplitData,
    ) -> Self {
        let cx = common.scope;

        let tabs = im::Vector::new();
        let tab_info = TerminalTabInfo { active: 0, tabs };
        let tab_info = cx.create_rw_signal(tab_info);

        let debug = RunDebugData::new(cx, common.breakpoints);

        let breakline = {
            let active_term = debug.active_term;
            let daps = debug.daps;
            cx.create_memo(move |_| {
                let active_term = active_term.get();
                let active_term = match active_term {
                    Some(active_term) => active_term,
                    None => return None,
                };

                let term = tab_info.with_untracked(|info| {
                    for (_, tab) in &info.tabs {
                        let terminal = tab.terminals.with_untracked(|terminals| {
                            terminals
                                .iter()
                                .find(|(_, t)| t.term_id == active_term)
                                .cloned()
                        });
                        if let Some(terminal) = terminal {
                            return Some(terminal.1);
                        }
                    }
                    None
                });
                let term = match term {
                    Some(term) => term,
                    None => return None,
                };
                let stopped = term
                    .run_debug
                    .with(|run_debug| run_debug.as_ref().map(|r| r.stopped))
                    .unwrap_or(true);
                if stopped {
                    return None;
                }

                let daps = daps.get();
                let dap = daps.values().find(|d| d.term_id == active_term);
                dap.and_then(|dap| dap.breakline.get())
            })
        };

        Self {
            cx,
            workspace,
            tab_info,
            debug,
            breakline,
            common,
            main_split,
        }
    }

    pub fn active_tab(&self, tracked: bool) -> Option<TerminalTabData> {
        if tracked {
            self.tab_info.with(|info| {
                info.tabs
                    .get(info.active)
                    .or_else(|| info.tabs.last())
                    .cloned()
                    .map(|(_, tab)| tab)
            })
        } else {
            self.tab_info.with_untracked(|info| {
                info.tabs
                    .get(info.active)
                    .or_else(|| info.tabs.last())
                    .cloned()
                    .map(|(_, tab)| tab)
            })
        }
    }

    pub fn key_down<'a>(
        &self,
        event: impl Into<EventRef<'a>> + Copy,
        keypress: &KeyPressData,
    ) -> Option<KeyPressHandle> {
        if self.tab_info.with_untracked(|info| info.tabs.is_empty()) {
            self.new_tab(None);
        }

        let tab = self.active_tab(false);
        let terminal = tab.and_then(|tab| tab.active_terminal(false));
        if let Some(terminal) = terminal {
            let handle = keypress.key_down(event, &terminal);
            let mode = terminal.get_mode();

            // A key bound to an app-level terminal command (such as search) must reach the
            // window tab's command dispatch, not be sent to the shell as a control byte.
            let bound_to_terminal_command = match &handle.keymatch {
                crate::keypress::keymap::KeymapMatch::Full(command) => {
                    is_terminal_command(command)
                }
                crate::keypress::keymap::KeymapMatch::Multiple(commands) => {
                    commands.iter().any(|command| is_terminal_command(command))
                }
                _ => false,
            };
            if !handle.handled && mode == Mode::Terminal && !bound_to_terminal_command {
                if let EventRef::Keyboard(key_event) = event.into() {
                    if terminal.send_keypress(key_event) {
                        return Some(KeyPressHandle {
                            handled: true,
                            keymatch: handle.keymatch,
                            keypress: handle.keypress,
                        });
                    }
                }
            }
            Some(handle)
        } else {
            None
        }
    }

    /// Create a terminal tab and hand it back so callers can record its surface.
    pub fn new_tab(&self, profile: Option<TerminalProfile>) -> TerminalTabData {
        self.new_tab_run_debug(None, profile)
    }

    /// Make sure the panel has a terminal, creating one when it is empty.
    ///
    /// Returns the tab that is (now) active. Panels are created empty and get their
    /// first shell here, so a launch with several restored workspaces starts one
    /// shell (the active workspace's), not one per workspace.
    pub fn ensure_tab(&self, profile: Option<TerminalProfile>) -> TerminalTabData {
        if let Some(tab) = self.active_tab(false) {
            return tab;
        }
        self.new_tab(profile)
    }

    /// Create the first terminal with plain text already in its grid.
    ///
    /// The text is fed before `NewTerminal` reaches the proxy, so the shell starts
    /// below it rather than overwriting it. The only caller is first-run onboarding.
    pub fn ensure_tab_with_text(
        &self,
        profile: Option<TerminalProfile>,
        text: &str,
    ) -> TerminalTabData {
        if let Some(tab) = self.active_tab(false) {
            return tab;
        }
        let terminal_tab = TerminalTabData::new_restored(
            self.terminal_workspace(),
            profile_with_active_cwd(profile, None),
            self.common.clone(),
            text,
        );
        self.insert_terminal_tab(terminal_tab)
    }

    /// Create a new terminal tab with the given run debug process.  
    /// Errors if expanding out the run debug process failed.
    pub fn new_tab_run_debug(
        &self,
        run_debug: Option<RunDebugProcess>,
        profile: Option<TerminalProfile>,
    ) -> TerminalTabData {
        let profile = if run_debug.is_none() {
            profile_with_active_cwd(
                profile,
                self.active_tab(false)
                    .and_then(|tab| tab.active_terminal(false))
                    .and_then(|terminal| terminal.current_dir.get_untracked()),
            )
        } else {
            profile
        };
        // Start in the active project's directory, not the window's original one.
        let workspace = self.terminal_workspace();
        let terminal_tab = TerminalTabData::new_run_debug(
            workspace,
            run_debug,
            profile,
            self.common.clone(),
        );

        self.insert_terminal_tab(terminal_tab)
    }

    fn terminal_workspace(&self) -> Arc<LapceWorkspace> {
        self.common
            .active_workspace
            .get_untracked()
            .unwrap_or_else(|| self.workspace.clone())
    }

    fn insert_terminal_tab(&self, terminal_tab: TerminalTabData) -> TerminalTabData {
        self.tab_info.update(|info| {
            info.tabs.insert(
                if info.tabs.is_empty() {
                    0
                } else {
                    (info.active + 1).min(info.tabs.len())
                },
                (terminal_tab.scope.create_rw_signal(0), terminal_tab.clone()),
            );
            let new_active = (info.active + 1).min(info.tabs.len() - 1);
            info.active = new_active;
        });
        terminal_tab
    }

    /// Shell tabs that can be recreated on launch, with the active tab index.
    ///
    /// Run/debug panes are skipped: their process is produced by a run configuration,
    /// not a shell. Every shell pane in a split is kept, with its active index.
    /// The stable ids of the terminal tabs currently open in this panel.
    ///
    /// The workspace dock strip is a projection of these ids; a closed tab must not
    /// leave a stale terminal surface behind when the strip is rendered.
    pub fn surface_ids(&self) -> Vec<SurfaceId> {
        self.tab_info.with_untracked(|info| info.surface_ids())
    }

    pub fn snapshot_tabs(&self) -> (Vec<TerminalTabSnapshot>, usize) {
        let (tagged, active) = self.snapshot_tabs_tagged();
        (
            tagged.into_iter().map(|(_, tab)| tab).collect(),
            active,
        )
    }

    /// The saved tabs, each tagged with the surface it belongs to.
    ///
    /// A tab whose panes are all run/debug panes is skipped below, so a record's position
    /// is not a tab's position. Anything that lines a record up with a live tab — the
    /// dock a tab is in, for instance — must use the tag rather than the index.
    pub fn snapshot_tabs_tagged(
        &self,
    ) -> (Vec<(SurfaceId, TerminalTabSnapshot)>, usize) {
        let restore_scrollback = self
            .common
            .config
            .get_untracked()
            .terminal
            .restore_scrollback;
        self.tab_info.with_untracked(|info| {
            let mut tabs = Vec::new();
            let mut active_tab = 0;
            for (tab_index, (_, tab)) in info.tabs.iter().enumerate() {
                let active_pane = tab.active.get_untracked();
                let (panes, active_pane) =
                    tab.terminals.with_untracked(|terminals| {
                        let mut panes = Vec::new();
                        let mut active = 0;
                        for (pane_index, (_, terminal)) in
                            terminals.iter().enumerate()
                        {
                            if terminal
                                .run_debug
                                .with_untracked(|run_debug| run_debug.is_some())
                            {
                                continue;
                            }
                            if pane_index == active_pane {
                                active = panes.len();
                            }
                            panes.push(TerminalPaneSnapshot {
                                profile: sanitize_profile(terminal.profile.clone()),
                                title: terminal.title.get_untracked(),
                                cwd: terminal.current_dir.get_untracked(),
                                title_from_shell: terminal
                                    .title_from_shell
                                    .get_untracked(),
                                scrollback: if restore_scrollback {
                                    terminal
                                        .raw
                                        .get_untracked()
                                        .read()
                                        .scrollback_text(200)
                                } else {
                                    String::new()
                                },
                            });
                        }
                        (panes, active)
                    });
                if panes.is_empty() {
                    continue;
                }
                if tab_index == info.active {
                    active_tab = tabs.len();
                }
                tabs.push((
                    TerminalTabInfo::surface_id(tab),
                    TerminalTabSnapshot {
                        panes,
                        active: active_pane,
                        split_axis: match tab.split_axis.get_untracked() {
                            SplitAxis::Row => TerminalSplitSnapshot::Row,
                            SplitAxis::Column => TerminalSplitSnapshot::Column,
                        },
                        // The panel does not know which dock or zone holds a tab; the caller
                        // reads both from the workspace's strips and fills them in.
                        dock: Dock::Bottom,
                        zone: None,
                    },
                ));
            }
            let active = active_tab.min(tabs.len().saturating_sub(1));
            (tabs, active)
        })
    }

    /// Recreate saved shell tabs, including every split pane.
    /// Recreate saved tabs, returning `(record index, surface)` for every tab created.
    ///
    /// A record with no panes creates nothing, so the returned index is what lets a caller
    /// attach per-record state (the dock) without assuming positions line up.
    pub fn restore_tabs(
        &self,
        snapshots: &[TerminalTabSnapshot],
        active: usize,
        fallback: Option<TerminalProfile>,
    ) -> Vec<(usize, SurfaceId)> {
        let mut created = Vec::new();
        if snapshots.is_empty() {
            return created;
        }
        let restore_scrollback = self
            .common
            .config
            .get_untracked()
            .terminal
            .restore_scrollback;
        let workspace = self.terminal_workspace();
        for (index, snapshot) in snapshots.iter().enumerate() {
            let Some(first) = snapshot.panes.first() else {
                continue;
            };
            let first_scrollback = if restore_scrollback {
                first.scrollback.as_str()
            } else {
                ""
            };
            let tab = TerminalTabData::new_restored(
                workspace.clone(),
                pane_profile(first, fallback.clone()),
                self.common.clone(),
                first_scrollback,
            );
            if let Some(terminal) = tab.active_terminal(false) {
                apply_pane(&terminal, first);
            }
            for pane in snapshot.panes.iter().skip(1) {
                let pane_scrollback = if restore_scrollback {
                    pane.scrollback.as_str()
                } else {
                    ""
                };
                let terminal = TerminalData::new_restored(
                    tab.scope,
                    workspace.clone(),
                    pane_profile(pane, fallback.clone()),
                    self.common.clone(),
                    pane_scrollback,
                );
                apply_pane(&terminal, pane);
                let signal = terminal.scope.create_rw_signal(0);
                tab.terminals.update(|terminals| {
                    terminals.push_back((signal, terminal));
                });
            }
            tab.split_axis.set(match snapshot.split_axis {
                TerminalSplitSnapshot::Row => SplitAxis::Row,
                TerminalSplitSnapshot::Column => SplitAxis::Column,
            });
            tab.active
                .set(snapshot.active.min(snapshot.panes.len().saturating_sub(1)));
            let surface = TerminalTabInfo::surface_id(&tab);
            self.insert_terminal_tab(tab);
            created.push((index, surface));
        }
        self.tab_info.update(|info| {
            info.active = active.min(info.tabs.len().saturating_sub(1));
        });
        created
    }


    pub fn next_tab(&self) {
        self.cycle_tab(true);
    }

    pub fn previous_tab(&self) {
        self.cycle_tab(false);
    }

    /// Cycle focus through the projected strip, so tab order has one definition.
    fn cycle_tab(&self, forward: bool) {
        self.tab_info.update(|info| {
            let Some(next) = info.surface_strip().neighbour(forward) else {
                return;
            };
            if let Some(index) = info.tabs.iter().position(|(_, tab)| {
                SurfaceId::from_parts(
                    SurfaceKind::Terminal,
                    tab.terminal_tab_id.to_raw(),
                ) == next
            }) {
                info.active = index;
            }
        });
        self.update_debug_active_term();
    }

    pub fn close_tab(&self, terminal_tab_id: Option<TerminalTabId>) {
        if self.tab_needs_close_confirmation(terminal_tab_id) {
            self.confirm_close_tab(terminal_tab_id);
            return;
        }
        self.force_close_tab(terminal_tab_id);
    }

    pub fn force_close_tab(&self, terminal_tab_id: Option<TerminalTabId>) {
        if let Some(close_tab) = self
            .tab_info
            .try_update(|info| {
                let mut close_tab = None;
                if let Some(terminal_tab_id) = terminal_tab_id {
                    if let Some(index) =
                        info.tabs.iter().enumerate().find_map(|(index, (_, t))| {
                            if t.terminal_tab_id == terminal_tab_id {
                                Some(index)
                            } else {
                                None
                            }
                        })
                    {
                        close_tab = Some(
                            info.tabs.remove(index).1.terminals.get_untracked(),
                        );
                    }
                } else {
                    let active = info.active.min(info.tabs.len().saturating_sub(1));
                    if !info.tabs.is_empty() {
                        info.tabs.remove(active);
                    }
                }
                let new_active = info.active.min(info.tabs.len().saturating_sub(1));
                info.active = new_active;
                close_tab
            })
            .flatten()
        {
            for (_, data) in close_tab {
                data.stop();
            }
        }
        self.update_debug_active_term();
    }

    fn confirm_close_tab(&self, terminal_tab_id: Option<TerminalTabId>) {
        let internal_command = self.common.internal_command;
        internal_command.send(InternalCommand::ShowAlert {
            title: "Close Terminal Tab".to_string(),
            msg: "A command is still running in this terminal tab. Closing it will end the command."
                .to_string(),
            buttons: vec![
                AlertButton {
                    text: "Close".to_string(),
                    action: Rc::new(move || {
                        internal_command.send(InternalCommand::HideAlert);
                        internal_command.send(InternalCommand::ForceCloseTerminalTab {
                            terminal_tab_id,
                        });
                    }),
                },
                AlertButton {
                    text: "Cancel".to_string(),
                    action: Rc::new(move || {
                        internal_command.send(InternalCommand::HideAlert);
                    }),
                },
            ],
        });
    }

    pub fn set_title(&self, term_id: &TermId, title: &str) {
        if let Some(t) = self.get_terminal(term_id) {
            // A shell that only reports its own executable path (Windows shells do) says
            // nothing useful, so it must not lock out the working-directory title.
            if is_shell_executable_title(title) {
                if t.current_dir.get_untracked().is_none() {
                    t.title.set(title.to_string());
                }
                return;
            }
            t.title.set(title.to_string());
            t.title_from_shell.set(true);
        }
    }

    pub fn set_cwd(&self, term_id: &TermId, cwd: PathBuf) {
        if let Some(t) = self.get_terminal(term_id) {
            t.set_cwd(cwd);
        }
    }

    pub fn set_command_running(&self, term_id: &TermId, running: bool) {
        if let Some(t) = self.get_terminal(term_id) {
            t.set_command_running(running);
        }
    }

    pub fn set_command_line(&self, term_id: &TermId, command: String) {
        if let Some(t) = self.get_terminal(term_id) {
            t.set_command_line(command);
        }
    }

    pub fn set_prompt_mark(&self, term_id: &TermId, offset: i64) {
        if let Some(t) = self.get_terminal(term_id) {
            t.add_prompt_mark(offset);
        }
    }

    pub fn jump_to_prompt(&self, direction: SearchDirection) -> bool {
        self.active_tab(false)
            .and_then(|tab| tab.active_terminal(false))
            .map(|terminal| terminal.jump_to_prompt(direction))
            .unwrap_or(false)
    }

    pub fn terminal_needs_close_confirmation(&self, term_id: &TermId) -> bool {
        self.get_terminal(term_id)
            .map(|terminal| terminal.needs_close_confirmation())
            .unwrap_or(false)
    }

    pub fn tab_needs_close_confirmation(
        &self,
        terminal_tab_id: Option<TerminalTabId>,
    ) -> bool {
        self.tab_info.with_untracked(|info| {
            let tab = match terminal_tab_id {
                Some(terminal_tab_id) => info
                    .tabs
                    .iter()
                    .find(|(_, tab)| tab.terminal_tab_id == terminal_tab_id),
                None => info
                    .tabs
                    .get(info.active.min(info.tabs.len().saturating_sub(1))),
            };
            tab.map(|(_, tab)| {
                tab.terminals.with_untracked(|terminals| {
                    terminals
                        .iter()
                        .any(|(_, terminal)| terminal.needs_close_confirmation())
                })
            })
            .unwrap_or(false)
        })
    }

    pub fn get_terminal(&self, term_id: &TermId) -> Option<TerminalData> {
        self.tab_info.with_untracked(|info| {
            for (_, tab) in &info.tabs {
                let terminal = tab.terminals.with_untracked(|terminals| {
                    terminals
                        .iter()
                        .find(|(_, t)| &t.term_id == term_id)
                        .cloned()
                });
                if let Some(terminal) = terminal {
                    return Some(terminal.1);
                }
            }
            None
        })
    }

    fn get_terminal_in_tab(
        &self,
        term_id: &TermId,
    ) -> Option<(usize, TerminalTabData, usize, TerminalData)> {
        self.tab_info.with_untracked(|info| {
            for (tab_index, (_, tab)) in info.tabs.iter().enumerate() {
                let result = tab.terminals.with_untracked(|terminals| {
                    terminals
                        .iter()
                        .enumerate()
                        .find(|(_, (_, t))| &t.term_id == term_id)
                        .map(|(i, (_, terminal))| (i, terminal.clone()))
                });
                if let Some((index, terminal)) = result {
                    return Some((tab_index, tab.clone(), index, terminal));
                }
            }
            None
        })
    }

    pub fn split(&self, term_id: TermId, axis: SplitAxis) {
        if let Some((_, tab, index, source)) = self.get_terminal_in_tab(&term_id) {
            let mut profile = self
                .common
                .config
                .get_untracked()
                .terminal
                .get_default_profile();
            if let Some(profile) = profile.as_mut() {
                if let Some(cwd) = source.current_dir.get_untracked() {
                    profile.workdir = Url::from_file_path(cwd).ok();
                }
            }
            let terminal_data = TerminalData::new(
                tab.scope,
                self.workspace.clone(),
                profile,
                self.common.clone(),
            );
            let i = terminal_data.scope.create_rw_signal(0);
            tab.terminals.update(|terminals| {
                terminals.insert(index + 1, (i, terminal_data));
            });
            tab.split_axis.set(axis);
            tab.active.set(index + 1);
            self.update_debug_active_term();
        }
    }

    pub fn split_next(&self, term_id: TermId) {
        if let Some((_, tab, index, _)) = self.get_terminal_in_tab(&term_id) {
            let max = tab.terminals.with_untracked(|t| t.len() - 1);
            let new_index = (index + 1).min(max);
            if new_index != index {
                tab.active.set(new_index);
                self.update_debug_active_term();
            }
        }
    }

    pub fn split_previous(&self, term_id: TermId) {
        if let Some((_, tab, index, _)) = self.get_terminal_in_tab(&term_id) {
            let new_index = index.saturating_sub(1);
            if new_index != index {
                tab.active.set(new_index);
                self.update_debug_active_term();
            }
        }
    }

    pub fn split_exchange(&self, term_id: TermId) {
        if let Some((_, tab, index, _)) = self.get_terminal_in_tab(&term_id) {
            let max = tab.terminals.with_untracked(|t| t.len() - 1);
            if index < max {
                tab.terminals.update(|terminals| {
                    terminals.swap(index, index + 1);
                });
                self.update_debug_active_term();
            }
        }
    }

    pub fn close_terminal(&self, term_id: &TermId) {
        if self.terminal_needs_close_confirmation(term_id) {
            self.confirm_close_terminal(term_id);
            return;
        }
        self.force_close_terminal(term_id);
    }

    pub fn force_close_terminal(&self, term_id: &TermId) {
        if let Some((_, tab, index, _)) = self.get_terminal_in_tab(term_id) {
            let active = tab.active.get_untracked();
            let len = tab
                .terminals
                .try_update(|terminals| {
                    terminals.remove(index);
                    terminals.len()
                })
                .unwrap();
            if len == 0 {
                self.close_tab(Some(tab.terminal_tab_id));
            } else {
                let new_active = active.min(len.saturating_sub(1));
                if new_active != active {
                    tab.active.set(new_active);
                    self.update_debug_active_term();
                }
            }
        }
    }

    fn confirm_close_terminal(&self, term_id: &TermId) {
        let term_id = *term_id;
        let internal_command = self.common.internal_command;
        internal_command.send(InternalCommand::ShowAlert {
            title: "Close Terminal".to_string(),
            msg: "A command is still running in this terminal. Closing it will end the command."
                .to_string(),
            buttons: vec![
                AlertButton {
                    text: "Close".to_string(),
                    action: Rc::new(move || {
                        internal_command.send(InternalCommand::HideAlert);
                        internal_command.send(InternalCommand::ForceCloseTerminal { term_id });
                    }),
                },
                AlertButton {
                    text: "Cancel".to_string(),
                    action: Rc::new(move || {
                        internal_command.send(InternalCommand::HideAlert);
                    }),
                },
            ],
        });
    }

    pub fn launch_failed(&self, term_id: &TermId, error: &str) {
        if let Some(terminal) = self.get_terminal(term_id) {
            terminal.launch_error.set(Some(error.to_string()));
        }
    }

    pub fn terminal_stopped(&self, term_id: &TermId, exit_code: Option<i32>) {
        if let Some(terminal) = self.get_terminal(term_id) {
            terminal.status.set(TerminalStatus::from_exit_code(exit_code));
            if terminal.run_debug.with_untracked(|r| r.is_some()) {
                let was_prelaunch = terminal
                    .run_debug
                    .try_update(|run_debug| {
                        if let Some(run_debug) = run_debug.as_mut() {
                            if run_debug.is_prelaunch
                                && run_debug.config.prelaunch.is_some()
                            {
                                run_debug.is_prelaunch = false;
                                if run_debug.mode == RunDebugMode::Debug {
                                    // set it to be stopped so that the dap can pick the same terminal session
                                    run_debug.stopped = true;
                                }
                                Some(true)
                            } else {
                                run_debug.stopped = true;
                                Some(false)
                            }
                        } else {
                            None
                        }
                    })
                    .unwrap();
                let exit_code = exit_code.unwrap_or(0);
                if was_prelaunch == Some(true) && exit_code == 0 {
                    let run_debug = terminal.run_debug.get_untracked();
                    if let Some(run_debug) = run_debug {
                        if run_debug.mode == RunDebugMode::Debug {
                            self.common.proxy.dap_start(
                                run_debug.config,
                                self.debug.source_breakpoints(),
                            )
                        } else {
                            terminal.new_process(Some(run_debug));
                        }
                    }
                }
            } else {
                self.close_terminal(term_id);
            }
        }
    }

    pub fn get_stopped_run_debug_terminal(
        &self,
        mode: &RunDebugMode,
        config: &RunDebugConfig,
    ) -> Option<TerminalData> {
        self.tab_info.with_untracked(|info| {
            for (_, tab) in &info.tabs {
                let terminal = tab.terminals.with_untracked(|terminals| {
                    for (_, terminal) in terminals {
                        if let Some(run_debug) =
                            terminal.run_debug.get_untracked().as_ref()
                        {
                            if run_debug.stopped && &run_debug.mode == mode {
                                match run_debug.mode {
                                    RunDebugMode::Run => {
                                        if run_debug.config.name == config.name {
                                            return Some(terminal.clone());
                                        }
                                    }
                                    RunDebugMode::Debug => {
                                        if run_debug.config.dap_id == config.dap_id {
                                            return Some(terminal.clone());
                                        }
                                    }
                                }
                            }
                        }
                    }
                    None
                });
                if let Some(terminal) = terminal {
                    return Some(terminal);
                }
            }
            None
        })
    }

    /// Return whether it is in debug mode.
    pub fn restart_run_debug(&self, term_id: TermId) -> Option<bool> {
        let (_, terminal_tab, index, terminal) =
            self.get_terminal_in_tab(&term_id)?;
        let mut run_debug = terminal.run_debug.get_untracked()?;
        if run_debug.config.config_source.from_palette() {
            if let Some(new_config) =
                self.get_run_config_by_name(&run_debug.config.name)
            {
                run_debug.config = new_config;
            }
        }
        let mut is_debug = false;
        let new_term_id = match run_debug.mode {
            RunDebugMode::Run => {
                self.common.proxy.terminal_close(term_id);
                let mut run_debug = run_debug;
                run_debug.stopped = false;
                run_debug.is_prelaunch = true;
                let new_terminal = TerminalData::new_run_debug(
                    terminal_tab.scope,
                    self.workspace.clone(),
                    Some(run_debug),
                    None,
                    self.common.clone(),
                );
                let new_term_id = new_terminal.term_id;
                terminal_tab.terminals.update(|terminals| {
                    terminals[index] =
                        (new_terminal.scope.create_rw_signal(0), new_terminal);
                });
                self.debug.active_term.set(Some(new_term_id));
                new_term_id
            }
            RunDebugMode::Debug => {
                is_debug = true;
                let dap_id =
                    terminal.run_debug.get_untracked().as_ref()?.config.dap_id;
                let daps = self.debug.daps.get_untracked();
                let dap = daps.get(&dap_id)?;
                self.common
                    .proxy
                    .dap_restart(dap.dap_id, self.debug.source_breakpoints());
                term_id
            }
        };

        self.focus_terminal(new_term_id);

        Some(is_debug)
    }

    fn get_run_config_by_name(&self, name: &str) -> Option<RunDebugConfig> {
        if let Some(workspace) = self.common.workspace.path.as_deref() {
            let run_toml = workspace.join(".lapce").join("run.toml");
            let (doc, new_doc) = self.main_split.get_doc(run_toml.clone(), None);
            if !new_doc {
                let content = doc.buffer.with_untracked(|b| b.to_string());
                match toml::from_str::<RunDebugConfigs>(&content) {
                    Ok(configs) => {
                        return configs.configs.into_iter().find(|x| x.name == name);
                    }
                    Err(err) => {
                        // todo show message window
                        tracing::error!("deser fail {:?}", err);
                    }
                }
            }
        }
        None
    }

    pub fn focus_terminal(&self, term_id: TermId) {
        if let Some((tab_index, terminal_tab, index, _terminal)) =
            self.get_terminal_in_tab(&term_id)
        {
            self.tab_info.update(|info| {
                info.active = tab_index;
            });
            terminal_tab.active.set(index);
            self.common.focus.set(Focus::Panel(PanelKind::Terminal));

            self.update_debug_active_term();
        }
    }

    pub fn update_debug_active_term(&self) {
        let tab = self.active_tab(false);
        let terminal = tab.and_then(|tab| tab.active_terminal(false));
        if let Some(terminal) = terminal {
            let term_id = terminal.term_id;
            let is_run_debug =
                terminal.run_debug.with_untracked(|run| run.is_some());
            let current_active = self.debug.active_term.get_untracked();
            if is_run_debug {
                if current_active != Some(term_id) {
                    self.debug.active_term.set(Some(term_id));
                }
            } else if let Some(active) = current_active {
                if self.get_terminal(&active).is_none() {
                    self.debug.active_term.set(None);
                }
            }
        } else {
            self.debug.active_term.set(None);
        }
    }

    pub fn stop_run_debug(&self, term_id: TermId) -> Option<()> {
        let terminal = self.get_terminal(&term_id)?;
        let run_debug = terminal.run_debug.get_untracked()?;

        match run_debug.mode {
            RunDebugMode::Run => {
                self.common.proxy.terminal_close(term_id);
            }
            RunDebugMode::Debug => {
                let dap_id = run_debug.config.dap_id;
                let daps = self.debug.daps.get_untracked();
                let dap = daps.get(&dap_id)?;
                self.common.proxy.dap_stop(dap.dap_id);
            }
        }

        self.focus_terminal(term_id);
        Some(())
    }

    pub fn run_debug_process(
        &self,
        tracked: bool,
    ) -> Vec<(TermId, RunDebugProcess)> {
        let mut processes = Vec::new();
        if tracked {
            self.tab_info.with(|info| {
                for (_, tab) in &info.tabs {
                    tab.terminals.with(|terminals| {
                        for (_, terminal) in terminals {
                            if let Some(run_debug) = terminal.run_debug.get() {
                                processes.push((terminal.term_id, run_debug));
                            }
                        }
                    })
                }
            });
        } else {
            self.tab_info.with_untracked(|info| {
                for (_, tab) in &info.tabs {
                    tab.terminals.with_untracked(|terminals| {
                        for (_, terminal) in terminals {
                            if let Some(run_debug) = terminal.run_debug.get() {
                                processes.push((terminal.term_id, run_debug));
                            }
                        }
                    })
                }
            });
        }
        processes.sort_by_key(|(_, process)| process.created);
        processes
    }

    pub fn set_process_id(&self, term_id: &TermId, process_id: Option<u32>) {
        if let Some(terminal) = self.get_terminal(term_id) {
            terminal.run_debug.with_untracked(|run_debug| {
                if let Some(run_debug) = run_debug.as_ref() {
                    if run_debug.config.debug_command.is_some() {
                        let dap_id = run_debug.config.dap_id;
                        self.common
                            .proxy
                            .dap_process_id(dap_id, process_id, *term_id);
                    }
                }
            });
        }
    }

    pub fn dap_continued(&self, dap_id: &DapId) {
        let dap = self
            .debug
            .daps
            .with_untracked(|daps| daps.get(dap_id).cloned());
        if let Some(dap) = dap {
            dap.thread_id.set(None);
            dap.stopped.set(false);
        }
    }

    pub fn dap_stopped(
        &self,
        dap_id: &DapId,
        stopped: &Stopped,
        stack_frames: &HashMap<ThreadId, Vec<StackFrame>>,
        variables: &[(dap_types::Scope, Vec<Variable>)],
    ) {
        let dap = self
            .debug
            .daps
            .with_untracked(|daps| daps.get(dap_id).cloned());
        if let Some(dap) = dap {
            dap.stopped(self.cx, stopped, stack_frames, variables);
        }
        floem::action::focus_window();
    }

    pub fn dap_continue(&self, term_id: TermId) -> Option<()> {
        let terminal = self.get_terminal(&term_id)?;
        let dap_id = terminal
            .run_debug
            .with_untracked(|r| r.as_ref().map(|r| r.config.dap_id))?;
        let thread_id = self.debug.daps.with_untracked(|daps| {
            daps.get(&dap_id)
                .and_then(|dap| dap.thread_id.get_untracked())
        });
        let thread_id = thread_id.unwrap_or_default();
        self.common.proxy.dap_continue(dap_id, thread_id);
        Some(())
    }

    pub fn dap_pause(&self, term_id: TermId) -> Option<()> {
        let terminal = self.get_terminal(&term_id)?;
        let dap_id = terminal
            .run_debug
            .with_untracked(|r| r.as_ref().map(|r| r.config.dap_id))?;
        let thread_id = self.debug.daps.with_untracked(|daps| {
            daps.get(&dap_id)
                .and_then(|dap| dap.thread_id.get_untracked())
        });
        let thread_id = thread_id.unwrap_or_default();
        self.common.proxy.dap_pause(dap_id, thread_id);
        Some(())
    }

    pub fn dap_step_over(&self, term_id: TermId) -> Option<()> {
        let terminal = self.get_terminal(&term_id)?;
        let dap_id = terminal
            .run_debug
            .with_untracked(|r| r.as_ref().map(|r| r.config.dap_id))?;
        let thread_id = self.debug.daps.with_untracked(|daps| {
            daps.get(&dap_id)
                .and_then(|dap| dap.thread_id.get_untracked())
        });
        let thread_id = thread_id.unwrap_or_default();
        self.common.proxy.dap_step_over(dap_id, thread_id);
        Some(())
    }

    pub fn dap_step_into(&self, term_id: TermId) -> Option<()> {
        let terminal = self.get_terminal(&term_id)?;
        let dap_id = terminal
            .run_debug
            .with_untracked(|r| r.as_ref().map(|r| r.config.dap_id))?;
        let thread_id = self.debug.daps.with_untracked(|daps| {
            daps.get(&dap_id)
                .and_then(|dap| dap.thread_id.get_untracked())
        });
        let thread_id = thread_id.unwrap_or_default();
        self.common.proxy.dap_step_into(dap_id, thread_id);
        Some(())
    }

    pub fn dap_step_out(&self, term_id: TermId) -> Option<()> {
        let terminal = self.get_terminal(&term_id)?;
        let dap_id = terminal
            .run_debug
            .with_untracked(|r| r.as_ref().map(|r| r.config.dap_id))?;
        let thread_id = self.debug.daps.with_untracked(|daps| {
            daps.get(&dap_id)
                .and_then(|dap| dap.thread_id.get_untracked())
        });
        let thread_id = thread_id.unwrap_or_default();
        self.common.proxy.dap_step_out(dap_id, thread_id);
        Some(())
    }

    pub fn get_active_dap(&self, tracked: bool) -> Option<DapData> {
        let active_term = if tracked {
            self.debug.active_term.get()?
        } else {
            self.debug.active_term.get_untracked()?
        };
        self.get_dap(active_term, tracked)
    }

    pub fn get_dap(&self, term_id: TermId, tracked: bool) -> Option<DapData> {
        let terminal = self.get_terminal(&term_id)?;
        let dap_id = if tracked {
            terminal
                .run_debug
                .with(|r| r.as_ref().map(|r| r.config.dap_id))?
        } else {
            terminal
                .run_debug
                .with_untracked(|r| r.as_ref().map(|r| r.config.dap_id))?
        };

        if tracked {
            self.debug.daps.with(|daps| daps.get(&dap_id).cloned())
        } else {
            self.debug
                .daps
                .with_untracked(|daps| daps.get(&dap_id).cloned())
        }
    }

    pub fn dap_frame_scopes(&self, dap_id: DapId, frame_id: usize) {
        if let Some(dap) = self.debug.daps.get_untracked().get(&dap_id) {
            let variables = dap.variables;
            let send = create_ext_action(self.common.scope, move |result| {
                if let Ok(ProxyResponse::DapGetScopesResponse { scopes }) = result {
                    variables.update(|dap_var| {
                        dap_var.children = scopes
                            .iter()
                            .enumerate()
                            .map(|(i, (scope, vars))| DapVariable {
                                item: ScopeOrVar::Scope(scope.to_owned()),
                                parent: Vec::new(),
                                expanded: i == 0,
                                read: i == 0,
                                children: vars
                                    .iter()
                                    .map(|var| DapVariable {
                                        item: ScopeOrVar::Var(var.to_owned()),
                                        parent: vec![scope.variables_reference],
                                        expanded: false,
                                        read: false,
                                        children: Vec::new(),
                                        children_expanded_count: 0,
                                    })
                                    .collect(),
                                children_expanded_count: if i == 0 {
                                    vars.len()
                                } else {
                                    0
                                },
                            })
                            .collect();
                        dap_var.children_expanded_count = dap_var
                            .children
                            .iter()
                            .map(|v| v.children_expanded_count + 1)
                            .sum::<usize>();
                    });
                }
            });

            self.common
                .proxy
                .dap_get_scopes(dap_id, frame_id, move |result| {
                    send(result);
                });
        }
    }
}

fn sanitize_profile(profile: Option<TerminalProfile>) -> Option<TerminalProfile> {
    profile.map(|mut profile| {
        profile.environment = None;
        profile
    })
}

fn pane_profile(
    pane: &TerminalPaneSnapshot,
    fallback: Option<TerminalProfile>,
) -> Option<TerminalProfile> {
    let mut profile = pane.profile.clone().or(fallback);
    if let Some(cwd) = pane.cwd.as_ref() {
        if let Some(profile) = profile.as_mut() {
            profile.workdir = Url::from_file_path(cwd).ok();
        } else {
            let mut default = TerminalProfile::default();
            default.workdir = Url::from_file_path(cwd).ok();
            profile = Some(default);
        }
    }
    profile
}

fn apply_pane(terminal: &TerminalData, pane: &TerminalPaneSnapshot) {
    if let Some(cwd) = pane.cwd.clone() {
        terminal.set_cwd(cwd);
    }
    if !pane.title.is_empty() {
        terminal.title.set(pane.title.clone());
    }
    terminal.title_from_shell.set(pane.title_from_shell);
}

fn profile_with_active_cwd(
    mut profile: Option<TerminalProfile>,
    cwd: Option<PathBuf>,
) -> Option<TerminalProfile> {
    let profile = profile.as_mut()?;
    if profile.workdir.is_none() {
        if let Some(cwd) = cwd {
            profile.workdir = Url::from_file_path(cwd).ok();
        }
    }
    Some(profile.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_tab_cwd_does_not_override_profile_workdir() {
        let cwd = std::env::temp_dir();
        let inherited =
            profile_with_active_cwd(Some(TerminalProfile::default()), Some(cwd.clone()))
                .unwrap();
        assert_eq!(inherited.workdir, Url::from_file_path(&cwd).ok());

        let configured = std::env::temp_dir().join("configured");
        let mut profile = TerminalProfile::default();
        profile.workdir = Url::from_file_path(&configured).ok();
        let kept = profile_with_active_cwd(Some(profile), Some(cwd)).unwrap();
        assert_eq!(kept.workdir, Url::from_file_path(configured).ok());
    }
}

/// A title that is just a shell executable path, such as `C:\WINDOWS\...\powershell.exe`.
fn is_shell_executable_title(title: &str) -> bool {
    title.trim().to_ascii_lowercase().ends_with(".exe")
}

/// Commands that act on the terminal from the window tab and so need their key chord
/// kept away from the PTY.
fn is_terminal_command(command: &str) -> bool {
    command == "search_terminal"
}

#[cfg(test)]
mod reorder_tests {
    use super::reorder_target;

    #[test]
    fn a_drop_lands_on_the_side_of_the_tab_under_the_pointer() {
        // [A, B, C, D], dragging A: the right half of C puts it after C, the left half
        // before C. The index is the final one, after the dragged tab is removed.
        assert_eq!(reorder_target(4, 0, 2, true), Some(2));
        assert_eq!(reorder_target(4, 0, 2, false), Some(1));
    }

    #[test]
    fn a_drop_before_its_own_neighbour_is_a_no_op() {
        // Swinging a tab onto the near half of the tab it already touches must not move it.
        assert_eq!(reorder_target(4, 1, 2, false), None);
        assert_eq!(reorder_target(4, 1, 0, true), None);
        // Dropping a tab on itself is never a reorder either.
        assert_eq!(reorder_target(4, 2, 2, true), None);
        assert_eq!(reorder_target(1, 0, 0, true), None);
    }

    #[test]
    fn the_far_half_of_the_last_tab_moves_a_tab_to_the_end() {
        assert_eq!(reorder_target(4, 2, 3, true), Some(3));
        assert_eq!(reorder_target(4, 0, 3, false), Some(2));
    }
}

#[cfg(test)]
mod key_routing_tests {
    use super::is_terminal_command;

    #[test]
    fn executable_path_titles_do_not_count_as_shell_titles() {
        use super::is_shell_executable_title;
        assert!(is_shell_executable_title(r"C:\WINDOWS\System32\WindowsPowerShell1.0\powershell.exe"));
        assert!(is_shell_executable_title("pwsh.exe "));
        assert!(!is_shell_executable_title("cargo test"));
        assert!(!is_shell_executable_title("vim notes.md"));
    }

    #[test]
    fn only_terminal_scoped_commands_keep_their_chord() {
        assert!(is_terminal_command("search_terminal"));
        assert!(!is_terminal_command("search"));
        assert!(!is_terminal_command("toggle_panel_bottom_visual"));
    }
}
