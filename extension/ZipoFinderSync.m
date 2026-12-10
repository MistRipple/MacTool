#import <AppKit/AppKit.h>
#import <FinderSync/FinderSync.h>
#import <Foundation/Foundation.h>
#import <os/log.h>
#import <sys/stat.h>

#import "ZipoFinderSync.h"

static NSString *const kZipoConfigChangedNotification = @"dev.zipo.app.configChanged";

@interface ZipoFinderSync : FIFinderSync
@end

@implementation ZipoFinderSync {
    os_log_t _log;
    NSString *_configPath;
    NSDictionary *_cachedConfig;
    time_t _cachedMtimeSec;
    long _cachedMtimeNsec;
    NSImage *_iconLight;
    NSImage *_iconDark;
    NSImage *_toolbarIconLight;
    NSImage *_toolbarIconDark;
    NSSet<NSURL *> *_watchedURLs;
    NSArray<NSDictionary *> *_lastMenuActions;
}

- (BOOL)isDarkModeEnabled {
    NSDictionary<NSString *, id> *global =
        [[NSUserDefaults standardUserDefaults] persistentDomainForName:NSGlobalDomain];
    if (global != nil) {
        id style = global[@"AppleInterfaceStyle"];
        return [style isKindOfClass:[NSString class]] &&
               [((NSString *)style).lowercaseString containsString:@"dark"];
    }
    NSAppearanceName match = [[NSApp effectiveAppearance]
        bestMatchFromAppearancesWithNames:@[NSAppearanceNameAqua, NSAppearanceNameDarkAqua]];
    return [match isEqualToString:NSAppearanceNameDarkAqua];
}

- (NSImage *)makeTemplateSymbol:(NSString *)symbolName
                      pointSize:(CGFloat)ptSize
                     canvasSize:(CGFloat)canvasPt
                       darkMode:(BOOL)darkMode {
    NSImage *sym = [NSImage imageWithSystemSymbolName:symbolName
                             accessibilityDescription:@"Zipo"];
    if (!sym) {
        return nil;
    }
    NSImageSymbolConfiguration *cfg =
        [NSImageSymbolConfiguration configurationWithPointSize:ptSize weight:NSFontWeightMedium];
    NSImage *configured = [sym imageWithSymbolConfiguration:cfg] ?: sym;

    NSInteger px = (NSInteger)llround(canvasPt * 2.0);
    NSBitmapImageRep *rep = [[NSBitmapImageRep alloc]
        initWithBitmapDataPlanes:NULL
                      pixelsWide:px
                      pixelsHigh:px
                   bitsPerSample:8
                 samplesPerPixel:4
                        hasAlpha:YES
                        isPlanar:NO
                  colorSpaceName:NSCalibratedRGBColorSpace
                    bitmapFormat:0
                     bytesPerRow:0
                    bitsPerPixel:0];
    if (!rep) {
        NSImage *fallback = [configured copy];
        fallback.size = NSMakeSize(canvasPt, canvasPt);
        fallback.template = YES;
        return fallback;
    }

    rep.size = NSMakeSize(canvasPt, canvasPt);
    NSGraphicsContext *ctx = [NSGraphicsContext graphicsContextWithBitmapImageRep:rep];
    if (ctx) {
        [NSGraphicsContext saveGraphicsState];
        [NSGraphicsContext setCurrentContext:ctx];
        ctx.imageInterpolation = NSImageInterpolationHigh;
        NSSize srcSize = configured.size;
        CGFloat maxDim = MAX(srcSize.width, srcSize.height);
        CGFloat scale = (maxDim > 0.0) ? MIN(1.0, (canvasPt - 1.0) / maxDim) : 1.0;
        CGFloat dw = (srcSize.width > 0.0) ? (srcSize.width * scale) : canvasPt;
        CGFloat dh = (srcSize.height > 0.0) ? (srcSize.height * scale) : canvasPt;
        NSRect dst = NSMakeRect((canvasPt - dw) * 0.5, (canvasPt - dh) * 0.5, dw, dh);
        [configured drawInRect:dst
                      fromRect:NSZeroRect
                     operation:NSCompositingOperationSourceOver
                      fraction:1.0];
        NSColor *tint = darkMode
                            ? [NSColor colorWithSRGBRed:1.0 green:1.0 blue:1.0 alpha:0.92]
                            : [NSColor colorWithSRGBRed:0.0 green:0.0 blue:0.0 alpha:0.85];
        [tint setFill];
        NSRectFillUsingOperation(NSMakeRect(0.0, 0.0, canvasPt, canvasPt),
                                 NSCompositingOperationSourceIn);
        [NSGraphicsContext restoreGraphicsState];
    }

    NSImage *img = [[NSImage alloc] initWithSize:NSMakeSize(canvasPt, canvasPt)];
    [img addRepresentation:rep];
    img.template = YES;
    return img;
}

