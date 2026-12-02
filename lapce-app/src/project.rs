//! Projects: the unit a `lapce-proxy` is started for.
//!
//! Cubiculumcode's hierarchy is Project → Workspace → Dock → Tab → Surface. A project is
//! a root directory, and the plan is one proxy per project, so switching projects
//! must never tear down another project's terminals (roadmap invariant 2).
//!
//! This module is deliberately free of `floem` and of proxy handles: it is the
//! bookkeeping that decides which project a path belongs to and which one is active.
//! Starting a proxy hangs off `ProjectId` elsewhere, which keeps the rule
//! "switching is cheap and non-destructive" testable without a UI or a PTY.

use crate::surface::DockSet;
use crate::workspace::TerminalTabSnapshot;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

/// Stable identity for a project.
///
/// Ids are never reused, so a proxy table keyed by `ProjectId` cannot confuse a
/// removed project with one opened later.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ProjectId(u64);

impl ProjectId {
    fn next() -> Self {
        static NEXT_PROJECT_ID: AtomicU64 = AtomicU64::new(1);
        Self(NEXT_PROJECT_ID.fetch_add(1, Ordering::Relaxed))
    }

    pub fn raw(self) -> u64 {
        self.0
    }
}

/// One open project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Project {
    id: ProjectId,
    root: PathBuf,
    name: String,
}

impl Project {
    pub fn id(&self) -> ProjectId {
        self.id
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn name(&self) -> &str {
        &self.name
    }
}

/// The index a dragged item lands at, measured after it is taken out of the list.
///
/// `from` and `to` are positions in the list before the move, and `after` means the drop
/// was past `to`'s midpoint. Removing the item first shifts everything below it up by one,
/// so a move downwards lands one index earlier than its insertion point suggests. `None`
/// means the item would not move, which is what a drop on its own place reports so the
/// caller can leave the list untouched.
fn reorder_index(from: usize, to: usize, after: bool, len: usize) -> Option<usize> {
    if len == 0 || from >= len || to >= len {
        return None;
    }
    let insert = if after { to + 1 } else { to };
    let index = if insert > from { insert - 1 } else { insert };
    (index != from).then_some(index)
}

/// All open projects and which one is active.
///
/// Switching the active project changes a pointer and nothing else: every project
/// keeps its state, which is what makes multi-project switching cheap and is the
/// precondition for never killing a terminal on switch.
#[derive(Clone, Debug, Default)]
pub struct ProjectManager {
    projects: Vec<Project>,
    active: Option<ProjectId>,
}

impl ProjectManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn projects(&self) -> &[Project] {
        &self.projects
    }

    pub fn get(&self, id: ProjectId) -> Option<&Project> {
        self.projects.iter().find(|project| project.id == id)
    }

    pub fn active_id(&self) -> Option<ProjectId> {
        self.active
    }

    pub fn active(&self) -> Option<&Project> {
        self.active.and_then(|id| self.get(id))
    }

