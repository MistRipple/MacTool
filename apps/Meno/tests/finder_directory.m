// Driven by `cargo test --test finder_directory`. Finder supplies these two URL lists over XPC.
#import <AppKit/AppKit.h>
#import <FinderSync/FinderSync.h>
#import <Foundation/Foundation.h>

@interface FixtureController : NSObject
@property (strong) NSURL *targetedURL;
@property (copy) NSArray<NSURL *> *selectedItemURLs;
@property (copy) NSSet<NSURL *> *directoryURLs;
+ (instancetype)defaultController;
@end
@implementation FixtureController
+ (instancetype)defaultController {
    static FixtureController *fixture;
    if (!fixture) fixture = [self new];
    return fixture;
}
@end

#define FIFinderSyncController FixtureController
#define main finder_extension_main
#import "../extension/MenoFinderSync.m"
#undef main
#undef FIFinderSyncController

static NSString *createdPath;
static NSString *fixtureRoot;

char *meno_ext_menu_config_json(void) {
    return strdup("{\"menu_layout\":\"flat\",\"items\":[{\"id\":\"txt\",\"extension\":\"txt\",\"display_name\":\"Text\"}]}");
}
char *meno_ext_create_file(const char *dir, const char *typeId, char **error) {
    NSString *parent = [NSString stringWithUTF8String:dir];
    NSCAssert([parent.stringByResolvingSymlinksInPath hasPrefix:[fixtureRoot stringByAppendingString:@"/"]], @"Unexpected destination %@", parent);
    createdPath = [parent stringByAppendingPathComponent:NSUUID.UUID.UUIDString];
    NSCAssert([[NSFileManager defaultManager] createFileAtPath:createdPath contents:nil attributes:nil], @"Unable to create test file");
    return strdup(createdPath.fileSystemRepresentation);
}
void meno_ext_free_string(char *ptr) { free(ptr); }

@interface FixtureExtension : MenoFinderSync @end
@implementation FixtureExtension
- (void)reloadWatchedDirectoriesForce:(BOOL)force {} // Never register watched directories.
- (NSString *)resolveConfigPath { return nil; }
@end

static void check(MenoFinderSync *ext, NSString *name, FIMenuKind kind, NSURL *target,
                  NSArray<NSURL *> *selection, NSURL *expected) {
    FixtureController *controller = [FixtureController defaultController];
    controller.targetedURL = target;
    controller.selectedItemURLs = selection;
    NSMenu *menu = [ext menuForMenuKind:kind];
    NSMenuItem *item = menu.itemArray.firstObject;
    if (!expected) {
        NSCAssert(!item.action, @"%@: unexpected creation action", name);
        return;
    }
    NSCAssert(item.action == @selector(createNewFile:), @"%@: missing creation action", name);
    for (int pass = 0; pass < 2; pass++) {
        // First take the cached tag route. Then simulate an action with only representedObject.
        if (pass == 1) item.tag = 0;
        createdPath = nil;
        [ext createNewFile:item];
        NSCAssert([createdPath.stringByDeletingLastPathComponent isEqualToString:expected.path],
                  @"%@ (%@): expected %@, got %@", name, pass ? @"fallback" : @"cached", expected.path, createdPath);
    }
}

static NSURL *makeDirectory(NSURL *parent, NSString *name) {
    NSURL *url = [parent URLByAppendingPathComponent:name isDirectory:YES];
    NSCAssert([[NSFileManager defaultManager] createDirectoryAtURL:url withIntermediateDirectories:NO attributes:nil error:nil], @"Unable to create %@", url);
    return url;
}

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        NSCAssert(argc == 2, @"Pass the test temporary directory");
        fixtureRoot = [NSString stringWithUTF8String:argv[1]].stringByResolvingSymlinksInPath;
        NSURL *folder = makeDirectory([NSURL fileURLWithPath:fixtureRoot], @"folder");
        NSURL *child = makeDirectory(folder, @"child");
        NSURL *package = makeDirectory(folder, @"Example.app");
        NSURL *contents = makeDirectory(package, @"Contents");
        NSURL *file = [folder URLByAppendingPathComponent:@"sample.txt" isDirectory:NO];
        NSCAssert([[NSFileManager defaultManager] createFileAtPath:file.path contents:nil attributes:nil], @"Unable to create sample");
        NSURL *link = [folder URLByAppendingPathComponent:@"linked-contents"];
        NSCAssert([[NSFileManager defaultManager] createSymbolicLinkAtURL:link withDestinationURL:contents error:nil], @"Unable to create symlink");

        FixtureExtension *ext = [FixtureExtension new];
        FIMenuKind items = FIMenuKindContextualMenuForItems;
        check(ext, @"background", FIMenuKindContextualMenuForContainer, folder, @[], folder);
        check(ext, @"toolbar with a selected folder", FIMenuKindToolbarItemMenu, folder, @[child], folder);
        check(ext, @"file", items, file, @[file], folder);
        check(ext, @"folder", items, child, @[child], child);
        check(ext, @"folder with container target", items, folder, @[child], child);
        check(ext, @"package", items, package, @[package], folder);
        check(ext, @"toolbar with package target", FIMenuKindToolbarItemMenu, package, @[package], folder);
        check(ext, @"background at package root", FIMenuKindContextualMenuForContainer, package, @[], nil);
        check(ext, @"multiple including folder", items, child, @[child, file], folder);
        check(ext, @"multiple with container target", items, folder, @[file, package], folder);
        check(ext, @"multiple without target", items, nil, @[child, file], folder);
        check(ext, @"file without selection", items, file, @[], folder);
        check(ext, @"folder without target", items, nil, @[child], child);
        check(ext, @"package contents", FIMenuKindContextualMenuForContainer, contents, @[], nil);
        check(ext, @"link into a package", items, link, @[link], nil);
        check(ext, @"multiple across parents", items, nil, @[file, contents], nil);
        check(ext, @"no target", items, nil, @[], nil);
        puts("Finder directory selection passed for cached and fallback actions");
    }
    return 0;
}
