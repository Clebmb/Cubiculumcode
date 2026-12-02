use std::{
    collections::{BTreeMap, HashSet},
    env,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        mpsc::{Sender, channel},
    },
    time::{Duration, Instant},
};

use alacritty_terminal::vte::ansi::Handler;
use floem::{
    ViewId,
    action::{TimerToken, exec_after, open_file, remove_overlay},
    ext_event::{create_ext_action, create_signal_from_channel},
    file::FileDialogOptions,
    keyboard::Modifiers,
    kurbo::Size,
    peniko::kurbo::{Point, Rect, Vec2},
    prelude::SignalTrack,
    reactive::{
        Memo, ReadSignal, RwSignal, Scope, SignalGet, SignalUpdate, SignalWith,
        WriteSignal, use_context,
    },
    text::{Attrs, AttrsList, FamilyOwned, LineHeightValue, TextLayout},
    views::editor::core::buffer::rope_text::RopeText,
};
use im::HashMap;
use indexmap::IndexMap;
use itertools::Itertools;
use lapce_core::{
    command::FocusCommand, cursor::CursorAffinity, directory::Directory, meta,
    mode::Mode, register::Register,
};
use lapce_rpc::{
    RpcError,
    core::CoreNotification,
    dap_types::{ConfigSource, RunDebugConfig},
    file::{Naming, PathObject},
    plugin::PluginId,
    proxy::{ProxyResponse, ProxyRpcHandler, ProxyStatus},
    source_control::FileDiff,
    terminal::TermId,
};
use lsp_types::{
    CodeActionOrCommand, CodeLens, Diagnostic, ProgressParams, ProgressToken,
    ShowMessageParams,
};
use serde_json::Value;
use tracing::{Level, debug, error, event};

use crate::{
    about::AboutData,
    alert::{AlertBoxData, AlertButton},
    code_action::{CodeActionData, CodeActionStatus},
    command::{
        CommandExecuted, CommandKind, InternalCommand, LapceCommand,
        WorkbenchCommand, WindowCommand,
    },
    completion::{CompletionData, CompletionStatus},
    config::LapceConfig,
    db::CubiculumDb,
    debug::{DapData, LapceBreakpoint, RunDebugMode, RunDebugProcess},
    doc::DocContent,
    editor::{
        InlineFindDirection,
        location::{EditorLocation, EditorPosition},
    },
    editor_tab::EditorTabChild,
    file_explorer::data::FileExplorerData,
    find::Find,
    global_search::GlobalSearchData,
    hover::HoverData,
    id::WindowTabId,
    inline_completion::InlineCompletionData,
    keypress::{EventRef, KeyPressData, KeyPressFocus, condition::Condition},
    listener::Listener,
    lsp::path_from_url,
    main_split::{MainSplitData, SplitData, SplitDirection, SplitMoveDirection},
    palette::{DEFAULT_RUN_TOML, PaletteData, PaletteStatus, kind::PaletteKind},
    panel::{
        call_hierarchy_view::{CallHierarchyData, CallHierarchyItemData},
        data::{
            PanelData, PanelInfo, PanelSection, default_panel_order,
            ensure_projects_panel,
        },
        kind::PanelKind,
        position::PanelContainerPosition,
    },
    plugin::PluginData,
    proxy::{ProxyData, new_proxy},
    rename::RenameData,
    source_control::SourceControlData,
    terminal::{
        data::SearchDirection,
        event::{TermEvent, TermNotification, terminal_update_process},
        panel::{TerminalPanelData, TerminalPanels},
    },
    tracing::*,
    window::WindowCommonData,
    workspace::{
        LapceWorkspace, WorkspaceType, TerminalTabSnapshot, WorkspaceInfo,
    },
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Focus {
    Workbench,
    Palette,
    CodeAction,
    Rename,
    AboutPopup,
    Panel(PanelKind),
}

/// A project or workspace row dragged in the left rail, for reordering its group.
///
/// `workspace` is `None` for a project heading, so a heading and a workspace row can never
/// accept each other's drop: the rail draws them in different groups.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RailDrag {
    pub project: crate::project::ProjectId,
    pub workspace: Option<crate::project::WorkspaceId>,
}

#[derive(Clone)]
pub enum DragContent {
    Panel(PanelKind),
    /// One surface dragged on its own — a terminal tab moved between dock groups, which
    /// re-docks that tab alone instead of moving its whole panel.
    Surface(SurfaceId),
    EditorTab(EditorTabChild),
    /// A rail row, which only a row of the same kind in the same group takes.
    Rail(RailDrag),
}

impl DragContent {
    /// Whether this payload re-docks surfaces, so the panel drop zones take it.
    pub fn is_panel(&self) -> bool {
        matches!(self, DragContent::Panel(_) | DragContent::Surface(_))
    }
}

#[derive(Clone)]
pub struct WorkProgress {
    pub token: ProgressToken,
    pub title: String,
    pub message: Option<String>,
    pub percentage: Option<u32>,
}

#[derive(Clone)]
pub struct CommonData {
    pub workspace: Arc<LapceWorkspace>,
    pub scope: Scope,
    pub focus: RwSignal<Focus>,
    pub keypress: RwSignal<KeyPressData>,
    pub completion: RwSignal<CompletionData>,
    pub inline_completion: RwSignal<InlineCompletionData>,
    pub hover: HoverData,
    pub register: RwSignal<Register>,
    pub find: Find,
    pub workbench_size: RwSignal<Size>,
    pub window_origin: RwSignal<Point>,
    pub internal_command: Listener<InternalCommand>,
    pub lapce_command: Listener<LapceCommand>,
    pub workbench_command: Listener<WorkbenchCommand>,
    pub term_tx: Sender<(TermId, TermEvent)>,
    pub term_notification_tx: Sender<TermNotification>,
    pub proxy: ProxyRpcHandler,
    pub view_id: RwSignal<ViewId>,
    pub ui_line_height: Memo<f64>,
    pub dragging: RwSignal<Option<DragContent>>,
    pub config: ReadSignal<Arc<LapceConfig>>,
    pub proxy_status: RwSignal<Option<ProxyStatus>>,
    pub mouse_hover_timer: RwSignal<TimerToken>,
    pub breakpoints: RwSignal<BTreeMap<PathBuf, BTreeMap<usize, LapceBreakpoint>>>,
    // the current focused view which will receive keyboard events
    pub keyboard_focus: RwSignal<Option<ViewId>>,
    /// The project this window is showing; proxies and terminals resolve against it.
    pub project: RwSignal<Option<ProjectId>>,
    /// Live proxy per project. `proxy` above stays as the fallback for untracked code.
    pub proxies: RwSignal<ProxyTable<ProxyRpcHandler>>,
    /// Workspace of the active project; terminals created now start here.
    /// `None` means "the window's own workspace", which is the single-project case.
    pub active_workspace: RwSignal<Option<Arc<LapceWorkspace>>>,
    pub window_common: Rc<WindowCommonData>,
}

impl std::fmt::Debug for CommonData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CommonData")
            .field("workspace", &self.workspace)
            .finish()
    }
}

use crate::project::{
    ProjectId, ProjectManager, ProxyTable, WorkspaceId, WorkspaceSet,
};
use crate::surface::{BottomScope, Dock, Surface, SurfaceId, SurfaceKind};

const FIRST_RUN_WELCOME: &str = "Welcome to Cubiculumcode.

This terminal starts in your home directory. Open a folder to start a
project; each project keeps its own workspaces, terminals and layout.

  Ctrl+`               focus the terminal
  Ctrl+Shift+`         new terminal in a new workspace
  Ctrl+J               toggle the bottom dock
  Ctrl+Alt+B           toggle the right dock
  Ctrl+Shift+B         toggle the rail
  Ctrl+1..9            switch workspace
  Ctrl+Alt+1..9        switch project
  Ctrl+Shift+A         jump to a terminal waiting for you

Run your agents (claude, codex, freebuff, aider) in these terminals.
The tab pill shows running, waiting, done or exited.
";

/// A welcome belongs only to the first, path-less launch. A later launch has
/// app state even when its workspace has no project root.
fn first_run_welcome(path_less: bool, app_missing: bool) -> Option<&'static str> {
    if path_less && app_missing {
        Some(FIRST_RUN_WELCOME)
    } else {
        None
    }
}

#[derive(Clone)]
pub struct WindowTabData {
    pub scope: Scope,
    pub window_tab_id: WindowTabId,
    pub workspace: Arc<LapceWorkspace>,
    pub palette: PaletteData,
    pub main_split: MainSplitData,
    pub file_explorer: FileExplorerData,
    pub panel: PanelData,
    /// Per-workspace panel order, visibility and fractions, restored on activation.
    pub layouts: RwSignal<im::HashMap<WorkspaceId, PanelInfo>>,
    /// Workspaces whose stage terminal was seeded this session, so closing it stays closed.
    pub stage_terminal_seeded: RwSignal<im::HashSet<WorkspaceId>>,
    pub terminal: TerminalPanelData,
    /// One terminal panel per workspace; the view shows the active one.
    pub terminals: RwSignal<TerminalPanels>,
    pub plugin: PluginData,
    pub code_action: RwSignal<CodeActionData>,
    pub code_lens: RwSignal<Option<ViewId>>,
    pub source_control: SourceControlData,
    pub rename: RenameData,
    pub global_search: GlobalSearchData,
    pub call_hierarchy_data: CallHierarchyData,
    pub about_data: AboutData,
    pub alert_data: AlertBoxData,
    pub layout_rect: RwSignal<Rect>,
    pub title_height: RwSignal<f64>,
    pub status_height: RwSignal<f64>,
    pub proxy: ProxyData,
    pub set_config: WriteSignal<Arc<LapceConfig>>,
    pub update_in_progress: RwSignal<bool>,
    pub progresses: RwSignal<IndexMap<ProgressToken, WorkProgress>>,
    pub messages: RwSignal<Vec<(String, ShowMessageParams)>>,
    pub common: Rc<CommonData>,
    pub projects: RwSignal<ProjectManager>,
    pub workspaces: RwSignal<WorkspaceSet>,
    /// Increments on throttled terminal output, so autosave captures recent scrollback.
    pub terminal_activity: RwSignal<u64>,
    /// Workspaces whose terminals produced output while another workspace was visible.
    pub busy_workspaces: RwSignal<im::HashMap<WorkspaceId, bool>>,
    /// Workspaces whose terminals rang the bell while another workspace was visible.
    pub waiting_workspaces: RwSignal<im::HashSet<WorkspaceId>>,
    /// Disabled volts for this workspace, kept so later projects can spawn a proxy.
    pub all_disabled_volts: Vec<lapce_rpc::plugin::VoltID>,
}

impl std::fmt::Debug for WindowTabData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindowTabData")
            .field("window_tab_id", &self.window_tab_id)
            .finish()
    }
}

impl KeyPressFocus for WindowTabData {
    fn get_mode(&self) -> Mode {
        Mode::Normal
    }

    fn check_condition(&self, condition: Condition) -> bool {
        match condition {
            Condition::PanelFocus => {
                matches!(self.common.focus.get_untracked(), Focus::Panel(_))
            }
            Condition::SourceControlFocus => {
                self.common.focus.get_untracked()
                    == Focus::Panel(PanelKind::SourceControl)
            }
            Condition::FileExplorerFocus => {
                self.common.focus.get_untracked()
                    == Focus::Panel(PanelKind::FileExplorer)
            }
            _ => false,
        }
    }

    fn run_command(
        &self,
        command: &LapceCommand,
        _count: Option<usize>,
        _mods: Modifiers,
    ) -> CommandExecuted {
        match &command.kind {
            CommandKind::Workbench(cmd) => {
                self.run_workbench_command(cmd.clone(), None);
            }
            CommandKind::Focus(cmd) => {
                if self.common.focus.get_untracked() == Focus::Workbench {
                    match cmd {
                        FocusCommand::SplitClose => {
                            self.main_split.editor_tab_child_close_active();
                        }
                        FocusCommand::SplitVertical => {
                            self.main_split.split_active(SplitDirection::Vertical);
                        }
                        FocusCommand::SplitHorizontal => {
                            self.main_split.split_active(SplitDirection::Horizontal);
                        }
                        FocusCommand::SplitRight => {
                            self.main_split
                                .split_move_active(SplitMoveDirection::Right);
                        }
                        FocusCommand::SplitLeft => {
                            self.main_split
                                .split_move_active(SplitMoveDirection::Left);
                        }
                        FocusCommand::SplitUp => {
                            self.main_split
                                .split_move_active(SplitMoveDirection::Up);
                        }
                        FocusCommand::SplitDown => {
                            self.main_split
                                .split_move_active(SplitMoveDirection::Down);
                        }
                        FocusCommand::SplitExchange => {
                            self.main_split.split_exchange_active();
                        }
                        _ => {
                            return CommandExecuted::No;
                        }
                    }
                }
            }
            _ => {
                return CommandExecuted::No;
            }
        }

        CommandExecuted::Yes
    }

    fn receive_char(&self, _c: &str) {}
}

impl WindowTabData {
    /// Open `path` as another project in this window.
    ///
    /// Deliberately not `WindowCommand::SetWorkspace`: that rebuilds the window tab and
    /// would take every running terminal with it. Here the tab, its proxy and its
    /// terminals survive; only the active project and workspace change, so new
    /// terminals start in `path`.
    pub fn open_project(&self, path: PathBuf) {
        let mut projects = self.projects.get_untracked();
        let project = projects.add(path.clone());
        self.projects.set(projects);

        self.ensure_project_proxy(project, &path);

        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("workspace")
            .to_string();
        let mut workspaces = self.workspaces.get_untracked();
        let workspace = workspaces.open(project, name);
        self.workspaces.set(workspaces);

        self.activate_project(project);
        self.activate_workspace(workspace);
    }

    /// Choose a new directory for `project` with the native folder dialog.
    ///
    /// Running terminals keep their shells and their proxy; the new root applies to
    /// terminals created afterwards and to the file explorer.
    pub fn choose_project_root(&self, project: ProjectId) {
        let tab = self.clone();
        let apply = create_ext_action(self.scope, move |path: PathBuf| {
            tab.set_project_root(project, path);
        });
        let options = FileDialogOptions::new()
            .title("Choose the project directory")
            .select_directories();
        let apply = std::sync::Mutex::new(Some(apply));
        open_file(options, move |file| {
            if let Some(path) = file.and_then(|mut file| file.path.pop()) {
                if let Some(apply) = apply.lock().ok().and_then(|mut a| a.take()) {
                    apply(path);
                }
            }
        });
    }

    /// Re-point `project` at `root`. Rejected when the directory does not exist or
    /// another project already owns it.
    pub fn set_project_root(&self, project: ProjectId, root: PathBuf) {
        if !root.is_dir() {
            return;
        }
        let mut projects = self.projects.get_untracked();
        if !projects.set_root(project, root.clone()) {
            return;
        }
        let active = projects.active_id() == Some(project);
        self.projects.set(projects);
        if active {
            self.activate_project(project);
        }
    }

    /// Make an already-known `project` the active one, spawning its proxy if needed.
    ///
    /// Sidebar clicks come through here, and so do projects restored from
    /// `workspace.json` that were never opened this session, so a terminal created
    /// after switching always runs under its own project's proxy.
    pub fn activate_project(&self, project: ProjectId) {
        let Some(root) = self
            .projects
            .get_untracked()
            .get(project)
            .map(|project| project.root().to_path_buf())
        else {
            return;
        };
        self.ensure_project_proxy(project, &root);

        self.common.project.set(Some(project));
        self.common
            .active_workspace
            .set(Some(Arc::new(LapceWorkspace {
                kind: WorkspaceType::Local,
                path: Some(root.clone()),
                last_open: 0,
            })));
        self.file_explorer.set_root_path(root);
    }

    /// Make `workspace` the active one, in place.
    ///
    /// Only pointers change: no window tab is rebuilt and no terminal is touched. The
    /// workspace's terminal panel is created on first activation, with one shell, so a
    /// workspace lands on a terminal the first time it is opened.
    pub fn activate_workspace(&self, workspace: WorkspaceId) {
        let mut set = self.workspaces.get_untracked();
        let previous = set.active_id();
        if !set.set_active(workspace) {
            return;
        }
        let project = set.get(workspace).map(|workspace| workspace.project());
        self.workspaces.set(set);
        self.busy_workspaces.update(|busy| {
            busy.remove(&workspace);
        });
        self.waiting_workspaces.update(|waiting| {
            waiting.remove(&workspace);
        });

        if let Some(previous) = previous.filter(|previous| *previous != workspace) {
            let info = self.panel.panel_info();
            self.layouts.update(|layouts| {
                layouts.insert(previous, info);
            });
        }

        if let Some(project) = project {
            self.projects.update(|manager| {
                manager.set_active(project);
            });
            self.activate_project(project);
        }

        self.ensure_workspace_terminal(workspace).ensure_tab(
            self.common
                .config
                .get_untracked()
                .terminal
                .get_default_profile(),
        );

        if let Some(saved) = self
            .layouts
            .with_untracked(|layouts| layouts.get(&workspace).cloned())
        {
            self.panel.restore_layout(&saved);
            // The workspace being activated may keep its terminal in the stage, and the
            // dock record has to agree before a terminal group is projected from it.
            if saved.terminal_in_stage {
                self.sync_terminal_dock();
            }
        }
        self.ensure_stage_terminal(workspace);
    }

    /// Switch to the nth workspace of the active project (0-based).
    fn switch_workspace_index(&self, index: usize) {
        let Some(project) = self.projects.get_untracked().active_id() else {
            return;
        };
        let target = self.workspaces.with_untracked(|set| {
            set.for_project(project)
                .nth(index)
                .map(|workspace| workspace.id())
        });
        if let Some(target) = target {
            self.activate_workspace(target);
        }
    }

    /// Cycle through the active project's workspaces, wrapping at both ends.
    fn cycle_workspace(&self, forward: bool) {
        let Some(project) = self.projects.get_untracked().active_id() else {
            return;
        };
        let (ids, current) = self.workspaces.with_untracked(|set| {
            (
                set.for_project(project)
                    .map(|workspace| workspace.id())
                    .collect::<Vec<_>>(),
                set.active_id(),
            )
        });
        if ids.len() < 2 {
            return;
        }
        let index = current
            .and_then(|id| ids.iter().position(|candidate| *candidate == id))
            .unwrap_or(0);
        let next = if forward {
            (index + 1) % ids.len()
        } else {
            (index + ids.len() - 1) % ids.len()
        };
        self.activate_workspace(ids[next]);
    }

