/* The preview helper, ported from crates/cowork-server/native/html_preview_macos.m. It draws one page in a window that
 * nobody sees, and ends. See ../lib.blood for what is different. */
#import <AppKit/AppKit.h>
#import <Foundation/Foundation.h>
#import <WebKit/WebKit.h>
#include <errno.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static NSString *const kPreviewBaseURL = @"https://cowork-preview.invalid/";
static const NSInteger kMaxConsoleMessages = 20;
static const NSUInteger kMaxConsoleChars = 500;
static const NSInteger kMaxMissingImages = 100;
/* The page has up to 25 MiB, and JSON can make it longer. */
static const size_t kMaxRequestBytes = 64u * 1024u * 1024u;
static const NSInteger kMaxCaptureHeight = 4000;
static const NSInteger kMinHeight = 80;
static const NSInteger kMaxFitHeight = 20000;

/* A page is self-contained: images and scripts are in it, as data: or blob: addresses. So nothing may use the network, a
 * file or another app. The page itself has an address that no server can have. */
static NSString *buildContentRules(void) {
  NSMutableArray<NSDictionary *> *rules = [NSMutableArray array];
  for (NSString *filter in @[ @"^https?://", @"^wss?://", @"^ftp://", @"^file:" ]) {
    [rules addObject:@{
      @"trigger" : @{@"url-filter" : filter},
      @"action" : @{@"type" : @"block"},
    }];
  }
  [rules addObject:@{
    @"trigger" : @{@"url-filter" : @"^https://cowork-preview\\.invalid/$"},
    @"action" : @{@"type" : @"ignore-previous-rules"},
  }];
  NSData *data = [NSJSONSerialization dataWithJSONObject:rules options:0 error:nil];
  return data ? [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding] : nil;
}

/* What the page says can have half a character in it, which NSJSONSerialization refuses. A lossy
   conversion to UTF-8 gives nothing at all for such a text, so each half is replaced here. */
static NSString *cleanText(id value, NSUInteger most) {
  if (![value isKindOfClass:[NSString class]]) return @"";
  NSString *text = value;
  NSUInteger length = MIN(text.length, most);
  NSMutableString *clean = [NSMutableString stringWithCapacity:length];
  for (NSUInteger i = 0; i < length; i++) {
    unichar unit = [text characterAtIndex:i];
    if (CFStringIsSurrogateHighCharacter(unit) && i + 1 < length &&
        CFStringIsSurrogateLowCharacter([text characterAtIndex:i + 1])) {
      unichar pair[2] = {unit, [text characterAtIndex:++i]};
      [clean appendString:[NSString stringWithCharacters:pair length:2]];
      continue;
    }
    BOOL half = CFStringIsSurrogateHighCharacter(unit) || CFStringIsSurrogateLowCharacter(unit);
    unichar one = half ? 0xFFFD : unit;
    [clean appendString:[NSString stringWithCharacters:&one length:1]];
  }
  return clean;
}

/* Frames get this too: a frame without an address escapes the filter otherwise, as WebRTC isn't a request. */
static NSString *const kNoPeersJS =
    @"(function(){['RTCPeerConnection','webkitRTCPeerConnection','WebTransport'].forEach(function(k){"
    @"try{Object.defineProperty(window,k,{value:undefined,writable:false,configurable:false});}catch(_){}});})();";

