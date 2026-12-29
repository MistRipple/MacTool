use super::*;

impl PanoLaunchpadView {
    pub(super) fn ensure_anim_timer(&self) {
        if self.ivars().anim_timer.borrow().is_some() {
            return;
        }
        self.ivars().state.borrow_mut().last_anim_tick = Some(Instant::now());
        let view_ref: Retained<PanoLaunchpadView> = self.retain();
        let block = RcBlock::new(move |_timer: std::ptr::NonNull<NSTimer>| {
            view_ref.tick_animation();
        });
        let timer = unsafe {
            NSTimer::scheduledTimerWithTimeInterval_repeats_block(1.0 / 120.0, true, &block)
        };
        // Register in NSRunLoopCommonModes so rapid clicks, mouse tracking, and gestures
        // NEVER pause or stutter the 120Hz animation loop!
        unsafe {
            NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
        }
        *self.ivars().anim_timer.borrow_mut() = Some(timer);
    }

    pub(super) fn tick_animation(&self) {
        let mut still_running = false;
        let mut present_moved = false;
        let mut present_done_cb: Option<Box<dyn FnOnce()>> = None;
        let mut settings_moved: Option<(f64, bool)> = None;
        let mut page_moved = false;
        let mut folder_moved = false;
        let mut folder_scrolled = false;
        let mut folder_closed_cleanup = false;
        let mut trigger_jiggle = false;
        let mut release_pressed_for_jiggle: Option<TileTarget> = None;
        let mut added_trailing_page = false;
        let mut spring_open_folder: Option<String> = None;
        let mut spring_close_folder_back_to_main = false;
        let mut post_drag_pt: Option<CGPoint> = None;

        {
            let mut st = self.ivars().state.borrow_mut();
            let now = Instant::now();
            let dt = st
                .last_anim_tick
                .map(|t| now.duration_since(t).as_secs_f64().clamp(0.002, 0.032))
                .unwrap_or(1.0 / 120.0);
            st.last_anim_tick = Some(now);

            // 0. Unified Plan A critically-damped Apple spring for Launchpad open (~280ms) & close (~220ms)
            let pdiff = st.present_target - st.present_progress;
            if pdiff.abs() > 0.0025 || st.present_vel.abs() > 0.02 {
                let (stiffness, damping) = if st.present_target > 0.5 {
                    tile_layer::motion::SPRING_OPEN
                } else {
                    tile_layer::motion::SPRING_CLOSE
                };
                let accel = pdiff * stiffness - st.present_vel * damping;
                st.present_vel += accel * dt;
                st.present_progress = (st.present_progress + st.present_vel * dt).clamp(0.0, 1.0);
                present_moved = true;
                still_running = true;
            } else if pdiff.abs() > 0.0 || st.present_vel != 0.0 || st.present_done_cb.is_some() {
                st.present_progress = st.present_target;
                st.present_vel = 0.0;
                present_moved = true;
                present_done_cb = st.present_done_cb.take();
            }

            // 0b. Unified Plan A critically-damped spring for borderless Settings glass card
            let sdiff = st.settings_target_anim - st.settings_anim;
            if sdiff.abs() > 0.002 || st.settings_vel.abs() > 0.02 {
                let (stiffness, damping) = if st.settings_target_anim > 0.5 {
                    tile_layer::motion::SPRING_OPEN
                } else {
                    tile_layer::motion::SPRING_CLOSE
                };
                let accel = sdiff * stiffness - st.settings_vel * damping;
                st.settings_vel += accel * dt;
                st.settings_anim = (st.settings_anim + st.settings_vel * dt).clamp(0.0, 1.0);
                settings_moved = Some((st.settings_anim, st.settings_target_anim > 0.5));
                present_moved = true;
                still_running = true;
            } else if sdiff.abs() > 0.0 || st.settings_vel != 0.0 {
                st.settings_anim = st.settings_target_anim;
                st.settings_vel = 0.0;
                settings_moved = Some((st.settings_anim, st.settings_target_anim > 0.5));
                present_moved = true;
            }

            // 1. Unified Plan A critically-damped spring for horizontal page transitions
            if !st.swiping {
                let target = st.current_page as f64;
                let displacement = target - st.scroll_offset;
                if displacement.abs() > 0.0008 || st.scroll_vel.abs() > 0.015 {
                    let (stiffness, damping) = tile_layer::motion::SPRING_PAGE;
                    let accel = displacement * stiffness - st.scroll_vel * damping;
                    st.scroll_vel += accel * dt;
                    st.scroll_offset += st.scroll_vel * dt;
                    page_moved = true;
                    still_running = true;
                } else {
                    if (st.scroll_offset - target).abs() > 0.0 {
                        st.scroll_offset = target;
                        page_moved = true;
                    }
                    st.scroll_vel = 0.0;
                }
            }

            // 2. Unified Plan A critically-damped spring for folder Hero morph open & close
            let fdisp = st.folder_target_anim - st.folder_anim;
            if fdisp.abs() > 0.002 || st.folder_vel.abs() > 0.02 {
                let (stiffness, damping) = if st.folder_target_anim > 0.5 {
                    tile_layer::motion::SPRING_OPEN
                } else {
                    tile_layer::motion::SPRING_CLOSE
                };
                let accel = fdisp * stiffness - st.folder_vel * damping;
                st.folder_vel += accel * dt;
                st.folder_anim = (st.folder_anim + st.folder_vel * dt).clamp(0.0, 1.0);
                folder_moved = true;
                still_running = true;
            } else if (st.folder_anim - st.folder_target_anim).abs() > 0.0 || st.folder_vel != 0.0 {
                st.folder_anim = st.folder_target_anim;
                st.folder_vel = 0.0;
                folder_moved = true;
                if st.folder_anim <= 0.001 {
                    st.open_folder_id = None;
                    st.folder_origin_rect = None;
                    folder_closed_cleanup = true;
                }
            }

            // 2b. Long-press (~500ms stationary hold) enters iOS jiggle edit mode!
            if let Some(since) = st.long_press_since {
                let dragging = st.drag.as_ref().is_some_and(|d| d.active);
                if dragging {
                    st.long_press_since = None;
                } else if since.elapsed().as_millis() >= 500 {
                    st.long_press_since = None;
                    release_pressed_for_jiggle = st.pressed.take();
                    trigger_jiggle = true;
                } else {
                    still_running = true;
                }
            }

            // 2c. Smooth 120Hz vertical inertial scroll & rubber-band spring inside overflowing folders
            if st.open_folder_id.is_some()
                && !st.folder_scrolling
                && let Some(fm) = self.folder_overlay_metrics_for_state(&st)
                && fm.max_scroll_y > 0.5
            {
                if st.folder_scroll_y < 0.0 || st.folder_scroll_y > fm.max_scroll_y {
                    let target = st.folder_scroll_y.clamp(0.0, fm.max_scroll_y);
                    let disp = target - st.folder_scroll_y;
                    let accel = disp * 320.0 - st.folder_scroll_vel_y * 34.0;
                    st.folder_scroll_vel_y += accel * dt;
                    st.folder_scroll_y += st.folder_scroll_vel_y * dt;
                    if disp.abs() < 0.3 && st.folder_scroll_vel_y.abs() < 2.0 {
                        st.folder_scroll_y = target;
                        st.folder_scroll_vel_y = 0.0;
                    } else {
                        still_running = true;
                    }
                    folder_scrolled = true;
                } else if st.folder_scroll_vel_y.abs() > 4.0 {
                    st.folder_scroll_y = (st.folder_scroll_y + st.folder_scroll_vel_y * dt)
                        .clamp(0.0, fm.max_scroll_y);
                    st.folder_scroll_vel_y *= (-8.5 * dt).exp();
                    if st.folder_scroll_y <= 0.0 || st.folder_scroll_y >= fm.max_scroll_y {
                        st.folder_scroll_vel_y = 0.0;
                    } else if st.folder_scroll_vel_y.abs() > 4.0 {
                        still_running = true;
                    }
                    folder_scrolled = true;
                }
            }

            // 3. Drag timers: main-grid edge-flip, iOS spring-loaded folder open,
            //    in-folder smooth vertical auto-scroll, and spring-close back to main grid!
            let mut edge_flip: Option<i32> = None;
            let mut in_folder_scroll_dir: i32 = 0;
            let mut trigger_spring_open: Option<String> = None;
            let mut trigger_spring_close = false;

            if let Some(ref mut drag) = st.drag
                && drag.active
            {
                post_drag_pt = Some(drag.current_point);
                if drag.edge_hover_dir != 0 {
                    still_running = true;
                    match drag.source {
                        DragSource::MainGrid { .. } => {
                            if let Some(since) = drag.edge_hover_since
                                && since.elapsed().as_millis() >= 440
                            {
                                edge_flip = Some(drag.edge_hover_dir);
                                drag.edge_hover_since = Some(now);
                            }
                        }
                        DragSource::MainIntoOpenFolder { .. } | DragSource::FolderApp { .. } => {
                            in_folder_scroll_dir = drag.edge_hover_dir;
                        }
                    }
                }

                // Deliberate spring-load open (~1.1s hover): normal quick drops (< 1.1s) onto a
                // collapsed folder absorb silently WITHOUT popping the folder open, while
                // intentionally holding over the folder for > 1.1s opens it for exact slot order.
                if let Some((ref fid, since)) = drag.spring_folder_hover {
                    still_running = true;
                    if since.elapsed().as_millis() >= 1100 {
                        trigger_spring_open = Some(fid.clone());
                    }
                }

                // iOS Spring-close back to main grid whenever ANY dragged app is pulled outside
                // the open folder card:
                // - `FolderApp` (pulled out of its own folder): crisp 220ms auto-close so the user
                //   can place it anywhere on the main grid or directly into another folder!
                // - `MainIntoOpenFolder` (pulled back out after entering): 420ms dwell to return.
                if let Some(since) = drag.outside_folder_since {
                    match drag.source {
                        DragSource::FolderApp { .. } => {
                            still_running = true;
                            if since.elapsed().as_millis() >= 220 {
                                trigger_spring_close = true;
                            }
                        }
                        DragSource::MainIntoOpenFolder { .. } => {
                            still_running = true;
                            if since.elapsed().as_millis() >= 420 {
                                trigger_spring_close = true;
                            }
                        }
                        _ => {}
                    }
                }
            }

            if let Some(fid) = trigger_spring_open
                && let Some(ref mut drag) = st.drag
                && let DragSource::MainGrid {
                    origin,
                    item: GridItem::App { path },
                } = drag.source.clone()
            {
                drag.source = DragSource::MainIntoOpenFolder {
                    origin,
                    app_path: path,
                    folder_id: fid.clone(),
                };
                drag.spring_folder_hover = None;
                drag.outside_folder_since = None;
                drag.entered_open_folder = false;
                drag.spring_opened_at = Some(now);
                drag.edge_hover_dir = 0;
                drag.edge_hover_since = None;
                spring_open_folder = Some(fid);
                still_running = true;
            }

            if trigger_spring_close && let Some(ref mut drag) = st.drag {
                let transitioned = match drag.source.clone() {
                    DragSource::MainIntoOpenFolder {
                        origin, app_path, ..
                    } => Some(DragSource::MainGrid {
                        origin,
                        item: GridItem::app(app_path),
                    }),
                    DragSource::FolderApp {
                        folder_id,
                        index,
                        app_path,
                    } => Some(DragSource::MainGrid {
                        origin: DragOrigin::Folder { folder_id, index },
                        item: GridItem::app(app_path),
                    }),
                    _ => None,
                };
                if let Some(next_source) = transitioned {
                    drag.source = next_source;
                    drag.outside_folder_since = None;
                    drag.entered_open_folder = false;
                    drag.spring_opened_at = None;
                    drag.edge_hover_dir = 0;
                    drag.edge_hover_since = None;
                    spring_close_folder_back_to_main = true;
                    still_running = true;
                }
            }

            if in_folder_scroll_dir != 0
                && let Some(fm) = self.folder_overlay_metrics_for_state(&st)
                && fm.max_scroll_y > 0.5
            {
                let next_y = (st.folder_scroll_y + in_folder_scroll_dir as f64 * 360.0 * dt)
                    .clamp(0.0, fm.max_scroll_y);
                if (next_y - st.folder_scroll_y).abs() > 0.05 {
                    st.folder_scroll_y = next_y;
                    folder_scrolled = true;
                    still_running = true;
                }
            }

            if let Some(dir) = edge_flip {
                if dir < 0 && st.current_page > 0 {
                    st.current_page -= 1;
                    still_running = true;
                } else if dir > 0 {
                    if st.current_page + 1 >= st.layout.pages.len() {
                        if st
                            .layout
                            .pages
                            .get(st.current_page)
                            .is_some_and(|p| p.len() > 1)
                        {
                            st.layout.pages.push(Vec::new());
                            st.current_page += 1;
                            added_trailing_page = true;
                            still_running = true;
                        }
                    } else {
                        st.current_page += 1;
                        still_running = true;
                    }
                }
            }
        }

        if let Some(fid) = spring_open_folder {
            // Clear main-grid merge halo cleanly, then bloom the folder open right under cursor!
            if let Some(pt) = post_drag_pt {
                self.update_drag_visual(pt, None);
            }
            self.open_folder(fid);
            if let Some(pt) = post_drag_pt {
                let next_intent = {
                    let mut st = self.ivars().state.borrow_mut();
                    let already_inside = self
                        .folder_overlay_metrics_for_state(&st)
                        .is_some_and(|fm| rect_contains(fm.panel_rect, pt));
                    if let Some(ref mut d) = st.drag {
                        d.entered_open_folder = already_inside;
                    }
                    let computed = st
                        .drag
                        .as_ref()
                        .and_then(|d| self.compute_drop_intent(&st, d, pt));
                    if let Some(ref mut d) = st.drag {
                        d.intent = computed.clone();
                    }
                    computed
                };
                self.update_drag_visual(pt, next_intent.as_ref());
            }
        }

        if spring_close_folder_back_to_main {
            self.close_folder();
            if let Some(pt) = post_drag_pt {
                let next_intent = {
                    let mut st = self.ivars().state.borrow_mut();
                    let computed = st
                        .drag
                        .as_ref()
                        .and_then(|d| self.compute_drop_intent(&st, d, pt));
                    if let Some(ref mut d) = st.drag {
                        d.intent = computed.clone();
                    }
                    computed
                };
                self.update_drag_visual(pt, next_intent.as_ref());
            }
        }

        if trigger_jiggle {
            if let Some(hit) = release_pressed_for_jiggle {
                self.set_tile_pressed(&hit, false);
            }
            self.set_jiggle_mode(true);
        }

        if folder_scrolled {
            self.apply_folder_scroll_transform();
            if let Some(pt) = post_drag_pt {
                let next_intent = {
                    let mut st = self.ivars().state.borrow_mut();
                    let computed = st
                        .drag
                        .as_ref()
                        .and_then(|d| self.compute_drop_intent(&st, d, pt));
                    if let Some(ref mut d) = st.drag {
                        d.intent = computed.clone();
                    }
                    computed
                };
                self.update_drag_visual(pt, next_intent.as_ref());
            }
        }

        if added_trailing_page {
            self.rebuild_grid();
        }
        if page_moved {
            self.apply_page_strip_transform();
            self.sync_page_dots();
        }
        if let Some((s_val, s_opening)) = settings_moved
            && let Some(ref hook) = *self.ivars().on_settings_sync.borrow()
        {
            hook(s_val, s_opening);
        }
        if folder_moved {
            self.sync_folder_overlay_layers_only();
        }
        if present_moved || folder_moved {
            self.apply_present_frame();
        }
        if folder_closed_cleanup {
            // Only clears lightweight CALayer tiles; keeps the pooled NSGlassEffectView warm!
            self.rebuild_folder_overlay_layers();
        }

        if present_moved {
            self.prepare_adjacent_tiles();
        }
        still_running |= self.refresh_scaled_icons();
        if !still_running && let Some(timer) = self.ivars().anim_timer.borrow_mut().take() {
            timer.invalidate();
        }
        if let Some(cb) = present_done_cb {
            cb();
        }
    }
}
