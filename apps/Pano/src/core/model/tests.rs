use super::*;

fn sample_apps() -> Vec<AppEntry> {
    vec![
        AppEntry {
            path: "/Applications/Safari.app".into(),
            resolved_icon_path: None,
            bundle_id: "com.apple.Safari".into(),
            display_name: "Safari浏览器".into(),
            english_name: "Safari".into(),
            is_utility: false,
            category: "public.app-category.productivity".into(),
        },
        AppEntry {
            path: "/Applications/Visual Studio Code.app".into(),
            resolved_icon_path: None,
            bundle_id: "com.microsoft.VSCode".into(),
            display_name: "Visual Studio Code".into(),
            english_name: "Visual Studio Code".into(),
            is_utility: false,
            category: "public.app-category.developer-tools".into(),
        },
        AppEntry {
            path: "/System/Applications/Utilities/Terminal.app".into(),
            resolved_icon_path: None,
            bundle_id: "com.apple.Terminal".into(),
            display_name: "终端".into(),
            english_name: "Terminal".into(),
            is_utility: true,
            category: "public.app-category.utilities".into(),
        },
    ]
}

#[test]
fn default_layout_groups_utilities_into_other_folder() {
    let apps = sample_apps();
    let layout = LayoutData::build_default(&apps, 35);
    assert_eq!(layout.pages.len(), 1);
    assert_eq!(layout.pages[0].len(), 3);
    assert!(matches!(
        &layout.pages[0][2],
        GridItem::Folder(f) if f.name == "其他" && f.apps.len() == 1
    ));
}

#[test]
fn drop_app_onto_app_creates_folder_and_remove_unwraps() {
    let apps = sample_apps();
    let mut layout = LayoutData::build_default(&apps, 35);
    let fid = layout
        .drop_app_onto_target(0, 1, 0, 0)
        .expect("folder should be created");
    assert_eq!(layout.pages[0].len(), 2);
    assert!(matches!(&layout.pages[0][0], GridItem::Folder(f) if f.apps.len() == 2));

    assert!(layout.remove_app_from_folder(&fid, "/Applications/Visual Studio Code.app", 35));
    assert_eq!(layout.pages[0].len(), 3);
    assert!(matches!(&layout.pages[0][0], GridItem::App { .. }));
}

#[test]
fn bilingual_and_acronym_search_works() {
    let apps = sample_apps();
    let map: HashMap<String, AppEntry> = apps.iter().map(|a| (a.path.clone(), a.clone())).collect();
    let layout = LayoutData::build_default(&apps, 35);

    assert_eq!(
        layout.search_apps("vsc", &map),
        vec!["/Applications/Visual Studio Code.app"]
    );
    assert_eq!(
        layout.search_apps("终端", &map),
        vec!["/System/Applications/Utilities/Terminal.app"]
    );
    assert_eq!(
        layout.search_apps("term", &map),
        vec!["/System/Applications/Utilities/Terminal.app"]
    );
}

#[test]
fn insert_app_into_folder_at_exact_index() {
    let apps = sample_apps();
    let mut layout = LayoutData::build_default(&apps, 35);
    let folder_id = match &layout.pages[0][2] {
        GridItem::Folder(f) => f.id.clone(),
        _ => panic!("expected folder"),
    };
    assert!(layout.insert_app_into_folder_at(0, 0, &folder_id, 0));
    let folder = layout.find_folder(&folder_id).unwrap();
    assert_eq!(folder.apps.len(), 2);
    assert_eq!(folder.apps[0], "/Applications/Safari.app");
}

