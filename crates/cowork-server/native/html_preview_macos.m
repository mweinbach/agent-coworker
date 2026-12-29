#import <AppKit/AppKit.h>
#import <Foundation/Foundation.h>
#import <WebKit/WebKit.h>
#include <arpa/inet.h>
#include <netinet/in.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>

static NSString *const kPreviewBaseURL = @"https://cowork-preview.invalid/";
static const NSInteger kMaxConsoleMessages = 20;
static const NSInteger kMaxConsoleChars = 500;
static const NSInteger kMaxCaptureHeight = 4000;
static const NSInteger kMinHeight = 80;
static const NSInteger kMaxFitHeight = 20000;

static NSString *buildSsrfContentRules(void) {
  // WebKit WKContentRuleList regexes disallow `|` disjunctions, so expand each pattern into its
  // own rule across http(s) and ws(s). Prefix each host with `([^/@]*@)?` so embedded userinfo
  // (e.g. `http://x@127.0.0.1:7337/`) cannot bypass the host match.
  NSArray<NSString *> *hostPrefixes = @[
    @"localhost\\.?$",
    @"localhost\\.?[:/]",
    @"[^/]*\\.localhost\\.?$",
    @"[^/]*\\.localhost\\.?[:/]",
    @"local\\.?$",
    @"local\\.?[:/]",
    @"[^/]*\\.local\\.?$",
    @"[^/]*\\.local\\.?[:/]",
    @"internal\\.?$",
    @"internal\\.?[:/]",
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
  NSData *data = [NSJSONSerialization dataWithJSONObject:rules options:0 error:nil];
  return data ? [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding] : @"[]";
}

static BOOL isPubliclyRoutableIPv4(uint32_t addrHostOrder) {
  uint8_t a = (uint8_t)((addrHostOrder >> 24) & 0xffu);
  uint8_t b = (uint8_t)((addrHostOrder >> 16) & 0xffu);
  uint8_t c = (uint8_t)((addrHostOrder >> 8) & 0xffu);

  if (a == 0) return NO;                            // 0.0.0.0/8 "this network"
  if (a == 10) return NO;                           // 10.0.0.0/8 private
  if (a == 100 && b >= 64 && b <= 127) return NO;   // 100.64.0.0/10 shared/CGNAT
  if (a == 127) return NO;                          // 127.0.0.0/8 loopback
  if (a == 169 && b == 254) return NO;              // 169.254.0.0/16 link-local
  if (a == 172 && b >= 16 && b <= 31) return NO;    // 172.16.0.0/12 private
  if (a == 192 && b == 0 && c == 0) return NO;      // 192.0.0.0/24 IETF protocol assignments
  if (a == 192 && b == 0 && c == 2) return NO;      // 192.0.2.0/24 documentation (TEST-NET-1)
  if (a == 192 && b == 88 && c == 99) return NO;    // 192.88.99.0/24 6to4 relay anycast
  if (a == 192 && b == 168) return NO;              // 192.168.0.0/16 private
  if (a == 198 && (b == 18 || b == 19)) return NO;  // 198.18.0.0/15 benchmarking
  if (a == 198 && b == 51 && c == 100) return NO;   // 198.51.100.0/24 documentation (TEST-NET-2)
  if (a == 203 && b == 0 && c == 113) return NO;    // 203.0.113.0/24 documentation (TEST-NET-3)
  if (a >= 224) return NO;                          // 224.0.0.0/4 multicast, 240.0.0.0/4 reserved
  return YES;
}

static BOOL isPubliclyRoutableIPv6(const struct in6_addr *addr) {
  const uint8_t *bytes = addr->s6_addr;
  uint16_t segs[8];
  for (int i = 0; i < 8; i++) {
    segs[i] = (uint16_t)(((uint16_t)bytes[i * 2] << 8) | bytes[i * 2 + 1]);
  }
  // Reserved 0000::/16 (covers ::/128, ::1/128, ::/96 IPv4-compatible, ::ffff:0:0/96
  // IPv4-mapped, and ::ffff:0:0:0/96 IPv4-translated).
  if (segs[0] == 0) return NO;
  // Discard-only prefix (0100::/64)
  if (segs[0] == 0x0100u && segs[1] == 0 && segs[2] == 0 && segs[3] == 0) return NO;
  // NAT64 well-known and local-use prefixes (64:ff9b::/96, 64:ff9b:1::/48)
  if (segs[0] == 0x0064u && segs[1] == 0xff9bu) return NO;
  // Teredo tunneling (2001:0000::/32)
  if (segs[0] == 0x2001u && segs[1] == 0x0000u) return NO;
  // Benchmarking (2001:0002::/32, covering 2001:0002::/48)
  if (segs[0] == 0x2001u && segs[1] == 0x0002u) return NO;
  // Documentation prefix (2001:db8::/32)
  if (segs[0] == 0x2001u && segs[1] == 0x0db8u) return NO;
  // 6to4 prefix (2002::/16)
  if (segs[0] == 0x2002u) return NO;
  // Unique Local Addresses (fc00::/7)
  if ((segs[0] & 0xfe00u) == 0xfc00u) return NO;
  // Link-local unicast (fe80::/10) and deprecated site-local (fec0::/10)
  if ((segs[0] & 0xffc0u) == 0xfe80u || (segs[0] & 0xffc0u) == 0xfec0u) return NO;
  // Multicast (ff00::/8)
  if ((segs[0] & 0xff00u) == 0xff00u) return NO;
  return YES;
}

static BOOL isAllowedHttpNavigationURL(NSURL *url) {
  if (!url) return NO;
  if (url.user.length > 0 || url.password.length > 0) {
    return NO;
  }
  NSString *host = url.host;
  if (!host || host.length == 0) return NO;
  if ([host hasPrefix:@"["] && [host hasSuffix:@"]"] && host.length >= 2) {
    host = [host substringWithRange:NSMakeRange(1, host.length - 2)];
  }
  NSString *normalized = host.lowercaseString;
  while (normalized.length > 0 && [normalized hasSuffix:@"."]) {
    normalized = [normalized substringToIndex:normalized.length - 1];
  }
  if (normalized.length == 0) return NO;

  if ([normalized isEqualToString:@"localhost"] || [normalized hasSuffix:@".localhost"] ||
      [normalized isEqualToString:@"local"] || [normalized hasSuffix:@".local"] ||
      [normalized isEqualToString:@"internal"] || [normalized hasSuffix:@".internal"]) {
    return NO;
  }

  NSRange pctRange = [normalized rangeOfString:@"%"];
  NSString *ipCandidate = (pctRange.location != NSNotFound)
                              ? [normalized substringToIndex:pctRange.location]
                              : normalized;
  const char *cHost = ipCandidate.UTF8String;
  if (!cHost || strlen(cHost) != [ipCandidate lengthOfBytesUsingEncoding:NSUTF8StringEncoding]) {
    return NO;
  }

  struct in_addr v4;
  if (inet_pton(AF_INET, cHost, &v4) == 1) {
    return isPubliclyRoutableIPv4(ntohl(v4.s_addr));
  }
  struct in6_addr v6;
  if (inet_pton(AF_INET6, cHost, &v6) == 1) {
    return isPubliclyRoutableIPv6(&v6);
  }
  if ([normalized containsString:@":"] || pctRange.location != NSNotFound ||
      [normalized containsString:@"["] || [normalized containsString:@"]"]) {
    return NO;
  }
  return YES;
}

static NSString *const kCaptureHookJS =
    @"(function(){"
    @"try{delete window.RTCPeerConnection;}catch(_){}"
    @"try{delete window.webkitRTCPeerConnection;}catch(_){}"
    @"window.alert=function(){};window.confirm=function(){return false;};window.prompt=function(){return null;};"
    @"var msgs=[];var MAX=20;var MAXC=500;"
    @"function fmt(a){try{if(typeof a==='string')return a;return JSON.stringify(a);}catch(_){return String(a);}}"
    @"function push(level,args){"
    @"  if(msgs.length>=MAX)return;"
    @"  var text=Array.prototype.slice.call(args).map(fmt).join(' ');"
    @"  if(text.length>MAXC)text=text.slice(0,MAXC);"
    @"  msgs.push({level:level,text:text});"
    @"}"
    @"['log','info','warn','error'].forEach(function(k){"
    @"  var orig=console[k];"
    @"  var lvl=k==='warn'?'warning':k;"
    @"  console[k]=function(){push(lvl,arguments);if(orig)return orig.apply(console,arguments);};"
    @"});"
    @"window.addEventListener('error',function(e){push('error',[e.message||'Script error']);});"
    @"window.addEventListener('unhandledrejection',function(e){push('error',['Unhandled rejection:',e.reason]);});"
    @"window.__coworkPreviewMsgs=msgs;"
    @"})();";

@interface CoworkPreviewRunner : NSObject <WKNavigationDelegate, WKUIDelegate>
@property(nonatomic, strong) NSWindow *window;
@property(nonatomic, strong) WKWebView *webView;
@property(nonatomic, copy) NSString *html;
@property(nonatomic, assign) NSInteger width;
@property(nonatomic, copy) NSString *appearance;
@property(nonatomic, copy) NSString *clickSelector;
@property(nonatomic, strong) NSNumber *clicked;
@property(nonatomic, assign) BOOL captureScreenshot;
@property(nonatomic, assign) BOOL renderPdf;
@property(nonatomic, copy) NSArray<NSNumber *> *measureWidths;
@property(nonatomic, assign) NSInteger timeoutMs;
@property(nonatomic, assign) BOOL finished;
@property(nonatomic, assign) BOOL initialLoaded;
@property(nonatomic, strong) NSDictionary *resultDict;
@end

@implementation CoworkPreviewRunner

- (void)finishWithDict:(NSDictionary *)dict {
  if (self.finished) {
    return;
  }
  self.finished = YES;
  self.resultDict = dict;
  self.webView.navigationDelegate = nil;
  self.webView.UIDelegate = nil;
  [self.window orderOut:nil];
  self.window = nil;
  self.webView = nil;
  CFRunLoopStop(CFRunLoopGetMain());
}

- (void)finishWithError:(NSString *)msg {
  [self finishWithDict:@{@"error" : msg ?: @"Preview failed"}];
}

- (void)start {
  __weak typeof(self) weakSelf = self;
  int64_t delayNs = (int64_t)MAX(1000, self.timeoutMs) * NSEC_PER_MSEC;
  dispatch_after(dispatch_time(DISPATCH_TIME_NOW, delayNs), dispatch_get_main_queue(), ^{
    __strong typeof(weakSelf) strong = weakSelf;
    if (strong && !strong.finished) {
      [strong finishWithError:@"Timed out while rendering HTML preview"];
    }
  });

  WKContentRuleListStore *store = [WKContentRuleListStore defaultStore];
  [store compileContentRuleListForIdentifier:@"cowork-html-preview-ssrf-v4"
                      encodedContentRuleList:buildSsrfContentRules()
                           completionHandler:^(WKContentRuleList *ruleList, NSError *error) {
                             __strong typeof(weakSelf) strong = weakSelf;
                             if (!strong || strong.finished) {
                               return;
                             }
                             if (error || !ruleList) {
                               [strong finishWithError:
                                           [NSString stringWithFormat:
                                                         @"Failed to compile preview filter: %@",
                                                         error.localizedDescription ?: @"unknown"]];
                               return;
                             }
                             [strong launchWebViewWithRuleList:ruleList];
                           }];
}

- (void)launchWebViewWithRuleList:(WKContentRuleList *)ruleList {
  WKWebViewConfiguration *cfg = [[WKWebViewConfiguration alloc] init];
  cfg.websiteDataStore = [WKWebsiteDataStore nonPersistentDataStore];
  cfg.suppressesIncrementalRendering = NO;

  WKUserContentController *ucc = [[WKUserContentController alloc] init];
  [ucc addContentRuleList:ruleList];
  WKUserScript *hook =
      [[WKUserScript alloc] initWithSource:kCaptureHookJS
                             injectionTime:WKUserScriptInjectionTimeAtDocumentStart
                          forMainFrameOnly:YES];
  [ucc addUserScript:hook];
  cfg.userContentController = ucc;

  NSRect frame = NSMakeRect(0, 0, self.width, 400);
  NSWindow *win = [[NSWindow alloc] initWithContentRect:NSMakeRect(-20000, -20000, self.width, 400)
                                              styleMask:NSWindowStyleMaskBorderless
                                                backing:NSBackingStoreBuffered
                                                  defer:NO];
  win.releasedWhenClosed = NO;
  win.alphaValue = 0.0;
  win.ignoresMouseEvents = YES;
  win.collectionBehavior = NSWindowCollectionBehaviorStationary |
                           NSWindowCollectionBehaviorIgnoresCycle |
                           NSWindowCollectionBehaviorTransient;
  if ([self.appearance isEqualToString:@"light"]) {
    win.appearance = [NSAppearance appearanceNamed:NSAppearanceNameAqua];
  } else if ([self.appearance isEqualToString:@"dark"]) {
    win.appearance = [NSAppearance appearanceNamed:NSAppearanceNameDarkAqua];
  }

  WKWebView *wv = [[WKWebView alloc] initWithFrame:frame configuration:cfg];
  wv.navigationDelegate = self;
  wv.UIDelegate = self;
  wv.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
  if (@available(macOS 12.0, *)) {
    wv.underPageBackgroundColor = [NSColor clearColor];
  }

  win.contentView = wv;
  [win orderBack:nil];

  self.window = win;
  self.webView = wv;

  NSURL *base = [NSURL URLWithString:kPreviewBaseURL];
  [wv loadHTMLString:self.html baseURL:base];
}

- (void)webView:(WKWebView *)webView
    decidePolicyForNavigationAction:(WKNavigationAction *)navigationAction
                    decisionHandler:(void (^)(WKNavigationActionPolicy))decisionHandler {
  NSURL *url = navigationAction.request.URL;
  NSString *str = url.absoluteString ?: @"";
  if (navigationAction.targetFrame.isMainFrame) {
    if (!self.initialLoaded &&
        ([str isEqualToString:kPreviewBaseURL] || [str isEqualToString:@"about:blank"] ||
         str.length == 0)) {
      decisionHandler(WKNavigationActionPolicyAllow);
      return;
    }
    decisionHandler(WKNavigationActionPolicyCancel);
    return;
  }
  NSString *scheme = url.scheme.lowercaseString;
  if ([scheme isEqualToString:@"https"] || [scheme isEqualToString:@"http"]) {
    decisionHandler(isAllowedHttpNavigationURL(url) ? WKNavigationActionPolicyAllow
                                                    : WKNavigationActionPolicyCancel);
    return;
  }
  if ([scheme isEqualToString:@"about"] || [scheme isEqualToString:@"data"] ||
      [scheme isEqualToString:@"blob"]) {
    decisionHandler(WKNavigationActionPolicyAllow);
    return;
  }
  decisionHandler(WKNavigationActionPolicyCancel);
}

- (WKWebView *)webView:(WKWebView *)webView
    createWebViewWithConfiguration:(WKWebViewConfiguration *)configuration
               forNavigationAction:(WKNavigationAction *)navigationAction
                    windowFeatures:(WKWindowFeatures *)windowFeatures {
  return nil;
}

- (void)webView:(WKWebView *)webView
    didFailNavigation:(WKNavigation *)navigation
            withError:(NSError *)error {
  if (!self.initialLoaded && error.code != NSURLErrorCancelled) {
    [self finishWithError:error.localizedDescription];
  }
}

- (void)webView:(WKWebView *)webView
    didFailProvisionalNavigation:(WKNavigation *)navigation
                       withError:(NSError *)error {
  if (!self.initialLoaded && error.code != NSURLErrorCancelled) {
    [self finishWithError:error.localizedDescription];
  }
}

- (void)webViewWebContentProcessDidTerminate:(WKWebView *)webView {
  [self finishWithError:@"WebKit content process terminated unexpectedly"];
}

- (void)webView:(WKWebView *)webView didFinishNavigation:(WKNavigation *)navigation {
  if (self.finished || self.initialLoaded) {
    return;
  }
  self.initialLoaded = YES;
  __weak typeof(self) weakSelf = self;
  NSString *waitJS =
      @"return new Promise(function(resolve){"
      @"  var done=false;function go(){if(done)return;done=true;resolve(true);}"
      @"  setTimeout(go,350);"
      @"  if(document.fonts&&document.fonts.ready){document.fonts.ready.then(function(){setTimeout(go,80);},go);}else{setTimeout(go,120);}"
      @"});";
  [webView callAsyncJavaScript:waitJS
                     arguments:nil
                       inFrame:nil
                inContentWorld:WKContentWorld.pageWorld
             completionHandler:^(id _Nullable result, NSError *_Nullable error) {
               __strong typeof(weakSelf) strong = weakSelf;
               if (strong && !strong.finished) {
                 [strong maybeClickAndInspect];
               }
             }];
}

- (void)maybeClickAndInspect {
  if (self.clickSelector.length == 0) {
    [self inspectDocument];
    return;
  }
  __weak typeof(self) weakSelf = self;
  NSString *clickJS =
      @"return new Promise(function(resolve){"
      @"  try{"
      @"    var el=document.querySelector(selector);"
      @"    if(!el){resolve(false);return;}"
      @"    if(typeof el.click==='function'){el.click();}"
      @"    else{el.dispatchEvent(new MouseEvent('click',{bubbles:true,cancelable:true}));}"
      @"    setTimeout(function(){resolve(true);},80);"
      @"  }catch(e){"
      @"    if(Array.isArray(window.__coworkPreviewMsgs)&&window.__coworkPreviewMsgs.length<20){"
      @"      window.__coworkPreviewMsgs.push({level:'error',text:'click selector failed: '+String(e&&e.message||e)});"
      @"    }"
      @"    resolve(false);"
      @"  }"
      @"});";
  [self.webView callAsyncJavaScript:clickJS
                          arguments:@{@"selector" : self.clickSelector}
                            inFrame:nil
                     inContentWorld:WKContentWorld.pageWorld
                  completionHandler:^(id _Nullable result, NSError *_Nullable error) {
                    __strong typeof(weakSelf) strong = weakSelf;
                    if (!strong || strong.finished) return;
                    BOOL didClick =
                        [result isKindOfClass:[NSNumber class]] && [result boolValue];
                    strong.clicked = @(didClick);
                    [strong inspectDocument];
                  }];
}

- (void)inspectDocument {
  // Collapse viewport briefly to 80px so `scrollHeight` reflects true content height rather than
  // the initial 400px window height.
  [self resizeToWidth:self.width height:kMinHeight];
  __weak typeof(self) weakSelf = self;
  NSString *inspectJS =
      @"return new Promise(function(resolve){setTimeout(function(){"
      @"  var r=document.documentElement,b=document.body;"
      @"  if(r)void r.offsetHeight;"
      @"  var h=Math.ceil(Math.max(r?r.scrollHeight:0,r?r.getBoundingClientRect().height:0,b?b.scrollHeight:0,1));"
      @"  var missing=[];"
      @"  var imgs=document.querySelectorAll('img');"
      @"  for(var i=0;i<imgs.length;i++){"
      @"    var im=imgs[i];"
      @"    if(!im.complete||im.naturalWidth===0){"
      @"      var s=im.getAttribute('src')||'';"
      @"      if(s&&s.length<512&&missing.indexOf(s)===-1)missing.push(s);"
      @"    }"
      @"  }"
      @"  var msgs=Array.isArray(window.__coworkPreviewMsgs)?window.__coworkPreviewMsgs:[];"
      @"  resolve({height:h,missing:missing,msgs:msgs});"
      @"},40);});";
  [self.webView callAsyncJavaScript:inspectJS
                          arguments:nil
                            inFrame:nil
                     inContentWorld:WKContentWorld.pageWorld
                  completionHandler:^(id _Nullable result, NSError *_Nullable error) {
                    __strong typeof(weakSelf) strong = weakSelf;
                    if (!strong || strong.finished) {
                      return;
                    }
                    NSDictionary *info = [result isKindOfClass:[NSDictionary class]] ? result : @{};
                    NSInteger contentHeight = [info[@"height"] integerValue];
                    if (contentHeight < kMinHeight) contentHeight = kMinHeight;
                    if (contentHeight > kMaxFitHeight) contentHeight = kMaxFitHeight;
                    NSArray *missing =
                        [info[@"missing"] isKindOfClass:[NSArray class]] ? info[@"missing"] : @[];
                    NSArray *rawMsgs =
                        [info[@"msgs"] isKindOfClass:[NSArray class]] ? info[@"msgs"] : @[];
                    NSMutableArray *msgs = [NSMutableArray array];
                    for (id item in rawMsgs) {
                      if ((NSInteger)msgs.count >= kMaxConsoleMessages) break;
                      if ([item isKindOfClass:[NSDictionary class]]) {
                        NSString *lvl = [item[@"level"] isKindOfClass:[NSString class]]
                                            ? item[@"level"]
                                            : @"log";
                        NSString *txt = [item[@"text"] isKindOfClass:[NSString class]]
                                            ? item[@"text"]
                                            : @"";
                        if ((NSInteger)txt.length > kMaxConsoleChars) {
                          txt = [txt substringToIndex:kMaxConsoleChars];
                        }
                        [msgs addObject:@{@"level" : lvl, @"text" : txt}];
                      }
                    }
                    NSMutableArray<NSArray<NSNumber *> *> *heights = [NSMutableArray array];
                    [strong measureAtIndex:0
                                  intoList:heights
                                completion:^{
                                  if (strong.finished) return;
                                  if (strong.renderPdf) {
                                    [strong capturePdfWithContentHeight:contentHeight
                                                               messages:msgs
                                                          missingImages:missing];
                                  } else if (strong.captureScreenshot) {
                                    [strong captureWithContentHeight:contentHeight
                                                            messages:msgs
                                                       missingImages:missing
                                                             heights:heights];
                                  } else {
                                    NSMutableDictionary *res = [@{
                                      @"width" : @(strong.width),
                                      @"contentHeight" : @(contentHeight),
                                      @"capturedHeight" : @(0),
                                      @"consoleMessages" : msgs,
                                      @"missingImages" : missing,
                                      @"screenshotBase64" : @"",
                                      @"screenshotWidth" : @(0),
                                      @"screenshotHeight" : @(0),
                                      @"heights" : heights,
                                    } mutableCopy];
                                    if (strong.clicked != nil) res[@"clicked"] = strong.clicked;
                                    [strong finishWithDict:res];
                                  }
                                }];
                  }];
}

- (void)resizeToWidth:(NSInteger)w height:(NSInteger)h {
  NSRect winFrame = NSMakeRect(-20000, -20000, w, h);
  [self.window setFrame:winFrame display:NO];
  [self.webView setFrame:NSMakeRect(0, 0, w, h)];
  [self.webView layoutSubtreeIfNeeded];
}

- (void)measureAtIndex:(NSUInteger)idx
              intoList:(NSMutableArray<NSArray<NSNumber *> *> *)heights
            completion:(void (^)(void))done {
  if (self.finished || idx >= self.measureWidths.count) {
    done();
    return;
  }
  NSInteger w = self.measureWidths[idx].integerValue;
  if (w < 120 || w > 4000) {
    [self measureAtIndex:idx + 1 intoList:heights completion:done];
    return;
  }
  [self resizeToWidth:w height:kMinHeight];
  __weak typeof(self) weakSelf = self;
  NSString *js =
      @"return new Promise(function(resolve){setTimeout(function(){"
      @"  var r=document.documentElement,b=document.body;"
      @"  if(r)void r.offsetHeight;"
      @"  resolve(Math.ceil(Math.max(r?r.scrollHeight:0,r?r.getBoundingClientRect().height:0,b?b.scrollHeight:0,1)));"
      @"},20);});";
  [self.webView callAsyncJavaScript:js
                          arguments:nil
                            inFrame:nil
                     inContentWorld:WKContentWorld.pageWorld
                  completionHandler:^(id _Nullable result, NSError *_Nullable error) {
                    __strong typeof(weakSelf) strong = weakSelf;
                    if (!strong || strong.finished) return;
                    NSInteger h = [result integerValue];
                    if (h < kMinHeight) h = kMinHeight;
                    if (h > kMaxFitHeight) h = kMaxFitHeight;
                    [heights addObject:@[ @(w), @(h) ]];
                    [strong measureAtIndex:idx + 1 intoList:heights completion:done];
                  }];
}

- (void)capturePdfWithContentHeight:(NSInteger)contentHeight
                           messages:(NSArray *)msgs
                      missingImages:(NSArray *)missing {
  if (@available(macOS 11.0, *)) {
    NSInteger pdfHeight = MAX(contentHeight, kMinHeight);
    [self resizeToWidth:self.width height:pdfHeight];
    __weak typeof(self) weakSelf = self;
    [self.webView
        callAsyncJavaScript:
            @"return new Promise(function(r){setTimeout(function(){if(document.documentElement)void document.documentElement.offsetHeight;r(true);},40);});"
                  arguments:nil
                    inFrame:nil
             inContentWorld:WKContentWorld.pageWorld
          completionHandler:^(id _Nullable result, NSError *_Nullable error) {
            __strong typeof(weakSelf) strong = weakSelf;
            if (!strong || strong.finished) return;
            WKPDFConfiguration *pdfCfg = [[WKPDFConfiguration alloc] init];
            pdfCfg.rect = NSMakeRect(0, 0, strong.width, pdfHeight);
            [strong.webView
                createPDFWithConfiguration:pdfCfg
                         completionHandler:^(NSData *_Nullable pdfData, NSError *_Nullable pdfErr) {
                           __strong typeof(weakSelf) s2 = weakSelf;
                           if (!s2 || s2.finished) return;
                           if (pdfErr || !pdfData || pdfData.length == 0) {
                             [s2 finishWithError:pdfErr.localizedDescription
                                                     ?: @"PDF capture returned no data"];
                             return;
                           }
                           NSString *b64 = [pdfData base64EncodedStringWithOptions:0];
                           [s2 finishWithDict:@{
                             @"width" : @(s2.width),
                             @"contentHeight" : @(contentHeight),
                             @"capturedHeight" : @(pdfHeight),
                             @"consoleMessages" : msgs,
                             @"missingImages" : missing,
                             @"pdfBase64" : b64,
                           }];
                         }];
          }];
  } else {
    [self finishWithError:@"unsupported_platform"];
  }
}

- (void)captureWithContentHeight:(NSInteger)contentHeight
                        messages:(NSArray *)msgs
                   missingImages:(NSArray *)missing
                         heights:(NSArray *)heights {
  NSInteger capturedHeight = MIN(MAX(contentHeight, kMinHeight), kMaxCaptureHeight);
  [self resizeToWidth:self.width height:capturedHeight];
  __weak typeof(self) weakSelf = self;
  [self.webView
      callAsyncJavaScript:
          @"return new Promise(function(r){setTimeout(function(){if(document.documentElement)void document.documentElement.offsetHeight;r(true);},40);});"
                arguments:nil
                  inFrame:nil
           inContentWorld:WKContentWorld.pageWorld
        completionHandler:^(id _Nullable result, NSError *_Nullable error) {
          __strong typeof(weakSelf) strong = weakSelf;
          if (!strong || strong.finished) return;
          WKSnapshotConfiguration *snapCfg = [[WKSnapshotConfiguration alloc] init];
          snapCfg.rect = NSMakeRect(0, 0, strong.width, capturedHeight);
          snapCfg.afterScreenUpdates = YES;
          [strong.webView
              takeSnapshotWithConfiguration:snapCfg
                          completionHandler:^(NSImage *_Nullable image, NSError *_Nullable snapErr) {
                            __strong typeof(weakSelf) s2 = weakSelf;
                            if (!s2 || s2.finished) return;
                            if (snapErr || !image) {
                              [s2 finishWithError:snapErr.localizedDescription
                                                      ?: @"Snapshot capture returned no image"];
                              return;
                            }
                            CGImageRef cg = [image CGImageForProposedRect:NULL
                                                                  context:nil
                                                                    hints:nil];
                            if (!cg) {
                              [s2 finishWithError:@"Failed to convert snapshot to CGImage"];
                              return;
                            }
                            NSBitmapImageRep *rep = [[NSBitmapImageRep alloc] initWithCGImage:cg];
                            NSData *png = [rep representationUsingType:NSBitmapImageFileTypePNG
                                                            properties:@{}];
                            if (!png) {
                              [s2 finishWithError:@"Failed to encode snapshot as PNG"];
                              return;
                            }
                            NSString *b64 = [png base64EncodedStringWithOptions:0];
                            NSMutableDictionary *res = [@{
                              @"width" : @(s2.width),
                              @"contentHeight" : @(contentHeight),
                              @"capturedHeight" : @(capturedHeight),
                              @"consoleMessages" : msgs,
                              @"missingImages" : missing,
                              @"screenshotBase64" : b64,
                              @"screenshotWidth" : @((NSInteger)CGImageGetWidth(cg)),
                              @"screenshotHeight" : @((NSInteger)CGImageGetHeight(cg)),
                              @"heights" : heights,
                            } mutableCopy];
                            if (s2.clicked != nil) res[@"clicked"] = s2.clicked;
                            [s2 finishWithDict:res];
                          }];
        }];
}

@end

char *cowork_html_preview_run(const char *request_json_utf8) {
  @autoreleasepool {
    if (!request_json_utf8) {
      return strdup("{\"error\":\"Missing preview request\"}");
    }
    NSData *data = [NSData dataWithBytes:request_json_utf8 length:strlen(request_json_utf8)];
    NSError *parseErr = nil;
    id parsed = [NSJSONSerialization JSONObjectWithData:data options:0 error:&parseErr];
    if (parseErr || ![parsed isKindOfClass:[NSDictionary class]]) {
      return strdup("{\"error\":\"Invalid preview request JSON\"}");
    }
    NSDictionary *req = (NSDictionary *)parsed;
    NSString *html = [req[@"html"] isKindOfClass:[NSString class]] ? req[@"html"] : nil;
    if (!html || html.length == 0) {
      return strdup("{\"error\":\"Empty HTML input\"}");
    }
    NSInteger width = [req[@"width"] isKindOfClass:[NSNumber class]]
                          ? [req[@"width"] integerValue]
                          : 728;
    if (width < 120) width = 120;
    if (width > 4000) width = 4000;
    NSString *appearance =
        [req[@"appearance"] isKindOfClass:[NSString class]] ? req[@"appearance"] : nil;
    NSString *clickSelector =
        [req[@"clickSelector"] isKindOfClass:[NSString class]] ? req[@"clickSelector"] : nil;
    BOOL capture = [req[@"captureScreenshot"] isKindOfClass:[NSNumber class]]
                       ? [req[@"captureScreenshot"] boolValue]
                       : YES;
    BOOL renderPdf = [req[@"renderPdf"] isKindOfClass:[NSNumber class]]
                         ? [req[@"renderPdf"] boolValue]
                         : NO;
    NSArray<NSNumber *> *measureWidths =
        [req[@"measureWidths"] isKindOfClass:[NSArray class]] ? req[@"measureWidths"] : @[];
    NSInteger timeoutMs = [req[@"timeoutMs"] isKindOfClass:[NSNumber class]]
                              ? [req[@"timeoutMs"] integerValue]
                              : 8000;

    NSApplication *app = [NSApplication sharedApplication];
    [app setActivationPolicy:NSApplicationActivationPolicyProhibited];

    CoworkPreviewRunner *runner = [[CoworkPreviewRunner alloc] init];
    runner.html = html;
    runner.width = width;
    runner.appearance = appearance;
    runner.clickSelector = clickSelector;
    runner.captureScreenshot = capture;
    runner.renderPdf = renderPdf;
    runner.measureWidths = measureWidths;
    runner.timeoutMs = timeoutMs;

    dispatch_async(dispatch_get_main_queue(), ^{
      [runner start];
    });
    CFRunLoopRun();

    NSDictionary *out = runner.resultDict ?: @{@"error" : @"Preview loop exited without output"};
    NSData *outData = [NSJSONSerialization dataWithJSONObject:out options:0 error:nil];
    if (!outData) {
      return strdup("{\"error\":\"Failed to serialize preview response\"}");
    }
    char *buf = (char *)malloc(outData.length + 1);
    if (!buf) {
      return NULL;
    }
    memcpy(buf, outData.bytes, outData.length);
    buf[outData.length] = '\0';
    return buf;
  }
}

void cowork_html_preview_free(char *ptr) { free(ptr); }