static NSString *const kCaptureHookJS =
    @"(function(){"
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
  [store compileContentRuleListForIdentifier:@"cowork-html-preview-offline-v1"
                      encodedContentRuleList:buildContentRules()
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
  [ucc addUserScript:[[WKUserScript alloc] initWithSource:kNoPeersJS
                                             injectionTime:WKUserScriptInjectionTimeAtDocumentStart
                                          forMainFrameOnly:NO]];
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
                    NSInteger contentHeight = [info[@"height"] isKindOfClass:[NSNumber class]] ? [info[@"height"] integerValue] : 0;
                    if (contentHeight < kMinHeight) contentHeight = kMinHeight;
                    if (contentHeight > kMaxFitHeight) contentHeight = kMaxFitHeight;
                    NSMutableArray *missing = [NSMutableArray array];
                    if ([info[@"missing"] isKindOfClass:[NSArray class]]) {
                      for (id item in info[@"missing"]) {
                        if ((NSInteger)missing.count >= kMaxMissingImages) break;
                        [missing addObject:cleanText(item, 512)];
                      }
                    }
                    NSArray *rawMsgs =
                        [info[@"msgs"] isKindOfClass:[NSArray class]] ? info[@"msgs"] : @[];
                    NSMutableArray *msgs = [NSMutableArray array];
                    for (id item in rawMsgs) {
                      if ((NSInteger)msgs.count >= kMaxConsoleMessages) break;
                      if ([item isKindOfClass:[NSDictionary class]]) {
                        [msgs addObject:@{
                          @"level" : cleanText(item[@"level"], 32),
                          @"text" : cleanText(item[@"text"], kMaxConsoleChars),
                        }];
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
  id wanted = self.measureWidths[idx];
  NSInteger w = [wanted isKindOfClass:[NSNumber class]] ? [wanted integerValue] : 0;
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
                    NSInteger h = [result isKindOfClass:[NSNumber class]] ? [result integerValue] : 0;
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

static NSDictionary *failed(NSString *why) { return @{@"error" : why}; }

/* The request is one line. The other end keeps the pipe open. */
static NSData *readLine(int fd) {
  NSMutableData *all = [NSMutableData data];
  char piece[65536];
  for (;;) {
    ssize_t n = read(fd, piece, sizeof piece);
    if (n < 0 && errno == EINTR) continue;
    if (n <= 0) return all;
    const char *end = memchr(piece, '\n', (size_t)n);
    [all appendBytes:piece length:end ? (NSUInteger)(end - piece) : (NSUInteger)n];
    if (end) return all;
    if (all.length > kMaxRequestBytes) return nil;
  }
}

static BOOL writeAll(int fd, NSData *data) {
  const char *at = data.bytes;
  size_t left = data.length;
  while (left > 0) {
    ssize_t n = write(fd, at, left);
    if (n < 0 && errno == EINTR) continue;
    if (n <= 0) return NO;
    at += n;
    left -= (size_t)n;
  }
  return YES;
}

static NSDictionary *preview(NSData *line) {
  if (!line) return failed(@"Preview request exceeds limit");
  id parsed = [NSJSONSerialization JSONObjectWithData:line options:0 error:nil];
  if (![parsed isKindOfClass:[NSDictionary class]]) return failed(@"Invalid preview request JSON");
  NSDictionary *req = parsed;
  NSString *html = [req[@"html"] isKindOfClass:[NSString class]] ? req[@"html"] : nil;
  if (html.length == 0) return failed(@"Empty HTML input");
  NSInteger width = [req[@"width"] isKindOfClass:[NSNumber class]] ? [req[@"width"] integerValue] : 728;
  NSInteger timeoutMs =
      [req[@"timeoutMs"] isKindOfClass:[NSNumber class]] ? [req[@"timeoutMs"] integerValue] : 8000;

  [[NSApplication sharedApplication] setActivationPolicy:NSApplicationActivationPolicyProhibited];

  CoworkPreviewRunner *runner = [[CoworkPreviewRunner alloc] init];
  runner.html = html;
  runner.width = MIN(MAX(width, 120), 4000);
  runner.appearance = [req[@"appearance"] isKindOfClass:[NSString class]] ? req[@"appearance"] : nil;
  runner.captureScreenshot =
      [req[@"captureScreenshot"] isKindOfClass:[NSNumber class]] ? [req[@"captureScreenshot"] boolValue] : YES;
  runner.measureWidths = [req[@"measureWidths"] isKindOfClass:[NSArray class]] ? req[@"measureWidths"] : @[];
  runner.timeoutMs = timeoutMs;

  dispatch_async(dispatch_get_main_queue(), ^{
    [runner start];
  });
  // Something else may stop the loop, too.
  while (!runner.finished) CFRunLoopRun();
  return runner.resultDict ?: failed(@"Preview loop exited without output");
}

/* Reads one line with a request from `input` and writes one with the answer to `output`. 0 if that worked. */
int32_t cowork_html_preview_run(int32_t input, int32_t output) {
  @autoreleasepool {
    NSDictionary *out = [NSThread isMainThread] ? preview(readLine(input)) : failed(@"Preview needs the main thread");
    NSData *json = [NSJSONSerialization dataWithJSONObject:out options:0 error:nil];
    if (!json) return 1;
    NSMutableData *line = [json mutableCopy];
    [line appendBytes:"\n" length:1];
    return writeAll(output, line) ? 0 : 1;
  }
}
