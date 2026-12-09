use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DeclaredClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send};
use objc2_app_kit::{
    NSBackingStoreType, NSButton, NSColor, NSModalResponse, NSModalResponseOK, NSOpenPanel,
    NSPanel, NSTextAlignment, NSTextField, NSWindow, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSObject, NSObjectProtocol, NSString};

use meno::core::config::{EntrySource, FileTypeEntry, TemplateKind, custom_templates_dir};
use meno::core::i18n::{Lang, current_lang};
use meno::core::naming::normalize_extension;

use crate::ui::widgets::{
    MenoFlippedView, make_inset_separator, make_label, make_push_button,
};

thread_local! {
    static ACTIVE_SHEET: RefCell<Option<Retained<CustomTypeSheetController>>> =
        const { RefCell::new(None) };
}

type OnAddCallback = Box<dyn FnOnce(FileTypeEntry)>;

struct SheetIvars {
    parent: Retained<NSWindow>,
    panel: Retained<NSPanel>,
    ext_field: Retained<NSTextField>,
    name_field: Retained<NSTextField>,
    template_label: Retained<NSTextField>,
    clear_tpl_btn: Retained<NSButton>,
    error_label: Retained<NSTextField>,
    selected_template: RefCell<Option<PathBuf>>,
    on_add: RefCell<Option<OnAddCallback>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SheetIvars]
    struct CustomTypeSheetController;

    unsafe impl NSObjectProtocol for CustomTypeSheetController {}

    impl CustomTypeSheetController {
        #[unsafe(method(menoSheetPickTemplate:))]
        fn act_pick_template(&self, _sender: Option<&AnyObject>) {
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let lang = current_lang();
            let open = NSOpenPanel::openPanel(mtm);
            open.setCanChooseFiles(true);
            open.setCanChooseDirectories(false);
            open.setAllowsMultipleSelection(false);
            open.setPrompt(Some(&NSString::from_str(
                lang.pick("选择模板", "Choose Template"),
            )));
            open.setMessage(Some(&NSString::from_str(lang.pick(
                "选择一个空白文档作为该后缀的新建模板",
                "Choose a starter file to use as the template for this extension",
            ))));

            if open.runModal() == NSModalResponseOK
                && let Some(url) = open.URL()
                && let Some(path_ns) = url.path()
            {
                let path = PathBuf::from(path_ns.to_string());
                let filename = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(lang.pick("已选择模板", "Template selected"))
                    .to_string();
                self.ivars()
                    .template_label
                    .setStringValue(&NSString::from_str(&filename));
                self.ivars()
                    .template_label
                    .setTextColor(Some(&NSColor::labelColor()));
                self.ivars().clear_tpl_btn.setHidden(false);

                if self
                    .ivars()
                    .ext_field
                    .stringValue()
                    .to_string()
                    .trim()
                    .is_empty()
                    && let Some(ext) = path.extension().and_then(|e| e.to_str())
                {
                    let norm = normalize_extension(ext);
                    self.ivars()
                        .ext_field
                        .setStringValue(&NSString::from_str(&norm));
                    if self
                        .ivars()
                        .name_field
                        .stringValue()
                        .to_string()
                        .trim()
                        .is_empty()
                    {
                        let upper = norm.to_ascii_uppercase();
                        let default_label = match lang {
                            Lang::Zh => format!("{upper} 文件"),
                            Lang::En => format!("{upper} File"),
                        };
                        self.ivars()
                            .name_field
                            .setStringValue(&NSString::from_str(&default_label));
                    }
                }

                *self.ivars().selected_template.borrow_mut() = Some(path);
                self.ivars().error_label.setStringValue(&NSString::from_str(""));
            }
        }

        #[unsafe(method(menoSheetClearTemplate:))]
        fn act_clear_template(&self, _sender: Option<&AnyObject>) {
            let lang = current_lang();
            *self.ivars().selected_template.borrow_mut() = None;
            self.ivars()
                .template_label
                .setStringValue(&NSString::from_str(lang.pick(
                    "默认创建纯文本空白文件",
                    "Creates an empty plain file by default",
                )));
            self.ivars()
                .template_label
                .setTextColor(Some(&NSColor::secondaryLabelColor()));
            self.ivars().clear_tpl_btn.setHidden(true);
        }

        #[unsafe(method(menoSheetCancel:))]
        fn act_cancel(&self, _sender: Option<&AnyObject>) {
            self.ivars().parent.endSheet(&self.ivars().panel);
        }

        #[unsafe(method(menoSheetConfirm:))]
        fn act_confirm(&self, _sender: Option<&AnyObject>) {
            let lang = current_lang();
            let ext = normalize_extension(&self.ivars().ext_field.stringValue().to_string());
            if ext.is_empty()
                || !ext
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            {
                self.ivars().error_label.setStringValue(&NSString::from_str(
                    lang.pick(
                        "请输入合法的字母或数字后缀（例如 toml、pages）",
                        "Enter a valid alphanumeric extension (e.g. toml, pages)",
                    ),
                ));
                let _ = self
                    .ivars()
                    .panel
                    .makeFirstResponder(Some(&self.ivars().ext_field));
                return;
            }

            let raw_name = self.ivars().name_field.stringValue().to_string();
            let display_name = if raw_name.trim().is_empty() {
                let upper = ext.to_ascii_uppercase();
                match lang {
                    Lang::Zh => format!("{upper} 文件"),
                    Lang::En => format!("{upper} File"),
                }
            } else {
                raw_name.trim().to_string()
            };

            let ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let id = format!("custom-{ext}-{ts}");

            let (template_kind, custom_template_filename) =
                if let Some(src_path) = self.ivars().selected_template.borrow().clone() {
                    let tpl_dir = custom_templates_dir();
                    if let Err(e) = fs::create_dir_all(&tpl_dir) {
                        let msg = match lang {
                            Lang::Zh => format!("创建模板目录失败：{e}"),
                            Lang::En => format!("Failed to create templates directory: {e}"),
                        };
                        self.ivars()
                            .error_label
                            .setStringValue(&NSString::from_str(&msg));
                        return;
                    }
                    let filename = format!("{id}.{ext}");
                    let dest = tpl_dir.join(&filename);
                    if let Err(e) = fs::copy(&src_path, &dest) {
                        let msg = match lang {
                            Lang::Zh => format!("复制模板失败：{e}"),
                            Lang::En => format!("Failed to copy template: {e}"),
                        };
                        self.ivars()
                            .error_label
                            .setStringValue(&NSString::from_str(&msg));
                        return;
                    }
                    (TemplateKind::CustomFile, Some(filename))
                } else {
                    (TemplateKind::Empty, None)
                };

            let windows_stem = match lang {
                Lang::Zh => format!("新建 {display_name}"),
                Lang::En => format!("New {display_name}"),
            };
            let entry = FileTypeEntry {
                id,
                extension: ext,
                display_name,
                windows_stem,
                enabled: true,
                app_name: Some(lang.pick("自定义类型", "Custom Type").to_string()),
                app_bundle_id: None,
                source: EntrySource::Custom,
                template_kind,
                custom_template_filename,
            };

            if let Some(cb) = self.ivars().on_add.borrow_mut().take() {
                cb(entry);
            }
            self.ivars().parent.endSheet(&self.ivars().panel);
        }
    }
);

