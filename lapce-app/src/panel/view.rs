use std::{rc::Rc, sync::Arc};

use floem::{
    action::show_context_menu,
    AnyView, IntoView, View,
    event::{Event, EventListener, EventPropagation},
    kurbo::{Point, Size},
    menu::{Menu, MenuItem},
    reactive::{
        ReadSignal, RwSignal, SignalGet, SignalUpdate, SignalWith, create_rw_signal,
    },
    style::{CursorStyle, Style},
    taffy::AlignItems,
    unit::PxPctAuto,
    views::{
        Decorators, container, dyn_stack, empty, h_stack, label, stack,
        stack_from_iter, svg, tab, text,
    },
};

use super::{
    debug_view::debug_panel,
    global_search_view::global_search_panel,
    kind::PanelKind,
    plugin_view::plugin_panel,
    position::{PanelContainerPosition, PanelPosition},
    problem_view::problem_panel,
    source_control_view::source_control_panel,
};
use crate::{
    app::{clickable_icon_base, tooltip_label},
    config::{LapceConfig, color::LapceColor, icon::Icons},
    file_explorer::view::file_explorer_panel,
    panel::{
        call_hierarchy_view::show_hierarchy_panel, document_symbol::symbol_panel,
        implementation_view::implementation_panel,
        references_view::references_panel,
    },
    window_tab::{DragContent, WindowTabData},
};

pub fn foldable_panel_section(
    header: impl View + 'static,
    child: impl View + 'static,
    open: RwSignal<bool>,
    config: ReadSignal<Arc<LapceConfig>>,
) -> impl View {
    stack((
        h_stack((
            clickable_icon_base(
                move || {
                    if open.get() {
                        Icons::PANEL_FOLD_DOWN
                    } else {
                        Icons::PANEL_FOLD_UP
                    }
                },
                None::<Box<dyn Fn()>>,
                || false,
                || false,
                config,
            ),
            header.style(|s| s.align_items(AlignItems::Center).padding_left(3.0)),
        ))
        .style(move |s| {
            s.padding_horiz(10.0)
                .padding_vert(6.0)
                .width_pct(100.0)
                .cursor(CursorStyle::Pointer)
                .background(config.get().color(LapceColor::EDITOR_BACKGROUND))
        })
        .on_click_stop(move |_| {
            open.update(|open| *open = !*open);
        }),
        child.style(move |s| s.apply_if(!open.get(), |s| s.hide())),
    ))
}

/// A builder for creating a foldable panel out of sections
pub struct PanelBuilder {
    views: Vec<AnyView>,
    config: ReadSignal<Arc<LapceConfig>>,
    position: PanelPosition,
}
impl PanelBuilder {
    pub fn new(
        config: ReadSignal<Arc<LapceConfig>>,
        position: PanelPosition,
    ) -> Self {
        Self {
            views: Vec::new(),
            config,
            position,
        }
    }

    fn add_general(
        mut self,
        name: &'static str,
        height: Option<PxPctAuto>,
        view: impl View + 'static,
        open: RwSignal<bool>,
        style: impl Fn(Style) -> Style + 'static,
    ) -> Self {
        let position = self.position;
        let view = foldable_panel_section(
            text(name).style(move |s| s.selectable(false)),
            view,
            open,
            self.config,
        )
        .style(move |s| {
            let s = s.width_full().flex_col();
            // Use the manual height if given, otherwise if we're open behave flex,
            // otherwise, do nothing so that there's no height
            let s = if open.get() {
                if let Some(height) = height {
                    s.height(height)
                } else {
                    s.flex_grow(1.0f32).flex_basis(0.0)
                }
            } else if position.is_bottom() {
                s.flex_grow(0.3f32).flex_basis(0.0)
            } else {
                s
            };

            style(s)
        });
        self.views.push(view.into_any());
        self
    }

    /// Add a view to the panel
    pub fn add(
        self,
        name: &'static str,
        view: impl View + 'static,
        open: RwSignal<bool>,
    ) -> Self {
        self.add_general(name, None, view, open, std::convert::identity)
    }