    /// Add a root, or return the existing project for it.
    ///
    /// Callers pass a canonical path; deduplication is by exact root so two routes to
    /// the same directory cannot start two proxies.
    pub fn add(&mut self, root: impl Into<PathBuf>) -> ProjectId {
        let root = root.into();
        if let Some(existing) =
            self.projects.iter().find(|project| project.root == root)
        {
            return existing.id;
        }

        let name = root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| root.to_string_lossy().into_owned());
        let id = ProjectId::next();
        self.projects.push(Project { id, root, name });
        if self.active.is_none() {
            self.active = Some(id);
        }
        id
    }

    pub fn remove(&mut self, id: ProjectId) -> Option<Project> {
        let index = self.projects.iter().position(|project| project.id == id)?;
        let removed = self.projects.remove(index);
        if self.active == Some(id) {
            self.active = None;
        }
        Some(removed)
    }

    /// Rename a project. Empty names and unknown ids are rejected.
    pub fn rename(&mut self, id: ProjectId, name: impl Into<String>) -> bool {
        let name = name.into();
        let name = name.trim();
        if name.is_empty() {
            return false;
        }
        let Some(project) = self.projects.iter_mut().find(|project| project.id == id)
        else {
            return false;
        };
        project.name = name.to_string();
        true
    }

    /// Point a project at a different directory. Unknown ids and roots already owned by
    /// another project are rejected, so two projects can never share a root.
    pub fn set_root(&mut self, id: ProjectId, root: impl Into<PathBuf>) -> bool {
        let root = root.into();
        if self
            .projects
            .iter()
            .any(|project| project.id != id && project.root == root)
        {
            return false;
        }
        let Some(project) = self.projects.iter_mut().find(|project| project.id == id)
        else {
            return false;
        };
        project.root = root;
        true
    }

    /// Make a project active. Fails for unknown ids rather than silently clearing.
    pub fn set_active(&mut self, id: ProjectId) -> bool {
        if self.get(id).is_some() {
            self.active = Some(id);
            true
        } else {
            false
        }
    }

    /// Move a project in front of or behind another one.
    ///
    /// `after` places it past `target`'s midpoint, which is what a drop on a row's lower
    /// half means. Unknown ids, a drop on the dragged project itself and a drop that would
    /// change nothing all leave the order alone.
    pub fn move_project(&mut self, id: ProjectId, target: ProjectId, after: bool) -> bool {
        if id == target {
            return false;
        }
        let Some(from) = self.projects.iter().position(|project| project.id == id)
        else {
            return false;
        };
        let Some(to) = self.projects.iter().position(|project| project.id == target)
        else {
            return false;
        };
        let Some(index) = reorder_index(from, to, after, self.projects.len()) else {
            return false;
        };
        let project = self.projects.remove(from);
        self.projects.insert(index, project);
        true
    }

    /// The project a path belongs to, choosing the most specific root.
    ///
    /// Nested roots are legal — a checkout inside a monorepo — and the longest
    /// matching root owns the file, which is what the user sees in the file tree.
    pub fn project_for_path(&self, path: &Path) -> Option<&Project> {
        self.projects
            .iter()
            .filter(|project| path.starts_with(&project.root))
            .max_by_key(|project| project.root.as_os_str().len())
    }
}

/// Stable identity for a workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WorkspaceId(u64);

impl WorkspaceId {
    fn next() -> Self {
        static NEXT_WORKSPACE_ID: AtomicU64 = AtomicU64::new(1);
        Self(NEXT_WORKSPACE_ID.fetch_add(1, Ordering::Relaxed))
    }

    pub fn raw(self) -> u64 {
        self.0
    }
}

/// A workspace belongs to exactly one project and owns its dock layout.
#[derive(Clone, Debug)]
pub struct Workspace {
    id: WorkspaceId,
    project: ProjectId,
    name: String,
    docks: DockSet,
    terminals: Vec<TerminalTabSnapshot>,
    active_terminal: usize,
}

impl Workspace {
    pub fn id(&self) -> WorkspaceId {
        self.id
    }

    pub fn project(&self) -> ProjectId {
        self.project
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn docks(&self) -> &DockSet {
        &self.docks
    }

    pub fn docks_mut(&mut self) -> &mut DockSet {
        &mut self.docks
    }

    pub fn terminal_tabs(&self) -> &[TerminalTabSnapshot] {
        &self.terminals
    }

    pub fn active_terminal_index(&self) -> usize {
        self.active_terminal
    }

    /// Record the tabs to recreate on the next launch, clamping the active index.
    pub fn set_terminal_tabs(
        &mut self,
        terminals: Vec<TerminalTabSnapshot>,
        active: usize,
    ) {
        self.active_terminal = active.min(terminals.len().saturating_sub(1));
        self.terminals = terminals;
    }
}

/// Every open workspace and which one is active.
///
/// Workspaces outlive switching: activating another workspace moves a pointer, so the
/// terminals in the previous one keep running (roadmap invariant 2).
#[derive(Clone, Debug, Default)]
pub struct WorkspaceSet {
    workspaces: Vec<Workspace>,
    active: Option<WorkspaceId>,
    /// The workspace each project was last on, so a project can be re-entered where
    /// the user left it instead of always landing on its first workspace.
    last_active: HashMap<ProjectId, WorkspaceId>,
}

impl WorkspaceSet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn workspaces(&self) -> &[Workspace] {
        &self.workspaces
    }

    pub fn get(&self, id: WorkspaceId) -> Option<&Workspace> {
        self.workspaces.iter().find(|workspace| workspace.id == id)
    }

    pub fn get_mut(&mut self, id: WorkspaceId) -> Option<&mut Workspace> {
        self.workspaces
            .iter_mut()
            .find(|workspace| workspace.id == id)
    }

