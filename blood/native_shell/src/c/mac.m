// See shell.h. `ui` owns the application object, its delegate and the windows, and pumps the events.
#import <AppKit/AppKit.h>
#import <ImageIO/ImageIO.h>
#import <QuartzCore/QuartzCore.h>
#import <UserNotifications/UserNotifications.h>
#import <objc/runtime.h>
#include "mac.h"
#include "mark.h"
#include "shell.h"

static CoworkQueue g_queue;
static __weak NSWindow *g_windows[COWORK_WINDOWS];

uint64_t cowork_shell_next(uint8_t *out, size_t cap) { return cowork_take(&g_queue, out, cap); }

static NSWindow *window_at(uint64_t window) { return window < COWORK_WINDOWS ? g_windows[window] : nil; }

NSWindow *cowork_window_at(uint64_t window) { return window_at(window); }

void cowork_shell_tell(const char *kind, uint64_t window, const void *rest, size_t len) { cowork_push(&g_queue, kind, window, rest, len); }

static uint64_t number_of(NSWindow *win) {
    for (uint64_t i = 0; i < COWORK_WINDOWS; i++) if (win && g_windows[i] == win) return i;
    return COWORK_WINDOWS;
}

// Files that are dropped. A picture that another app drags without a file comes as a PNG.

static BOOL has_files(id<NSDraggingInfo> info) {
    return [info.draggingPasteboard canReadObjectForClasses:@[ NSURL.class ] options:@{ NSPasteboardURLReadingFileURLsOnlyKey : @YES }];
}

static NSDragOperation offered(id<NSDraggingInfo> info) {
    BOOL takes = has_files(info) || [info.draggingPasteboard availableTypeFromArray:@[ NSPasteboardTypePNG, NSPasteboardTypeTIFF ]] != nil;
    return takes && (info.draggingSourceOperationMask & NSDragOperationCopy) ? NSDragOperationCopy : NSDragOperationNone;
}

// `ui` draws in the whole of the content view.
static void drag_at(id<NSDraggingInfo> info, int again) {
    NSWindow *win = info.draggingDestinationWindow;
    NSView *root = win.contentView;
    if (!root) return;
    NSRect box = root.bounds;
    NSPoint at = [root convertPoint:info.draggingLocation fromView:nil];
    double y = root.isFlipped ? at.y - NSMinY(box) : NSMaxY(box) - at.y;
    cowork_push_at(&g_queue, number_of(win), at.x - NSMinX(box), y, NSWidth(box), NSHeight(box), again);
}

static NSDragOperation drag_entered(id self, SEL _cmd, id<NSDraggingInfo> info) {
    (void)self; (void)_cmd;
    NSDragOperation op = offered(info);
    if (op != NSDragOperationNone) {
        cowork_push(&g_queue, "hover", number_of(info.draggingDestinationWindow), "1", 1);
        drag_at(info, 1);
    }
    return op;
}

static NSDragOperation drag_updated(id self, SEL _cmd, id<NSDraggingInfo> info) {
    (void)self; (void)_cmd;
    NSDragOperation op = offered(info);
    if (op != NSDragOperationNone) drag_at(info, 0);
    return op;
}

static void drag_exited(id self, SEL _cmd, id<NSDraggingInfo> info) {
    (void)self; (void)_cmd;
    cowork_push(&g_queue, "hover", number_of(info.draggingDestinationWindow), "0", 1);
}

static BOOL drag_prepare(id self, SEL _cmd, id<NSDraggingInfo> info) {
    (void)self; (void)_cmd;
    return offered(info) != NSDragOperationNone;
}

static NSData *paths_of(NSArray<NSURL *> *urls) {
    NSMutableData *all = [NSMutableData data];
    for (NSURL *url in urls) {
        const char *path = url.fileURL ? url.filePathURL.path.UTF8String : NULL;
        if (!path) continue;
        if (all.length) [all appendBytes:"" length:1];
        [all appendBytes:path length:strlen(path)];
    }
    return all;
}