    /// Add a view to the panel with a custom style applied to the overall header+section-content
    pub fn add_style(
        self,
        name: &'static str,
        view: impl View + 'static,
        open: RwSignal<bool>,
        style: impl Fn(Style) -> Style + 'static,
    ) -> Self {
        self.add_general(name, None, view, open, style)
    }

    /// Add a view to the panel with a custom height that is only used when the panel is open
    pub fn add_height(
        self,
        name: &'static str,
        height: impl Into<PxPctAuto>,
        view: impl View + 'static,
        open: RwSignal<bool>,
    ) -> Self {
        self.add_general(
            name,
            Some(height.into()),
            view,
            open,
            std::convert::identity,
        )
    }

    /// Add a view to the panel with a custom height that is only used when the panel is open
    /// and a custom style applied to the overall header+section-content
    pub fn add_height_style(
        self,
        name: &'static str,
        height: impl Into<PxPctAuto>,
        view: impl View + 'static,
        open: RwSignal<bool>,
        style: impl Fn(Style) -> Style + 'static,
    ) -> Self {
        self.add_general(name, Some(height.into()), view, open, style)
    }

    /// Add a view to the panel with a custom height that is only used when the panel is open
    pub fn add_height_pct(
        self,
        name: &'static str,
        height: f64,
        view: impl View + 'static,
        open: RwSignal<bool>,
    ) -> Self {
        self.add_general(
            name,
            Some(PxPctAuto::Pct(height)),
            view,
            open,
            std::convert::identity,
        )
    }

    /// Build the panel into a view
    pub fn build(self) -> impl View {
        stack_from_iter(self.views).style(move |s| {
            s.width_full()
                .apply_if(!self.position.is_bottom(), |s| s.flex_col())
        })
    }
}

/// The stage as a drop target for the terminal panel (roadmap 4.3).
///
/// Until now the stage could only be reached from the palette's `Move Terminal to Stage`;
/// dragging the terminal tab or its panel icon there did nothing, because the three panel
/// containers are the only drop zones. Two payloads are taken: a terminal group, which
/// goes below the editor with its shells running, and a file tab, which moves the editor
/// area here with its buffer, cursor and scroll position. Any other drag continues to the
/// layers below, so clicking in the stage and dropping a file on a terminal behave exactly
/// as before.
pub fn stage_drop_zone(window_tab_data: Rc<WindowTabData>) -> impl View {
    let dragging = window_tab_data.common.dragging;
    let config = window_tab_data.common.config;
    let dragging_over = create_rw_signal(false);
    let accepts_drop = move || {
        dragging.with(|dragging| {
            matches!(
                dragging,
                Some(DragContent::Panel(PanelKind::Terminal))
                    | Some(DragContent::Surface(_))
                    | Some(DragContent::EditorTab(_))
            )
        })
    };

    empty()
        .on_event(EventListener::DragEnter, move |_| {
            if accepts_drop() {
                dragging_over.set(true);
                EventPropagation::Stop
            } else {
                EventPropagation::Continue
            }
        })
        .on_event(EventListener::DragLeave, move |_| {
            if accepts_drop() {
                dragging_over.set(false);
                EventPropagation::Stop
            } else {
                EventPropagation::Continue
            }
        })
        .on_event(EventListener::Drop, move |_| {
            if !accepts_drop() {
                return EventPropagation::Continue;
            }
            dragging_over.set(false);
            match dragging.get_untracked() {
                // One tab dropped in the stage joins the stage group and keeps its shell;
                // the panel and its other tabs stay where they are.
                Some(DragContent::Surface(id)) => {
                    tracing::debug!("panel-drag: Drop stage surface={}", id.raw());
                    window_tab_data
                        .move_terminal_tab_to_dock(id, crate::surface::Dock::Stage);
                }
                // A file tab: the editor area comes here, the same result as `Move Editor
                // to Stage`. The split is mounted once, so the file keeps its state.
                Some(DragContent::EditorTab(_)) => {
                    tracing::debug!("panel-drag: Drop stage editor tab");
                    window_tab_data.move_editor_to_dock(crate::surface::Dock::Stage);
                }
                _ => {
                    tracing::debug!("panel-drag: Drop stage group");
                    window_tab_data.move_terminal_to_stage();
                }
            }
            EventPropagation::Stop
        })
        .style(move |s| {
            s.absolute()
                .size_pct(100.0, 100.0)
                .apply_if(dragging_over.get(), |s| {
                    s.background(
                        config
                            .get()
                            .color(LapceColor::EDITOR_DRAG_DROP_BACKGROUND),
                    )
                })
        })
        .debug_name("Stage Drop Zone")
}