/// Presents a native macOS slide-down Sheet on `parent_window` to add a custom file type.
pub fn present_custom_type_sheet(
    parent_window: &NSWindow,
    mtm: MainThreadMarker,
    on_add: impl FnOnce(FileTypeEntry) + 'static,
) {
    let lang = current_lang();
    let w = 440.0;
    let h = 248.0;

    let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
        NSPanel::alloc(mtm),
        CGRect::new(CGPoint::ZERO, CGSize::new(w, h)),
        NSWindowStyleMask::Titled,
        NSBackingStoreType::Buffered,
        false,
    );
    panel.setBackgroundColor(Some(&NSColor::windowBackgroundColor()));

    let root = MenoFlippedView::new(CGRect::new(CGPoint::ZERO, CGSize::new(w, h)), mtm);
    panel.setContentView(Some(&root));

    let heading = make_label(
        lang.pick("添加自定义文件类型", "Add Custom File Type"),
        14.5,
        true,
        false,
        mtm,
    );
    heading.setFrame(CGRect::new(CGPoint::new(22.0, 18.0), CGSize::new(w - 44.0, 20.0)));
    root.addSubview(&heading);

    let sub = make_label(
        lang.pick(
            "输入后缀即可创建纯文本文件；专有格式（如 .pages / .xmind）可导入空白模板。",
            "Enter an extension for an empty file, or pick a starter template for rich formats.",
        ),
        11.5,
        false,
        true,
        mtm,
    );
    sub.setFrame(CGRect::new(CGPoint::new(22.0, 40.0), CGSize::new(w - 44.0, 16.0)));
    root.addSubview(&sub);

    // Right-aligned macOS form labels
    let ext_lbl = make_label(lang.pick("文件后缀：", "Extension:"), 12.5, false, false, mtm);
    ext_lbl.setAlignment(NSTextAlignment::Right);
    ext_lbl.setFrame(CGRect::new(CGPoint::new(22.0, 74.0), CGSize::new(82.0, 18.0)));
    root.addSubview(&ext_lbl);

    let ext_field = NSTextField::initWithFrame(
        NSTextField::alloc(mtm),
        CGRect::new(CGPoint::new(110.0, 70.0), CGSize::new(306.0, 24.0)),
    );
    ext_field.setBezeled(true);
    ext_field.setPlaceholderString(Some(&NSString::from_str(
        lang.pick("例如 toml、pages、xmind", "e.g. toml, pages, xmind"),
    )));
    root.addSubview(&ext_field);

    let name_lbl = make_label(lang.pick("菜单名称：", "Menu Name:"), 12.5, false, false, mtm);
    name_lbl.setAlignment(NSTextAlignment::Right);
    name_lbl.setFrame(CGRect::new(CGPoint::new(22.0, 110.0), CGSize::new(82.0, 18.0)));
    root.addSubview(&name_lbl);

    let name_field = NSTextField::initWithFrame(
        NSTextField::alloc(mtm),
        CGRect::new(CGPoint::new(110.0, 106.0), CGSize::new(306.0, 24.0)),
    );
    name_field.setBezeled(true);
    name_field.setPlaceholderString(Some(&NSString::from_str(
        lang.pick("例如 Pages 文稿", "e.g. Pages Document"),
    )));
    root.addSubview(&name_field);

    let tpl_lbl = make_label(lang.pick("空白模板：", "Template:"), 12.5, false, false, mtm);
    tpl_lbl.setAlignment(NSTextAlignment::Right);
    tpl_lbl.setFrame(CGRect::new(CGPoint::new(22.0, 147.0), CGSize::new(82.0, 18.0)));
    root.addSubview(&tpl_lbl);

    let pick_btn = make_push_button(
        lang.pick("选择文件…", "Choose…"),
        CGRect::new(CGPoint::new(108.0, 141.0), CGSize::new(92.0, 28.0)),
        mtm,
    );
    root.addSubview(&pick_btn);

    let template_label = make_label(
        lang.pick("默认创建纯文本空白文件", "Creates an empty plain file by default"),
        11.5,
        false,
        true,
        mtm,
    );
    template_label.setFrame(CGRect::new(
        CGPoint::new(208.0, 147.0),
        CGSize::new(182.0, 16.0),
    ));
    root.addSubview(&template_label);

    let error_label = make_label("", 11.5, false, false, mtm);
    error_label.setTextColor(Some(&NSColor::systemRedColor()));
    error_label.setFrame(CGRect::new(
        CGPoint::new(110.0, 175.0),
        CGSize::new(306.0, 16.0),
    ));
    root.addSubview(&error_label);

    root.addSubview(&make_inset_separator(196.0, w, mtm));

    let cancel_btn = make_push_button(
        lang.pick("取消", "Cancel"),
        CGRect::new(CGPoint::new(w - 178.0, 206.0), CGSize::new(74.0, 28.0)),
        mtm,
    );
    cancel_btn.setKeyEquivalent(&NSString::from_str("\x1b"));
    root.addSubview(&cancel_btn);

    let confirm_btn = make_push_button(
        lang.pick("添加", "Add"),
        CGRect::new(CGPoint::new(w - 96.0, 206.0), CGSize::new(74.0, 28.0)),
        mtm,
    );
    confirm_btn.setKeyEquivalent(&NSString::from_str("\r"));
    root.addSubview(&confirm_btn);

    let clear_tpl_btn = NSButton::initWithFrame(
        NSButton::alloc(mtm),
        CGRect::new(CGPoint::new(394.0, 145.0), CGSize::new(20.0, 20.0)),
    );
    clear_tpl_btn.setTitle(&NSString::from_str(""));
    clear_tpl_btn.setBordered(false);
    clear_tpl_btn.setToolTip(Some(&NSString::from_str(
        lang.pick("清除已选模板", "Clear selected template"),
    )));
    if let Some(img) = crate::ui::widgets::sf_symbol("xmark.circle.fill", 13.0, false) {
        clear_tpl_btn.setImage(Some(&img));
        clear_tpl_btn.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
    }
    clear_tpl_btn.setHidden(true);
    root.addSubview(&clear_tpl_btn);

    let this = mtm
        .alloc::<CustomTypeSheetController>()
        .set_ivars(SheetIvars {
            parent: parent_window.retain(),
            panel: panel.clone(),
            ext_field: ext_field.clone(),
            name_field,
            template_label,
            clear_tpl_btn,
            error_label,
            selected_template: RefCell::new(None),
            on_add: RefCell::new(Some(Box::new(on_add))),
        });
    let ctrl: Retained<CustomTypeSheetController> = unsafe { msg_send![super(this), init] };

    let target: &AnyObject = &ctrl;
    unsafe {
        ctrl.ivars().clear_tpl_btn.setTarget(Some(target));
        ctrl.ivars()
            .clear_tpl_btn
            .setAction(Some(objc2::sel!(menoSheetClearTemplate:)));
        pick_btn.setTarget(Some(target));
        pick_btn.setAction(Some(objc2::sel!(menoSheetPickTemplate:)));
        cancel_btn.setTarget(Some(target));
        cancel_btn.setAction(Some(objc2::sel!(menoSheetCancel:)));
        confirm_btn.setTarget(Some(target));
        confirm_btn.setAction(Some(objc2::sel!(menoSheetConfirm:)));
    }

    ACTIVE_SHEET.with(|cell| {
        *cell.borrow_mut() = Some(ctrl);
    });

    let done = RcBlock::new(|_resp: NSModalResponse| {
        ACTIVE_SHEET.with(|cell| {
            let _ = cell.borrow_mut().take();
        });
    });
    parent_window.beginSheet_completionHandler(&panel, Some(&done));
    let _ = panel.makeFirstResponder(Some(&ext_field));
}