static BOOL drag_perform(id self, SEL _cmd, id<NSDraggingInfo> info) {
    (void)self; (void)_cmd;
    @autoreleasepool {
        uint64_t window = number_of(info.draggingDestinationWindow);
        cowork_push(&g_queue, "hover", window, "0", 1);
        NSPasteboard *board = info.draggingPasteboard;
        if (has_files(info)) {
            NSData *paths = paths_of([board readObjectsForClasses:@[ NSURL.class ] options:@{ NSPasteboardURLReadingFileURLsOnlyKey : @YES }]);
            if (!paths.length) return NO;
            drag_at(info, 1);
            cowork_push(&g_queue, "drop", window, paths.bytes, paths.length);
        } else {
            NSData *png = [board dataForType:NSPasteboardTypePNG];
            NSData *tiff = png ? nil : [board dataForType:NSPasteboardTypeTIFF];
            if (tiff) png = [[NSBitmapImageRep imageRepWithData:tiff] representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
            if (!png.length) return NO;
            drag_at(info, 1);
            cowork_push(&g_queue, "image", window, png.bytes, png.length);
        }
        [NSApp activateIgnoringOtherApps:YES];
        [info.draggingDestinationWindow makeKeyWindow];
        return YES;
    }
}

// AppKit hands the messages of a drag on to the window's delegate when that has them. The window keeps its own class:
// AppKit looks up properties of the title bar by class, and aborts at the first layout when the class was swapped.
static void take_drops(NSWindow *win) {
    Class to = object_getClass(win.delegate);
    class_addMethod(to, @selector(draggingEntered:), (IMP)drag_entered, "Q@:@");
    class_addMethod(to, @selector(draggingUpdated:), (IMP)drag_updated, "Q@:@");
    class_addMethod(to, @selector(draggingExited:), (IMP)drag_exited, "v@:@");
    class_addMethod(to, @selector(prepareForDragOperation:), (IMP)drag_prepare, "B@:@");
    class_addMethod(to, @selector(performDragOperation:), (IMP)drag_perform, "B@:@");
    [win registerForDraggedTypes:@[ NSPasteboardTypeFileURL, NSPasteboardTypePNG, NSPasteboardTypeTIFF ]];
}

static BOOL g_leaving;
static __weak NSWindow *g_leaving_window;
static id g_exit_watch;
static void (*g_fail_exit)(id, SEL, NSWindow *);

static void stop_leaving(void) {
    id watch = g_exit_watch;
    g_leaving = NO;
    g_leaving_window = nil;
    g_exit_watch = nil;
    if (watch) [NSNotificationCenter.defaultCenter removeObserver:watch];
}

static void failed_exit_full_screen(id self, SEL _cmd, NSWindow *win) {
    if (win && win == g_leaving_window) stop_leaving();
    if (g_fail_exit) g_fail_exit(self, _cmd, win);
}

// `ui` gives closing a window and quitting the app the same message. An app of macOS lives on without its window, so
// closing window 0 comes as an event of its own, and what reaches `ui` is only a wish to quit.
static BOOL should_close(id self, SEL _cmd, NSWindow *win) {
    (void)self; (void)_cmd;
    if (!(win.styleMask & NSWindowStyleMaskFullScreen)) {
        cowork_push(&g_queue, "close", number_of(win), "", 0);
        return NO;
    }
    // Hiding a window that fills the screen would leave its empty space behind, so it gets small first.
    if (g_leaving && g_leaving_window == win) return NO;
    stop_leaving();
    g_leaving = YES;
    g_leaving_window = win;
    g_exit_watch = [NSNotificationCenter.defaultCenter addObserverForName:NSWindowDidExitFullScreenNotification object:win queue:nil usingBlock:^(NSNotification *note) {
        stop_leaving();
        cowork_push(&g_queue, "close", number_of(note.object), "", 0);
    }];
    [win toggleFullScreen:nil];
    return NO;
}

static BOOL (*g_reopen)(id, SEL, NSApplication *, BOOL);

static BOOL should_reopen(id self, SEL _cmd, NSApplication *app, BOOL showing) {
    if (!showing) cowork_push(&g_queue, "reopen", 0, "", 0);
    return g_reopen(self, _cmd, app, showing);
}

// Gives this object a class that answers one message itself.
static void answer(id object, SEL message, IMP with, const char *name) {
    Class base = object_getClass(object);
    Method old = class_getInstanceMethod(base, message);
    if (!old || !strcmp(class_getName(base), name)) return;
    Class made = objc_getClass(name);
    if (!made) {
        made = objc_allocateClassPair(base, name, 0);
        if (!made) return;
        class_addMethod(made, message, with, method_getTypeEncoding(old));
        objc_registerClassPair(made);
    }
    if (class_getSuperclass(made) == base) object_setClass(object, made);
}

static void keep_app_open(NSWindow *win) {
    id delegate = win.delegate;
    SEL fail_exit = @selector(windowDidFailToExitFullScreen:);
    if (delegate) {
        Class base = object_getClass(delegate);
        if (strcmp(class_getName(base), "CoworkWindowDelegate") != 0 && !g_fail_exit && class_getInstanceMethod(base, fail_exit)) {
            g_fail_exit = (void (*)(id, SEL, NSWindow *))[delegate methodForSelector:fail_exit];
        }
        answer(delegate, @selector(windowShouldClose:), (IMP)should_close, "CoworkWindowDelegate");
        Class made = object_getClass(delegate);
        if (!strcmp(class_getName(made), "CoworkWindowDelegate")) {
            class_addMethod(made, fail_exit, (IMP)failed_exit_full_screen, "v@:@");
        }
    }
    SEL reopen = @selector(applicationShouldHandleReopen:hasVisibleWindows:);
    id app = NSApp.delegate;
    if (!g_reopen && [app respondsToSelector:reopen]) {
        g_reopen = (BOOL (*)(id, SEL, NSApplication *, BOOL))[app methodForSelector:reopen];
        answer(app, reopen, (IMP)should_reopen, "CoworkAppDelegate");
    }
}

// macOS shows no alert of the app that is in front unless its delegate says so, and `ui.desktop` has one that doesn't.
// The user may be on another screen of the app, and the alert that Settings sends as a test always comes in front.
static void show_alert(id self, SEL _cmd, UNUserNotificationCenter *center, UNNotification *alert, void (^then)(UNNotificationPresentationOptions)) {
    (void)self; (void)_cmd; (void)center; (void)alert;
    then(UNNotificationPresentationOptionBanner | UNNotificationPresentationOptionList | UNNotificationPresentationOptionSound);
}

static void show_alerts_in_front(void) {
    Class delegate = objc_getClass("BloodDesktopNotifDelegate");
    if (delegate) class_addMethod(delegate, @selector(userNotificationCenter:willPresentNotification:withCompletionHandler:), (IMP)show_alert, "v@:@@@?");
}

// When a file dialog or one of our windows goes away, AppKit leaves the app with no window that takes keys until the
// user clicks one. The window that had them before gets them back, or else the one in front. A file dialog also takes
// over whether that window is light or dark.
static __weak NSWindow *g_writing;

static BOOL can_write(NSWindow *win) { return number_of(win) < COWORK_WINDOWS && win.visible && !win.miniaturized; }

static void give_keys_back(NSWindow *gone, int tries) {
    if (!NSApp.active || NSApp.modalWindow || NSApp.keyWindow.visible) return;
    if (gone.visible) {
        if (tries > 0) dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 50 * NSEC_PER_MSEC), dispatch_get_main_queue(), ^{ give_keys_back(gone, tries - 1); });
        return;
    }
    NSWindow *next = can_write(g_writing) ? g_writing : nil;
    for (NSWindow *win in NSApp.orderedWindows) if (!next && can_write(win)) next = win;
    [next makeKeyAndOrderFront:nil];
}

