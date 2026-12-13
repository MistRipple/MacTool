use super::*;

const INSET: f64 = 22.;
const ICON: f64 = 58.;
const TEXT_X: f64 = INSET + ICON + 18.;
const PRIMARY_WIDTH: f64 = 136.;
const SECONDARY_WIDTH: f64 = 92.;
const GAP: f64 = 10.;

fn centered(x: f64, width: f64, height: f64) -> CGRect {
    rect(x, (HERO_HEIGHT - height) / 2., width, height)
}

// Geometry depends only on the window, including the space for Cancel during a scan.
struct HeroLayout {
    frame: CGRect,
    primary: CGRect,
    secondary: CGRect,
    text_width: f64,
}
impl HeroLayout {
    fn new(body_width: f64) -> Self {
        let width = body_width - 56.;
        let primary_x = width - INSET - PRIMARY_WIDTH;
        let secondary_x = primary_x - GAP - SECONDARY_WIDTH;
        Self {
            frame: rect(28., HERO_TOP, width, HERO_HEIGHT),
            primary: centered(primary_x, PRIMARY_WIDTH, 34.),
            secondary: centered(secondary_x, SECONDARY_WIDTH, 32.),
            text_width: secondary_x - 18. - TEXT_X,
        }
    }
}

fn item_unit(n: usize, l: Lang) -> &'static str {
    l.t("项", if n == 1 { "item" } else { "items" })
}

fn eyebrow(s: &State, l: Lang) -> &'static str {
    if s.mode == Mode::Settings {
        return l.t("MistRipple 原生套件", "MistRipple Native Suite");
    }
    if s.review {
        return l.t("移至废纸篓前确认", "Review Before Trash");
    }
    if s.report.is_some() {
        return match s.mode {
            Mode::Space | Mode::Social | Mode::Changes => l.t("只读分析结果", "Read-Only Summary"),
            _ => l.t("本机扫描结果", "Local Scan Summary"),
        };
    }
    match s.mode {
        Mode::Space | Mode::Social | Mode::Changes => {
            l.t("只读分析 · 不修改文件", "Read-Only Analysis")
        }
        _ => l.t("零预选 · 手动确认", "Zero Preselection"),
    }
}

