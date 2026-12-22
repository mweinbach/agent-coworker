#import <AppKit/AppKit.h>
#import <Foundation/Foundation.h>
#import <WebKit/WebKit.h>
#include <math.h>
#include <stdbool.h>
#include <stdlib.h>
#include <string.h>

typedef void (*CoworkHtmlEventFn)(void *userdata, const char *json_utf8);

@class CoworkHtmlViewController;

@interface CoworkWeakScriptHandler : NSObject <WKScriptMessageHandler>
@property(nonatomic, weak) CoworkHtmlViewController *owner;
@end

@protocol CoworkHtmlHoverDelegate <NSObject>
- (void)setHovered:(BOOL)hovered;
@end


typedef NS_ENUM(NSInteger, CoworkScrollRoute) {
  CoworkScrollRouteUndecided = 0,
  CoworkScrollRouteParent = 1,
  CoworkScrollRouteWebView = 2,
};

@interface CoworkHtmlWebView : WKWebView
@property(nonatomic, assign) BOOL containScroll;
@property(nonatomic, assign) CoworkScrollRoute scrollRoute;
@property(nonatomic, weak) id<CoworkHtmlHoverDelegate> hoverOwner;
@property(nonatomic, strong) NSTrackingArea *hoverTrackingArea;
@end

@implementation CoworkHtmlWebView
- (void)updateTrackingAreas {
  [super updateTrackingAreas];
  if (self.hoverTrackingArea) {
    [self removeTrackingArea:self.hoverTrackingArea];
    self.hoverTrackingArea = nil;
  }
  if (!self.containScroll) return;
  NSTrackingAreaOptions opts = NSTrackingMouseEnteredAndExited | NSTrackingActiveInActiveApp |
                               NSTrackingInVisibleRect;
  self.hoverTrackingArea = [[NSTrackingArea alloc] initWithRect:NSZeroRect
                                                        options:opts
                                                          owner:self
                                                       userInfo:nil];
  [self addTrackingArea:self.hoverTrackingArea];
}

- (void)mouseEntered:(NSEvent *)event {
  [super mouseEntered:event];
  [self.hoverOwner setHovered:YES];
}

- (void)mouseExited:(NSEvent *)event {
  [super mouseExited:event];
  [self.hoverOwner setHovered:NO];
}

- (void)viewDidHide {
  [super viewDidHide];
  [self.hoverOwner setHovered:NO];
}

- (void)viewWillMoveToWindow:(NSWindow *)newWindow {
  [super viewWillMoveToWindow:newWindow];
  if (!newWindow) {
    [self.hoverOwner setHovered:NO];
  }
}

- (void)scrollWheel:(NSEvent *)event {
  if (!self.containScroll) {
    [super scrollWheel:event];
    return;
  }
  CGFloat dx = fabs(event.scrollingDeltaX);
  CGFloat dy = fabs(event.scrollingDeltaY);
  if (!event.hasPreciseScrollingDeltas) {
    if (dy >= dx) {
      [[self nextResponder] scrollWheel:event];
    } else {
      [super scrollWheel:event];
    }
    return;
  }

  // Lock the scroll target once per trackpad gesture and keep it through its entire momentum tail
  // so diagonal drift never splits NSEventPhase streams between WKWebView and Rune's scroll view.
  NSEventPhase phase = event.phase;
  NSEventPhase momentum = event.momentumPhase;
  if (phase == NSEventPhaseMayBegin || phase == NSEventPhaseBegan) {
    self.scrollRoute = CoworkScrollRouteUndecided;
  }
  if (self.scrollRoute == CoworkScrollRouteUndecided && (dx > 0.0 || dy > 0.0)) {
    if (dx > dy * 1.5 && dx > 2.0) {
      self.scrollRoute = CoworkScrollRouteWebView;
    } else {
      self.scrollRoute = CoworkScrollRouteParent;
    }
  }
  CoworkScrollRoute route =
      self.scrollRoute == CoworkScrollRouteUndecided ? CoworkScrollRouteParent : self.scrollRoute;
  if (route == CoworkScrollRouteParent) {
    [[self nextResponder] scrollWheel:event];
  } else {
    [super scrollWheel:event];
  }
  if (momentum == NSEventPhaseEnded || momentum == NSEventPhaseCancelled ||
      phase == NSEventPhaseCancelled) {
    self.scrollRoute = CoworkScrollRouteUndecided;
  }
}
@end