static void follow_keys(void) {
    static BOOL following;
    if (following) return;
    following = YES;
    NSNotificationCenter *center = NSNotificationCenter.defaultCenter;
    [center addObserverForName:NSWindowDidBecomeKeyNotification object:nil queue:nil usingBlock:^(NSNotification *note) {
        NSWindow *win = note.object;
        if (number_of(win) < COWORK_WINDOWS) g_writing = win;
        else if ([win isKindOfClass:NSSavePanel.class]) win.appearance = g_writing.appearance;
    }];
    [center addObserverForName:NSWindowDidResignKeyNotification object:nil queue:nil usingBlock:^(NSNotification *note) {
        NSWindow *win = note.object;
        if (number_of(win) < COWORK_WINDOWS || [win isKindOfClass:NSSavePanel.class]) dispatch_async(dispatch_get_main_queue(), ^{ give_keys_back(win, 20); });
    }];
    if (number_of(NSApp.keyWindow) < COWORK_WINDOWS) g_writing = NSApp.keyWindow;
}

// The buttons that close, minimize and zoom a window. macOS only knows one size for them, so when the interface is larger or
// smaller than usual, they are stretched and moved to where that size of the title bar has them. A button that is stretched by
// its bounds still draws, lights up and takes clicks itself. In full screen they are in a bar of the system and stay as they are.

typedef struct {
    double scale;       // 0 until the interface has another size than usual
    BOOL known;
    NSRect usual[3];    // where macOS puts them, from the top left corner of the window. Only right when `known`
    BOOL away;          // in full screen, or on the way there
} CoworkButtons;

static CoworkButtons g_buttons[COWORK_WINDOWS];

static NSButton *button_of(NSWindow *win, int i) {
    static const NSWindowButton kinds[3] = { NSWindowCloseButton, NSWindowMiniaturizeButton, NSWindowZoomButton };
    return [win standardWindowButton:kinds[i]];
}

static BOOL is_near(NSRect a, NSRect b) {
    return fabs(a.origin.x - b.origin.x) < 0.01 && fabs(a.origin.y - b.origin.y) < 0.01 && fabs(a.size.width - b.size.width) < 0.01 && fabs(a.size.height - b.size.height) < 0.01;
}

static void put_buttons(NSWindow *win, const CoworkButtons *b, double scale) {
    BOOL moved = NO;
    double dot = win.backingScaleFactor, size = scale;
    // Before macOS 26 a button that has less than two pixels to a point draws the picture for two, and cuts it off. That is
    // every smaller one, and on a screen that isn't Retina the larger ones too. Those keep their size and only move.
    if (size * dot < 2) { if (@available(macOS 26.0, *)) {} else size = 1; }
    for (int i = 0; i < 3; i++) {
        NSButton *button = button_of(win, i);
        NSView *bar = button.superview;
        if (!bar) return;
        // Whole pixels, or the edge of the picture in it is cut off.
        NSRect usual = b->usual[i];
        CGFloat w = ceil(usual.size.width * size * dot - 0.01) / dot, h = ceil(usual.size.height * size * dot - 0.01) / dot;
        CGFloat x = round((NSMidX(usual) * scale - w / 2) * dot) / dot, y = round((NSMidY(usual) * scale - h / 2) * dot) / dot;
        NSRect to = NSMakeRect(x, bar.isFlipped ? y : NSHeight(bar.bounds) - y - h, w, h);
        NSSize inner = NSMakeSize(w / size, h / size);
        if (is_near(button.frame, to) && fabs(button.bounds.size.width - inner.width) < 0.01 && fabs(button.bounds.size.height - inner.height) < 0.01) continue;
        button.frame = to;
        [button setBoundsSize:inner];
        moved = YES;
    }
    // The frame of the window tells the buttons when the pointer is over them, and only looks for their places here.
    if (moved) for (NSView *view = button_of(win, 0); view; view = view.superview) [view updateTrackingAreas];
}

static void fit_buttons(NSWindow *win) {
    uint64_t window = number_of(win);
    if (window == COWORK_WINDOWS) return;
    CoworkButtons *b = &g_buttons[window];
    if (b->scale == 0 || b->away) return;
    for (int i = 0; i < 3 && !b->known; i++) {
        NSButton *button = button_of(win, i);
        if (!button.superview) return;
        b->usual[i] = [button convertRect:button.bounds toView:nil];
        b->usual[i].origin.y = NSHeight(win.frame) - NSMaxY(b->usual[i]);
    }
    b->known = YES;
    put_buttons(win, b, b->scale);
}

