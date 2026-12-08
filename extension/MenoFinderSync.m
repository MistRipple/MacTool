#import <AppKit/AppKit.h>
#import <FinderSync/FinderSync.h>
#import <Foundation/Foundation.h>
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>
#import <os/log.h>
#import <sys/stat.h>
#import <unistd.h>

#import "MenoFinderSync.h"

static NSString *const kMenoConfigChangedNotification = @"dev.meno.app.configChanged";

@interface MenoFinderSync : FIFinderSync
@end

@implementation MenoFinderSync {
    os_log_t _log;
    NSString *_configPath;
    NSDictionary *_cachedConfig;
    time_t _cachedMtimeSec;
    long _cachedMtimeNsec;
    NSCache<NSString *, NSImage *> *_iconCache;
    NSImage *_submenuIcon;
    NSImage *_toolbarIcon;
    NSSet<NSURL *> *_watchedURLs;
    NSArray<NSDictionary<NSString *, NSString *> *> *_lastMenuActions;
}

- (NSImage *)makeTemplateSymbol:(NSString *)symbolName
                      pointSize:(CGFloat)ptSize
                     canvasSize:(CGFloat)canvasPt {
    NSImage *sym = [NSImage imageWithSystemSymbolName:symbolName
                             accessibilityDescription:@"新建文件"];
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
        _log = os_log_create("dev.meno.app.finder-sync", "FinderSync");
        _configPath = [self resolveConfigPath];
        _iconCache = [[NSCache alloc] init];
        _iconCache.countLimit = 48;

        _submenuIcon = [self makeTemplateSymbol:@"doc.badge.plus" pointSize:13.5 canvasSize:16.0];
        _toolbarIcon = [self makeTemplateSymbol:@"doc.badge.plus" pointSize:15.5 canvasSize:18.0];

        [self reloadWatchedDirectoriesForce:YES];

        [[NSDistributedNotificationCenter defaultCenter]
            addObserver:self
               selector:@selector(handleConfigChanged:)
                   name:kMenoConfigChangedNotification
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
        stringByAppendingPathComponent:@"Library/Application Support/Meno/config.json"];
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

    char *raw = meno_ext_menu_config_json();
    if (!raw) {
        return _cachedConfig;
    }
    NSData *data = [NSData dataWithBytes:raw length:strlen(raw)];
    meno_ext_free_string(raw);

    NSError *err = nil;
    id parsed = [NSJSONSerialization JSONObjectWithData:data options:0 error:&err];
    if (err || ![parsed isKindOfClass:[NSDictionary class]]) {
        os_log_error(_log, "Failed to parse Meno menu config JSON: %{public}@", err);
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

        // Avoid watching macOS's sealed read-only root snapshot "/" directly:
        // expand AllLocal ("/") into explicit, non-overlapping real writable roots
        // (user home for reliable Desktop/iCloud matching + common local roots +
        // writable mounted external volumes under /Volumes/*).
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

            // Add writable visible mounted external/secondary volumes (excluding "/" and /System/*)
            // so read-only DMGs and hidden APFS snapshots never churn directoryURLs.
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

        // Strip any nested child paths so directoryURLs strictly obeys Apple's non-overlapping rule.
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

        // Only reassign directoryURLs when the watched set actually changes; redundant writes
        // cause Finder to detach active window/Desktop observers until reopened.
        if (_watchedURLs != nil && [_watchedURLs isEqualToSet:urls]) {
            return;
        }
        _watchedURLs = [urls copy];
        os_log_info(_log, "Setting FinderSync directoryURLs count=%lu paths=%{public}@",
                    (unsigned long)_watchedURLs.count,
                    [nonOverlapping componentsJoinedByString:@", "]);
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

- (BOOL)isDirectoryReadOnly:(NSURL *)dirURL {
    if (!dirURL.isFileURL || dirURL.path.length == 0) {
        return YES;
    }

    NSNumber *volReadOnly = nil;
    if ([dirURL getResourceValue:&volReadOnly forKey:NSURLVolumeIsReadOnlyKey error:nil] &&
        volReadOnly.boolValue) {
        return YES;
    }

    // Never probe user folders (such as ~/Desktop or iCloud Drive) with isWritableFileAtPath:
    // inside menuForMenuKind: because a fresh sandboxed extension can receive NO before first
    // TCC grant and silently hide the entire context menu. Only hide on known immutable OS paths.
    // Explicitly allow /System/Volumes/Data/... (APFS writable Data volume backing /Users/...).
    NSString *stdPath = dirURL.path.stringByStandardizingPath;
    if ([stdPath isEqualToString:@"/System/Volumes/Data"] ||
        [stdPath hasPrefix:@"/System/Volumes/Data/"]) {
        return NO;
    }
    if ([stdPath isEqualToString:@"/"] ||
        [stdPath isEqualToString:@"/System"] ||
        [stdPath hasPrefix:@"/System/"] ||
        [stdPath isEqualToString:@"/usr"] ||
        [stdPath hasPrefix:@"/usr/"] ||
        [stdPath isEqualToString:@"/bin"] ||
        [stdPath hasPrefix:@"/bin/"] ||
        [stdPath isEqualToString:@"/sbin"] ||
        [stdPath hasPrefix:@"/sbin/"] ||
        [stdPath isEqualToString:@"/dev"] ||
        [stdPath hasPrefix:@"/dev/"] ||
        [stdPath isEqualToString:@"/Volumes"]) {
        return YES;
    }

    return NO;
}

- (NSImage *)iconForExtension:(NSString *)ext {
    NSString *key = ext.length > 0 ? ext.lowercaseString : @"__data__";
    NSImage *cached = [_iconCache objectForKey:key];
    if (cached) {
        return cached;
    }

    @autoreleasepool {
        NSImage *rawIcon = nil;
        if (ext.length > 0) {
            UTType *utType = [UTType typeWithFilenameExtension:ext];
            if (utType) {
                rawIcon = [[NSWorkspace sharedWorkspace] iconForContentType:utType];
            }
        }
        if (!rawIcon) {
            rawIcon = [[NSWorkspace sharedWorkspace] iconForContentType:UTTypeData];
        }

        // Rasterize once to a compact 32x32px (16pt @2x) bitmap so large 1024px icon reps
        // are never retained in resident memory or serialized across XPC to Finder.
        NSBitmapImageRep *rep = [[NSBitmapImageRep alloc]
            initWithBitmapDataPlanes:NULL
                          pixelsWide:32
                          pixelsHigh:32
                       bitsPerSample:8
                     samplesPerPixel:4
                            hasAlpha:YES
                            isPlanar:NO
                      colorSpaceName:NSCalibratedRGBColorSpace
                        bitmapFormat:0
                         bytesPerRow:0
                        bitsPerPixel:0];
        NSImage *compact = nil;
        if (rep) {
            rep.size = NSMakeSize(16.0, 16.0);
            NSGraphicsContext *ctx = [NSGraphicsContext graphicsContextWithBitmapImageRep:rep];
            if (ctx) {
                [NSGraphicsContext saveGraphicsState];
                [NSGraphicsContext setCurrentContext:ctx];
                ctx.imageInterpolation = NSImageInterpolationHigh;
                [rawIcon drawInRect:NSMakeRect(0.0, 0.0, 16.0, 16.0)
                           fromRect:NSZeroRect
                          operation:NSCompositingOperationSourceOver
                           fraction:1.0];
                [NSGraphicsContext restoreGraphicsState];

                compact = [[NSImage alloc] initWithSize:NSMakeSize(16.0, 16.0)];
                [compact addRepresentation:rep];
            }
        }
        if (!compact) {
            compact = [rawIcon copy];
            compact.size = NSMakeSize(16.0, 16.0);
        }

        [_iconCache setObject:compact forKey:key];
        return compact;
    }
}

- (NSString *)toolbarItemName {
    return @"新建文件";
}

- (NSString *)toolbarItemToolTip {
    return @"在当前目录快速新建文件";
}

- (NSImage *)toolbarItemImage {
    return _toolbarIcon;
}

- (NSMenu *)menuForMenuKind:(FIMenuKind)menuKind {
    if (menuKind != FIMenuKindContextualMenuForContainer &&
        menuKind != FIMenuKindContextualMenuForItems &&
        menuKind != FIMenuKindToolbarItemMenu) {
        return nil;
    }

    @autoreleasepool {
        BOOL isToolbar = (menuKind == FIMenuKindToolbarItemMenu);
        BOOL preferContainer = (isToolbar || menuKind == FIMenuKindContextualMenuForContainer);

        // Avoid offering "New File" inside read-only folders (e.g. /System or read-only DMG mounts).
        NSURL *targetDir = [self resolveTargetDirectoryPreferContainer:preferContainer];
        BOOL readOnly = targetDir.path.length == 0 || [self isDirectoryReadOnly:targetDir];
        if (readOnly) {
            os_log_info(_log,
                        "menuForMenuKind=%ld skipped: targetDir=%{public}@",
                        (long)menuKind,
                        targetDir.path ?: @"(nil)");
            if (isToolbar) {
                NSMenu *roMenu = [[NSMenu alloc] initWithTitle:@""];
                NSMenuItem *roItem = [[NSMenuItem alloc] initWithTitle:@"当前目录为只读，无法新建文件"
                                                                action:nil
                                                         keyEquivalent:@""];
                roItem.enabled = NO;
                [roMenu addItem:roItem];
                return roMenu;
            }
            return nil;
        }
        os_log_info(_log, "menuForMenuKind=%ld targetDir=%{public}@", (long)menuKind, targetDir.path);

        NSDictionary *cfg = [self loadMenuConfigForce:NO];
        NSArray *items = [cfg[@"items"] isKindOfClass:[NSArray class]] ? cfg[@"items"] : nil;
        if (items.count == 0) {
            return nil;
        }

        NSString *layout = [cfg[@"menu_layout"] isKindOfClass:[NSString class]] ? cfg[@"menu_layout"] : @"submenu";
        NSString *submenuTitle = [cfg[@"submenu_title"] isKindOfClass:[NSString class]] ? cfg[@"submenu_title"] : @"新建文件";
        if (submenuTitle.length == 0) {
            submenuTitle = @"新建文件";
        }

        NSMenu *rootMenu = [[NSMenu alloc] initWithTitle:@""];
        NSMutableArray<NSDictionary<NSString *, NSString *> *> *menuActions = [NSMutableArray array];

        // Toolbar button opens the enabled types directly (no redundant nested "新建文件 ▶" submenu).
        if (isToolbar || [layout isEqualToString:@"flat"]) {
            for (id obj in items) {
                if (![obj isKindOfClass:[NSDictionary class]]) {
                    continue;
                }
                NSDictionary *entry = (NSDictionary *)obj;
                NSString *typeId = entry[@"id"];
                NSString *ext = entry[@"extension"];
                NSString *displayName = entry[@"display_name"];
                if (![typeId isKindOfClass:[NSString class]] || ![displayName isKindOfClass:[NSString class]]) {
                    continue;
                }

                NSString *title = isToolbar
                                      ? displayName
                                      : [NSString stringWithFormat:@"新建 %@", displayName];
                [menuActions addObject:@{
                    @"id": typeId,
                    @"dir": targetDir.path,
                    @"title": title,
                }];
                NSMenuItem *item = [[NSMenuItem alloc] initWithTitle:title
                                                              action:@selector(createNewFile:)
                                                       keyEquivalent:@""];
                item.target = self;
                // FIFinderSync XPC preserves integer tags reliably whereas representedObject
                // may be stripped when Finder invokes the action callback.
                item.tag = (NSInteger)menuActions.count;
                item.representedObject = typeId;
                item.image = [self iconForExtension:[ext isKindOfClass:[NSString class]] ? ext : @""];
                [rootMenu addItem:item];
            }
            _lastMenuActions = [menuActions copy];
            return rootMenu;
        }

        // Default context menu: collapsed into a clean submenu ("新建文件 ▶")
        NSMenu *subMenu = [[NSMenu alloc] initWithTitle:submenuTitle];
        for (id obj in items) {
            if (![obj isKindOfClass:[NSDictionary class]]) {
                continue;
            }
            NSDictionary *entry = (NSDictionary *)obj;
            NSString *typeId = entry[@"id"];
            NSString *ext = entry[@"extension"];
            NSString *displayName = entry[@"display_name"];
            if (![typeId isKindOfClass:[NSString class]] || ![displayName isKindOfClass:[NSString class]]) {
                continue;
            }

            [menuActions addObject:@{
                @"id": typeId,
                @"dir": targetDir.path,
                @"title": displayName,
            }];
            NSMenuItem *item = [[NSMenuItem alloc] initWithTitle:displayName
                                                          action:@selector(createNewFile:)
                                                   keyEquivalent:@""];
            item.target = self;
            item.tag = (NSInteger)menuActions.count;
            item.representedObject = typeId;
            item.image = [self iconForExtension:[ext isKindOfClass:[NSString class]] ? ext : @""];
            [subMenu addItem:item];
        }
        _lastMenuActions = [menuActions copy];

        NSMenuItem *parentItem = [[NSMenuItem alloc] initWithTitle:submenuTitle
                                                            action:nil
                                                     keyEquivalent:@""];
        parentItem.image = _submenuIcon;
        parentItem.submenu = subMenu;
        [rootMenu addItem:parentItem];
        return rootMenu;
    }
}

- (NSURL *)normalizeFileURL:(NSURL *)url {
    if (!url || !url.isFileURL) {
        return nil;
    }
    NSURL *resolved = url.filePathURL;
    return resolved ?: url;
}

- (NSURL *)resolveTargetDirectoryPreferContainer:(BOOL)preferContainer {
    FIFinderSyncController *ctrl = [FIFinderSyncController defaultController];
    NSURL *targeted = [self normalizeFileURL:ctrl.targetedURL];
    NSArray<NSURL *> *selected = ctrl.selectedItemURLs;

    if (!preferContainer && selected.count == 1) {
        NSURL *onlyItem = [self normalizeFileURL:selected.firstObject];
        BOOL isDir = NO;
        if (onlyItem &&
            [[NSFileManager defaultManager] fileExistsAtPath:onlyItem.path isDirectory:&isDir] &&
            isDir &&
            ![[NSWorkspace sharedWorkspace] isFilePackageAtPath:onlyItem.path]) {
            return onlyItem;
        }
    }

    if (targeted) {
        return targeted;
    }
    if (selected.count > 0) {
        NSURL *firstSelected = [self normalizeFileURL:selected.firstObject];
        if (firstSelected) {
            return [firstSelected URLByDeletingLastPathComponent];
        }
    }
    return nil;
}

- (IBAction)createNewFile:(id)sender {
    @autoreleasepool {
        if (![sender isKindOfClass:[NSMenuItem class]]) {
            os_log_error(_log, "createNewFile invoked with non-NSMenuItem sender: %{public}@", sender);
            return;
        }
        NSMenuItem *menuItem = (NSMenuItem *)sender;
        NSString *typeId = nil;
        NSString *dirPath = nil;

        // 1. Primary lookup via XPC-safe 1-based tag in _lastMenuActions.
        NSInteger idx = menuItem.tag - 1;
        if (idx >= 0 && (NSUInteger)idx < _lastMenuActions.count) {
            NSDictionary<NSString *, NSString *> *entry = _lastMenuActions[(NSUInteger)idx];
            typeId = entry[@"id"];
            dirPath = entry[@"dir"];
        }

        // 2. Fallback to representedObject if present.
        if (typeId.length == 0 && [menuItem.representedObject isKindOfClass:[NSString class]]) {
            typeId = (NSString *)menuItem.representedObject;
        }

        // 3. Fallback to matching title in _lastMenuActions.
        if (typeId.length == 0 && menuItem.title.length > 0) {
            for (NSDictionary<NSString *, NSString *> *entry in _lastMenuActions) {
                if ([entry[@"title"] isEqualToString:menuItem.title]) {
                    typeId = entry[@"id"];
                    if (dirPath.length == 0) {
                        dirPath = entry[@"dir"];
                    }
                    break;
                }
            }
        }

        if (typeId.length == 0) {
            os_log_error(_log,
                         "Could not resolve file type for menu click (tag=%ld, title=%{public}@, actions=%lu)",
                         (long)menuItem.tag,
                         menuItem.title ?: @"",
                         (unsigned long)_lastMenuActions.count);
            dispatch_async(dispatch_get_main_queue(), ^{
                NSBeep();
            });
            return;
        }

        if (dirPath.length == 0) {
            NSURL *targetDir = [self resolveTargetDirectoryPreferContainer:YES];
            dirPath = targetDir.path;
        }
        if (dirPath.length == 0) {
            os_log_error(_log, "Could not resolve target directory for Finder new file action (type=%{public}@)", typeId);
            dispatch_async(dispatch_get_main_queue(), ^{
                NSBeep();
            });
            return;
        }

        os_log_info(_log, "Creating file type=%{public}@ in dir=%{public}@", typeId, dirPath);

        char *errCStr = NULL;
        char *createdCStr = meno_ext_create_file(dirPath.UTF8String, typeId.UTF8String, &errCStr);
        if (createdCStr) {
            NSString *createdPath = [NSString stringWithUTF8String:createdCStr];
            meno_ext_free_string(createdCStr);
            os_log_info(_log, "Created file: %{public}@", createdPath);
        } else if (errCStr) {
            NSString *errMsg = [NSString stringWithUTF8String:errCStr];
            meno_ext_free_string(errCStr);
            os_log_error(_log, "Failed to create file in %{public}@: %{public}@", dirPath, errMsg);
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
