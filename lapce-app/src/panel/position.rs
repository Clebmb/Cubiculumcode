use serde::{Deserialize, Serialize};

use crate::surface::Dock;

#[derive(Eq, PartialEq, Hash, Clone, Copy, Debug, Serialize, Deserialize)]
pub enum PanelPosition {
    LeftTop,
    LeftBottom,
    BottomLeft,
    BottomRight,
    RightTop,
    RightBottom,
}

impl PanelPosition {
    pub fn is_bottom(&self) -> bool {
        matches!(self, PanelPosition::BottomLeft | PanelPosition::BottomRight)
    }

    pub fn is_right(&self) -> bool {
        matches!(self, PanelPosition::RightTop | PanelPosition::RightBottom)
    }

    pub fn is_left(&self) -> bool {
        matches!(self, PanelPosition::LeftTop | PanelPosition::LeftBottom)
    }

    pub fn is_first(&self) -> bool {
        matches!(
            self,
            PanelPosition::LeftTop
                | PanelPosition::BottomLeft
                | PanelPosition::RightTop
        )
    }

    /// The roadmap dock this position belongs to.
    ///
    /// The stage is not a panel position (it is the centre region), so a terminal placed
    /// there is addressed separately. Everything else maps one-to-one, which is what
    /// lets a dock ask for its own terminal group instead of assuming the bottom dock.
    pub fn dock(&self) -> Dock {
        match self {
            PanelPosition::LeftTop | PanelPosition::LeftBottom => Dock::Rail,
            PanelPosition::BottomLeft | PanelPosition::BottomRight => Dock::Bottom,
            PanelPosition::RightTop | PanelPosition::RightBottom => Dock::Right,
        }
    }

    pub fn peer(&self) -> PanelPosition {
        match &self {
            PanelPosition::LeftTop => PanelPosition::LeftBottom,
            PanelPosition::LeftBottom => PanelPosition::LeftTop,
            PanelPosition::BottomLeft => PanelPosition::BottomRight,
            PanelPosition::BottomRight => PanelPosition::BottomLeft,
            PanelPosition::RightTop => PanelPosition::RightBottom,
            PanelPosition::RightBottom => PanelPosition::RightTop,
        }
    }
}

#[derive(Eq, PartialEq, Hash, Clone, Copy, Debug)]
pub enum PanelContainerPosition {
    Left,
    Bottom,
    Right,
}

impl PanelContainerPosition {
    /// The roadmap dock this container is (`position.rs`'s `dock` for a whole region).
    pub fn dock(&self) -> Dock {
        match self {
            PanelContainerPosition::Left => Dock::Rail,
            PanelContainerPosition::Bottom => Dock::Bottom,
            PanelContainerPosition::Right => Dock::Right,
        }
    }

    pub fn is_bottom(&self) -> bool {
        matches!(self, PanelContainerPosition::Bottom)
    }

    pub fn first(&self) -> PanelPosition {
        match self {
            PanelContainerPosition::Left => PanelPosition::LeftTop,
            PanelContainerPosition::Bottom => PanelPosition::BottomLeft,
            PanelContainerPosition::Right => PanelPosition::RightTop,
        }
    }

    pub fn second(&self) -> PanelPosition {
        match self {
            PanelContainerPosition::Left => PanelPosition::LeftBottom,
            PanelContainerPosition::Bottom => PanelPosition::BottomRight,
            PanelContainerPosition::Right => PanelPosition::RightBottom,
        }
    }
}