fn summary(s: &State, l: Lang) -> (String, String) {
    if s.mode == Mode::Settings {
        return (
            concat!("Tido  v", env!("CARGO_PKG_VERSION")).into(),
            l.t(
                "纯 Rust + AppKit 原生磁盘分析与清理工具 · 零后台常驻",
                "Pure-Rust native macOS disk analysis & cleanup · Zero daemon",
            )
            .into(),
        );
    }
    if let Some(report) = &s.report {
        if s.mode == Mode::Changes {
            let n = report.rows.iter().filter(|r| r.id == "summary").count();
            return (
                format!(
                    "{n} {}",
                    l.t("组快照记录", if n == 1 { "snapshot" } else { "snapshots" })
                ),
                l.t(
                    "仅在本机保存目录大小与时间基线",
                    "Local scope snapshots on this Mac",
                )
                .into(),
            );
        }
        if s.review {
            let bytes = s.selected.iter().map(|&i| report.rows[i].bytes).sum();
            return (
                format!(
                    "{}  {}",
                    size(bytes),
                    l.t("待移至废纸篓", "ready for Trash")
                ),
                format!(
                    "{} {}  ·  {}",
                    s.selected.len(),
                    item_unit(s.selected.len(), l),
                    l.t(
                        "核对路径与影响后由你手动确认",
                        "Verify paths and impact before confirming"
                    )
                ),
            );
        }
        let unit = match s.mode {
            Mode::Duplicates => l.t("可释放重复副本", "in duplicate copies"),
            Mode::Space | Mode::Social => l.t("已统计占用", "on disk"),
            _ => l.t("发现待核对", "found to review"),
        };
        return (
            format!("{}  {unit}", size(report.total())),
            format!(
                "{} {}  ·  {} {}",
                fmt_count(report.rows.len() as u64),
                item_unit(report.rows.len(), l),
                fmt_count(report.visited),
                l.t("已检查", "checked")
            ),
        );
    }
    let (title, detail) = match s.mode {
        Mode::Smart => (
            l.t("检查可整理的空间", "Find space to reclaim"),
            l.t(
                "扫描第三方应用缓存、过期日志与下载安装包，默认不选中任何项目",
                "Local scan of caches, old logs and installers · Nothing preselected",
            ),
        ),
        Mode::Space | Mode::Large | Mode::Dev | Mode::Duplicates => {
            let root = &s.scope.root;
            let folder = if root == &s.scope.home {
                l.t("个人文件夹 (Home)", "Home Folder").to_owned()
            } else {
                root.file_name()
                    .unwrap_or(root.as_os_str())
                    .to_string_lossy()
                    .into_owned()
            };
            let subtitle = match s.mode {
                Mode::Space => l
                    .t(
                        "一次扫描建立目录树，随时在矩形树图与列表间切换下钻",
                        "Scan once, then explore folders in Treemap or List view",
                    )
                    .into(),
                Mode::Large => format!(
                    "{} {} · {}",
                    l.t("当前筛选门槛 ≥", "Threshold ≥"),
                    size(s.scope.minimum),
                    l.t("可点击顶部标签一键切换", "Switch threshold above anytime")
                ),
                Mode::Dev => l
                    .t(
                        "检查所选目录的构建产物和本机开发缓存，疑似源码仅供查看",
                        "Scan this folder’s builds and local caches. Suspected source is locked.",
                    )
                    .into(),
                _ => l
                    .t(
                        "哈希 + 逐字节复核，每组重复文件至少锁定保留一份原件",
                        "Byte-verified duplicates · One copy stays locked per group",
                    )
                    .into(),
            };
            return (folder, subtitle);
        }
        Mode::Apps => (
            l.t("已安装的应用与关联数据", "Installed apps & related data"),
            l.t(
                "分别展示应用本体与用户资源库关联文件，系统应用自动受保护",
                "Review app bundles and matched Library files separately; system apps protected",
            ),
        ),
        Mode::Orphans => (
            l.t("检查疑似应用残留", "Inspect possible leftovers"),
            l.t(
                "检索资源库中未匹配到已安装应用的标识符，清理前请人工复核",
                "Find Library data with no matching installed app; verify before removing",
            ),
        ),
        Mode::Social => (
            l.t("本地聊天软件占用", "Local chat storage"),
            l.t(
                "仅按目录统计本地文件体积，绝不读取或修改任何聊天内容",
                "Measure folder sizes strictly read-only without reading message contents",
            ),
        ),
        Mode::Changes => (
            l.t("对比储存空间变化", "Compare disk usage changes"),
            l.t(
                "读取本机最近两次完整扫描快照",
                "Reading recent complete local snapshots",
            ),
        ),
        Mode::Settings => unreachable!(),
    };
    (title.into(), detail.into())
}

