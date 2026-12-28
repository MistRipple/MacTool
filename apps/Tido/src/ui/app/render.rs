mod brew;
mod monitor;
mod optimize;
mod results;
mod settings;
mod sweep;

use super::*;
use crate::ui::glass::{
    FloatingPillView, GlassModuleView, ModuleTone, ScopeTabItem, SegmentBarView, add_hairline,
    create_window_backdrop, is_native_glass_view, make_glass_icon_well, make_glass_pill,
    make_glass_scope_tabs, set_glass_content_view, update_window_backdrop_appearance,
};
mod chrome;
mod scroll;
mod sunburst;
pub(super) use monitor::MonitorLiveState;
pub(super) use scroll::{IconLoader, ScrollList};
pub(super) use sunburst::SunburstSync;

pub(super) fn history_notice(
    report: &Report,
    filter: ChangeFilter,
    l: Lang,
) -> Option<(&'static str, &'static str)> {
    let empty = "clock.arrow.circlepath";
    let error = "exclamationmark.triangle";
    if filter == ChangeFilter::Activity {
        return match report.activity.as_deref() {
            None => Some((
                error,
                l.t(
                    "操作记录无法读取，请检查文件格式、大小和权限",
                    "Cannot read activity. Check the file format, size and permissions.",
                ),
            )),
            Some([]) => Some((
                empty,
                l.t(
                    "尚无清理、卸载、瘦身或优化操作记录",
                    "No clean, uninstall, slim or optimize activity yet",
                ),
            )),
            Some(_) => None,
        };
    }
    if report.notice == SnapshotNotice::StoreError {
        Some((
            error,
            l.t(
                "历史快照无法读取，请检查文件格式、大小和权限",
                "Cannot read snapshots. Check the file format, size and permissions.",
            ),
        ))
    } else if report.rows.is_empty() {
        Some((
            empty,
            l.t(
                "暂无快照，完整扫描同一范围两次即可对比空间变化",
                "No snapshots yet. Scan the same scope twice to compare sizes.",
            ),
        ))
    } else {
        None
    }
}

const HEADER_H: f64 = 62.;
const PAGE_PAD_X: f64 = 40.;
const RESULTS_FOOTER: f64 = 0.;

fn card_height(available: f64) -> f64 {
    (available - RESULTS_FOOTER).max(160.)
}

fn snap_rect(f: CGRect) -> CGRect {
    CGRect::new(
        CGPoint::new(f.origin.x.round(), f.origin.y.round()),
        CGSize::new(f.size.width.round(), f.size.height.round()),
    )
}

pub(super) fn clear_subviews(v: &NSView) {
    let subviews = v.subviews();
    for i in (0..subviews.count()).rev() {
        subviews.objectAtIndex(i).removeFromSuperview();
    }
}

fn text(v: &NSView, s: &str, f: CGRect, sz: f64, bold: bool, muted: bool) -> Retained<NSTextField> {
    let t = make_label(s, sz, bold, muted, v.mtm());
    t.setFrame(snap_rect(f));
    t.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
    t.setToolTip(Some(&ns(s)));
    v.addSubview(&t);
    t
}

fn digit_text(
    v: &NSView,
    s: &str,
    f: CGRect,
    sz: f64,
    bold: bool,
    muted: bool,
) -> Retained<NSTextField> {
    let t = make_mono_digit_label(s, sz, bold, muted, v.mtm());
    t.setFrame(snap_rect(f));
    t.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
    t.setToolTip(Some(&ns(s)));
    v.addSubview(&t);
    t
}

/// Crisp native vector SF Symbol rendered at exact point size with zero bitmap stretching (`ScaleNone`).
fn symbol_in(
    v: &NSView,
    name: &str,
    frame: CGRect,
    point_size: f64,
    semibold: bool,
    tint: &NSColor,
) -> Retained<NSImageView> {
    let view = NSImageView::initWithFrame(NSImageView::alloc(v.mtm()), frame);
    view.setImageScaling(NSImageScaling::ScaleNone);
    if let Some(img) = sf_symbol(name, point_size, semibold) {
        view.setImage(Some(&img));
    }
    view.setContentTintColor(Some(tint));
    v.addSubview(&view);
    view
}

fn symbol(v: &NSView, s: &str, x: f64, y: f64, n: f64, active: bool) {
    let box_sz = (n + 6.).max(20.);
    let pad = (box_sz - (n + 4.)) * 0.5;
    let tint = if active {
        NSColor::controlAccentColor()
    } else {
        NSColor::secondaryLabelColor()
    };
    symbol_in(
        v,
        s,
        rect(x - pad, y - pad, box_sz, box_sz),
        n,
        active,
        &tint,
    );
}

fn panel(v: &NSView, f: CGRect, style: SurfaceStyle) -> Retained<GlassModuleView> {
    let (tone, radius) = match style {
        SurfaceStyle::ContentCanvas => (ModuleTone::WindowCanvas, 0.0),
        SurfaceStyle::ElevatedCard => (ModuleTone::Card, 19.0),
        SurfaceStyle::BottomDock => (ModuleTone::Dock, 0.0),
        SurfaceStyle::StorageWell => (ModuleTone::Tile, 16.0),
        SurfaceStyle::IconBadge => (ModuleTone::IconWell, f.size.width.min(f.size.height) * 0.5),
        SurfaceStyle::Hairline => (ModuleTone::Hairline, 0.0),
        SurfaceStyle::Pill { .. } => (ModuleTone::SoftPill, f.size.height * 0.5),
        _ => (ModuleTone::Card, 14.0),
    };
    let card = GlassModuleView::new(f, radius, tone, v.mtm());
    v.addSubview(&card);
    card
}

