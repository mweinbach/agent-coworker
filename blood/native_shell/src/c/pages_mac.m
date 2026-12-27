// See shell.h. The pages that `html_render` made, live inside a window of `ui`.
//
// `ui` draws its window in one Metal view. A page is a web view above that, in a box that cuts it off where the chat
// ends. The page is always as tall as what it holds, so it never scrolls by itself: the wheel goes through the box to
// the chat. What `ui` draws over the page, such as a menu, comes in a second Metal view above both.
//
// The page runs in a sandboxed iframe of a small document of ours, as in the Rust app
// (`crates/cowork-desktop/native/html_render_macos.m`). It has an origin of its own, reaches no local address, and only
// says how tall it is and what was clicked.
#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>
#import <WebKit/WebKit.h>
#include "shell.h"
#include "mac.h"

#define COWORK_PAGES 64

// Whose wheel it is, for one gesture with all of its momentum. Only a sideways one is for the page, which can hold a
// wide table.
static BOOL wheel_is_sideways(NSEvent *event) {
    static NSTimeInterval seen;
    static BOOL decided, sideways;
    if (event.timestamp == seen) return sideways;
    BOOL rested = event.timestamp - seen > 0.15;
    seen = event.timestamp;
    CGFloat dx = fabs(event.scrollingDeltaX), dy = fabs(event.scrollingDeltaY);
    if (!event.hasPreciseScrollingDeltas) { decided = NO; return sideways = dx > dy; }
    if (rested || (event.phase & (NSEventPhaseMayBegin | NSEventPhaseBegan))) { decided = NO; sideways = NO; }
    // Momentum that comes in from elsewhere belongs to the chat.
    if (!decided && event.momentumPhase != NSEventPhaseNone) { decided = YES; sideways = NO; }
    if (!decided && (dx > 0 || dy > 0)) { decided = YES; sideways = dx > dy * 1.5; }
    return sideways;
}

@interface CoworkPageBox : NSView
@end

@implementation CoworkPageBox
- (BOOL)isFlipped { return YES; }
- (NSView *)hitTest:(NSPoint)point {
    NSEvent *event = NSApp.currentEvent;
    if (event.type == NSEventTypeScrollWheel && !wheel_is_sideways(event)) return nil;
    return [super hitTest:point];
}
@end

@class CoworkPage;

// The controller of a web view keeps its handlers alive, so it gets one that doesn't hold on to the page.
@interface CoworkPageEar : NSObject <WKScriptMessageHandler>
@property(nonatomic, weak) CoworkPage *page;
@end

@interface CoworkPage : NSObject <WKNavigationDelegate, WKUIDelegate>
@property(nonatomic) uint64_t window, slot;
@property(nonatomic, strong) CoworkPageBox *box;
@property(nonatomic, strong) WKWebView *web;
@property(nonatomic, copy) NSString *url, *origin, *path, *theme, *background;
@property(nonatomic) BOOL ready, closed;
- (void)hear:(WKScriptMessage *)message;
- (void)close;
@end

@implementation CoworkPageEar
- (void)userContentController:(WKUserContentController *)controller didReceiveScriptMessage:(WKScriptMessage *)message {
    (void)controller;
    [self.page hear:message];
}
@end

static CoworkPage *g_pages[COWORK_PAGES];

static NSString *jsonStringLiteral(NSString *s) {
  if (!s) return @"\"\"";
  NSData *data = [NSJSONSerialization dataWithJSONObject:@[ s ] options:0 error:nil];
  if (!data || data.length < 2) return @"\"\"";
  NSString *arr = [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding];
  if (!arr || arr.length < 2) return @"\"\"";
  NSString *inner = [arr substringWithRange:NSMakeRange(1, arr.length - 2)];
  return [inner stringByReplacingOccurrencesOfString:@"</" withString:@"<\\/"];
}

static BOOL urlHasUserinfo(NSURL *url) {
  if (!url) return NO;
  if (url.user.length > 0 || url.password.length > 0) return YES;
  NSURLComponents *comps = [NSURLComponents componentsWithURL:url resolvingAgainstBaseURL:YES];
  return comps.percentEncodedUser != nil || comps.percentEncodedPassword != nil;
}

