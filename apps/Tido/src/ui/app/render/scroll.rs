use super::*;
use objc2_foundation::NSNotificationCenter;

const ROW_HEIGHT: f64 = 60.;
const EXTRA_ROWS: usize = 3;
const ICON_PX: u32 = 68;
const ICON_COST: usize = (ICON_PX as usize) * (ICON_PX as usize) * 4;

fn visible_range(y: f64, height: f64, count: usize) -> std::ops::Range<usize> {
    let first = (y / ROW_HEIGHT).floor() as usize;
    let end = ((y + height) / ROW_HEIGHT).ceil() as usize;
    first.saturating_sub(EXTRA_ROWS).min(count)..end.saturating_add(EXTRA_ROWS).min(count)
}

fn social_app_icon(name: &str) -> Option<Retained<NSImage>> {
    let (bundle_ids, fallback_apps): (&[&str], &[&str]) = match name {
        "WeChat" => (
            &["com.tencent.xinWeChat", "com.tencent.WeChat"],
            &["/Applications/WeChat.app"],
        ),
        "WeCom" => (
            &["com.tencent.WeWorkMac"],
            &["/Applications/企业微信.app", "/Applications/WeCom.app"],
        ),
        "QQ" => (
            &["com.tencent.qq", "com.tencent.mqq"],
            &["/Applications/QQ.app"],
        ),
        "Telegram" => (
            &["ru.keepcoder.Telegram", "org.telegram.desktop"],
            &[
                "/Applications/Telegram.app",
                "/Applications/Telegram Lite.app",
            ],
        ),
        "Slack" => (&["com.tinyspeck.slackmacgap"], &["/Applications/Slack.app"]),
        "Discord" => (
            &[
                "com.hnc.Discord",
                "com.hnc.DiscordPTB",
                "com.hnc.DiscordCanary",
            ],
            &["/Applications/Discord.app"],
        ),
        "Feishu" => (
            &[
                "com.electron.lark",
                "com.bytedance.feishu",
                "com.bytedance.lark",
            ],
            &["/Applications/Feishu.app", "/Applications/Lark.app"],
        ),
        "DingTalk" => (
            &["com.alibaba.DingTalkMac"],
            &["/Applications/DingTalk.app"],
        ),
        "WhatsApp" => (&["net.whatsapp.WhatsApp"], &["/Applications/WhatsApp.app"]),
        "LINE" => (&["jp.naver.line.mac"], &["/Applications/LINE.app"]),
        "Teams" => (
            &["com.microsoft.teams2", "com.microsoft.teams"],
            &["/Applications/Microsoft Teams.app"],
        ),
        "Signal" => (
            &["org.whispersystems.signal-desktop"],
            &["/Applications/Signal.app"],
        ),
        _ => (&[], &[]),
    };
    let ws = NSWorkspace::sharedWorkspace();
    for bid in bundle_ids {
        if let Some(url) = ws.URLForApplicationWithBundleIdentifier(&ns(bid))
            && let Some(path) = url.path()
        {
            return Some(ws.iconForFile(&path));
        }
    }
    for app_path in fallback_apps {
        if Path::new(app_path).exists() {
            return Some(ws.iconForFile(&ns(app_path)));
        }
    }
    None
}

struct MountedRow {
    view: Retained<TidoInteractiveRow>,
    checkbox: Option<Retained<NSButton>>,
    idx: usize,
}

pub(in crate::ui::app) struct ScrollList {
    clip: Retained<NSClipView>,
    document: Retained<MistFlippedView>,
    indices: Vec<usize>,
    mounted: HashMap<usize, MountedRow>,
    total: f64,
    lang: Lang,
    width: f64,
    busy: bool,
}

