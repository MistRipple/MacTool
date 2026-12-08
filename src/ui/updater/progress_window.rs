use std::cell::{Cell, RefCell};
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DeclaredClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send};
use objc2_app_kit::{
    NSAnimatablePropertyContainer, NSAnimationContext, NSApplication, NSBackingStoreType,
    NSBezelStyle, NSButton, NSColor, NSControlSize, NSFont, NSImage, NSImageScaling,
    NSImageSymbolConfiguration, NSImageView, NSProgressIndicator, NSProgressIndicatorStyle,
    NSScreen, NSTextAlignment, NSTextField, NSVisualEffectBlendingMode, NSVisualEffectMaterial,
    NSVisualEffectState, NSVisualEffectView, NSWindow, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSObject, NSObjectProtocol, NSString, NSURLSession, NSURLSessionDataTask};

use crate::core::formats::format_file_size;
use crate::core::i18n::{Lang, current_lang};
use crate::ui::prefs_store::is_dark_appearance;

use super::{
    UPDATE_DOWNLOADING, UPDATE_IN_PROGRESS, close_progress_window, terminate_if_no_visible_windows,
};

pub(super) struct ProgressControllerIvars {
    window: Retained<NSWindow>,
    vfx: Retained<NSVisualEffectView>,
    spinner: Retained<NSProgressIndicator>,
    status_badge: Retained<NSImageView>,
    title_label: Retained<NSTextField>,
    stage_label: Retained<NSTextField>,
    detail_label: Retained<NSTextField>,
    progress_bar: Retained<NSProgressIndicator>,
    action_button: Retained<NSButton>,
    active_session: RefCell<Option<Retained<NSURLSession>>>,
    manifest_task: RefCell<Option<Retained<NSURLSessionDataTask>>>,
    cancelled: Arc<AtomicBool>,
    is_green_stage: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ProgressControllerIvars]
    pub(super) struct VeloUpdateProgressController;

    unsafe impl NSObjectProtocol for VeloUpdateProgressController {}

    impl VeloUpdateProgressController {
        #[unsafe(method(veloActionButton:))]
        fn act_action_button(&self, _sender: Option<&AnyObject>) {
            self.ivars().cancelled.store(true, Ordering::SeqCst);
            if let Some(task) = self.ivars().manifest_task.borrow_mut().take() {
                task.cancel();
            }
            if let Some(session) = self.ivars().active_session.borrow_mut().take() {
                session.invalidateAndCancel();
            }
            close_progress_window(true);
            UPDATE_DOWNLOADING.store(false, Ordering::SeqCst);
            UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
            if let Some(mtm) = MainThreadMarker::new() {
                terminate_if_no_visible_windows(mtm);
            }
        }
    }
);

impl VeloUpdateProgressController {
    pub(super) fn new_checking(current_version: &str, mtm: MainThreadMarker) -> Retained<Self> {
        let lang = current_lang();
        let detail = match lang {
            Lang::Zh => format!("当前版本 v{current_version}  ·  正在连接 GitHub Releases…"),
            Lang::En => format!("Current v{current_version}  ·  Connecting to GitHub Releases…"),
        };
        Self::build(
            lang.pick("检查更新", "Check for Updates"),
            lang.pick("正在检查更新…", "Checking for Updates…"),
            "",
            &detail,
            false,
            mtm,
        )
    }

    pub(super) fn new_downloading(
        version: &str,
        total_bytes: u64,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let lang = current_lang();
        let detail = if total_bytes > 0 {
            match lang {
                Lang::Zh => format!("正在连接下载服务器…（共 {}）", format_file_size(total_bytes)),
                Lang::En => format!("Connecting… ({} total)", format_file_size(total_bytes)),
            }
        } else {
            lang.pick("正在连接下载服务器…", "Connecting to download server…")
                .to_string()
        };
        let heading = match lang {
            Lang::Zh => format!("正在下载 Velo v{version}…"),
            Lang::En => format!("Downloading Velo v{version}…"),
        };
        Self::build(
            lang.pick("正在更新 Velo", "Updating Velo"),
            &heading,
            lang.pick(
                "● 下载更新   ›   校验签名   ›   重启安装",
                "● Download   ›   Verify   ›   Relaunch",
            ),
            &detail,
            true,
            mtm,
        )
    }

