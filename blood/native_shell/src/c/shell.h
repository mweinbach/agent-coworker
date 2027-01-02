// The C side of `native_shell`. Every function runs on the thread that owns the windows.
//
// What the user does comes back through `cowork_shell_next`, one event at a time, as text: the kind, a line break, the
// number of the window, a line break, and then the rest. The kinds are
//   hover  1 or 0: files are over the window, or left it
//   at     x and y of the dragged files, with a line break between them, in millionths of the window's width and height.
//          y goes down. It follows "hover 1", comes again when they move, and stands right before "drop" and "image"
//   drop   paths with NUL bytes between them
//   image  a PNG that was dropped without a file
//   menu   the number of the menu item
//   tray   the number of the row, or "open" for a click on the icon itself
//   close  the user wants window 0 gone but not the app. Only on macOS
//   reopen the app was opened again while it showed no window. Only on macOS
//   page   the number of the page, a line break, and what happened to it: "loaded", "failed", "size" with its height in
//          points, or "link" with the address that was clicked, each with a line break before what follows
#pragma once
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#define COWORK_WINDOWS 64
#define COWORK_EVENTS 128

enum { COWORK_NORMAL = 0, COWORK_MAXIMIZED = 1, COWORK_FULL = 2, COWORK_AWAY = 3 };
enum { COWORK_FRONT = 0, COWORK_MINIMIZE = 1, COWORK_ZOOM = 2, COWORK_FULL_SCREEN = 3, COWORK_CLOSE = 4 };
enum { COWORK_CLIP_FILES = 0, COWORK_CLIP_PNG = 1, COWORK_CLIP_HTML = 2 };
// More HTML than this is neither put on the clipboard nor read from it.
#define COWORK_MAX_HTML (32u * 1024u * 1024u)

// `host` is the handle that `ui` gave, `window` the number that events get. Answers 1 once the window was found.
uint64_t cowork_shell_adopt(uint64_t host, uint64_t window, const uint8_t *title, size_t title_len);
void cowork_shell_forget(uint64_t window);
// Copies the next event and takes it off the queue. Answers its length, and leaves it there when `cap` is too small.
uint64_t cowork_shell_next(uint8_t *out, size_t cap);
// x, y, width, height and state, in the units of the system with y going down. Only the numbers of a normal window are
// ones to go back to.
uint64_t cowork_shell_frame(uint64_t window, int64_t *out, size_t cap);
uint64_t cowork_shell_place(uint64_t window, int64_t x, int64_t y, int64_t w, int64_t h, uint64_t maximized);
// x, y, width and height of the usable part of each screen, the main one first. Answers how many numbers there are.
uint64_t cowork_shell_areas(int64_t *out, size_t cap);
uint64_t cowork_shell_order(uint64_t window, uint64_t what);
// Where the top edge of a window takes clicks: x, y, width and height of each spot, in a picture that is `wide` points
// wide. Only Windows needs it, which otherwise drags the window from there.
void cowork_shell_clickable(uint64_t window, double wide, const double *at, size_t len);
// How large the interface of a window is, 1 being the usual size. macOS draws the buttons of the window itself, and makes
// them as large. The other systems do nothing.
void cowork_shell_buttons(uint64_t window, double scale);
// The colour, as 0xRRGGBB, of a window where nothing is drawn yet, such as while the system zooms it. Only macOS shows any.
void cowork_shell_ground(uint64_t window, uint64_t rgb);
// A window whose edge is dragged gets its new size before `ui` draws for it. This shows both at once. Call it after what
// `ui` presents and before it waits for events. Only macOS needs it.
void cowork_shell_resized(void);
// Lines of "menu TAB name", or "item TAB number TAB label TAB key TAB modifiers TAB flags". See `Menu` in lib.blood.
uint64_t cowork_shell_menus(const uint8_t *spec, size_t len);
// Rows are "number TAB label" lines, and an empty line is a rule. Answers 0 while there is no place for an icon.
uint64_t cowork_shell_tray(uint64_t on, const uint8_t *rows, size_t len);
// Copies the paths of files, with NUL bytes between them, a PNG off the clipboard when no text comes with it, or the HTML
// on it as the system keeps it. Answers the whole length, also when `cap` is too small.
uint64_t cowork_shell_clipboard(uint64_t kind, uint8_t *out, size_t cap);
// Puts text and the same as HTML on the clipboard. Answers 0 when it can't, and then leaves the clipboard alone or empty.
uint64_t cowork_shell_copy_html(const uint8_t *text, size_t text_len, const uint8_t *html, size_t html_len);
// Writes a photo, such as the HEIC of a phone, as an upright JPEG. Answers its length, or 0 when the system can't read it or
// `cap` is too small. Only macOS reads any. This one may run on any thread.
uint64_t cowork_shell_photo(const uint8_t *bytes, size_t len, uint8_t *out, size_t cap);
// Lets another process of this app come to the front.
void cowork_shell_yield(void);
// The version that Windows lists for the installed app, if the copy that runs is the one that the installer put there. Only
// Windows has such a list.
void cowork_shell_list_version(const uint8_t *version, size_t len);

