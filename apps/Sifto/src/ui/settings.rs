//! Native MistRipple settings pane rendered inside the main content canvas (matching `Tido` and
//! `MistHub`—no fragmented secondary window).

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, sel};
use objc2_app_kit::{NSColor, NSScrollView, NSScrollerStyle, NSSwitch, NSTextField, NSView};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};

use crate::core::config::AppConfig;
use crate::core::i18n::{Lang, format_bytes, format_thousands};
use crate::core::model::{HotKeySpec, VolumeMeta};
use crate::ui::widgets::*;

pub struct SettingsRenderState<'a> {
    pub lang: Lang,
    pub config: &'a AppConfig,
    pub has_fda: bool,
    pub volumes: &'a [VolumeMeta],
    pub total_indexed: u64,
    pub snapshot_bytes: usize,
    pub offline: &'a [VolumeMeta],
    pub incomplete: bool,
    pub scanning: bool,
    pub scanning_nodes: usize,
    pub index_feedback: &'a InlineFeedbackState,
    pub update_feedback: &'a InlineFeedbackState,
    pub auto_update_enabled: bool,
    pub update_status: &'a str,
}

/// Live handles inside the Settings pane for zero-rebuild in-place spinner & label updates.
pub struct SettingsLiveRefs {
    pub scroll: Retained<NSScrollView>,
    pub offline: Vec<VolumeMeta>,
    pub volume_labels: Vec<(Retained<NSTextField>, u64)>,
    pub exclusions: Vec<std::path::PathBuf>,
    pub rebuild_slot: Retained<InlineFeedbackSlot>,
    pub rebuild_sub_label: Retained<NSTextField>,
    pub update_slot: Retained<InlineFeedbackSlot>,
    pub update_sub_label: Retained<NSTextField>,
}

