use super::*;

/// The same presentation tree supplies every coordinate in one event, including
/// the strip transform, folder scroll offset and in-flight tile animation.
struct Frame {
    host: Retained<CALayer>,
    point: CGPoint,
}

impl Frame {
    fn new(view: &PanoLaunchpadView, point: CGPoint) -> Option<Self> {
        // SAFETY: the host is an AppKit layer on the main thread, used read-only.
        let host = unsafe { view.layer()?.presentationLayer() }?;
        Some(Self { host, point })
    }

    fn local(&self, layer: &CALayer) -> Option<CGPoint> {
        // SAFETY: use a read-only snapshot from the same main-thread layer tree.
        let rendered = unsafe { layer.presentationLayer() }?;
        if rendered.isHidden() || rendered.opacity() <= 0. {
            return None;
        }
        Some(self.host.convertPoint_toLayer(self.point, Some(&rendered)))
    }
}

#[derive(Clone, Copy, PartialOrd, Ord, PartialEq, Eq)]
enum Part {
    Padding,
    Label,
    Icon,
    Badge,
}

struct Hit {
    slot: Slot,
    part: Part,
    distance: f64,
}

#[derive(Clone, Copy)]
enum Intent {
    Click {
        jiggle: bool,
    },
    Merge {
        source: Option<Slot>,
        sticky: Option<Slot>,
    },
}

fn tile_hit(frame: &Frame, slot: Slot, node: &TileNode, intent: Intent) -> Option<Hit> {
    let pt = frame.local(&node.root)?;
    let cell = node.root.bounds();
    let icon = node.icon_holder.frame();
    let part = if let Intent::Merge { source, sticky } = intent {
        if source == Some(slot) {
            return None;
        }
        let sticky = sticky == Some(slot);
        let zone = match node.id {
            TileId::App(_) => {
                let margin = icon.size.width * 0.10 - if sticky { 6. } else { 0. };
                inset_rect(icon, margin, margin)
            }
            TileId::Folder(_) => inset_rect(
                cell,
                if sticky { 0. } else { 8. },
                if sticky { 0. } else { 6. },
            ),
        };
        if !rect_contains(zone, pt) {
            return None;
        }
        if rect_contains(icon, pt) {
            Part::Icon
        } else {
            Part::Padding
        }
    } else if matches!(intent, Intent::Click { jiggle: true })
        && node
            .delete_badge_rect
            .is_some_and(|r| rect_contains(inset_rect(r, -5., -5.), pt))
    {
        Part::Badge
    } else if rect_contains(icon, pt) {
        Part::Icon
    } else {
        let dx = match slot {
            Slot::Search(_) => 10.,
            Slot::Folder(_) => (cell.size.width - icon.size.width - 24.).max(10.) * 0.42,
            Slot::Grid { .. } => (cell.size.width - icon.size.width - 24.).max(8.) * 0.4,
        };
        if !rect_contains(inset_rect(cell, dx, 6.), pt) {
            return None;
        }
        if rect_contains(inset_rect(node.label_layer.frame(), 0., -2.), pt) {
            Part::Label
        } else {
            Part::Padding
        }
    };
    let x = pt.x - icon.origin.x - icon.size.width * 0.5;
    let y = pt.y - icon.origin.y - icon.size.height * 0.5;
    Some(Hit {
        slot,
        part,
        distance: x * x + y * y,
    })
}

impl PanoLaunchpadView {
    pub(super) fn hit_test(&self, pt: CGPoint) -> HitTarget {
        let st = self.ivars().state.borrow();
        self.scene_hit(
            &st,
            pt,
            Intent::Click {
                jiggle: st.jiggle_mode,
            },
        )
    }

    pub(super) fn merge_target(
        &self,
        st: &ViewState,
        pt: CGPoint,
        origin: &DragOrigin,
    ) -> Option<DropIntent> {
        if st.open_folder_id.is_some() || !st.search_query.trim().is_empty() {
            return None;
        }
        let source = match *origin {
            DragOrigin::MainGrid { page, index } => Some(Slot::Grid { page, index }),
            DragOrigin::Folder { .. } => None,
        };
        let sticky = st
            .prev_merge_target
            .map(|(page, index)| Slot::Grid { page, index });
        let HitTarget::Tile(TileTarget {
            slot: Slot::Grid { page, index },
            ..
        }) = self.scene_hit(st, pt, Intent::Merge { source, sticky })
        else {
            return None;
        };
        Some(DropIntent::MergeIntoFolder {
            page,
            target_index: index,
        })
    }