- (instancetype)init {
    self = [super init];
    if (self) {
        _log = os_log_create("dev.zipo.app.finder-sync", "FinderSync");
        _configPath = [self resolveConfigPath];
        _iconLight = [self makeTemplateSymbol:@"archivebox" pointSize:13.5 canvasSize:16.0 darkMode:NO];
        _iconDark = [self makeTemplateSymbol:@"archivebox" pointSize:13.5 canvasSize:16.0 darkMode:YES];
        _toolbarIconLight = [self makeTemplateSymbol:@"archivebox" pointSize:15.5 canvasSize:18.0 darkMode:NO];
        _toolbarIconDark = [self makeTemplateSymbol:@"archivebox" pointSize:15.5 canvasSize:18.0 darkMode:YES];

        [self reloadWatchedDirectoriesForce:YES];

        [[NSDistributedNotificationCenter defaultCenter]
            addObserver:self
               selector:@selector(handleConfigChanged:)
                   name:kZipoConfigChangedNotification
                 object:nil
     suspensionBehavior:NSNotificationSuspensionBehaviorDeliverImmediately];

        NSNotificationCenter *wsCenter = [NSWorkspace sharedWorkspace].notificationCenter;
        [wsCenter addObserver:self
                     selector:@selector(handleVolumeMountChanged:)
                         name:NSWorkspaceDidMountNotification
                       object:nil];
        [wsCenter addObserver:self
                     selector:@selector(handleVolumeMountChanged:)
                         name:NSWorkspaceDidUnmountNotification
                       object:nil];
    }
    return self;
}

- (void)dealloc {
    [[NSDistributedNotificationCenter defaultCenter] removeObserver:self];
    [[NSWorkspace sharedWorkspace].notificationCenter removeObserver:self];
}

- (NSString *)resolveRealHomePath {
    NSString *home = NSHomeDirectory();
    NSRange containerRange = [home rangeOfString:@"/Library/Containers/"];
    if (containerRange.location != NSNotFound) {
        home = [home substringToIndex:containerRange.location];
    }
    return home;
}

- (NSString *)resolveConfigPath {
    return [[self resolveRealHomePath]
        stringByAppendingPathComponent:@"Library/Application Support/Zipo/config.json"];
}

- (NSDictionary *)loadMenuConfigForce:(BOOL)force {
    struct stat st;
    BOOL hasFile = (_configPath.length > 0 && stat(_configPath.fileSystemRepresentation, &st) == 0);
    if (!force && _cachedConfig != nil) {
        if (!hasFile && _cachedMtimeSec == 0) {
            return _cachedConfig;
        }
        if (hasFile &&
            st.st_mtimespec.tv_sec == _cachedMtimeSec &&
            st.st_mtimespec.tv_nsec == _cachedMtimeNsec) {
            return _cachedConfig;
        }
    }

    char *raw = zipo_ext_menu_config_json();
    if (!raw) {
        return _cachedConfig;
    }
    NSData *data = [NSData dataWithBytes:raw length:strlen(raw)];
    zipo_ext_free_string(raw);

    NSError *err = nil;
    id parsed = [NSJSONSerialization JSONObjectWithData:data options:0 error:&err];
    if (err || ![parsed isKindOfClass:[NSDictionary class]]) {
        os_log_error(_log, "Failed to parse Zipo menu config JSON: %{public}@", err);
        return _cachedConfig;
    }

    _cachedConfig = (NSDictionary *)parsed;
    if (hasFile) {
        _cachedMtimeSec = st.st_mtimespec.tv_sec;
        _cachedMtimeNsec = st.st_mtimespec.tv_nsec;
    } else {
        _cachedMtimeSec = 0;
        _cachedMtimeNsec = 0;
    }
    return _cachedConfig;
}