@interface CoworkHtmlViewController : NSObject <WKNavigationDelegate, WKUIDelegate, CoworkHtmlHoverDelegate>
@property(nonatomic, strong) CoworkHtmlWebView *webView;
@property(nonatomic, strong) WKUserContentController *ucc;
@property(nonatomic, copy) NSString *allowedBaseOrigin;
@property(nonatomic, copy) NSString *allowedFrameOrigin;
@property(nonatomic, copy) NSString *allowedFramePath;
@property(nonatomic, strong) WKContentRuleList *ssrfRuleList;
@property(nonatomic, copy) NSString *ssrfRuleKey;
@property(nonatomic, assign) NSUInteger ruleGeneration;
@property(nonatomic, copy) NSString *baseUrl;
@property(nonatomic, copy) NSString *iframeUrl;
@property(nonatomic, copy) NSString *title;
@property(nonatomic, copy) NSString *bgCss;
@property(nonatomic, copy) NSString *pendingThemeJson;
@property(nonatomic, assign) double zoom;
@property(nonatomic, assign) BOOL mainLoaded;
@property(nonatomic, assign) BOOL destroyed;
@property(nonatomic, assign) void *userdata;
@property(nonatomic, assign) CoworkHtmlEventFn onEvent;
- (void)handleScriptMessage:(WKScriptMessage *)message;
- (void)loadWithContentRules;
- (void)loadWrapper;
- (void)applyThemeJson:(NSString *)themeJson bgCss:(NSString *)bgCss;
- (void)applyZoom:(double)zoom;
- (void)updateUrl:(NSString *)iframeUrl baseUrl:(NSString *)baseUrl;
- (void)teardown;
@end

@implementation CoworkWeakScriptHandler
- (void)userContentController:(WKUserContentController *)userContentController
      didReceiveScriptMessage:(WKScriptMessage *)message {
  [self.owner handleScriptMessage:message];
}
@end

static NSString *jsonStringLiteral(NSString *s) {
  if (!s) return @"\"\"";
  NSData *data = [NSJSONSerialization dataWithJSONObject:@[ s ] options:0 error:nil];
  if (!data || data.length < 2) return @"\"\"";
  NSString *arr = [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding];
  if (!arr || arr.length < 2) return @"\"\"";
  NSString *inner = [arr substringWithRange:NSMakeRange(1, arr.length - 2)];
  return [inner stringByReplacingOccurrencesOfString:@"</" withString:@"<\\/"];
}

static NSString *htmlEscapeAttr(NSString *s) {
  if (!s) return @"";
  NSMutableString *out = [s mutableCopy];
  [out replaceOccurrencesOfString:@"&" withString:@"&amp;" options:0 range:NSMakeRange(0, out.length)];
  [out replaceOccurrencesOfString:@"\"" withString:@"&quot;" options:0 range:NSMakeRange(0, out.length)];
  [out replaceOccurrencesOfString:@"<" withString:@"&lt;" options:0 range:NSMakeRange(0, out.length)];
  [out replaceOccurrencesOfString:@">" withString:@"&gt;" options:0 range:NSMakeRange(0, out.length)];
  return out;
}