// macOS puts the buttons back when it lays out a title bar, such as for a new title, and tells nobody.
static void look_at_buttons(CFRunLoopObserverRef observer, CFRunLoopActivity activity, void *info) {
    (void)observer; (void)activity; (void)info;
    for (int i = 0; i < COWORK_WINDOWS; i++) if (g_buttons[i].scale != 0) fit_buttons(g_windows[i]);
}

static void follow_buttons(void) {
    static BOOL following;
    if (following) return;
    following = YES;
    // Just before what changed reaches the screen, which has the number 2000000.
    CFRunLoopObserverRef observer = CFRunLoopObserverCreate(NULL, kCFRunLoopBeforeWaiting | kCFRunLoopExit, true, 1999000, look_at_buttons, NULL);
    CFRunLoopAddObserver(CFRunLoopGetMain(), observer, kCFRunLoopCommonModes);
    CFRelease(observer);
    NSNotificationCenter *center = NSNotificationCenter.defaultCenter;
    [center addObserverForName:NSWindowDidResizeNotification object:nil queue:nil usingBlock:^(NSNotification *note) { fit_buttons(note.object); }];
    [center addObserverForName:NSWindowWillEnterFullScreenNotification object:nil queue:nil usingBlock:^(NSNotification *note) {
        uint64_t window = number_of(note.object);
        if (window == COWORK_WINDOWS) return;
        if (g_buttons[window].known) put_buttons(note.object, &g_buttons[window], 1);
        g_buttons[window].away = YES;
    }];
    void (^back)(NSNotification *) = ^(NSNotification *note) {
        uint64_t window = number_of(note.object);
        if (window == COWORK_WINDOWS) return;
        g_buttons[window].away = NO;
        fit_buttons(note.object);
    };
    [center addObserverForName:NSWindowDidExitFullScreenNotification object:nil queue:nil usingBlock:back];
    // `ui` posts this one when a window can not fill the screen after all.
    [center addObserverForName:@"BloodUiWindowDidFailToEnterFullScreenNotification" object:nil queue:nil usingBlock:back];
}

// Dragging an edge. AppKit follows the mouse in a loop of its own until the button goes up. No turn of the app runs in it,
// so the window would show its old picture, with bare ground where it grew. AppKit still decides where a drag of an edge
// begins. Its loop then ends at once, and the window follows the mouse here, between the turns of the app.

typedef struct {
    __weak NSWindow *win;
    NSRect from;     // where the window was
    NSPoint grip;    // where the mouse was, on the screen
    int h, v;        // -1 for the left or bottom edge, 1 for the right or top one, 0 for neither
    BOOL held;       // the window has a new size, which waits for its picture
} CoworkEdge;

static CoworkEdge g_edge;
// The last press of the button: in which window, and where on the screen.
static __weak NSWindow *g_pressed;
static NSPoint g_press;

// How far an edge reaches into the window, and a corner along an edge.
static const CGFloat EDGE = 8, CORNER = 24;
// Marks the release that ends AppKit's loop, to tell it from one by the user.
static const NSInteger OUR_RELEASE = 0x436f77;

static NSPoint mouse_of(NSEvent *event) {
    CGEventRef raw = event.CGEvent;
    if (raw && event.window) return CGEventGetUnflippedLocation(raw);
    return NSEvent.mouseLocation;
}

static NSCursor *edge_cursor(int h, int v) {
    if (@available(macOS 15.0, *)) {
        NSCursorFrameResizePosition at = (h < 0 ? NSCursorFrameResizePositionLeft : h > 0 ? NSCursorFrameResizePositionRight : 0) |
            (v < 0 ? NSCursorFrameResizePositionBottom : v > 0 ? NSCursorFrameResizePositionTop : 0);
        return [NSCursor frameResizeCursorFromPosition:at inDirections:NSCursorFrameResizeDirectionsAll];
    }
    return h ? NSCursor.resizeLeftRightCursor : NSCursor.resizeUpDownCursor;
}

static void end_loop_of(NSWindow *win, NSEvent *event) {
    [NSApp postEvent:[NSEvent mouseEventWithType:NSEventTypeLeftMouseUp location:event.locationInWindow modifierFlags:0 timestamp:event.timestamp
                                    windowNumber:win.windowNumber context:nil eventNumber:OUR_RELEASE clickCount:1 pressure:0] atStart:YES];
}

static void edge_begins(NSWindow *win) {
    NSEvent *event = NSApp.currentEvent;
    if (number_of(win) == COWORK_WINDOWS || (win.styleMask & NSWindowStyleMaskFullScreen)) return;
    // Zooming a window is a live resize too, and a double click on an edge moves it out to the end of the screen.
    // AppKit waits for the first step of the mouse before it begins, and by then that step is the current event.
    if ((event.type != NSEventTypeLeftMouseDown && event.type != NSEventTypeLeftMouseDragged) || g_pressed != win || event.clickCount > 1) return;
    if (g_edge.win == win) { end_loop_of(win, event); return; }
    NSRect from = win.frame;
    NSPoint grip = g_press;
    CGFloat left = grip.x - NSMinX(from), right = NSMaxX(from) - grip.x, bottom = grip.y - NSMinY(from), top = NSMaxY(from) - grip.y;
    CGFloat across = MIN(left, right), along = MIN(bottom, top);
    if (MIN(across, along) > EDGE) return;
    int h = across <= along || across <= CORNER ? (left < right ? -1 : 1) : 0;
    int v = along < across || along <= CORNER ? (bottom < top ? -1 : 1) : 0;
    g_edge = (CoworkEdge){ .win = win, .from = from, .grip = grip, .h = h, .v = v };
    end_loop_of(win, event);
}