// Pages of the server inside a window, above what `ui` draws. Answers 1 where there are any, which is macOS.
uint64_t cowork_shell_pages_live(void);
// Everything until the call with 0 reaches the screen at once, so that a page moves together with what is around it.
void cowork_shell_pages_hold(uint64_t on);
// Loads a page, which stays out of sight until it has a place. `slot` is a number of the caller's.
uint64_t cowork_shell_page_open(uint64_t window, uint64_t slot, const uint8_t *url, size_t url_len, const uint8_t *theme, size_t theme_len, const uint8_t *background, size_t background_len);
void cowork_shell_page_theme(uint64_t window, uint64_t slot, const uint8_t *theme, size_t theme_len, const uint8_t *background, size_t background_len);
// x, y, width and height of the page and of what may show of it, with y going down, and the size of a point. A page of
// which nothing may show is hidden, and stops drawing.
void cowork_shell_page_place(uint64_t window, uint64_t slot, const double *at, size_t len);
void cowork_shell_page_close(uint64_t window, uint64_t slot);

typedef struct { uint8_t *bytes; size_t len; } CoworkEvent;

typedef struct {
    CoworkEvent items[COWORK_EVENTS];
    size_t head, count;
    // The place that was told last.
    uint64_t at_window, at_x, at_y;
    int at_known;
} CoworkQueue;

// A full queue drops the event: nobody reads it any more.
static inline void cowork_push(CoworkQueue *q, const char *kind, uint64_t window, const void *rest, size_t len) {
    char head[48];
    size_t at = strlen(kind);
    char digits[24];
    size_t n = 0;
    uint64_t left = window;
    if (q->count == COWORK_EVENTS || at > 16) return;
    memcpy(head, kind, at);
    head[at++] = '\n';
    do { digits[n++] = (char)('0' + left % 10); left /= 10; } while (left);
    while (n) head[at++] = digits[--n];
    head[at++] = '\n';
    uint8_t *own = malloc(at + len + 1);
    if (!own) return;
    memcpy(own, head, at);
    if (len) memcpy(own + at, rest, len);
    q->items[(q->head + q->count++) % COWORK_EVENTS] = (CoworkEvent){ own, at + len };
}

static inline uint64_t cowork_take(CoworkQueue *q, uint8_t *out, size_t cap) {
    if (!q->count) return 0;
    CoworkEvent e = q->items[q->head];
    if (e.len > cap) return e.len;
    memcpy(out, e.bytes, e.len);
    free(e.bytes);
    q->head = (q->head + 1) % COWORK_EVENTS;
    q->count--;
    return e.len;
}

#define COWORK_WHOLE 1000000u

static inline uint64_t cowork_share(double at, double whole) {
    if (!(at > 0)) return 0;
    if (at >= whole) return COWORK_WHOLE;
    return (uint64_t)(at / whole * COWORK_WHOLE);
}

static inline size_t cowork_digits(char *out, uint64_t left) {
    char digits[24];
    size_t n = 0, at = 0;
    do { digits[n++] = (char)('0' + left % 10); left /= 10; } while (left);
    while (n) out[at++] = digits[--n];
    return at;
}

// Tells where dragged files are in a window. `again` tells it also when they didn't move. A place that nobody read yet
// gives way to the next one, so that moving never fills the queue.
static inline void cowork_push_at(CoworkQueue *q, uint64_t window, double x, double y, double w, double h, int again) {
    if (!(w > 0) || !(h > 0)) return;
    uint64_t sx = cowork_share(x, w), sy = cowork_share(y, h);
    if (!again && q->at_known && q->at_window == window && q->at_x == sx && q->at_y == sy) return;
    if (q->count && q->at_known && q->at_window == window) {
        CoworkEvent last = q->items[(q->head + q->count - 1) % COWORK_EVENTS];
        if (last.len > 3 && !memcmp(last.bytes, "at\n", 3)) { free(last.bytes); q->count--; }
    }
    char rest[48];
    size_t len = cowork_digits(rest, sx);
    rest[len++] = '\n';
    len += cowork_digits(rest + len, sy);
    q->at_window = window; q->at_x = sx; q->at_y = sy; q->at_known = 1;
    cowork_push(q, "at", window, rest, len);
}
