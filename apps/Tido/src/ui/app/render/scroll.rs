use super::*;
use crate::ui::glass::{FloatingPillView, add_color_dot};
use objc2::AnyThread;
use objc2_foundation::NSNotificationCenter;

const ROW_HEIGHT: f64 = 54.;
const DOC_BOTTOM_PAD: f64 = 76.;
const EXTRA_ROWS: usize = 3;
const ICON_PX: u32 = 64;
const MAX_PENDING_ICONS: usize = 128;
const ICON_COST: usize = (ICON_PX as usize) * (ICON_PX as usize) * 4;

fn cache_leaf_suffix(path_str: &str, l: Lang) -> String {
    let lower = path_str.to_lowercase();
    if lower.contains("code cache") {
        l.t("代码缓存", "Code Cache").into()
    } else if lower.contains("gpucache") {
        l.t("GPU 缓存", "GPU Cache").into()
    } else {
        let profile = path_str.split('/').find(|seg| seg.starts_with("Profile "));
        let base = if lower.contains("cachestorage") || lower.contains("service worker") {
            l.t("网页缓存", "Cache")
        } else {
            l.t("应用缓存", "Cache")
        };
        match profile {
            Some(p) => format!("{base} ({p})"),
            None => base.into(),
        }
    }
}

fn smart_row_title_and_subtitle(row: &Row, home: &Path, l: Lang) -> (String, String) {
    let cat = SmartCategory::classify(row);
    let cat_label = cat.label(l);
    let path_str = row.path.to_string_lossy();
    let short_path = path_str
        .strip_prefix(&*home.to_string_lossy())
        .map_or_else(|| path_str.to_string(), |rest| format!("~{rest}"));
    let title = match row.kind {
        Kind::Build => {
            let parent = row
                .path
                .parent()
                .and_then(Path::file_name)
                .unwrap_or_default()
                .to_string_lossy();
            format!("{parent} {} ({})", l.t("构建产物", "build"), row.name())
        }
        Kind::Log => format!("{} {}", row.name(), l.t("日志", "logs")),
        Kind::Installer => row.name(),
        _ => {
            let lower = path_str.to_lowercase();
            let leaf = cache_leaf_suffix(&path_str, l);
            if lower.contains("microsoft edge") {
                format!("Microsoft Edge {leaf}")
            } else if lower.contains("google/chrome") || lower.contains("google/chromecanary") {
                format!("Google Chrome {leaf}")
            } else if lower.contains("/arc/") || lower.ends_with("/arc") {
                format!("Arc {leaf}")
            } else if lower.contains("brave") {
                format!("Brave {leaf}")
            } else if lower.contains("firefox") {
                format!("Firefox {leaf}")
            } else if lower.contains("antigravity") {
                format!("Antigravity {leaf}")
            } else if lower.contains("claude") {
                format!("Claude {leaf}")
            } else if lower.contains("cursor") {
                format!("Cursor {leaf}")
            } else if lower.contains("ollama") {
                format!("Ollama {}", l.t("模型缓存", "Cache"))
            } else if lower.contains("cargo") {
                format!("Cargo {}", l.t("构建缓存", "Cache"))
            } else if lower.contains("homebrew") {
                format!("Homebrew {}", l.t("下载缓存", "Cache"))
            } else if lower.contains("/npm") || lower.contains("_cacache") {
                format!("npm {}", l.t("包缓存", "Cache"))
            } else if lower.contains("/pip") {
                format!("pip {}", l.t("包缓存", "Cache"))
            } else if lower.contains("/uv") {
                format!("uv {}", l.t("包缓存", "Cache"))
            } else if lower.contains("deriveddata") {
                "Xcode DerivedData".into()
            } else if let Some((_, tail)) = path_str.split_once("/Application Support/") {
                tail.split('/')
                    .next()
                    .filter(|s| !s.is_empty())
                    .map_or_else(|| row.name(), |app| format!("{app} {leaf}"))
            } else if let Some((_, tail)) = path_str.split_once("/Containers/") {
                tail.split('/')
                    .next()
                    .filter(|s| !s.is_empty())
                    .map_or_else(|| row.name(), |cid| cid.to_string())
            } else {
                row.name()
            }
        }
    };
    let subtitle = if let Some(hold) = row.hold {
        format!("{} · {short_path}", hold.reason(l))
    } else if row.safety_tier() == SafetyTier::SafeCache {
        format!(
            "{cat_label} · {short_path} · {}",
            l.t("可自动重建", "rebuildable")
        )
    } else if row.modified > 0 {
        format!("{cat_label} · {short_path} · {}", now_date(row.modified))
    } else {
        format!("{cat_label} · {short_path}")
    };
    (title, subtitle)
}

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