#[test]
fn grid_density_roundtrip_preserves_all_items_without_overflow() {
    let apps: Vec<AppEntry> = (0..60)
        .map(|i| AppEntry {
            path: format!("/Applications/App{i:02}.app"),
            resolved_icon_path: None,
            bundle_id: format!("dev.test.app{i:02}"),
            display_name: format!("App {i:02}"),
            english_name: format!("App {i:02}"),
            is_utility: i >= 54,
            category: String::new(),
        })
        .collect();

    let mut layout = LayoutData::build_default(&apps, 35); // 7x5
    let count_all = |l: &LayoutData| -> usize {
        l.pages
            .iter()
            .flat_map(|p| p.iter())
            .map(|it| match it {
                GridItem::App { .. } => 1,
                GridItem::Folder(f) => f.apps.len(),
            })
            .sum()
    };
    assert_eq!(count_all(&layout), 60);

    for cap in [24usize, 48, 35, 40, 24] {
        layout.enforce_page_capacity(cap);
        assert_eq!(count_all(&layout), 60);
        for page in &layout.pages {
            assert!(page.len() <= cap, "page overflowed capacity {cap}");
        }
    }
}

#[test]
fn smart_auto_organize_and_compact_preserve_all_apps() {
    let apps = vec![
        AppEntry {
            path: "/Applications/Google Chrome.app".into(),
            resolved_icon_path: None,
            bundle_id: "com.google.Chrome".into(),
            display_name: "Google Chrome".into(),
            english_name: "Google Chrome".into(),
            is_utility: false,
            category: String::new(),
        },
        AppEntry {
            path: "/Applications/Microsoft Edge.app".into(),
            resolved_icon_path: None,
            bundle_id: "com.microsoft.edgemac".into(),
            display_name: "Microsoft Edge".into(),
            english_name: "Microsoft Edge".into(),
            is_utility: false,
            category: String::new(),
        },
        AppEntry {
            path: "/Applications/Visual Studio Code.app".into(),
            resolved_icon_path: None,
            bundle_id: "com.microsoft.VSCode".into(),
            display_name: "Visual Studio Code".into(),
            english_name: "Visual Studio Code".into(),
            is_utility: false,
            category: "public.app-category.developer-tools".into(),
        },
        AppEntry {
            path: "/System/Applications/Utilities/Terminal.app".into(),
            resolved_icon_path: None,
            bundle_id: "com.apple.Terminal".into(),
            display_name: "终端".into(),
            english_name: "Terminal".into(),
            is_utility: true,
            category: "public.app-category.utilities".into(),
        },
        AppEntry {
            path: "/Applications/Blender.app".into(),
            resolved_icon_path: None,
            bundle_id: "org.blenderfoundation.blender".into(),
            display_name: "Blender".into(),
            english_name: "Blender".into(),
            is_utility: false,
            category: String::new(),
        },
    ];
    let map: HashMap<String, AppEntry> = apps.iter().map(|a| (a.path.clone(), a.clone())).collect();

    let mut layout = LayoutData::build_default(&apps, 35);
    let summary = layout.smart_auto_organize(&map, 35);
    assert_eq!(summary.total_apps, 5);
    assert_eq!(summary.folder_count, 2); // 浏览器 (2), 开发工具 (2); Blender (1) stays standalone!
    assert_eq!(layout.pages.len(), 1);
    assert_eq!(layout.pages[0].len(), 3);

    // Now scatter across 2 pages and verify compact_and_sort preserves the 2 folders & packs to 1 page
    let moved = layout.pages[0].pop().unwrap();
    layout.pages.push(vec![moved]);
    let compact = layout.compact_and_sort(&map, 35);
    assert_eq!(compact.total_apps, 5);
    assert_eq!(compact.folder_count, 2);
    assert_eq!(compact.total_pages, 1);
}