pub fn build_settings_scroll(
    frame: CGRect,
    state: &SettingsRenderState<'_>,
    target: &AnyObject,
    mtm: MainThreadMarker,
) -> (Retained<NSScrollView>, SettingsLiveRefs) {
    let pane_w = frame.size.width;
    let pad_x = 24.0;
    let card_w = (pane_w - pad_x * 2.0).clamp(400.0, 760.0);
    let x = ((pane_w - card_w) * 0.5).floor().max(pad_x);
    let lang = state.lang;

    let doc = MistFlippedView::new(CGRect::new(CGPoint::ZERO, CGSize::new(pane_w, 900.0)), mtm);
    let mut y = 20.0;

    // Header
    let title = make_bold_title(lang.pick("偏好设置", "Settings"), 22.0, mtm);
    title.setFrame(CGRect::new(CGPoint::new(x, y), CGSize::new(card_w, 28.0)));
    doc.addSubview(&title);
    y += 30.0;

    let sub = make_label(
        lang.pick(
            "外观、快捷键、本地索引与软件更新",
            "Appearance, global shortcut, local index and updates",
        ),
        12.5,
        false,
        true,
        mtm,
    );
    sub.setFrame(CGRect::new(CGPoint::new(x, y), CGSize::new(card_w, 18.0)));
    doc.addSubview(&sub);
    y += 30.0;

    // ── Card 1: Language & Appearance ──
    let sec1 = make_label(
        lang.pick("语言与外观", "Language & Appearance"),
        12.0,
        true,
        true,
        mtm,
    );
    sec1.setFrame(CGRect::new(
        CGPoint::new(x + 4.0, y),
        CGSize::new(card_w, 16.0),
    ));
    doc.addSubview(&sec1);
    y += 22.0;

    let card1_h = 112.0;
    let card1 = MistCardView::new(
        CGRect::new(CGPoint::new(x, y), CGSize::new(card_w, card1_h)),
        SurfaceStyle::ElevatedCard,
        false,
        mtm,
    );

    // Row 1: Language
    add_setting_row_meta(
        &card1,
        "globe",
        lang.pick("显示语言", "Language"),
        lang.pick(
            "立即切换所有文案，不丢失当前搜索",
            "Switch immediately without losing your query",
        ),
        0.0,
        card_w,
        mtm,
    );
    let lang_items = [lang.pick("跟随系统", "Auto"), "简体中文", "English"];
    let (lang_seg, lang_w) = make_apple_scope_tabs(
        &lang_items,
        state.config.language.to_int() as usize,
        CGPoint::ZERO,
        28.0,
        target,
        sel!(siftoSetLanguage:),
        mtm,
    );
    lang_seg.setFrame(CGRect::new(
        CGPoint::new(card_w - lang_w - 16.0, 14.0),
        CGSize::new(lang_w, 28.0),
    ));
    card1.addSubview(&lang_seg);

    add_card_divider(&card1, 56.0, card_w, mtm);

    // Row 2: Theme
    add_setting_row_meta(
        &card1,
        "circle.lefthalf.filled",
        lang.pick("外观主题", "Appearance"),
        lang.pick(
            "默认跟随 macOS 系统外观",
            "Follows macOS system appearance by default",
        ),
        56.0,
        card_w,
        mtm,
    );
    let theme_items = [
        lang.pick("跟随系统", "Auto"),
        lang.pick("浅色", "Light"),
        lang.pick("深色", "Dark"),
    ];
    let (theme_seg, theme_w) = make_apple_scope_tabs(
        &theme_items,
        state.config.theme.to_int() as usize,
        CGPoint::ZERO,
        28.0,
        target,
        sel!(siftoSetTheme:),
        mtm,
    );
    theme_seg.setFrame(CGRect::new(
        CGPoint::new(card_w - theme_w - 16.0, 70.0),
        CGSize::new(theme_w, 28.0),
    ));
    card1.addSubview(&theme_seg);
    doc.addSubview(&card1);
    y += card1_h + 22.0;

    // ── Card 2: Hotkey & Search Behavior ──
    let sec2 = make_label(
        lang.pick("呼出与搜索", "Shortcut & Search"),
        12.0,
        true,
        true,
        mtm,
    );
    sec2.setFrame(CGRect::new(
        CGPoint::new(x + 4.0, y),
        CGSize::new(card_w, 16.0),
    ));
    doc.addSubview(&sec2);
    y += 22.0;

    let card2_h = 224.0;
    let card2 = MistCardView::new(
        CGRect::new(CGPoint::new(x, y), CGSize::new(card_w, card2_h)),
        SurfaceStyle::ElevatedCard,
        false,
        mtm,
    );

    // Row 1: Global Hotkey Preset
    add_setting_row_meta(
        &card2,
        "command",
        lang.pick("全局呼出快捷键", "Global Summon Shortcut"),
        lang.pick("随时呼出或隐藏搜索窗口", "Show or hide the search window"),
        0.0,
        card_w,
        mtm,
    );
    let hk_labels: Vec<&str> = HotKeySpec::PRESETS.iter().map(|(s, _)| *s).collect();
    let hk_idx = HotKeySpec::PRESETS
        .iter()
        .position(|(_, sp)| *sp == state.config.hotkey)
        .unwrap_or(0);
    let (hk_seg, hk_w) = make_apple_scope_tabs(
        &hk_labels,
        hk_idx,
        CGPoint::ZERO,
        28.0,
        target,
        sel!(siftoSetHotkeyPreset:),
        mtm,
    );
    hk_seg.setFrame(CGRect::new(
        CGPoint::new(card_w - hk_w - 16.0, 14.0),
        CGSize::new(hk_w, 28.0),
    ));
    card2.addSubview(&hk_seg);

    add_card_divider(&card2, 56.0, card_w, mtm);

    // Row 2: Pinyin Initials Toggle
    add_setting_row_meta(
        &card2,
        "character.textbox",
        lang.pick("中文拼音首字母与全拼匹配", "Chinese Pinyin Matching"),
        lang.pick(
            "输入 bx fp 即可查找“报销发票”",
            "Use initials such as bx fp to find 报销发票",
        ),
        56.0,
        card_w,
        mtm,
    );
    let py_btn = switch(
        state.config.pinyin_enabled,
        card_w,
        56.0,
        target,
        sel!(siftoTogglePinyin:),
        mtm,
    );
    card2.addSubview(&py_btn);

    add_card_divider(&card2, 112.0, card_w, mtm);

    // Row 3: External Drive Snapshots Toggle
    add_setting_row_meta(
        &card2,
        "externaldrive",
        lang.pick("索引外接存储卷", "Index external drives"),
        lang.pick(
            "关闭后停止搜索和同步，保留本地索引",
            "Turn off to pause search and sync without deleting indexes",
        ),
        112.0,
        card_w,
        mtm,
    );
    let rem_btn = switch(
        state.config.index_removable,
        card_w,
        112.0,
        target,
        sel!(siftoToggleRemovable:),
        mtm,
    );
    card2.addSubview(&rem_btn);
    add_card_divider(&card2, 168.0, card_w, mtm);
    add_setting_row_meta(
        &card2,
        "externaldrive.badge.timemachine",
        lang.pick("搜索离线卷", "Search offline drives"),
        lang.pick(
            "未连接时仍可搜索文件名和复制路径",
            "Find names and copy paths while disconnected",
        ),
        168.0,
        card_w,
        mtm,
    );
    let offline = switch(
        state.config.search_offline,
        card_w,
        168.0,
        target,
        sel!(siftoToggleOffline:),
        mtm,
    );
    offline.setEnabled(state.config.index_removable);
    card2.addSubview(&offline);
    doc.addSubview(&card2);
    y += card2_h + 22.0;

    // ── Card 3: Disk Permissions & Index Health ──
    let sec3 = make_label(
        lang.pick("权限与索引", "Permissions & Index"),
        12.0,
        true,
        true,
        mtm,
    );
    sec3.setFrame(CGRect::new(
        CGPoint::new(x + 4.0, y),
        CGSize::new(card_w, 16.0),
    ));
    doc.addSubview(&sec3);
    y += 22.0;

    let card3_h = 112.0;
    let card3 = MistCardView::new(
        CGRect::new(CGPoint::new(x, y), CGSize::new(card_w, card3_h)),
        SurfaceStyle::ElevatedCard,
        false,
        mtm,
    );

    add_setting_row_meta(
        &card3,
        "lock.shield",
        lang.pick("完全磁盘访问权限", "Full Disk Access"),
        if state.has_fda {
            lang.pick(
                "已授权，可完整扫描个人与系统受保护目录",
                "Granted — full local volume coverage active",
            )
        } else {
            lang.pick(
                "未授权，部分受保护目录会被跳过，点右侧前往授权",
                "Not granted — protected folders are skipped",
            )
        },
        0.0,
        card_w,
        mtm,
    );
    let fda_btn = MistCapsuleButton::new(
        if state.has_fda {
            lang.pick("已授权", "Granted")
        } else {
            lang.pick("前往授权…", "Open Settings…")
        },
        CGRect::new(CGPoint::new(card_w - 122.0, 14.0), CGSize::new(106.0, 28.0)),
        if state.has_fda {
            CapsuleTone::ConfirmedGreen
        } else {
            CapsuleTone::PrimaryAccent
        },
        12.0,
        0,
        target,
        sel!(siftoOpenFdaSettings:),
        mtm,
    );
    card3.addSubview(&fda_btn);

    add_card_divider(&card3, 56.0, card_w, mtm);

    let stats_desc = if state.scanning {
        if state.scanning_nodes > 0 {
            format!(
                "{} · {} {}",
                lang.pick("正在重新扫描存储卷", "Rescanning volumes"),
                format_thousands(state.scanning_nodes as u64),
                lang.pick("项…", "items…")
            )
        } else {
            lang.pick("正在重新扫描存储卷…", "Rescanning volumes…")
                .to_string()
        }
    } else {
        index_summary(
            state.total_indexed,
            state.volumes.len(),
            state.snapshot_bytes,
            state.incomplete,
            lang,
        )
    };
    let rebuild_sub_label = add_setting_row_meta(
        &card3,
        "internaldrive",
        lang.pick("本地搜索索引", "Search index"),
        &stats_desc,
        56.0,
        card_w,
        mtm,
    );
    let rebuild_slot = InlineFeedbackSlot::new_capsule(
        lang.pick("重建索引", "Rebuild"),
        CGRect::new(CGPoint::new(card_w - 112.0, 70.0), CGSize::new(96.0, 28.0)),
        CapsuleTone::SoftAccent,
        12.0,
        0,
        !state.scanning,
        state.index_feedback,
        target,
        sel!(siftoRebuildIndex:),
        mtm,
    );
    card3.addSubview(&rebuild_slot);
    doc.addSubview(&card3);
    y += card3_h + 22.0;

    // Coverage and exclusions scale with the number of volumes and paths.
    let mut volume_labels = Vec::new();
    for (section, rows) in [
        (
            lang.pick("索引范围", "Coverage"),
            state.volumes.iter().filter(|m| m.online).count() + state.offline.len(),
        ),
        (
            lang.pick("排除的文件夹", "Excluded folders"),
            state.config.excluded_paths.len() + 1,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let (title, count) = rows;
        if count == 0 {
            continue;
        }
        let header = make_label(title, 12.0, true, true, mtm);
        header.setFrame(CGRect::new(
            CGPoint::new(x + 4.0, y),
            CGSize::new(card_w, 18.0),
        ));
        doc.addSubview(&header);
        y += 22.0;
        let card = MistCardView::new(
            CGRect::new(CGPoint::new(x, y), CGSize::new(card_w, count as f64 * 56.0)),
            SurfaceStyle::ElevatedCard,
            true,
            mtm,
        );
        let row = |n: usize,
                   symbol: &str,
                   title: &str,
                   detail: &str,
                   action: Option<(&str, objc2::runtime::Sel, usize)>| {
            let y = n as f64 * 56.0;
            if n > 0 {
                add_card_divider(&card, y, card_w, mtm);
            }
            let subtitle = add_setting_row_meta(&card, symbol, title, detail, y, card_w, mtm);
            subtitle.setToolTip(Some(&objc2_foundation::NSString::from_str(detail)));
            if let Some((label, sel, tag)) = action {
                let button = MistCapsuleButton::new(
                    label,
                    CGRect::new(
                        CGPoint::new(card_w - 134.0, y + 14.0),
                        CGSize::new(118.0, 28.0),
                    ),
                    CapsuleTone::SoftNeutral,
                    12.0,
                    tag as isize,
                    target,
                    sel,
                    mtm,
                );
                card.addSubview(&button);
            }
            subtitle
        };
        if section == 0 {
            for (pos, vol) in state
                .volumes
                .iter()
                .filter(|v| v.online)
                .chain(state.offline)
                .enumerate()
            {
                let action = (!vol.online).then(|| {
                    let index = state
                        .offline
                        .iter()
                        .position(|m| m.uuid == vol.uuid)
                        .expect("listed offline volume");
                    (
                        lang.pick("移除离线索引", "Remove index"),
                        sel!(siftoForgetVolume:),
                        index,
                    )
                });
                let label = if vol.online {
                    lang.pick("在线", "Online")
                } else {
                    lang.pick("离线", "Offline")
                };
                let detail = volume_detail(vol, lang);
                let subtitle = row(
                    pos,
                    "externaldrive",
                    &format!("{} · {label}", vol.name),
                    &detail,
                    action,
                );
                if vol.online {
                    volume_labels.push((subtitle, vol.node_count));
                }
            }
        } else {
            row(
                0,
                "folder.badge.minus",
                lang.pick("自定义排除范围", "Exclude folders"),
                lang.pick(
                    "仅影响搜索范围，修改后自动重建索引",
                    "Changes rebuild the index and leave files untouched",
                ),
                Some((
                    lang.pick("选择文件夹…", "Choose…"),
                    sel!(siftoAddExcluded:),
                    0,
                )),
            );
            for (i, path) in state.config.excluded_paths.iter().enumerate() {
                row(
                    i + 1,
                    "folder",
                    path.file_name().and_then(|s| s.to_str()).unwrap_or("…"),
                    &path.to_string_lossy(),
                    Some((
                        lang.pick("恢复索引", "Include"),
                        sel!(siftoIncludeFolder:),
                        i,
                    )),
                );
            }
        }
        doc.addSubview(&card);
        y += count as f64 * 56.0 + 22.0;
    }

    // ── Card 4: First-Party Updates & About ──
    let sec4 = make_label(
        lang.pick("软件更新与关于", "Updates & About"),
        12.0,
        true,
        true,
        mtm,
    );
    sec4.setFrame(CGRect::new(
        CGPoint::new(x + 4.0, y),
        CGSize::new(card_w, 16.0),
    ));
    doc.addSubview(&sec4);
    y += 22.0;

    let card4_h = 112.0;
    let card4 = MistCardView::new(
        CGRect::new(CGPoint::new(x, y), CGSize::new(card_w, card4_h)),
        SurfaceStyle::ElevatedCard,
        false,
        mtm,
    );

    let about_sub = if state.update_status.is_empty() {
        format!(
            "Sifto v{} · MistRipple Native macOS (Rust + AppKit)",
            env!("CARGO_PKG_VERSION")
        )
    } else {
        state.update_status.to_string()
    };
    let update_sub_label = add_setting_row_meta(
        &card4,
        "arrow.triangle.2.circlepath",
        lang.pick("检查软件更新", "Check for Updates"),
        &about_sub,
        0.0,
        card_w,
        mtm,
    );
    let update_slot = InlineFeedbackSlot::new_capsule(
        lang.pick("立即检查", "Check Now"),
        CGRect::new(CGPoint::new(card_w - 112.0, 14.0), CGSize::new(96.0, 28.0)),
        CapsuleTone::SoftAccent,
        12.0,
        0,
        !matches!(state.update_feedback, InlineFeedbackState::Loading),
        state.update_feedback,
        target,
        sel!(siftoCheckUpdates:),
        mtm,
    );
    card4.addSubview(&update_slot);

    add_card_divider(&card4, 56.0, card_w, mtm);

    add_setting_row_meta(
        &card4,
        "clock",
        lang.pick("每日自动检查更新", "Check Daily Automatically"),
        lang.pick(
            "启动后检查已签名的更新",
            "Check for signed updates after launch",
        ),
        56.0,
        card_w,
        mtm,
    );
    let auto_btn = switch(
        state.auto_update_enabled,
        card_w,
        56.0,
        target,
        sel!(siftoToggleAutoUpdate:),
        mtm,
    );
    card4.addSubview(&auto_btn);
    doc.addSubview(&card4);
    y += card4_h + 28.0;

    let total_h = y.max(frame.size.height);
    doc.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(pane_w, total_h)));

    let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(mtm), frame);
    scroll.setDrawsBackground(false);
    scroll.setHasVerticalScroller(total_h > frame.size.height + 1.0);
    scroll.setAutohidesScrollers(true);
    scroll.setScrollerStyle(NSScrollerStyle::Overlay);
    scroll.setDocumentView(Some(&doc));
    (
        scroll.clone(),
        SettingsLiveRefs {
            scroll: scroll.clone(),
            offline: state.offline.to_vec(),
            volume_labels,
            exclusions: state.config.excluded_paths.clone(),
            rebuild_slot,
            rebuild_sub_label,
            update_slot,
            update_sub_label,
        },
    )
}