/// Only transfer a small, flattened bitmap across threads. A monitor row can
/// be rebound to another process while its old icon is still being fetched.
struct PendingIcon {
    token: isize,
    views: Vec<objc2::rc::Weak<NSImageView>>,
}

pub(in crate::ui::app) struct IconLoader {
    queue: dispatch2::DispatchRetained<DispatchQueue>,
    pending: RefCell<HashMap<String, PendingIcon>>,
    next: Cell<isize>,
}

impl Default for IconLoader {
    fn default() -> Self {
        Self {
            queue: DispatchQueue::new("dev.tido.app.icons", None),
            pending: RefCell::default(),
            next: Cell::new(0),
        }
    }
}

impl Controller {
    pub(super) fn load_app_icon(&self, view: &NSImageView, path: &str) -> bool {
        self.load_icon(view, format!("app:{path}"), "app")
    }

    // False means the monitor can retry a saturated queue on its next refresh.
    fn load_icon(&self, view: &NSImageView, key: String, fallback: &str) -> bool {
        let v = self.ivars();
        view.setTag(0);
        if let Some(hit) = v.icon_cache.borrow_mut().get(&key, ICON_PX).cloned() {
            view.setImage(Some(&hit));
            return true;
        }
        view.setImage(sf_symbol(fallback, 18., false).as_deref());
        let loader = &v.icon_loader;
        let mut pending = loader.pending.borrow_mut();
        if let Some(request) = pending.get_mut(&key) {
            request
                .views
                .retain(|old| old.load().is_some_and(|v| v.tag() == request.token));
            view.setTag(request.token);
            request.views.push(objc2::rc::Weak::new(view));
            return true;
        }
        if pending.len() >= MAX_PENDING_ICONS || v.terminating.get() || v.quit_pending.get() {
            return false;
        }
        let token = loader.next.get().wrapping_add(1).max(1);
        loader.next.set(token);
        view.setTag(token);
        pending.insert(
            key.clone(),
            PendingIcon {
                token,
                views: vec![objc2::rc::Weak::new(view)],
            },
        );
        // Only one lookup is in flight. Drop off-screen/rebound requests before
        // starting more I/O, even if the user scrolls faster than icon services.
        if pending.len() == 1 {
            drop(pending);
            self.fetch_icon(key, token);
        }
        true
    }

