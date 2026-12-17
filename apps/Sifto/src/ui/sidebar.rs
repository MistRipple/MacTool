//! Left `NSVisualEffectView` vibrancy sidebar (220 pt) matching `Tido` and `MistHub`.

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, sel};
use objc2_app_kit::{
    NSApplication, NSColor, NSControlSize, NSImageScaling, NSImageView, NSLineBreakMode,
    NSProgressIndicator, NSProgressIndicatorStyle, NSScrollView, NSScrollerStyle, NSTextAlignment,
    NSTextField, NSView,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::NSString;

use crate::core::i18n::{Lang, format_thousands};
use crate::core::model::{ScopeFilter, VolumeMeta};
use crate::ui::widgets::*;

pub const SIDEBAR_W: f64 = 220.0;

pub struct SidebarRenderState<'a> {
    pub lang: Lang,
    pub showing_settings: bool,
    pub active_scope: ScopeFilter,
    pub active_volume_uuid: Option<&'a str>,

    pub volumes: &'a [VolumeMeta],
    pub total_indexed: u64,
    pub phys_footprint_bytes: u64,
    pub scanning: bool,
    pub scanning_nodes: usize,
    pub index_feedback: &'a InlineFeedbackState,
    pub fsevents_active: bool,
    pub has_fda: bool,
    pub win_height: f64,
    pub volume_offset: f64,
    pub incomplete: bool,
}

/// Live handles inside the bottom-left `StorageWell` so scan progress & 3-state feedback animate
/// in-place (`< 0.05 ms`) without tearing down views or restarting the native spinners.
pub struct SidebarLiveRefs {
    pub scope_rows: Vec<Retained<SiftoNavRow>>,
    pub volume_buttons: Vec<(Retained<objc2_app_kit::NSButton>, u64)>,
    pub count_label: Retained<NSTextField>,
    pub mem_label: Retained<NSTextField>,
    pub status_label: Retained<NSTextField>,
    pub status_dot_slot: Retained<InlineFeedbackSlot>,
    pub volume_scroll: Retained<NSScrollView>,
    pub volume_ids: Vec<String>,
    pub scanning_bar: Retained<NSProgressIndicator>,
}