fn line(v: &NSView, x: f64, y: f64, w: f64) {
    add_hairline(v, rect(x, y, w, 0.5));
}

fn storage_meter(v: &NSView, f: CGRect, used_ratio: f64) {
    let bar = SegmentBarView::new(f, v.mtm());
    let clamped = used_ratio.clamp(0.0, 1.0);
    if clamped > 0. {
        let color = if clamped >= 0.90 {
            (0.95, 0.27, 0.25, 0.95) // Apple Red (>90% full)
        } else if clamped >= 0.78 {
            (0.98, 0.58, 0.14, 0.95) // Apple Orange (78–90% full)
        } else {
            (0.18, 0.52, 0.96, 0.95) // Apple Blue
        };
        bar.set_segments(vec![(clamped, color)]);
    }
    v.addSubview(&bar);
}

fn meter(v: &NSView, f: CGRect, fraction: f64) {
    panel(
        v,
        f,
        SurfaceStyle::Pill {
            r: 0.5,
            g: 0.55,
            b: 0.6,
            alpha: 0.14,
        },
    );
    if fraction > 0. {
        panel(
            v,
            rect(
                f.origin.x,
                f.origin.y,
                (f.size.width * fraction.min(1.)).max(3.),
                f.size.height,
            ),
            SurfaceStyle::Pill {
                r: 0.0,
                g: 0.478,
                b: 1.0,
                alpha: 0.85,
            },
        );
    }
}

impl Controller {
    fn hit(&self, v: &NSView, f: CGRect, tag: isize, tip: &str) {
        let b = make_transparent_hit_button(f, tag, self.mtm());
        unsafe {
            b.setTarget(Some(self));
            b.setAction(Some(sel!(tidoClick:)))
        }
        b.setToolTip(Some(&ns(tip)));
        b.setTitle(&ns(tip));
        v.addSubview(&b)
    }

    fn action_toned(
        &self,
        v: &NSView,
        title: &str,
        f: CGRect,
        tag: isize,
        tone: CapsuleTone,
    ) -> Retained<MistCapsuleButton> {
        let b =
            MistCapsuleButton::new(title, f, tone, 12., tag, self, sel!(tidoClick:), self.mtm());
        v.addSubview(&b);
        b
    }

    fn icon(&self, v: &NSView, name: &str, tip: &str, f: CGRect, tag: isize) -> Retained<NSButton> {
        let b = make_symbol_button(name, tip, f, tag, None, self, sel!(tidoClick:), self.mtm());
        v.addSubview(&b);
        b
    }

    fn icon_chevron(&self, v: &NSView, tip: &str, f: CGRect, tag: isize) -> Retained<NSButton> {
        let tint = NSColor::tertiaryLabelColor();
        let b = make_symbol_button_sized(
            "chevron.right",
            11.0,
            true,
            tip,
            f,
            tag,
            Some(&tint),
            self,
            sel!(tidoClick:),
            self.mtm(),
        );
        v.addSubview(&b);
        b
    }

    fn build_topbar(
        &self,
        topbar_host: &NSView,
        w: f64,
        l: Lang,
        active: Mode,
    ) -> (
        Vec<NavPill>,
        Retained<NSImageView>,
        Retained<MistFlippedView>,
    ) {
        clear_subviews(topbar_host);
        let mtm = self.mtm();
        let active_sec = NavSection::from_mode(active);
        let vars = self.ivars();
        let saved_states = vars.indicator_states.borrow();

        // Centered floating Tahoe Liquid Glass navigation capsule (6 flat destinations)
        let primary_sections = [
            NavSection::Clean,
            NavSection::Space,
            NavSection::Apps,
            NavSection::Brew,
            NavSection::Optimize,
            NavSection::Monitor,
        ];
        let pad = 4.;
        let seg_h = 30.;
        let pill_h = seg_h + pad * 2.;
        let seg_w = if l == Lang::Zh { 60. } else { 66. };
        let nav_w = seg_w * primary_sections.len() as f64 + pad * 2.;
        let nav_x = ((w - nav_w) * 0.5).round();
        let nav_y = 12.;

        // Persistent compact disk capacity indicator right of nav capsule beside Settings gear.
        let gear_x = w - 58.0;
        let nav_right = nav_x + nav_w;
        let disk_w = (gear_x - nav_right - 28.0).clamp(150.0, 184.0);
        let disk_x = (gear_x - disk_w - 14.0).round();
        let disk_host = MistFlippedView::new(rect(disk_x, 13.0, disk_w, 36.0), mtm);
        topbar_host.addSubview(&disk_host);

        let nav_container =
            FloatingPillView::new(rect(nav_x, nav_y, nav_w, pill_h), pill_h * 0.5, mtm);
        topbar_host.addSubview(&nav_container);
        let surface = nav_container.surface();

        let mut nav_pills = Vec::with_capacity(primary_sections.len());
        for (idx, section) in primary_sections.into_iter().enumerate() {
            let sx = pad + idx as f64 * seg_w;
            let selected = section == active_sec;
            let active_bg = GlassModuleView::new(
                rect(sx, pad, seg_w, seg_h),
                seg_h * 0.5,
                ModuleTone::SoftPill,
                mtm,
            );
            active_bg.setHidden(!selected);
            surface.addSubview(&active_bg);

            let title = section.title(l);
            let label = make_label(title, 13.0, selected, !selected, mtm);
            label.setAlignment(NSTextAlignment::Center);
            label.setTextColor(Some(&*if selected {
                NSColor::labelColor()
            } else {
                NSColor::secondaryLabelColor()
            }));
            label.setFrame(rect(sx, pad + 6.5, seg_w, 17.));
            surface.addSubview(&label);

            let status = section.feedback(&saved_states);
            let indicator = InlineFeedbackSlot::new_status_dot(
                rect(sx + seg_w - 13., pad + 4., 10., 10.),
                DotTone::Green,
                &status,
                mtm,
            );
            indicator.setHidden(matches!(status, InlineFeedbackState::Idle));
            surface.addSubview(&indicator);

            self.hit(
                &surface,
                rect(sx, pad, seg_w, seg_h),
                TAG_SECTION_BASE + idx as isize,
                title,
            );
            nav_pills.push(NavPill {
                section,
                active_bg,
                label,
                indicator,
            });
        }

        // Right-aligned circular floating glass Settings gear button
        let gear_sz = 32.;
        let gear_container =
            FloatingPillView::new(rect(w - 58., 15., gear_sz, gear_sz), gear_sz * 0.5, mtm);
        topbar_host.addSubview(&gear_container);
        let gear_surface = gear_container.surface();
        let settings_active = active_sec == NavSection::Settings;
        let gear_tint = if settings_active {
            NSColor::controlAccentColor()
        } else {
            NSColor::secondaryLabelColor()
        };
        let settings_icon = symbol_in(
            &gear_surface,
            "gearshape",
            rect(0., 0., gear_sz, gear_sz),
            14.5,
            settings_active,
            &gear_tint,
        );
        self.hit(
            &gear_surface,
            rect(0., 0., gear_sz, gear_sz),
            TAG_SECTION_BASE + (NAV_SECTIONS.len() as isize - 1),
            NavSection::Settings.title(l),
        );

        (nav_pills, settings_icon, disk_host)
    }

