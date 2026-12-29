// Puts a page in a window as the desktop does, and checks what `blood test` can't: that it loads, tells its height, stays
// where it is put, and leaves the wheel to what lies below it. Also that the buttons of a window follow the interface. Takes the port of server.py.
#import <AppKit/AppKit.h>
#import <WebKit/WebKit.h>
#include "../src/c/shell.h"

static int g_failed;

static void check(BOOL ok, NSString *what) {
    printf("%s  %s\n", ok ? "ok  " : "FAIL", what.UTF8String);
    if (!ok) g_failed++;
}

@interface Ground : NSView
@end
@implementation Ground
- (BOOL)isFlipped { return YES; }
- (BOOL)acceptsFirstResponder { return YES; }
@end

// As the delegate that `ui` gives its windows.
@interface Shell : NSObject <NSWindowDelegate>
@property(nonatomic) uint64_t shellHandle;
@end
@implementation Shell
@end

// Runs the app until an event starts with these words, and gives back what follows them.
static NSString *wait_for(NSString *words) {
    NSDate *end = [NSDate dateWithTimeIntervalSinceNow:30];
    static NSMutableArray<NSString *> *heard;
    if (!heard) heard = [NSMutableArray array];
    while (end.timeIntervalSinceNow > 0) {
        for (NSUInteger i = 0; i < heard.count; i++) {
            NSString *one = heard[i];
            if ([one hasPrefix:words]) { [heard removeObjectAtIndex:i]; return [one substringFromIndex:words.length]; }
        }
        uint8_t bytes[4096];
        uint64_t len = cowork_shell_next(bytes, sizeof bytes);
        if (len && len <= sizeof bytes) { [heard addObject:[[NSString alloc] initWithBytes:bytes length:len encoding:NSUTF8StringEncoding]]; continue; }
        NSEvent *event = [NSApp nextEventMatchingMask:NSEventMaskAny untilDate:[NSDate dateWithTimeIntervalSinceNow:0.02] inMode:NSDefaultRunLoopMode dequeue:YES];
        if (event) [NSApp sendEvent:event];
    }
    printf("heard instead: %s\n", [heard componentsJoinedByString:@" | "].UTF8String);
    return nil;
}

static BOOL inside(NSView *view, Class of) {
    for (; view; view = view.superview) if ([view isKindOfClass:of]) return YES;
    return NO;
}

// Who gets the wheel at this point. `at` is a time in seconds.
static NSView *wheel(NSWindow *win, NSPoint point, int dx, int dy, double at) {
    CGEventRef raw = CGEventCreateScrollWheelEvent(NULL, kCGScrollEventUnitPixel, 2, dy, dx);
    CGEventSetTimestamp(raw, (CGEventTimestamp)(at * 1e9));
    [NSApp postEvent:[NSEvent eventWithCGEvent:raw] atStart:YES];
    CFRelease(raw);
    NSEvent *event = [NSApp nextEventMatchingMask:NSEventMaskScrollWheel untilDate:[NSDate dateWithTimeIntervalSinceNow:1] inMode:NSDefaultRunLoopMode dequeue:YES];
    check(event && NSApp.currentEvent == event, @"the wheel event is the current one");
    return [win.contentView hitTest:point];
}

// The middle of a button of the window, from its top left corner.
static NSPoint middle_of(NSWindow *win, NSWindowButton kind) {
    NSButton *button = [win standardWindowButton:kind];
    NSRect r = [button convertRect:button.bounds toView:nil];
    return NSMakePoint(NSMidX(r), NSHeight(win.frame) - NSMidY(r));
}

static BOOL are_at(NSWindow *win, const NSPoint *usual, double scale) {
    for (NSUInteger i = 0; i < 3; i++) {
        NSPoint at = middle_of(win, i);
        if (fabs(at.x - usual[i].x * scale) > 0.6 || fabs(at.y - usual[i].y * scale) > 0.6) { printf("button %lu is at %g,%g\n", (unsigned long)i, at.x, at.y); return NO; }
    }
    return YES;
}