impl Controller {
    pub(super) fn hero(&self, body: &NSView, s: &State, l: Lang) {
        let v = self.ivars();
        v.controls.take();
        v.update_slot.take();
        let mtm = self.mtm();
        let layout = HeroLayout::new(body.bounds().size.width);
        let hero = MistHeroView::new(layout.frame, mtm);
        body.addSubview(&hero);
        let settings = s.mode == Mode::Settings;
        if settings || s.mode == Mode::Smart {
            picture(
                &hero,
                NSApplication::sharedApplication(mtm).applicationIconImage(),
                centered(INSET - 6., ICON + 12., ICON + 12.),
                None,
            );
        } else {
            let tile = panel(
                &hero,
                centered(INSET, ICON, ICON),
                SurfaceStyle::HeroIconPedestal,
            );
            symbol_in(
                &tile,
                s.mode.symbol(),
                tile.bounds(),
                24.,
                true,
                &NSColor::controlAccentColor(),
            );
        }

        // Subtle MistHub-style frosted eyebrow pill above headline
        let badge_txt = eyebrow(s, l);
        let badge_color = if is_dark_appearance(&hero) {
            NSColor::colorWithSRGBRed_green_blue_alpha(0.56, 0.80, 1.0, 1.0)
        } else {
            NSColor::controlAccentColor()
        };
        let (badge, _) = make_pill(
            badge_txt,
            SurfaceStyle::HeroEyebrowPill,
            &badge_color,
            CGPoint::new(TEXT_X, 15.),
            mtm,
        );
        hero.addSubview(&badge);

        let (lead, sub) = summary(s, l);
        let lead_lbl = make_mono_digit_label(&lead, 20., true, false, mtm);
        lead_lbl.setFrame(rect(TEXT_X, 40., layout.text_width, 28.));
        lead_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
        lead_lbl.setToolTip(Some(&ns(&lead)));
        hero.addSubview(&lead_lbl);

        let status = make_mono_digit_label(&sub, 13., false, true, mtm);
        status.setFrame(rect(TEXT_X, 71., layout.text_width.round(), 19.));
        status.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        status.setToolTip(Some(&ns(&sub)));
        hero.addSubview(&status);

        let label = match s.mode {
            Mode::Settings => l.t("检查更新", "Check Updates"),
            Mode::Changes => l.t("刷新对比", "Refresh"),
            _ if s.report.is_some() => l.t("重新扫描", "Scan Again"),
            _ => l.t("开始扫描", "Scan Now"),
        };
        if settings {
            let feedback = if updater_ui::busy() {
                InlineFeedbackState::Loading
            } else {
                InlineFeedbackState::Idle
            };
            let slot = InlineFeedbackSlot::new_capsule(
                label,
                layout.primary,
                CapsuleTone::PrimaryAccent,
                13.,
                67,
                true,
                &feedback,
                self,
                sel!(tidoClick:),
                mtm,
            );
            hero.addSubview(&slot);
            let rel_btn = MistCapsuleButton::new(
                l.t("发布页面", "Releases"),
                layout.secondary,
                CapsuleTone::HeroGlass,
                12.,
                68,
                self,
                sel!(tidoClick:),
                mtm,
            );
            hero.addSubview(&rel_btn);
            v.update_slot.replace(Some(slot));
            return;
        }

        let scan_btn = MistCapsuleButton::new(
            label,
            layout.primary,
            CapsuleTone::PrimaryAccent,
            13.,
            20,
            self,
            sel!(tidoClick:),
            mtm,
        );
        hero.addSubview(&scan_btn);

        // Anchor Cancel flush to the far right (same right edge as Scan Now) with spinner tucked cleanly to its left.
        let cancel_frame = centered(
            layout.frame.size.width - INSET - SECONDARY_WIDTH,
            SECONDARY_WIDTH,
            34.,
        );
        let cancel = MistCapsuleButton::new(
            l.t("取消", "Cancel"),
            cancel_frame,
            CapsuleTone::HeroGlass,
            12.5,
            21,
            self,
            sel!(tidoClick:),
            mtm,
        );
        cancel.setHidden(true);
        hero.addSubview(&cancel);

        let spinner = make_native_spinner(
            centered(cancel_frame.origin.x - 14. - 16., 16., 16.),
            NSControlSize::Small,
            false,
            mtm,
        );
        hero.addSubview(&spinner);

        let bar = NSProgressIndicator::initWithFrame(
            NSProgressIndicator::alloc(mtm),
            rect(TEXT_X, 95., layout.text_width.min(400.), 5.),
        );
        bar.setStyle(NSProgressIndicatorStyle::Bar);
        bar.setIndeterminate(false);
        bar.setMinValue(0.);
        bar.setMaxValue(100.);
        bar.setHidden(true);
        hero.addSubview(&bar);
        v.controls.replace(Some(Controls {
            scan_btn,
            spinner,
            status,
            bar,
            cancel,
        }));
        if let Some(job) = v.jobs.borrow().0.get(&s.mode) {
            self.show_progress(job)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn counts_follow_the_active_language() {
        assert_eq!(item_unit(1, Lang::En), "item");
        assert_eq!(item_unit(0, Lang::En), "items");
        assert_eq!(item_unit(12, Lang::En), "items");
        assert_eq!(item_unit(1, Lang::Zh), "项");
    }

    #[test]
    fn hero_columns_align_and_fit_the_smallest_window() {
        for width in [940. - SIDE, 1024. - SIDE, 2560. - SIDE] {
            let layout = HeroLayout::new(width);
            assert_eq!(layout.frame.size.height, 112.);
            assert!(layout.text_width >= 280.);
            assert!(TEXT_X + layout.text_width < layout.secondary.origin.x);
            assert_eq!(
                layout.primary.origin.x + layout.primary.size.width + INSET,
                layout.frame.size.width
            );
            for frame in [
                centered(INSET, ICON, ICON),
                layout.primary,
                layout.secondary,
            ] {
                assert_eq!(frame.origin.y + frame.size.height / 2., HERO_HEIGHT / 2.);
            }
        }
    }
}