static NSString *originOfUrl(NSURL *url) {
  if (!url || !url.scheme || !url.host || urlHasUserinfo(url)) return @"";
  NSString *host = url.host.lowercaseString;
  if ([host containsString:@":"] && ![host hasPrefix:@"["]) {
    host = [NSString stringWithFormat:@"[%@]", host];
  }
  if (url.port) {
    return [NSString stringWithFormat:@"%@://%@:%@", url.scheme.lowercaseString, host, url.port];
  }
  return [NSString stringWithFormat:@"%@://%@", url.scheme.lowercaseString, host];
}

static NSString *escapeContentRuleLiteral(NSString *raw) {
  NSCharacterSet *meta = [NSCharacterSet characterSetWithCharactersInString:@"\\.^$*+?()[]{}|"];
  NSMutableString *out = [NSMutableString stringWithCapacity:raw.length + 8];
  for (NSUInteger i = 0; i < raw.length; i++) {
    unichar c = [raw characterAtIndex:i];
    if ([meta characterIsMember:c]) {
      [out appendString:@"\\"];
    }
    [out appendFormat:@"%C", c];
  }
  return out;
}

static NSString *buildSsrfContentRules(NSString *baseOrigin, NSString *frameOrigin) {
  // Mirrors crates/cowork-server/native/html_preview_macos.m. WebKit WKContentRuleList regexes
  // disallow `|` disjunctions, so expand each pattern into its own rule across http(s) and ws(s).
  // Prefix each host with `([^/@]*@)?` so embedded userinfo cannot bypass the host match.
  NSArray<NSString *> *hostPrefixes = @[
    @"localhost\\.?$",
    @"localhost\\.?[:/]",
    @"[^/]*\\.localhost\\.?$",
    @"[^/]*\\.localhost\\.?[:/]",
    @"[^/]*\\.local\\.?$",
    @"[^/]*\\.local\\.?[:/]",
    @"[^/]*\\.internal\\.?$",
    @"[^/]*\\.internal\\.?[:/]",
    @"0\\.",
    @"10\\.",
    @"100\\.6[4-9]\\.",
    @"100\\.[7-9][0-9]\\.",
    @"100\\.1[0-1][0-9]\\.",
    @"100\\.12[0-7]\\.",
    @"127\\.",
    @"169\\.254\\.",
    @"172\\.1[6-9]\\.",
    @"172\\.2[0-9]\\.",
    @"172\\.3[0-1]\\.",
    @"192\\.0\\.0\\.",
    @"192\\.0\\.2\\.",
    @"192\\.88\\.99\\.",
    @"192\\.168\\.",
    @"198\\.1[89]\\.",
    @"198\\.51\\.100\\.",
    @"203\\.0\\.113\\.",
    @"22[4-9]\\.",
    @"23[0-9]\\.",
    @"2[45][0-9]\\.",
    @"\\[::\\]",
    @"\\[::1\\]",
    @"\\[::ffff:",
    @"\\[0*::[0-9a-fA-F.:]+\\]",
    @"\\[0*:",
    @"\\[0*64:0*ff9b:",
    @"\\[0*100:",
    @"\\[0*2001:0*:",
    @"\\[0*2001:0*2:",
    @"\\[0*2001:0*db8:",
    @"\\[0*2002:",
    @"\\[0*f[cd]",
    @"\\[0*fe[89ab]",
    @"\\[0*fe[cdef]",
    @"\\[0*ff",
  ];
  NSMutableArray<NSDictionary *> *rules = [NSMutableArray array];
  [rules addObject:@{
    @"trigger" : @{@"url-filter" : @"^file://"},
    @"action" : @{@"type" : @"block"},
  }];
  for (NSString *scheme in @[ @"https?://", @"wss?://" ]) {
    for (NSString *host in hostPrefixes) {
      [rules addObject:@{
        @"trigger" : @{
          @"url-filter" : [NSString stringWithFormat:@"^%@([^/@]*@)?%@", scheme, host],
        },
        @"action" : @{@"type" : @"block"},
      }];
    }
  }
  // Allow only the local wrapper document and `/cowork/html-render/` iframe document loads for the
  // active workspace server origin. Subresource fetches/images/websockets stay blocked, and
  // `decidePolicyForNavigationAction` enforces the exact active attachment path.
  if (baseOrigin.length > 0) {
    NSString *escBase = escapeContentRuleLiteral(baseOrigin);
    [rules addObject:@{
      @"trigger" : @{
        @"url-filter" : [NSString stringWithFormat:@"^%@/?$", escBase],
        @"resource-type" : @[ @"document" ],
      },
      @"action" : @{@"type" : @"ignore-previous-rules"},
    }];
  }
  if (frameOrigin.length > 0) {
    NSString *escFrame = escapeContentRuleLiteral(frameOrigin);
    [rules addObject:@{
      @"trigger" : @{
        @"url-filter" : [NSString stringWithFormat:@"^%@/cowork/html-render/", escFrame],
        @"resource-type" : @[ @"document" ],
      },
      @"action" : @{@"type" : @"ignore-previous-rules"},
    }];
  }
  NSData *data = [NSJSONSerialization dataWithJSONObject:rules options:0 error:nil];
  if (!data) return nil;
  return [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding];
}