impl Controller {
    fn cached_app_icon(&self, path: &Path) -> Retained<NSImage> {
        let key = format!("app:{}", path.to_string_lossy());
        let mut cache = self.ivars().icon_cache.borrow_mut();
        if let Some(img) = cache.get(&key, ICON_PX) {
            return img.clone();
        }
        let img = NSWorkspace::sharedWorkspace().iconForFile(&ns(&path.to_string_lossy()));
        cache.insert(&key, ICON_PX, img.clone(), ICON_COST);
        img
    }

    fn cached_social_icon(&self, name: &str) -> Option<Retained<NSImage>> {
        let key = format!("social:{name}");
        let mut cache = self.ivars().icon_cache.borrow_mut();
        if let Some(img) = cache.get(&key, ICON_PX) {
            return Some(img.clone());
        }
        drop(cache);
        let img = social_app_icon(name)?;
        self.ivars()
            .icon_cache
            .borrow_mut()
            .insert(&key, ICON_PX, img.clone(), ICON_COST);
        Some(img)
    }

    pub(super) fn detach_list(&self) {
        if let Some(list) = self.ivars().list.take() {
            // Only the active panel observes its own clip view.
            unsafe {
                NSNotificationCenter::defaultCenter().removeObserver_name_object(
                    self,
                    Some(NSViewBoundsDidChangeNotification),
                    Some(&list.clip),
                );
            }
        }
    }

