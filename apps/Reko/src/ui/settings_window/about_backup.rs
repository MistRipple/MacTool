use super::*;

impl SettingsWindowController {
    pub(super) fn build_ocr_backup_tab(
        &self,
        lang: Lang,
        pal: ThemePalette,
        mtm: MainThreadMarker,
    ) -> f64 {
        let snap = self.snapshot.borrow();
        let s = snap.settings.clone();
        let ocr = snap.ocr_stats;
        drop(snap);

        let mut y = 24.0;
        self.add_heading(
            lang.t("离线图片 OCR 与本地备份", "Offline OCR & Local Backup"),
            y,
            pal,
            mtm,
        );
        y += 38.0;

        let card1 = self.make_card(y, ROW_H * 2.0, pal, mtm);
        self.add_switch_row(
            &card1,
            lang.t(
                "后台离线 Vision 图片 OCR 搜字",
                "Offline Vision OCR for images",
            ),
            lang.t(
                "按需调用 macOS 原生 Vision 框架，纯本地识别中英文，零联网",
                "On-demand Apple Vision framework, 100% local Chinese & English recognition",
            ),
            s.ocr_enabled,
            0.0,
            pal,
            ControlAction::ToggleOcrEnabled,
            mtm,
        );
        self.add_hairline(&card1, ROW_H, pal, mtm);
        let stats_str = match lang {
            Lang::Zh => format!(
                "共 {} 张图片 · 已识别 {} · 队列中 {} · 失败 {}",
                ocr.total_images, ocr.indexed_images, ocr.pending_images, ocr.failed_images
            ),
            Lang::En => format!(
                "{} images · {} indexed · {} queued · {} failed",
                ocr.total_images, ocr.indexed_images, ocr.pending_images, ocr.failed_images
            ),
        };
        self.add_button_row(
            &card1,
            lang.t("OCR 索引统计", "OCR Index Status"),
            &stats_str,
            lang.t("立即补扫", "Rescan Now").to_string(),
            false,
            ROW_H,
            pal,
            ControlAction::RescanOcr,
            mtm,
        );
        self.detail_doc.addSubview(&card1);
        y += ROW_H * 2.0 + 16.0;

        if self.snapshot.borrow().backing_up {
            let card = self.make_card(y, ROW_H, pal, mtm);
            self.add_button_row(
                &card,
                lang.t("正在处理备份…", "Processing backup…"),
                lang.t(
                    "取消后保留原文件与历史记录",
                    "Cancel to keep existing files and history",
                ),
                lang.t("取消", "Cancel").to_string(),
                false,
                0.,
                pal,
                ControlAction::CancelBackup,
                mtm,
            );
            self.detail_doc.addSubview(&card);
            return y + ROW_H + 28.;
        }
        let card2 = self.make_card(y, ROW_H * 3.0, pal, mtm);
        self.add_button_row(
            &card2,
            lang.t("导出加密备份（推荐）", "Export Encrypted Backup"),
            lang.t(
                "打包历史、Pinboards 分组与图片，使用密码本地加密保护",
                "Archives items, pinboards, and images with password encryption",
            ),
            lang.t("加密导出…", "Encrypt…").to_string(),
            false,
            0.0,
            pal,
            ControlAction::ExportEncrypted,
            mtm,
        );
        self.add_hairline(&card2, ROW_H, pal, mtm);
        self.add_button_row(
            &card2,
            lang.t("导出明文 JSON 备份", "Export Plain JSON Backup"),
            lang.t(
                "便于查看或跨机迁移，含历史记录与图片资源",
                "Standard JSON archive with embedded attachments",
            ),
            lang.t("明文导出…", "Export…").to_string(),
            false,
            ROW_H,
            pal,
            ControlAction::ExportPlain,
            mtm,
        );
        self.add_hairline(&card2, ROW_H * 2.0, pal, mtm);
        self.add_button_row(
            &card2,
            lang.t("从备份文件恢复 / 合并", "Import / Restore Backup"),
            lang.t(
                "自动识别加密或明文 Reko 备份文件，安全去重合并",
                "Auto-detects encrypted or plain backups and merges safely",
            ),
            lang.t("导入备份…", "Import…").to_string(),
            false,
            ROW_H * 2.0,
            pal,
            ControlAction::ImportBackup,
            mtm,
        );
        self.detail_doc.addSubview(&card2);
        y += ROW_H * 3.0 + 28.0;
        y
    }