// The rules for one server. All pages of it share them, and those that come while WebKit still reads them wait.
static void rules_for(NSString *origin, void (^then)(WKContentRuleList *)) {
    static NSMutableDictionary<NSString *, WKContentRuleList *> *ready;
    static NSMutableDictionary<NSString *, NSMutableArray *> *waiting;
    if (!ready) { ready = [NSMutableDictionary dictionary]; waiting = [NSMutableDictionary dictionary]; }
    if (ready[origin]) { then(ready[origin]); return; }
    if (waiting[origin]) { [waiting[origin] addObject:[then copy]]; return; }
    NSString *rules = buildSsrfContentRules(origin, origin);
    if (!rules) { then(nil); return; }
    waiting[origin] = [NSMutableArray arrayWithObject:[then copy]];
    // The server has another port each time, so the name stays the same or WebKit would keep a file for each.
    [WKContentRuleListStore.defaultStore compileContentRuleListForIdentifier:@"cowork-blood-pages" encodedContentRuleList:rules completionHandler:^(WKContentRuleList *list, NSError *error) {
        NSArray *all = waiting[origin];
        [waiting removeObjectForKey:origin];
        if (list && !error) ready[origin] = list;
        for (void (^one)(WKContentRuleList *) in all) one(error ? nil : list);
    }];
}

// `%SRC%`, `%THEME%` and `%BG%` are filled in below.
static NSString *const FRAME = @
    "<!doctype html><html><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">"
    "<style>html,body{margin:0;padding:0;width:100%;height:100%;overflow:hidden;background:%BG%}"
    "#f{display:block;border:0;width:100%;height:100%;background:transparent}</style></head><body>"
    "<iframe id=\"f\" sandbox=\"allow-scripts allow-forms\" allow=\"fullscreen\"></iframe><script>(function(){"
    "var f=document.getElementById('f'),theme=JSON.parse(%THEME%),loaded=false;"
    "function post(o){try{window.webkit.messageHandlers.cowork.postMessage(o)}catch(_){}}"
    "function active(){return document.activeElement===f&&(!navigator.userActivation||navigator.userActivation.isActive!==false)}"
    "function send(){if(f.contentWindow)f.contentWindow.postMessage({jsonrpc:'2.0',method:'ui/notifications/host-context-changed',"
    "params:{theme:theme.appearance,styles:{variables:theme.variables}}},'*')}"
    "window.coworkTheme=function(t,bg){theme=t;document.documentElement.style.background=bg;document.body.style.background=bg;if(loaded)send()};"
    "f.addEventListener('load',function(){loaded=true;send();post({kind:'loaded',value:''})});"
    "window.addEventListener('message',function(e){"
    "if(!f.contentWindow||e.source!==f.contentWindow)return;var d=e.data;"
    "if(!d||d.jsonrpc!=='2.0'||typeof d.method!=='string')return;var p=d.params&&typeof d.params==='object'?d.params:{};"
    "if(d.method==='ui/notifications/size-changed'){if(typeof p.height==='number'&&isFinite(p.height)&&p.height>0)post({kind:'size',value:String(Math.ceil(Math.min(p.height,1000000)))})}"
    "else if(d.method==='ui/open-link'){if(!active()||typeof p.url!=='string'||!/^https?:\\/\\//i.test(p.url))return;post({kind:'link',value:p.url});"
    "if(d.id!==undefined)f.contentWindow.postMessage({jsonrpc:'2.0',id:d.id,result:{}},'*')}"
    "else if(d.method==='cowork/notifications/open-image'){if(!active()||typeof p.src!=='string'||!/^https?:\\/\\//i.test(p.src))return;post({kind:'link',value:p.src})}"
    "});f.src=%SRC%})()</script></body></html>";

