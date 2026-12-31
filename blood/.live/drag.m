// Drags the right edge of a window of another process with real mouse events, and says how its width follows.
#import <AppKit/AppKit.h>
static CGRect frame_of(pid_t pid, int *number) {
    NSArray *all = CFBridgingRelease(CGWindowListCopyWindowInfo(kCGWindowListOptionOnScreenOnly, kCGNullWindowID));
    CGRect best = CGRectZero;
    for (NSDictionary *w in all) {
        if ([w[(id)kCGWindowOwnerPID] intValue] != pid || [w[(id)kCGWindowLayer] intValue]) continue;
        CGRect r; CGRectMakeWithDictionaryRepresentation((CFDictionaryRef)w[(id)kCGWindowBounds], &r);
        if (r.size.width * r.size.height > best.size.width * best.size.height) { best = r; if (number) *number = [w[(id)kCGWindowNumber] intValue]; }
    }
    return best;
}
static void post(CGEventType type, CGPoint at) {
    CGEventRef e = CGEventCreateMouseEvent(NULL, type, at, kCGMouseButtonLeft);
    CGEventSetIntegerValueField(e, kCGMouseEventClickState, 1);
    CGEventPost(kCGHIDEventTap, e); CFRelease(e);
}
int main(int argc, char **argv) { @autoreleasepool {
    setbuf(stdout, NULL);
    pid_t pid = atoi(argv[1]);
    int bad = 0;
    double moves[] = { -120, 100, -60, 0, 80 };
    for (int d = 0; d < 5; d++) {
        CGRect r = frame_of(pid, NULL);
        CGPoint from = { CGRectGetMaxX(r) - 1, CGRectGetMidY(r) };
        printf("drag %d: window %.0f,%.0f %.0fx%.0f by %.0f\n", d, r.origin.x, r.origin.y, r.size.width, r.size.height, moves[d]);
        post(kCGEventMouseMoved, from); usleep(400000);
        post(kCGEventLeftMouseDown, from); usleep(150000);
        for (int k = 1; k <= 20; k++) {
            CGPoint at = { from.x + moves[d] * k / 20, from.y };
            post(kCGEventLeftMouseDragged, at); usleep(16000);
            if (k % 5 == 0) printf("   mouse %+.0f width %.0f\n", at.x - from.x, frame_of(pid, NULL).size.width);
        }
        usleep(300000);
        double held = frame_of(pid, NULL).size.width;
        CGPoint end = { from.x + moves[d], from.y };
        post(kCGEventLeftMouseUp, end); usleep(500000);
        // After the button is up the window must stay.
        post(kCGEventMouseMoved, (CGPoint){ end.x - 200, end.y }); usleep(500000);
        double after = frame_of(pid, NULL).size.width;
        BOOL ok = fabs(held - r.size.width - moves[d]) <= 3 && fabs(after - held) <= 1;
        printf("   held %.0f after %.0f  %s\n", held, after, ok ? "ok" : "BAD");
        bad += !ok;
    }
    printf("%d bad\n", bad);
    return bad ? 1 : 0;
} }
