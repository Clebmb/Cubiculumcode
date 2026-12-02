use std::{collections::HashMap, fmt::Display, path::PathBuf};

use lapce_rpc::terminal::TerminalProfile;
use serde::{Deserialize, Serialize};

use crate::{
    debug::LapceBreakpoint,
    main_split::SplitInfo,
    panel::data::PanelInfo,
    surface::Dock,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Hash)]
pub struct SshHost {
    pub user: Option<String>,
    pub host: String,
    pub port: Option<usize>,
}

impl SshHost {
    pub fn from_string(s: &str) -> Self {
        let mut whole_splits = s.split(':');
        let splits = whole_splits
            .next()
            .unwrap()
            .split('@')
            .collect::<Vec<&str>>();
        let mut splits = splits.iter().rev();
        let host = splits.next().unwrap().to_string();
        let user = splits.next().map(|s| s.to_string());
        let port = whole_splits.next().and_then(|s| s.parse::<usize>().ok());
        Self { user, host, port }
    }

    pub fn user_host(&self) -> String {
        if let Some(user) = self.user.as_ref() {
            format!("{user}@{}", self.host)
        } else {
            self.host.clone()
        }
    }
}

impl Display for SshHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(user) = self.user.as_ref() {
            write!(f, "{user}@")?;
        }
        write!(f, "{}", self.host)?;
        if let Some(port) = self.port {
            write!(f, ":{port}")?;
        }
        Ok(())
    }
}

#[cfg(windows)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Hash)]
pub struct WslHost {
    pub host: String,
}

#[cfg(windows)]
impl Display for WslHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.host)?;
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkspaceType {
    Local,
    RemoteSSH(SshHost),
    #[cfg(windows)]
    RemoteWSL(WslHost),
}

impl WorkspaceType {
    pub fn is_local(&self) -> bool {
        matches!(self, WorkspaceType::Local)
    }

    pub fn is_remote(&self) -> bool {
        use WorkspaceType::*;

        #[cfg(not(windows))]
        return matches!(self, RemoteSSH(_));

        #[cfg(windows)]
        return matches!(self, RemoteSSH(_) | RemoteWSL(_));
    }
}

impl std::fmt::Display for WorkspaceType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WorkspaceType::Local => f.write_str("Local"),
            WorkspaceType::RemoteSSH(remote) => {
                write!(f, "ssh://{remote}")
            }
            #[cfg(windows)]
            WorkspaceType::RemoteWSL(remote) => {
                write!(f, "{remote} (WSL)")
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LapceWorkspace {
    pub kind: WorkspaceType,
    pub path: Option<PathBuf>,
    pub last_open: u64,
}

impl LapceWorkspace {
    pub fn display(&self) -> Option<String> {
        let path = self.path.as_ref()?;
        let path = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .to_string();
        let remote = match &self.kind {
            WorkspaceType::Local => String::new(),
            WorkspaceType::RemoteSSH(remote) => {
                format!(" [SSH: {}]", remote.host)
            }
            #[cfg(windows)]
            WorkspaceType::RemoteWSL(remote) => {
                format!(" [WSL: {}]", remote.host)
            }
        };
        Some(format!("{path}{remote}"))
    }
}

impl Default for LapceWorkspace {
    fn default() -> Self {
        Self {
            kind: WorkspaceType::Local,
            path: None,
            last_open: 0,
        }
    }
}

impl std::fmt::Display for LapceWorkspace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}:{}",
            self.kind,
            self.path.as_ref().and_then(|p| p.to_str()).unwrap_or("")
        )
    }
}

/// One project as it is written to disk: just its root and display name.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ProjectSnapshot {
    pub root: PathBuf,
    pub name: String,
}

/// One shell pane as it is written to disk.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalPaneSnapshot {
    #[serde(default)]
    pub profile: Option<TerminalProfile>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub cwd: Option<PathBuf>,
    #[serde(default)]
    pub title_from_shell: bool,
    /// A bounded plain-text tail of the old scrollback, replayed on restore.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub scrollback: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TerminalSplitSnapshot {
    #[default]
    Row,
    Column,
}

/// One shell tab as it is written to disk. A workspace restores its tabs by starting a
/// fresh shell in each saved directory and replaying a bounded plain-text scrollback tail;
/// the original process is not preserved.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct TerminalTabSnapshot {
    #[serde(default)]
    pub panes: Vec<TerminalPaneSnapshot>,
    #[serde(default)]
    pub active: usize,
    #[serde(default)]
    pub split_axis: TerminalSplitSnapshot,
    /// The dock this tab was in, so a grouped layout survives a relaunch. Absent in older
    /// records, which restore into the bottom dock.
    #[serde(default)]
    pub dock: Dock,
    /// The zone this tab was placed in, when it was placed explicitly rather than by its
    /// dock. Absent in older records, which fall back to the dock projection.
    #[serde(default)]
    pub zone: Option<crate::terminal::zones::ZoneId>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum TerminalTabSnapshotRepr {
    Panes {
        panes: Vec<TerminalPaneSnapshot>,
        #[serde(default)]
        active: usize,
        #[serde(default)]
        split_axis: TerminalSplitSnapshot,
        #[serde(default)]
        dock: Dock,
        #[serde(default)]
        zone: Option<crate::terminal::zones::ZoneId>,
    },
    One {
        #[serde(default)]
        profile: Option<TerminalProfile>,
        #[serde(default)]
        title: String,
        #[serde(default)]
        cwd: Option<PathBuf>,
        #[serde(default)]
        title_from_shell: bool,
        #[serde(default)]
        dock: Dock,
        #[serde(default)]
        zone: Option<crate::terminal::zones::ZoneId>,
    },
}