- (void)reloadWatchedDirectoriesForce:(BOOL)force {
    @autoreleasepool {
        NSDictionary *cfg = [self loadMenuConfigForce:force];
        NSArray *paths = [cfg[@"watched_paths"] isKindOfClass:[NSArray class]] ? cfg[@"watched_paths"] : nil;

        BOOL watchAllLocal = NO;
        NSMutableArray<NSString *> *candidates = [NSMutableArray array];
        for (id item in paths) {
            if (![item isKindOfClass:[NSString class]]) {
                continue;
            }
            NSString *stdPath = [(NSString *)item stringByStandardizingPath];
            if (stdPath.length == 0) {
                continue;
            }
            if ([stdPath isEqualToString:@"/"]) {
                watchAllLocal = YES;
                continue;
            }
            if (![candidates containsObject:stdPath]) {
                [candidates addObject:stdPath];
            }
        }
        if (!watchAllLocal && candidates.count == 0) {
            watchAllLocal = YES;
        }

        NSFileManager *fm = [NSFileManager defaultManager];
        if (watchAllLocal) {
            NSString *realHome = [[self resolveRealHomePath] stringByStandardizingPath];
            NSArray<NSString *> *localRoots = @[
                realHome ?: @"",
                @"/Users/Shared",
                @"/Applications",
                @"/opt",
                @"/private/tmp",
            ];
            for (NSString *rootPath in localRoots) {
                if (rootPath.length == 0) {
                    continue;
                }
                BOOL isDir = NO;
                if ([fm fileExistsAtPath:rootPath isDirectory:&isDir] && isDir &&
                    ![candidates containsObject:rootPath]) {
                    [candidates addObject:rootPath];
                }
            }

            NSArray<NSURL *> *volumes = [fm
                mountedVolumeURLsIncludingResourceValuesForKeys:@[NSURLVolumeIsReadOnlyKey]
                                                        options:NSVolumeEnumerationSkipHiddenVolumes];
            for (NSURL *rawVol in volumes) {
                NSURL *vol = rawVol.filePathURL ?: rawVol;
                if (!vol.isFileURL || vol.path.length == 0) {
                    continue;
                }
                NSString *volPath = vol.path.stringByStandardizingPath;
                if ([volPath isEqualToString:@"/"] ||
                    [volPath isEqualToString:@"/System"] ||
                    [volPath hasPrefix:@"/System/"]) {
                    continue;
                }
                NSNumber *volRO = nil;
                if ([vol getResourceValue:&volRO forKey:NSURLVolumeIsReadOnlyKey error:nil] &&
                    volRO.boolValue) {
                    continue;
                }
                if (![candidates containsObject:volPath]) {
                    [candidates addObject:volPath];
                }
            }
        }

        [candidates sortUsingComparator:^NSComparisonResult(NSString *a, NSString *b) {
            if (a.length != b.length) {
                return a.length < b.length ? NSOrderedAscending : NSOrderedDescending;
            }
            return [a compare:b];
        }];
        NSMutableSet<NSURL *> *urls = [NSMutableSet set];
        NSMutableArray<NSString *> *nonOverlapping = [NSMutableArray array];
        for (NSString *candidate in candidates) {
            BOOL covered = NO;
            for (NSString *parent in nonOverlapping) {
                NSString *prefix = [parent hasSuffix:@"/"] ? parent : [parent stringByAppendingString:@"/"];
                if ([candidate isEqualToString:parent] || [candidate hasPrefix:prefix]) {
                    covered = YES;
                    break;
                }
            }
            if (!covered) {
                [nonOverlapping addObject:candidate];
                [urls addObject:[NSURL fileURLWithPath:candidate isDirectory:YES]];
            }
        }
        if (urls.count == 0) {
            NSString *fallback = [[self resolveRealHomePath] stringByStandardizingPath];
            [urls addObject:[NSURL fileURLWithPath:(fallback.length > 0 ? fallback : @"/")
                                       isDirectory:YES]];
        }

        if (_watchedURLs != nil && [_watchedURLs isEqualToSet:urls]) {
            return;
        }
        _watchedURLs = [urls copy];
        [FIFinderSyncController defaultController].directoryURLs = _watchedURLs;
    }
}