    pub fn active_id(&self) -> Option<WorkspaceId> {
        self.active
    }

    pub fn active(&self) -> Option<&Workspace> {
        self.active.and_then(|id| self.get(id))
    }

    pub fn active_mut(&mut self) -> Option<&mut Workspace> {
        match self.active {
            Some(id) => self.get_mut(id),
            None => None,
        }
    }

    /// Open a workspace for a project. The first one becomes active.
    pub fn open(
        &mut self,
        project: ProjectId,
        name: impl Into<String>,
    ) -> WorkspaceId {
        let id = WorkspaceId::next();
        self.workspaces.push(Workspace {
            id,
            project,
            name: name.into(),
            docks: DockSet::new(),
            terminals: Vec::new(),
            active_terminal: 0,
        });
        if self.active.is_none() {
            self.active = Some(id);
            self.last_active.insert(project, id);
        }
        id
    }

    pub fn close(&mut self, id: WorkspaceId) -> Option<Workspace> {
        let index = self
            .workspaces
            .iter()
            .position(|workspace| workspace.id == id)?;
        let removed = self.workspaces.remove(index);
        if self.active == Some(id) {
            self.active = None;
        }
        self.last_active
            .retain(|_, workspace| *workspace != id);
        Some(removed)
    }

    pub fn set_active(&mut self, id: WorkspaceId) -> bool {
        let Some(project) = self.get(id).map(|workspace| workspace.project) else {
            return false;
        };
        self.active = Some(id);
        self.last_active.insert(project, id);
        true
    }

    /// Move a workspace in front of or behind another workspace of the same project.
    ///
    /// The rail groups rows under their project, so a workspace dragged onto another
    /// project's workspace has no row of its own to land on: the move is refused and the
    /// caller lets the drag fall through.
    pub fn move_workspace(
        &mut self,
        id: WorkspaceId,
        target: WorkspaceId,
        after: bool,
    ) -> bool {
        if id == target {
            return false;
        }
        let Some(from) = self
            .workspaces
            .iter()
            .position(|workspace| workspace.id == id)
        else {
            return false;
        };
        let Some(to) = self
            .workspaces
            .iter()
            .position(|workspace| workspace.id == target)
        else {
            return false;
        };
        if self.workspaces[from].project != self.workspaces[to].project {
            return false;
        }
        let Some(index) = reorder_index(from, to, after, self.workspaces.len()) else {
            return false;
        };
        let workspace = self.workspaces.remove(from);
        self.workspaces.insert(index, workspace);
        true
    }

    /// Record a workspace as its project's remembered one without changing focus.
    pub fn remember(&mut self, id: WorkspaceId) -> bool {
        let Some(project) = self.get(id).map(|workspace| workspace.project) else {
            return false;
        };
        self.last_active.insert(project, id);
        true
    }

    /// The workspace a project was last on, falling back to its first one.
    /// Rename a workspace. Empty names and unknown ids are rejected.
    pub fn rename(&mut self, id: WorkspaceId, name: impl Into<String>) -> bool {
        let name = name.into();
        let name = name.trim();
        if name.is_empty() {
            return false;
        }
        let Some(workspace) = self.get_mut(id) else {
            return false;
        };
        workspace.name = name.to_string();
        true
    }

    /// The workspace a project was last on, falling back to its first one.
    pub fn last_for_project(&self, project: ProjectId) -> Option<&Workspace> {
        if let Some(workspace) = self
            .last_active
            .get(&project)
            .and_then(|id| self.get(*id))
        {
            return Some(workspace);
        }
        self.for_project(project).next()
    }

    pub fn for_project(
        &self,
        project: ProjectId,
    ) -> impl Iterator<Item = &Workspace> {
        self.workspaces
            .iter()
            .filter(move |workspace| workspace.project == project)
    }
}

/// One proxy per project.
///
/// Deliberately separate from `ProjectManager` so the manager stays free of process
/// handles: `T` is whatever the call site uses (`ProxyRpcHandler`, a `ProxyData`, or a
/// test double). Removing an entry drops exactly one project's proxy and nothing else,
/// which is what keeps switching projects non-destructive.
#[derive(Clone, Debug)]
pub struct ProxyTable<T> {
    entries: HashMap<ProjectId, T>,
}

impl<T> Default for ProxyTable<T> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }
}

impl<T> ProxyTable<T> {
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert a project's proxy, returning the one it replaced.
    pub fn insert(&mut self, project: ProjectId, proxy: T) -> Option<T> {
        self.entries.insert(project, proxy)
    }