impl<'de> Deserialize<'de> for TerminalTabSnapshot {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        Ok(match TerminalTabSnapshotRepr::deserialize(deserializer)? {
            TerminalTabSnapshotRepr::Panes {
                panes,
                active,
                split_axis,
                dock,
                zone,
            } => Self {
                panes,
                active,
                split_axis,
                dock,
                zone,
            },
            TerminalTabSnapshotRepr::One {
                profile,
                title,
                cwd,
                title_from_shell,
                dock,
                zone,
            } => Self {
                panes: vec![TerminalPaneSnapshot {
                    profile,
                    title,
                    cwd,
                    title_from_shell,
                    scrollback: String::new(),
                }],
                active: 0,
                split_axis: TerminalSplitSnapshot::Row,
                dock,
                zone,
            },
        })
    }
}

/// One workspace as it is written to disk. `project` indexes `WorkspaceInfo::projects`;
/// `None` means the snapshot outlived its project and should be skipped on restore.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct WorkspaceSnapshot {
    pub project: Option<usize>,
    pub name: String,
    /// The bottom dock spans the stage only (`BottomScope::StageOnly`). Absent in
    /// older records, which keep the full-width default.
    #[serde(default)]
    pub bottom_stage_only: bool,
    /// This workspace's panel order, visibility and fractions. Absent in older
    /// records, which fall back to the window layout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panel: Option<PanelInfo>,
    /// Shell tabs to recreate on launch. Absent in older records, which start one shell.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub terminals: Vec<TerminalTabSnapshot>,
    #[serde(default)]
    pub active_terminal: usize,
    /// This workspace is its project's remembered one. Absent in older records.
    #[serde(default)]
    pub last_active: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct WorkspaceInfo {
    pub split: SplitInfo,
    pub panel: PanelInfo,
    pub breakpoints: HashMap<PathBuf, Vec<LapceBreakpoint>>,
    /// Projects open in the window, in rail order. Empty for pre-Projects layouts.
    #[serde(default)]
    pub projects: Vec<ProjectSnapshot>,
    /// Workspaces in `WorkspaceSet` order, so `active_workspace` can index them.
    #[serde(default)]
    pub workspaces: Vec<WorkspaceSnapshot>,
    /// The window fallback panel's tabs, used when there is no project model.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub window_terminals: Vec<TerminalTabSnapshot>,
    #[serde(default)]
    pub window_active_terminal: usize,
    #[serde(default)]
    pub active_project: Option<usize>,
    #[serde(default)]
    pub active_workspace: Option<usize>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_workspace_records_have_no_terminal_tabs() {
        let snapshot: WorkspaceSnapshot =
            serde_json::from_str(r#"{"project":null,"name":"workspace"}"#).unwrap();
        assert!(snapshot.terminals.is_empty());
        assert_eq!(snapshot.active_terminal, 0);
    }

    #[test]
    fn a_terminal_tab_snapshot_keeps_its_zone() {
        let zone = crate::terminal::zones::ZoneId::next();
        let snapshot = TerminalTabSnapshot {
            zone: Some(zone),
            ..Default::default()
        };
        let json = serde_json::to_string(&snapshot).unwrap();
        let parsed: TerminalTabSnapshot = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.zone, Some(zone), "a placed tab keeps its zone");

        // A record from before zones existed has no zone and falls back to its dock.
        let older: TerminalTabSnapshot = serde_json::from_str(r#"{"panes":[]}"#).unwrap();
        assert_eq!(older.zone, None);
    }

    #[test]
    fn terminal_tab_snapshot_round_trips() {
        let tab = TerminalTabSnapshot {
            panes: vec![
                TerminalPaneSnapshot {
                    profile: Some(TerminalProfile {
                        name: "pwsh".to_string(),
                        ..Default::default()
                    }),
                    title: "src".to_string(),
                    cwd: Some(PathBuf::from("C:/src")),
                    title_from_shell: true,
                    scrollback: "cargo test\r\n70 passed".to_string(),
                },
                TerminalPaneSnapshot {
                    title: "C:/logs".to_string(),
                    ..Default::default()
                },
            ],
            active: 1,
            split_axis: TerminalSplitSnapshot::Column,
            dock: Dock::Stage,
            zone: None,
        };
        let json = serde_json::to_string(&tab).unwrap();
        assert!(json.contains("\"dock\":\"stage\""), "dock is written: {json}");
        let parsed: TerminalTabSnapshot = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, tab);
    }

    #[test]
    fn a_record_without_a_dock_restores_into_the_bottom_dock() {
        let parsed: TerminalTabSnapshot = serde_json::from_str(
            r#"{"panes":[{"title":"src"}],"active":0}"#,
        )
        .unwrap();
        assert_eq!(parsed.dock, Dock::Bottom);
    }

    #[test]
    fn older_flat_tab_snapshot_becomes_one_pane() {
        let parsed: TerminalTabSnapshot = serde_json::from_str(
            r#"{"title":"src","cwd":"C:/src","title_from_shell":true}"#,
        )
        .unwrap();
        assert_eq!(parsed.panes.len(), 1);
        assert_eq!(parsed.panes[0].title, "src");
        assert!(parsed.panes[0].scrollback.is_empty());
        assert_eq!(parsed.active, 0);
        assert_eq!(parsed.split_axis, TerminalSplitSnapshot::Row);
        assert_eq!(parsed.dock, Dock::Bottom);
    }
}