    pub(super) fn render_topbar_disk(&self) {
        let Some(disk_host) = self
            .ivars()
            .shell
            .borrow()
            .as_ref()
            .map(|s| s.disk_host.clone())
        else {
            return;
        };
        clear_subviews(&disk_host);
        let Some(disk) = *self.ivars().disk_space.borrow() else {
            return;
        };
        let dw = disk_host.bounds().size.width;
        let l = language();
        let m = self.mtm();
        let used_ratio = (1.0 - disk.available as f64 / disk.total.max(1) as f64).clamp(0.0, 1.0);
        let icon_tint = if used_ratio >= 0.90 {
            NSColor::systemRedColor()
        } else if used_ratio >= 0.78 {
            NSColor::systemOrangeColor()
        } else {
            NSColor::secondaryLabelColor()
        };
        symbol_in(
            &disk_host,
            "internaldrive",
            rect(0.0, 4.5, 14.0, 14.0),
            10.5,
            false,
            &icon_tint,
        );
        let cap_txt = if l == Lang::Zh {
            if dw >= 170.0 {
                format!("可用 {} / {}", size(disk.available), size(disk.total))
            } else {
                format!("可用 {}", size(disk.available))
            }
        } else if dw >= 176.0 {
            format!("{} / {} free", size(disk.available), size(disk.total))
        } else {
            format!("{} free", size(disk.available))
        };
        let cap_lbl = make_mono_digit_label(&cap_txt, 11.2, false, true, m);
        cap_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        cap_lbl.setFrame(rect(17.0, 4.0, (dw - 17.0).max(80.0), 15.0));
        disk_host.addSubview(&cap_lbl);

        storage_meter(&disk_host, rect(0.0, 23.5, dw, 4.5), used_ratio);

        let tip = if l == Lang::Zh {
            format!(
                "Macintosh HD · 可用 {} / 共 {}（已用 {:.0}%）· 点击查看空间分析",
                size(disk.available),
                size(disk.total),
                used_ratio * 100.0
            )
        } else {
            format!(
                "Macintosh HD · {} free of {} ({:.0}% used) · Click for Disk Usage",
                size(disk.available),
                size(disk.total),
                used_ratio * 100.0
            )
        };
        self.hit(
            &disk_host,
            rect(0.0, 0.0, dw, 36.0),
            TAG_SECTION_BASE + 1,
            &tip,
        );
    }

    pub(super) fn update_nav_selection(&self, active: Mode) {
        let active_sec = NavSection::from_mode(active);
        let Some((pills, settings_icon)) = self.ivars().shell.borrow().as_ref().map(|s| {
            (
                s.nav_pills
                    .iter()
                    .map(|p| (p.section, p.active_bg.clone(), p.label.clone()))
                    .collect::<Vec<_>>(),
                s.settings_icon.clone(),
            )
        }) else {
            return;
        };
        for (section, active_bg, label) in pills {
            let selected = section == active_sec;
            active_bg.setHidden(!selected);
            let weight = unsafe {
                if selected {
                    NSFontWeightSemibold
                } else {
                    NSFontWeightRegular
                }
            };
            label.setFont(Some(&NSFont::systemFontOfSize_weight(13.0, weight)));
            label.setTextColor(Some(&*if selected {
                NSColor::labelColor()
            } else {
                NSColor::secondaryLabelColor()
            }));
        }
        if let Some(icon) = settings_icon {
            let settings_active = active_sec == NavSection::Settings;
            if let Some(img) = sf_symbol("gearshape", 14.5, settings_active) {
                icon.setImage(Some(&img));
            }
            icon.setContentTintColor(Some(&*if settings_active {
                NSColor::controlAccentColor()
            } else {
                NSColor::secondaryLabelColor()
            }));
        }
    }