pub fn panel_container_view(
    window_tab_data: Rc<WindowTabData>,
    position: PanelContainerPosition,
) -> impl View {
    let panel = window_tab_data.panel.clone();
    let config = window_tab_data.common.config;
    let dragging = window_tab_data.common.dragging;
    let current_size = create_rw_signal(Size::ZERO);
    let available_size = window_tab_data.panel.available_size;
    let drop_view = {
        let window_tab_data = window_tab_data.clone();
        move |position: PanelPosition| {
            let window_tab_data = window_tab_data.clone();
            let dropped = window_tab_data.clone();
            let dragging_over = create_rw_signal(false);
            let drop_dock = position.dock();
            // A panel or a single surface re-docks here. A file tab only where the editor
            // area has a placeholder of its own — the stage and the right dock — so the
            // bottom dock and the rail leave that drag to whatever is under them.
            let accepts_drop = move || {
                dragging.with(|d| match d.as_ref() {
                    Some(drag) if drag.is_panel() => true,
                    Some(DragContent::EditorTab(_)) => {
                        crate::panel::data::editor_dock_accepted(drop_dock)
                    }
                    _ => false,
                })
            };
            empty()
                .on_event(EventListener::DragEnter, move |_| {
                    tracing::debug!(
                        "panel-drag: DragEnter {:?} panel_drag={}",
                        position,
                        accepts_drop(),
                    );
                    if accepts_drop() {
                        dragging_over.set(true);
                        EventPropagation::Stop
                    } else {
                        EventPropagation::Continue
                    }
                })
                .on_event(EventListener::DragLeave, move |_| {
                    if accepts_drop() {
                        dragging_over.set(false);
                        EventPropagation::Stop
                    } else {
                        EventPropagation::Continue
                    }
                })
                .on_event(EventListener::Drop, move |_| {
                    tracing::debug!(
                        "panel-drag: Drop {:?} content={}",
                        position,
                        match dragging.get_untracked() {
                            Some(DragContent::Panel(kind)) => format!("{kind:?}"),
                            Some(DragContent::Surface(id)) => {
                                format!("surface {}", id.raw())
                            }
                            Some(DragContent::EditorTab(_)) => "editor-tab".to_string(),
                            Some(DragContent::Rail(_)) => "rail-row".to_string(),
                            None => "none".to_string(),
                        },
                    );
                    match dragging.get_untracked() {
                        // A single tab: only its dock record moves, so the panel, its
                        // other tabs and this tab's shell all stay as they are.
                        Some(DragContent::Surface(id)) => {
                            dragging_over.set(false);
                            dropped.move_terminal_tab_to_dock(id, position.dock());
                            EventPropagation::Stop
                        }
                        Some(DragContent::Panel(kind)) => {
                            dragging_over.set(false);
                            // One path for every way a panel changes dock: the drop has to
                            // clear `terminal_in_stage` and move the workspace's surface
                            // record too, exactly like the panel menus do.
                            dropped.move_panel_to_dock(kind, &position);
                            EventPropagation::Stop
                        }
                        // A file tab, moved as the editor area rather than as one tab:
                        // the split is mounted once, so the file keeps its buffer, cursor
                        // and scroll when it lands in the other dock.
                        Some(DragContent::EditorTab(_)) => {
                            dragging_over.set(false);
                            if dropped.move_editor_to_dock(drop_dock) {
                                EventPropagation::Stop
                            } else {
                                EventPropagation::Continue
                            }
                        }
                        _ => EventPropagation::Continue,
                    }
                })
                .style(move |s| {
                    s.size_pct(100.0, 100.0).apply_if(dragging_over.get(), |s| {
                        s.background(
                            config
                                .get()
                                .color(LapceColor::EDITOR_DRAG_DROP_BACKGROUND),
                        )
                    })
                })
        }
    };

    let resize_drag_view = {
        let panel = panel.clone();
        let panel_size = panel.size;
        let collapse = window_tab_data.clone();
        move |position: PanelContainerPosition| {
            panel.panel_info();
            let collapse = collapse.clone();
            let view = empty();
            let view_id = view.id();
            let drag_start: RwSignal<Option<Point>> = create_rw_signal(None);
            view.on_event_stop(EventListener::PointerDown, move |event| {
                view_id.request_active();
                if let Event::PointerDown(pointer_event) = event {
                    drag_start.set(Some(pointer_event.pos));
                }
            })
            .on_event_stop(EventListener::PointerMove, move |event| {
                if let Event::PointerMove(pointer_event) = event {
                    if let Some(drag_start_point) = drag_start.get_untracked() {
                        let current_size = current_size.get_untracked();
                        let available_size = available_size.get_untracked();
                        match position {
                            PanelContainerPosition::Left => {
                                let new_size = current_size.width
                                    + pointer_event.pos.x
                                    - drag_start_point.x;
                                let current_panel_size = panel_size.get_untracked();
                                let new_size = new_size
                                    .max(150.0)
                                    .min(available_size.width - 150.0 - 150.0);
                                if new_size != current_panel_size.left {
                                    panel_size.update(|size| {
                                        size.left = new_size;
                                        size.right = size.right.min(
                                            available_size.width - new_size - 150.0,
                                        )
                                    })
                                }
                            }
                            PanelContainerPosition::Bottom => {
                                let new_size = current_size.height
                                    - (pointer_event.pos.y - drag_start_point.y);
                                let maximized = panel.panel_bottom_maximized(false);
                                if (maximized
                                    && new_size < available_size.height - 50.0)
                                    || (!maximized
                                        && new_size > available_size.height - 50.0)
                                {
                                    panel.toggle_bottom_maximize();
                                }

                                let new_size = new_size
                                    .max(100.0)
                                    .min(available_size.height - 100.0);
                                let current_size =
                                    panel_size.with_untracked(|s| s.bottom);
                                if current_size != new_size {
                                    panel_size.update(|size| {
                                        size.bottom = new_size;
                                    })
                                }
                            }
                            PanelContainerPosition::Right => {
                                let new_size = current_size.width
                                    - (pointer_event.pos.x - drag_start_point.x);
                                let current_panel_size = panel_size.get_untracked();
                                let new_size = new_size
                                    .max(150.0)
                                    .min(available_size.width - 150.0 - 150.0);
                                if new_size != current_panel_size.right {
                                    panel_size.update(|size| {
                                        size.right = new_size;
                                        size.left = size.left.min(
                                            available_size.width - new_size - 150.0,
                                        )
                                    })
                                }
                            }
                        }
                    }
                }
            })
            .on_event_stop(EventListener::PointerUp, move |_| {
                drag_start.set(None);
            })
            // Roadmap 4.3: double-clicking the bottom divider collapses the dock. It goes
            // through the same toggle as Ctrl+J, so focus leaves the hidden terminal and
            // the saved layout records the collapse (`workspace_info` captures it).
            .on_double_click(move |_| {
                if position == PanelContainerPosition::Bottom {
                    collapse.toggle_container_visual(&PanelContainerPosition::Bottom);
                    EventPropagation::Stop
                } else {
                    EventPropagation::Continue
                }
            })
            .style(move |s| {
                let is_dragging = drag_start.get().is_some();
                let current_size = current_size.get();
                let config = config.get();
                s.absolute()
                    .apply_if(position == PanelContainerPosition::Bottom, |s| {
                        // A 6 px band, half above the panel, so the top edge stays
                        // grabbable; z-index keeps it above the header at the edge.
                        s.width_pct(100.0).height(6.0).margin_top(-3.0).z_index(3)
                    })
                    .apply_if(position == PanelContainerPosition::Left, |s| {
                        s.width(4.0)
                            .margin_left(current_size.width as f32 - 2.0)
                            .height_pct(100.0)
                    })
                    .apply_if(position == PanelContainerPosition::Right, |s| {
                        s.width(4.0).margin_left(-2.0).height_pct(100.0)
                    })
                    .apply_if(is_dragging, |s| {
                        s.background(config.color(LapceColor::EDITOR_CARET))
                            .apply_if(
                                position == PanelContainerPosition::Bottom,
                                |s| s.cursor(CursorStyle::RowResize),
                            )
                            .apply_if(
                                position != PanelContainerPosition::Bottom,
                                |s| s.cursor(CursorStyle::ColResize),
                            )
                            .z_index(2)
                    })
                    .hover(|s| {
                        s.background(config.color(LapceColor::EDITOR_CARET))
                            .apply_if(
                                position == PanelContainerPosition::Bottom,
                                |s| s.cursor(CursorStyle::RowResize),
                            )
                            .apply_if(
                                position != PanelContainerPosition::Bottom,
                                |s| s.cursor(CursorStyle::ColResize),
                            )
                            .z_index(2)
                    })
            })
        }
    };

    let is_bottom = position.is_bottom();
    stack((
        panel_picker(window_tab_data.clone(), position.first()),
        panel_view(window_tab_data.clone(), position.first()),
        panel_view(window_tab_data.clone(), position.second()),
        panel_picker(window_tab_data.clone(), position.second()),
        resize_drag_view(position),
        stack((drop_view(position.first()), drop_view(position.second()))).style(
            move |s| {
                // The drop layer stays inert until a payload it can take is in flight: a
                // panel or single surface here, or a file tab where the editor area has a
                // placeholder (the right dock, the stage). Otherwise it would swallow
                // every other drag crossing the dock.
                let takes_drag = dragging.with(|d| match d.as_ref() {
                    Some(drag) if drag.is_panel() => true,
                    Some(DragContent::EditorTab(_)) => {
                        crate::panel::data::editor_dock_accepted(position.dock())
                    }
                    _ => false,
                });
                s.absolute()
                    .size_pct(100.0, 100.0)
                    .apply_if(!is_bottom, |s| s.flex_col())
                    .apply_if(!takes_drag, |s| s.pointer_events_none())
            },
        ),
    ))
    .on_resize(move |rect| {
        let size = rect.size();
        if size != current_size.get_untracked() {
            current_size.set(size);
        }
    })
    .style(move |s| {
        let size = panel.size.with(|s| match position {
            PanelContainerPosition::Left => s.left,
            PanelContainerPosition::Bottom => s.bottom,
            PanelContainerPosition::Right => s.right,
        });
        let is_maximized = panel.panel_bottom_maximized(true);
        let config = config.get();
        s.apply_if(!panel.is_container_shown(&position, true), |s| s.hide())
            .apply_if(position == PanelContainerPosition::Bottom, |s| {
                s.width_pct(100.0)
                    .apply_if(!is_maximized, |s| {
                        s.border_top(1.0).height(size as f32)
                    })
                    .apply_if(is_maximized, |s| s.height_pct(100.0))
            })
            .apply_if(position == PanelContainerPosition::Left, |s| {
                s.border_right(1.0)
                    .width(size as f32)
                    .height_pct(100.0)
                    .background(config.color(LapceColor::PANEL_BACKGROUND))
            })
            .apply_if(position == PanelContainerPosition::Right, |s| {
                // Fills the right column, which leaves room for the bottom reserve.
                s.border_left(1.0)
                    .width(size as f32)
                    .flex_grow(1.0f32)
                    .background(config.color(LapceColor::PANEL_BACKGROUND))
            })
            .apply_if(!is_bottom, |s| s.flex_col())
            .border_color(config.color(LapceColor::LAPCE_BORDER))
            .color(config.color(LapceColor::PANEL_FOREGROUND))
    })
    .debug_name(format!("{:?} Panel Container View", position))
}