// Where the window goes for the mouse. The edges across from the ones that move stay, and with Option they mirror them.
static NSRect edge_frame(const CoworkEdge *e, NSWindow *win, NSPoint mouse, BOOL both) {
    NSRect r = e->from;
    NSSize least = win.minSize, most = win.maxSize, inner = [win frameRectForContentRect:(NSRect){ .size = win.contentMinSize }].size;
    CGFloat times = both ? 2 : 1;
    CGFloat w = NSWidth(r) + e->h * (mouse.x - e->grip.x) * times, h = NSHeight(r) + e->v * (mouse.y - e->grip.y) * times;
    // The menu bar and the Dock stay free, as in AppKit's own loop.
    if (e->v && win.screen) {
        NSRect free = win.screen.visibleFrame;
        CGFloat above = MAX(0, NSMaxY(free) - NSMaxY(r)), below = MAX(0, NSMinY(r) - NSMinY(free));
        h = MIN(h, NSHeight(r) + (both ? MIN(above, below) : e->v > 0 ? above : below) * times);
    }
    w = round(MIN(MAX(w, MAX(least.width, inner.width)), most.width));
    h = round(MIN(MAX(h, MAX(least.height, inner.height)), most.height));
    if (both && e->h) r.origin.x -= round((w - NSWidth(r)) / 2); else if (e->h < 0) r.origin.x = NSMaxX(r) - w;
    if (both && e->v) r.origin.y -= round((h - NSHeight(r)) / 2); else if (e->v < 0) r.origin.y = NSMaxY(r) - h;
    r.size = NSMakeSize(w, h);
    return r;
}

// The new size and the picture that `ui` draws for it reach the screen together, at the end of this turn of the app.
void cowork_shell_resized(void) {
    if (!g_edge.held) return;
    g_edge.held = NO;
    [CATransaction commit];
}

static void edge_moves(NSEvent *event) {
    NSWindow *win = g_edge.win;
    NSRect to = edge_frame(&g_edge, win, mouse_of(event), (event.modifierFlags & NSEventModifierFlagOption) != 0);
    [edge_cursor(g_edge.h, g_edge.v) set];
    if (NSEqualRects(to, win.frame)) return;
    if (!g_edge.held) { [CATransaction begin]; [CATransaction setDisableActions:YES]; }
    g_edge.held = YES;
    [win setFrame:to display:NO];
}

static void follow_edges(void) {
    static BOOL following;
    if (following) return;
    following = YES;
    [NSNotificationCenter.defaultCenter addObserverForName:NSWindowWillStartLiveResizeNotification object:nil queue:nil usingBlock:^(NSNotification *note) { edge_begins(note.object); }];
    NSEventMask mask = NSEventMaskLeftMouseDown | NSEventMaskLeftMouseDragged | NSEventMaskLeftMouseUp | NSEventMaskMouseMoved;
    [NSEvent addLocalMonitorForEventsMatchingMask:mask handler:^NSEvent *(NSEvent *event) {
        if (event.type == NSEventTypeLeftMouseUp && event.eventNumber == OUR_RELEASE) return nil;
        if (event.type == NSEventTypeLeftMouseDown) { g_pressed = event.window; g_press = mouse_of(event); }
        if (!g_edge.win) return event;
        if (event.type == NSEventTypeLeftMouseDragged) { edge_moves(event); return nil; }
        if (event.type == NSEventTypeLeftMouseUp) { edge_moves(event); g_edge.win = nil; return nil; }
        // The button is up, and nobody said so.
        g_edge.win = nil;
        return event;
    }];
}

// `ui` puts one opaque view with a colour of its own below what it draws.
void cowork_shell_ground(uint64_t window, uint64_t rgb) {
    NSWindow *win = window_at(window);
    if (!win) return;
    @autoreleasepool {
        NSColor *color = [NSColor colorWithSRGBRed:((rgb >> 16) & 255) / 255.0 green:((rgb >> 8) & 255) / 255.0 blue:(rgb & 255) / 255.0 alpha:1];
        if (win.opaque) win.backgroundColor = color;
        for (NSView *view in win.contentView.subviews) {
            if (![view isMemberOfClass:NSView.class] || !view.layer.opaque || !view.layer.backgroundColor) continue;
            [CATransaction begin];
            [CATransaction setDisableActions:YES];
            view.layer.backgroundColor = color.CGColor;
            [CATransaction commit];
            break;
        }
    }
}

void cowork_shell_buttons(uint64_t window, double scale) {
    NSWindow *win = window_at(window);
    if (!win || !(scale >= 0.5 && scale <= 4)) return;
    if (g_buttons[window].scale == 0 && scale == 1) return;
    g_buttons[window].scale = scale;
    fit_buttons(win);
}

uint64_t cowork_shell_adopt(uint64_t host, uint64_t window, const uint8_t *title, size_t title_len) {
    (void)title; (void)title_len;
    if (window >= COWORK_WINDOWS || !NSApp) return 0;
    @autoreleasepool {
        for (NSWindow *win in NSApp.windows) {
            id delegate = win.delegate;
            if (number_of(win) < COWORK_WINDOWS || ![delegate respondsToSelector:@selector(shellHandle)]) continue;
            if ([[delegate valueForKey:@"shellHandle"] unsignedLongLongValue] != host) continue;
            g_windows[window] = win;
            take_drops(win);
            follow_buttons();
            follow_edges();
            if (window == 0) { keep_app_open(win); show_alerts_in_front(); follow_keys(); }
            return 1;
        }
    }
    return 0;
}