#[test]
fn smart_auto_organize_curated_categories_order_and_routing() {
    let mk = |path: &str, bid: &str, disp: &str, eng: &str, util: bool| AppEntry {
        path: path.into(),
        resolved_icon_path: None,
        bundle_id: bid.into(),
        display_name: disp.into(),
        english_name: eng.into(),
        is_utility: util,
        category: String::new(),
    };
    let apps = vec![
        // 系统应用
        mk(
            "/System/Applications/Notes.app",
            "com.apple.Notes",
            "备忘录",
            "Notes",
            false,
        ),
        mk(
            "/System/Applications/Calendar.app",
            "com.apple.iCal",
            "日历",
            "Calendar",
            false,
        ),
        // 系统工具
        mk(
            "/System/Applications/Utilities/Disk Utility.app",
            "com.apple.DiskUtility",
            "磁盘工具",
            "Disk Utility",
            true,
        ),
        mk(
            "/System/Applications/Time Machine.app",
            "com.apple.backup.launcher",
            "时间机器",
            "Time Machine",
            false,
        ),
        // 安全插件 (must NOT leak into Social!)
        mk(
            "/Applications/微信支付商户平台证书工具.app",
            "com.wxpay.cert",
            "微信支付商户平台证书工具",
            "wxpay",
            false,
        ),
        mk(
            "/Applications/CCBMacSecureKeyboard.app",
            "com.ccb.sec",
            "CCBMacSecureKeyboard",
            "CCBMacSecureKeyboard",
            false,
        ),
        // 文档办公
        mk(
            "/Applications/wpsoffice.app",
            "com.kingsoft.wpsoffice.mac",
            "WPS Office",
            "wpsoffice",
            false,
        ),
        mk(
            "/Applications/Notepadnext.app",
            "com.notepadnext",
            "Notepadnext",
            "Notepadnext",
            false,
        ),
        // 硬件 EDA
        mk(
            "/Applications/嘉立创EDA(专业版).app",
            "com.jlc.eda",
            "嘉立创EDA(专业版)",
            "lceda",
            false,
        ),
        mk(
            "/Applications/jlc-assistant.app",
            "com.jlc.assistant",
            "嘉立创下单助手",
            "jlc-assistant",
            false,
        ),
        // 图像创作
        mk(
            "/Applications/Velo.app",
            "dev.velo.viewer",
            "Velo",
            "Velo",
            false,
        ),
        mk(
            "/Applications/Blender.app",
            "org.blenderfoundation.blender",
            "Blender",
            "Blender",
            false,
        ),
        // 影音娱乐
        mk(
            "/Applications/NeteaseMusic.app",
            "com.netease.163music",
            "网易云音乐",
            "NeteaseMusic",
            false,
        ),
        mk(
            "/Applications/VLC.app",
            "org.videolan.vlc",
            "VLC",
            "VLC",
            false,
        ),
        // 网络与远程
        mk(
            "/Applications/Clash Verge.app",
            "io.github.clash-verge-rev",
            "Clash Verge",
            "Clash Verge",
            false,
        ),
        mk(
            "/Applications/ToDesk.app",
            "com.youqu.todesk",
            "ToDesk",
            "ToDesk",
            false,
        ),
        // 云盘下载
        mk(
            "/Applications/BaiduNetdisk.app",
            "com.baidu.BaiduNetdisk-mac",
            "百度网盘",
            "BaiduNetdisk",
            false,
        ),
        mk(
            "/Applications/Motrix.app",
            "net.agalwood.Motrix",
            "Motrix",
            "Motrix",
            false,
        ),
        // 实用工具
        mk(
            "/System/Applications/System Settings.app",
            "com.apple.systempreferences",
            "系统设置",
            "System Settings",
            false,
        ),
        mk(
            "/System/Applications/App Store.app",
            "com.apple.AppStore",
            "App Store",
            "App Store",
            false,
        ),
        // 浏览器
        mk(
            "/Applications/Safari.app",
            "com.apple.Safari",
            "Safari 浏览器",
            "Safari",
            false,
        ),
        mk(
            "/Applications/Google Chrome.app",
            "com.google.Chrome",
            "Google Chrome",
            "Google Chrome",
            false,
        ),
        // 社交沟通
        mk(
            "/Applications/WeChat.app",
            "com.tencent.xinWeChat",
            "微信",
            "WeChat",
            false,
        ),
        mk(
            "/System/Applications/Mail.app",
            "com.apple.mail",
            "邮件",
            "Mail",
            false,
        ),
        // 开发工具
        mk(
            "/Applications/Visual Studio Code.app",
            "com.microsoft.VSCode",
            "Visual Studio Code",
            "Visual Studio Code",
            false,
        ),
        mk(
            "/System/Applications/Utilities/Terminal.app",
            "com.apple.Terminal",
            "终端",
            "Terminal",
            true,
        ),
        // AI 工具
        mk(
            "/Applications/Claude.app",
            "com.anthropic.claudefordesktop",
            "Claude",
            "Claude",
            false,
        ),
        mk(
            "/Applications/Antigravity.app",
            "com.google.antigravity",
            "Antigravity",
            "Antigravity",
            false,
        ),
    ];
    let map: HashMap<String, AppEntry> = apps.iter().map(|a| (a.path.clone(), a.clone())).collect();
    let mut layout = LayoutData::build_default(&apps, 35);
    let summary = layout.smart_auto_organize(&map, 35);

    assert_eq!(summary.total_apps, apps.len());
    assert_eq!(summary.folder_count, 14);
    let names: Vec<String> = layout.pages[0]
        .iter()
        .filter_map(|it| match it {
            GridItem::Folder(f) => Some(f.name.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        names,
        vec![
            "系统应用",
            "系统工具",
            "安全插件",
            "文档办公",
            "硬件 EDA",
            "图像创作",
            "影音娱乐",
            "网络与远程",
            "云盘下载",
            "实用工具",
            "浏览器",
            "社交沟通",
            "开发工具",
            "AI 工具",
        ]
    );
}

#[test]
fn drop_app_directly_onto_existing_folder_before_and_after_source() {
    let apps = sample_apps();
    // Default layout: [0: Safari, 1: VSCode, 2: Folder("其他", [Terminal])]
    let mut layout = LayoutData::build_default(&apps, 35);
    // Case 1: src_idx (0) < dst_idx (2)
    let fid = layout
        .drop_app_onto_target(0, 0, 0, 2)
        .expect("drop before folder should append");
    assert_eq!(layout.pages[0].len(), 2);
    let folder = layout.find_folder(&fid).unwrap();
    assert_eq!(folder.apps.len(), 2);
    assert_eq!(folder.apps[1], "/Applications/Safari.app");

    // Move folder to index 0, leaving VSCode at index 1, then test src_idx (1) > dst_idx (0)
    assert!(layout.move_item(0, 1, 0, 0, 35));
    let fid2 = layout
        .drop_app_onto_target(0, 1, 0, 0)
        .expect("drop after folder should append");
    assert_eq!(fid2, fid);
    assert_eq!(layout.pages[0].len(), 1);
    let folder2 = layout.find_folder(&fid).unwrap();
    assert_eq!(folder2.apps.len(), 3);
    assert_eq!(folder2.apps[2], "/Applications/Visual Studio Code.app");
}

#[test]
fn pull_out_of_folder_to_main_slot_and_between_folders() {
    let apps = sample_apps();
    let mut layout = LayoutData::build_default(&apps, 35);
    // Put Safari + VSCode into a second folder ("B"), while "其他" has [Terminal]
    let f_b = layout.drop_app_onto_target(0, 1, 0, 0).unwrap();
    let f_other = match &layout.pages[0][1] {
        GridItem::Folder(f) => f.id.clone(),
        _ => panic!("expected 其他 folder"),
    };

    // 1. Move VSCode from folder B directly into folder 其他 at index 0
    assert!(layout.move_app_between_folders(
        &f_b,
        "/Applications/Visual Studio Code.app",
        &f_other,
        0
    ));
    // Folder B had only Safari left so it unwrapped to standalone Safari at slot 0!
    assert!(matches!(
        &layout.pages[0][0],
        GridItem::App { path } if path == "/Applications/Safari.app"
    ));
    let other = layout.find_folder(&f_other).unwrap();
    assert_eq!(
        other.apps,
        vec![
            "/Applications/Visual Studio Code.app",
            "/System/Applications/Utilities/Terminal.app",
        ]
    );

    // 2. Extract VSCode out of 其他 directly onto main-grid slot 0 (before Safari!)
    assert!(layout.extract_app_from_folder_to_main(
        &f_other,
        "/Applications/Visual Studio Code.app",
        0,
        0,
        35
    ));
    assert_eq!(layout.pages[0].len(), 3);
    assert!(matches!(
        &layout.pages[0][0],
        GridItem::App { path } if path == "/Applications/Visual Studio Code.app"
    ));
}

#[test]
fn icon_scale_migrates_and_persists_without_changing_grid_or_blur() {
    let mut settings: AppSettings = serde_json::from_str(
        r#"{"cols":8,"rows":6,"background":"image","has_background_image":true,"image_blur":79}"#,
    )
    .unwrap();
    assert_eq!(settings.icon_scale, 100);
    assert_eq!(settings.icon_scale, AppSettings::default().icon_scale);
    for (input, expected) in [(0, 75), (75, 75), (113, 113), (125, 125), (255, 125)] {
        settings.icon_scale = input;
        let encoded = serde_json::to_string(&settings).unwrap();
        let loaded = serde_json::from_str::<AppSettings>(&encoded)
            .unwrap()
            .sanitized();
        assert_eq!(loaded.icon_scale, expected);
        assert_eq!(loaded.per_page(), 48);
        assert_eq!(loaded.blur_strength(), 79);
    }
}

#[test]
fn blur_defaults_migrate_and_persist_independently() {
    let mut settings: AppSettings = serde_json::from_str(
        r#"{"background":"image","has_background_image":true,"language":"zh"}"#,
    )
    .unwrap();
    assert_eq!(settings.blur_strength(), 100);
    settings.set_blur_strength(0);
    settings.background = BackgroundMode::Live;
    assert_eq!(settings.blur_strength(), 100);
    settings.set_blur_strength(87);
    let json = serde_json::to_string(&settings).unwrap();
    let mut loaded: AppSettings = serde_json::from_str(&json).unwrap();
    assert_eq!(loaded.blur_strength(), 87);
    loaded.background = BackgroundMode::Image;
    assert_eq!(loaded.blur_strength(), 0);
    loaded.set_blur_strength(130);
    assert_eq!(loaded.blur_strength(), 100);
    let invalid: AppSettings =
        serde_json::from_str(r#"{"live_blur":120,"image_blur":255}"#).unwrap();
    let fixed = invalid.sanitized();
    assert_eq!((fixed.live_blur, fixed.image_blur), (100, 100));
}

#[test]
fn settings_deserialize_old_schema_and_english_smart_organize() {
    let old_json = r#"{"cols":8,"rows":5,"launch_at_login":true,"hot_corner":"top_left"}"#;
    let parsed: AppSettings = serde_json::from_str(old_json).unwrap();
    assert_eq!(parsed.cols, 8);
    assert_eq!(parsed.rows, 5);
    assert_eq!(parsed.language, AppLanguage::Auto);
    assert_eq!(parsed.background, BackgroundMode::Live);
    assert!(!parsed.has_background_image);
    let mut custom = parsed.clone();
    custom.background = BackgroundMode::Image;
    assert_eq!(custom.clone().sanitized(), parsed);
    custom.has_background_image = true;
    let json = serde_json::to_string(&custom).unwrap();
    assert_eq!(
        serde_json::from_str::<AppSettings>(&json)
            .unwrap()
            .sanitized(),
        custom
    );

    let apps = vec![
        AppEntry {
            path: "/Applications/Google Chrome.app".into(),
            resolved_icon_path: None,
            bundle_id: "com.google.Chrome".into(),
            display_name: "Google Chrome".into(),
            english_name: "Google Chrome".into(),
            is_utility: false,
            category: String::new(),
        },
        AppEntry {
            path: "/Applications/Safari.app".into(),
            resolved_icon_path: None,
            bundle_id: "com.apple.Safari".into(),
            display_name: "Safari".into(),
            english_name: "Safari".into(),
            is_utility: false,
            category: String::new(),
        },
    ];
    let map: HashMap<String, AppEntry> = apps.iter().map(|a| (a.path.clone(), a.clone())).collect();
    let mut layout = LayoutData::build_default(&apps, 35);
    let summary = layout.smart_auto_organize_in_lang(&map, 35, Lang::En);
    assert_eq!(summary.folder_count, 1);
    assert!(matches!(
        &layout.pages[0][0],
        GridItem::Folder(f) if f.name == "Browsers"
    ));
}