fn panel_view(
    window_tab_data: Rc<WindowTabData>,
    position: PanelPosition,
) -> impl View {
    let panel = window_tab_data.panel.clone();
    let panels = move || {
        panel
            .panels
            .with(|p| p.get(&position).cloned().unwrap_or_default())
    };
    let active_fn = move || {
        panel
            .styles
            .with(|s| s.get(&position).map(|s| s.active).unwrap_or(0))
    };
    tab(
        active_fn,
        panels,
        |p| *p,
        move |kind| {
            let view = match kind {
                PanelKind::Projects => {
                    crate::app::projects_panel(window_tab_data.clone()).into_any()
                }
                PanelKind::Terminal => {
                    // The terminal views are mounted once in the workbench's terminal
                    // layer; this placeholder only reports where the dock put them.
                    let slot = window_tab_data.panel.terminal_slot;
                    empty()
                        .on_move(move |origin| {
                            slot.update(|rect| {
                                *rect = floem::kurbo::Rect::from_origin_size(
                                    origin,
                                    rect.size(),
                                );
                            })
                        })
                        .on_resize(move |rect| {
                            slot.update(|slot| {
                                *slot = floem::kurbo::Rect::from_origin_size(
                                    slot.origin(),
                                    rect.size(),
                                );
                            })
                        })
                        .into_any()
                }
                PanelKind::FileExplorer => {
                    file_explorer_panel(window_tab_data.clone(), position).into_any()
                }
                PanelKind::SourceControl => {
                    source_control_panel(window_tab_data.clone(), position)
                        .into_any()
                }
                PanelKind::Plugin => {
                    plugin_panel(window_tab_data.clone(), position).into_any()
                }
                PanelKind::Search => {
                    global_search_panel(window_tab_data.clone(), position).into_any()
                }
                PanelKind::Problem => {
                    problem_panel(window_tab_data.clone(), position).into_any()
                }
                PanelKind::Debug => {
                    debug_panel(window_tab_data.clone(), position).into_any()
                }
                PanelKind::CallHierarchy => {
                    show_hierarchy_panel(window_tab_data.clone(), position)
                        .into_any()
                }
                PanelKind::DocumentSymbol => {
                    symbol_panel(window_tab_data.clone(), position).into_any()
                }
                PanelKind::References => {
                    references_panel(window_tab_data.clone(), position).into_any()
                }
                PanelKind::Implementation => {
                    implementation_panel(window_tab_data.clone(), position)
                        .into_any()
                }
            };
            view.style(|s| s.size_pct(100.0, 100.0))
        },
    )
    .style(move |s| {
        s.size_pct(100.0, 100.0).apply_if(
            !panel.is_position_shown(&position, true)
                || panel.is_position_empty(&position, true),
            |s| s.hide(),
        )
    })
}