void cowork_shell_forget(uint64_t window) {
    cowork_pages_forget(window);
    if (window < COWORK_WINDOWS) {
        if (window == 0 || (g_windows[window] && g_windows[window] == g_leaving_window)) stop_leaving();
        g_windows[window] = nil;
        g_buttons[window] = (CoworkButtons){ 0 };
    }
}

// AppKit counts up from the bottom of the main screen.
static CGFloat ground(void) { return NSScreen.screens.count ? NSMaxY(NSScreen.screens[0].frame) : 0; }

uint64_t cowork_shell_frame(uint64_t window, int64_t *out, size_t cap) {
    NSWindow *win = window_at(window);
    if (!win || cap < 5) return 0;
    NSRect r = win.frame;
    out[0] = llround(r.origin.x);
    out[1] = llround(ground() - NSMaxY(r));
    out[2] = llround(r.size.width);
    out[3] = llround(r.size.height);
    out[4] = !win.visible || win.miniaturized ? COWORK_AWAY : (win.styleMask & NSWindowStyleMaskFullScreen) ? COWORK_FULL : COWORK_NORMAL;
    return 1;
}

void cowork_shell_clickable(uint64_t window, double wide, const double *at, size_t len) { (void)window; (void)wide; (void)at; (void)len; }

uint64_t cowork_shell_place(uint64_t window, int64_t x, int64_t y, int64_t w, int64_t h, uint64_t maximized) {
    NSWindow *win = window_at(window);
    if (!win) return 0;
    [win setFrame:NSMakeRect((CGFloat)x, ground() - (CGFloat)(y + h), (CGFloat)w, (CGFloat)h) display:NO];
    if (maximized && !win.zoomed) [win zoom:nil];
    return 1;
}

uint64_t cowork_shell_areas(int64_t *out, size_t cap) {
    size_t n = 0;
    @autoreleasepool {
        [NSApplication sharedApplication];
        for (NSScreen *screen in NSScreen.screens) {
            if (n + 4 > cap) break;
            NSRect r = screen.visibleFrame;
            out[n++] = llround(r.origin.x);
            out[n++] = llround(ground() - NSMaxY(r));
            out[n++] = llround(r.size.width);
            out[n++] = llround(r.size.height);
        }
    }
    return n;
}

uint64_t cowork_shell_order(uint64_t window, uint64_t what) {
    NSWindow *win = window_at(window);
    if (!win) return 0;
    switch (what) {
        case COWORK_FRONT:
            if (win.miniaturized) [win deminiaturize:nil];
            [NSApp activateIgnoringOtherApps:YES];
            [win makeKeyAndOrderFront:nil];
            break;
        case COWORK_MINIMIZE: [win performMiniaturize:nil]; break;
        case COWORK_ZOOM: [win performZoom:nil]; break;
        case COWORK_FULL_SCREEN: [win toggleFullScreen:nil]; break;
        case COWORK_CLOSE: [win performClose:nil]; break;
        default: return 0;
    }
    return 1;
}

// The menu bar. `ui` made the App, Edit, View and Window menus with the items that AppKit itself answers. Ours go in
// front of those, and File and Help are new.

@interface CoworkMenuTarget : NSObject
- (void)coworkPick:(NSMenuItem *)item;
- (void)coworkTray:(NSMenuItem *)item;
@end

@implementation CoworkMenuTarget
- (void)coworkPick:(NSMenuItem *)item {
    char digits[24];
    int n = snprintf(digits, sizeof digits, "%ld", (long)item.tag);
    cowork_push(&g_queue, "menu", 0, digits, (size_t)n);
}
- (void)coworkTray:(NSMenuItem *)item {
    char digits[24];
    int n = snprintf(digits, sizeof digits, "%ld", (long)item.tag);
    cowork_push(&g_queue, "tray", 0, digits, (size_t)n);
}
// Each item says itself whether it is enabled.
- (BOOL)validateMenuItem:(NSMenuItem *)item { return ![item.representedObject isEqual:@"off"]; }
@end

static CoworkMenuTarget *g_target;

static CoworkMenuTarget *target(void) {
    if (!g_target) g_target = [CoworkMenuTarget new];
    return g_target;
}

static const NSEventModifierFlags KEY_FLAGS =
    NSEventModifierFlagCommand | NSEventModifierFlagShift | NSEventModifierFlagOption | NSEventModifierFlagControl;

// While a window has the keyboard, `ui` decides what a shortcut does, so the menu only shows the keys. A web page in the
// window knows none of them, so then the menu does it.
@interface CoworkMenu : NSMenu
@end

@implementation CoworkMenu
- (BOOL)performKeyEquivalent:(NSEvent *)event {
    if (NSApp.keyWindow && !cowork_page_has_keys(NSApp.keyWindow) && event.type == NSEventTypeKeyDown) {
        NSString *typed = event.charactersIgnoringModifiers.lowercaseString;
        for (NSMenuItem *item in self.itemArray) {
            if (item.action != @selector(coworkPick:) || !item.keyEquivalent.length) continue;
            if ([item.keyEquivalent isEqualToString:typed] && item.keyEquivalentModifierMask == (event.modifierFlags & KEY_FLAGS)) return NO;
        }
    }
    return [super performKeyEquivalent:event];
}
@end

static NSMutableArray<NSMenuItem *> *g_items;
static NSString *g_shape;