static NSString *sanitizeCssBg(NSString *bg) {
  if (!bg || bg.length == 0) return @"transparent";
  NSCharacterSet *bad = [NSCharacterSet characterSetWithCharactersInString:@";{}<>\"'\\\n\r"];
  if ([bg rangeOfCharacterFromSet:bad].location != NSNotFound) {
    return @"transparent";
  }
  return bg;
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

static NSString *sanitizeRuleIdentifier(NSString *raw) {
  NSMutableString *out = [NSMutableString stringWithCapacity:raw.length];
  for (NSUInteger i = 0; i < raw.length; i++) {
    unichar c = [raw characterAtIndex:i];
    if ((c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9') || c == '-' ||
        c == '_') {
      [out appendFormat:@"%C", c];
    } else {
      [out appendString:@"-"];
    }
  }
  return out;
}

static NSString *buildSsrfContentRules(NSString *baseOrigin, NSString *frameOrigin,
                                       BOOL allowHtmlRenderDocs) {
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
  if (allowHtmlRenderDocs && frameOrigin.length > 0) {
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

@implementation CoworkHtmlViewController

- (void)emitDict:(NSDictionary *)dict {
  if (self.destroyed || !self.onEvent) return;
  NSData *data = [NSJSONSerialization dataWithJSONObject:dict options:0 error:nil];
  if (!data) return;
  NSString *str = [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding];
  if (!str) return;
  self.onEvent(self.userdata, str.UTF8String);
}

- (void)handleScriptMessage:(WKScriptMessage *)message {
  if (self.destroyed || !self.onEvent) return;
  // Never accept direct bridge messages from the sandboxed subframe.
  if (!message.frameInfo.isMainFrame) return;
  if ([message.body isKindOfClass:[NSString class]]) {
    self.onEvent(self.userdata, [(NSString *)message.body UTF8String]);
  } else if ([message.body isKindOfClass:[NSDictionary class]]) {
    [self emitDict:(NSDictionary *)message.body];
  }
}

- (void)loadWithContentRules {
  if (self.destroyed) return;
  NSURL *baseNSURL = [NSURL URLWithString:self.baseUrl ?: @""];
  NSURL *frameNSURL = [NSURL URLWithString:self.iframeUrl ?: @""];
  NSString *baseOrigin = originOfUrl(baseNSURL);
  NSString *frameOrigin = originOfUrl(frameNSURL);
  NSString *framePath = frameNSURL.path ?: @"";
  BOOL allowRenderDocs = frameOrigin.length > 0 && [framePath hasPrefix:@"/cowork/html-render/"];
  NSString *cacheKey =
      [NSString stringWithFormat:@"%@|%@|%d", baseOrigin, frameOrigin, allowRenderDocs ? 1 : 0];

  self.ruleGeneration += 1;
  NSUInteger gen = self.ruleGeneration;

  if (self.ssrfRuleList && [self.ssrfRuleKey isEqualToString:cacheKey]) {
    [self loadWrapper];
    return;
  }

  self.mainLoaded = NO;
  [self.webView stopLoading];

  static NSMutableDictionary<NSString *, WKContentRuleList *> *sRuleCache = nil;
  if (!sRuleCache) {
    sRuleCache = [NSMutableDictionary dictionary];
  }
  WKContentRuleList *cached = sRuleCache[cacheKey];
  if (cached) {
    if (self.ssrfRuleList) {
      [self.ucc removeContentRuleList:self.ssrfRuleList];
    }
    [self.ucc addContentRuleList:cached];
    self.ssrfRuleList = cached;
    self.ssrfRuleKey = cacheKey;
    [self loadWrapper];
    return;
  }

  typedef void (^CoworkRuleCompileFn)(WKContentRuleList *ruleList, NSError *error);
  __weak typeof(self) weakSelf = self;
  CoworkRuleCompileFn apply = ^(WKContentRuleList *ruleList, NSError *error) {
    __strong typeof(weakSelf) strong = weakSelf;
    if (!strong || strong.destroyed || strong.ruleGeneration != gen) {
      return;
    }
    if (error || !ruleList) {
      [strong emitDict:@{@"type" : @"error"}];
      return;
    }
    if (strong.ssrfRuleList) {
      [strong.ucc removeContentRuleList:strong.ssrfRuleList];
    }
    [strong.ucc addContentRuleList:ruleList];
    strong.ssrfRuleList = ruleList;
    strong.ssrfRuleKey = cacheKey;
    [strong loadWrapper];
  };

  // Coalesce concurrent compilations for the same key so mounting multiple renders at once does
  // not race `WKContentRuleListStore` on the same identifier (WebKit bug 296313 on macOS < 26).
  static NSMutableDictionary<NSString *, NSMutableArray<CoworkRuleCompileFn> *> *sPendingCompiles =
      nil;
  if (!sPendingCompiles) {
    sPendingCompiles = [NSMutableDictionary dictionary];
  }
  NSMutableArray<CoworkRuleCompileFn> *existingWaiters = sPendingCompiles[cacheKey];
  if (existingWaiters) {
    [existingWaiters addObject:[apply copy]];
    return;
  }

  NSString *rulesJson = buildSsrfContentRules(baseOrigin, frameOrigin, allowRenderDocs);
  if (!rulesJson) {
    [self emitDict:@{@"type" : @"error"}];
    return;
  }
  sPendingCompiles[cacheKey] = [NSMutableArray arrayWithObject:[apply copy]];
  NSString *identifier = [NSString
      stringWithFormat:@"cowork-html-render-ssrf-v1-%@", sanitizeRuleIdentifier(cacheKey)];
  [[WKContentRuleListStore defaultStore]
      compileContentRuleListForIdentifier:identifier
                   encodedContentRuleList:rulesJson
                        completionHandler:^(WKContentRuleList *ruleList, NSError *error) {
                          NSMutableArray<CoworkRuleCompileFn> *pending = sPendingCompiles[cacheKey];
                          [sPendingCompiles removeObjectForKey:cacheKey];
                          if (!error && ruleList) {
                            if (sRuleCache.count >= 64) {
                              [sRuleCache removeAllObjects];
                            }
                            sRuleCache[cacheKey] = ruleList;
                          }
                          for (CoworkRuleCompileFn cb in pending) {
                            cb(ruleList, error);
                          }
                        }];
}

- (void)loadWrapper {
  self.mainLoaded = NO;
  NSURL *baseNSURL = [NSURL URLWithString:self.baseUrl ?: @""];
  self.allowedBaseOrigin = originOfUrl(baseNSURL);
  NSURL *frameNSURL = [NSURL URLWithString:self.iframeUrl ?: @""];
  self.allowedFrameOrigin = originOfUrl(frameNSURL);
  self.allowedFramePath = frameNSURL.path ?: @"";

  NSString *safeBg = sanitizeCssBg(self.bgCss);
  NSString *safeTitle = htmlEscapeAttr(self.title ?: @"HTML render");
  NSString *safeSrc = htmlEscapeAttr(self.iframeUrl ?: @"about:blank");
  NSString *safeSrcJs = jsonStringLiteral(self.iframeUrl ?: @"about:blank");
  NSString *initialThemeJs =
      self.pendingThemeJson ? jsonStringLiteral(self.pendingThemeJson) : @"null";
  BOOL showExpand = self.webView.containScroll;
  NSString *controlsHtml =
      showExpand
          ? @"<div id=\"controls\"><button id=\"expand\" type=\"button\" "
             "aria-label=\"Open full screen\" title=\"Open full screen\">"
             "<svg width=\"14\" height=\"14\" viewBox=\"0 0 24 24\" fill=\"none\" "
             "stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" "
             "stroke-linejoin=\"round\" aria-hidden=\"true\">"
             "<polyline points=\"15 3 21 3 21 9\"/>"
             "<polyline points=\"9 21 3 21 3 15\"/>"
             "<line x1=\"21\" x2=\"14\" y1=\"3\" y2=\"10\"/>"
             "<line x1=\"3\" x2=\"10\" y1=\"21\" y2=\"14\"/>"
             "</svg></button></div>"
          : @"";

  NSString *bodyHtml =
      showExpand
          ? [NSString stringWithFormat:
                          @"<iframe id=\"f\" sandbox=\"allow-scripts allow-forms\" "
                           "allow=\"fullscreen\" title=\"%@\" src=\"%@\"></iframe>%@",
                          safeTitle, safeSrc, controlsHtml]
          : [NSString stringWithFormat:
                          @"<div id=\"scroller\"><div id=\"stage\">"
                           "<iframe id=\"f\" sandbox=\"allow-scripts allow-forms\" "
                           "allow=\"fullscreen\" title=\"%@\" src=\"%@\"></iframe>"
                           "</div></div>",
                          safeTitle, safeSrc];
  NSString *layoutCss =
      showExpand
          ? [NSString stringWithFormat:
                          @"html,body{margin:0;padding:0;width:100%%;height:100%%;overflow:hidden;"
                           "position:relative;background:%@;}"
                           "#f{display:block;border:0;width:100%%;height:100%%;background:transparent;}",
                          safeBg]
          : [NSString stringWithFormat:
                          @"html,body{margin:0;padding:0;width:100%%;height:100%%;overflow:hidden;"
                           "background:transparent;}"
                           "#scroller{width:100%%;height:100%%;overflow-y:auto;overflow-x:auto;"
                           "overscroll-behavior:contain;box-sizing:border-box;padding:20px 28px 32px;"
                           "scrollbar-gutter:stable;background:%@;"
                           "border-bottom-left-radius:16px;border-bottom-right-radius:16px;}"
                           "#scroller::-webkit-scrollbar{width:8px;height:8px;}"
                           "#scroller::-webkit-scrollbar-track{background:transparent;margin:10px 0 14px;}"
                           "#scroller::-webkit-scrollbar-thumb{background:color-mix(in srgb,var(--cw-fg) 26%%,transparent);"
                           "border-radius:9999px;border:2px solid transparent;background-clip:padding-box;}"
                           "#scroller::-webkit-scrollbar-thumb:hover{background:color-mix(in srgb,var(--cw-fg) 44%%,transparent);"
                           "border:2px solid transparent;background-clip:padding-box;}"
                           "#stage{width:100%%;position:relative;}"
                           "#f{display:block;border:0;width:100%%;height:240px;background:transparent;}",
                          safeBg];
  NSString *isFullscreenJs = showExpand ? @"false" : @"true";

  NSString *wrapper = [NSString
      stringWithFormat:
          @"<!doctype html><html><head><meta charset=\"utf-8\">"
           "<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">"
           "<style>"
           ":root{--cw-bg:rgba(255,255,255,0.78);--cw-bg-hover:rgba(255,255,255,0.94);--cw-border:rgba(0,0,0,0.12);--cw-fg:#52525b;--cw-fg-hover:#18181b;}"
           "%@"
           "#controls{position:fixed;top:8px;right:8px;display:flex;gap:4px;z-index:10;"
           "opacity:0;pointer-events:none;transition:opacity 150ms ease;}"
           "body:hover #controls,body.cw-hover #controls,#controls:focus-within{opacity:1;pointer-events:auto;}"
           "#expand{appearance:none;-webkit-appearance:none;display:inline-flex;align-items:center;justify-content:center;"
           "width:26px;height:26px;padding:0;margin:0;border-radius:6px;cursor:pointer;"
           "background:var(--cw-bg);border:1px solid var(--cw-border);color:var(--cw-fg);"
           "-webkit-backdrop-filter:blur(8px);backdrop-filter:blur(8px);"
           "box-shadow:0 1px 2px rgba(0,0,0,0.06);transition:background 120ms ease,color 120ms ease;}"
           "#expand:hover{background:var(--cw-bg-hover);color:var(--cw-fg-hover);}"
           "#expand:focus-visible{outline:2px solid var(--cw-fg);outline-offset:1px;}"
           "</style></head><body>"
           "%@"
           "<script>"
           "(function(){"
           "var f=document.getElementById('f');"
           "var stage=document.getElementById('stage');"
           "var isFullscreen=%@;"
           "var expectedSrc=%@;"
           "var lastTheme=null;"
           "var loaded=false;"
           "function post(obj){try{window.webkit.messageHandlers.coworkBridge.postMessage(JSON.stringify(obj));}catch(_){}}"
           "function isActive(){return document.activeElement===f&&(!navigator.userActivation||navigator.userActivation.isActive!==false);}"
           "function syncChrome(t){"
           "  if(!t||!t.variables)return;"
           "  var r=document.documentElement.style,v=t.variables;"
           "  if(v['--popover']){r.setProperty('--cw-bg','color-mix(in srgb,'+v['--popover']+' 82%%,transparent)');r.setProperty('--cw-bg-hover',v['--popover']);}"
           "  if(v['--border'])r.setProperty('--cw-border',v['--border']);"
           "  if(v['--muted-foreground'])r.setProperty('--cw-fg',v['--muted-foreground']);"
           "  if(v['--foreground'])r.setProperty('--cw-fg-hover',v['--foreground']);"
           "}"
           "function sendTheme(t){if(!t||!f.contentWindow)return;try{f.contentWindow.postMessage({jsonrpc:'2.0',method:'ui/notifications/host-context-changed',params:{theme:t.appearance,styles:{variables:t.variables}}},'*');}catch(_){}}"
           "window.__coworkSetTheme=function(theme,bg){"
           "  lastTheme=theme;"
           "  syncChrome(theme);"
           "  if(bg){var sc=document.getElementById('scroller');if(sc){sc.style.background=bg;}else{document.documentElement.style.background=bg;if(document.body)document.body.style.background=bg;}}"
           "  if(loaded)sendTheme(theme);"
           "};"
           "window.__coworkSetZoom=function(z){"
           "  var s=(typeof z==='number'&&isFinite(z)&&z>=0.5&&z<=2.0)?z:1;"
           "  if(stage){stage.style.zoom=String(s);}"
           "};"
           "window.__coworkSetHovered=function(on){"
           "  if(document.body)document.body.classList.toggle('cw-hover',!!on);"
           "};"
           "try{var initRaw=%@;if(initRaw){var initT=JSON.parse(initRaw);lastTheme=initT;syncChrome(initT);}}catch(_){}"
           "var exp=document.getElementById('expand');"
           "if(exp){exp.addEventListener('click',function(ev){if(!ev.isTrusted)return;ev.preventDefault();if(document.body)document.body.classList.remove('cw-hover');exp.blur();post({type:'expand'});});}"
           "if(isFullscreen){"
           "  window.addEventListener('keydown',function(ev){"
           "    if(!ev.isTrusted)return;"
           "    if(ev.key==='Escape'){ev.preventDefault();post({type:'escape'});return;}"
           "    if((ev.metaKey||ev.ctrlKey)&&!ev.altKey){"
           "      if(ev.key==='='||ev.key==='+'){ev.preventDefault();post({type:'zoom',delta:25});}"
           "      else if(ev.key==='-'||ev.key==='_'){ev.preventDefault();post({type:'zoom',delta:-25});}"
           "      else if(ev.key==='0'){ev.preventDefault();post({type:'zoom',delta:0});}"
           "    }"
           "  });"
           "}"
           "f.addEventListener('load',function(){"
           "  loaded=true;"
           "  if(lastTheme)sendTheme(lastTheme);"
           "  post({type:'loaded'});"
           "});"
           "f.addEventListener('error',function(){post({type:'error'});});"
           "window.addEventListener('message',function(ev){"
           "  if(!f.contentWindow||ev.source!==f.contentWindow)return;"
           "  var d=ev.data;"
           "  if(!d||d.jsonrpc!=='2.0'||typeof d.method!=='string')return;"
           "  var p=(d.params&&typeof d.params==='object')?d.params:{};"
           "  if(d.method==='ui/notifications/size-changed'){"
           "    if(typeof p.height==='number'&&isFinite(p.height)&&p.height>0){"
           "      if(isFullscreen){var clamped=Math.max(80,Math.min(20000,Math.ceil(p.height)));f.style.height=clamped+'px';}"
           "      post({type:'size',height:p.height});"
           "    }"
           "  }else if(d.method==='ui/open-link'){"
           "    if(!isActive()||typeof p.url!=='string'||!/^https?:\\/\\//i.test(p.url))return;"
           "    post({type:'openLink',url:p.url});"
           "    if(d.id!==undefined){try{f.contentWindow.postMessage({jsonrpc:'2.0',id:d.id,result:{}},'*');}catch(_){}}"
           "  }else if(d.method==='cowork/notifications/open-image'){"
           "    if(!isActive()||typeof p.src!=='string')return;"
           "    if(!/^https?:\\/\\//i.test(p.src)&&!/^data:image\\//i.test(p.src))return;"
           "    post({type:'openImage',src:p.src,alt:typeof p.alt==='string'?p.alt:''});"
           "  }else if(d.method==='cowork/notifications/keydown'){"
           "    if(p.key==='Escape'){post({type:'escape'});}"
           "  }"
           "});"
           "if(f.getAttribute('src')!==expectedSrc){f.src=expectedSrc;}"
           "})();"
           "</script></body></html>",
          layoutCss, bodyHtml, isFullscreenJs, safeSrcJs, initialThemeJs];

  NSURL *base = [NSURL URLWithString:self.baseUrl ?: @"about:blank"];
  [self.webView loadHTMLString:wrapper baseURL:base];
}

- (void)applyThemeJson:(NSString *)themeJson bgCss:(NSString *)bgCss {
  if (self.destroyed) return;
  self.pendingThemeJson = themeJson;
  self.bgCss = sanitizeCssBg(bgCss);
  if (!self.mainLoaded || !themeJson) return;
  NSString *js = [NSString
      stringWithFormat:@"try{window.__coworkSetTheme(JSON.parse(%@),%@);}catch(_){}",
                       jsonStringLiteral(themeJson), jsonStringLiteral(self.bgCss)];
  [self.webView evaluateJavaScript:js completionHandler:nil];
}

- (void)setHovered:(BOOL)hovered {
  if (self.destroyed || !self.mainLoaded || !self.webView.containScroll) return;
  NSString *js = hovered ? @"try{window.__coworkSetHovered(true);}catch(_){}"
                         : @"try{window.__coworkSetHovered(false);}catch(_){}";
  [self.webView evaluateJavaScript:js completionHandler:nil];
}

- (void)applyZoom:(double)zoom {
  if (self.destroyed) return;
  self.zoom = zoom;
  if (!self.mainLoaded) return;
  NSString *js = [NSString stringWithFormat:@"try{window.__coworkSetZoom(%.4f);}catch(_){}", zoom];
  [self.webView evaluateJavaScript:js completionHandler:nil];
}

- (void)updateUrl:(NSString *)iframeUrl baseUrl:(NSString *)baseUrl {
  if (self.destroyed) return;
  self.iframeUrl = iframeUrl;
  self.baseUrl = baseUrl;
  [self loadWithContentRules];
}

- (void)teardown {
  if (self.destroyed) return;
  self.destroyed = YES;
  self.onEvent = NULL;
  self.userdata = NULL;
  [self.ucc removeScriptMessageHandlerForName:@"coworkBridge"];
  [self.ucc removeAllContentRuleLists];
  self.ssrfRuleList = nil;
  self.ssrfRuleKey = nil;
  self.webView.hoverOwner = nil;
  self.webView.navigationDelegate = nil;
  self.webView.UIDelegate = nil;
  [self.webView stopLoading];
  [self.webView removeFromSuperview];
  self.webView = nil;
  self.ucc = nil;
}

- (void)webView:(WKWebView *)webView didFinishNavigation:(WKNavigation *)navigation {
  if (self.destroyed) return;
  self.mainLoaded = YES;
  if (self.pendingThemeJson) {
    [self applyThemeJson:self.pendingThemeJson bgCss:self.bgCss];
  }
  if (fabs(self.zoom - 1.0) > 0.001) {
    [self applyZoom:self.zoom];
  }
}

- (void)webView:(WKWebView *)webView
    decidePolicyForNavigationAction:(WKNavigationAction *)navigationAction
                    decisionHandler:(void (^)(WKNavigationActionPolicy))decisionHandler {
  if (self.destroyed) {
    decisionHandler(WKNavigationActionPolicyCancel);
    return;
  }
  NSURL *url = navigationAction.request.URL;
  NSString *str = url.absoluteString ?: @"";
  NSString *scheme = url.scheme.lowercaseString;
  if (navigationAction.targetFrame.isMainFrame) {
    NSString *orig = originOfUrl(url);
    if (!self.mainLoaded && !urlHasUserinfo(url) &&
        ([str isEqualToString:@"about:blank"] || str.length == 0 ||
         (self.allowedBaseOrigin.length > 0 && [orig isEqualToString:self.allowedBaseOrigin] &&
          (url.path.length == 0 || [url.path isEqualToString:@"/"])))) {
      decisionHandler(WKNavigationActionPolicyAllow);
      return;
    }
    if (navigationAction.navigationType == WKNavigationTypeLinkActivated && !urlHasUserinfo(url) &&
        ([scheme isEqualToString:@"http"] || [scheme isEqualToString:@"https"])) {
      [self emitDict:@{@"type" : @"openLink", @"url" : str}];
    }
    decisionHandler(WKNavigationActionPolicyCancel);
    return;
  }
  // Subframe (the sandboxed iframe): allow its own render URL, about:blank, data:, or blob:.
  if ([scheme isEqualToString:@"about"] || [scheme isEqualToString:@"data"] ||
      [scheme isEqualToString:@"blob"]) {
    decisionHandler(WKNavigationActionPolicyAllow);
    return;
  }
  NSString *orig = originOfUrl(url);
  NSString *path = url.path ?: @"";
  if (!urlHasUserinfo(url) && self.allowedFrameOrigin.length > 0 &&
      self.allowedFramePath.length > 0 && [orig isEqualToString:self.allowedFrameOrigin] &&
      [path isEqualToString:self.allowedFramePath]) {
    decisionHandler(WKNavigationActionPolicyAllow);
    return;
  }
  if (navigationAction.navigationType == WKNavigationTypeLinkActivated && !urlHasUserinfo(url) &&
      ([scheme isEqualToString:@"http"] || [scheme isEqualToString:@"https"])) {
    [self emitDict:@{@"type" : @"openLink", @"url" : str}];
  }
  decisionHandler(WKNavigationActionPolicyCancel);
}

- (WKWebView *)webView:(WKWebView *)webView
    createWebViewWithConfiguration:(WKWebViewConfiguration *)configuration
               forNavigationAction:(WKNavigationAction *)navigationAction
                    windowFeatures:(WKWindowFeatures *)windowFeatures {
  NSURL *url = navigationAction.request.URL;
  NSString *scheme = url.scheme.lowercaseString;
  if (url.absoluteString.length > 0 && !urlHasUserinfo(url) &&
      ([scheme isEqualToString:@"http"] || [scheme isEqualToString:@"https"])) {
    [self emitDict:@{@"type" : @"openLink", @"url" : url.absoluteString}];
  }
  return nil;
}

- (void)webViewWebContentProcessDidTerminate:(WKWebView *)webView {
  if (!self.destroyed) {
    [self emitDict:@{@"type" : @"error"}];
  }
}

@end

static NSString *nsFromUtf8(const char *s) {
  if (!s) return @"";
  return [NSString stringWithUTF8String:s] ?: @"";
}

void *cowork_html_view_create(void *parent_ns_view, const char *iframe_url_utf8,
                              const char *base_url_utf8, const char *title_utf8,
                              const char *bg_css_utf8, const char *theme_json_utf8,
                              bool contain_scroll, double initial_zoom, double bottom_corner_radius,
                              void *userdata, CoworkHtmlEventFn on_event) {
  if (![NSThread isMainThread] || !parent_ns_view || !iframe_url_utf8) {
    return NULL;
  }
  @autoreleasepool {
    NSView *parent = (__bridge NSView *)parent_ns_view;
    CoworkHtmlViewController *ctrl = [[CoworkHtmlViewController alloc] init];
    ctrl.iframeUrl = nsFromUtf8(iframe_url_utf8);
    ctrl.baseUrl = nsFromUtf8(base_url_utf8);
    ctrl.title = nsFromUtf8(title_utf8);
    ctrl.bgCss = sanitizeCssBg(nsFromUtf8(bg_css_utf8));
    ctrl.pendingThemeJson = theme_json_utf8 ? nsFromUtf8(theme_json_utf8) : nil;
    ctrl.zoom = (initial_zoom > 0.2 && initial_zoom <= 4.0) ? initial_zoom : 1.0;
    ctrl.userdata = userdata;
    ctrl.onEvent = on_event;

    WKWebViewConfiguration *cfg = [[WKWebViewConfiguration alloc] init];
    cfg.websiteDataStore = [WKWebsiteDataStore nonPersistentDataStore];

    WKUserContentController *ucc = [[WKUserContentController alloc] init];
    CoworkWeakScriptHandler *proxy = [[CoworkWeakScriptHandler alloc] init];
    proxy.owner = ctrl;
    [ucc addScriptMessageHandler:proxy contentWorld:WKContentWorld.pageWorld name:@"coworkBridge"];
    cfg.userContentController = ucc;

    CoworkHtmlWebView *wv = [[CoworkHtmlWebView alloc] initWithFrame:parent.bounds
                                                       configuration:cfg];
    wv.containScroll = contain_scroll ? YES : NO;
    wv.hoverOwner = ctrl;
    wv.navigationDelegate = ctrl;
    wv.UIDelegate = ctrl;
    wv.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    @try {
      [wv setValue:@NO forKey:@"drawsBackground"];
    } @catch (NSException *_) {
    }
    if (@available(macOS 12.0, *)) {
      wv.underPageBackgroundColor = [NSColor clearColor];
    }

    ctrl.ucc = ucc;
    ctrl.webView = wv;

    (void)bottom_corner_radius;
    [parent addSubview:wv];
    [ctrl loadWithContentRules];

    return (__bridge_retained void *)ctrl;
  }
}

void cowork_html_view_set_theme(void *handle, const char *theme_json_utf8,
                                const char *bg_css_utf8) {
  if (!handle || !theme_json_utf8) return;
  NSString *theme = nsFromUtf8(theme_json_utf8);
  NSString *bg = nsFromUtf8(bg_css_utf8);
  if ([NSThread isMainThread]) {
    CoworkHtmlViewController *ctrl = (__bridge CoworkHtmlViewController *)handle;
    [ctrl applyThemeJson:theme bgCss:bg];
  } else {
    CoworkHtmlViewController *ctrl = (__bridge CoworkHtmlViewController *)handle;
    dispatch_async(dispatch_get_main_queue(), ^{
      [ctrl applyThemeJson:theme bgCss:bg];
    });
  }
}

void cowork_html_view_set_zoom(void *handle, double zoom) {
  if (!handle) return;
  if ([NSThread isMainThread]) {
    CoworkHtmlViewController *ctrl = (__bridge CoworkHtmlViewController *)handle;
    [ctrl applyZoom:zoom];
  } else {
    CoworkHtmlViewController *ctrl = (__bridge CoworkHtmlViewController *)handle;
    dispatch_async(dispatch_get_main_queue(), ^{
      [ctrl applyZoom:zoom];
    });
  }
}

void cowork_html_view_set_url(void *handle, const char *iframe_url_utf8,
                              const char *base_url_utf8) {
  if (!handle || !iframe_url_utf8) return;
  NSString *url = nsFromUtf8(iframe_url_utf8);
  NSString *base = nsFromUtf8(base_url_utf8);
  if ([NSThread isMainThread]) {
    CoworkHtmlViewController *ctrl = (__bridge CoworkHtmlViewController *)handle;
    [ctrl updateUrl:url baseUrl:base];
  } else {
    CoworkHtmlViewController *ctrl = (__bridge CoworkHtmlViewController *)handle;
    dispatch_async(dispatch_get_main_queue(), ^{
      [ctrl updateUrl:url baseUrl:base];
    });
  }
}

typedef void (*CoworkHtmlFreeFn)(void *userdata);

void cowork_html_view_destroy(void *handle, void *userdata, CoworkHtmlFreeFn free_userdata) {
  if (!handle) {
    if (free_userdata && userdata) free_userdata(userdata);
    return;
  }
  CoworkHtmlViewController *ctrl = (__bridge_transfer CoworkHtmlViewController *)handle;
  void (^finish)(void) = ^{
    @autoreleasepool {
      [ctrl teardown];
      if (free_userdata && userdata) free_userdata(userdata);
    }
  };
  if ([NSThread isMainThread]) {
    finish();
  } else {
    dispatch_async(dispatch_get_main_queue(), finish);
  }
}