    pub(super) fn attach_list(
        &self,
        host: &NSView,
        state: &State,
        indices: Vec<usize>,
        lang: Lang,
        busy: bool,
    ) -> f64 {
        let mtm = self.mtm();
        let size = host.bounds().size;
        let frame = rect(1., 35., size.width - 2., (size.height - 39.).max(40.));
        let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(mtm), frame);
        scroll.setDrawsBackground(false);
        scroll.setHasHorizontalScroller(false);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setVerticalLineScroll(ROW_HEIGHT);
        host.addSubview(&scroll);
        let height = ROW_HEIGHT * indices.len() as f64;
        let doc = MistFlippedView::new(rect(0., 0., scroll.contentSize().width, height), mtm);
        doc.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        scroll.setDocumentView(Some(&doc));
        let clip = scroll.contentView();
        let viewport = clip.bounds().size;
        doc.setFrameSize(CGSize::new(viewport.width, height.max(viewport.height)));
        let position = if state.review {
            state.review_y
        } else {
            state.scroll_y
        };
        let y = position.clamp(0., (height - viewport.height).max(0.));
        doc.scrollPoint(CGPoint::new(0., y));
        clip.setPostsBoundsChangedNotifications(true);
        // SAFETY: tidoScrolled: takes a notification and is registered on the main thread.
        unsafe {
            NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
                self,
                sel!(tidoScrolled:),
                Some(NSViewBoundsDidChangeNotification),
                Some(&clip),
            );
        }
        let content_width = viewport.width;
        self.ivars().list.replace(Some(ScrollList {
            clip,
            document: doc,
            indices,
            mounted: HashMap::new(),
            total: state.report.as_ref().unwrap().total().max(1) as f64,
            lang,
            width: content_width,
            busy,
        }));
        content_width
    }

    pub(in crate::ui::app) fn sync_mounted_selection(&self, selected: &BTreeSet<usize>) {
        if let Ok(list) = self.ivars().list.try_borrow()
            && let Some(list) = list.as_ref()
        {
            for item in list.mounted.values() {
                let is_sel = selected.contains(&item.idx);
                item.view.set_selected(is_sel);
                if let Some(chk) = &item.checkbox {
                    chk.setState(if is_sel { 1 } else { 0 });
                }
            }
        }
    }

    pub(in crate::ui::app) fn refresh_rows(&self) {
        let vars = self.ivars();
        // AppKit may send another bounds notification while laying out a subview.
        let (Ok(mut list), Ok(mut panels)) =
            (vars.list.try_borrow_mut(), vars.panels.try_borrow_mut())
        else {
            return;
        };
        let Some(list) = list.as_mut() else { return };
        let state = &mut panels.current;
        let bounds = list.clip.bounds();
        let height = bounds.size.height;
        let limit = (ROW_HEIGHT * list.indices.len() as f64 - height).max(0.);
        let y = bounds.origin.y.clamp(0., limit);
        *state.offset() = y;
        let visible = visible_range(y, height, list.indices.len());
        let width = bounds.size.width;
        let resized = width != list.width;
        list.width = width;
        list.mounted.retain(|pos, item| {
            let keep = !resized && visible.contains(pos);
            if !keep {
                item.view.removeFromSuperview();
            }
            keep
        });
        for pos in visible {
            if list.mounted.contains_key(&pos) {
                continue;
            }
            let idx = list.indices[pos];
            let selected = state.selected.contains(&idx);
            let view = TidoInteractiveRow::new(
                rect(
                    4.,
                    pos as f64 * ROW_HEIGHT + 1.,
                    (width - 8.).max(1.),
                    ROW_HEIGHT - 2.,
                ),
                selected,
                7.0,
                false,
                self.mtm(),
            );
            let checkbox = self.populate_row(&view, state, list, pos);
            list.document.addSubview(&view);
            list.mounted.insert(
                pos,
                MountedRow {
                    view,
                    checkbox,
                    idx,
                },
            );
        }
    }

    fn populate_row(
        &self,
        list: &NSView,
        s: &State,
        data: &ScrollList,
        pos: usize,
    ) -> Option<Retained<NSButton>> {
        let idx = data.indices[pos];
        let row = &s.report.as_ref().unwrap().rows[idx];
        let w = list.bounds().size.width;
        let step = list.bounds().size.height;
        let center = step / 2.;
        let y = 0.;
        let total = data.total;
        let l = data.lang;
        let tag = row_tag(idx, 0);
        let mut checkbox = None;
        if pos > 0 {
            line(list, 12., y, w - 24.)
        }
        let selected = s.selected.contains(&idx);
        let mut x = if row.selectable() {
            let b = unsafe {
                NSButton::checkboxWithTitle_target_action(
                    &ns(""),
                    Some(self),
                    Some(sel!(tidoClick:)),
                    self.mtm(),
                )
            };
            b.setTag(tag + ROW_TOGGLE);
            b.setFrame(rect(12., center - 11., 22., 22.));
            b.setState(if selected { 1 } else { 0 });
            b.setEnabled(!data.busy);
            b.setToolTip(Some(&ns(&row.name())));
            list.addSubview(&b);
            checkbox = Some(b);
            if row.kind == Kind::App {
                picture(
                    list,
                    Some(self.cached_app_icon(&row.path)),
                    rect(40., center - 17., 34., 34.),
                    None,
                );
                82.
            } else {
                44.
            }
        } else if row.kind == Kind::Social {
            if let Some(img) = self.cached_social_icon(&row.id) {
                picture(list, Some(img), rect(12., center - 17., 34., 34.), None);
            } else {
                let badge = panel(
                    list,
                    rect(12., center - 17., 34., 34.),
                    SurfaceStyle::IconBadge,
                );
                symbol_in(
                    &badge,
                    "bubble.left.and.bubble.right",
                    badge.bounds(),
                    15.,
                    false,
                    &NSColor::controlAccentColor(),
                );
            }
            56.
        } else if row.kind == Kind::Change {
            if row.id == "summary" {
                let sym = MODES
                    .get(row.group)
                    .map(|m| m.symbol())
                    .unwrap_or("clock.arrow.circlepath");
                let badge = panel(
                    list,
                    rect(12., center - 14., 28., 28.),
                    SurfaceStyle::IconBadge,
                );
                symbol_in(
                    &badge,
                    sym,
                    badge.bounds(),
                    13.5,
                    false,
                    &NSColor::controlAccentColor(),
                );
            } else if row.delta > 0 {
                symbol_in(
                    list,
                    "arrow.up.right.circle.fill",
                    rect(12., center - 12., 24., 24.),
                    15.,
                    false,
                    &NSColor::systemOrangeColor(),
                );
            } else if row.delta < 0 {
                symbol_in(
                    list,
                    "arrow.down.right.circle.fill",
                    rect(12., center - 12., 24., 24.),
                    15.,
                    false,
                    &NSColor::systemGreenColor(),
                );
            } else {
                symbol_in(
                    list,
                    "chart.bar",
                    rect(12., center - 12., 24., 24.),
                    14.,
                    false,
                    &NSColor::secondaryLabelColor(),
                );
            }
            48.
        } else {
            let row_sym = match row.kind {
                Kind::Folder => "folder.fill",
                Kind::File => "doc",
                Kind::Original => "pin.fill",
                _ => "lock",
            };
            let row_tint = if matches!(row.kind, Kind::Folder | Kind::Original) {
                NSColor::controlAccentColor()
            } else {
                NSColor::secondaryLabelColor()
            };
            symbol_in(
                list,
                row_sym,
                rect(11., center - 12., 24., 24.),
                14.5,
                false,
                &row_tint,
            );
            44.
        };

        let summary = row.kind == Kind::Change && row.id == "summary";
        let recent_installer = row.kind == Kind::Installer
            && row.hold.is_none()
            && row.modified > 0
            && (now() as i64).saturating_sub(row.modified) < 7 * 86400;
        let detail_base_x = x;

        // Semantic status badge for Duplicate keeper, recent installers & Change snapshot headers
        if row.kind == Kind::Original {
            let (pill, pw) = make_pill(
                l.t("保留", "Keep"),
                SurfaceStyle::Pill {
                    r: 0.16,
                    g: 0.74,
                    b: 0.36,
                    alpha: 0.16,
                },
                &NSColor::systemGreenColor(),
                CGPoint::new(x, center - 19.5),
                self.mtm(),
            );
            list.addSubview(&pill);
            x += pw + 8.;
        } else if recent_installer {
            let (pill, pw) = make_pill(
                l.t("近期", "Recent"),
                SurfaceStyle::Pill {
                    r: 0.98,
                    g: 0.58,
                    b: 0.14,
                    alpha: 0.16,
                },
                &NSColor::systemOrangeColor(),
                CGPoint::new(x, center - 19.5),
                self.mtm(),
            );
            pill.setToolTip(Some(&ns(l.t(
                "近 7 天内下载或修改的安装包，请确认已完成安装",
                "Downloaded or modified within 7 days; confirm installation before removing",
            ))));
            list.addSubview(&pill);
            x += pw + 8.;
        } else if summary {
            let is_baseline = row.note.is_empty();
            let (pill, pw) = make_pill(
                if is_baseline {
                    l.t("基线", "Baseline")
                } else {
                    l.t("对比", "Compare")
                },
                if is_baseline {
                    SurfaceStyle::Pill {
                        r: 0.5,
                        g: 0.54,
                        b: 0.60,
                        alpha: 0.14,
                    }
                } else {
                    SurfaceStyle::Pill {
                        r: 0.0,
                        g: 0.478,
                        b: 1.0,
                        alpha: 0.14,
                    }
                },
                &*if is_baseline {
                    NSColor::secondaryLabelColor()
                } else {
                    NSColor::controlAccentColor()
                },
                CGPoint::new(x, center - 19.5),
                self.mtm(),
            );
            list.addSubview(&pill);
            x += pw + 8.;
        }

        let by_time = s.sort.field == sort::Field::Time;
        let (name, detail) = if summary {
            let date = now_date(row.modified);
            let since = if row.note.is_empty() {
                l.t("基线", "Baseline").into()
            } else {
                format!("{} →", now_date(row.note.parse().unwrap_or_default()))
            };
            (
                format!(
                    "{}  ·  {}  ·  {}",
                    MODES[row.group].title(l),
                    size(row.bytes),
                    row.path.display()
                ),
                format!("{since}  {date}"),
            )
        } else {
            let kind = row.kind.label(l);
            let name = match row.kind {
                Kind::Original => format!("#{}  {}", row.group, row.name()),
                Kind::Copy => format!("#{}  {}  ·  {}", row.group, kind, row.name()),
                Kind::Build => format!(
                    "{}  /  {}",
                    row.path
                        .parent()
                        .and_then(Path::file_name)
                        .unwrap_or_default()
                        .to_string_lossy(),
                    row.name()
                ),
                Kind::Related => format!(
                    "{}  ·  {}",
                    row.id,
                    row.path
                        .parent()
                        .and_then(Path::file_name)
                        .unwrap_or_default()
                        .to_string_lossy()
                ),
                Kind::Social => format!("{}  ·  {}", row.id, row.name()),
                Kind::Folder | Kind::File | Kind::App | Kind::Change => row.name(),
                _ => format!("{}  ·  {}", kind, row.name()),
            };
            let detail = if let Some(hold) = row.hold {
                format!("{}  ·  {}", hold.reason(l), row.path.display())
            } else if s.review {
                format!("{}  ·  {}", row.path.display(), row.kind.impact(l))
            } else if row.kind == Kind::Change {
                let src_title = MODES.get(row.group).map(|m| m.title(l)).unwrap_or("");
                if src_title.is_empty() {
                    row.path.display().to_string()
                } else {
                    format!("{src_title}  ·  {}", row.path.display())
                }
            } else if matches!(row.kind, Kind::Build | Kind::Installer | Kind::Log)
                && !by_time
                && row.modified > 0
            {
                format!("{}  ·  {}", now_date(row.modified), row.path.display())
            } else {
                row.path.display().to_string()
            };
            (name, detail)
        };

        let two_action_mode = s.mode == Mode::Social || s.review;
        let tx = if two_action_mode { w - 224. } else { w - 252. };
        let size_w = 130.;
        let has_meter = matches!(s.mode, Mode::Space | Mode::Social);
        let title_y = if has_meter {
            center - 22.
        } else {
            center - 19.
        };
        let detail_y = if has_meter { center - 1. } else { center + 2. };
        text(
            list,
            &name,
            rect(x, title_y, (tx - x - 10.).max(60.), 19.),
            13.,
            true,
            false,
        );

        let show_date = by_time && !summary;
        if show_date {
            let date = now_date(row.modified);
            digit_text(
                list,
                &date,
                rect(tx, center + 2., size_w, 17.),
                12.,
                false,
                true,
            )
            .setAlignment(NSTextAlignment::Right);
        }
        let detail_x = if row.kind == Kind::Original || summary || recent_installer {
            detail_base_x
        } else {
            x
        };
        text(
            list,
            &detail,
            rect(detail_x, detail_y, (tx - detail_x - 10.).max(60.), 17.),
            12.,
            false,
            true,
        );

        let value = if row.kind == Kind::Change {
            if row.delta == 0 {
                "—".to_string()
            } else {
                format!(
                    "{}{}",
                    if row.delta < 0 { "−" } else { "+" },
                    size(row.delta.unsigned_abs())
                )
            }
        } else if matches!(s.mode, Mode::Space | Mode::Social) {
            format!(
                "{:.1}%   {}",
                100. * row.bytes as f64 / total,
                size(row.bytes)
            )
        } else {
            size(row.bytes)
        };
        let amount_y = if show_date {
            center - 19.
        } else {
            center - 10.
        };
        let amount = digit_text(
            list,
            &value,
            rect(tx, amount_y, size_w, 19.),
            13.,
            true,
            true,
        );
        amount.setAlignment(NSTextAlignment::Right);
        if row.delta != 0 {
            amount.setTextColor(Some(&*if row.delta > 0 {
                NSColor::systemOrangeColor()
            } else {
                NSColor::systemGreenColor()
            }))
        } else if matches!(s.mode, Mode::Space | Mode::Social) {
            amount.setTextColor(Some(&NSColor::labelColor()));
        }

        if has_meter {
            meter(
                list,
                rect(detail_x, center + 20., (tx - detail_x - 10.).max(60.), 3.5),
                row.bytes as f64 / total,
            )
        }

        if row.kind == Kind::Folder {
            if !data.busy {
                self.hit(
                    list,
                    rect(detail_x, y, (tx - detail_x).max(40.), step),
                    tag + ROW_ENTER,
                    l.t("打开目录", "Explore folder"),
                );
            }
            let chevron = self.icon_chevron(
                list,
                l.t("进入目录", "Explore"),
                rect(w - 38., center - 13., 24., 26.),
                tag + ROW_ENTER,
            );
            chevron.setEnabled(!data.busy);
        } else if row.kind == Kind::App && row.selectable() && !s.review {
            let btn = self.icon(
                list,
                "checklist",
                l.t("核对应用与全部关联数据", "Review app and all related data"),
                rect(w - 40., center - 13., 28., 26.),
                tag + ROW_APP_BUNDLE,
            );
            btn.setEnabled(!data.busy);
        } else if row.kind == Kind::Copy && !s.review {
            let btn = self.icon(
                list,
                "pin",
                l.t("保留此文件", "Keep this file"),
                rect(w - 40., center - 13., 28., 26.),
                tag + ROW_KEEP_COPY,
            );
            btn.setEnabled(!data.busy);
        } else if row.selectable() && !s.review {
            let btn = self.icon(
                list,
                "shield",
                l.t("保护此路径并重新扫描", "Protect path and rescan"),
                rect(w - 40., center - 13., 28., 26.),
                tag + ROW_PROTECT,
            );
            btn.setEnabled(!data.busy);
        }
        if row.kind == Kind::Change {
            let inspect = self.icon(
                list,
                "chart.pie",
                l.t("在空间分析中下钻排查", "Inspect folder in Disk Usage"),
                rect(w - 102., center - 13., 28., 26.),
                tag + ROW_INSPECT_SPACE,
            );
            inspect.setEnabled(!data.busy);
            self.icon(
                list,
                "folder",
                l.t("在访达中显示", "Show in Finder"),
                rect(w - 71., center - 13., 28., 26.),
                tag + ROW_REVEAL,
            );
            let recheck = self.icon(
                list,
                "arrow.clockwise",
                if summary {
                    l.t("跳转原模块重扫此范围", "Rescan this scope in source module")
                } else {
                    l.t("跳转原模块重扫并处理", "Jump to source module to rescan")
                },
                rect(w - 40., center - 13., 28., 26.),
                tag + ROW_RECHECK_SOURCE,
            );
            recheck.setEnabled(!data.busy);
        } else {
            let (info_x, finder_x) = if two_action_mode {
                (w - 71., w - 40.)
            } else {
                (w - 102., w - 71.)
            };
            self.icon(
                list,
                "info.circle",
                l.t("路径与影响", "Path and impact"),
                rect(info_x, center - 13., 28., 26.),
                tag + ROW_INFO,
            );
            self.icon(
                list,
                "folder",
                l.t("在访达中显示", "Show in Finder"),
                rect(finder_x, center - 13., 28., 26.),
                tag + ROW_REVEAL,
            );
        }
        checkbox
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scrolling_keeps_partial_rows_and_bounds_view_count() {
        assert_eq!(visible_range(0., 360., 0), 0..0);
        assert_eq!(visible_range(0., 360., 2), 0..2);
        assert_eq!(visible_range(0., 360., 100_000), 0..9);
        assert_eq!(visible_range(600.5, 360., 100_000), 7..20);
        assert_eq!(
            visible_range(6_000_000. - 360., 360., 100_000),
            99_991..100_000
        );
    }
}