    fn fetch_icon(&self, key: String, token: isize) {
        self.ivars().icon_loader.queue.exec_async(move || {
            let bitmap = objc2::rc::autoreleasepool(|_| {
                let raw = if let Some(name) = key.strip_prefix("social:") {
                    social_app_icon(name)?
                } else {
                    NSWorkspace::sharedWorkspace().iconForFile(&ns(key.strip_prefix("app:")?))
                };
                let flat = crate::ui::widgets::rasterize_icon_bitmap(&raw, 32., 2.)?;
                Some(flat.TIFFRepresentation()?.to_vec())
            });
            later(0, move |ctrl| {
                let v = ctrl.ivars();
                let mut pending = v.icon_loader.pending.borrow_mut();
                if pending.get(&key).is_none_or(|r| r.token != token) {
                    return;
                }
                let request = pending.remove(&key).unwrap();
                if v.terminating.get() || v.quit_pending.get() {
                    pending.clear();
                    return;
                }
                pending.retain(|_, req| {
                    req.views.retain(|old| {
                        old.load()
                            .is_some_and(|v| v.tag() == req.token && v.window().is_some())
                    });
                    !req.views.is_empty()
                });
                if let Some((key, next)) = pending.iter().min_by_key(|(_, r)| r.token) {
                    ctrl.fetch_icon(key.clone(), next.token);
                }
                drop(pending);
                let Some(bytes) = bitmap else { return };
                let views: Vec<_> = request
                    .views
                    .iter()
                    .filter_map(|v| v.load())
                    .filter(|v| v.tag() == token && v.window().is_some())
                    .collect();
                if views.is_empty() {
                    return;
                }
                let data = objc2_foundation::NSData::with_bytes(&bytes);
                let Some(img) = NSImage::initWithData(NSImage::alloc(), &data) else {
                    return;
                };
                img.setSize(CGSize::new(32., 32.));
                for view in views {
                    view.setImage(Some(&img));
                }
                v.icon_cache
                    .borrow_mut()
                    .insert(&key, ICON_PX, img, ICON_COST);
            });
        });
    }