    fn build(
        window_title: &str,
        heading: &str,
        stage_text: &str,
        detail_text: &str,
        show_stage: bool,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let lang = current_lang();
        let win_w = 448.0;
        let win_h = 172.0;
        let rect = if let Some(screen) = NSScreen::mainScreen(mtm) {
            let vf = screen.visibleFrame();
            CGRect::new(
                CGPoint::new(
                    vf.origin.x + (vf.size.width - win_w) * 0.5,
                    vf.origin.y + (vf.size.height - win_h) * 0.56,
                ),
                CGSize::new(win_w, win_h),
            )
        } else {
            CGRect::new(CGPoint::new(300.0, 300.0), CGSize::new(win_w, win_h))
        };

        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                rect,
                NSWindowStyleMask::Titled,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        window.setTitle(&NSString::from_str(window_title));
        unsafe { window.setReleasedWhenClosed(false) };

        let content = window
            .contentView()
            .expect("progress window must have contentView");

        // Inherits process-wide Auto / Light / Dark appearance automatically!
        let vfx = NSVisualEffectView::initWithFrame(
            NSVisualEffectView::alloc(mtm),
            CGRect::new(CGPoint::ZERO, CGSize::new(win_w, win_h)),
        );
        vfx.setMaterial(NSVisualEffectMaterial::HUDWindow);
        vfx.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        vfx.setState(NSVisualEffectState::Active);
        content.addSubview(&vfx);

        if let Some(icon_img) = NSApplication::sharedApplication(mtm).applicationIconImage() {
            let icon_view = NSImageView::imageViewWithImage(&icon_img, mtm);
            icon_view.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            icon_view.setFrame(CGRect::new(
                CGPoint::new(22.0, 84.0),
                CGSize::new(56.0, 56.0),
            ));
            vfx.addSubview(&icon_view);
        }

        let spinner = NSProgressIndicator::initWithFrame(
            NSProgressIndicator::alloc(mtm),
            CGRect::new(CGPoint::new(94.0, 124.0), CGSize::new(16.0, 16.0)),
        );
        spinner.setStyle(NSProgressIndicatorStyle::Spinning);
        spinner.setControlSize(NSControlSize::Small);
        spinner.setDisplayedWhenStopped(false);
        unsafe {
            spinner.setUsesThreadedAnimation(true);
            spinner.startAnimation(None);
        }
        vfx.addSubview(&spinner);

        let status_badge = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            CGRect::new(CGPoint::new(93.0, 123.0), CGSize::new(18.0, 18.0)),
        );
        status_badge.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        status_badge.setHidden(true);
        vfx.addSubview(&status_badge);

        let title_label = NSTextField::labelWithString(&NSString::from_str(heading), mtm);
        let title_font = NSFont::systemFontOfSize_weight(14.0, unsafe {
            objc2_app_kit::NSFontWeightSemibold
        });
        title_label.setFont(Some(&title_font));
        title_label.setAlignment(NSTextAlignment::Left);
        title_label.setFrame(CGRect::new(
            CGPoint::new(117.0, 121.0),
            CGSize::new(307.0, 22.0),
        ));
        vfx.addSubview(&title_label);

        let stage_label = NSTextField::labelWithString(&NSString::from_str(stage_text), mtm);
        let stage_font = NSFont::systemFontOfSize_weight(11.0, unsafe {
            objc2_app_kit::NSFontWeightMedium
        });
        stage_label.setFont(Some(&stage_font));
        stage_label.setAlignment(NSTextAlignment::Left);
        stage_label.setFrame(CGRect::new(
            CGPoint::new(94.0, 99.0),
            CGSize::new(330.0, 16.0),
        ));
        stage_label.setHidden(!show_stage);
        vfx.addSubview(&stage_label);