    /// Jump to the next workspace waiting on the user, then busy, wrapping at the end.
    pub fn jump_to_busy_workspace(&self) {
        let order = self.workspaces.with_untracked(|set| {
            set.workspaces()
                .iter()
                .map(|workspace| workspace.id())
                .collect::<Vec<_>>()
        });
        if order.is_empty() {
            return;
        }
        let waiting = self
            .waiting_workspaces
            .with_untracked(|waiting| waiting.clone());
        let busy = self
            .busy_workspaces
            .with_untracked(|busy| busy.clone());
        let active = self.workspaces.with_untracked(|set| set.active_id());
        let start = active
            .and_then(|id| order.iter().position(|candidate| *candidate == id))
            .map(|index| index + 1)
            .unwrap_or(0);
        let candidates = (0..order.len())
            .map(|offset| order[(start + offset) % order.len()])
            .collect::<Vec<_>>();
        let target = candidates
            .iter()
            .copied()
            .find(|id| Some(*id) != active && waiting.contains(id))
            .or_else(|| {
                candidates.iter().copied().find(|id| {
                    Some(*id) != active && busy.get(id).copied().unwrap_or(false)
                })
            });
        if let Some(target) = target {
            self.activate_workspace(target);
        }
    }

    /// Ask before closing a workspace from the sidebar's trash button.
    pub fn confirm_close_workspace(&self, workspace: WorkspaceId, name: &str) {
        let tab = self.clone();
        let alert = self.alert_data.active;
        self.show_alert(
            "Remove Workspace".to_string(),
            format!("Remove \"{name}\"? Its terminals will be closed."),
            vec![
                AlertButton {
                    text: "Remove".to_string(),
                    action: Rc::new(move || {
                        alert.set(false);
                        tab.close_workspace(workspace);
                    }),
                },
            ],
        );
    }

    /// Ask before closing a project from the sidebar's trash button.
    pub fn confirm_close_project(&self, project: ProjectId, name: &str) {
        let tab = self.clone();
        let alert = self.alert_data.active;
        self.show_alert(
            "Remove Project".to_string(),
            format!(
                "Remove \"{name}\"? All its workspaces and terminals will be closed."
            ),
            vec![
                AlertButton {
                    text: "Remove".to_string(),
                    action: Rc::new(move || {
                        alert.set(false);
                        tab.close_project(project);
                    }),
                },
            ],
        );
    }

    /// Close one workspace and its terminals. A project keeps at least one workspace.
    pub fn close_workspace(&self, workspace: WorkspaceId) {
        let (ids, active) = self.workspaces.with_untracked(|set| {
            let Some(target) = set.get(workspace) else {
                return (Vec::new(), None);
            };
            let project = target.project();
            (
                set.for_project(project)
                    .map(|candidate| candidate.id())
                    .collect::<Vec<_>>(),
                set.active_id(),
            )
        });
        if ids.len() < 2 {
            return;
        }
        if active == Some(workspace) {
            let index = ids.iter().position(|id| *id == workspace).unwrap_or(0);
            self.activate_workspace(ids[(index + 1) % ids.len()]);
        }
        self.layouts.update(|layouts| {
            layouts.remove(&workspace);
        });
        let mut set = self.workspaces.get_untracked();
        set.close(workspace);
        self.workspaces.set(set);
        self.terminals.update(|panels| {
            panels.remove(workspace);
        });
        self.busy_workspaces.update(|busy| {
            busy.remove(&workspace);
        });
        self.waiting_workspaces.update(|waiting| {
            waiting.remove(&workspace);
        });
    }

    /// Close a project and every workspace in it.
    ///
    /// The last project is kept. Terminals in the project are disposed with their
    /// panels, while other projects keep running; a workspace outside the project is
    /// activated first when the closing project is the active one.
    pub fn close_project(&self, project: ProjectId) {
        let ids = self.workspaces.with_untracked(|set| {
            set.for_project(project)
                .map(|workspace| workspace.id())
                .collect::<Vec<_>>()
        });
        let project_count = self
            .projects
            .with_untracked(|manager| manager.projects().len());
        if project_count < 2 {
            return;
        }

        let is_active = self
            .projects
            .with_untracked(|manager| manager.active_id())
            == Some(project);
        if is_active {
            let fallback = self.projects.with_untracked(|manager| {
                manager
                    .projects()
                    .iter()
                    .find(|candidate| candidate.id() != project)
                    .map(|candidate| candidate.id())
            });
            if let Some(fallback) = fallback {
                self.activate_project_workspace(fallback);
            }
        }

        self.layouts.update(|layouts| {
            for id in &ids {
                layouts.remove(id);
            }
        });
        let mut set = self.workspaces.get_untracked();
        for id in &ids {
            set.close(*id);
        }
        self.workspaces.set(set);
        self.terminals.update(|panels| {
            for id in &ids {
                panels.remove(*id);
            }
        });
        self.busy_workspaces.update(|busy| {
            for id in &ids {
                busy.remove(id);
            }
        });
        self.waiting_workspaces.update(|waiting| {
            for id in &ids {
                waiting.remove(id);
            }
        });
        self.projects.update(|manager| {
            manager.remove(project);
        });
        self.common.proxies.update(|proxies| {
            proxies.remove(project);
        });
    }

    /// Switch to the nth open project (0-based).
    fn switch_project_index(&self, index: usize) {
        let Some(project) = self.projects.with_untracked(|manager| {
            manager
                .projects()
                .get(index)
                .map(|project| project.id())
        }) else {
            return;
        };
        self.activate_project_workspace(project);
    }

    /// Create and activate a new workspace inside `project`.
    pub fn new_workspace_in_project(&self, project: ProjectId) {
        if self
            .projects
            .with_untracked(|manager| manager.get(project).is_none())
        {
            return;
        }
        let mut set = self.workspaces.get_untracked();
        let number = set.for_project(project).count() + 1;
        let workspace = set.open(project, format!("workspace {number}"));
        self.workspaces.set(set);
        self.activate_workspace(workspace);
    }

    /// Enter a project at its remembered workspace, or as an empty project.
    pub(crate) fn activate_project_workspace(&self, project: ProjectId) {
        let target = self.workspaces.with_untracked(|set| {
            set.last_for_project(project)
                .map(|workspace| workspace.id())
        });
        match target {
            Some(workspace) => self.activate_workspace(workspace),
            None => {
                self.projects.update(|manager| {
                    manager.set_active(project);
                });
                self.activate_project(project);
            }
        }
    }

    /// The terminal panel the visible workbench belongs to.
    ///
    /// A path-less window has no workspace model and keeps using the window's own
    /// panel.
    pub fn active_terminal(&self) -> TerminalPanelData {
        self.workspaces
            .with_untracked(|set| set.active_id())
            .and_then(|workspace| {
                self.terminals
                    .with_untracked(|panels| panels.get(workspace).cloned())
            })
            .unwrap_or_else(|| self.terminal.clone())
    }

    /// The panel that owns `term_id`.
    ///
    /// Terminal events name a terminal, not a dock: a background workspace's process
    /// can exit while another workspace is visible, so routing by the active panel
    /// would miss it and leak the tab.
    pub fn terminal_for_term(&self, term_id: &TermId) -> Option<TerminalPanelData> {
        self.terminals
            .with_untracked(|panels| {
                panels
                    .iter()
                    .find(|(_, panel)| panel.get_terminal(term_id).is_some())
                    .map(|(_, panel)| panel.clone())
            })
            .or_else(|| {
                self.terminal
                    .get_terminal(term_id)
                    .map(|_| self.terminal.clone())
            })
    }

    /// Give the workspace that is active at launch its terminal, and only that one.
    pub fn ensure_active_terminal(&self, welcome: Option<&str>) {
        let profile = self
            .common
            .config
            .get_untracked()
            .terminal
            .get_default_profile();
        let panel = match self.workspaces.with_untracked(|set| set.active_id()) {
            Some(workspace) => self.ensure_workspace_terminal(workspace),
            None => self.terminal.clone(),
        };
        if let Some(welcome) = welcome {
            panel.ensure_tab_with_text(profile, welcome);
        } else {
            panel.ensure_tab(profile);
        }
    }

    /// Open the stage's own terminal, so a workspace does not show a blank stage.
    ///
    /// Roadmap section 1: "Stage — terminal tab group by default". A workspace used to open
    /// with one terminal in the bottom dock and an empty area above it. When the grouped
    /// layout is on and the stage group is empty, one shell is opened there; the panel keeps
    /// its own tab in the bottom dock, each group renders its own, and no view is rebuilt. A
    /// workspace whose stage already holds a tab is left exactly as it was, and this happens
    /// once per workspace per session so closing the stage terminal stays closed.
    fn ensure_stage_terminal(&self, workspace: WorkspaceId) {
        if !self.common.config.get_untracked().terminal.docked_groups {
            return;
        }
        if self
            .stage_terminal_seeded
            .with_untracked(|seeded| seeded.contains(&workspace))
        {
            return;
        }
        self.stage_terminal_seeded.update(|seeded| {
            seeded.insert(workspace);
        });
        // The panel itself already sits in the stage, so there is nothing to add.
        if self.panel.terminal_dock(false) == Dock::Stage {
            return;
        }
        let stage_empty = self
            .workspaces
            .with_untracked(|set| {
                set.get(workspace)
                    .map(|workspace| workspace.docks().strip(Dock::Stage).tabs().is_empty())
            })
            .unwrap_or(true);
        if !stage_empty {
            return;
        }
        let profile = self
            .common
            .config
            .get_untracked()
            .terminal
            .get_default_profile();
        let tab = self.ensure_workspace_terminal(workspace).new_tab(profile);
        self.record_terminal_surface(tab.terminal_tab_id);
        let surface = crate::terminal::panel::TerminalTabInfo::surface_id(&tab);
        if !self.move_terminal_tab_to_dock(surface, Dock::Stage) {
            tracing::debug!(
                "terminal-stage: seed refused surface={}",
                surface.raw()
            );
        }
    }

    /// Apply the active workspace's saved panel layout after the window is built.
    pub fn restore_active_layout(&self) {
        let Some(workspace) = self.workspaces.with_untracked(|set| set.active_id())
        else {
            return;
        };
        if let Some(saved) = self
            .layouts
            .with_untracked(|layouts| layouts.get(&workspace).cloned())
        {
            self.panel.restore_layout(&saved);
            // A restored layout can put the terminal in the stage; the workspace's dock
            // record has to agree with it, because a terminal group is projected from it.
            if saved.terminal_in_stage {
                self.sync_terminal_dock();
            }
        }
    }

    /// Remember the active workspace's visible panel layout.
    pub(crate) fn capture_active_layout(&self) {
        let Some(workspace) = self.workspaces.with_untracked(|set| set.active_id())
        else {
            return;
        };
        let info = self.panel.panel_info();
        self.layouts.update(|layouts| {
            layouts.insert(workspace, info);
        });
    }

    /// The workspace's terminal panel, created the first time it is needed.
    fn ensure_workspace_terminal(&self, workspace: WorkspaceId) -> TerminalPanelData {
        if let Some(panel) = self
            .terminals
            .with_untracked(|panels| panels.get(workspace).cloned())
        {
            return panel;
        }

        let root = self.workspaces.with_untracked(|set| {
            set.get(workspace).and_then(|workspace| {
                self.projects
                    .get_untracked()
                    .get(workspace.project())
                    .map(|project| project.root().to_path_buf())
            })
        });
        let workspace_data = Arc::new(LapceWorkspace {
            kind: WorkspaceType::Local,
            path: root,
            last_open: 0,
        });
        let saved_tabs = self.workspaces.with_untracked(|set| {
            set.get(workspace)
                .map(|workspace| {
                    (
                        workspace.terminal_tabs().to_vec(),
                        workspace.active_terminal_index(),
                    )
                })
        });
        let fallback_profile = self
            .common
            .config
            .get_untracked()
            .terminal
            .get_default_profile();
        let common = self.common.clone();
        let main_split = self.main_split.clone();
        let mut created = false;
        self.terminals.update(|panels| {
            if panels.get(workspace).is_none() {
                created = true;
                panels.ensure(workspace, || {
                    TerminalPanelData::new(
                        workspace_data.clone(),
                        common.clone(),
                        main_split.clone(),
                    )
                });
            }
        });
        let panel = self
            .terminals
            .with_untracked(|panels| panels.get(workspace).cloned())
            .expect("the panel was just inserted");
        if created {
            if let Some((tabs, active)) = saved_tabs {
                let created = panel.restore_tabs(&tabs, active, fallback_profile);
                // A saved tab returns to the dock it was in. `created` ties each new
                // surface to the record it came from, because a record with no panes
                // creates no tab. The bottom dock is where a fresh surface already is.
                let mut docks = self.workspaces.with_untracked(|set| {
                    set.get(workspace)
                        .map(|workspace| workspace.docks().clone())
                });
                if let Some(docks) = docks.as_mut() {
                    let mut moved = false;
                    for (index, surface) in created {
                        let Some(record) = tabs.get(index) else {
                            continue;
                        };
                        if record.dock != Dock::Bottom {
                            moved |= docks.move_surface(surface, record.dock);
                        }
                        // The zone is set after the move: moving a surface clears it, so the
                        // restored placement is what decides where the tab draws.
                        if docks.set_zone(surface, record.zone) {
                            moved = true;
                        }
                    }
                    if moved {
                        self.workspaces.update(|set| {
                            if let Some(workspace) = set.get_mut(workspace) {
                                *workspace.docks_mut() = docks.clone();
                            }
                        });
                    }
                }
            }
        }
        panel
    }