pub fn render_sidebar(
    host: &NSView,
    state: &SidebarRenderState<'_>,
    target: &AnyObject,
    mtm: MainThreadMarker,
) -> SidebarLiveRefs {
    clear_subviews(host);
    let lang = state.lang;
    let h = state.win_height;

    // 1. Brand Header below macOS traffic lights (y = 42, matching Tido)
    let app_icon_iv = NSImageView::initWithFrame(
        NSImageView::alloc(mtm),
        CGRect::new(CGPoint::new(16.0, 42.0), CGSize::new(26.0, 26.0)),
    );
    app_icon_iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
    if let Some(icon) = NSApplication::sharedApplication(mtm).applicationIconImage() {
        app_icon_iv.setImage(Some(&icon));
    }
    host.addSubview(&app_icon_iv);

    let brand = make_bold_title("Sifto", 15.0, mtm);
    brand.setFrame(CGRect::new(
        CGPoint::new(50.0, 46.0),
        CGSize::new(56.0, 19.0),
    ));
    host.addSubview(&brand);

    let ver = make_colored_label(
        concat!("v", env!("CARGO_PKG_VERSION")),
        11.0,
        false,
        &NSColor::tertiaryLabelColor(),
        mtm,
    );
    ver.setFrame(CGRect::new(
        CGPoint::new(96.0, 49.0),
        CGSize::new(64.0, 15.0),
    ));
    host.addSubview(&ver);

    // 2. Scope Navigation Section
    let mut y = 84.0;
    let scope_hdr = make_colored_label(
        lang.pick("筛选范围", "SCOPE"),
        10.5,
        true,
        &NSColor::tertiaryLabelColor(),
        mtm,
    );
    scope_hdr.setFrame(CGRect::new(
        CGPoint::new(22.0, y),
        CGSize::new(SIDEBAR_W - 36.0, 14.0),
    ));
    host.addSubview(&scope_hdr);
    y += 19.0;

    let accent = NSColor::controlAccentColor();
    let secondary = NSColor::secondaryLabelColor();

    let mut scope_rows = Vec::with_capacity(ScopeFilter::ALL_SCOPES.len());
    for (idx, scope) in ScopeFilter::ALL_SCOPES.iter().copied().enumerate() {
        let selected = !state.showing_settings && state.active_scope == scope;
        let cnt = make_mono_digit_label("…", 11.0, false, true, mtm);
        cnt.setAlignment(NSTextAlignment::Right);
        cnt.setTextColor(Some(&NSColor::tertiaryLabelColor()));
        cnt.setFrame(CGRect::new(
            CGPoint::new(136.0, 7.0),
            CGSize::new(50.0, 16.0),
        ));
        let row = SiftoNavRow::new(
            CGRect::new(CGPoint::new(12.0, y), CGSize::new(SIDEBAR_W - 24.0, 30.0)),
            selected,
            Some(cnt),
            mtm,
        );

        let icon = make_symbol_icon_view(
            scope.sf_symbol(),
            CGRect::new(CGPoint::new(8.0, 5.0), CGSize::new(20.0, 20.0)),
            13.5,
            selected,
            if selected { &accent } else { &secondary },
            mtm,
        );
        row.addSubview(&icon);

        let lbl = make_label(scope.label(lang), 13.0, selected, false, mtm);
        lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        lbl.setFrame(CGRect::new(
            CGPoint::new(34.0, 6.0),
            CGSize::new(100.0, 18.0),
        ));
        row.addSubview(&lbl);

        let hit = make_transparent_hit_button(
            CGRect::new(CGPoint::ZERO, CGSize::new(SIDEBAR_W - 24.0, 30.0)),
            idx as isize,
            mtm,
        );
        unsafe {
            hit.setTarget(Some(target));
            hit.setAction(Some(sel!(siftoSelectScope:)));
        }
        row.addSubview(&hit);
        host.addSubview(&row);
        scope_rows.push(row);
        y += 31.5;
    }

    // 3. Volumes Section (Online APFS + Offline External Snapshots)
    y += 10.0;

    let vol_hdr = make_colored_label(
        lang.pick("存储卷", "VOLUMES"),
        10.5,
        true,
        &NSColor::tertiaryLabelColor(),
        mtm,
    );
    vol_hdr.setFrame(CGRect::new(
        CGPoint::new(22.0, y),
        CGSize::new(SIDEBAR_W - 36.0, 14.0),
    ));
    host.addSubview(&vol_hdr);
    y += 19.0;

    let available = (h - 137.0 - y).max(31.5);
    let height = (state.volumes.len() as f64 * 31.5).max(available);
    let scroll = NSScrollView::initWithFrame(
        NSScrollView::alloc(mtm),
        CGRect::new(CGPoint::new(0.0, y), CGSize::new(SIDEBAR_W, available)),
    );
    scroll.setDrawsBackground(false);
    scroll.setHasVerticalScroller(true);
    scroll.setAutohidesScrollers(true);
    scroll.setScrollerStyle(NSScrollerStyle::Overlay);
    let body = MistFlippedView::new(
        CGRect::new(CGPoint::ZERO, CGSize::new(SIDEBAR_W, height)),
        mtm,
    );
    let mut volume_buttons = Vec::with_capacity(state.volumes.len());
    for (v_idx, vol) in state.volumes.iter().enumerate() {
        let y = v_idx as f64 * 31.5;
        let selected =
            !state.showing_settings && state.active_volume_uuid == Some(vol.uuid.as_str());
        let row = SiftoNavRow::new(
            CGRect::new(CGPoint::new(12.0, y), CGSize::new(SIDEBAR_W - 24.0, 30.0)),
            selected,
            None,
            mtm,
        );

        let sym = if vol.removable {
            "externaldrive"
        } else {
            "internaldrive"
        };
        let icon = make_symbol_icon_view(
            sym,
            CGRect::new(CGPoint::new(8.0, 5.0), CGSize::new(20.0, 20.0)),
            13.5,
            selected,
            if selected { &accent } else { &secondary },
            mtm,
        );
        row.addSubview(&icon);

        let lbl = make_label(&vol.name, 12.5, selected, !vol.online, mtm);
        lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        lbl.setFrame(CGRect::new(
            CGPoint::new(34.0, 6.5),
            CGSize::new(132.0, 17.0),
        ));
        row.addSubview(&lbl);

        // Online green dot vs offline muted dot
        let dot_style = if vol.online {
            SurfaceStyle::StatusDot(DotTone::Green)
        } else {
            SurfaceStyle::Pill {
                r: 0.55,
                g: 0.58,
                b: 0.62,
                alpha: 0.55,
            }
        };
        let dot = MistCardView::new(
            CGRect::new(
                CGPoint::new(SIDEBAR_W - 24.0 - 16.0, 12.0),
                CGSize::new(6.0, 6.0),
            ),
            dot_style,
            false,
            mtm,
        );
        row.addSubview(&dot);

        let tip = volume_tip(vol, lang);
        let hit = make_transparent_hit_button(
            CGRect::new(CGPoint::ZERO, CGSize::new(SIDEBAR_W - 24.0, 30.0)),
            v_idx as isize,
            mtm,
        );
        hit.setToolTip(Some(&NSString::from_str(&tip)));
        unsafe {
            hit.setTarget(Some(target));
            hit.setAction(Some(sel!(siftoSelectVolume:)));
        }
        row.addSubview(&hit);
        volume_buttons.push((hit, vol.node_count));
        body.addSubview(&row);
    }
    scroll.setDocumentView(Some(&body));
    host.addSubview(&scroll);
    let clip = scroll.contentView();
    clip.scrollToPoint(CGPoint::new(
        0.0,
        state.volume_offset.clamp(0.0, height - available),
    ));
    scroll.reflectScrolledClipView(&clip);

    // 4. Bottom StorageWell (matching Tido's compact disk card) + Settings Row
    let settings_y = h - 42.0;
    let sep_y = settings_y - 9.0;
    let well_h = 68.0;
    let well_y = sep_y - well_h - 10.0;

    let well = MistCardView::new(
        CGRect::new(
            CGPoint::new(12.0, well_y),
            CGSize::new(SIDEBAR_W - 24.0, well_h),
        ),
        SurfaceStyle::StorageWell,
        false,
        mtm,
    );

    let count_str = if state.scanning && state.scanning_nodes > 0 {
        format!(
            "{} {}",
            format_thousands(state.scanning_nodes as u64),
            lang.pick("项…", "…")
        )
    } else if state.total_indexed == 0 && state.scanning {
        lang.pick("正在建立索引…", "Indexing…").to_string()
    } else {
        format!(
            "{} {}",
            format_thousands(state.total_indexed),
            lang.pick("项", "items")
        )
    };
    let count_lbl = make_mono_digit_label(&count_str, 12.0, true, false, mtm);
    count_lbl.setFrame(CGRect::new(
        CGPoint::new(11.0, 9.0),
        CGSize::new(122.0, 16.0),
    ));
    well.addSubview(&count_lbl);

    let mem_mib = state.phys_footprint_bytes as f64 / (1024.0 * 1024.0);
    let mem_str = if mem_mib > 0.1 {
        format!("{mem_mib:.0} MiB")
    } else {
        "—".to_string()
    };
    let mem_lbl = make_mono_digit_label(&mem_str, 10.5, false, true, mtm);
    mem_lbl.setAlignment(NSTextAlignment::Right);
    mem_lbl.setTextColor(Some(&NSColor::tertiaryLabelColor()));
    mem_lbl.setFrame(CGRect::new(
        CGPoint::new(130.0, 10.0),
        CGSize::new(55.0, 14.0),
    ));
    well.addSubview(&mem_lbl);

    // Subtle Apple Blue status bar when idle; native gliding indeterminate `NSProgressIndicator`
    // while scanning so users get continuous visual motion.
    let bar_w = SIDEBAR_W - 24.0 - 22.0;
    let scanning_bar = NSProgressIndicator::initWithFrame(
        NSProgressIndicator::alloc(mtm),
        CGRect::new(CGPoint::new(11.0, 29.0), CGSize::new(bar_w, 10.0)),
    );
    scanning_bar.setStyle(NSProgressIndicatorStyle::Bar);
    scanning_bar.setControlSize(NSControlSize::Small);
    scanning_bar.setIndeterminate(true);
    scanning_bar.setDisplayedWhenStopped(false);
    if state.scanning {
        scanning_bar.setHidden(false);
        unsafe { scanning_bar.startAnimation(None) };
    } else {
        scanning_bar.setHidden(true);
    }
    well.addSubview(&scanning_bar);

    let dot_tone = if state.scanning || !state.has_fda {
        DotTone::Amber
    } else {
        DotTone::Green
    };
    let status_dot_slot = InlineFeedbackSlot::new_status_dot(
        CGRect::new(CGPoint::new(8.0, 43.5), CGSize::new(14.0, 14.0)),
        dot_tone,
        state.index_feedback,
        mtm,
    );
    well.addSubview(&status_dot_slot);

    let status_text = if state.scanning {
        lang.pick("正在重建磁盘索引…", "Rebuilding index…")
    } else if state.incomplete {
        lang.pick("索引不完整 · 查看设置", "Incomplete · Settings")
    } else if matches!(state.index_feedback, InlineFeedbackState::Confirmed { .. }) {
        lang.pick("索引重建已完成", "Index rebuilt")
    } else if !state.has_fda {
        lang.pick("部分受限 · 点设置授权", "Limited access")
    } else if state.fsevents_active {
        lang.pick("正在同步文件变化", "Live sync")
    } else {
        lang.pick("本地快照就绪", "Snapshot ready")
    };
    let st_lbl = make_label(status_text, 10.5, false, true, mtm);
    st_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    st_lbl.setFrame(CGRect::new(
        CGPoint::new(25.0, 43.0),
        CGSize::new(SIDEBAR_W - 24.0 - 33.0, 15.0),
    ));
    well.addSubview(&st_lbl);
    host.addSubview(&well);

    let sep = MistCardView::new(
        CGRect::new(
            CGPoint::new(14.0, sep_y),
            CGSize::new(SIDEBAR_W - 28.0, 0.5),
        ),
        SurfaceStyle::Hairline,
        false,
        mtm,
    );
    host.addSubview(&sep);

    // Settings Nav Row
    let set_row = SiftoNavRow::new(
        CGRect::new(
            CGPoint::new(12.0, settings_y),
            CGSize::new(SIDEBAR_W - 24.0, 30.0),
        ),
        state.showing_settings,
        None,
        mtm,
    );
    let gear = make_symbol_icon_view(
        "gearshape",
        CGRect::new(CGPoint::new(8.0, 5.0), CGSize::new(20.0, 20.0)),
        13.5,
        state.showing_settings,
        if state.showing_settings {
            &accent
        } else {
            &secondary
        },
        mtm,
    );
    set_row.addSubview(&gear);

    let set_lbl = make_label(
        lang.pick("偏好设置", "Settings"),
        13.0,
        state.showing_settings,
        false,
        mtm,
    );
    set_lbl.setFrame(CGRect::new(
        CGPoint::new(34.0, 6.0),
        CGSize::new(140.0, 18.0),
    ));
    set_row.addSubview(&set_lbl);

    let set_hit = make_transparent_hit_button(
        CGRect::new(CGPoint::ZERO, CGSize::new(SIDEBAR_W - 24.0, 30.0)),
        0,
        mtm,
    );
    unsafe {
        set_hit.setTarget(Some(target));
        set_hit.setAction(Some(sel!(siftoOpenSettings:)));
    }
    set_row.addSubview(&set_hit);
    host.addSubview(&set_row);

    SidebarLiveRefs {
        scope_rows,
        volume_buttons,
        count_label: count_lbl,
        mem_label: mem_lbl,
        status_label: st_lbl,
        status_dot_slot,
        volume_scroll: scroll,
        volume_ids: state.volumes.iter().map(|m| m.uuid.clone()).collect(),
        scanning_bar,
    }
}

fn clear_subviews(view: &NSView) {
    let subs: Vec<Retained<NSView>> = view.subviews().to_vec();
    for s in subs {
        s.removeFromSuperview();
    }
}

pub(super) fn match_text(total: usize) -> String {
    match total {
        100_000.. => format!("{}k", total / 1_000),
        _ => format_thousands(total as u64),
    }
}

pub(super) fn volume_tip(vol: &VolumeMeta, lang: Lang) -> String {
    if vol.online {
        format!(
            "{} · {} {}",
            vol.name,
            format_thousands(vol.node_count),
            lang.pick("项（点击筛选）", "items (click to filter)")
        )
    } else {
        format!(
            "{} · {}",
            vol.name,
            lang.pick("未挂载（离线快照可搜）", "Unmounted (offline snapshot)")
        )
    }
}