static NSMenu *menu_named(NSString *name) {
    NSMenu *bar = NSApp.mainMenu;
    if ([name isEqualToString:@"App"]) return bar.itemArray.firstObject.submenu;
    for (NSMenuItem *top in bar.itemArray) if ([top.submenu.title isEqualToString:name] && top != bar.itemArray.firstObject) return top.submenu;
    NSMenu *made = [[CoworkMenu alloc] initWithTitle:name];
    NSMenuItem *top = [NSMenuItem new];
    top.title = name;
    top.submenu = made;
    if ([name isEqualToString:@"File"] && bar.numberOfItems > 0) [bar insertItem:top atIndex:1]; else [bar addItem:top];
    if ([name isEqualToString:@"Help"]) NSApp.helpMenu = made;
    return made;
}

static void add_services(NSMenu *menu, NSInteger at) {
    NSMenuItem *item = [[NSMenuItem alloc] initWithTitle:@"Services" action:nil keyEquivalent:@""];
    item.submenu = [[NSMenu alloc] initWithTitle:@"Services"];
    NSApp.servicesMenu = item.submenu;
    [menu insertItem:item atIndex:at];
    [menu insertItem:[NSMenuItem separatorItem] atIndex:at + 1];
}

uint64_t cowork_shell_menus(const uint8_t *spec, size_t len) {
    if (!NSApp.mainMenu) return 0;
    @autoreleasepool {
        NSString *all = [[NSString alloc] initWithBytes:spec length:len encoding:NSUTF8StringEncoding];
        if (!all) return 0;
        // The parts of each line, and the same text without the marks that change while the app runs.
        NSMutableArray<NSArray<NSString *> *> *lines = [NSMutableArray array];
        NSMutableString *shape = [NSMutableString string];
        for (NSString *line in [all componentsSeparatedByString:@"\n"]) {
            NSArray<NSString *> *parts = [line componentsSeparatedByString:@"\t"];
            if (!line.length) continue;
            [lines addObject:parts];
            [shape appendString:parts.count == 6 ? [[parts subarrayWithRange:NSMakeRange(0, 5)] componentsJoinedByString:@"\t"] : line];
            [shape appendString:@"\n"];
        }
        BOOL first = g_shape == nil;
        BOOL same = [shape isEqualToString:g_shape ?: @""];
        if (!same) {
            for (NSMenuItem *item in g_items) [item.menu removeItem:item];
            g_items = [NSMutableArray array];
        }
        g_shape = [shape copy];
        NSMenu *menu = nil;
        NSInteger at = 0;
        NSUInteger next = 0;
        for (NSArray<NSString *> *parts in lines) {
            NSMenuItem *item = nil;
            if ([parts[0] isEqualToString:@"menu"] && parts.count == 2) {
                if (same) continue;
                if (menu && at > 0 && at < menu.numberOfItems) { item = [NSMenuItem separatorItem]; [menu insertItem:item atIndex:at]; [g_items addObject:item]; }
                menu = menu_named(parts[1]);
                if (object_getClass(menu) == NSMenu.class) object_setClass(menu, CoworkMenu.class);
                at = 0;
                continue;
            }
            if ([parts[0] isEqualToString:@"about"]) {
                if (same) { next++; continue; }
                item = [[NSMenuItem alloc] initWithTitle:parts.count > 1 ? parts[1] : @"About" action:@selector(orderFrontStandardAboutPanel:) keyEquivalent:@""];
            } else if ([parts[0] isEqualToString:@"rule"]) {
                if (same) { next++; continue; }
                item = [NSMenuItem separatorItem];
            } else if (parts.count == 6) {
                NSInteger mods = parts[4].integerValue, flags = parts[5].integerValue;
                if (same) {
                    while (next < g_items.count && g_items[next].action != @selector(coworkPick:)) next++;
                    if (next < g_items.count) item = g_items[next];
                    next++;
                } else {
                    item = [[NSMenuItem alloc] initWithTitle:parts[2] action:@selector(coworkPick:) keyEquivalent:parts[3]];
                    item.keyEquivalentModifierMask = ((mods & 1) ? NSEventModifierFlagCommand : 0) | ((mods & 2) ? NSEventModifierFlagShift : 0) |
                        ((mods & 4) ? NSEventModifierFlagOption : 0) | ((mods & 8) ? NSEventModifierFlagControl : 0);
                    item.target = target();
                    item.tag = parts[1].integerValue;
                }
                item.representedObject = (flags & 1) ? @"off" : nil;
                item.state = (flags & 2) ? NSControlStateValueOn : NSControlStateValueOff;
                if (same) continue;
            } else continue;
            if (!menu) continue;
            [menu insertItem:item atIndex:at++];
            [g_items addObject:item];
        }
        if (!same && menu && at > 0 && at < menu.numberOfItems) { NSMenuItem *rule = [NSMenuItem separatorItem]; [menu insertItem:rule atIndex:at]; [g_items addObject:rule]; }
        if (first) {
            NSMenu *app = menu_named(@"App");
            NSInteger hide = [app indexOfItemWithTarget:nil andAction:@selector(hide:)];
            if (hide >= 0) add_services(app, hide);
        }
    }
    return 1;
}

static NSStatusItem *g_tray;