    pub fn get(&self, project: ProjectId) -> Option<&T> {
        self.entries.get(&project)
    }

    pub fn get_mut(&mut self, project: ProjectId) -> Option<&mut T> {
        self.entries.get_mut(&project)
    }

    pub fn contains(&self, project: ProjectId) -> bool {
        self.entries.contains_key(&project)
    }

    pub fn remove(&mut self, project: ProjectId) -> Option<T> {
        self.entries.remove(&project)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn projects(&self) -> impl Iterator<Item = ProjectId> + '_ {
        self.entries.keys().copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adding_the_same_root_twice_reuses_the_project() {
        let mut manager = ProjectManager::new();
        let first = manager.add("/work/app");
        let second = manager.add("/work/app");

        assert_eq!(first, second);
        assert_eq!(manager.projects().len(), 1);
        assert_eq!(manager.active_id(), Some(first));
    }

    #[test]
    fn nested_projects_resolve_to_the_longest_root() {
        let mut manager = ProjectManager::new();
        let outer = manager.add("/work/mono");
        let inner = manager.add("/work/mono/packages/api");

        let owner = manager
            .project_for_path(Path::new("/work/mono/packages/api/src/lib.rs"))
            .unwrap();
        assert_eq!(owner.id(), inner);

        let other = manager
            .project_for_path(Path::new("/work/mono/tools/build.rs"))
            .unwrap();
        assert_eq!(other.id(), outer);

        assert!(
            manager
                .project_for_path(Path::new("/elsewhere/file.rs"))
                .is_none()
        );
    }

    #[test]
    fn switching_active_keeps_every_project() {
        let mut manager = ProjectManager::new();
        let first = manager.add("/work/a");
        let second = manager.add("/work/b");

        assert!(manager.set_active(second));
        assert_eq!(manager.projects().len(), 2);
        assert_eq!(manager.active_id(), Some(second));
        assert!(manager.get(first).is_some());
    }

    #[test]
    fn removing_the_active_project_clears_active_but_keeps_the_rest() {
        let mut manager = ProjectManager::new();
        let first = manager.add("/work/a");
        let second = manager.add("/work/b");
        manager.set_active(first);

        let removed = manager.remove(first).unwrap();
        assert_eq!(removed.id(), first);
        assert_eq!(manager.active_id(), None);
        assert!(manager.get(second).is_some());
        assert!(!manager.set_active(first));
    }

    #[test]
    fn renaming_a_project_keeps_its_id_and_rejects_empty_names() {
        let mut manager = ProjectManager::new();
        let id = manager.add("/work/app");

        assert!(manager.rename(id, "Cubiculumcode"));
        assert_eq!(manager.get(id).unwrap().name(), "Cubiculumcode");

        assert!(!manager.rename(id, "   "));
        assert_eq!(manager.get(id).unwrap().name(), "Cubiculumcode");
    }

    use crate::surface::{Dock, Surface, SurfaceKind};

    #[test]
    fn set_root_moves_a_project_but_never_onto_another_projects_root() {
        let (mut manager, ids) = projects_with(&["a", "b"]);
        let b_root = manager.get(ids[1]).unwrap().root().to_path_buf();
        assert!(!manager.set_root(ids[0], b_root));
        assert!(manager.set_root(ids[0], "/elsewhere"));
        assert_eq!(manager.get(ids[0]).unwrap().root(), Path::new("/elsewhere"));
        assert_eq!(manager.get(ids[0]).unwrap().id(), ids[0]);
        assert!(!manager.set_root(ProjectId(u64::MAX), "/x"));
    }

    fn projects_with(names: &[&str]) -> (ProjectManager, Vec<ProjectId>) {
        let mut manager = ProjectManager::new();
        let ids = names.iter().map(|name| manager.add(*name)).collect();
        (manager, ids)
    }

    #[test]
    fn opening_a_workspace_attaches_it_to_its_project_and_focuses_the_first() {
        let (_projects, ids) = projects_with(&["/work/app"]);
        let mut workspaces = WorkspaceSet::new();

        let first = workspaces.open(ids[0], "app");
        assert_eq!(workspaces.active_id(), Some(first));
        assert_eq!(workspaces.get(first).unwrap().project(), ids[0]);
        assert_eq!(workspaces.for_project(ids[0]).count(), 1);

        let second = workspaces.open(ids[0], "app (2)");
        assert_eq!(workspaces.active_id(), Some(first));
        assert_eq!(workspaces.for_project(ids[0]).count(), 2);
        assert!(workspaces.set_active(second));
    }

    #[test]
    fn switching_workspaces_keeps_the_other_workspaces_tabs() {
        let (_projects, ids) = projects_with(&["/work/a", "/work/b"]);
        let mut workspaces = WorkspaceSet::new();
        let wa = workspaces.open(ids[0], "a");
        let wb = workspaces.open(ids[1], "b");

        let surface = Surface::open(SurfaceKind::Terminal, "zsh");
        let surface_id = surface.id();
        workspaces
            .get_mut(wa)
            .unwrap()
            .docks_mut()
            .strip_mut(Dock::Bottom)
            .push(surface);

        assert!(workspaces.set_active(wb));
        assert_eq!(workspaces.active_id(), Some(wb));
        assert!(
            workspaces
                .get(wa)
                .unwrap()
                .docks()
                .strip(Dock::Bottom)
                .contains(surface_id)
        );
    }

    #[test]
    fn closing_a_workspace_leaves_other_projects_alone() {
        let (_projects, ids) = projects_with(&["/work/a", "/work/b"]);
        let mut workspaces = WorkspaceSet::new();
        let wa = workspaces.open(ids[0], "a");
        let wb = workspaces.open(ids[1], "b");
        workspaces.set_active(wb);

        assert!(workspaces.close(wa).is_some());
        assert_eq!(workspaces.for_project(ids[1]).count(), 1);
        assert_eq!(workspaces.active_id(), Some(wb));
        assert!(!workspaces.set_active(wa));
    }

    #[test]
    fn a_project_holds_exactly_one_proxy() {
        let (_projects, ids) = projects_with(&["/work/a"]);
        let mut proxies: ProxyTable<&'static str> = ProxyTable::new();

        assert!(proxies.insert(ids[0], "first").is_none());
        assert_eq!(proxies.insert(ids[0], "second"), Some("first"));

        assert_eq!(proxies.len(), 1);
        assert_eq!(proxies.get(ids[0]), Some(&"second"));
    }

    #[test]
    fn removing_one_proxy_leaves_other_projects_running() {
        let (_projects, ids) = projects_with(&["/work/a", "/work/b"]);
        let mut proxies: ProxyTable<&'static str> = ProxyTable::new();
        proxies.insert(ids[0], "a");
        proxies.insert(ids[1], "b");

        assert_eq!(proxies.remove(ids[0]), Some("a"));
        assert_eq!(proxies.get(ids[0]), None);
        assert_eq!(proxies.get(ids[1]), Some(&"b"));
        assert_eq!(proxies.len(), 1);
    }

    #[test]
    fn an_unknown_project_has_no_proxy() {
        let (_projects, ids) = projects_with(&["/work/a"]);
        let proxies: ProxyTable<&'static str> = ProxyTable::new();

        assert!(!proxies.contains(ids[0]));
        assert_eq!(proxies.get(ids[0]), None);
        assert!(proxies.is_empty());
        assert_eq!(proxies.projects().count(), 0);
    }

    #[test]
    fn each_project_remembers_its_own_last_workspace() {
        let (_projects, ids) = projects_with(&["/work/a", "/work/b"]);
        let mut workspaces = WorkspaceSet::new();
        let a1 = workspaces.open(ids[0], "a1");
        let a2 = workspaces.open(ids[0], "a2");
        let b1 = workspaces.open(ids[1], "b1");

        assert_eq!(workspaces.last_for_project(ids[0]).unwrap().id(), a1);
        assert!(workspaces.set_active(a2));
        assert!(workspaces.set_active(b1));

        assert_eq!(workspaces.last_for_project(ids[0]).unwrap().id(), a2);
        assert_eq!(workspaces.last_for_project(ids[1]).unwrap().id(), b1);
        assert_eq!(workspaces.active_id(), Some(b1));
    }

    #[test]
    fn closing_the_remembered_workspace_falls_back_to_a_sibling() {
        let (_projects, ids) = projects_with(&["/work/a"]);
        let mut workspaces = WorkspaceSet::new();
        let first = workspaces.open(ids[0], "a1");
        let second = workspaces.open(ids[0], "a2");
        assert!(workspaces.set_active(second));

        assert!(workspaces.close(second).is_some());
        assert_eq!(workspaces.last_for_project(ids[0]).unwrap().id(), first);
        assert_eq!(workspaces.for_project(ids[0]).count(), 1);
        assert!(!workspaces.remember(second));
    }

    #[test]
    fn remembering_a_workspace_does_not_move_focus() {
        let (_projects, ids) = projects_with(&["/work/a"]);
        let mut workspaces = WorkspaceSet::new();
        let first = workspaces.open(ids[0], "a1");
        let second = workspaces.open(ids[0], "a2");
        assert!(workspaces.set_active(first));

        assert!(workspaces.remember(second));
        assert_eq!(workspaces.active_id(), Some(first));
        assert_eq!(workspaces.last_for_project(ids[0]).unwrap().id(), second);
    }

    #[test]
    fn renaming_a_workspace_keeps_its_id_and_rejects_empty_names() {
        let (_projects, ids) = projects_with(&["/work/a"]);
        let mut workspaces = WorkspaceSet::new();
        let id = workspaces.open(ids[0], "a");

        assert!(workspaces.rename(id, "back end"));
        assert_eq!(workspaces.get(id).unwrap().name(), "back end");

        assert!(!workspaces.rename(id, "   "));
        assert_eq!(workspaces.get(id).unwrap().name(), "back end");
    }
}

#[cfg(test)]
mod terminal_persistence_tests {
    use super::*;
    use crate::workspace::TerminalTabSnapshot;