static BOOL is_web(NSURL *url) {
    NSString *scheme = url.scheme.lowercaseString;
    return ([scheme isEqualToString:@"http"] || [scheme isEqualToString:@"https"]) && !urlHasUserinfo(url);
}

@implementation CoworkPage

- (void)tell:(NSString *)kind value:(NSString *)value {
    if (self.closed) return;
    NSString *all = [NSString stringWithFormat:@"%llu\n%@\n%@", (unsigned long long)self.slot, kind, value];
    NSData *bytes = [all dataUsingEncoding:NSUTF8StringEncoding];
    if (bytes.length && bytes.length < 65536) cowork_shell_tell("page", self.window, bytes.bytes, bytes.length);
}

- (void)hear:(WKScriptMessage *)message {
    // Only our own document may speak, never the page inside of it.
    if (self.closed || !message.frameInfo.isMainFrame || ![message.body isKindOfClass:NSDictionary.class]) return;
    NSString *kind = message.body[@"kind"], *value = message.body[@"value"];
    if ([kind isKindOfClass:NSString.class] && [value isKindOfClass:NSString.class] && [@[ @"loaded", @"size", @"link" ] containsObject:kind]) [self tell:kind value:value];
}

- (void)load {
    __weak CoworkPage *me = self;
    rules_for(self.origin, ^(WKContentRuleList *rules) {
        CoworkPage *page = me;
        if (!page || page.closed) return;
        // Without the rules a page could reach the local network, so then it doesn't show at all.
        if (!rules) { [page tell:@"failed" value:@""]; return; }
        [page.web.configuration.userContentController addContentRuleList:rules];
        NSString *html = [FRAME stringByReplacingOccurrencesOfString:@"%BG%" withString:page.background];
        html = [html stringByReplacingOccurrencesOfString:@"%THEME%" withString:jsonStringLiteral(page.theme)];
        html = [html stringByReplacingOccurrencesOfString:@"%SRC%" withString:jsonStringLiteral(page.url)];
        [page.web loadHTMLString:html baseURL:[NSURL URLWithString:[page.origin stringByAppendingString:@"/"]]];
    });
}

- (void)dress {
    if (!self.ready || self.closed) return;
    NSString *js = [NSString stringWithFormat:@"window.coworkTheme(JSON.parse(%@),%@)", jsonStringLiteral(self.theme), jsonStringLiteral(self.background)];
    [self.web evaluateJavaScript:js completionHandler:nil];
}

// Hands the keyboard back to `ui`, whose view lies below all pages.
- (void)leaveKeys {
    NSWindow *win = self.box.window;
    NSResponder *first = win.firstResponder;
    if (![first isKindOfClass:NSView.class] || ![(NSView *)first isDescendantOf:self.box]) return;
    for (NSView *view in win.contentView.subviews) {
        if (view != self.box && ![view isKindOfClass:CoworkPageBox.class] && view.acceptsFirstResponder && [win makeFirstResponder:view]) return;
    }
}