// The buttons of a window follow the size of the interface.
static void check_buttons(void) {
    NSWindowStyleMask mask = NSWindowStyleMaskTitled | NSWindowStyleMaskClosable | NSWindowStyleMaskMiniaturizable | NSWindowStyleMaskResizable | NSWindowStyleMaskFullSizeContentView;
    NSWindow *win = [[NSWindow alloc] initWithContentRect:NSMakeRect(80, 80, 700, 400) styleMask:mask backing:NSBackingStoreBuffered defer:NO];
    win.releasedWhenClosed = NO;
    win.toolbar = [[NSToolbar alloc] initWithIdentifier:@"buttons"];
    win.toolbarStyle = NSWindowToolbarStyleUnified;
    Shell *shell = [Shell new];
    shell.shellHandle = 6;
    win.delegate = shell;
    [win makeKeyAndOrderFront:nil];
    check(cowork_shell_adopt(6, 2, NULL, 0) == 1, @"a window with buttons is known");
    NSPoint usual[3] = { middle_of(win, 0), middle_of(win, 1), middle_of(win, 2) };
    cowork_shell_buttons(2, 1.6);
    check(are_at(win, usual, 1.6), @"the buttons of a window move with a larger interface");
    [win setContentSize:NSMakeSize(820, 460)];
    check(are_at(win, usual, 1.6), @"and stay there when the window gets another size");
    win.title = @"Another title";
    [NSRunLoop.currentRunLoop runMode:NSDefaultRunLoopMode beforeDate:[NSDate dateWithTimeIntervalSinceNow:0.05]];
    check(are_at(win, usual, 1.6), @"or another title");
    cowork_shell_buttons(2, 0.8);
    check(are_at(win, usual, 0.8), @"a smaller interface brings them closer");
    cowork_shell_buttons(2, 1);
    check(are_at(win, usual, 1) && NSEqualSizes([win standardWindowButton:0].frame.size, [win standardWindowButton:0].bounds.size), @"and the usual one puts them back");
    cowork_shell_forget(2);
    [win close];
}