    /// Give `project` its own proxy rooted at `path`, unless it already has one.
    ///
    /// Terminals resolve through `common.proxies`, so a shell created while this project
    /// is active runs in its own process. Existing proxies are never replaced here, so
    /// terminals already running under them keep their process.
    fn ensure_project_proxy(&self, project: ProjectId, path: &Path) {
        if self.common.proxies.get_untracked().contains(project) {
            return;
        }
        let proxy = new_proxy(
            Arc::new(LapceWorkspace {
                kind: WorkspaceType::Local,
                path: Some(path.to_path_buf()),
                last_open: 0,
            }),
            self.all_disabled_volts.clone(),
            self.common
                .window_common
                .extra_plugin_paths
                .as_ref()
                .clone(),
            self.common.config.get_untracked().plugins.clone(),
            self.common.term_tx.clone(),
        );
        let handler = proxy.proxy_rpc.clone();
        self.common.proxies.update(|table| {
            table.insert(project, handler);
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        cx: Scope,
        workspace: Arc<LapceWorkspace>,
        window_common: Rc<WindowCommonData>,
    ) -> Self {
        let cx = cx.create_child();
        let db: Arc<CubiculumDb> = use_context().unwrap();

        let disabled_volts = db.get_disabled_volts().unwrap_or_default();
        let workspace_disabled_volts = db
            .get_workspace_disabled_volts(&workspace)
            .unwrap_or_default();
        let mut all_disabled_volts = disabled_volts.clone();
        all_disabled_volts.extend(workspace_disabled_volts.clone());

        let workspace_info = if workspace.path.is_some() {
            db.get_workspace_info(&workspace).ok()
        } else {
            let mut info = db.get_workspace_info(&workspace).ok();
            if let Some(info) = info.as_mut() {
                info.split.children.clear();
            }
            info
        };
        let welcome = first_run_welcome(workspace.path.is_none(), db.get_app().is_err());

        let config = LapceConfig::load(
            &workspace,
            &all_disabled_volts,
            &window_common.extra_plugin_paths,
        );
        let lapce_command = Listener::new_empty(cx);
        let workbench_command = Listener::new_empty(cx);
        let internal_command = Listener::new_empty(cx);
        let keypress = cx.create_rw_signal(KeyPressData::new(cx, &config));
        let proxy_status = cx.create_rw_signal(None);

        let (term_tx, term_rx) = channel();
        let (term_notification_tx, term_notification_rx) = channel();
        {
            let term_notification_tx = term_notification_tx.clone();
            std::thread::Builder::new()
                .name("terminal update process".to_owned())
                .spawn(move || {
                    terminal_update_process(term_rx, term_notification_tx);
                })
                .unwrap();
        }

        let proxy = new_proxy(
            workspace.clone(),
            all_disabled_volts.clone(),
            window_common.extra_plugin_paths.as_ref().clone(),
            config.plugins.clone(),
            term_tx.clone(),
        );
        let (config, set_config) = cx.create_signal(Arc::new(config));

        let focus = cx.create_rw_signal(Focus::Workbench);
        let completion = cx.create_rw_signal(CompletionData::new(cx, config));
        let inline_completion = cx.create_rw_signal(InlineCompletionData::new(cx));
        let hover = HoverData::new(cx);

        let register = cx.create_rw_signal(Register::default());
        let view_id = cx.create_rw_signal(ViewId::new());
        let find = Find::new(cx);

        let ui_line_height = cx.create_memo(move |_| {
            let config = config.get();
            let mut text_layout = TextLayout::new();

            let family: Vec<FamilyOwned> =
                FamilyOwned::parse_list(&config.ui.font_family).collect();
            let attrs = Attrs::new()
                .family(&family)
                .font_size(config.ui.font_size() as f32)
                .line_height(LineHeightValue::Normal(1.8));
            let attrs_list = AttrsList::new(attrs);
            text_layout.set_text("W", attrs_list, None);
            text_layout.size().height
        });

        let common = Rc::new(CommonData {
            project: cx.create_rw_signal(None),
            proxies: cx.create_rw_signal(ProxyTable::new()),
            active_workspace: cx.create_rw_signal(None),
            workspace: workspace.clone(),
            scope: cx,
            keypress,
            focus,
            completion,
            inline_completion,
            hover,
            register,
            find,
            internal_command,
            lapce_command,
            workbench_command,
            term_tx,
            term_notification_tx,
            proxy: proxy.proxy_rpc.clone(),
            view_id,
            ui_line_height,
            dragging: cx.create_rw_signal(None),
            workbench_size: cx.create_rw_signal(Size::ZERO),
            config,
            proxy_status,
            mouse_hover_timer: cx.create_rw_signal(TimerToken::INVALID),
            window_origin: cx.create_rw_signal(Point::ZERO),
            breakpoints: cx.create_rw_signal(BTreeMap::new()),
            keyboard_focus: cx.create_rw_signal(None),
            window_common: window_common.clone(),
        });

        let main_split = MainSplitData::new(cx, common.clone());
        let code_action =
            cx.create_rw_signal(CodeActionData::new(cx, common.clone()));
        let source_control =
            SourceControlData::new(cx, main_split.editors, common.clone());
        let file_explorer =
            FileExplorerData::new(cx, main_split.editors, common.clone());

        if let Some(info) = workspace_info.as_ref() {
            let root_split = main_split.root_split;
            info.split.to_data(main_split.clone(), None, root_split);
        } else {
            let root_split = main_split.root_split;
            let root_split_data = {
                let cx = cx.create_child();
                let root_split_data = SplitData {
                    scope: cx,
                    parent_split: None,
                    split_id: root_split,
                    children: Vec::new(),
                    direction: SplitDirection::Horizontal,
                    window_origin: Point::ZERO,
                    layout_rect: Rect::ZERO,
                };
                cx.create_rw_signal(root_split_data)
            };
            main_split.splits.update(|splits| {
                splits.insert(root_split, root_split_data);
            });
        }

        let palette = PaletteData::new(
            cx,
            workspace.clone(),
            main_split.clone(),
            keypress.read_only(),
            source_control.clone(),
            common.clone(),
        );

        let title_height = cx.create_rw_signal(0.0);
        let status_height = cx.create_rw_signal(0.0);
        let panel_available_size = cx.create_memo(move |_| {
            let title_height = title_height.get();
            let status_height = status_height.get();
            let num_window_tabs = window_common.num_window_tabs.get();
            let window_size = window_common.size.get();
            Size::new(
                window_size.width,
                window_size.height
                    - title_height
                    - status_height
                    - if num_window_tabs > 1 {
                        window_common.window_tab_header_height.get()
                    } else {
                        0.0
                    },
            )
        });
        let panel = workspace_info
            .as_ref()
            .map(|i| {
                let panel_order = db
                    .get_panel_orders()
                    .map(ensure_projects_panel)
                    .unwrap_or_else(|_| default_panel_order());
                PanelData {
                    panels: cx.create_rw_signal(panel_order),
                    styles: cx.create_rw_signal(i.panel.styles.clone()),
                    size: cx.create_rw_signal(i.panel.size.clone()),
                    available_size: panel_available_size,
                    sections: cx.create_rw_signal(
                        i.panel
                            .sections
                            .iter()
                            .map(|(key, value)| (*key, cx.create_rw_signal(*value)))
                            .collect(),
                    ),
                    terminal_slot: cx.create_rw_signal(floem::kurbo::Rect::ZERO),
                    workbench_origin: cx
                        .create_rw_signal(floem::kurbo::Point::ZERO),
                    editor_in_right: cx.create_rw_signal(false),
                    files_open_right: cx.create_rw_signal(false),
                    terminal_in_stage: cx.create_rw_signal(false),
                    terminal_stage_slot: cx
                        .create_rw_signal(floem::kurbo::Rect::ZERO),
                    terminal_zones: {
                        let zones = i.panel.terminal_zones.clone();
                        zones.reserve_ids();
                        cx.create_rw_signal(zones)
                    },
                    terminal_right_slot: cx
                        .create_rw_signal(floem::kurbo::Rect::ZERO),
                    terminal_zone_bar_heights: cx.create_rw_signal(im::HashMap::new()),
                    terminal_bar_height: cx.create_rw_signal(0.0),
                    terminal_stage_bar_height: cx.create_rw_signal(0.0),
                    terminal_right_bar_height: cx.create_rw_signal(0.0),
                    editor_stage_slot: cx
                        .create_rw_signal(floem::kurbo::Rect::ZERO),
                    editor_right_slot: cx
                        .create_rw_signal(floem::kurbo::Rect::ZERO),
                    common: common.clone(),
                }
            })
            .unwrap_or_else(|| {
                let panel_order = db
                    .get_panel_orders()
                    .map(ensure_projects_panel)
                    .unwrap_or_else(|_| default_panel_order());
                PanelData::new(
                    cx,
                    panel_order,
                    panel_available_size,
                    im::HashMap::new(),
                    common.clone(),
                )
            });

        let terminal =
            TerminalPanelData::new(workspace.clone(), common.clone(), main_split.clone());
        if let Some(info) = workspace_info
            .as_ref()
            .filter(|info| info.projects.is_empty())
        {
            terminal.restore_tabs(
                &info.window_terminals,
                info.window_active_terminal,
                None,
            );
        }
        let terminals = cx.create_rw_signal(TerminalPanels::new(terminal.clone()));
        if let Some(workspace_info) = workspace_info.as_ref() {
            terminal.debug.breakpoints.set(
                workspace_info
                    .breakpoints
                    .clone()
                    .into_iter()
                    .map(|(path, breakpoints)| {
                        (
                            path,
                            breakpoints
                                .into_iter()
                                .map(|b| (b.line, b))
                                .collect::<BTreeMap<usize, LapceBreakpoint>>(),
                        )
                    })
                    .collect(),
            );
        }

        let rename = RenameData::new(cx, main_split.editors, common.clone());
        let global_search = GlobalSearchData::new(cx, main_split.clone());

        let plugin = PluginData::new(
            cx,
            HashSet::from_iter(disabled_volts),
            HashSet::from_iter(workspace_disabled_volts),
            main_split.editors,
            common.clone(),
            proxy.core_rpc.clone(),
        );

        let notification = create_signal_from_channel(term_notification_rx);
        let terminal_activity = cx.create_rw_signal(0u64);
        {
            let notification = notification;
            let terminals = terminals;
            let terminal_activity = terminal_activity;
            cx.create_effect(move |_| {
                notification.with(|notification| {
                    if let Some(notification) = notification.as_ref() {
                        match notification {
                            TermNotification::SetTitle { term_id, title } => {
                                terminals.with_untracked(|panels| {
                                    panels.window().set_title(term_id, title);
                                    for (_, panel) in panels.iter() {
                                        panel.set_title(term_id, title);
                                    }
                                });
                            }
                            TermNotification::RequestPaint => {
                                view_id.get_untracked().request_paint();
                            }
                            TermNotification::SetCwd { term_id, cwd } => {
                                terminals.with_untracked(|panels| {
                                    panels.set_cwd(term_id, cwd.clone());
                                });
                            }
                            TermNotification::CommandStarted { term_id } => {
                                terminals.with_untracked(|panels| {
                                    panels.set_command_running(term_id, true);
                                });
                            }
                            TermNotification::CommandFinished { term_id } => {
                                terminals.with_untracked(|panels| {
                                    panels.set_command_running(term_id, false);
                                });
                            }
                            TermNotification::CommandLine { term_id, command } => {
                                terminals.with_untracked(|panels| {
                                    panels.set_command_line(term_id, command.clone());
                                });
                            }
                            TermNotification::PromptMark { term_id, offset } => {
                                terminals.with_untracked(|panels| {
                                    panels.set_prompt_mark(term_id, *offset);
                                });
                            }
                            TermNotification::Activity { .. } => {
                                terminal_activity.update(|revision| {
                                    *revision = revision.wrapping_add(1);
                                });
                            }
                            TermNotification::Bell { .. } => {}
                        }
                    }
                });
            });
        }

        let about_data = AboutData::new(cx, common.focus);
        let alert_data = AlertBoxData::new(cx, common.clone());

        // Register the window's workspace in the project model. With no path (a
        // remote or empty workspace) there is nothing to key a proxy on yet.
        // Restore the saved project model when there is one; an older workspace record
        // has no projects, so fall back to registering this window's folder.
        let mut projects = ProjectManager::new();
        let mut workspaces = WorkspaceSet::new();
        let mut restored_layouts = im::HashMap::new();
        if let Some(info) = workspace_info
            .as_ref()
            .filter(|info| !info.projects.is_empty())
        {
            let ids = info
                .projects
                .iter()
                .map(|snapshot| projects.add(snapshot.root.clone()))
                .collect::<Vec<_>>();
            let mut opened = Vec::with_capacity(info.workspaces.len());
            for snapshot in &info.workspaces {
                let opened_workspace = snapshot
                    .project
                    .and_then(|index| ids.get(index).copied())
                    .map(|project| {
                        workspaces.open(project, snapshot.name.clone())
                    });
                if let Some(workspace) = opened_workspace {
                    if let Some(panel) = snapshot.panel.clone() {
                        restored_layouts.insert(workspace, panel);
                    }
                    if let Some(workspace_data) = workspaces.get_mut(workspace) {
                        workspace_data.set_terminal_tabs(
                            snapshot.terminals.clone(),
                            snapshot.active_terminal,
                        );
                    }
                }
                opened.push(opened_workspace);
            }
            if let Some(project) = info
                .active_project
                .and_then(|index| ids.get(index).copied())
            {
                let _ = projects.set_active(project);
            }
            if let Some(workspace) = info
                .active_workspace
                .and_then(|index| opened.get(index).copied().flatten())
            {
                let _ = workspaces.set_active(workspace);
            }
            for (snapshot, workspace) in info.workspaces.iter().zip(&opened) {
                let Some(workspace) = workspace else {
                    continue;
                };
                if snapshot.last_active {
                    workspaces.remember(*workspace);
                }
                if snapshot.bottom_stage_only {
                    if let Some(workspace) = workspaces.get_mut(*workspace) {
                        workspace
                            .docks_mut()
                            .set_bottom_scope(BottomScope::StageOnly);
                    }
                }
            }
        } else if let Some(path) = workspace.path.as_ref() {
            let project = projects.add(path.clone());
            let name = workspace
                .display()
                .unwrap_or_else(|| "workspace".to_string());
            workspaces.open(project, name);
        }

        // Publish which proxy serves this window's project. Terminals still resolve
        // through `common.proxy`; this table is what per-project routing will read.
        let mut proxies = ProxyTable::new();
        if let Some(project) = projects.active_id() {
            proxies.insert(project, proxy.proxy_rpc.clone());
        }
        common.project.set(projects.active_id());
        if let Some(project) = projects.active_id() {
            if let Some(root) = projects
                .get(project)
                .map(|project| project.root().to_path_buf())
            {
                common.active_workspace.set(Some(Arc::new(LapceWorkspace {
                    kind: WorkspaceType::Local,
                    path: Some(root),
                    last_open: 0,
                })));
            }
        }
        common.proxies.set(proxies.clone());

        let layouts = cx.create_rw_signal(restored_layouts);

        let busy_workspaces = cx.create_rw_signal(im::HashMap::new());
        let waiting_workspaces = cx.create_rw_signal(im::HashSet::new());
        let window_tab_data = Self {
            scope: cx,
            window_tab_id: WindowTabId::next(),
            workspace,
            palette,
            main_split,
            terminal,
            terminals,
            panel,
            layouts,
            stage_terminal_seeded: cx.create_rw_signal(im::HashSet::new()),
            file_explorer,
            code_action,
            code_lens: cx.create_rw_signal(None),
            source_control,
            plugin,
            rename,
            global_search,
            call_hierarchy_data: CallHierarchyData {
                root: cx.create_rw_signal(None),
                common: common.clone(),
                scroll_to_line: cx.create_rw_signal(None),
            },
            about_data,
            alert_data,
            layout_rect: cx.create_rw_signal(Rect::ZERO),
            title_height,
            status_height,
            proxy,
            set_config,
            update_in_progress: cx.create_rw_signal(false),
            progresses: cx.create_rw_signal(IndexMap::new()),
            messages: cx.create_rw_signal(Vec::new()),
            projects: cx.create_rw_signal(projects),
            workspaces: cx.create_rw_signal(workspaces),
            terminal_activity,
            busy_workspaces,
            waiting_workspaces,
            all_disabled_volts: all_disabled_volts.clone(),
            common,
        };

        window_tab_data.ensure_active_terminal(welcome);
        window_tab_data.restore_active_layout();
        if let Some(workspace) = window_tab_data
            .workspaces
            .with_untracked(|set| set.active_id())
        {
            window_tab_data.ensure_stage_terminal(workspace);
        }

        // Persist durable state within 750 ms so a crash does not lose the
        // project/workspace layout or recent output. Only one save may be pending:
        // continuous output must not reset the timer forever. `layouts` is not tracked:
        // `workspace_info()` captures it, and tracking that write would schedule another
        // save forever.
        {
            let data = Rc::new(window_tab_data.clone());
            let db: Arc<CubiculumDb> = use_context().unwrap();
            let save_timer = cx.create_rw_signal(TimerToken::INVALID);
            cx.create_effect(move |_| {
                data.projects.track();
                data.workspaces.track();
                data.terminal_activity.track();
                data.panel.panels.track();
                data.panel.styles.track();
                data.panel.size.track();
                // Both placement flags are part of the saved layout. Moving the editor back
                // to the stage changes nothing else this effect watches, so without these
                // the move was only persisted by the next unrelated change or the
                // graceful close: a crash brought the editor back in the right dock.
                data.panel.editor_in_right.track();
                data.panel.terminal_in_stage.track();
                // Which sections a panel has open is part of the same record, and each is
                // its own signal: without this, collapsing a section scheduled no save and
                // only came back collapsed after the next unrelated change.
                data.panel.sections.with(|sections| {
                    for (_, open) in sections.iter() {
                        open.track();
                    }
                });
                data.main_split.splits.track();
                data.terminals.with(|panels| {
                    for (_, panel) in panels.iter() {
                        panel.tab_info.with(|info| {
                            for (_, tab) in &info.tabs {
                                tab.terminals.with(|terminals| {
                                    for (_, terminal) in terminals {
                                        terminal.current_dir.track();
                                        terminal.title.track();
                                        terminal.title_from_shell.track();
                                    }
                                });
                            }
                        });
                    }
                });

                if save_timer.get_untracked() != TimerToken::INVALID {
                    return;
                }
                let data = data.clone();
                let db = db.clone();
                let token = exec_after(Duration::from_millis(750), move |token| {
                    if save_timer.get_untracked() == token {
                        if let Err(err) = db.save_window_tab(data) {
                            tracing::error!("workspace autosave failed: {err:?}");
                        }
                        save_timer.set(TimerToken::INVALID);
                    }
                });
                save_timer.set(token);
            });
        }

        {
            let window_tab_data = window_tab_data.clone();
            cx.create_effect(move |_| {
                notification.with(|notification| {
                    let (term_id, waiting) = match notification.as_ref() {
                        Some(TermNotification::Activity { term_id }) => (term_id, false),
                        Some(TermNotification::Bell { term_id }) => (term_id, true),
                        _ => return,
                    };
                    {
                        let workspace = window_tab_data
                            .terminals
                            .with_untracked(|panels| panels.workspace_for_term(term_id));
                        let Some(workspace) = workspace else {
                            return;
                        };
                        if let Some(terminal) = window_tab_data
                            .terminals
                            .with_untracked(|panels| {
                                panels
                                    .iter()
                                    .find_map(|(_, panel)| panel.get_terminal(term_id))
                            })
                        {
                            terminal.status.set(if waiting {
                                crate::terminal::data::TerminalStatus::Waiting
                            } else {
                                crate::terminal::data::TerminalStatus::Running
                            });
                        }
                        if window_tab_data
                            .workspaces
                            .with_untracked(|set| set.active_id())
                            == Some(workspace)
                        {
                            return;
                        }
                        let first_wait = waiting
                            && !window_tab_data
                                .waiting_workspaces
                                .with_untracked(|waiting| waiting.contains(&workspace));
                        window_tab_data.busy_workspaces.update(|busy| {
                            busy.insert(workspace, true);
                        });
                        if waiting {
                            window_tab_data.waiting_workspaces.update(|waiting| {
                                waiting.insert(workspace);
                            });
                        }
                        if first_wait {
                            if let Some(name) = window_tab_data.workspaces.with_untracked(
                                |set| {
                                    set.get(workspace)
                                        .map(|workspace| workspace.name().to_string())
                                },
                            ) {
                                crate::notification::notify(
                                    "Workspace needs you",
                                    &crate::notification::waiting_body(&name),
                                );
                            }
                        }
                    }
                });
            });
        }

        {
            // Keep every workspace's bottom strip in step with its terminal panel.
            // Every close path mutates a panel's `tab_info` — the tab button, the
            // command, and a process exiting — so watching the panels covers all of
            // them, not just the ones that happen to have `WindowTabData` in scope.
            let data = window_tab_data.clone();
            cx.create_effect(move |_| {
                let panels = data.terminals.with(|panels| {
                    panels
                        .iter()
                        .map(|(workspace, panel)| {
                            let ids = panel.tab_info.with(|info| {
                                info.tabs
                                    .iter()
                                    .map(|(_, tab)| {
                                        SurfaceId::from_parts(
                                            SurfaceKind::Terminal,
                                            tab.terminal_tab_id.to_raw(),
                                        )
                                    })
                                    .collect::<Vec<_>>()
                            });
                            (workspace, ids)
                        })
                        .collect::<Vec<_>>()
                });
                data.workspaces.update(|workspaces| {
                    for (workspace, ids) in panels {
                        let Some(workspace) = workspaces.get_mut(workspace) else {
                            continue;
                        };
                        let strip = workspace.docks_mut().strip_mut(Dock::Bottom);

                        let stale = strip
                            .tabs()
                            .iter()
                            .map(|surface| surface.id())
                            .filter(|id| !ids.contains(id))
                            .collect::<Vec<_>>();
                        for id in stale {
                            strip.close(id);
                        }

                        for id in ids {
                            if !strip.contains(id) {
                                strip.push(Surface::new(
                                    id,
                                    SurfaceKind::Terminal,
                                    String::new(),
                                ));
                            }
                        }
                    }
                });
            });
        }

        {
            let focus = window_tab_data.common.focus;
            let active_editor = window_tab_data.main_split.active_editor;
            let rename_active = window_tab_data.rename.active;
            let internal_command = window_tab_data.common.internal_command;
            cx.create_effect(move |_| {
                let focus = focus.get();
                active_editor.track();
                internal_command.send(InternalCommand::ResetBlinkCursor);

                if focus != Focus::Rename && rename_active.get_untracked() {
                    rename_active.set(false);
                }
            });
        }

        {
            let window_tab_data = window_tab_data.clone();
            window_tab_data.common.lapce_command.listen(move |cmd| {
                window_tab_data.run_lapce_command(cmd);
            });
        }

        {
            let window_tab_data = window_tab_data.clone();
            window_tab_data.common.workbench_command.listen(move |cmd| {
                window_tab_data.run_workbench_command(cmd, None);
            });
        }

        {
            let window_tab_data = window_tab_data.clone();
            let internal_command = window_tab_data.common.internal_command;
            internal_command.listen(move |cmd| {
                window_tab_data.run_internal_command(cmd);
            });
        }

        {
            let window_tab_data = window_tab_data.clone();
            let notification = window_tab_data.proxy.notification;
            cx.create_effect(move |_| {
                notification.with(|rpc| {
                    if let Some(rpc) = rpc.as_ref() {
                        window_tab_data.handle_core_notification(rpc);
                    }
                });
            });
        }

        window_tab_data
    }

    pub fn reload_config(&self) {
        let db: Arc<CubiculumDb> = use_context().unwrap();

        let disabled_volts = db.get_disabled_volts().unwrap_or_default();
        let workspace_disabled_volts = db
            .get_workspace_disabled_volts(&self.workspace)
            .unwrap_or_default();
        let mut all_disabled_volts = disabled_volts;
        all_disabled_volts.extend(workspace_disabled_volts);

        let config = LapceConfig::load(
            &self.workspace,
            &all_disabled_volts,
            &self.common.window_common.extra_plugin_paths,
        );
        self.common.keypress.update(|keypress| {
            keypress.update_keymaps(&config);
        });

        let mut change_plugins = Vec::new();
        for (key, configs) in self.common.config.get_untracked().plugins.iter() {
            if config
                .plugins
                .get(key)
                .map(|x| x != configs)
                .unwrap_or_default()
            {
                change_plugins.push(key.clone());
            }
        }
        self.set_config.set(Arc::new(config.clone()));
        if !change_plugins.is_empty() {
            self.common
                .proxy
                .update_plugin_configs(config.plugins.clone());
            if config.core.auto_reload_plugin {
                let mut plugin_metas: HashMap<
                    String,
                    lapce_rpc::plugin::VoltMetadata,
                > = self
                    .plugin
                    .installed
                    .get_untracked()
                    .values()
                    .map(|x| {
                        let meta = x.meta.get_untracked();
                        (meta.name.clone(), meta)
                    })
                    .collect();
                for name in change_plugins {
                    if let Some(meta) = plugin_metas.remove(&name) {
                        self.common.proxy.reload_volt(meta);
                    } else {
                        tracing::error!("not found volt metadata of {}", name);
                    }
                }
            }
        }
    }

    pub fn run_lapce_command(&self, cmd: LapceCommand) {
        match cmd.kind {
            CommandKind::Workbench(command) => {
                self.run_workbench_command(command, cmd.data);
            }
            CommandKind::Scroll(_)
            | CommandKind::Focus(_)
            | CommandKind::Edit(_)
            | CommandKind::Move(_) => {
                if self.palette.status.get_untracked() != PaletteStatus::Inactive {
                    self.palette.run_command(&cmd, None, Modifiers::empty());
                } else if let Some(editor_data) =
                    self.main_split.active_editor.get_untracked()
                {
                    editor_data.run_command(&cmd, None, Modifiers::empty());
                } else {
                    // TODO: dispatch to current focused view?
                }
            }
            CommandKind::MotionMode(_) => {}
            CommandKind::MultiSelection(_) => {}
        }
    }

    pub fn run_workbench_command(
        &self,
        cmd: WorkbenchCommand,
        data: Option<Value>,
    ) {
        use WorkbenchCommand::*;
        match cmd {
            // ==== Modal ====
            EnableModal => {
                let internal_command = self.common.internal_command;
                internal_command.send(InternalCommand::SetModal { modal: true });
            }
            DisableModal => {
                let internal_command = self.common.internal_command;
                internal_command.send(InternalCommand::SetModal { modal: false });
            }

            // ==== Files / Folders ====
            OpenProject => {
                if !self.workspace.kind.is_remote() {
                    let window_command = self.common.window_common.window_command;
                    let mut options = FileDialogOptions::new()
                        .title("Choose a folder for the new project")
                        .select_directories();
                    if let Some(parent) =
                        self.workspace.path.as_ref().and_then(|path| path.parent())
                    {
                        options = options.force_starting_directory(parent);
                    }
                    open_file(options, move |file| {
                        if let Some(path) = file.and_then(|mut file| file.path.pop()) {
                            window_command
                                .send(WindowCommand::OpenProjectAt { path });
                        }
                    });
                }
            }
            OpenFolder => {
                if !self.workspace.kind.is_remote() {
                    let window_command = self.common.window_common.window_command;
                    let mut options = FileDialogOptions::new().title("Choose a folder").select_directories();
                    options = if let Some(parent) = self.workspace.path.as_ref().and_then(|x| x.parent()) {
                        options.force_starting_directory(parent)
                    } else {
                        options
                    };
                    open_file(options, move |file| {
                        if let Some(mut file) = file {
                            let workspace = LapceWorkspace {
                                kind: WorkspaceType::Local,
                                path: Some(if let Some(path) = file.path.pop() {
                                    path
                                } else {
                                    tracing::error!("No path");
                                    return;
                                }),
                                last_open: std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .unwrap()
                                    .as_secs(),
                            };
                            window_command
                                .send(WindowCommand::SetWorkspace { workspace });
                        }
                    });
                } else {
                    self.palette.run(PaletteKind::FileChooser);
                }
            }
            CloseFolder => {
                if !self.workspace.kind.is_remote() {
                    let window_command = self.common.window_common.window_command;
                    let workspace = LapceWorkspace {
                        kind: WorkspaceType::Local,
                        path: None,
                        last_open: 0,
                    };
                    window_command.send(WindowCommand::SetWorkspace { workspace });
                }
            }
            OpenFile => {
                if !self.workspace.kind.is_remote() {
                    let internal_command = self.common.internal_command;
                    let options = FileDialogOptions::new().title("Choose a file");
                    open_file(options, move |file| {
                        if let Some(mut file) = file {
                            internal_command.send(InternalCommand::OpenFile {
                                path: if let Some(path) = file.path.pop() {
                                    path
                                } else {
                                    tracing::error!("No path");
                                    return;
                                },
                            })
                        }
                    });
                } else { // TODO: Force only choosing files?
                    self.palette.run(PaletteKind::FileChooser);
                }
            }
            NewFile => {
                self.main_split.new_file();
            }
            RevealActiveFileInFileExplorer => {
                if let Some(editor_data) = self.main_split.active_editor.get() {
                    let doc = editor_data.doc();
                    let path = if let DocContent::File { path, .. } =
                        doc.content.get_untracked()
                    {
                        Some(path)
                    } else {
                        None
                    };
                    let Some(path) = path else { return };
                    let path = path.parent().unwrap_or(&path);

                    open_uri(path);
                }
            }

            SaveAll => {
                self.main_split.editors.with_editors_untracked(|editors| {
                    let mut paths = HashSet::new();
                    for (editor_id, editor_data) in editors.iter() {
                        // Defensive safeguard: `floem`'s `Editor::doc()` panics if the reactive scope was
                        // already destroyed. This catches "ghost" editors (like closed Settings or Plugin tabs)
                        // that leaked into the map, preventing "Save All" from crashing the entire app.
                        let doc_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            editor_data.doc()
                        }));

                        let doc = match doc_result {
                            Ok(document) => document,
                            Err(_) => {
                                tracing::warn!(
                                    "Ghost editor caught and bypassed during Save All. View ID: {:?}",
                                    editor_id
                                );
                                continue;
                            }
                        };

                        let should_save = if let DocContent::File { path, .. } =
                            doc.content.get_untracked()
                        {
                            if paths.contains(&path) {
                                false
                            } else {
                                paths.insert(path.clone());
                                true
                            }
                        } else {
                            false
                        };

                        if should_save {
                            editor_data.save(true, || {});
                        }
                    }
                });
            }

            // ==== Configuration / Info Files and Folders ====
            OpenSettings => {
                self.main_split.open_settings();
            }
            OpenSettingsFile => {
                if let Some(path) = LapceConfig::settings_file() {
                    self.main_split.jump_to_location(
                        EditorLocation {
                            path,
                            position: None,
                            scroll_offset: None,
                            ignore_unconfirmed: false,
                            same_editor_tab: false,
                        },
                        None,
                    );
                }
            }
            OpenSettingsDirectory => {
                if let Some(dir) = Directory::config_directory() {
                    open_uri(&dir);
                }
            }
            OpenThemeColorSettings => {
                self.main_split.open_theme_color_settings();
            }
            OpenKeyboardShortcuts => {
                self.main_split.open_keymap();
            }
            OpenKeyboardShortcutsFile => {
                if let Some(path) = LapceConfig::keymaps_file() {
                    self.main_split.jump_to_location(
                        EditorLocation {
                            path,
                            position: None,
                            scroll_offset: None,
                            ignore_unconfirmed: false,
                            same_editor_tab: false,
                        },
                        None,
                    );
                }
            }
            OpenLogFile => {
                if let Some(dir) = Directory::logs_directory() {
                    self.open_paths(&[PathObject::from_path(
                        dir.join(format!(
                            "lapce.{}.log",
                            chrono::prelude::Local::now().format("%Y-%m-%d")
                        )),
                        false,
                    )])
                }
            }
            OpenLogsDirectory => {
                if let Some(dir) = Directory::logs_directory() {
                    open_uri(&dir);
                }
            }
            OpenProxyDirectory => {
                if let Some(dir) = Directory::proxy_directory() {
                    open_uri(&dir);
                }
            }
            OpenThemesDirectory => {
                if let Some(dir) = Directory::themes_directory() {
                    open_uri(&dir);
                }
            }
            OpenPluginsDirectory => {
                if let Some(dir) = Directory::plugins_directory() {
                    open_uri(&dir);
                }
            }
            OpenGrammarsDirectory => {
                if let Some(dir) = Directory::grammars_directory() {
                    open_uri(&dir);
                }
            }
            OpenQueriesDirectory => {
                if let Some(dir) = Directory::queries_directory() {
                    open_uri(&dir);
                }
            }

            InstallTheme => {}
            ExportCurrentThemeSettings => {
                self.main_split.export_theme();
            }
            ToggleInlayHints => {}

            // ==== Window ====
            ReloadWindow => {
                self.common.window_common.window_command.send(
                    WindowCommand::SetWorkspace {
                        workspace: (*self.workspace).clone(),
                    },
                );
            }
            NewWindow => {
                self.common
                    .window_common
                    .window_command
                    .send(WindowCommand::NewWindow);
            }
            CloseWindow => {
                self.common
                    .window_common
                    .window_command
                    .send(WindowCommand::CloseWindow);
            }
            // ==== Window Tabs ====
            NewWindowTab => {
                self.common.window_common.window_command.send(
                    WindowCommand::NewWorkspaceTab {
                        workspace: LapceWorkspace::default(),
                        end: false,
                    },
                );
            }
            CloseWindowTab => {
                self.common
                    .window_common
                    .window_command
                    .send(WindowCommand::CloseWorkspaceTab { index: None });
            }
            NextWindowTab => {
                self.common
                    .window_common
                    .window_command
                    .send(WindowCommand::NextWorkspaceTab);
            }
            PreviousWindowTab => {
                self.common
                    .window_common
                    .window_command
                    .send(WindowCommand::PreviousWorkspaceTab);
            }

            // ==== Editor Tabs ====
            NextEditorTab => {
                if let Some(editor_tab_id) =
                    self.main_split.active_editor_tab.get_untracked()
                {
                    self.main_split.editor_tabs.with_untracked(|editor_tabs| {
                        let Some(editor_tab) = editor_tabs.get(&editor_tab_id)
                        else {
                            return;
                        };

                        let new_index = editor_tab.with_untracked(|editor_tab| {
                            if editor_tab.children.is_empty() {
                                None
                            } else if editor_tab.active
                                == editor_tab.children.len() - 1
                            {
                                Some(0)
                            } else {
                                Some(editor_tab.active + 1)
                            }
                        });

                        if let Some(new_index) = new_index {
                            editor_tab.update(|editor_tab| {
                                editor_tab.active = new_index;
                            });
                        }
                    });
                }
            }
            PreviousEditorTab => {
                if let Some(editor_tab_id) =
                    self.main_split.active_editor_tab.get_untracked()
                {
                    self.main_split.editor_tabs.with_untracked(|editor_tabs| {
                        let Some(editor_tab) = editor_tabs.get(&editor_tab_id)
                        else {
                            return;
                        };

                        let new_index = editor_tab.with_untracked(|editor_tab| {
                            if editor_tab.children.is_empty() {
                                None
                            } else if editor_tab.active == 0 {
                                Some(editor_tab.children.len() - 1)
                            } else {
                                Some(editor_tab.active - 1)
                            }
                        });

                        if let Some(new_index) = new_index {
                            editor_tab.update(|editor_tab| {
                                editor_tab.active = new_index;
                            });
                        }
                    });
                }
            }

            // ==== File Explorer ====
            FileExplorerRename => {
                self.file_explorer.rename_selected();
            }
            FileExplorerTrash => {
                self.file_explorer.trash_selected();
            }

            // ==== Terminal ====
            NewWorkspace => {
                let terminal = self.active_terminal();
                let tab = terminal.new_tab(
                    self.common
                        .config
                        .get_untracked()
                        .terminal
                        .get_default_profile(),
                );
                self.record_terminal_surface(tab.terminal_tab_id);
                if !self.panel.is_panel_visible(&PanelKind::Terminal) {
                    self.panel.show_panel(&PanelKind::Terminal);
                }
                self.common.focus.set(Focus::Panel(PanelKind::Terminal));
            }
            CloseTerminalTab => {
                let terminal = self.active_terminal();
                terminal.close_tab(None);
                self.reconcile_terminal_surfaces();
                if terminal.tab_info.with_untracked(|info| info.tabs.is_empty()) {
                    if self.panel.is_panel_visible(&PanelKind::Terminal) {
                        self.panel.hide_panel(&PanelKind::Terminal);
                    }
                    self.common.focus.set(Focus::Workbench);
                } else {
                    if !self.panel.is_panel_visible(&PanelKind::Terminal) {
                        self.panel.show_panel(&PanelKind::Terminal);
                    }
                    self.common.focus.set(Focus::Panel(PanelKind::Terminal));
                }
            }
            NextTerminalTab => {
                self.active_terminal().next_tab();
                if !self.panel.is_panel_visible(&PanelKind::Terminal) {
                    self.panel.show_panel(&PanelKind::Terminal);
                }
                self.common.focus.set(Focus::Panel(PanelKind::Terminal));
            }
            PreviousTerminalTab => {
                self.active_terminal().previous_tab();
                if !self.panel.is_panel_visible(&PanelKind::Terminal) {
                    self.panel.show_panel(&PanelKind::Terminal);
                }
                self.common.focus.set(Focus::Panel(PanelKind::Terminal));
            }

            // ==== Remote ====
            ConnectSshHost => {
                self.palette.run(PaletteKind::SshHost);
            }
            #[cfg(windows)]
            ConnectWslHost => {
                self.palette.run(PaletteKind::WslHost);
            }
            DisconnectRemote => {
                self.common.window_common.window_command.send(
                    WindowCommand::SetWorkspace {
                        workspace: LapceWorkspace {
                            kind: WorkspaceType::Local,
                            path: None,
                            last_open: 0,
                        },
                    },
                );
            }

            // ==== Palette Commands ====
            PaletteHelp => self.palette.run(PaletteKind::PaletteHelp),
            PaletteHelpAndFile => self.palette.run(PaletteKind::HelpAndFile),
            PaletteLine => {
                self.palette.run(PaletteKind::Line);
            }
            Palette => {
                self.palette.run(PaletteKind::File);
            },
            PaletteSymbol => {
                self.palette.run(PaletteKind::DocumentSymbol);
            }
            PaletteWorkspaceSymbol => {}
            PaletteCommand => {
                self.palette.run(PaletteKind::Command);
            }
            PaletteWorkspace => {
                self.palette.run(PaletteKind::Workspace);
            }
            PaletteRunAndDebug => {
                self.palette.run(PaletteKind::RunAndDebug);
            }
            PaletteSCMReferences => {
                self.palette.run(PaletteKind::SCMReferences);
            }
            ChangeColorTheme => {
                self.palette.run(PaletteKind::ColorTheme);
            }
            ChangeIconTheme => {
                self.palette.run(PaletteKind::IconTheme);
            }
            ChangeFileLanguage => {
                self.palette.run(PaletteKind::Language);
            }
            ChangeFileLineEnding => {
                self.palette.run(PaletteKind::LineEnding);
            }
            DiffFiles => self.palette.run(PaletteKind::DiffFiles),

            // ==== Running / Debugging ====
            RunAndDebugRestart => {
                let terminal = self.active_terminal();
                let active_term = terminal.debug.active_term.get_untracked();
                if let Some(is_debug) = active_term
                    .and_then(|term_id| terminal.restart_run_debug(term_id))
                {
                    self.panel.show_panel(&PanelKind::Terminal);
                    if is_debug {
                        self.panel.show_panel(&PanelKind::Debug);
                    }
                } else {
                    self.palette.run(PaletteKind::RunAndDebug);
                }
            }
            RunAndDebugStop => {
                let terminal = self.active_terminal();
                let active_term = terminal.debug.active_term.get_untracked();
                if let Some(term_id) = active_term {
                    terminal.stop_run_debug(term_id);
                }
            }

            // ==== UI ====
            ZoomIn => {
                let mut scale =
                    self.common.window_common.window_scale.get_untracked();
                scale += 0.1;
                if scale > 4.0 {
                    scale = 4.0
                }
                self.common.window_common.window_scale.set(scale);

                LapceConfig::update_file(
                    "ui",
                    "scale",
                    toml_edit::Value::from(scale),
                );
            }
            ZoomOut => {
                let mut scale =
                    self.common.window_common.window_scale.get_untracked();
                scale -= 0.1;
                if scale < 0.1 {
                    scale = 0.1
                }
                self.common.window_common.window_scale.set(scale);

                LapceConfig::update_file(
                    "ui",
                    "scale",
                    toml_edit::Value::from(scale),
                );
            }
            ZoomReset => {
                self.common.window_common.window_scale.set(1.0);

                LapceConfig::update_file(
                    "ui",
                    "scale",
                    toml_edit::Value::from(1.0),
                );
            }

            AddWorkspace => {
                let Some(project) = self.projects.get_untracked().active_id() else {
                    return;
                };
                let mut set = self.workspaces.get_untracked();
                let number = set
                    .workspaces()
                    .iter()
                    .filter(|workspace| workspace.project() == project)
                    .count()
                    + 1;
                let workspace = set.open(project, format!("workspace {number}"));
                set.set_active(workspace);
                self.workspaces.set(set);
                self.activate_workspace(workspace);
            }

            SwitchWorkspace1 => self.switch_workspace_index(0),
            SwitchWorkspace2 => self.switch_workspace_index(1),
            SwitchWorkspace3 => self.switch_workspace_index(2),
            SwitchWorkspace4 => self.switch_workspace_index(3),
            SwitchWorkspace5 => self.switch_workspace_index(4),
            SwitchWorkspace6 => self.switch_workspace_index(5),
            SwitchWorkspace7 => self.switch_workspace_index(6),
            SwitchWorkspace8 => self.switch_workspace_index(7),
            SwitchWorkspace9 => self.switch_workspace_index(8),
            SwitchProject1 => self.switch_project_index(0),
            SwitchProject2 => self.switch_project_index(1),
            SwitchProject3 => self.switch_project_index(2),
            SwitchProject4 => self.switch_project_index(3),
            SwitchProject5 => self.switch_project_index(4),
            SwitchProject6 => self.switch_project_index(5),
            SwitchProject7 => self.switch_project_index(6),
            SwitchProject8 => self.switch_project_index(7),
            SwitchProject9 => self.switch_project_index(8),
            CloseProject => {
                if let Some(project) =
                    self.projects.with_untracked(|manager| manager.active_id())
                {
                    self.close_project(project);
                }
            }
            CloseWorkspace => {
                if let Some(workspace) =
                    self.workspaces.with_untracked(|set| set.active_id())
                {
                    self.close_workspace(workspace);
                }
            }
            NextBusyWorkspace => self.jump_to_busy_workspace(),
            PreviousTerminalPrompt => {
                self.active_terminal()
                    .jump_to_prompt(SearchDirection::Backward);
            }
            NextTerminalPrompt => {
                self.active_terminal().jump_to_prompt(SearchDirection::Forward);
            }
            SearchTerminal => {
                let terminal = self.active_terminal();
                let terminal = terminal.tab_info.with_untracked(|info| {
                    info.tabs
                        .get(info.active)
                        .and_then(|(_, tab)| tab.active_terminal(false))
                });
                if let Some(terminal) = terminal {
                    self.rename.start_search(move |query, backward| {
                        terminal.search(
                            &query,
                            if backward {
                                SearchDirection::Backward
                            } else {
                                SearchDirection::Forward
                            },
                        );
                    });
                }
            }
            NextWorkspace => self.cycle_workspace(true),
            PreviousWorkspace => self.cycle_workspace(false),
            MoveEditorRight => {
                self.move_editor_to_dock(Dock::Right);
            }
            ToggleFilesOpenRight => {
                self.panel.files_open_right.update(|on| *on = !*on);
            }
            MoveEditorStage => {
                self.move_editor_to_dock(Dock::Stage);
            }
            MoveTerminalStage => {
                self.move_terminal_to_stage();
            }
            MoveTerminalRight => {
                self.panel.terminal_in_stage.set(false);
                self.panel.move_panel_to_position(
                    PanelKind::Terminal,
                    &crate::panel::position::PanelPosition::RightTop,
                );
                self.panel.show_panel(&PanelKind::Terminal);
                self.sync_terminal_dock();
                self.capture_active_layout();
            }
            MoveTerminalBottom => {
                self.panel.terminal_in_stage.set(false);
                self.panel.move_panel_to_position(
                    PanelKind::Terminal,
                    &crate::panel::position::PanelPosition::BottomLeft,
                );
                self.panel.show_panel(&PanelKind::Terminal);
                self.sync_terminal_dock();
                self.capture_active_layout();
            }
            ResetLayout => {
                self.panel.reset_layout();
                self.sync_terminal_dock();
                self.capture_active_layout();
                let terminal = self.active_terminal();
                terminal.ensure_tab(
                    self.common
                        .config
                        .get_untracked()
                        .terminal
                        .get_default_profile(),
                );
            }
            ToggleBottomScope => {
                // Style-only: the workbench reads this value to set the bottom inset
                // and the right column's reserve, so terminal views are not rebuilt.
                let mut set = self.workspaces.get_untracked();
                if let Some(workspace) = set.active_id() {
                    if let Some(workspace) = set.get_mut(workspace) {
                        workspace.docks_mut().toggle_bottom_scope();
                    }
                }
                self.workspaces.set(set);
            }

            ToggleMaximizedPanel => {
                if let Some(data) = data {
                    if let Ok(kind) = serde_json::from_value::<PanelKind>(data) {
                        self.panel.toggle_maximize(&kind);
                    }
                } else {
                    self.panel.toggle_active_maximize();
                }
            }
            HidePanel => {
                if let Some(data) = data {
                    if let Ok(kind) = serde_json::from_value::<PanelKind>(data) {
                        self.hide_panel(kind);
                    }
                }
            }
            ShowPanel => {
                if let Some(data) = data {
                    if let Ok(kind) = serde_json::from_value::<PanelKind>(data) {
                        self.show_panel(kind);
                    }
                }
            }
            TogglePanelFocus => {
                if let Some(data) = data {
                    if let Ok(kind) = serde_json::from_value::<PanelKind>(data) {
                        self.toggle_panel_focus(kind);
                    }
                }
            }
            TogglePanelVisual => {
                if let Some(data) = data {
                    if let Ok(kind) = serde_json::from_value::<PanelKind>(data) {
                        self.toggle_panel_visual(kind);
                    }
                }
            }
            TogglePanelLeftVisual => {
                self.toggle_container_visual(&PanelContainerPosition::Left);
            }
            TogglePanelRightVisual => {
                self.toggle_container_visual(&PanelContainerPosition::Right);
            }
            TogglePanelBottomVisual => {
                self.toggle_container_visual(&PanelContainerPosition::Bottom);
            }
            ToggleTerminalFocus => {
                self.toggle_panel_focus(PanelKind::Terminal);
            }
            ToggleSourceControlFocus => {
                self.toggle_panel_focus(PanelKind::SourceControl);
            }
            TogglePluginFocus => {
                self.toggle_panel_focus(PanelKind::Plugin);
            }
            ToggleFileExplorerFocus => {
                self.toggle_panel_focus(PanelKind::FileExplorer);
            }
            ToggleProblemFocus => {
                self.toggle_panel_focus(PanelKind::Problem);
            }
            ToggleSearchFocus => {
                self.toggle_panel_focus(PanelKind::Search);
            }
            ToggleTerminalVisual => {
                self.toggle_panel_visual(PanelKind::Terminal);
            }
            ToggleSourceControlVisual => {
                self.toggle_panel_visual(PanelKind::SourceControl);
            }
            TogglePluginVisual => {
                self.toggle_panel_visual(PanelKind::Plugin);
            }
            ToggleFileExplorerVisual => {
                self.toggle_panel_visual(PanelKind::FileExplorer);
            }
            ToggleProblemVisual => {
                self.toggle_panel_visual(PanelKind::Problem);
            }
            ToggleDebugVisual => {
                self.toggle_panel_visual(PanelKind::Debug);
            }
            ToggleSearchVisual => {
                self.toggle_panel_visual(PanelKind::Search);
            }
            FocusEditor => {
                self.common.focus.set(Focus::Workbench);
            }
            FocusTerminal => {
                self.common.focus.set(Focus::Panel(PanelKind::Terminal));
            }
            OpenUIInspector => {
                self.common.view_id.get_untracked().inspect();
            }
            ShowEnvironment => {
                self.main_split.show_env();
            }

            // ==== Source Control ====
            SourceControlInit => {
                self.proxy.proxy_rpc.git_init();
            }
            CheckoutReference => match data {
                Some(reference) => {
                    if let Some(reference) = reference.as_str() {
                        self.proxy.proxy_rpc.git_checkout(reference.to_string());
                    }
                }
                None => error!("No ref provided"),
            },
            SourceControlCommit => {
                self.source_control.commit();
            }
            SourceControlCopyActiveFileRemoteUrl => {}
            SourceControlDiscardActiveFileChanges => {}
            SourceControlDiscardTargetFileChanges => {
                if let Some(diff) = data
                    .and_then(|data| serde_json::from_value::<FileDiff>(data).ok())
                {
                    match diff {
                        FileDiff::Added(path) => {
                            self.common.proxy.trash_path(path, Box::new(|_| {}));
                        }
                        FileDiff::Modified(path) | FileDiff::Deleted(path) => {
                            self.common.proxy.git_discard_files_changes(vec![path]);
                        }
                        FileDiff::Renamed(old_path, new_path) => {
                            self.common
                                .proxy
                                .git_discard_files_changes(vec![old_path]);
                            self.common.proxy.trash_path(new_path, Box::new(|_| {}));
                        }
                    }
                }
            }
            SourceControlDiscardWorkspaceChanges => {}

            // ==== UI ====
            ShowAbout => {
                self.about_data.open();
            }

            // ==== Updating ====
            RestartToUpdate => {
                if let Some(release) = self
                    .common
                    .window_common
                    .latest_release
                    .get_untracked()
                    .as_ref()
                {
                    let release = release.clone();
                    let update_in_progress = self.update_in_progress;
                    let has_update = crate::update::tracking_channel(
                        meta::RELEASE,
                        self.common.config.get_untracked().update.channel,
                    )
                    .is_some_and(|channel| {
                        crate::update::update_version(
                            &release,
                            meta::VERSION,
                            channel.release_type(),
                        )
                        .is_some()
                    });
                    if has_update {
                        if let Ok(process_path) = env::current_exe() {
                            update_in_progress.set(true);
                            let send = create_ext_action(
                                self.common.scope,
                                move |_started| {
                                    update_in_progress.set(false);
                                },
                            );
                            std::thread::Builder::new().name("RestartToUpdate".to_owned()).spawn(move || {
                                let do_update = || -> anyhow::Result<()> {
                                    let src =
                                        crate::update::download_release(&release)?;

                                    let path =
                                        crate::update::extract(&src, &process_path)?;

                                    crate::update::restart(&path)?;

                                    Ok(())
                                };

                                if let Err(err) = do_update() {
                                    error!("Failed to update: {err}");
                                }

                                send(false);
                            }).unwrap();
                        }
                    }
                }
            }

            // ==== Movement ====
            #[cfg(target_os = "macos")]
            InstallToPATH => {
                self.common.internal_command.send(
                    InternalCommand::ExecuteProcess {
                        program: String::from("osascript"),
                        arguments: vec![String::from("-e"), format!(r#"do shell script "ln -sf '{}' /usr/local/bin/cubiculumcode" with administrator privileges"#, std::env::args().next().unwrap())],
                    }
                )
            }
            #[cfg(target_os = "macos")]
            UninstallFromPATH => {
                self.common.internal_command.send(
                    InternalCommand::ExecuteProcess {
                        program: String::from("osascript"),
                        arguments: vec![String::from("-e"), String::from(r#"do shell script "rm /usr/local/bin/cubiculumcode" with administrator privileges"#)],
                    }
                )
            }
            JumpLocationForward => {
                self.main_split.jump_location_forward(false);
            }
            JumpLocationBackward => {
                self.main_split.jump_location_backward(false);
            }
            JumpLocationForwardLocal => {
                self.main_split.jump_location_forward(true);
            }
            JumpLocationBackwardLocal => {
                self.main_split.jump_location_backward(true);
            }
            NextError => {
                self.main_split.next_error();
            }
            PreviousError => {}
            Quit => {
                floem::quit_app();
            }
            RevealInPanel => {
                if let Some(editor_data) =
                    self.main_split.active_editor.get_untracked()
                {
                    self.show_panel(PanelKind::FileExplorer);
                    self.panel
                        .section_open(PanelSection::FileExplorer).update(|x| {
                        *x = true;
                    });
                    if let DocContent::File {path, ..} = editor_data.doc().content.get_untracked() {
                        self.file_explorer.reveal_in_file_tree(path);
                    }
                }
            }
            SourceControlOpenActiveFileRemoteUrl => {
                if let Some(editor_data) =
                    self.main_split.active_editor.get_untracked()
                {
                    if let DocContent::File {path, ..} = editor_data.doc().content.get_untracked() {
                        let offset = editor_data.cursor().with_untracked(|c| c.offset());
                        let line = editor_data.doc()
                            .buffer
                            .with_untracked(|buffer| buffer.line_of_offset(offset));
                        self.common.proxy.git_get_remote_file_url(
                            path,
                            create_ext_action(self.scope, move |result| {
                                if let Ok(ProxyResponse::GitGetRemoteFileUrl {
                                              file_url
                                          }) = result
                                {
                                    if let Err(err) = open::that(format!("{}#L{}", file_url, line)) {
                                        error!("Failed to open file in github: {}",  err);
                                    }
                                }
                            }),
                        );

                    }
                }
            }
            RevealInFileExplorer => {
                if let Some(editor_data) =
                    self.main_split.active_editor.get_untracked()
                {
                    if let DocContent::File {path, ..} = editor_data.doc().content.get_untracked() {
                        let path = path.parent().unwrap_or(&path);
                        if !path.exists() {
                            return;
                        }
                        if let Err(err) = open::that(path) {
                            error!(
                            "Failed to reveal file in system file explorer: {}",
                            err
                        );
                        }
                    }
                }
            }
            ShowCallHierarchy => {
                if let Some(editor_data) =
                    self.main_split.active_editor.get_untracked()
                {
                    editor_data.call_hierarchy(self.clone());
                }
            }
            FindReferences => {
                if let Some(editor_data) =
                    self.main_split.active_editor.get_untracked()
                {
                    editor_data.find_reference(self.clone());
                }
            }
            GoToImplementation => {
                if let Some(editor_data) =
                    self.main_split.active_editor.get_untracked()
                {
                    editor_data.go_to_implementation(self.clone());
                }
            }
            RunInTerminal => {
                if let Some(editor_data) =
                    self.main_split.active_editor.get_untracked()
                {
                    let name = editor_data.word_at_cursor();
                    if !name.is_empty() {
                        let mut args_str = name.split(" ");
                        let program = args_str.next().map(|x| x.to_string()).unwrap();
                        let args: Vec<String> = args_str.map(|x| x.to_string()).collect();
                        let args = if args.is_empty() {
                            None
                        } else {
                            Some(args)
                        };

                        let config = RunDebugConfig {
                            ty: None,
                            name,
                            program,
                            args,
                            cwd: None,
                            env: None,
                            prelaunch: None,
                            debug_command: None,
                            dap_id: Default::default(),
                            tracing_output: false,
                            config_source: ConfigSource::RunInTerminal,
                        };
                        self.common
                            .internal_command
                            .send(InternalCommand::RunAndDebug { mode: RunDebugMode::Run, config });
                    }
                }
            }
            GoToLocation => {
                if let Some(editor_data) =
                    self.main_split.active_editor.get_untracked()
                {
                    let doc = editor_data.doc();
                    let path = match if doc.loaded() {
                        doc.content.with_untracked(|c| c.path().cloned())
                    } else {
                        None
                    } {
                        Some(path) => path,
                        None => return,
                    };
                    let offset = editor_data.cursor().with_untracked(|c| c.offset());
                    let internal_command = self.common.internal_command;

                    internal_command.send(InternalCommand::MakeConfirmed);
                    internal_command.send(InternalCommand::GoToLocation { location: EditorLocation {
                        path,
                        position: Some(EditorPosition::Offset(offset)),
                        scroll_offset: None,
                        ignore_unconfirmed: false,
                        same_editor_tab: false,
                    } });
                }
            }
            AddRunDebugConfig => {
                if let Some(editor_data) =
                    self.main_split.active_editor.get_untracked()
                {
                    editor_data.receive_char(DEFAULT_RUN_TOML);
                }
            }

            JumpHighlightNext => {
                if let Some(editor_data) =
                    self.main_split.active_editor.get_untracked()
                {
                    editor_data.jump_highlight(InlineFindDirection::Right);
                }
            }
            JumpHighlightPrev => {
                if let Some(editor_data) =
                    self.main_split.active_editor.get_untracked()
                {
                    editor_data.jump_highlight(InlineFindDirection::Left);
                }
            }
        }
    }

    pub fn run_internal_command(&self, cmd: InternalCommand) {
        let cx = self.scope;
        match cmd {
            InternalCommand::ReloadConfig => {
                self.reload_config();
            }
            InternalCommand::UpdateLogLevel { level } => {
                // TODO: implement logging panel, runtime log level change
                debug!("{level}");
            }
            InternalCommand::MakeConfirmed => {
                if let Some(editor) = self.main_split.active_editor.get_untracked() {
                    editor.confirmed.set(true);
                }
            }
            InternalCommand::OpenFile { path } => {
                if self.panel.files_open_right.get_untracked() {
                    self.run_workbench_command(WorkbenchCommand::MoveEditorRight, None);
                }
                self.main_split.jump_to_location(
                    EditorLocation {
                        path,
                        position: None,
                        scroll_offset: None,
                        ignore_unconfirmed: false,
                        same_editor_tab: false,
                    },
                    None,
                );
            }
            InternalCommand::OpenAndConfirmedFile { path } => {
                self.main_split.jump_to_location(
                    EditorLocation {
                        path,
                        position: None,
                        scroll_offset: None,
                        ignore_unconfirmed: false,
                        same_editor_tab: false,
                    },
                    None,
                );
                if let Some(editor) = self.main_split.active_editor.get_untracked() {
                    editor.confirmed.set(true);
                }
            }
            InternalCommand::OpenFileInNewTab { path } => {
                self.main_split.jump_to_location(
                    EditorLocation {
                        path,
                        position: None,
                        scroll_offset: None,
                        ignore_unconfirmed: true,
                        same_editor_tab: false,
                    },
                    None,
                );
            }
            InternalCommand::OpenFileChanges { path } => {
                self.main_split.open_file_changes(path);
            }
            InternalCommand::ReloadFileExplorer => {
                self.file_explorer.reload();
            }
            InternalCommand::TestPathCreation { new_path } => {
                let naming = self.file_explorer.naming;

                let send = create_ext_action(
                    self.scope,
                    move |response: Result<ProxyResponse, RpcError>| match response {
                        Ok(_) => {
                            naming.update(Naming::set_ok);
                        }
                        Err(err) => {
                            naming.update(|naming| naming.set_err(err.message));
                        }
                    },
                );

                self.common.proxy.test_create_at_path(new_path, send);
            }
            InternalCommand::FinishRenamePath {
                current_path,
                new_path,
            } => {
                let send_current_path = current_path.clone();
                let send_new_path = new_path.clone();
                let file_explorer = self.file_explorer.clone();
                let editors = self.main_split.editors;

                let send = create_ext_action(
                    self.scope,
                    move |response: Result<ProxyResponse, RpcError>| match response {
                        Ok(response) => {
                            // Get the canonicalized new path from the proxy.
                            let new_path =
                                if let ProxyResponse::CreatePathResponse { path } =
                                    response
                                {
                                    path
                                } else {
                                    send_new_path
                                };

                            // If the renamed item is a file, update any editors the file is open
                            // in to use the new path.
                            // If the renamed item is a directory, update any editors in which a
                            // file the renamed directory is an ancestor of is open to use the
                            // file's new path.
                            let renamed_editors_content: Vec<_> = editors
                                .with_editors_untracked(|editors| {
                                    editors
                                        .values()
                                        .map(|editor| editor.doc().content)
                                        .filter(|content| {
                                            content.with_untracked(|content| {
                                                match content {
                                                    DocContent::File {
                                                        path,
                                                        ..
                                                    } => path.starts_with(
                                                        &send_current_path,
                                                    ),
                                                    _ => false,
                                                }
                                            })
                                        })
                                        .collect()
                                });

                            for content in renamed_editors_content {
                                content.update(|content| {
                                    if let DocContent::File { path, .. } = content {
                                        if let Ok(suffix) =
                                            path.strip_prefix(&send_current_path)
                                        {
                                            *path = new_path.join(suffix);
                                        }
                                    }
                                });
                            }

                            file_explorer.reload();
                            file_explorer.naming.set(Naming::None);
                        }
                        Err(err) => {
                            file_explorer
                                .naming
                                .update(|naming| naming.set_err(err.message));
                        }
                    },
                );

                self.file_explorer.naming.update(Naming::set_pending);
                self.common
                    .proxy
                    .rename_path(current_path.clone(), new_path, send);
            }
            InternalCommand::FinishNewNode { is_dir, path } => {
                let file_explorer = self.file_explorer.clone();
                let internal_command = self.common.internal_command;

                let send = create_ext_action(
                    self.scope,
                    move |response: Result<ProxyResponse, RpcError>| {
                        match response {
                            Ok(response) => {
                                file_explorer.reload();
                                file_explorer.naming.set(Naming::None);

                                // Open a new file in the editor
                                if let ProxyResponse::CreatePathResponse { path } =
                                    response
                                {
                                    if !is_dir {
                                        internal_command.send(
                                            InternalCommand::OpenFile { path },
                                        );
                                    }
                                }
                            }
                            Err(err) => {
                                file_explorer
                                    .naming
                                    .update(|naming| naming.set_err(err.message));
                            }
                        }
                    },
                );

                self.file_explorer.naming.update(Naming::set_pending);
                if is_dir {
                    self.common.proxy.create_directory(path, send);
                } else {
                    self.common.proxy.create_file(path, send);
                }
            }
            InternalCommand::FinishDuplicate { source, path } => {
                let file_explorer = self.file_explorer.clone();

                let send = create_ext_action(
                    self.scope,
                    move |response: Result<_, RpcError>| {
                        if let Err(err) = response {
                            file_explorer
                                .naming
                                .update(|naming| naming.set_err(err.message));
                        } else {
                            file_explorer.reload();
                            file_explorer.naming.set(Naming::None);
                        }
                    },
                );

                self.file_explorer.naming.update(Naming::set_pending);
                self.common.proxy.duplicate_path(source, path, send);
            }
            InternalCommand::GoToLocation { location } => {
                self.main_split.go_to_location(location, None);
            }
            InternalCommand::JumpToLocation { location } => {
                self.main_split.jump_to_location(location, None);
            }
            InternalCommand::PaletteReferences { references } => {
                self.palette.references.set(references);
                self.palette.run(PaletteKind::Reference);
            }
            InternalCommand::Split {
                direction,
                editor_tab_id,
            } => {
                self.main_split.split(direction, editor_tab_id);
            }
            InternalCommand::SplitMove {
                direction,
                editor_tab_id,
            } => {
                self.main_split.split_move(direction, editor_tab_id);
            }
            InternalCommand::SplitExchange { editor_tab_id } => {
                self.main_split.split_exchange(editor_tab_id);
            }
            InternalCommand::EditorTabClose { editor_tab_id } => {
                self.main_split.editor_tab_close(editor_tab_id);
            }
            InternalCommand::EditorTabChildClose {
                editor_tab_id,
                child,
            } => {
                self.main_split
                    .editor_tab_child_close(editor_tab_id, child, false);
            }
            InternalCommand::EditorTabCloseByKind {
                editor_tab_id,
                child,
                kind,
            } => {
                self.main_split.editor_tab_child_close_by_kind(
                    editor_tab_id,
                    child,
                    kind,
                );
            }
            InternalCommand::ShowCodeActions {
                offset,
                mouse_click,
                plugin_id,
                code_actions,
            } => {
                let mut code_action = self.code_action.get_untracked();
                code_action.show(plugin_id, code_actions, offset, mouse_click);
                self.code_action.set(code_action);
            }
            InternalCommand::RunCodeAction { plugin_id, action } => {
                self.main_split.run_code_action(plugin_id, action);
            }
            InternalCommand::ApplyWorkspaceEdit { edit } => {
                self.main_split.apply_workspace_edit(&edit);
            }
            InternalCommand::SaveJumpLocation {
                path,
                offset,
                scroll_offset,
            } => {
                self.main_split
                    .save_jump_location(path, offset, scroll_offset);
            }
            InternalCommand::NewTerminal { profile } => {
                let terminal = self.active_terminal();
                let tab = terminal.new_tab(profile);
                self.record_terminal_surface(tab.terminal_tab_id);
            }
            InternalCommand::NewTerminalInDock { profile, dock } => {
                let terminal = self.active_terminal();
                let tab = terminal.new_tab(profile);
                let id = crate::terminal::panel::TerminalTabInfo::surface_id(&tab);
                self.record_terminal_surface(tab.terminal_tab_id);
                // The record goes down first: the move reads the strips, and a tab that is
                // not in one yet has no place to come from.
                self.move_terminal_tab_to_dock(id, dock);
            }
            InternalCommand::SplitTerminal { term_id, axis } => {
                self.active_terminal().split(term_id, axis);
            }
            InternalCommand::SplitTerminalNext { term_id } => {
                self.active_terminal().split_next(term_id);
            }
            InternalCommand::SplitTerminalPrevious { term_id } => {
                self.active_terminal().split_previous(term_id);
            }
            InternalCommand::SplitTerminalExchange { term_id } => {
                self.active_terminal().split_exchange(term_id);
            }
            InternalCommand::CloseTerminal { term_id } => {
                self.active_terminal().close_terminal(&term_id);
                self.reconcile_terminal_surfaces();
            }
            InternalCommand::ForceCloseTerminal { term_id } => {
                self.active_terminal().force_close_terminal(&term_id);
                self.reconcile_terminal_surfaces();
            }
            InternalCommand::ForceCloseTerminalTab { terminal_tab_id } => {
                let terminal = self.active_terminal();
                terminal.force_close_tab(terminal_tab_id);
                self.reconcile_terminal_surfaces();
                if terminal.tab_info.with_untracked(|info| info.tabs.is_empty()) {
                    if self.panel.is_panel_visible(&PanelKind::Terminal) {
                        self.panel.hide_panel(&PanelKind::Terminal);
                    }
                    self.common.focus.set(Focus::Workbench);
                } else if !self.panel.is_panel_visible(&PanelKind::Terminal) {
                    self.panel.show_panel(&PanelKind::Terminal);
                    self.common.focus.set(Focus::Panel(PanelKind::Terminal));
                }
            }
            InternalCommand::RunAndDebug { mode, config } => {
                self.run_and_debug(cx, &mode, &config);
            }
            InternalCommand::StartRename {
                path,
                placeholder,
                position,
                start,
            } => {
                self.rename.start(path, placeholder, start, position);
            }
            InternalCommand::Search { pattern } => {
                self.main_split.set_find_pattern(pattern);
            }
            InternalCommand::FindEditorReceiveChar { s } => {
                self.main_split.find_editor.receive_char(&s);
            }
            InternalCommand::ReplaceEditorReceiveChar { s } => {
                self.main_split.replace_editor.receive_char(&s);
            }
            InternalCommand::FindEditorCommand {
                command,
                count,
                mods,
            } => {
                self.main_split
                    .find_editor
                    .run_command(&command, count, mods);
            }
            InternalCommand::ReplaceEditorCommand {
                command,
                count,
                mods,
            } => {
                self.main_split
                    .replace_editor
                    .run_command(&command, count, mods);
            }
            InternalCommand::FocusEditorTab { editor_tab_id } => {
                self.main_split.active_editor_tab.set(Some(editor_tab_id));
            }
            InternalCommand::SetColorTheme { name, save } => {
                if save {
                    // The config file is watched
                    LapceConfig::update_file(
                        "core",
                        "color-theme",
                        toml_edit::Value::from(name),
                    );
                } else {
                    let mut new_config = self.common.config.get_untracked();
                    Arc::make_mut(&mut new_config)
                        .set_color_theme(&self.workspace, &name);
                    self.set_config.set(new_config);
                }
            }
            InternalCommand::SetIconTheme { name, save } => {
                if save {
                    // The config file is watched
                    LapceConfig::update_file(
                        "core",
                        "icon-theme",
                        toml_edit::Value::from(name),
                    );
                } else {
                    let mut new_config = self.common.config.get_untracked();
                    Arc::make_mut(&mut new_config)
                        .set_icon_theme(&self.workspace, &name);
                    self.set_config.set(new_config);
                }
            }
            InternalCommand::SetModal { modal } => {
                LapceConfig::update_file(
                    "core",
                    "modal",
                    toml_edit::Value::from(modal),
                );
            }
            InternalCommand::OpenWebUri { uri } => {
                if !uri.is_empty() {
                    match open::that(&uri) {
                        Ok(_) => {
                            trace!(TraceLevel::TRACE, "opened web uri: {uri:?}");
                        }
                        Err(e) => {
                            trace!(
                                TraceLevel::ERROR,
                                "failed to open web uri: {uri:?}, error: {e}"
                            );
                        }
                    }
                }
            }
            InternalCommand::ShowAlert {
                title,
                msg,
                buttons,
            } => {
                self.show_alert(title, msg, buttons);
            }
            InternalCommand::HideAlert => {
                self.alert_data.active.set(false);
            }
            InternalCommand::SaveScratchDoc { doc } => {
                self.main_split.save_scratch_doc(doc);
            }
            InternalCommand::SaveScratchDoc2 { doc } => {
                self.main_split.save_scratch_doc2(doc);
            }
            InternalCommand::UpdateProxyStatus { status } => {
                self.common.proxy_status.set(Some(status));
            }
            InternalCommand::DapFrameScopes { dap_id, frame_id } => {
                self.active_terminal().dap_frame_scopes(dap_id, frame_id);
            }
            InternalCommand::OpenVoltView { volt_id } => {
                self.main_split.open_volt_view(volt_id);
            }
            InternalCommand::ResetBlinkCursor => {
                // All the editors share the blinking information and logic, so we can just reset
                // one of them.
                if let Some(e_data) = self.main_split.active_editor.get_untracked() {
                    e_data.editor.cursor_info.reset();
                }
            }
            InternalCommand::OpenDiffFiles {
                left_path,
                right_path,
            } => self.main_split.open_diff_files(left_path, right_path),
            InternalCommand::ExecuteProcess { program, arguments } => {
                let mut cmd = match std::process::Command::new(program)
                    .args(arguments)
                    .spawn()
                {
                    Ok(v) => v,
                    Err(e) => {
                        return event!(Level::ERROR, "Failed to spawn process: {e}");
                    }
                };

                match cmd.wait() {
                    Ok(v) => event!(Level::TRACE, "Process exited with status {v}"),
                    Err(e) => {
                        event!(Level::ERROR, "Process exited with an error: {e}")
                    }
                };
            }
            InternalCommand::ClearTerminalBuffer {
                view_id,
                tab_index,
                terminal_index,
            } => {
                let Some(tab) = self.active_terminal().tab_info.with_untracked(|x| {
                    x.tabs.iter().find_map(|(index, data)| {
                        if index.get_untracked() == tab_index {
                            Some(data.clone())
                        } else {
                            None
                        }
                    })
                }) else {
                    error!("could not find terminal tab data: index={tab_index}");
                    return;
                };
                let Some(raw) = tab.terminals.with_untracked(|x| {
                    x.iter().find_map(|(index, data)| {
                        if index.get_untracked() == terminal_index {
                            Some(data.raw.get_untracked())
                        } else {
                            None
                        }
                    })
                }) else {
                    error!("could not find terminal data: index={terminal_index}");
                    return;
                };
                raw.write().term.reset_state();
                view_id.request_paint();
            }
            InternalCommand::StopTerminal { term_id } => {
                if let Some(terminal) = self.terminal_for_term(&term_id) {
                    terminal.stop_run_debug(term_id);
                }
            }
            InternalCommand::RestartTerminal { term_id } => {
                let panel = self.terminal_for_term(&term_id);
                if let Some(is_debug) = panel
                    .as_ref()
                    .and_then(|terminal| terminal.restart_run_debug(term_id))
                {
                    self.panel.show_panel(&PanelKind::Terminal);
                    if is_debug {
                        self.panel.show_panel(&PanelKind::Debug);
                    }
                } else {
                    self.palette.run(PaletteKind::RunAndDebug);
                }
            }
            InternalCommand::CallHierarchyIncoming { item_id } => {
                self.call_hierarchy_incoming(item_id);
            }
        }
    }

    /// A hidden workspace that exits non-zero gets one desktop notification. A missing
    /// code is not treated as a failure: closing a terminal can end its PTY without a
    /// code, and that should not raise a warning.
    fn notify_background_exit(&self, term_id: &TermId, exit_code: Option<i32>) {
        let Some(code) = exit_code.filter(|code| *code != 0) else {
            return;
        };
        let workspace = self
            .terminals
            .with_untracked(|panels| panels.workspace_for_term(term_id));
        let Some(workspace) = workspace else {
            return;
        };
        if self.workspaces.with_untracked(|set| set.active_id()) == Some(workspace) {
            return;
        }
        if let Some(name) = self.workspaces.with_untracked(|set| {
            set.get(workspace)
                .map(|workspace| workspace.name().to_string())
        }) {
            crate::notification::notify(
                "Workspace exited",
                &crate::notification::exit_body(&name, code),
            );
        }
    }

    fn handle_core_notification(&self, rpc: &CoreNotification) {
        let cx = self.scope;
        match rpc {
            CoreNotification::ProxyStatus { status } => {
                self.common.proxy_status.set(Some(status.to_owned()));
            }
            CoreNotification::DiffInfo { diff } => {
                self.source_control.branch.set(diff.head.clone());
                self.source_control
                    .branches
                    .set(diff.branches.iter().cloned().collect());
                self.source_control
                    .tags
                    .set(diff.tags.iter().cloned().collect());
                self.source_control.file_diffs.update(|file_diffs| {
                    *file_diffs = diff
                        .diffs
                        .iter()
                        .cloned()
                        .map(|diff| {
                            let checked =
                                file_diffs.get(diff.path()).is_none_or(|(_, c)| *c);
                            (diff.path().clone(), (diff, checked))
                        })
                        .collect();
                });

                let docs = self.main_split.docs.get_untracked();
                for (_, doc) in docs {
                    doc.retrieve_head();
                }
            }
            CoreNotification::CompletionResponse {
                request_id,
                input,
                resp,
                plugin_id,
            } => {
                self.common.completion.update(|completion| {
                    completion.receive(*request_id, input, resp, *plugin_id);
                });

                let completion = self.common.completion.get_untracked();
                let editor_data = completion
                    .latest_editor_id
                    .and_then(|id| self.main_split.editors.editor_untracked(id));
                if let Some(editor_data) = editor_data {
                    let cursor_offset =
                        editor_data.cursor().with_untracked(|c| c.offset());
                    completion
                        .update_document_completion(&editor_data, cursor_offset);
                }
            }
            CoreNotification::PublishDiagnostics { diagnostics } => {
                let path = path_from_url(&diagnostics.uri);
                let diagnostics: im::Vector<Diagnostic> = diagnostics
                    .diagnostics
                    .clone()
                    .into_iter()
                    .sorted_by_key(|d| d.range.start)
                    .collect();

                self.main_split
                    .get_diagnostic_data(&path)
                    .diagnostics
                    .set(diagnostics);

                // inform the document about the diagnostics
                if let Some(doc) = self
                    .main_split
                    .docs
                    .with_untracked(|docs| docs.get(&path).cloned())
                {
                    doc.init_diagnostics();
                }
            }
            CoreNotification::ServerStatus { params } => {
                if params.is_ok() {
                    // todo filter by language
                    self.main_split.docs.with_untracked(|x| {
                        for doc in x.values() {
                            doc.get_code_lens();
                            doc.get_document_symbol();
                            doc.get_semantic_styles();
                            doc.get_folding_range();
                            doc.get_inlay_hints();
                        }
                    });
                }
            }
            CoreNotification::TerminalProcessStopped { term_id, exit_code } => {
                debug!("TerminalProcessStopped {:?}, {:?}", term_id, exit_code);
                self.notify_background_exit(term_id, *exit_code);
                if let Err(err) = self
                    .common
                    .term_tx
                    .send((*term_id, TermEvent::CloseTerminal))
                {
                    tracing::error!("{:?}", err);
                }
                if let Some(terminal) = self.terminal_for_term(term_id) {
                    terminal.terminal_stopped(term_id, *exit_code);
                }
                if self
                    .active_terminal()
                    .tab_info
                    .with_untracked(|info| info.tabs.is_empty())
                {
                    if self.panel.is_panel_visible(&PanelKind::Terminal) {
                        self.panel.hide_panel(&PanelKind::Terminal);
                    }
                    self.common.focus.set(Focus::Workbench);
                }
            }
            CoreNotification::TerminalLaunchFailed { term_id, error } => {
                if let Some(terminal) = self.terminal_for_term(term_id) {
                    terminal.launch_failed(term_id, error);
                }
            }
            CoreNotification::RunInTerminal { config } => {
                self.run_in_terminal(cx, &RunDebugMode::Debug, config, true);
            }
            CoreNotification::TerminalProcessId {
                term_id,
                process_id,
            } => {
                if let Some(terminal) = self.terminal_for_term(term_id) {
                    terminal.set_process_id(term_id, *process_id);
                }
            }
            CoreNotification::DapStopped {
                dap_id,
                stopped,
                stack_frames,
                variables,
            } => {
                self.show_panel(PanelKind::Debug);
                self.active_terminal()
                    .dap_stopped(dap_id, stopped, stack_frames, variables);
            }
            CoreNotification::OpenPaths { paths } => {
                self.open_paths(paths);
            }
            CoreNotification::DapContinued { dap_id } => {
                self.active_terminal().dap_continued(dap_id);
            }
            CoreNotification::DapBreakpointsResp {
                path, breakpoints, ..
            } => {
                self.terminal.debug.breakpoints.update(|all_breakpoints| {
                    if let Some(current_breakpoints) = all_breakpoints.get_mut(path)
                    {
                        let mut line_changed = HashSet::new();
                        let mut i = 0;
                        for (_, current_breakpoint) in current_breakpoints.iter_mut()
                        {
                            if !current_breakpoint.active {
                                continue;
                            }
                            if let Some(breakpoint) = breakpoints.get(i) {
                                current_breakpoint.id = breakpoint.id;
                                current_breakpoint.verified = breakpoint.verified;
                                current_breakpoint
                                    .message
                                    .clone_from(&breakpoint.message);
                                if let Some(new_line) = breakpoint.line {
                                    if current_breakpoint.line + 1 != new_line {
                                        line_changed.insert(current_breakpoint.line);
                                        current_breakpoint.line =
                                            new_line.saturating_sub(1);
                                    }
                                }
                            }
                            i += 1;
                        }
                        for line in line_changed {
                            if let Some(changed) = current_breakpoints.remove(&line)
                            {
                                current_breakpoints.insert(changed.line, changed);
                            }
                        }
                    }
                });
            }
            CoreNotification::OpenFileChanged { path, content } => {
                self.main_split.open_file_changed(path, content);
            }
            CoreNotification::VoltInstalled { volt, icon } => {
                self.plugin.volt_installed(volt, icon);
            }
            CoreNotification::VoltRemoved { volt, .. } => {
                self.plugin.volt_removed(volt);
            }
            CoreNotification::WorkDoneProgress { progress } => {
                self.update_progress(progress);
            }
            CoreNotification::ShowMessage { title, message } => {
                self.show_message(title, message);
            }
            CoreNotification::Log {
                level,
                message,
                target,
            } => {
                use lapce_rpc::core::LogLevel;
                use tracing_log::log::{Level, log};

                let target = target.clone().unwrap_or(String::from("unknown"));

                match level {
                    LogLevel::Trace => {
                        log!(target: &target, Level::Trace, "{}", message);
                    }
                    LogLevel::Debug => {
                        log!(target: &target, Level::Debug, "{}", message);
                    }
                    LogLevel::Info => {
                        log!(target: &target, Level::Info, "{}", message);
                    }
                    LogLevel::Warn => {
                        log!(target: &target, Level::Warn, "{}", message);
                    }
                    LogLevel::Error => {
                        log!(target: &target, Level::Error, "{}", message);
                    }
                }
            }
            CoreNotification::LogMessage { message, target } => {
                use lsp_types::MessageType;
                use tracing_log::log::{Level, log};
                match message.typ {
                    MessageType::ERROR => {
                        log!(target: target, Level::Error, "{}", message.message)
                    }
                    MessageType::WARNING => {
                        log!(target: target, Level::Warn, "{}", message.message)
                    }
                    MessageType::INFO => {
                        log!(target: target, Level::Info, "{}", message.message)
                    }
                    MessageType::DEBUG => {
                        log!(target: target, Level::Debug, "{}", message.message)
                    }
                    MessageType::LOG => {
                        log!(target: target, Level::Debug, "{}", message.message)
                    }
                    _ => {}
                }
            }
            CoreNotification::WorkspaceFileChange => {
                self.file_explorer.reload();
            }
            _ => {}
        }
    }

    pub fn key_down<'a>(&self, event: impl Into<EventRef<'a>> + Copy) -> bool {
        if self.alert_data.active.get_untracked() {
            return false;
        }
        let focus = self.common.focus.get_untracked();
        let keypress = self.common.keypress.get_untracked();
        let handle = match focus {
            Focus::Workbench => self.main_split.key_down(event, &keypress),
            Focus::Palette => Some(keypress.key_down(event, &self.palette)),
            Focus::CodeAction => {
                let code_action = self.code_action.get_untracked();
                Some(keypress.key_down(event, &code_action))
            }
            Focus::Rename => Some(keypress.key_down(event, &self.rename)),
            Focus::AboutPopup => Some(keypress.key_down(event, &self.about_data)),
            Focus::Panel(PanelKind::Terminal) => {
                let terminal = self.active_terminal();
                // Diagnosis for keys that never reach a shell: which tab the panel calls
                // active and whether it has a terminal at all.
                tracing::debug!(
                    "terminal-key: tabs={} active={} term={:?}",
                    terminal.tab_info.with_untracked(|info| info.tabs.len()),
                    terminal.tab_info.with_untracked(|info| info.active),
                    terminal
                        .active_tab(false)
                        .and_then(|tab| tab.active_terminal(false))
                        .map(|terminal| terminal.term_id)
                );
                terminal.key_down(event, &keypress)
            }
            Focus::Panel(PanelKind::Search) => {
                Some(keypress.key_down(event, &self.global_search))
            }
            Focus::Panel(PanelKind::Plugin) => {
                Some(keypress.key_down(event, &self.plugin))
            }
            Focus::Panel(PanelKind::SourceControl) => {
                Some(keypress.key_down(event, &self.source_control))
            }
            _ => None,
        };

        if let Some(handle) = &handle {
            if handle.handled {
                true
            } else {
                keypress
                    .handle_keymatch(
                        self,
                        handle.keymatch.clone(),
                        handle.keypress.clone(),
                    )
                    .handled
            }
        } else {
            keypress.key_down(event, self).handled
        }
    }

    pub fn workspace_info(&self) -> WorkspaceInfo {
        self.capture_active_layout();
        let window_terminals =
            if self.workspaces.with_untracked(|set| set.workspaces().is_empty()) {
                let (tabs, active) = self.terminal.snapshot_tabs();
                (tabs, active)
            } else {
                (Vec::new(), 0)
            };
        let main_split_data = self
            .main_split
            .splits
            .get_untracked()
            .get(&self.main_split.root_split)
            .cloned()
            .unwrap();
        WorkspaceInfo {
            split: main_split_data.get_untracked().split_info(self),
            panel: self.panel.panel_info(),
            breakpoints: self
                .terminal
                .debug
                .breakpoints
                .get_untracked()
                .into_iter()
                .map(|(path, breakpoints)| {
                    (path, breakpoints.into_values().collect::<Vec<_>>())
                })
                .collect(),

            projects: self
                .projects
                .get_untracked()
                .projects()
                .iter()
                .map(|project| crate::workspace::ProjectSnapshot {
                    root: project.root().to_path_buf(),
                    name: project.name().to_string(),
                })
                .collect(),
            workspaces: {
                let manager = self.projects.get_untracked();
                let set = self.workspaces.get_untracked();
                set.workspaces()
                    .iter()
                    .map(|workspace| {
                        // One snapshot per workspace per save: each call rebuilds every
                        // pane's scrollback tail (up to 16 KiB a pane), and this runs on
                        // each autosave, including the ones terminal output schedules.
                        let (terminals, active_terminal) =
                            self.terminal_tabs_for(workspace.id());
                        crate::workspace::WorkspaceSnapshot {
                            project: manager
                                .projects()
                                .iter()
                                .position(|project| project.id() == workspace.project()),
                            name: workspace.name().to_string(),
                            bottom_stage_only: workspace.docks().bottom_scope()
                                == BottomScope::StageOnly,
                            panel: self.layouts.with_untracked(|layouts| {
                                layouts.get(&workspace.id()).cloned()
                            }),
                            terminals,
                            active_terminal,
                            last_active: set
                                .last_for_project(workspace.project())
                                .map(|remembered| remembered.id())
                                == Some(workspace.id()),
                        }
                    })
                    .collect()
            },
            window_terminals: window_terminals.0,
            window_active_terminal: window_terminals.1,
            active_project: {
                let manager = self.projects.get_untracked();
                manager.active_id().and_then(|id| {
                    manager
                        .projects()
                        .iter()
                        .position(|project| project.id() == id)
                })
            },
            active_workspace: {
                let set = self.workspaces.get_untracked();
                set.active_id().and_then(|id| {
                    set.workspaces()
                        .iter()
                        .position(|workspace| workspace.id() == id)
                })
            },
        }
    }

    /// The tabs to persist: live panel state when the panel exists, otherwise the
    /// snapshots loaded from the last session.
    fn terminal_tabs_for(
        &self,
        workspace: WorkspaceId,
    ) -> (Vec<TerminalTabSnapshot>, usize) {
        if let Some((mut tagged, active)) = self.terminals.with_untracked(|panels| {
            panels
                .get(workspace)
                .map(|panel| panel.snapshot_tabs_tagged())
        }) {
            // Surfaces are minted per session, so the record's dock comes from the live
            // strip. The surface comes with the record: a record's position is not a
            // tab's position, because tabs holding only run/debug panes are skipped.
            let docks = self.workspaces.with_untracked(|set| {
                set.get(workspace)
                    .map(|workspace| workspace.docks().clone())
            });
            if let Some(docks) = docks {
                for (surface, tab) in tagged.iter_mut() {
                    tab.dock = docks.dock_of(*surface).unwrap_or(Dock::Bottom);
                    tab.zone = docks.zone_of(*surface);
                }
            }
            let tabs = tagged.into_iter().map(|(_, tab)| tab).collect();
            return (tabs, active);
        }
        self.workspaces
            .with_untracked(|set| {
                set.get(workspace).map(|workspace| {
                    (
                        workspace.terminal_tabs().to_vec(),
                        workspace.active_terminal_index(),
                    )
                })
            })
            .unwrap_or_default()
    }

    pub fn hover_origin(&self) -> Option<Point> {
        if !self.common.hover.active.get_untracked() {
            return None;
        }

        let editor_id = self.common.hover.editor_id.get_untracked();
        let editor_data = self.main_split.editors.editor(editor_id)?;

        let (window_origin, viewport, editor) = (
            editor_data.window_origin(),
            editor_data.viewport(),
            &editor_data.editor,
        );

        // TODO(minor): affinity should be gotten from where the hover was started at.
        let (point_above, point_below) = editor.points_of_offset(
            self.common.hover.offset.get_untracked(),
            CursorAffinity::Forward,
        );

        let window_origin =
            window_origin.get() - self.common.window_origin.get().to_vec2();
        let viewport = viewport.get();
        let hover_size = self.common.hover.layout_rect.get().size();
        let tab_size = self.layout_rect.get().size();

        let mut origin = window_origin
            + Vec2::new(
                point_below.x - viewport.x0,
                (point_above.y - viewport.y0) - hover_size.height,
            );
        if origin.y < 0.0 {
            origin.y = window_origin.y + point_below.y - viewport.y0;
        }
        if origin.x + hover_size.width + 1.0 > tab_size.width {
            origin.x = tab_size.width - hover_size.width - 1.0;
        }
        if origin.x <= 0.0 {
            origin.x = 0.0;
        }

        Some(origin)
    }

    pub fn completion_origin(&self) -> Point {
        let completion = self.common.completion.get();
        if completion.status == CompletionStatus::Inactive {
            return Point::ZERO;
        }
        let config = self.common.config.get();
        let editor_data =
            if let Some(editor) = self.main_split.active_editor.get_untracked() {
                editor
            } else {
                return Point::ZERO;
            };

        let (window_origin, viewport, editor) = (
            editor_data.window_origin(),
            editor_data.viewport(),
            &editor_data.editor,
        );

        // TODO(minor): What affinity should we use for this? Probably just use the cursor's
        // original affinity..
        let (point_above, point_below) =
            editor.points_of_offset(completion.offset, CursorAffinity::Forward);

        let window_origin =
            window_origin.get() - self.common.window_origin.get().to_vec2();
        let viewport = viewport.get();
        let completion_size = completion.layout_rect.size();
        let tab_size = self.layout_rect.get().size();

        let mut origin = window_origin
            + Vec2::new(
                point_below.x
                    - viewport.x0
                    - config.editor.line_height() as f64
                    - 5.0,
                point_below.y - viewport.y0,
            );
        if origin.y + completion_size.height > tab_size.height {
            origin.y = window_origin.y + (point_above.y - viewport.y0)
                - completion_size.height;
        }
        if origin.x + completion_size.width + 1.0 > tab_size.width {
            origin.x = tab_size.width - completion_size.width - 1.0;
        }
        if origin.x <= 0.0 {
            origin.x = 0.0;
        }

        origin
    }

    pub fn code_action_origin(&self) -> Point {
        let code_action = self.code_action.get();
        let config = self.common.config.get();
        if code_action.status.get_untracked() == CodeActionStatus::Inactive {
            return Point::ZERO;
        }

        let tab_size = self.layout_rect.get().size();
        let code_action_size = code_action.layout_rect.size();

        let editor_data =
            if let Some(editor) = self.main_split.active_editor.get_untracked() {
                editor
            } else {
                return Point::ZERO;
            };

        let (window_origin, viewport, editor) = (
            editor_data.window_origin(),
            editor_data.viewport(),
            &editor_data.editor,
        );

        // TODO(minor): What affinity should we use for this?
        let (_point_above, point_below) =
            editor.points_of_offset(code_action.offset, CursorAffinity::Forward);

        let window_origin =
            window_origin.get() - self.common.window_origin.get().to_vec2();
        let viewport = viewport.get();

        let mut origin = window_origin
            + Vec2::new(
                if code_action.mouse_click {
                    0.0
                } else {
                    point_below.x - viewport.x0
                },
                point_below.y - viewport.y0,
            );

        if origin.y + code_action_size.height > tab_size.height {
            origin.y = origin.y
                - config.editor.line_height() as f64
                - code_action_size.height;
        }
        if origin.x + code_action_size.width + 1.0 > tab_size.width {
            origin.x = tab_size.width - code_action_size.width - 1.0;
        }
        if origin.x <= 0.0 {
            origin.x = 0.0;
        }

        origin
    }

    pub fn rename_origin(&self) -> Point {
        let config = self.common.config.get();
        if !self.rename.active.get() {
            return Point::ZERO;
        }
        if self.rename.workspace.get_untracked().is_some()
            || self.rename.project.get_untracked().is_some()
            || self
                .rename
                .on_search
                .with_untracked(|search| search.is_some())
        {
            return Point::new(12.0, 40.0);
        }

        let tab_size = self.layout_rect.get().size();
        let rename_size = self.rename.layout_rect.get().size();

        let editor_data =
            if let Some(editor) = self.main_split.active_editor.get_untracked() {
                editor
            } else {
                return Point::ZERO;
            };

        let (window_origin, viewport, editor) = (
            editor_data.window_origin(),
            editor_data.viewport(),
            &editor_data.editor,
        );

        // TODO(minor): What affinity should we use for this?
        let (_point_above, point_below) = editor.points_of_offset(
            self.rename.start.get_untracked(),
            CursorAffinity::Forward,
        );

        let window_origin =
            window_origin.get() - self.common.window_origin.get().to_vec2();
        let viewport = viewport.get();

        let mut origin = window_origin
            + Vec2::new(point_below.x - viewport.x0, point_below.y - viewport.y0);

        if origin.y + rename_size.height > tab_size.height {
            origin.y =
                origin.y - config.editor.line_height() as f64 - rename_size.height;
        }
        if origin.x + rename_size.width + 1.0 > tab_size.width {
            origin.x = tab_size.width - rename_size.width - 1.0;
        }
        if origin.x <= 0.0 {
            origin.x = 0.0;
        }

        origin
    }

    /// Get the mode for the current editor or terminal
    pub fn mode(&self) -> Mode {
        if self.common.config.get().core.modal {
            let mode = if self.common.focus.get() == Focus::Workbench {
                self.main_split
                    .active_editor
                    .get()
                    .map(|editor| editor.cursor().with(|c| c.get_mode()))
            } else {
                None
            };

            mode.unwrap_or(Mode::Normal)
        } else {
            Mode::Insert
        }
    }

    pub fn toggle_panel_visual(&self, kind: PanelKind) {
        if self.panel.is_panel_visible(&kind) {
            self.hide_panel(kind);
        } else {
            self.show_panel(kind);
        }
    }

    /// Toggle a specific kind of panel.
    fn toggle_panel_focus(&self, kind: PanelKind) {
        let should_hide = match kind {
            PanelKind::Projects
            | PanelKind::Plugin
            | PanelKind::Problem
            | PanelKind::Debug
            | PanelKind::CallHierarchy
            | PanelKind::DocumentSymbol
            | PanelKind::References
            | PanelKind::Implementation => {
                // Some panels don't accept focus (yet). Fall back to visibility check
                // in those cases.
                self.panel.is_panel_visible(&kind)
            }
            PanelKind::Terminal
            | PanelKind::SourceControl
            | PanelKind::Search
            | PanelKind::FileExplorer => self.is_panel_focused(kind),
        };
        if should_hide {
            self.hide_panel(kind);
        } else {
            self.show_panel(kind);
        }
    }

    /// Toggle a panel on one of the sides.
    pub(crate) fn toggle_container_visual(&self, position: &PanelContainerPosition) {
        let shown = !self.panel.is_container_shown(position, false);
        self.panel.set_shown(&position.first(), shown);
        self.panel.set_shown(&position.second(), shown);

        if shown {
            if let Some((kind, _)) = self
                .panel
                .active_panel_at_position(&position.second(), false)
            {
                self.show_panel(kind);
            }

            if let Some((kind, _)) = self
                .panel
                .active_panel_at_position(&position.first(), false)
            {
                self.show_panel(kind);
            }
        } else {
            if let Some((kind, _)) = self
                .panel
                .active_panel_at_position(&position.second(), false)
            {
                self.hide_panel(kind);
            }

            if let Some((kind, _)) = self
                .panel
                .active_panel_at_position(&position.first(), false)
            {
                self.hide_panel(kind);
            }
        }
    }

    fn is_panel_focused(&self, kind: PanelKind) -> bool {
        // Moving between e.g. Search and Problems doesn't affect focus, so we need to also check
        // visibility.
        self.common.focus.get_untracked() == Focus::Panel(kind)
            && self.panel.is_panel_visible(&kind)
    }

    /// Record a terminal in the dock its panel currently occupies.
    ///
    /// The PTY payload still lives in `TerminalPanelData`; this keeps the workspace
    /// model's strip in step with it so the dock can own the tab once the panel
    /// retires. The dock comes from the panel's placement, not the bottom dock: a
    /// terminal opened while the group is docked right belongs to the right strip.
    fn record_terminal_surface(&self, terminal_tab_id: crate::id::TerminalTabId) {
        let id =
            SurfaceId::from_parts(SurfaceKind::Terminal, terminal_tab_id.to_raw());
        let surface = Surface::new(id, SurfaceKind::Terminal, String::new());
        let dock = self.panel.terminal_dock(false);
        let live = self.active_terminal().surface_ids();
        self.workspaces.update(|workspaces| {
            if let Some(workspace) = workspaces.active_mut() {
                let docks = workspace.docks_mut();
                docks.retain_terminal_surfaces(&live);
                let strip = docks.strip_mut(dock);
                if !strip.contains(id) {
                    strip.push(surface);
                }
            }
        });
    }

    /// Point the workspace's terminal surfaces at the dock the panel now occupies.
    ///
    /// `DockSet` is the model's record of which dock holds a surface (step 1 of
    /// `docs/terminal-groups.md`). Moving the panel between docks used to leave the
    /// strip claiming the bottom dock, so the record disagreed with what the user sees;
    /// `TerminalTabInfo::strip_in_dock` reads it, so it has to be truthful.
    /// Move a panel from a menu, keeping the records that follow a panel with it.
    ///
    /// The drag and command paths call `sync_terminal_dock`; the two menus (a panel icon's
    /// "Move to ... Dock" and the right dock's `+` chooser) did not, so a terminal moved
    /// that way still claimed its old dock in `DockSet` — exactly the stale record that
    /// `strip_in_dock` renders as an empty group.
    /// Put the terminal group under the editor in the stage.
    ///
    /// The palette command and the stage's drop zone both come through here, so focus, the
    /// workspace's dock record and the saved layout stay in step. Style-only: the terminal
    /// views are mounted once in the workbench layer and follow the stage placeholder, so
    /// moving them does not touch a shell.
    pub(crate) fn move_terminal_to_stage(&self) {
        self.panel.terminal_in_stage.set(true);
        self.common.focus.set(Focus::Panel(PanelKind::Terminal));
        self.sync_terminal_dock();
        self.capture_active_layout();
    }

    /// Move the editor area to `dock` — the drop a `DragContent::EditorTab` carries.
    ///
    /// The editor split is mounted once in the workbench and follows a placeholder, so a
    /// move is a style change: the file keeps its buffer, cursor and scroll position.
    /// Only the stage and the right dock have an editor placeholder (roadmap 4.3), so a
    /// drop on the bottom dock or the rail is refused and the tab stays put. A right dock
    /// too narrow to read in is grown rather than refused, the rule the palette command has
    /// always used.
    pub(crate) fn move_editor_to_dock(&self, dock: Dock) -> bool {
        if !crate::panel::data::editor_dock_accepted(dock) {
            tracing::debug!("panel-drag: editor drop refused dock={dock:?}");
            return false;
        }
        if dock == Dock::Right {
            if !self
                .panel
                .is_container_shown(&PanelContainerPosition::Right, false)
            {
                self.panel
                    .toggle_container_visual(&PanelContainerPosition::Right);
            }
            self.panel.size.update(|size| {
                size.right =
                    crate::panel::data::right_dock_width_for_editor(size.right);
            });
            self.panel.editor_in_right.set(true);
        } else {
            self.panel.editor_in_right.set(false);
        }
        true
    }

    pub(crate) fn move_panel_to_dock(
        &self,
        kind: PanelKind,
        position: &crate::panel::position::PanelPosition,
    ) {
        self.panel.move_panel_to_position(kind, position);
        if kind == PanelKind::Terminal {
            if position.dock() != Dock::Stage {
                self.panel.terminal_in_stage.set(false);
            }
            self.sync_terminal_dock();
        }
    }

    /// Move one terminal tab to `dock` — the per-tab drop a `DragContent::Surface` carries.
    ///
    /// Only the workspace's strip record changes: `tab_info` keeps the tab, and the grouped
    /// layer places a tab by its dock, so the shell and its scrollback survive the move.
    pub(crate) fn move_terminal_tab_to_dock(&self, id: SurfaceId, dock: Dock) -> bool {
        // A lone tab can only land in a dock that renders a group of its own. Dropping one
        // on a dock with no placeholder would write a strip record that no group ever
        // draws, so the move is refused instead (see `docs/terminal-groups.md`, step 4).
        let panel_dock = self.panel.terminal_dock(false);
        if !crate::panel::terminal_view::tab_dock_accepted(
            dock,
            panel_dock,
            &self.hosted_terminal_docks(),
        ) {
            tracing::debug!(
                "terminal-drag: drop refused surface={} dock={:?} panel_dock={:?}",
                id.raw(),
                dock,
                panel_dock,
            );
            return false;
        }
        let mut source_zone = None;
        let mut moved = false;
        self.workspaces.update(|workspaces| {
            if let Some(workspace) = workspaces.active_mut() {
                let docks = workspace.docks_mut();
                source_zone = docks.zone_of(id);
                moved = docks.move_surface(id, dock);
            }
        });
        if moved {
            if let Some(zone) = source_zone {
                self.prune_zone(zone);
            }
            self.capture_active_layout();
        }
        moved
    }

    /// Drop a zone no tab carries any more, so a group dragged empty stops taking space.
    ///
    /// Only a zone a tab was placed in explicitly can be emptied this way: the two default
    /// rows carry no zone record, so a row that happens to hold no tabs keeps its band.
    fn prune_zone(&self, zone: crate::terminal::zones::ZoneId) {
        let workspaces = self.workspaces.get_untracked();
        let occupied = workspaces
            .active_id()
            .and_then(|id| workspaces.get(id))
            .map(|workspace| workspace.docks().any_in_zone(zone))
            .unwrap_or(false);
        if occupied {
            return;
        }
        let mut layout = self.panel.terminal_zones.get_untracked();
        if layout.remove(zone) {
            self.panel.terminal_zones.set(layout);
            tracing::debug!("terminal-zone: collapsed empty zone={:?}", zone.raw());
        }
    }

    /// Open a zone beside `zone` and put `id` in it: the drop on a bar's outer band.
    ///
    /// The split is committed only once the tab is in the new zone's row, so a refused
    /// move cannot leave an empty zone behind that nothing draws. The move clears the
    /// tab's recorded zone (`DockSet::move_surface`), which is why the zone is written
    /// after it rather than before.
    pub(crate) fn split_terminal_zone(
        &self,
        id: SurfaceId,
        zone: crate::terminal::zones::ZoneId,
        side: crate::terminal::zones::SplitSide,
    ) -> bool {
        let mut layout = self.panel.terminal_zones.get_untracked();
        let Some(new_zone) = layout.split(
            zone,
            crate::terminal::zones::SplitAxis::Columns,
            side,
        ) else {
            tracing::debug!("terminal-drag: split refused zone={:?}", zone.raw());
            return false;
        };
        // A column beside a leaf is in that leaf's row; a column beside the whole area is
        // not in a row at all, so it takes the first one.
        let dock = match layout.row_of(new_zone) {
            Some(0) | None => Dock::Stage,
            Some(_) => Dock::Bottom,
        };
        self.put_in_zone(id, new_zone, layout, dock)
    }

    /// Open a full-height column on one side of the terminal area and put `id` in it.
    pub(crate) fn split_terminal_area(
        &self,
        id: SurfaceId,
        side: crate::terminal::zones::SplitSide,
    ) -> bool {
        let mut layout = self.panel.terminal_zones.get_untracked();
        let Some(new_zone) = layout.split_area(side) else {
            return false;
        };
        self.put_in_zone(id, new_zone, layout, Dock::Stage)
    }

    /// Commit a layout and park `id` in `zone` of it, in `dock`'s strip.
    ///
    /// The tab is moved first and the zone written after (a move clears it), and the layout
    /// is only stored once both worked, so a refused move cannot leave a zone nothing draws.
    fn put_in_zone(
        &self,
        id: SurfaceId,
        zone: crate::terminal::zones::ZoneId,
        layout: crate::terminal::zones::ZoneLayout,
        dock: Dock,
    ) -> bool {
        self.move_terminal_tab_to_dock(id, dock);
        let mut placed = false;
        self.workspaces.update(|workspaces| {
            if let Some(workspace) = workspaces.active_mut() {
                let docks = workspace.docks_mut();
                if docks.dock_of(id) == Some(dock) {
                    placed = docks.set_zone(id, Some(zone));
                }
            }
        });
        if !placed {
            tracing::debug!("terminal-drag: split dropped, tab stayed in its dock");
            return false;
        }
        self.panel.terminal_zones.set(layout);
        self.capture_active_layout();
        true
    }

    /// Reorder one terminal tab inside its own group.
    ///
    /// A drop on the near or far half of a neighbouring tab is a reorder, not a re-dock: the
    /// tab keeps its surface, its panes and its shell, and only its position in the panel's
    /// tab list (which every group bar renders) and in the dock's strip changes. A drop that
    /// would cross docks is refused here without touching anything, so the drop zones can
    /// move the tab instead.
    pub(crate) fn reorder_terminal_tab(
        &self,
        from: SurfaceId,
        hovered: SurfaceId,
        after: bool,
    ) -> bool {
        let dock = self.workspaces.get_untracked().active_id().and_then(|id| {
            self.workspaces
                .get_untracked()
                .get(id)
                .and_then(|workspace| {
                    let docks = workspace.docks();
                    (docks.dock_of(from) == docks.dock_of(hovered))
                        .then(|| docks.dock_of(from))
                        .flatten()
                })
        });
        let Some(dock) = dock else {
            tracing::debug!(
                "terminal-drag: reorder refused from={} hovered={}",
                from.raw(),
                hovered.raw(),
            );
            return false;
        };

        let terminal = self.active_terminal();
        let mut moved = false;
        terminal.tab_info.update(|info| {
            let index_of = |id: SurfaceId| {
                info.tabs
                    .iter()
                    .position(|(_, tab)| {
                        crate::terminal::panel::TerminalTabInfo::surface_id(tab) == id
                    })
            };
            let (Some(from_index), Some(hovered_index)) = (index_of(from), index_of(hovered))
            else {
                return;
            };
            if let Some(to) = crate::terminal::panel::reorder_target(
                info.tabs.len(),
                from_index,
                hovered_index,
                after,
            ) {
                moved = info.reorder(from_index, to);
            }
        });
        if !moved {
            return false;
        }

        // The strip is the record the dock hands back on restore and when a tab is dropped on
        // another dock, so it has to agree with what the bar now shows.
        self.workspaces.update(|workspaces| {
            if let Some(workspace) = workspaces.active_mut() {
                let strip = workspace.docks_mut().strip_mut(dock);
                let ids: Vec<SurfaceId> =
                    strip.tabs().iter().map(|surface| surface.id()).collect();
                let (Some(from_index), Some(hovered_index)) = (
                    ids.iter().position(|id| *id == from),
                    ids.iter().position(|id| *id == hovered),
                ) else {
                    return;
                };
                if let Some(to) = crate::terminal::panel::reorder_target(
                    ids.len(),
                    from_index,
                    hovered_index,
                    after,
                ) {
                    strip.reorder(from_index, to);
                }
            }
        });
        tracing::debug!(
            "terminal-drag: Drop reorder from={} onto={} after={}",
            from.raw(),
            hovered.raw(),
            after,
        );
        self.capture_active_layout();
        true
    }

    /// The docks that reserve space for a terminal group of their own.
    ///
    /// The stage always does: it has a placeholder in the center column. The right dock
    /// does too, but only while it is shown — a collapsed dock has no width to draw a
    /// group in, so a tab recorded there is handed back to the panel's own group rather
    /// than disappearing (`docs/terminal-groups.md`, step 4).
    pub(crate) fn hosted_terminal_docks(&self) -> Vec<Dock> {
        let mut hosted = vec![Dock::Stage];
        if self
            .panel
            .is_container_shown(&PanelContainerPosition::Right, true)
        {
            hosted.push(Dock::Right);
        }
        hosted
    }

    pub(crate) fn sync_terminal_dock(&self) {
        let dock = self.panel.terminal_dock(false);
        let live = self.active_terminal().surface_ids();
        self.workspaces.update(|workspaces| {
            if let Some(workspace) = workspaces.active_mut() {
                workspace.docks_mut().move_all(&live, dock);
            }
        });
    }

    /// Close a terminal tab and immediately remove its dock surface.
    ///
    /// The header's close button uses this instead of `TerminalPanelData::close_tab`
    /// directly. If a confirmation is needed, `close_tab` returns without removing
    /// the tab; the later `ForceCloseTerminalTab` command reconciles again.
    pub fn close_terminal_tab(
        &self,
        terminal_tab_id: Option<crate::id::TerminalTabId>,
    ) {
        self.active_terminal().close_tab(terminal_tab_id);
        self.reconcile_terminal_surfaces();
    }

    /// Remove terminal surfaces whose tab has already closed.
    ///
    /// Close paths go through here so a workspace strip does not retain a dead tab
    /// until the next terminal is created.
    fn reconcile_terminal_surfaces(&self) {
        let live = self.active_terminal().surface_ids();
        self.workspaces.update(|workspaces| {
            if let Some(workspace) = workspaces.active_mut() {
                workspace.docks_mut().retain_terminal_surfaces(&live);
            }
        });
    }

    fn hide_panel(&self, kind: PanelKind) {
        self.panel.hide_panel(&kind);
        self.common.focus.set(Focus::Workbench);
    }

    pub fn show_panel(&self, kind: PanelKind) {
        let terminal = self.active_terminal();
        if kind == PanelKind::Terminal
            && terminal.tab_info.with_untracked(|info| info.tabs.is_empty())
        {
            let tab = terminal.new_tab(
                self.common
                    .config
                    .get_untracked()
                    .terminal
                    .get_default_profile(),
            );
            self.record_terminal_surface(tab.terminal_tab_id);
        }
        self.panel.show_panel(&kind);
        if kind == PanelKind::Search
            && self.common.focus.get_untracked() == Focus::Workbench
        {
            let active_editor = self.main_split.active_editor.get_untracked();
            let word = active_editor.map(|editor| editor.word_at_cursor());
            if let Some(word) = word {
                if !word.is_empty() {
                    self.global_search.set_pattern(word);
                }
            }
        }
        self.common.focus.set(Focus::Panel(kind));
    }

    fn run_and_debug(
        &self,
        cx: Scope,
        mode: &RunDebugMode,
        config: &RunDebugConfig,
    ) {
        debug!("{:?}", config);
        match mode {
            RunDebugMode::Run => {
                self.run_in_terminal(cx, mode, config, false);
            }
            RunDebugMode::Debug => {
                if config.prelaunch.is_some() {
                    self.run_in_terminal(cx, mode, config, false);
                } else {
                    self.common.proxy.dap_start(
                        config.clone(),
                        self.terminal.debug.source_breakpoints(),
                    )
                };
                if !self.panel.is_panel_visible(&PanelKind::Debug) {
                    self.panel.show_panel(&PanelKind::Debug);
                }
            }
        }
    }

    fn run_in_terminal(
        &self,
        cx: Scope,
        mode: &RunDebugMode,
        config: &RunDebugConfig,
        from_dap: bool,
    ) {
        // if not from dap, then run prelaunch first
        let is_prelaunch = !from_dap;
        let terminal = self.active_terminal();
        let term_id = if let Some(terminal) =
            terminal.get_stopped_run_debug_terminal(mode, config)
        {
            terminal.new_process(Some(RunDebugProcess {
                mode: *mode,
                config: config.clone(),
                stopped: false,
                created: Instant::now(),
                is_prelaunch,
            }));

            terminal.term_id
        } else {
            let new_terminal_tab = terminal.new_tab_run_debug(
                Some(RunDebugProcess {
                    mode: *mode,
                    config: config.clone(),
                    stopped: false,
                    created: Instant::now(),
                    is_prelaunch,
                }),
                None,
            );
            self.record_terminal_surface(new_terminal_tab.terminal_tab_id);
            new_terminal_tab.active_terminal(false).unwrap().term_id
        };
        self.common.focus.set(Focus::Panel(PanelKind::Terminal));
        terminal.focus_terminal(term_id);

        terminal.debug.active_term.set(Some(term_id));
        terminal.debug.daps.update(|daps| {
            daps.insert(
                config.dap_id,
                DapData::new(cx, config.dap_id, term_id, self.common.clone()),
            );
        });

        if !self.panel.is_panel_visible(&PanelKind::Terminal) {
            self.panel.show_panel(&PanelKind::Terminal);
        }
    }

    pub fn open_paths(&self, paths: &[PathObject]) {
        let (folders, files): (Vec<&PathObject>, Vec<&PathObject>) =
            paths.iter().partition(|p| p.is_dir);

        for folder in folders {
            self.common.window_common.window_command.send(
                WindowCommand::NewWorkspaceTab {
                    workspace: LapceWorkspace {
                        kind: self.workspace.kind.clone(),
                        path: Some(folder.path.clone()),
                        last_open: 0,
                    },
                    end: false,
                },
            );
        }

        for file in files {
            let position = file.linecol.map(|pos| {
                EditorPosition::Position(lsp_types::Position {
                    line: pos.line.saturating_sub(1) as u32,
                    character: pos.column.saturating_sub(1) as u32,
                })
            });

            self.common
                .internal_command
                .send(InternalCommand::GoToLocation {
                    location: EditorLocation {
                        path: file.path.clone(),
                        position,
                        scroll_offset: None,
                        // Create a new editor for the file, so we don't change any current unconfirmed
                        // editor
                        ignore_unconfirmed: true,
                        same_editor_tab: false,
                    },
                });
        }
    }

    pub fn show_alert(&self, title: String, msg: String, buttons: Vec<AlertButton>) {
        self.alert_data.title.set(title);
        self.alert_data.msg.set(msg);
        self.alert_data.buttons.set(buttons);
        self.alert_data.active.set(true);
    }

    fn update_progress(&self, progress: &ProgressParams) {
        let token = progress.token.clone();
        match &progress.value {
            lsp_types::ProgressParamsValue::WorkDone(progress) => match progress {
                lsp_types::WorkDoneProgress::Begin(progress) => {
                    let progress = WorkProgress {
                        token: token.clone(),
                        title: progress.title.clone(),
                        message: progress.message.clone(),
                        percentage: progress.percentage,
                    };
                    self.progresses.update(|p| {
                        p.insert(token, progress);
                    });
                }
                lsp_types::WorkDoneProgress::Report(report) => {
                    self.progresses.update(|p| {
                        if let Some(progress) = p.get_mut(&token) {
                            progress.message.clone_from(&report.message);
                            progress.percentage = report.percentage;
                        }
                    })
                }
                lsp_types::WorkDoneProgress::End(_) => {
                    self.progresses.update(|p| {
                        p.swap_remove(&token);
                    });
                }
            },
        }
    }

    fn show_message(&self, title: &str, message: &ShowMessageParams) {
        self.messages.update(|messages| {
            messages.push((title.to_string(), message.clone()));
        });
    }

    pub fn update_code_lens_id(&self, view_id: Option<ViewId>) {
        if let Some(Some(old_id)) = self.code_lens.try_update(|x| {
            let old = x.take();
            if let Some(id) = view_id {
                let _ = x.insert(id);
            }
            old
        }) {
            remove_overlay(old_id);
        }
    }

    pub fn show_code_lens(
        &self,
        mouse_click: bool,
        plugin_id: PluginId,
        offset: usize,
        lens: im::Vector<CodeLens>,
    ) {
        self.common
            .internal_command
            .send(InternalCommand::ShowCodeActions {
                offset,
                mouse_click,
                plugin_id,
                code_actions: lens
                    .into_iter()
                    .filter_map(|lens| {
                        Some(CodeActionOrCommand::Command(lens.command?))
                    })
                    .collect(),
            });
    }

    pub fn call_hierarchy_incoming(&self, item_id: ViewId) {
        let Some(root) = self.call_hierarchy_data.root.get_untracked() else {
            return;
        };
        let Some(item) = CallHierarchyItemData::find_by_id(root, item_id) else {
            return;
        };
        let root_item = item;
        let path: PathBuf = item.get_untracked().item.uri.to_file_path().unwrap();
        let scope = self.scope;
        let send =
            create_ext_action(scope, move |_rs: Result<ProxyResponse, RpcError>| {
                match _rs {
                    Ok(ProxyResponse::CallHierarchyIncomingResponse { items }) => {
                        if let Some(items) = items {
                            let mut item_children = Vec::new();
                            for x in items {
                                let item = Rc::new(x.from);
                                for range in x.from_ranges {
                                    item_children.push(scope.create_rw_signal(
                                        CallHierarchyItemData {
                                            view_id: floem::ViewId::new(),
                                            item: item.clone(),
                                            from_range: range,
                                            init: false,
                                            open: scope.create_rw_signal(false),
                                            children:
                                                scope.create_rw_signal(Vec::new()),
                                        },
                                    ))
                                }
                            }
                            root_item.update(|x| {
                                x.init = true;
                                x.children.update(|children| {
                                    *children = item_children;
                                })
                            });
                        }
                    }
                    Err(err) => {
                        tracing::error!("{:?}", err);
                    }
                    Ok(_) => {}
                }
            });
        self.common.proxy.call_hierarchy_incoming(
            path,
            item.get_untracked().item.as_ref().clone(),
            send,
        );
    }
}

/// Open path with the default application without blocking.
fn open_uri(path: &Path) {
    match open::that(path) {
        Ok(_) => {
            debug!("opened active file: {path:?}");
        }
        Err(e) => {
            error!("failed to open active file: {path:?}, error: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::first_run_welcome;

    #[test]
    fn welcome_only_on_a_pathless_first_launch() {
        assert!(first_run_welcome(true, true).is_some());
        assert!(first_run_welcome(false, true).is_none());
        assert!(first_run_welcome(true, false).is_none());
    }
}