- (void)close {
    if (self.closed) return;
    [self leaveKeys];
    self.closed = YES;
    WKUserContentController *controller = self.web.configuration.userContentController;
    [controller removeScriptMessageHandlerForName:@"cowork"];
    [controller removeAllContentRuleLists];
    self.web.navigationDelegate = nil;
    self.web.UIDelegate = nil;
    [self.web stopLoading];
    [self.box removeFromSuperview];
    self.web = nil;
    self.box = nil;
}

- (void)webView:(WKWebView *)web didFinishNavigation:(WKNavigation *)navigation {
    (void)web; (void)navigation;
    self.ready = YES;
    [self dress];
}

- (void)webView:(WKWebView *)web decidePolicyForNavigationAction:(WKNavigationAction *)action decisionHandler:(void (^)(WKNavigationActionPolicy))decide {
    (void)web;
    NSURL *url = action.request.URL;
    NSString *scheme = url.scheme.lowercaseString;
    BOOL ours = !urlHasUserinfo(url) && [originOfUrl(url) isEqualToString:self.origin];
    BOOL allow;
    if (action.targetFrame.isMainFrame) allow = !self.ready && (ours ? url.path.length < 2 : [scheme isEqualToString:@"about"]);
    // A page can hold frames of its own that have no address. It never goes elsewhere itself.
    else allow = action.targetFrame && ([@[ @"about", @"data", @"blob" ] containsObject:scheme ?: @""] || (ours && [url.path isEqualToString:self.path]));
    if (!allow && action.navigationType == WKNavigationTypeLinkActivated && is_web(url)) [self tell:@"link" value:url.absoluteString];
    decide(allow ? WKNavigationActionPolicyAllow : WKNavigationActionPolicyCancel);
}

- (WKWebView *)webView:(WKWebView *)web createWebViewWithConfiguration:(WKWebViewConfiguration *)config forNavigationAction:(WKNavigationAction *)action windowFeatures:(WKWindowFeatures *)features {
    (void)web; (void)config; (void)features;
    if (action.navigationType == WKNavigationTypeLinkActivated && is_web(action.request.URL)) [self tell:@"link" value:action.request.URL.absoluteString];
    return nil;
}

- (void)webViewWebContentProcessDidTerminate:(WKWebView *)web { (void)web; [self tell:@"failed" value:@""]; }

@end

static CoworkPage *page_at(uint64_t window, uint64_t slot) {
    for (size_t i = 0; i < COWORK_PAGES; i++) if (g_pages[i] && g_pages[i].window == window && g_pages[i].slot == slot) return g_pages[i];
    return nil;
}

static NSString *text(const uint8_t *bytes, size_t len) {
    return [[NSString alloc] initWithBytes:bytes length:len encoding:NSUTF8StringEncoding] ?: @"";
}

uint64_t cowork_shell_pages_live(void) { return 1; }

BOOL cowork_page_has_keys(NSWindow *win) {
    NSResponder *first = win.firstResponder;
    for (NSView *view = [first isKindOfClass:NSView.class] ? (NSView *)first : nil; view; view = view.superview) {
        if ([view isKindOfClass:CoworkPageBox.class]) return YES;
    }
    return NO;
}