int main(int argc, char **argv) {
    @autoreleasepool {
        if (argc < 2) return 2;
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
        [NSApp finishLaunching];
        NSWindow *win = [[NSWindow alloc] initWithContentRect:NSMakeRect(80, 80, 800, 600) styleMask:NSWindowStyleMaskTitled backing:NSBackingStoreBuffered defer:NO];
        win.releasedWhenClosed = NO;
        win.title = @"Pages";
        win.contentView = [NSView new];
        Ground *ground = [[Ground alloc] initWithFrame:win.contentView.bounds];
        [win.contentView addSubview:ground];
        [win makeKeyAndOrderFront:nil];
        Shell *shell = [Shell new];
        shell.shellHandle = 5;
        win.delegate = shell;
        check(cowork_shell_adopt(5, 1, NULL, 0) == 1, @"the window is known");

        const char *theme = "{\"appearance\":\"dark\",\"variables\":{\"--background\":\"#112233\"}}", *ground_color = "#112233";
        NSString *url = [NSString stringWithFormat:@"http://127.0.0.1:%s/cowork/html-render/hr-0123456789abcdef-html?renderToken=k#cowork-contain-scroll", argv[1]];
        const uint8_t *address = (const uint8_t *)url.UTF8String;
        check(cowork_shell_page_open(1, 7, address, strlen(url.UTF8String), (const uint8_t *)theme, strlen(theme), (const uint8_t *)ground_color, 7) == 1, @"a page opens");
        check(cowork_shell_page_open(1, 7, address, strlen(url.UTF8String), (const uint8_t *)theme, strlen(theme), (const uint8_t *)ground_color, 7) == 0, @"its number opens only once");
        NSView *box = win.contentView.subviews.lastObject;
        check(box != ground && box.hidden, @"it is out of sight before it has a place");
        double place[9] = { 100, -300, 600, 1207, 0, 0, 800, 600, 1 };
        cowork_shell_page_place(1, 7, place, 9);
        check(!box.hidden && NSEqualRects(box.frame, NSMakeRect(100, 0, 600, 600)), @"the box ends where the window does");
        NSView *web = box.subviews.firstObject;
        check(NSEqualRects(web.frame, NSMakeRect(0, -300, 600, 1207)), @"the page keeps its full height inside of the box");

        check(wait_for(@"page\n1\n7\nloaded") != nil, @"it loads");
        NSString *tall = nil;
        for (int i = 0; i < 6 && ![tall isEqualToString:@"1207"]; i++) { NSString *next = wait_for(@"page\n1\n7\nsize\n"); if (!next) break; tall = next; }
        check([tall isEqualToString:@"1207"], [NSString stringWithFormat:@"WebGL draws, the theme arrives and the network is closed (%@ of 1207)", tall]);

        NSPoint middle = NSMakePoint(400, 300);
        check(inside([win.contentView hitTest:middle], WKWebView.class), @"the pointer reaches the page");
        check(wheel(win, middle, 0, -40, 100.0) == ground, @"the wheel goes to the chat");
        check(wheel(win, middle, -60, -5, 100.05) == ground, @"and stays with it for the whole gesture");
        check(inside(wheel(win, middle, -60, -5, 101.0), WKWebView.class), @"a sideways gesture is for the page");
        check(inside(wheel(win, middle, 0, -40, 101.05), WKWebView.class), @"and stays with it");
        check(wheel(win, middle, 0, 40, 102.0) == ground, @"the next one goes to the chat again");

        [win makeFirstResponder:web];
        double nowhere[9] = { 100, -2000, 600, 1207, 0, 0, 800, 600, 1 };
        cowork_shell_page_place(1, 7, nowhere, 9);
        check(box.hidden && win.firstResponder == ground, @"out of sight it hides and gives the keyboard back");
        double large[9] = { 50, 20, 300, 200, 0, 0, 400, 300, 2 };
        cowork_shell_page_place(1, 7, large, 9);
        check(!box.hidden && NSEqualRects(box.frame, NSMakeRect(100, 160, 600, 400)) && ((WKWebView *)web).pageZoom == 2, @"a larger interface makes the page larger");
        cowork_shell_page_close(1, 7);
        check(!box.superview && win.contentView.subviews.count == 1, @"closing takes it away");
        check(cowork_shell_page_open(1, 8, address, strlen(url.UTF8String), (const uint8_t *)theme, strlen(theme), (const uint8_t *)ground_color, 7) == 1, @"another page opens");
        check(wait_for(@"page\n1\n8\nloaded") != nil, @"and loads with the rules of the first");
        cowork_shell_forget(1);
        check(win.contentView.subviews.count == 1, @"a window that goes takes its pages along");
        check_buttons();
    }
    @autoreleasepool {
        NSData *photo = argc > 2 ? [NSData dataWithContentsOfFile:@(argv[2])] : nil;
        NSMutableData *room = [NSMutableData dataWithLength:1 << 20];
        uint64_t len = cowork_shell_photo(photo.bytes, photo.length, room.mutableBytes, room.length);
        NSBitmapImageRep *made = [NSBitmapImageRep imageRepWithData:[room subdataWithRange:NSMakeRange(0, len)]];
        check(len > 100 && memcmp(room.bytes, "\xff\xd8", 2) == 0 && made.pixelsWide == 64 && made.pixelsHigh == 48, @"a photo of a phone becomes a JPEG");
        check(cowork_shell_photo((const uint8_t *)"nothing", 7, room.mutableBytes, room.length) == 0, @"what isn't a photo stays out");
    }
    if (g_failed) printf("%d failed\n", g_failed); else printf("All of it works.\n");
    return g_failed ? 1 : 0;
}
