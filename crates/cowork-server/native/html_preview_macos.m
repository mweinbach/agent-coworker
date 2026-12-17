#import <AppKit/AppKit.h>
#import <Foundation/Foundation.h>
#import <WebKit/WebKit.h>
#include <stdlib.h>
#include <string.h>

static NSString *const kPreviewBaseURL = @"https://cowork-preview.invalid/";
static const NSInteger kMaxConsoleMessages = 20;
static const NSInteger kMaxConsoleChars = 500;
static const NSInteger kMaxCaptureHeight = 4000;
static const NSInteger kMinHeight = 80;
static const NSInteger kMaxFitHeight = 20000;

static NSString *buildSsrfContentRules(void) {
  // WebKit WKContentRuleList regexes disallow `|` disjunctions, so expand each pattern into its
  // own rule across http(s) and ws(s).
  NSArray<NSString *> *hostPrefixes = @[
    @"localhost$",
    @"localhost[:/]",
    @"[^/]*\\.localhost$",
    @"[^/]*\\.localhost[:/]",
    @"127\\.",
    @"0\\.",
    @"10\\.",
    @"192\\.168\\.",
    @"169\\.254\\.",
    @"172\\.1[6-9]\\.",
    @"172\\.2[0-9]\\.",
    @"172\\.3[0-1]\\.",
    @"198\\.1[89]\\.",
    @"100\\.6[4-9]\\.",
    @"100\\.[7-9][0-9]\\.",
    @"100\\.1[0-1][0-9]\\.",
    @"100\\.12[0-7]\\.",
    @"\\[::1\\]",
    @"\\[::\\]",
    @"\\[fe[89ab]",
    @"\\[f[cd]",
    @"\\[::ffff:",
  ];
  NSMutableArray<NSDictionary *> *rules = [NSMutableArray array];
  [rules addObject:@{
    @"trigger" : @{@"url-filter" : @"^file://"},
    @"action" : @{@"type" : @"block"},
  }];
  for (NSString *scheme in @[ @"https?://", @"wss?://" ]) {
    for (NSString *host in hostPrefixes) {
      [rules addObject:@{
        @"trigger" : @{@"url-filter" : [NSString stringWithFormat:@"^%@%@", scheme, host]},
        @"action" : @{@"type" : @"block"},
      }];
    }
  }
  NSData *data = [NSJSONSerialization dataWithJSONObject:rules options:0 error:nil];
  return data ? [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding] : @"[]";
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
@property(nonatomic, assign) BOOL captureScreenshot;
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
  [store compileContentRuleListForIdentifier:@"cowork-html-preview-ssrf-v2"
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
  if ([scheme isEqualToString:@"https"] || [scheme isEqualToString:@"http"] ||
      [scheme isEqualToString:@"about"] || [scheme isEqualToString:@"data"] ||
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
                 [strong inspectDocument];
               }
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
                                  if (strong.captureScreenshot) {
                                    [strong captureWithContentHeight:contentHeight
                                                            messages:msgs
                                                       missingImages:missing
                                                             heights:heights];
                                  } else {
                                    [strong finishWithDict:@{
                                      @"width" : @(strong.width),
                                      @"contentHeight" : @(contentHeight),
                                      @"capturedHeight" : @(0),
                                      @"consoleMessages" : msgs,
                                      @"missingImages" : missing,
                                      @"screenshotBase64" : @"",
                                      @"screenshotWidth" : @(0),
                                      @"screenshotHeight" : @(0),
                                      @"heights" : heights,
                                    }];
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
                            [s2 finishWithDict:@{
                              @"width" : @(s2.width),
                              @"contentHeight" : @(contentHeight),
                              @"capturedHeight" : @(capturedHeight),
                              @"consoleMessages" : msgs,
                              @"missingImages" : missing,
                              @"screenshotBase64" : b64,
                              @"screenshotWidth" : @((NSInteger)CGImageGetWidth(cg)),
                              @"screenshotHeight" : @((NSInteger)CGImageGetHeight(cg)),
                              @"heights" : heights,
                            }];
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
    BOOL capture = [req[@"captureScreenshot"] isKindOfClass:[NSNumber class]]
                       ? [req[@"captureScreenshot"] boolValue]
                       : YES;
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
    runner.captureScreenshot = capture;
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