        let progress_bar = NSProgressIndicator::initWithFrame(
            NSProgressIndicator::alloc(mtm),
            CGRect::new(CGPoint::new(94.0, 74.0), CGSize::new(330.0, 18.0)),
        );
        progress_bar.setStyle(NSProgressIndicatorStyle::Bar);
        progress_bar.setMinValue(0.0);
        progress_bar.setMaxValue(100.0);
        progress_bar.setIndeterminate(true);
        unsafe {
            progress_bar.setUsesThreadedAnimation(true);
            progress_bar.startAnimation(None);
        }
        vfx.addSubview(&progress_bar);

        let detail_label = NSTextField::labelWithString(&NSString::from_str(detail_text), mtm);
        let detail_font = NSFont::monospacedDigitSystemFontOfSize_weight(11.5, unsafe {
            objc2_app_kit::NSFontWeightRegular
        });
        detail_label.setFont(Some(&detail_font));
        detail_label.setAlignment(NSTextAlignment::Left);
        detail_label.setFrame(CGRect::new(
            CGPoint::new(94.0, 48.0),
            CGSize::new(330.0, 18.0),
        ));
        vfx.addSubview(&detail_label);

        let action_button = unsafe {
            let title = NSString::from_str(lang.pick("取消", "Cancel"));
            let btn = NSButton::buttonWithTitle_target_action(&title, None, None, mtm);
            btn.setBezelStyle(NSBezelStyle::Push);
            btn.setControlSize(NSControlSize::Regular);
            btn.setFrame(CGRect::new(
                CGPoint::new(342.0, 14.0),
                CGSize::new(82.0, 28.0),
            ));
            btn
        };
        vfx.addSubview(&action_button);

        window.setAlphaValue(0.0);

        let this = mtm.alloc::<Self>().set_ivars(ProgressControllerIvars {
            window,
            vfx,
            spinner,
            status_badge,
            title_label,
            stage_label,
            detail_label,
            progress_bar,
            action_button,
            active_session: RefCell::new(None),
            manifest_task: RefCell::new(None),
            cancelled: Arc::new(AtomicBool::new(false)),
            is_green_stage: Cell::new(false),
        });
        let ctrl: Retained<Self> = unsafe { msg_send![super(this), init] };

        let target: &AnyObject = &ctrl;
        unsafe {
            ctrl.ivars().action_button.setTarget(Some(target));
            ctrl.ivars()
                .action_button
                .setAction(Some(objc2::sel!(veloActionButton:)));
        }