uint64_t cowork_shell_page_open(uint64_t window, uint64_t slot, const uint8_t *url, size_t url_len, const uint8_t *theme, size_t theme_len, const uint8_t *background, size_t background_len) {
    NSWindow *win = cowork_window_at(window);
    if (!win || page_at(window, slot)) return 0;
    size_t at = 0;
    while (at < COWORK_PAGES && g_pages[at]) at++;
    if (at == COWORK_PAGES) return 0;
    @autoreleasepool {
        CoworkPage *page = [CoworkPage new];
        page.window = window;
        page.slot = slot;
        page.url = text(url, url_len);
        page.theme = text(theme, theme_len);
        page.background = text(background, background_len);
        NSURL *from = [NSURL URLWithString:page.url];
        page.origin = originOfUrl(from);
        page.path = from.path;
        if (!page.origin.length || ![page.path hasPrefix:@"/cowork/html-render/"]) return 0;
        WKWebViewConfiguration *config = [WKWebViewConfiguration new];
        config.websiteDataStore = WKWebsiteDataStore.nonPersistentDataStore;
        CoworkPageEar *ear = [CoworkPageEar new];
        ear.page = page;
        [config.userContentController addScriptMessageHandler:ear name:@"cowork"];
        page.box = [[CoworkPageBox alloc] initWithFrame:NSMakeRect(0, 0, 1, 1)];
        page.box.clipsToBounds = YES;
        page.box.hidden = YES;
        page.web = [[WKWebView alloc] initWithFrame:NSMakeRect(0, 0, 720, 400) configuration:config];
        page.web.navigationDelegate = page;
        page.web.UIDelegate = page;
        page.web.underPageBackgroundColor = NSColor.clearColor;
        // There is no public name for a web view that lets what is below it show until the page has drawn.
        @try { [page.web setValue:@NO forKey:@"drawsBackground"]; } @catch (NSException *problem) { (void)problem; }
        [page.box addSubview:page.web];
        // `ui` puts the view for what lies over the pages last. A new page has to go below it.
        NSView *root = win.contentView;
        NSView *last = root.subviews.lastObject;
        if ([NSStringFromClass(last.class) isEqualToString:@"UiOverlayMetalView"]) [root addSubview:page.box positioned:NSWindowBelow relativeTo:last];
        else [root addSubview:page.box];
        g_pages[at] = page;
        [page load];
    }
    return 1;
}

void cowork_shell_page_theme(uint64_t window, uint64_t slot, const uint8_t *theme, size_t theme_len, const uint8_t *background, size_t background_len) {
    @autoreleasepool {
        CoworkPage *page = page_at(window, slot);
        page.theme = text(theme, theme_len);
        page.background = text(background, background_len);
        [page dress];
    }
}

void cowork_shell_page_place(uint64_t window, uint64_t slot, const double *at, size_t len) {
    @autoreleasepool {
        CoworkPage *page = page_at(window, slot);
        NSView *root = page.box.superview;
        if (!root || len < 9) return;
        double scale = at[8];
        NSRect whole = NSMakeRect(at[0] * scale, at[1] * scale, at[2] * scale, at[3] * scale);
        NSRect seen = NSIntersectionRect(whole, NSMakeRect(at[4] * scale, at[5] * scale, at[6] * scale, at[7] * scale));
        BOOL shows = !NSIsEmptyRect(seen);
        [CATransaction begin];
        [CATransaction setDisableActions:YES];
        if (shows) {
            NSRect box = seen;
            if (!root.isFlipped) box.origin.y = NSHeight(root.bounds) - NSMaxY(seen);
            page.box.frame = box;
            NSRect web = NSMakeRect(NSMinX(whole) - NSMinX(seen), NSMinY(whole) - NSMinY(seen), NSWidth(whole), NSHeight(whole));
            if (!NSEqualRects(page.web.frame, web)) page.web.frame = web;
            if (page.web.pageZoom != scale) page.web.pageZoom = scale;
        } else if (!page.box.hidden) [page leaveKeys];
        if (page.box.hidden == shows) page.box.hidden = !shows;
        [CATransaction commit];
    }
}

void cowork_shell_page_close(uint64_t window, uint64_t slot) {
    @autoreleasepool {
        for (size_t i = 0; i < COWORK_PAGES; i++) {
            if (!g_pages[i] || g_pages[i].window != window || g_pages[i].slot != slot) continue;
            [g_pages[i] close];
            g_pages[i] = nil;
        }
    }
}

void cowork_pages_forget(uint64_t window) {
    @autoreleasepool {
        for (size_t i = 0; i < COWORK_PAGES; i++) {
            if (!g_pages[i] || g_pages[i].window != window) continue;
            [g_pages[i] close];
            g_pages[i] = nil;
        }
    }
}

// What `ui` presents between these two and where the pages go reaches the screen at once.
void cowork_shell_pages_hold(uint64_t on) {
    static BOOL held;
    if (on && !held) { [CATransaction begin]; [CATransaction setDisableActions:YES]; }
    if (!on && held) [CATransaction commit];
    held = on != 0;
}