static NSImage *tray_picture(void) {
    NSImage *image = [[NSImage alloc] initWithSize:NSMakeSize(18, 18)];
    for (size_t scale = 1; scale <= 2; scale++) {
        size_t side = 18 * scale;
        NSBitmapImageRep *rep = [[NSBitmapImageRep alloc] initWithBitmapDataPlanes:NULL pixelsWide:(NSInteger)side pixelsHigh:(NSInteger)side
            bitsPerSample:8 samplesPerPixel:4 hasAlpha:YES isPlanar:NO colorSpaceName:NSDeviceRGBColorSpace bytesPerRow:(NSInteger)side * 4 bitsPerPixel:32];
        if (!rep) continue;
        memset(rep.bitmapData, 0, side * side * 4);
        for (size_t i = 0; i < side * side; i++) rep.bitmapData[i * 4 + 3] = cowork_mark(side, i % side, i / side);
        rep.size = NSMakeSize(18, 18);
        [image addRepresentation:rep];
    }
    // The menu bar draws it in its own color, for light and dark.
    image.template = YES;
    return image;
}

uint64_t cowork_shell_tray(uint64_t on, const uint8_t *rows, size_t len) {
    if (!NSApp) return 0;
    @autoreleasepool {
        if (!on) {
            if (g_tray) [NSStatusBar.systemStatusBar removeStatusItem:g_tray];
            g_tray = nil;
            return 1;
        }
        if (!g_tray) {
            g_tray = [NSStatusBar.systemStatusBar statusItemWithLength:NSSquareStatusItemLength];
            g_tray.button.image = tray_picture();
            g_tray.button.toolTip = @"Cowork";
            [g_tray.button setAccessibilityLabel:@"Cowork"];
        }
        NSString *all = [[NSString alloc] initWithBytes:rows length:len encoding:NSUTF8StringEncoding];
        NSMenu *menu = [[NSMenu alloc] initWithTitle:@"Cowork"];
        for (NSString *line in [all componentsSeparatedByString:@"\n"]) {
            NSArray<NSString *> *parts = [line componentsSeparatedByString:@"\t"];
            if (parts.count != 2) { [menu addItem:[NSMenuItem separatorItem]]; continue; }
            NSMenuItem *item = [menu addItemWithTitle:parts[1] action:@selector(coworkTray:) keyEquivalent:@""];
            item.target = target();
            item.tag = parts[0].integerValue;
        }
        g_tray.menu = menu;
    }
    return g_tray != nil;
}

// `ui.desktop` reads files and pictures off the clipboard here. This reads HTML.
uint64_t cowork_shell_clipboard(uint64_t kind, uint8_t *out, size_t cap) {
    if (kind != COWORK_CLIP_HTML) return 0;
    @autoreleasepool {
        // The second call, with enough room, gets what the first one read.
        static NSData *kept;
        if (!kept || cap < kept.length) {
            NSPasteboard *board = NSPasteboard.generalPasteboard;
            NSString *html = [board stringForType:NSPasteboardTypeHTML];
            kept = html ? [html dataUsingEncoding:NSUTF8StringEncoding] : [board dataForType:NSPasteboardTypeHTML];
            if (kept.length == 0 || kept.length > COWORK_MAX_HTML) { kept = nil; return 0; }
            if (kept.length > cap) return kept.length;
        }
        size_t len = kept.length;
        memcpy(out, kept.bytes, len);
        kept = nil;
        return len;
    }
}

uint64_t cowork_shell_copy_html(const uint8_t *text, size_t text_len, const uint8_t *html, size_t html_len) {
    if (!text_len || !html_len || html_len > COWORK_MAX_HTML) return 0;
    @autoreleasepool {
        NSString *words = [[NSString alloc] initWithBytes:text length:text_len encoding:NSUTF8StringEncoding];
        NSString *page = [[NSString alloc] initWithBytes:html length:html_len encoding:NSUTF8StringEncoding];
        if (!words || !page) return 0;
        NSPasteboard *board = NSPasteboard.generalPasteboard;
        [board clearContents];
        return [board setString:words forType:NSPasteboardTypeString] && [board setString:page forType:NSPasteboardTypeHTML];
    }
}

void cowork_shell_yield(void) {}
void cowork_shell_list_version(const uint8_t *version, size_t len) { (void)version; (void)len; }

uint64_t cowork_shell_photo(const uint8_t *bytes, size_t len, uint8_t *out, size_t cap) {
    @autoreleasepool {
        NSData *data = [NSData dataWithBytes:bytes length:len];
        CGImageSourceRef source = CGImageSourceCreateWithData((__bridge CFDataRef)data, NULL);
        if (!source) return 0;
        NSDictionary *how = @{
            (__bridge id)kCGImageSourceCreateThumbnailFromImageAlways: @YES,
            (__bridge id)kCGImageSourceCreateThumbnailWithTransform: @YES,
            (__bridge id)kCGImageSourceThumbnailMaxPixelSize: @2560,
        };
        CGImageRef image = CGImageSourceCreateThumbnailAtIndex(source, 0, (__bridge CFDictionaryRef)how);
        CFRelease(source);
        if (!image) return 0;
        NSMutableData *made = [NSMutableData data];
        CGImageDestinationRef target = CGImageDestinationCreateWithData((__bridge CFMutableDataRef)made, CFSTR("public.jpeg"), 1, NULL);
        BOOL done = NO;
        if (target) {
            CGImageDestinationAddImage(target, image, (__bridge CFDictionaryRef)@{ (__bridge id)kCGImageDestinationLossyCompressionQuality: @0.88 });
            done = CGImageDestinationFinalize(target);
            CFRelease(target);
        }
        CGImageRelease(image);
        if (!done || made.length > cap) return 0;
        memcpy(out, made.bytes, made.length);
        return made.length;
    }
}
