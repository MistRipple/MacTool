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
}

- (instancetype)init {
    self = [super init];
    if (self) {
        _log = os_log_create("dev.meno.app.finder-sync", "FinderSync");
        _configPath = [self resolveConfigPath];
        _iconCache = [[NSCache alloc] init];
        _iconCache.countLimit = 48;

        NSImage *sym = [NSImage imageWithSystemSymbolName:@"doc.badge.plus"
                                 accessibilityDescription:@"新建文件"];
        if (sym) {
            _submenuIcon = [sym copy];
            _submenuIcon.size = NSMakeSize(16.0, 16.0);
        }

        [self reloadWatchedDirectoriesForce:YES];

        [[NSDistributedNotificationCenter defaultCenter]
            addObserver:self
               selector:@selector(handleConfigChanged:)
                   name:kMenoConfigChangedNotification
                 object:nil
     suspensionBehavior:NSNotificationSuspensionBehaviorDeliverImmediately];
    }
    return self;
}

- (void)dealloc {
    [[NSDistributedNotificationCenter defaultCenter] removeObserver:self];
}

- (NSString *)resolveConfigPath {
    NSString *home = NSHomeDirectory();
    NSRange containerRange = [home rangeOfString:@"/Library/Containers/"];
    if (containerRange.location != NSNotFound) {
        home = [home substringToIndex:containerRange.location];
    }
    return [home stringByAppendingPathComponent:@"Library/Application Support/Meno/config.json"];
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

        NSMutableSet<NSURL *> *urls = [NSMutableSet set];
        for (id item in paths) {
            if ([item isKindOfClass:[NSString class]] && [(NSString *)item length] > 0) {
                NSURL *url = [NSURL fileURLWithPath:(NSString *)item];
                if (url) {
                    [urls addObject:url];
                }
            }
        }
        if (urls.count == 0) {
            [urls addObject:[NSURL fileURLWithPath:@"/"]];
        }

        [FIFinderSyncController defaultController].directoryURLs = urls;
    }
}

- (void)handleConfigChanged:(NSNotification *)notification {
    (void)notification;
    dispatch_async(dispatch_get_main_queue(), ^{
        [self reloadWatchedDirectoriesForce:YES];
    });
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

- (NSMenu *)menuForMenuKind:(FIMenuKind)menuKind {
    if (menuKind != FIMenuKindContextualMenuForContainer &&
        menuKind != FIMenuKindContextualMenuForItems &&
        menuKind != FIMenuKindToolbarItemMenu) {
        return nil;
    }

    @autoreleasepool {
        // Avoid offering "New File" inside read-only folders (e.g. /System or read-only DMG mounts).
        NSURL *targetDir = [self resolveTargetDirectory];
        if (targetDir.path.length > 0 && access(targetDir.path.fileSystemRepresentation, W_OK) != 0) {
            return nil;
        }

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

        if ([layout isEqualToString:@"flat"]) {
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

                NSString *title = [NSString stringWithFormat:@"新建 %@", displayName];
                NSMenuItem *item = [[NSMenuItem alloc] initWithTitle:title
                                                              action:@selector(createNewFile:)
                                                       keyEquivalent:@""];
                item.target = self;
                item.representedObject = typeId;
                item.image = [self iconForExtension:[ext isKindOfClass:[NSString class]] ? ext : @""];
                [rootMenu addItem:item];
            }
            return rootMenu;
        }

        // Default: collapsed into a clean submenu ("新建文件 ▶")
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

            NSMenuItem *item = [[NSMenuItem alloc] initWithTitle:displayName
                                                          action:@selector(createNewFile:)
                                                   keyEquivalent:@""];
            item.target = self;
            item.representedObject = typeId;
            item.image = [self iconForExtension:[ext isKindOfClass:[NSString class]] ? ext : @""];
            [subMenu addItem:item];
        }

        NSMenuItem *parentItem = [[NSMenuItem alloc] initWithTitle:submenuTitle
                                                            action:nil
                                                     keyEquivalent:@""];
        parentItem.image = _submenuIcon;
        parentItem.submenu = subMenu;
        [rootMenu addItem:parentItem];
        return rootMenu;
    }
}

- (NSURL *)resolveTargetDirectory {
    FIFinderSyncController *ctrl = [FIFinderSyncController defaultController];
    NSURL *targeted = ctrl.targetedURL;
    NSArray<NSURL *> *selected = ctrl.selectedItemURLs;

    if (selected.count == 1) {
        NSURL *onlyItem = selected.firstObject;
        BOOL isDir = NO;
        if (onlyItem.isFileURL &&
            [[NSFileManager defaultManager] fileExistsAtPath:onlyItem.path isDirectory:&isDir] &&
            isDir &&
            ![[NSWorkspace sharedWorkspace] isFilePackageAtPath:onlyItem.path]) {
            return onlyItem;
        }
    }

    if (targeted.isFileURL) {
        return targeted;
    }
    if (selected.count > 0 && selected.firstObject.isFileURL) {
        return [selected.firstObject URLByDeletingLastPathComponent];
    }
    return nil;
}

- (IBAction)createNewFile:(id)sender {
    @autoreleasepool {
        if (![sender isKindOfClass:[NSMenuItem class]]) {
            return;
        }
        NSMenuItem *menuItem = (NSMenuItem *)sender;
        NSString *typeId = [menuItem.representedObject isKindOfClass:[NSString class]]
                               ? (NSString *)menuItem.representedObject
                               : nil;
        if (typeId.length == 0) {
            return;
        }

        NSURL *targetDir = [self resolveTargetDirectory];
        if (!targetDir.path.length) {
            os_log_error(_log, "Could not resolve target directory for Finder new file action");
            return;
        }

        char *errCStr = NULL;
        char *createdCStr = meno_ext_create_file(targetDir.path.UTF8String, typeId.UTF8String, &errCStr);
        if (createdCStr) {
            NSString *createdPath = [NSString stringWithUTF8String:createdCStr];
            meno_ext_free_string(createdCStr);
            if (createdPath.length > 0) {
                NSURL *createdURL = [NSURL fileURLWithPath:createdPath];
                dispatch_async(dispatch_get_main_queue(), ^{
                    [[NSWorkspace sharedWorkspace] activateFileViewerSelectingURLs:@[createdURL]];
                });
            }
        } else if (errCStr) {
            NSString *errMsg = [NSString stringWithUTF8String:errCStr];
            meno_ext_free_string(errCStr);
            os_log_error(_log, "Failed to create file in %{public}@: %{public}@", targetDir.path, errMsg);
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