- (void)handleConfigChanged:(NSNotification *)notification {
    (void)notification;
    dispatch_async(dispatch_get_main_queue(), ^{
        [self reloadWatchedDirectoriesForce:YES];
    });
}

- (void)handleVolumeMountChanged:(NSNotification *)notification {
    (void)notification;
    dispatch_async(dispatch_get_main_queue(), ^{
        [self reloadWatchedDirectoriesForce:NO];
    });
}

- (NSString *)toolbarItemName {
    NSDictionary *cfg = [self loadMenuConfigForce:NO];
    NSString *title = [cfg[@"toolbar_title"] isKindOfClass:[NSString class]] ? cfg[@"toolbar_title"] : nil;
    return title.length > 0 ? title : @"Zipo";
}

- (NSString *)toolbarItemToolTip {
    NSDictionary *cfg = [self loadMenuConfigForce:NO];
    NSString *tip = [cfg[@"toolbar_tooltip"] isKindOfClass:[NSString class]] ? cfg[@"toolbar_tooltip"] : nil;
    return tip.length > 0 ? tip : @"使用 Zipo 压缩或解压所选项目";
}

- (NSImage *)toolbarItemImage {
    return [self isDarkModeEnabled] ? _toolbarIconDark : _toolbarIconLight;
}

- (NSArray<NSString *> *)resolveSelectedPathsForMenuKind:(FIMenuKind)menuKind {
    FIFinderSyncController *ctrl = [FIFinderSyncController defaultController];
    NSMutableArray<NSString *> *paths = [NSMutableArray array];
    for (NSURL *raw in ctrl.selectedItemURLs) {
        NSURL *resolved = raw.filePathURL ?: raw;
        if (resolved.isFileURL && resolved.path.length > 0) {
            [paths addObject:resolved.path];
        }
    }
    if (paths.count == 0 && menuKind == FIMenuKindContextualMenuForItems) {
        NSURL *target = ctrl.targetedURL.filePathURL ?: ctrl.targetedURL;
        if (target.isFileURL && target.path.length > 0) {
            [paths addObject:target.path];
        }
    }
    return paths;
}