    fn scene_hit(&self, st: &ViewState, pt: CGPoint, intent: Intent) -> HitTarget {
        let layers = self.ivars().layers.borrow();
        let (Some(layers), Some(frame)) = (layers.as_ref(), Frame::new(self, pt)) else {
            return HitTarget::Inert;
        };
        // Reflow can move tiles through neighbouring padding. Prefer artwork, then
        // the nearest centre. An exact overlap cannot identify a safe target.
        let mut best: Option<Hit> = None;
        let mut ambiguous = false;
        let mut visit = |slot, node: &TileNode| {
            let Some(hit) = tile_hit(&frame, slot, node, intent) else {
                return;
            };
            if let Some(prev) = &best {
                if hit.part < prev.part || (hit.part == prev.part && hit.distance > prev.distance) {
                    return;
                }
                if hit.part == prev.part && hit.distance == prev.distance {
                    ambiguous = true;
                    return;
                }
            }
            best = Some(hit);
            ambiguous = false;
        };
        let background = if let Some(fid) = &st.open_folder_id {
            // The closing overlay still occludes the workspace.
            if st.folder_target_anim <= 0.5 {
                return HitTarget::Inert;
            }
            let (Some(folder), Some(fm), Some(host)) = (
                st.layout.find_folder(fid),
                self.folder_overlay_metrics_for_state(st),
                layers.folder_host_view.layer(),
            ) else {
                return HitTarget::Inert;
            };
            let Some(local) = frame.local(&host) else {
                return HitTarget::Inert;
            };
            let width = (folder.name.chars().count() as f64 * 26. + 48.)
                .clamp(110., fm.title_rect.size.width);
            if rect_contains(
                inset_rect(fm.title_rect, (fm.title_rect.size.width - width) / 2., -6.),
                local,
            ) {
                return HitTarget::FolderTitle;
            }
            if !rect_contains(fm.panel_rect, local) {
                return HitTarget::EmptyBackground;
            }
            for (&i, node) in &layers.folder_tiles {
                visit(Slot::Folder(i), node)
            }
            HitTarget::FolderPanelBackground
        } else {
            let pill = self.search_pill_rect();
            if rect_contains(self.search_right_btn_rect(pill), pt) {
                return if st.search_query.is_empty() {
                    HitTarget::SearchSettings
                } else {
                    HitTarget::SearchClear
                };
            }
            if rect_contains(pill, pt) {
                return HitTarget::SearchBox;
            }
            if !st.search_query.trim().is_empty() {
                for (i, node) in layers.search_tiles.iter().enumerate() {
                    visit(Slot::Search(i), node)
                }
            } else {
                if matches!(intent, Intent::Click { .. }) {
                    for (i, dot) in layers.dot_layers.iter().enumerate() {
                        if rect_contains(inset_rect(dot.frame(), -7., -7.), pt) {
                            return HitTarget::PageDot(i);
                        }
                    }
                }
                // Only mounted pages participate, including both sides of a swipe.
                for (&page, grid) in &layers.grid_pages {
                    for (index, node) in grid.nodes.iter().enumerate() {
                        visit(Slot::Grid { page, index }, node)
                    }
                }
            }
            HitTarget::EmptyBackground
        };
        if ambiguous {
            return HitTarget::Inert;
        }
        let Some(hit) = best else { return background };
        let Some(target) = layers.target_at(st, hit.slot) else {
            return HitTarget::Inert;
        };
        match (hit.part, hit.slot, &target.id) {
            (Part::Badge, _, TileId::App(path)) => HitTarget::UninstallBadge { path: path.clone() },
            (Part::Label, Slot::Grid { page, index }, TileId::Folder(_)) => {
                HitTarget::GridFolderLabel { page, index }
            }
            _ => HitTarget::Tile(target),
        }
    }
}