    pub(super) fn render_full(&self) {
        let m = self.mtm();
        let l = language();
        let v = self.ivars();
        if v.panels.borrow().current.mode == Mode::Settings {
            self.save_settings_scroll();
        }
        let window = &v.window;
        let f = window.frame().size;
        let h = f.height.max(640.).round();
        let w = f.width.max(960.).round();
        let mode = v.panels.borrow().current.mode;

        let mut shell_slot = v.shell.borrow_mut();
        let shell = shell_slot.get_or_insert_with(|| {
            let backdrop = create_window_backdrop(rect(0., 0., w, h), false, m);
            let canvas_tone = if is_native_glass_view(&backdrop) {
                ModuleTone::GlassSurface
            } else {
                ModuleTone::WindowCanvas
            };
            let root = GlassModuleView::new(rect(0., 0., w, h), 0.0, canvas_tone, m);
            let body_host = MistFlippedView::new(rect(0., HEADER_H, w, h - HEADER_H), m);
            let topbar_host = MistFlippedView::new(rect(0., 0., w, HEADER_H), m);
            let disk_host = MistFlippedView::new(rect(w - 256., 13., 184., 36.), m);
            let toast_host = MistFlippedView::new(rect(0., h - 122., w, 46.), m);
            toast_host.setHidden(true);
            root.addSubview(&body_host);
            root.addSubview(&topbar_host);
            root.addSubview(&toast_host);
            set_glass_content_view(&backdrop, &root);
            window.setContentView(Some(&backdrop));
            update_window_backdrop_appearance(&backdrop, is_dark_appearance(&root));
            Shell {
                backdrop,
                root,
                topbar_host,
                disk_host,
                body_host,
                toast_host,
                nav_pills: Vec::new(),
                settings_icon: None,
            }
        });
        shell.backdrop.setFrame(rect(0., 0., w, h));
        shell.root.setFrame(rect(0., 0., w, h));
        shell.topbar_host.setFrame(rect(0., 0., w, HEADER_H));
        shell
            .body_host
            .setFrame(rect(0., HEADER_H, w, h - HEADER_H));
        shell.toast_host.setFrame(rect(0., h - 122., w, 46.));
        let topbar = shell.topbar_host.clone();
        let (nav_pills, settings_icon, disk_host) = self.build_topbar(&topbar, w, l, mode);
        shell.nav_pills = nav_pills;
        shell.settings_icon = Some(settings_icon);
        shell.disk_host = disk_host;
        drop(shell_slot);
        self.render_topbar_disk();
        self.render_body();
        self.render_toast();
    }

    pub(super) fn render_body(&self) {
        let m = self.mtm();
        let l = language();
        let v = self.ivars();
        if v.panels.borrow().current.mode == Mode::Settings {
            self.save_settings_scroll();
        }
        if let Some(clip) = v.body.borrow().brew_clip.as_ref() {
            v.brew_scroll_y.set(clip.bounds().origin.y.max(0.0));
        }
        self.detach_list();
        v.body.replace(BodyViews::default());

        let Some(body_host) = v.shell.borrow().as_ref().map(|s| s.body_host.clone()) else {
            return;
        };
        clear_subviews(&body_host);
        let bounds = body_host.bounds().size;
        let w = bounds.width;
        let h = bounds.height;
        let busy = self.current_busy();

        let s = self.state();
        let mode = s.mode;
        let section = NavSection::from_mode(mode);
        v.last_sub_mode.borrow_mut().insert(section, mode);
        let modes = section.sub_modes();
        let offset = if modes.len() > 1 {
            let items = modes
                .iter()
                .map(|mode| (mode.title(l), false, None))
                .collect::<Vec<_>>();
            let selected = modes
                .iter()
                .position(|&m| m == mode)
                .expect("mode in section");
            let (tabs, width) = make_glass_scope_tabs(
                &items,
                selected,
                CGPoint::new(0., 0.),
                w - 2. * PAGE_PAD_X,
                30.,
                self,
                sel!(tidoSubMode:),
                m,
            );
            tabs.setFrameOrigin(CGPoint::new(((w - width) * 0.5).round(), 0.));
            body_host.addSubview(&tabs);
            36.
        } else {
            0.
        };
        let h = h - offset;
        let body = MistFlippedView::new(rect(0., offset, w, h), m);
        body_host.addSubview(&body);

        if mode == Mode::Settings {
            drop(s);
            self.settings(&body, w, h, l);
            return;
        }
        if mode == Mode::Monitor {
            drop(s);
            self.render_monitor(&body, w, h, l);
            return;
        }
        if mode == Mode::Brew {
            drop(s);
            self.render_brew(&body, w, h, l);
            return;
        }
        if mode == Mode::Optimize {
            let jobs = v.jobs.borrow();
            let job = jobs.0.get(&mode);
            if let Some(kind @ (JobKind::OptimizeApply | JobKind::QuickLook)) = job.map(|j| j.kind)
            {
                self.render_maintenance_progress(&body, w, &s, l, kind);
            } else if let Some(report) = &s.opt_report {
                self.render_optimize(&body, w, h, &s, report, l, busy);
            } else {
                self.render_empty_or_scanning(&body, w, h, offset, &s, l, busy);
            }
            if let Some(job) = job {
                self.show_progress(job);
            }
            drop(s);
            return;
        }

        if s.report.is_none() {
            self.render_empty_or_scanning(&body, w, h, offset, &s, l, busy);
            if busy && let Some(job) = v.jobs.borrow().0.get(&mode) {
                self.show_progress(job);
            }
            drop(s);
            return;
        }

        // Active Workspace (scanned): locked 56pt header (inline progress replaces right buttons when busy)
        let content_y = if s.review {
            self.render_review_header(&body, &s, l, w, 0., busy);
            56.
        } else if matches!(mode, Mode::Smart | Mode::Apps) {
            self.render_summary_header_row(&body, &s, l, w, 0., busy);
            56.
        } else {
            self.render_open_header(&body, &s, l, w, 0., busy);
            56.
        };
        if busy && let Some(job) = v.jobs.borrow().0.get(&mode) {
            self.show_progress(job);
        }

        let results_host =
            MistFlippedView::new(rect(0., content_y, w, (h - content_y).max(120.)), m);
        body.addSubview(&results_host);
        v.body.borrow_mut().results_host = Some(results_host);
        drop(s);
        self.render_results_only();
    }