pub fn panel_header(
    header: String,
    config: ReadSignal<Arc<LapceConfig>>,
) -> impl View {
    container(label(move || header.clone())).style(move |s| {
        s.padding_horiz(10.0)
            .padding_vert(6.0)
            .width_pct(100.0)
            .background(config.get().color(LapceColor::EDITOR_BACKGROUND))
    })
}

fn panel_picker(
    window_tab_data: Rc<WindowTabData>,
    position: PanelPosition,
) -> impl View {
    let panel = window_tab_data.panel.clone();
    let panels = panel.panels;
    let config = window_tab_data.common.config;
    let dragging = window_tab_data.common.dragging;
    let is_bottom = position.is_bottom();
    let is_first = position.is_first();
    let add_menu_data = window_tab_data.clone();
    let icons = dyn_stack(
        move || {
            panel
                .panels
                .with(|panels| panels.get(&position).cloned().unwrap_or_default())
        },
        |p| *p,
        move |p| {
            let window_tab_data = window_tab_data.clone();
            let tooltip = match p {
                PanelKind::Projects => "Projects",
                PanelKind::Terminal => "Terminal",
                PanelKind::FileExplorer => "File Explorer",
                PanelKind::SourceControl => "Source Control",
                PanelKind::Plugin => "Plugins",
                PanelKind::Search => "Search",
                PanelKind::Problem => "Problems",
                PanelKind::Debug => "Debug",
                PanelKind::CallHierarchy => "Call Hierarchy",
                PanelKind::DocumentSymbol => "Document Symbol",
                PanelKind::References => "References",
                PanelKind::Implementation => "Implementation",
            };
            let icon = p.svg_name();
            let started_drag = floem::reactive::create_rw_signal(false);
            let pressed = floem::reactive::create_rw_signal(false);
            let is_active = {
                let window_tab_data = window_tab_data.clone();
                move || {
                    if let Some((active_panel, shown)) = window_tab_data
                        .panel
                        .active_panel_at_position(&position, true)
                    {
                        shown && active_panel == p
                    } else {
                        false
                    }
                }
            };
            container(stack((
                // The drag source must not sit under a click handler: an inner
                // `on_click_stop` claims the press and the drag never starts (logged:
                // PointerDown arrived, DragStart never did). So the icon has no click
                // handler of its own; a release that was not a drag toggles the panel.
                tooltip_label(
                    config,
                    // Built by hand instead of with `clickable_icon_base`: that helper has
                    // an `:active` style, and a view with one captures the pointer on press,
                    // which keeps the drag from starting.
                    container(svg(move || config.get().ui_svg(icon)).style(move |s| {
                        let config = config.get();
                        let size = config.ui.icon_size() as f32;
                        s.size(size, size)
                            .color(config.color(LapceColor::LAPCE_ICON_ACTIVE))
                    }))
                    .style(move |s| {
                        let config = config.get();
                        s.padding(4.0)
                            .border_radius(6.0)
                            .border(1.0)
                            .border_color(floem::peniko::Color::TRANSPARENT)
                            .hover(|s| {
                                s.cursor(CursorStyle::Pointer).background(
                                    config.color(LapceColor::PANEL_HOVERED_BACKGROUND),
                                )
                            })
                    }),
                    move || tooltip,
                )
                .draggable()
                .on_event_cont(EventListener::PointerDown, {
                    let started_drag = started_drag;
                    move |_| {
                        started_drag.set(false);
                        pressed.set(true);
                    }
                })
                .on_event_cont(EventListener::PointerUp, {
                    let window_tab_data = window_tab_data.clone();
                    let started_drag = started_drag;
                    move |_| {
                        // A drag released over another icon delivers PointerUp there too;
                        // only the icon that took the press may toggle its panel.
                        let was_pressed = pressed.get_untracked();
                        pressed.set(false);
                        if was_pressed && !started_drag.get_untracked() {
                            window_tab_data.toggle_panel_visual(p);
                        }
                    }
                })
                .on_event_stop(EventListener::DragStart, move |_| {
                    started_drag.set(true);
                    dragging.set(Some(DragContent::Panel(p)));
                })
                .on_event_stop(EventListener::DragEnd, move |_| {
                    dragging.set(None);
                })
                .dragging_style(move |s| {
                    let config = config.get();
                    s.border(1.0)
                        .border_radius(6.0)
                        .border_color(config.color(LapceColor::LAPCE_BORDER))
                        .padding(6.0)
                        .background(
                            config
                                .color(LapceColor::PANEL_BACKGROUND)
                                .multiply_alpha(0.7),
                        )
                })
                .style(|s| s.padding(1.0))
                .on_secondary_click_stop({
                    let window_tab_data = window_tab_data.clone();
                    move |_| {
                        let mut menu = Menu::new("");
                        for (label, target) in [
                            ("Move to Left Dock", PanelPosition::LeftTop),
                            ("Move to Right Dock", PanelPosition::RightTop),
                            ("Move to Bottom Dock", PanelPosition::BottomLeft),
                        ] {
                            let window_tab_data = window_tab_data.clone();
                            menu = menu.entry(MenuItem::new(label).action(move || {
                                window_tab_data.move_panel_to_dock(p, &target);
                            }));
                        }
                        show_context_menu(menu, None);
                    }
                }),
                label(|| "".to_string()).style(move |s| {
                    s.selectable(false)
                        .pointer_events_none()
                        .absolute()
                        .size_pct(100.0, 100.0)
                        .apply_if(!is_bottom && is_first, |s| s.margin_top(2.0))
                        .apply_if(!is_bottom && !is_first, |s| s.margin_top(-2.0))
                        .apply_if(is_bottom && is_first, |s| s.margin_left(-2.0))
                        .apply_if(is_bottom && !is_first, |s| s.margin_left(2.0))
                        .apply_if(is_active(), |s| {
                            s.apply_if(!is_bottom && is_first, |s| {
                                s.border_bottom(2.0)
                            })
                            .apply_if(!is_bottom && !is_first, |s| s.border_top(2.0))
                            .apply_if(is_bottom && is_first, |s| s.border_left(2.0))
                            .apply_if(is_bottom && !is_first, |s| {
                                s.border_right(2.0)
                            })
                        })
                        .border_color(
                            config
                                .get()
                                .color(LapceColor::LAPCE_TAB_ACTIVE_UNDERLINE),
                        )
                }),
            )))
            .style(|s| s.padding(6.0))
        },
    )
    .style(move |s| {
        s.border_color(config.get().color(LapceColor::LAPCE_BORDER))
            .apply_if(
                panels.with(|p| {
                    p.get(&position).map(|p| p.is_empty()).unwrap_or(true)
                }),
                |s| s.hide(),
            )
            .apply_if(is_bottom, |s| s.flex_col())
            .apply_if(is_bottom && is_first, |s| s.border_right(1.0))
            .apply_if(is_bottom && !is_first, |s| s.border_left(1.0))
            .apply_if(!is_bottom && is_first, |s| s.border_bottom(1.0))
            .apply_if(!is_bottom && !is_first, |s| s.border_top(1.0))
    });

    let add = label(|| "+".to_string())
        .on_click_stop(move |_| {
            let mut menu = Menu::new("");
            for (label, kind) in [
                ("File Explorer", PanelKind::FileExplorer),
                ("Terminal", PanelKind::Terminal),
                ("Source Control", PanelKind::SourceControl),
                ("Search", PanelKind::Search),
                ("Problems", PanelKind::Problem),
                ("Document Symbol", PanelKind::DocumentSymbol),
            ] {
                let window_tab_data = add_menu_data.clone();
                let position = position;
                menu = menu.entry(MenuItem::new(label).action(move || {
                    window_tab_data.move_panel_to_dock(kind, &position);
                }));
            }
            show_context_menu(menu, None);
        })
        .style(move |s| {
            let config = config.get();
            s.padding_horiz(6.0)
                .padding_vert(6.0)
                .font_size(config.ui.font_size() as f32 + 2.0)
                .color(config.color(LapceColor::LAPCE_ICON_ACTIVE))
                .selectable(false)
                .hover(|s| s.cursor(CursorStyle::Pointer))
                .apply_if(
                    !matches!(
                        position,
                        PanelPosition::RightTop | PanelPosition::RightBottom
                    ),
                    |s| s.hide(),
                )
        });

    stack((icons, add))
}