    pub(super) fn build_about_tab(
        &self,
        lang: Lang,
        pal: ThemePalette,
        mtm: MainThreadMarker,
    ) -> f64 {
        let (ver, build, bundle_path) = current_bundle_info(env!("CARGO_PKG_VERSION"));
        let arch = current_release_arch();
        let origin = match detect_install_origin(&bundle_path) {
            InstallOrigin::Homebrew => "Homebrew Cask",
            InstallOrigin::StandaloneWritable => lang.t("独立安装包", "Standalone App"),
            InstallOrigin::ReadOnly => lang.t("只读位置", "Read-Only Volume"),
            InstallOrigin::Development => lang.t("开发构建", "Dev Build"),
        };
        let auto_upd = load_auto_check_pref();

        let mut y = 24.0;
        self.add_heading(
            lang.t("关于 Reko 与软件更新", "About Reko & Updates"),
            y,
            pal,
            mtm,
        );
        y += 38.0;

        let card1 = self.make_card(y, ROW_H * 3.0, pal, mtm);
        let sub_info = match lang {
            Lang::Zh => format!("架构：{arch} · 来源：{origin} · 纯 Rust 原生 macOS 剪贴板工具"),
            Lang::En => {
                format!("Arch: {arch} · Origin: {origin} · Pure Rust native macOS clipboard")
            }
        };
        self.add_button_row(
            &card1,
            &format!("Reko v{ver} (Build {build})"),
            &sub_info,
            lang.t("检查更新…", "Check Updates").to_string(),
            false,
            0.0,
            pal,
            ControlAction::CheckUpdatesNow,
            mtm,
        );
        self.add_hairline(&card1, ROW_H, pal, mtm);
        self.add_switch_row(
            &card1,
            lang.t("每天自动静默检查更新", "Check for updates daily"),
            lang.t(
                "默认关闭（零后台联网）；开启后每天最多检查一次签名清单",
                "Off by default (zero background network calls)",
            ),
            auto_upd,
            ROW_H,
            pal,
            ControlAction::ToggleAutoCheckUpdates,
            mtm,
        );
        self.add_hairline(&card1, ROW_H * 2.0, pal, mtm);
        self.add_button_row(
            &card1,
            lang.t("问题反馈与建议", "Feedback & Issue Tracker"),
            lang.t(
                "前往 MistRipple/reko-releases 提交 Bug 或功能建议",
                "Report bugs or request features on MistRipple/reko-releases",
            ),
            lang.t("打开 Issues ↗", "Open Issues ↗").to_string(),
            false,
            ROW_H * 2.0,
            pal,
            ControlAction::OpenIssues,
            mtm,
        );
        self.detail_doc.addSubview(&card1);
        y += ROW_H * 3.0 + 18.0;

        let copy_btn = make_pill_button(
            lang.t("复制版本与环境诊断信息", "Copy Version & Diagnostic Info"),
            CGRect::new(CGPoint::new(PAD, y), CGSize::new(208.0, 30.0)),
            pal.surface_pill,
            &ThemePalette::color(pal.text_primary),
            12.0,
            unsafe { NSFontWeightMedium },
            8.0,
            mtm,
        );
        self.wire_control(&copy_btn, ControlAction::CopyDiagnostics);
        self.detail_doc.addSubview(&copy_btn);
        y += 48.0;
        y
    }
}