fn add_setting_row_meta(
    card: &NSView,
    symbol: &str,
    title: &str,
    subtitle: &str,
    y: f64,
    card_w: f64,
    mtm: MainThreadMarker,
) -> Retained<NSTextField> {
    let icon = make_symbol_icon_view(
        symbol,
        CGRect::new(CGPoint::new(16.0, y + 17.0), CGSize::new(22.0, 22.0)),
        14.0,
        false,
        &NSColor::secondaryLabelColor(),
        mtm,
    );
    card.addSubview(&icon);

    let text_w = (card_w - 220.0).max(160.0);
    let tl = make_label(title, 13.0, true, false, mtm);
    tl.setFrame(CGRect::new(
        CGPoint::new(46.0, y + 10.0),
        CGSize::new(text_w, 18.0),
    ));
    card.addSubview(&tl);

    let sl = make_label(subtitle, 11.5, false, true, mtm);
    sl.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByTruncatingMiddle);
    sl.setFrame(CGRect::new(
        CGPoint::new(46.0, y + 29.0),
        CGSize::new(text_w, 16.0),
    ));
    card.addSubview(&sl);
    sl
}

fn add_card_divider(card: &NSView, y: f64, card_w: f64, mtm: MainThreadMarker) {
    let line = MistCardView::new(
        CGRect::new(
            CGPoint::new(46.0, y),
            CGSize::new((card_w - 62.0).max(60.0), 0.5),
        ),
        SurfaceStyle::Hairline,
        false,
        mtm,
    );
    card.addSubview(&line);
}