    pub(in crate::ui::app) fn detach_list(&self) {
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
        let frame = rect(0., 33., size.width, (size.height - 33.).max(40.));
        let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(mtm), frame);
        scroll.setDrawsBackground(false);
        scroll.setHasHorizontalScroller(false);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setVerticalLineScroll(ROW_HEIGHT);
        host.addSubview(&scroll);
        let height = ROW_HEIGHT * indices.len() as f64 + DOC_BOTTOM_PAD;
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
        let limit = (ROW_HEIGHT * list.indices.len() as f64 + DOC_BOTTOM_PAD - height).max(0.);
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
                    0.,
                    pos as f64 * ROW_HEIGHT + 1.,
                    width.max(1.),
                    ROW_HEIGHT - 2.,
                ),
                selected,
                10.0,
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
        row_view: &TidoInteractiveRow,
        s: &State,
        data: &ScrollList,
        pos: usize,
    ) -> Option<Retained<NSButton>> {
        let list: &NSView = row_view;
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
        let x = if row.selectable() {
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
                let view = NSImageView::initWithFrame(
                    NSImageView::alloc(self.mtm()),
                    rect(40., center - 16., 32., 32.),
                );
                self.load_app_icon(&view, &row.path.to_string_lossy());
                list.addSubview(&view);
                80.
            } else if s.mode == Mode::Smart {
                let cat = SmartCategory::classify(row);
                let (cr, cg, cb, ca) = cat.color_rgba();
                let dot_col = NSColor::colorWithSRGBRed_green_blue_alpha(cr, cg, cb, ca);
                add_color_dot(list, rect(41., center - 4., 8., 8.), 4.0, &dot_col);
                58.
            } else if matches!(
                row.kind,
                Kind::Cache
                    | Kind::Log
                    | Kind::Installer
                    | Kind::Build
                    | Kind::Package
                    | Kind::Orphan
            ) {
                let (sym, tint) = match row.kind {
                    Kind::Build => ("hammer", NSColor::systemTealColor()),
                    Kind::Package => ("shippingbox", NSColor::systemBlueColor()),
                    _ => ("archivebox", NSColor::secondaryLabelColor()),
                };
                make_glass_icon_well(
                    list,
                    rect(40., center - 13., 26., 26.),
                    sym,
                    12.0,
                    false,
                    &tint,
                );
                74.
            } else {
                44.
            }
        } else if row.can_recheck_build() && !s.review {
            let button = self.icon(
                list,
                "lock.open",
                l.t("复查并解锁此目录…", "Recheck and unlock this folder…"),
                rect(9., center - 14., 28., 28.),
                tag + ROW_RECHECK_BUILD,
            );
            button.setEnabled(!data.busy);
            44.
        } else if row.kind == Kind::Social {
            let view = NSImageView::initWithFrame(
                NSImageView::alloc(self.mtm()),
                rect(12., center - 16., 32., 32.),
            );
            self.load_icon(
                &view,
                format!("social:{}", row.id),
                "bubble.left.and.bubble.right",
            );
            list.addSubview(&view);
            54.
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
        let active_build = row.active_build && row.selectable();
        let needs_review_pill = s.mode == Mode::Smart
            && row.hold.is_none()
            && row.safety_tier() == SafetyTier::ReviewRequired;
        let detail_base_x = x;

        let inline_badge: Option<(&str, ModuleTone, Retained<NSColor>, Option<&str>)> = if row.kind
            == Kind::Original
        {
            Some((
                l.t("保留", "Keep"),
                ModuleTone::SuccessPill,
                NSColor::systemGreenColor(),
                None,
            ))
        } else if row.temporary_unlock() {
            Some((
                l.t("临时解锁", "Unlocked once"),
                ModuleTone::Alert,
                NSColor::systemOrangeColor(),
                Some(l.t(
                    "未能完整核对启动项，仅限本次移至废纸篓",
                    "LaunchAgent check incomplete. Trash only for this cleanup.",
                )),
            ))
        } else if row.can_recheck_build() {
            Some((
                l.t("点锁复查", "Click lock to recheck"),
                ModuleTone::AccentPill,
                NSColor::controlAccentColor(),
                None,
            ))
        } else if active_build {
            Some((
                    l.t("活跃", "Active"),
                    ModuleTone::Alert,
                    NSColor::systemOrangeColor(),
                    Some(l.t(
                        "构建目录或其中的文件在近 7 天内有修改，全选会跳过，请单独核对勾选",
                        "Build folder or files changed within 7 days. Select individually after review.",
                    )),
                ))
        } else if recent_installer {
            Some((
                l.t("近期", "Recent"),
                ModuleTone::Alert,
                NSColor::systemOrangeColor(),
                Some(l.t(
                    "近 7 天内下载或修改的安装包，请确认已完成安装",
                    "Downloaded or modified within 7 days; confirm installation before removing",
                )),
            ))
        } else if needs_review_pill {
            Some((
                l.t("需核对", "Review"),
                ModuleTone::Alert,
                NSColor::systemOrangeColor(),
                Some(l.t(
                    "清理前请人工核对该路径内容",
                    "Review contents before moving to Trash",
                )),
            ))
        } else if summary {
            let is_baseline = row.note.is_empty();
            Some((
                if is_baseline {
                    l.t("基线", "Baseline")
                } else {
                    l.t("对比", "Compare")
                },
                if is_baseline {
                    ModuleTone::SoftPill
                } else {
                    ModuleTone::AccentPill
                },
                if is_baseline {
                    NSColor::secondaryLabelColor()
                } else {
                    NSColor::controlAccentColor()
                },
                None,
            ))
        } else {
            None
        };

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
        } else if s.mode == Mode::Smart && !s.review {
            smart_row_title_and_subtitle(row, &s.scope.home, l)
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
            } else if row.kind == Kind::App
                && let Some((univ_bytes, mas_protected)) = thin::parse_universal_note(&row.note)
                && univ_bytes > 0
            {
                let badge = thin::universal_badge_text(univ_bytes, mas_protected, l == Lang::Zh);
                format!("{badge}  ·  {}", row.path.display())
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

        let size_w = 132.;
        let tx = if row.kind == Kind::Folder {
            w - 36. - size_w
        } else {
            w - 14. - size_w
        };
        let show_slim_btn = cfg!(target_arch = "aarch64")
            && row.kind == Kind::App
            && row.selectable()
            && !s.review
            && matches!(thin::parse_universal_note(&row.note), Some((b, false)) if b > 0);
        let text_right = if show_slim_btn { tx - 66. } else { tx - 16. };
        let space_dir = s.mode == Mode::Space && !s.space_large;
        let has_meter = space_dir || s.mode == Mode::Social;
        let title_y = if has_meter {
            center - 20.
        } else {
            center - 17.5
        };
        let detail_y = if has_meter { center - 1. } else { center + 2. };

        // Title + optional inline status badge directly after the title text
        let max_title_w = (text_right - x).max(60.);
        if let Some((badge_txt, badge_tone, badge_fg, badge_tip)) = inline_badge {
            let (pill, pw) = make_glass_pill(
                badge_txt,
                badge_tone,
                &badge_fg,
                CGPoint::new(0., 0.),
                self.mtm(),
            );
            if let Some(tip) = badge_tip {
                pill.setToolTip(Some(&ns(tip)));
            }
            let avail_title = (max_title_w - pw - 8.).max(50.);
            let title_lbl = make_label(&name, 13.0, true, false, self.mtm());
            title_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
            title_lbl.sizeToFit();
            let actual_tw = title_lbl.frame().size.width.ceil().min(avail_title);
            title_lbl.setFrame(rect(x, title_y, actual_tw + 2., 18.));
            title_lbl.setToolTip(Some(&ns(&name)));
            list.addSubview(&title_lbl);
            pill.setFrame(rect((x + actual_tw + 8.).round(), title_y - 1., pw, 19.));
            list.addSubview(&pill);
        } else {
            text(
                list,
                &name,
                rect(x, title_y, max_title_w, 18.),
                13.0,
                true,
                false,
            );
        }

        let show_date = by_time && !summary;
        let show_space_delta = space_dir && !show_date && row.delta.unsigned_abs() >= 1_000_000;
        if show_date {
            let date = now_date(row.modified);
            digit_text(
                list,
                &date,
                rect(tx, center + 2., size_w, 16.),
                11.5,
                false,
                true,
            )
            .setAlignment(NSTextAlignment::Right);
        } else if show_space_delta {
            let delta_txt = format!(
                "{}{}",
                if row.delta < 0 { "−" } else { "+" },
                size(row.delta.unsigned_abs())
            );
            let delta_lbl = digit_text(
                list,
                &delta_txt,
                rect(tx, center + 2., size_w, 15.),
                11.0,
                false,
                true,
            );
            delta_lbl.setAlignment(NSTextAlignment::Right);
            delta_lbl.setTextColor(Some(&*if row.delta > 0 {
                NSColor::systemOrangeColor()
            } else {
                NSColor::systemGreenColor()
            }));
        }
        text(
            list,
            &detail,
            rect(
                detail_base_x,
                detail_y,
                (text_right - detail_base_x).max(60.),
                16.,
            ),
            11.5,
            false,
            true,
        );
        if show_slim_btn {
            let slim_btn = self.action_toned(
                list,
                l.t("瘦身", "Slim"),
                rect(tx - 60., center - 12., 52., 24.),
                tag + ROW_SLIM_APP,
                CapsuleTone::SoftAccent,
            );
            slim_btn.set_enabled(!data.busy);
            slim_btn.setToolTip(Some(&ns(l.t(
                "在副本上移除 Intel x86_64 切片并验证原签名，原应用移至废纸篓",
                "Remove Intel x86_64 slice on a staged clone and verify signature; original goes to Trash",
            ))));
        }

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
        } else if has_meter {
            format!(
                "{:.1}%   {}",
                100. * row.bytes as f64 / total,
                size(row.bytes)
            )
        } else {
            size(row.bytes)
        };
        let amount_y = if show_date || show_space_delta {
            center - 18.
        } else {
            center - 9.5
        };
        let amount = digit_text(
            list,
            &value,
            rect(tx, amount_y, size_w, 18.),
            13.0,
            true,
            false,
        );
        amount.setAlignment(NSTextAlignment::Right);
        if row.kind == Kind::Change && row.delta != 0 {
            amount.setTextColor(Some(&*if row.delta > 0 {
                NSColor::systemOrangeColor()
            } else {
                NSColor::systemGreenColor()
            }))
        }

        if has_meter {
            meter(
                list,
                rect(
                    detail_base_x,
                    center + 18.,
                    (tx - detail_base_x - 12.).max(60.),
                    3.5,
                ),
                row.bytes as f64 / total,
            )
        }

        if row.kind == Kind::Folder {
            if !data.busy {
                self.hit(
                    list,
                    rect(detail_base_x, y, (tx - detail_base_x).max(40.), step),
                    tag + ROW_ENTER,
                    l.t("打开目录", "Explore folder"),
                );
            }
            let chevron = self.icon_chevron(
                list,
                l.t("进入目录", "Explore"),
                rect(w - 30., center - 13., 22., 26.),
                tag + ROW_ENTER,
            );
            chevron.setEnabled(!data.busy);
        }

        // Hover-only floating row actions pill (keeps list rows calm & spotless at rest)
        let two_action_mode = s.mode == Mode::Social || s.review;
        let has_third_action = (row.kind == Kind::App && row.selectable() && !s.review)
            || (row.kind == Kind::Copy && !s.review)
            || (row.selectable() && !s.review)
            || row.kind == Kind::Change;
        let n_acts = if has_third_action && !two_action_mode {
            3
        } else {
            2
        };
        let act_w = n_acts as f64 * 28. + 8.;
        let act_x = if show_slim_btn {
            tx - 68. - act_w
        } else {
            tx - 8. - act_w
        };
        let hover_container =
            FloatingPillView::new(rect(act_x, center - 14., act_w, 28.), 14., self.mtm());
        let hs = hover_container.surface();

        if row.kind == Kind::Change {
            let inspect = self.icon(
                &hs,
                "chart.pie",
                l.t("在空间分析中下钻排查", "Inspect folder in Disk Usage"),
                rect(4., 1., 28., 26.),
                tag + ROW_INSPECT_SPACE,
            );
            inspect.setEnabled(!data.busy);
            self.icon(
                &hs,
                "folder",
                l.t("在访达中显示", "Show in Finder"),
                rect(32., 1., 28., 26.),
                tag + ROW_REVEAL,
            );
            let recheck = self.icon(
                &hs,
                "arrow.clockwise",
                if summary {
                    l.t("跳转原模块重扫此范围", "Rescan this scope in source module")
                } else {
                    l.t("跳转原模块重扫并处理", "Jump to source module to rescan")
                },
                rect(60., 1., 28., 26.),
                tag + ROW_RECHECK_SOURCE,
            );
            recheck.setEnabled(!data.busy);
        } else {
            self.icon(
                &hs,
                "info.circle",
                l.t("路径与影响", "Path and impact"),
                rect(4., 1., 28., 26.),
                tag + ROW_INFO,
            );
            self.icon(
                &hs,
                "folder",
                l.t("在访达中显示", "Show in Finder"),
                rect(32., 1., 28., 26.),
                tag + ROW_REVEAL,
            );
            if n_acts == 3 {
                if row.kind == Kind::App && row.selectable() && !s.review {
                    let btn = self.icon(
                        &hs,
                        "checklist",
                        l.t("核对应用与全部关联数据", "Review app and all related data"),
                        rect(60., 1., 28., 26.),
                        tag + ROW_APP_BUNDLE,
                    );
                    btn.setEnabled(!data.busy);
                } else if row.kind == Kind::Copy && !s.review {
                    let btn = self.icon(
                        &hs,
                        "pin",
                        l.t("保留此文件", "Keep this file"),
                        rect(60., 1., 28., 26.),
                        tag + ROW_KEEP_COPY,
                    );
                    btn.setEnabled(!data.busy);
                } else if row.selectable() && !s.review {
                    let btn = self.icon(
                        &hs,
                        "shield",
                        l.t("保护此路径并重新扫描", "Protect path and rescan"),
                        rect(60., 1., 28., 26.),
                        tag + ROW_PROTECT,
                    );
                    btn.setEnabled(!data.busy);
                }
            }
        }
        list.addSubview(&hover_container);
        row_view.set_hover_accessory(&hover_container);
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
        assert_eq!(visible_range(0., 360., 100_000), 0..10);
        assert_eq!(visible_range(540.5, 360., 100_000), 7..20);
        assert_eq!(
            visible_range(5_400_000. - 360., 360., 100_000),
            99_990..100_000
        );
    }
}