    fn attach_scope_bar(
        &self,
        host: &NSView,
        labels: &[(String, bool)],
        selected: usize,
        action: objc2::runtime::Sel,
        busy: bool,
    ) {
        let items: Vec<ScopeTabItem<'_>> =
            labels.iter().map(|(s, m)| (s.as_str(), *m, None)).collect();
        self.attach_glass_scope_bar(host, &items, selected, action, busy);
    }

    fn attach_glass_scope_bar(
        &self,
        host: &NSView,
        items: &[ScopeTabItem<'_>],
        selected: usize,
        action: objc2::runtime::Sel,
        busy: bool,
    ) {
        let (tabs, _) = make_glass_scope_tabs(
            items,
            selected,
            CGPoint::new(PAGE_PAD_X, 0.),
            host.bounds().size.width - PAGE_PAD_X * 2.,
            28.,
            self,
            action,
            self.mtm(),
        );
        if busy {
            tabs.setAlphaValue(0.55);
        }
        host.addSubview(&tabs);
    }

    pub(super) fn render_scope_bar(&self, host: &NSView, s: &State, l: Lang, busy: bool) {
        clear_subviews(host);
        let Some(r) = &s.report else {
            return;
        };
        if s.review || (r.rows.is_empty() && !s.space_large && s.mode != Mode::Large) {
            return;
        }
        let q = s.query.to_lowercase();
        let format_size_tab = |label: &str, bytes: u64, sel: usize| -> String {
            if sel > 0 {
                format!("{label} ({sel}) · {}", size(bytes))
            } else {
                format!("{label} · {}", size(bytes))
            }
        };
        match s.mode {
            Mode::Smart => {
                let mut all_bytes = 0u64;
                let mut all_sel = 0usize;
                let mut per_cat = [(0usize, 0u64, 0usize); 6];
                for (idx, row) in r.rows.iter().enumerate() {
                    let is_sel = s.selected.contains(&idx);
                    if is_sel {
                        all_sel += 1;
                    }
                    let cat = SmartCategory::classify(row);
                    let pos = SmartCategory::ALL
                        .iter()
                        .position(|&c| c == cat)
                        .unwrap_or(3);
                    if is_sel {
                        per_cat[pos].2 += 1;
                    }
                    if State::matches_query(row, &q, l) {
                        all_bytes = all_bytes.saturating_add(row.bytes);
                        per_cat[pos].0 += 1;
                        per_cat[pos].1 = per_cat[pos].1.saturating_add(row.bytes);
                    }
                }
                let mut owned = Vec::with_capacity(7);
                owned.push((
                    format_size_tab(l.t("全部", "All"), all_bytes, all_sel),
                    false,
                    None,
                ));
                for (pos, cat) in SmartCategory::ALL.iter().enumerate() {
                    let (count, bytes, sel) = per_cat[pos];
                    let txt = if sel > 0 {
                        format!("{} ({sel}) · {}", cat.label(l), size(bytes))
                    } else if count > 0 {
                        format!("{} · {}", cat.label(l), size(bytes))
                    } else {
                        cat.label(l).to_string()
                    };
                    owned.push((txt, count == 0, Some(cat.color_rgba())));
                }
                let selected = s
                    .smart_category
                    .and_then(|c| SmartCategory::ALL.iter().position(|&x| x == c))
                    .map_or(0, |i| i + 1);
                let items: Vec<ScopeTabItem<'_>> = owned
                    .iter()
                    .map(|(txt, muted, dot)| (txt.as_str(), *muted, *dot))
                    .collect();
                self.attach_glass_scope_bar(host, &items, selected, sel!(tidoSmartFilter:), busy);
            }
            Mode::Dev => {
                let mut all_bytes = 0u64;
                let mut all_sel = 0usize;
                let mut per_kind = [(0usize, 0u64, 0usize); 2];
                let kinds = [Kind::Build, Kind::Package];
                for (idx, row) in r.rows.iter().enumerate() {
                    let is_sel = s.selected.contains(&idx);
                    if is_sel {
                        all_sel += 1;
                    }
                    if let Some(pos) = kinds.iter().position(|&k| k == row.kind) {
                        if is_sel {
                            per_kind[pos].2 += 1;
                        }
                        if State::matches_query(row, &q, l) {
                            all_bytes = all_bytes.saturating_add(row.bytes);
                            per_kind[pos].0 += 1;
                            per_kind[pos].1 = per_kind[pos].1.saturating_add(row.bytes);
                        }
                    }
                }
                let mut labels = vec![(
                    format_size_tab(l.t("全部", "All"), all_bytes, all_sel),
                    false,
                )];
                for (pos, k) in kinds.iter().enumerate() {
                    let (count, bytes, sel) = per_kind[pos];
                    labels.push((format_size_tab(k.label(l), bytes, sel), count == 0));
                }
                let selected = match s.kind_filter {
                    Some(Kind::Build) => 1,
                    Some(Kind::Package) => 2,
                    _ => 0,
                };
                self.attach_scope_bar(host, &labels, selected, sel!(tidoDevFilter:), busy);
            }
            Mode::Large | Mode::Space => {
                let mut all_bytes = 0u64;
                let mut all_sel = 0usize;
                let mut per_cat = [(0usize, 0u64, 0usize); 3];
                let cats = [
                    (LargeFilter::Video, l.t("视频", "Videos")),
                    (
                        LargeFilter::PackageArchive,
                        l.t("镜像与压缩包", "Packages & Archives"),
                    ),
                    (LargeFilter::Other, l.t("其他", "Other")),
                ];
                for (idx, row) in r.rows.iter().enumerate() {
                    let is_sel = s.selected.contains(&idx);
                    if is_sel {
                        all_sel += 1;
                    }
                    let cat = large_category(&row.path);
                    let pos = match cat {
                        LargeFilter::Video => 0,
                        LargeFilter::PackageArchive => 1,
                        _ => 2,
                    };
                    if is_sel {
                        per_cat[pos].2 += 1;
                    }
                    if State::matches_query(row, &q, l) {
                        all_bytes = all_bytes.saturating_add(row.bytes);
                        per_cat[pos].0 += 1;
                        per_cat[pos].1 = per_cat[pos].1.saturating_add(row.bytes);
                    }
                }
                let mut labels = vec![(
                    format_size_tab(l.t("全部", "All"), all_bytes, all_sel),
                    false,
                )];
                for (pos, (_, name)) in cats.iter().enumerate() {
                    let (count, bytes, sel) = per_cat[pos];
                    labels.push((format_size_tab(name, bytes, sel), count == 0));
                }
                let selected = match s.large_filter {
                    LargeFilter::Video => 1,
                    LargeFilter::PackageArchive => 2,
                    LargeFilter::Other => 3,
                    LargeFilter::All => 0,
                };
                let seg_w = 178.;
                let seg_x = host.bounds().size.width - PAGE_PAD_X - seg_w;
                let categories =
                    MistFlippedView::new(rect(0., 0., seg_x + PAGE_PAD_X - 12., 28.), self.mtm());
                self.attach_scope_bar(&categories, &labels, selected, sel!(tidoLargeFilter:), busy);
                host.addSubview(&categories);
                if s.mode == Mode::Large || s.space_large {
                    let sel_idx = space::LARGE_THRESHOLDS
                        .iter()
                        .position(|&v| v == s.scope.minimum)
                        .unwrap_or(0);
                    let seg = make_apple_segmented_tabs(
                        &["100 MB", "500 MB", "1 GB"],
                        sel_idx,
                        rect(seg_x, 2., seg_w, 25.),
                        self,
                        sel!(tidoLargeMin:),
                        self.mtm(),
                    );
                    if busy {
                        seg.setAlphaValue(0.55);
                    }
                    seg.setToolTip(Some(&ns(if s.space_large {
                        l.t(
                            "筛选只读预览，无需重扫",
                            "Filter the read-only preview without rescanning",
                        )
                    } else {
                        l.t(
                            "更改门槛将清空选择并重新扫描",
                            "Changing the threshold clears selections and rescans",
                        )
                    })));
                    host.addSubview(&seg);
                }
            }
            Mode::Changes => {
                let mut all_cnt = 0usize;
                let mut grown = 0usize;
                let mut shrunk = 0usize;
                for row in &r.rows {
                    if !State::matches_query(row, &q, l) {
                        continue;
                    }
                    all_cnt += 1;
                    if row.id != "summary" {
                        if row.delta > 0 {
                            grown += 1;
                        } else if row.delta < 0 {
                            shrunk += 1;
                        }
                    }
                }
                let activity = l.t("操作记录", "Activity");
                let op_label = match r.activity.as_ref() {
                    Some(entries) => format!("{activity} · {}", entries.len()),
                    None => format!("{activity} · !"),
                };
                let labels = [
                    (format!("{} · {all_cnt}", l.t("全部快照", "All")), false),
                    (
                        format!("{} · {grown}", l.t("仅看增长", "Grown")),
                        grown == 0,
                    ),
                    (
                        format!("{} · {shrunk}", l.t("仅看减少", "Shrunk")),
                        shrunk == 0,
                    ),
                    (op_label, false),
                ];
                let selected = match s.change_filter {
                    ChangeFilter::All => 0,
                    ChangeFilter::Grown => 1,
                    ChangeFilter::Shrunk => 2,
                    ChangeFilter::Activity => 3,
                };
                self.attach_scope_bar(host, &labels, selected, sel!(tidoChangeFilter:), busy);
            }
            Mode::Apps => {
                let mut all_cnt = 0usize;
                let mut univ_cnt = 0usize;
                let mut univ_bytes = 0u64;
                let mut orphan_cnt = 0usize;
                let mut orphan_bytes = 0u64;
                for row in &r.rows {
                    if !State::matches_query(row, &q, l) {
                        continue;
                    }
                    match row.kind {
                        Kind::App => {
                            all_cnt += 1;
                            if let Some((b, mas)) = thin::parse_universal_note(&row.note)
                                && b > 0
                                && !mas
                            {
                                univ_cnt += 1;
                                univ_bytes = univ_bytes.saturating_add(b);
                            }
                        }
                        Kind::Orphan => {
                            orphan_cnt += 1;
                            orphan_bytes = orphan_bytes.saturating_add(row.bytes);
                        }
                        _ => {}
                    }
                }
                let labels = [
                    (
                        format!("{} · {}", l.t("全部", "All"), all_cnt + orphan_cnt),
                        false,
                    ),
                    (
                        format!(
                            "{} ({univ_cnt}) · ~{}",
                            l.t("可瘦身", "Universal"),
                            size(univ_bytes)
                        ),
                        univ_cnt == 0,
                    ),
                    (
                        format!(
                            "{} ({orphan_cnt}) · {}",
                            l.t("疑似残留", "Leftovers"),
                            size(orphan_bytes)
                        ),
                        orphan_cnt == 0,
                    ),
                ];
                let sel_idx = match s.apps_filter {
                    AppsFilter::All => 0,
                    AppsFilter::Universal => 1,
                    AppsFilter::Orphans => 2,
                };
                self.attach_scope_bar(host, &labels, sel_idx, sel!(tidoAppsFilter:), busy);
            }
            _ => {}
        }
    }

    /// Rebuild only the sort pill, optional scope bar, results card/list and bottom dock,
    /// leaving Sidebar, Header, Hero and the live `NSSearchField` untouched.
    pub(super) fn render_results_only(&self) {
        let l = language();
        let v = self.ivars();
        self.detach_list();
        let (host, sort_host, filter_host) = {
            let mut bv = v.body.borrow_mut();
            bv.header_select = None;
            bv.scope_host = None;
            bv.dock_host = None;
            bv.sunburst = None;
            (
                bv.results_host.clone(),
                bv.sort_host.clone(),
                bv.filter_host.clone(),
            )
        };
        let Some(host) = host else {
            self.render_body();
            return;
        };
        clear_subviews(&host);
        let w = host.bounds().size.width;
        let host_h = host.bounds().size.height;
        let busy = self.current_busy();
        let s = self.state();
        let mode = s.mode;
        let indices = s.visible(l);
        let treemap = s.mode == Mode::Space
            && s.map
            && !s.space_large
            && s.report
                .as_ref()
                .is_some_and(|r| indices.iter().any(|&i| r.rows[i].bytes > 0));
        let sortable = !treemap && s.report.as_ref().is_some_and(|r| !r.rows.is_empty());

        if let Some(sort_host) = sort_host.as_ref() {
            clear_subviews(sort_host);
            if sortable {
                self.sort_controls(sort_host, &s, l, sort_host.bounds(), busy);
            }
        }
        if let Some(filter_host) = filter_host.as_ref() {
            self.render_filter_button(filter_host, &s, l, busy);
        }

        let mut local_y = 0.;
        if !s.review && s.report.as_ref().is_some_and(|r| !r.rows.is_empty()) {
            if mode == Mode::Smart {
                local_y += self.render_smart_sweep_hero(&host, &s, l, w, busy);
            } else if mode == Mode::Apps {
                local_y += self.render_apps_summary_band(&host, &s, l, w, busy);
            } else if mode == Mode::Dev {
                local_y += self.render_mode_summary_hero(&host, &s, l, w);
            }
        }
        if !s.review
            && s.report.as_ref().is_some_and(|r| {
                matches!(mode, Mode::Large | Mode::Changes)
                    || (mode == Mode::Space && s.space_large)
                    || (!r.rows.is_empty() && mode == Mode::Dev)
            })
        {
            let scope_host = MistFlippedView::new(rect(0., local_y, w, 36.), self.mtm());
            host.addSubview(&scope_host);
            self.render_scope_bar(&scope_host, &s, l, busy);
            v.body.borrow_mut().scope_host = Some(scope_host);
            local_y += 36.;
        }

        let cw = (w - PAGE_PAD_X * 2.).max(240.);
        let list_h = if treemap {
            (host_h - local_y - 62.).max(220.)
        } else {
            card_height(host_h - local_y)
        };
        let list = MistFlippedView::new(rect(PAGE_PAD_X, local_y, cw, list_h), self.mtm());
        host.addSubview(&list);
        if mode == Mode::Changes
            && let Some(report) = &s.report
        {
            if let Some((icon, message)) = history_notice(report, s.change_filter, l) {
                symbol(&list, icon, cw / 2. - 14., list_h / 2. - 36., 24., false);
                text(
                    &list,
                    message,
                    rect(18., list_h / 2., cw - 36., 22.),
                    13.5,
                    true,
                    true,
                )
                .setAlignment(NSTextAlignment::Center);
                return;
            }
            if s.change_filter == ChangeFilter::Activity {
                if let Some(entries) = &report.activity {
                    self.render_oplog_list(&list, entries, &s.query, l);
                }
                return;
            }
        }
        self.results(&host, &list, &s, l, indices, treemap);
        drop(s);
        self.refresh_rows();
    }

    fn render_oplog_list(&self, list: &NSView, entries: &[oplog::OpEntry], query: &str, l: Lang) {
        let m = self.mtm();
        let query = query.to_lowercase();
        let entries: Vec<_> = entries
            .iter()
            .filter(|entry| {
                query.is_empty()
                    || entry.summary.to_lowercase().contains(&query)
                    || entry.kind.label(l).to_lowercase().contains(&query)
            })
            .collect();
        let w = list.bounds().size.width;
        let h = list.bounds().size.height;
        if entries.is_empty() {
            symbol(
                list,
                "clock.arrow.circlepath",
                w / 2. - 14.,
                h / 2. - 36.,
                24.,
                false,
            );
            text(
                list,
                l.t("没有匹配的操作记录", "No matching activity"),
                rect(24., h / 2., w - 48., 22.),
                13.5,
                true,
                true,
            )
            .setAlignment(NSTextAlignment::Center);
            return;
        }
        let scroll = NSScrollView::initWithFrame(
            NSScrollView::alloc(m),
            rect(1., 1., w - 2., (h - 2.).max(40.)),
        );
        scroll.setDrawsBackground(false);
        scroll.setHasHorizontalScroller(false);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        list.addSubview(&scroll);

        let row_h = 54.;
        let doc_h = (entries.len() as f64 * row_h + 8.).max(h - 2.);
        let doc = MistFlippedView::new(rect(0., 0., scroll.contentSize().width, doc_h), m);
        doc.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        scroll.setDocumentView(Some(&doc));
        let rw = (scroll.contentSize().width - 8.).max(160.);

        for (i, entry) in entries.iter().enumerate() {
            let ry = 4. + i as f64 * row_h;
            let row =
                TidoInteractiveRow::new(rect(4., ry + 1., rw, row_h - 2.), false, 7.0, false, m);
            doc.addSubview(&row);
            if i > 0 {
                line(&row, 14., 0., rw - 28.);
            }
            let (badge_pill, pw) = make_pill(
                entry.kind.label(l),
                SurfaceStyle::Pill {
                    r: 0.0,
                    g: 0.478,
                    b: 1.0,
                    alpha: 0.13,
                },
                &NSColor::controlAccentColor(),
                CGPoint::new(14., 16.),
                m,
            );
            row.addSubview(&badge_pill);
            let tx = 14. + pw + 10.;
            text(
                &row,
                &entry.summary,
                rect(tx, 9., (rw - tx - 170.).max(80.), 18.),
                13.,
                true,
                false,
            );
            digit_text(
                &row,
                &format!(
                    "{}  ·  {} {}",
                    now_date(entry.time as i64),
                    entry.items,
                    l.t("项", "items")
                ),
                rect(tx, 29., (rw - tx - 170.).max(80.), 16.),
                11.5,
                false,
                true,
            );
            digit_text(
                &row,
                &size(entry.bytes),
                rect(rw - 140., 17., 124., 18.),
                13.,
                true,
                false,
            )
            .setAlignment(NSTextAlignment::Right);
        }
    }
}

impl Controller {
    /// Interactive clickable breadcrumb trail for `Mode::Space` (`Home › Code › MacTool`).
    #[allow(clippy::too_many_arguments)]
    fn render_breadcrumb(
        &self,
        body: &NSView,
        s: &State,
        l: Lang,
        x0: f64,
        y: f64,
        max_w: f64,
        busy: bool,
    ) {
        let m = self.mtm();
        let root_label = if s.scope.root == s.scope.home {
            l.t("主目录", "Home").to_string()
        } else {
            s.scope
                .root
                .file_name()
                .unwrap_or(s.scope.root.as_os_str())
                .to_string_lossy()
                .into_owned()
        };
        let mut segments: Vec<(usize, String, PathBuf)> =
            vec![(0, root_label, s.scope.root.clone())];
        if let Ok(rel) = s.path().strip_prefix(&s.scope.root) {
            let mut acc = s.scope.root.clone();
            for (idx, comp) in rel.components().enumerate() {
                acc.push(comp.as_os_str());
                segments.push((
                    idx + 1,
                    comp.as_os_str().to_string_lossy().into_owned(),
                    acc.clone(),
                ));
            }
        }

        let measure = |label: &str, bold: bool| -> f64 {
            let tmp = make_label(label, 12.5, bold, !bold, m);
            tmp.sizeToFit();
            (tmp.frame().size.width.ceil() + 8.0).min(180.0)
        };
        let sep_w = 14.0;
        let last_idx = segments.len() - 1;
        let widths: Vec<f64> = segments
            .iter()
            .enumerate()
            .map(|(i, (_, name, _))| measure(name, i == last_idx))
            .collect();

        // Keep root and as many trailing segments as fit cleanly within `max_w`.
        let mut visible: Vec<Option<usize>> = Vec::new();
        let total_w: f64 = widths.iter().sum::<f64>() + sep_w * last_idx as f64;
        if total_w <= max_w || segments.len() <= 2 {
            visible.extend((0..segments.len()).map(Some));
        } else {
            let mut used = widths[0] + sep_w + 20.0; // root + "› …"
            let mut tail = Vec::new();
            for i in (1..segments.len()).rev() {
                let need = sep_w + widths[i];
                if !tail.is_empty() && used + need > max_w {
                    break;
                }
                used += need;
                tail.push(i);
            }
            tail.reverse();
            visible.push(Some(0));
            if tail.first().copied().unwrap_or(1) > 1 {
                visible.push(None); // ellipsis placeholder
            }
            visible.extend(tail.into_iter().map(Some));
        }

        let mut x = x0;
        for (pos, slot) in visible.into_iter().enumerate() {
            if pos > 0 {
                let sep = make_colored_label("›", 12.5, false, &NSColor::tertiaryLabelColor(), m);
                sep.setAlignment(NSTextAlignment::Center);
                sep.setFrame(rect(x, y + 3.0, sep_w, 18.0));
                body.addSubview(&sep);
                x += sep_w;
            }
            let Some(seg_idx) = slot else {
                let ell = make_colored_label("…", 12.5, false, &NSColor::tertiaryLabelColor(), m);
                ell.setAlignment(NSTextAlignment::Center);
                ell.setFrame(rect(x, y + 3.0, 18.0, 18.0));
                body.addSubview(&ell);
                x += 18.0;
                continue;
            };
            let (depth, ref label, ref full_path) = segments[seg_idx];
            let is_last = seg_idx == last_idx;
            let remaining = (x0 + max_w - x).max(40.0);
            let w = widths[seg_idx].min(remaining);
            let lbl = make_label(label, 12.5, is_last, !is_last, m);
            lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
            lbl.setFrame(rect(x + 3.0, y + 3.0, (w - 6.0).max(20.0), 19.0));
            lbl.setToolTip(Some(&ns(&full_path.display().to_string())));
            body.addSubview(&lbl);
            if !is_last && !busy {
                let hit = make_transparent_hit_button(rect(x, y, w, 24.0), depth as isize, m);
                unsafe {
                    hit.setTarget(Some(self));
                    hit.setAction(Some(sel!(tidoBreadcrumb:)));
                }
                hit.setToolTip(Some(&ns(&format!(
                    "{} · {}",
                    l.t("点击跳转到此目录", "Jump to folder"),
                    full_path.display()
                ))));
                body.addSubview(&hit);
            }
            x += w;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_card_expands_with_window_height() {
        assert_eq!(card_height(900.) - card_height(400.), 500.);
        assert_eq!(card_height(100.), 160.);
    }
}