    #[test]
    fn set_terminal_tabs_clamps_the_active_index() {
        let mut set = WorkspaceSet::new();
        let project = ProjectId::next();
        let workspace = set.open(project, "workspace");
        let workspace = set.get_mut(workspace).unwrap();
        workspace.set_terminal_tabs(vec![TerminalTabSnapshot::default()], 9);
        assert_eq!(workspace.active_terminal_index(), 0);
    }
}

#[cfg(test)]
mod rail_reorder_tests {
    use super::*;

    #[test]
    fn reorder_index_accounts_for_the_removed_item() {
        // Downwards: taking the item out first shifts the landing place up by one.
        assert_eq!(reorder_index(0, 1, true, 3), Some(1));
        assert_eq!(reorder_index(0, 2, false, 3), Some(1));
        // Upwards: the target index does not move.
        assert_eq!(reorder_index(2, 0, false, 3), Some(0));
        // A drop on its own place changes nothing, whichever half it hits.
        assert_eq!(reorder_index(1, 1, false, 3), None);
        assert_eq!(reorder_index(1, 1, true, 3), None);
        assert_eq!(reorder_index(0, 0, false, 1), None);
    }

    #[test]
    fn projects_move_above_and_below_each_other() {
        let mut manager = ProjectManager::new();
        let a = manager.add("/work/a");
        let b = manager.add("/work/b");
        let c = manager.add("/work/c");

        // Dropped past b's midpoint, a ends up below b.
        assert!(manager.move_project(a, b, true));
        let order: Vec<_> = manager.projects().iter().map(|p| p.id()).collect();
        assert_eq!(order, vec![b, a, c]);

        // Dropped above b's midpoint, c moves to the top.
        assert!(manager.move_project(c, b, false));
        let order: Vec<_> = manager.projects().iter().map(|p| p.id()).collect();
        assert_eq!(order, vec![c, b, a]);

        // The active project follows its identity, not its row.
        assert_eq!(manager.active_id(), Some(a));
        assert!(!manager.move_project(b, b, true));
    }

    #[test]
    fn workspaces_reorder_only_within_their_project() {
        let mut projects = ProjectManager::new();
        let one = projects.add("/work/one");
        let two = projects.add("/work/two");
        let mut set = WorkspaceSet::new();
        let a = set.open(one, "a");
        let b = set.open(one, "b");
        let other = set.open(two, "other");

        assert!(set.move_workspace(b, a, false));
        let order: Vec<_> = set.workspaces().iter().map(|w| w.id()).collect();
        assert_eq!(order, vec![b, a, other]);

        // Another project's row has nowhere to take it, and a row cannot land on itself.
        assert!(!set.move_workspace(other, a, true));
        assert!(!set.move_workspace(a, a, false));
        let order: Vec<_> = set.workspaces().iter().map(|w| w.id()).collect();
        assert_eq!(order, vec![b, a, other]);
    }
}