- (NSMenu *)menuForMenuKind:(FIMenuKind)menuKind {
    if (menuKind != FIMenuKindContextualMenuForItems && menuKind != FIMenuKindToolbarItemMenu) {
        return nil;
    }

    @autoreleasepool {
        NSArray<NSString *> *selectedPaths = [self resolveSelectedPathsForMenuKind:menuKind];
        if (selectedPaths.count == 0) {
            return nil;
        }

        BOOL allArchives = YES;
        for (NSString *p in selectedPaths) {
            BOOL isDir = NO;
            if (![[NSFileManager defaultManager] fileExistsAtPath:p isDirectory:&isDir] || isDir) {
                allArchives = NO;
                break;
            }
            if (zipo_ext_is_archive_path(p.UTF8String) == 0) {
                allArchives = NO;
                break;
            }
        }

        NSDictionary *cfg = [self loadMenuConfigForce:NO];
        NSString *layout = [cfg[@"menu_layout"] isKindOfClass:[NSString class]] ? cfg[@"menu_layout"] : @"submenu";
        NSString *submenuTitle = [cfg[@"submenu_title"] isKindOfClass:[NSString class]] ? cfg[@"submenu_title"] : @"Zipo";
        NSString *parentDir = [selectedPaths.firstObject stringByDeletingLastPathComponent] ?: @"";

        NSMutableArray<NSDictionary *> *specs = [NSMutableArray array];
        if (allArchives) {
            [specs addObject:@{
                @"action": @"preview",
                @"title": cfg[@"label_preview"] ?: @"在 Zipo 中预览",
                @"symbol": @"eye",
            }];
            [specs addObject:@{
                @"action": @"smart_extract",
                @"title": cfg[@"label_smart_extract"] ?: @"智能解压到当前目录",
                @"symbol": @"tray.and.arrow.up",
            }];
            [specs addObject:@{
                @"action": @"extract_here",
                @"title": cfg[@"label_extract_here"] ?: @"直接解压到当前目录",
                @"symbol": @"arrow.down.doc",
            }];
            [specs addObject:@{
                @"action": @"extract_to",
                @"title": cfg[@"label_extract_to"] ?: @"解压到指定文件夹…",
                @"symbol": @"folder.badge.plus",
            }];
        } else {
            [specs addObject:@{
                @"action": @"quick_compress_zip",
                @"title": cfg[@"label_quick_zip"] ?: @"快速压缩为 ZIP",
                @"symbol": @"archivebox",
            }];
            [specs addObject:@{
                @"action": @"compress_options",
                @"title": cfg[@"label_compress_options"] ?: @"加密压缩 / 更多选项…",
                @"symbol": @"lock.doc",
            }];
        }

        BOOL dark = [self isDarkModeEnabled];
        NSMutableArray<NSDictionary *> *actions = [NSMutableArray array];
        NSMenu *rootMenu = [[NSMenu alloc] initWithTitle:@""];
        BOOL flat = (menuKind == FIMenuKindToolbarItemMenu) || [layout isEqualToString:@"flat"];
        NSMenu *targetMenu = flat ? rootMenu : [[NSMenu alloc] initWithTitle:submenuTitle];

        for (NSDictionary *spec in specs) {
            [actions addObject:@{
                @"action": spec[@"action"],
                @"paths": selectedPaths,
                @"dir": parentDir,
            }];
            NSMenuItem *item = [[NSMenuItem alloc] initWithTitle:spec[@"title"]
                                                          action:@selector(handleZipoMenuAction:)
                                                   keyEquivalent:@""];
            item.target = self;
            item.tag = (NSInteger)actions.count;
            item.image = [self makeTemplateSymbol:spec[@"symbol"]
                                        pointSize:13.0
                                       canvasSize:16.0
                                         darkMode:dark];
            [targetMenu addItem:item];
        }
        _lastMenuActions = [actions copy];

        if (!flat) {
            NSMenuItem *parentItem = [[NSMenuItem alloc] initWithTitle:submenuTitle
                                                                action:nil
                                                         keyEquivalent:@""];
            parentItem.image = dark ? _iconDark : _iconLight;
            parentItem.submenu = targetMenu;
            [rootMenu addItem:parentItem];
        }
        return rootMenu;
    }
}

- (IBAction)handleZipoMenuAction:(id)sender {
    @autoreleasepool {
        if (![sender isKindOfClass:[NSMenuItem class]]) {
            return;
        }
        NSMenuItem *item = (NSMenuItem *)sender;
        NSInteger idx = item.tag - 1;
        if (idx < 0 || (NSUInteger)idx >= _lastMenuActions.count) {
            return;
        }
        NSDictionary *entry = _lastMenuActions[(NSUInteger)idx];
        NSString *action = entry[@"action"];
        NSArray<NSString *> *paths = entry[@"paths"];
        NSString *dir = entry[@"dir"];

        NSError *jsonErr = nil;
        NSData *jsonData = [NSJSONSerialization dataWithJSONObject:paths options:0 error:&jsonErr];
        if (jsonErr || !jsonData) {
            os_log_error(_log, "Failed to encode selected paths: %{public}@", jsonErr);
            return;
        }
        NSString *pathsJson = [[NSString alloc] initWithData:jsonData encoding:NSUTF8StringEncoding];

        char *errCStr = NULL;
        char *urlCStr = zipo_ext_enqueue_action(
            action.UTF8String,
            pathsJson.UTF8String,
            dir.length > 0 ? dir.UTF8String : NULL,
            &errCStr
        );
        if (urlCStr) {
            NSString *urlStr = [NSString stringWithUTF8String:urlCStr];
            zipo_ext_free_string(urlCStr);
            NSURL *url = [NSURL URLWithString:urlStr];
            if (url) {
                [[NSWorkspace sharedWorkspace] openURL:url];
            }
        } else if (errCStr) {
            NSString *msg = [NSString stringWithUTF8String:errCStr];
            zipo_ext_free_string(errCStr);
            os_log_error(_log, "Failed to enqueue Zipo handoff action: %{public}@", msg);
            dispatch_async(dispatch_get_main_queue(), ^{
                NSBeep();
            });
        }
    }
}

@end

extern int NSExtensionMain(int argc, const char *argv[]);

int main(int argc, const char *argv[]) {
    return NSExtensionMain(argc, argv);
}