        ctrl.apply_appearance();
        ctrl.ivars().window.makeKeyAndOrderFront(None);
        animate_window_alpha(&ctrl.ivars().window, 1.0, 0.18, None);
        ctrl
    }

    pub(super) fn apply_appearance(&self) {
        let is_dark = is_dark_appearance(&self.ivars().vfx);
        let bg = if is_dark {
            NSColor::colorWithSRGBRed_green_blue_alpha(0.10, 0.105, 0.12, 0.96)
        } else {
            NSColor::colorWithSRGBRed_green_blue_alpha(0.96, 0.96, 0.97, 0.96)
        };
        self.ivars().window.setBackgroundColor(Some(&bg));

        self.ivars()
            .title_label
            .setTextColor(Some(&NSColor::labelColor()));
        self.ivars()
            .detail_label
            .setTextColor(Some(&NSColor::secondaryLabelColor()));

        let stage_color = if self.ivars().is_green_stage.get() {
            NSColor::systemGreenColor()
        } else {
            NSColor::controlAccentColor()
        };
        self.ivars().stage_label.setTextColor(Some(&stage_color));
    }

    pub(super) fn set_session(&self, session: Retained<NSURLSession>) {
        *self.ivars().active_session.borrow_mut() = Some(session);
    }

    pub(super) fn clear_session(&self) {
        let _ = self.ivars().active_session.borrow_mut().take();
    }

    pub(super) fn set_manifest_task(&self, task: Retained<NSURLSessionDataTask>) {
        *self.ivars().manifest_task.borrow_mut() = Some(task);
    }

    pub(super) fn cancelled_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.ivars().cancelled)
    }

    pub(super) fn bring_to_front(&self) {
        self.ivars().window.makeKeyAndOrderFront(None);
    }

    pub(super) fn update_download_progress(&self, received: u64, total: u64, bytes_per_sec: f64) {
        let bar = &self.ivars().progress_bar;
        if total > 0 {
            if bar.isIndeterminate() {
                unsafe { bar.stopAnimation(None) };
                bar.setIndeterminate(false);
            }
            let pct = ((received as f64 / total as f64) * 100.0).clamp(0.0, 100.0);
            let bar_ref = bar.retain();
            let anim = RcBlock::new(move |ctx: NonNull<NSAnimationContext>| {
                unsafe { ctx.as_ref() }.setDuration(0.14);
                bar_ref.animator().setDoubleValue(pct);
            });
            NSAnimationContext::runAnimationGroup(&anim);

            let speed_str = if bytes_per_sec >= 1024.0 {
                format!("  ·  {}/s", format_file_size(bytes_per_sec.round() as u64))
            } else {
                String::new()
            };
            let detail = format!(
                "{} / {}  ·  {:.0}%{speed_str}",
                format_file_size(received),
                format_file_size(total),
                pct
            );
            self.ivars()
                .detail_label
                .setStringValue(&NSString::from_str(&detail));
        } else {
            let detail = match current_lang() {
                Lang::Zh => format!("已下载 {}…", format_file_size(received)),
                Lang::En => format!("Downloaded {}…", format_file_size(received)),
            };
            self.ivars()
                .detail_label
                .setStringValue(&NSString::from_str(&detail));
        }
    }

    pub(super) fn set_phase_verifying(&self) {
        let lang = current_lang();
        self.clear_session();
        self.ivars().title_label.setStringValue(&NSString::from_str(
            lang.pick("正在校验签名并准备安装…", "Verifying Signature & Staging…"),
        ));
        self.ivars().stage_label.setHidden(false);
        self.ivars().stage_label.setStringValue(&NSString::from_str(
            lang.pick(
                "✓ 下载更新   ›   ● 校验签名   ›   重启安装",
                "✓ Download   ›   ● Verify   ›   Relaunch",
            ),
        ));
        self.ivars()
            .detail_label
            .setStringValue(&NSString::from_str(lang.pick(
                "正在校验 Ed25519 数字签名、SHA-256 与应用完整性…",
                "Verifying Ed25519 signature, SHA-256 digest & bundle integrity…",
            )));
        let bar = &self.ivars().progress_bar;
        bar.setIndeterminate(true);
        unsafe { bar.startAnimation(None) };
        self.ivars().action_button.setEnabled(false);
    }

    pub(super) fn set_phase_ready_to_restart(&self) {
        let lang = current_lang();
        unsafe { self.ivars().spinner.stopAnimation(None) };
        self.show_green_checkmark();
        self.ivars().is_green_stage.set(true);
        self.ivars()
            .stage_label
            .setTextColor(Some(&NSColor::systemGreenColor()));
        self.ivars().title_label.setStringValue(&NSString::from_str(
            lang.pick("更新准备就绪，即将重启 Velo…", "Update Ready — Relaunching Velo…"),
        ));
        self.ivars().stage_label.setHidden(false);
        self.ivars().stage_label.setStringValue(&NSString::from_str(
            lang.pick(
                "✓ 下载更新   ›   ✓ 校验签名   ›   ● 重启安装",
                "✓ Download   ›   ✓ Verify   ›   ● Relaunch",
            ),
        ));
        self.ivars()
            .detail_label
            .setStringValue(&NSString::from_str(lang.pick(
                "正在原子替换应用并恢复浏览窗口…",
                "Atomically replacing bundle and restoring open windows…",
            )));
        let bar = &self.ivars().progress_bar;
        unsafe { bar.stopAnimation(None) };
        bar.setIndeterminate(false);
        bar.setDoubleValue(100.0);
        self.ivars().action_button.setEnabled(false);
    }

    pub(super) fn show_up_to_date(&self, version: &str, build: u32) {
        let lang = current_lang();
        let _ = self.ivars().manifest_task.borrow_mut().take();
        unsafe {
            self.ivars().spinner.stopAnimation(None);
            self.ivars().progress_bar.stopAnimation(None);
        }
        self.show_green_checkmark();
        self.ivars().is_green_stage.set(true);
        self.ivars().progress_bar.setIndeterminate(false);
        self.ivars().progress_bar.setDoubleValue(100.0);
        self.ivars().title_label.setStringValue(&NSString::from_str(
            lang.pick("当前已是最新版本", "You're Up to Date"),
        ));
        self.ivars().stage_label.setHidden(false);
        self.ivars()
            .stage_label
            .setTextColor(Some(&NSColor::systemGreenColor()));
        self.ivars().stage_label.setStringValue(&NSString::from_str(
            lang.pick(
                "✓ 已完成 Ed25519 签名清单校验",
                "✓ Verified Ed25519 signed release manifest",
            ),
        ));
        let detail = match lang {
            Lang::Zh => format!("Velo v{version} (Build {build}) 已经是最新版本。"),
            Lang::En => format!("Velo v{version} (Build {build}) is already the latest version."),
        };
        self.ivars()
            .detail_label
            .setStringValue(&NSString::from_str(&detail));
        self.ivars()
            .action_button
            .setTitle(&NSString::from_str(lang.pick("好", "OK")));
        self.ivars().action_button.setEnabled(true);
        self.ivars()
            .action_button
            .setKeyEquivalent(&NSString::from_str("\r"));
    }

    fn show_green_checkmark(&self) {
        let sym = NSString::from_str("checkmark.circle.fill");
        if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(&sym, None)
            .and_then(|img| {
                let cfg = NSImageSymbolConfiguration::configurationWithPointSize_weight(
                    16.0,
                    unsafe { objc2_app_kit::NSFontWeightSemibold },
                );
                img.imageWithSymbolConfiguration(&cfg)
            })
        {
            self.ivars().status_badge.setImage(Some(&img));
            self.ivars()
                .status_badge
                .setContentTintColor(Some(&NSColor::systemGreenColor()));
            self.ivars().status_badge.setAlphaValue(0.0);
            self.ivars().status_badge.setHidden(false);
            let badge_ref = self.ivars().status_badge.retain();
            let anim = RcBlock::new(move |ctx: NonNull<NSAnimationContext>| {
                unsafe { ctx.as_ref() }.setDuration(0.22);
                badge_ref.animator().setAlphaValue(1.0);
            });
            NSAnimationContext::runAnimationGroup(&anim);
        }
    }

    pub(super) fn close_immediate(&self) {
        self.clear_session();
        let _ = self.ivars().manifest_task.borrow_mut().take();
        unsafe {
            self.ivars().spinner.stopAnimation(None);
            self.ivars().progress_bar.stopAnimation(None);
        }
        self.ivars().window.orderOut(None);
    }

    pub(super) fn close_animated(&self) {
        self.clear_session();
        let _ = self.ivars().manifest_task.borrow_mut().take();
        unsafe {
            self.ivars().spinner.stopAnimation(None);
            self.ivars().progress_bar.stopAnimation(None);
        }
        let win = self.ivars().window.retain();
        let on_done = RcBlock::new(move || {
            win.orderOut(None);
        });
        animate_window_alpha(&self.ivars().window, 0.0, 0.16, Some(on_done));
    }
}

fn animate_window_alpha(
    window: &NSWindow,
    target_alpha: f64,
    duration: f64,
    completion: Option<RcBlock<dyn Fn()>>,
) {
    let win_ref = window.retain();
    let changes = RcBlock::new(move |ctx: NonNull<NSAnimationContext>| {
        unsafe { ctx.as_ref() }.setDuration(duration);
        win_ref.animator().setAlphaValue(target_alpha);
    });
    if let Some(done) = completion {
        NSAnimationContext::runAnimationGroup_completionHandler(&changes, Some(&done));
    } else {
        NSAnimationContext::runAnimationGroup(&changes);
    }
}