fn switch(
    on: bool,
    width: f64,
    y: f64,
    target: &AnyObject,
    action: objc2::runtime::Sel,
    mtm: MainThreadMarker,
) -> Retained<NSSwitch> {
    let button = NSSwitch::initWithFrame(
        mtm.alloc::<NSSwitch>(),
        CGRect::new(
            CGPoint::new(width - 56.0, y + 16.0),
            CGSize::new(40.0, 24.0),
        ),
    );
    button.setState(isize::from(on));
    unsafe {
        button.setTarget(Some(target));
        button.setAction(Some(action));
    }
    button
}
pub(super) fn index_summary(
    total: u64,
    count: usize,
    bytes: usize,
    incomplete: bool,
    lang: Lang,
) -> String {
    if incomplete {
        return lang
            .pick(
                "有目录未能更新，请检查访问权限并重建",
                "Update incomplete. Check access and rebuild.",
            )
            .into();
    }
    format!(
        "{} {} · {} {} · {} {}",
        format_thousands(total),
        lang.pick("项", "items"),
        count,
        lang.pick("个存储卷", "volumes"),
        lang.pick("索引占用", "On disk"),
        format_bytes(bytes as u64)
    )
}

pub(super) fn volume_detail(vol: &VolumeMeta, lang: Lang) -> String {
    format!(
        "{} · {} {} · {} {}",
        crate::core::i18n::format_full_timestamp(vol.indexed_at),
        format_thousands(vol.node_count),
        lang.pick("项", "items"),
        vol.skipped_permission_dirs,
        lang.pick("个目录受限", "restricted")
    )
}
