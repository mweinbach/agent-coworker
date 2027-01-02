// See shell.h. `ui` has its own connection to the X server and drops the messages it doesn't know, so this has a second
// one. Files that are dragged come to a small window of our own, which every window of the app names as its proxy.
//
// `ui` prefers Wayland, which lets nobody ask where a window is, and which only tells the owner of a window about a
// drag. There a window isn't found, and only the clipboard and the tray work.
#define _GNU_SOURCE
#include "linux.h"

CoworkQueue cowork_queue;

#if __has_include(<xcb/xcb.h>)
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <pthread.h>
#include <signal.h>
#include <spawn.h>
#include <stdbool.h>
#include <stdio.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
#include <xcb/xcb.h>
#pragma comment(lib, "xcb")

extern char **environ;

#define MAX_BYTES (64u * 1024u * 1024u)

#define ATOMS(X) \
    X(XdndAware) X(XdndProxy) X(XdndEnter) X(XdndPosition) X(XdndStatus) X(XdndLeave) X(XdndDrop) X(XdndFinished) \
    X(XdndSelection) X(XdndTypeList) X(XdndActionCopy) X(CLIPBOARD) X(TARGETS) X(INCR) X(UTF8_STRING) X(COWORK_DATA) \
    X(WM_CHANGE_STATE) X(_NET_WM_PID) X(_NET_WM_NAME) X(_NET_FRAME_EXTENTS) X(_NET_WORKAREA) X(_NET_ACTIVE_WINDOW) \
    X(_NET_WM_STATE) X(_NET_WM_STATE_HIDDEN) X(_NET_WM_STATE_FULLSCREEN) X(_NET_WM_STATE_MAXIMIZED_VERT) \
    X(_NET_WM_STATE_MAXIMIZED_HORZ)
#define ATOM_ID(name) A_##name,
#define ATOM_NAME(name) #name,
enum { ATOMS(ATOM_ID) A_uri_list, A_png, A_html, A_html_utf8, A_plain, A_plain_utf8, A_COUNT };
static const char *const ATOM_NAMES[] = { ATOMS(ATOM_NAME) "text/uri-list", "image/png",
    "text/html", "text/html;charset=utf-8", "text/plain", "text/plain;charset=utf-8" };

static xcb_connection_t *g_x;
static xcb_screen_t *g_screen;
static xcb_window_t g_own;
static xcb_atom_t g_atoms[A_COUNT];
static xcb_window_t g_windows[COWORK_WINDOWS];

// The drag that is over a window.
static struct { xcb_window_t source, target; xcb_atom_t type; bool shown; int16_t x, y; } g_drag;

typedef struct { uint8_t *bytes; size_t len; } Bytes;

static bool connected(void) {
    static bool tried;
    if (tried) return g_x && !xcb_connection_has_error(g_x);
    tried = true;
    const char *display = getenv("DISPLAY");
    if (!display || !*display) return false;
    int at = 0;
    xcb_connection_t *x = xcb_connect(NULL, &at);
    if (!x || xcb_connection_has_error(x)) { if (x) xcb_disconnect(x); return false; }
    fcntl(xcb_get_file_descriptor(x), F_SETFD, FD_CLOEXEC);
    xcb_screen_iterator_t it = xcb_setup_roots_iterator(xcb_get_setup(x));
    while (at-- > 0 && it.rem > 1) xcb_screen_next(&it);
    if (!it.data) { xcb_disconnect(x); return false; }
    xcb_intern_atom_cookie_t asked[A_COUNT];
    for (int i = 0; i < A_COUNT; i++) asked[i] = xcb_intern_atom(x, 0, (uint16_t)strlen(ATOM_NAMES[i]), ATOM_NAMES[i]);
    for (int i = 0; i < A_COUNT; i++) {
        xcb_intern_atom_reply_t *r = xcb_intern_atom_reply(x, asked[i], NULL);
        g_atoms[i] = r ? r->atom : XCB_ATOM_NONE;
        free(r);
    }
    g_x = x;
    g_screen = it.data;
    g_own = xcb_generate_id(x);
    uint32_t values[] = { 1, XCB_EVENT_MASK_PROPERTY_CHANGE };
    xcb_create_window(x, XCB_COPY_FROM_PARENT, g_own, g_screen->root, -10, -10, 1, 1, 0, XCB_WINDOW_CLASS_INPUT_OUTPUT,
                      g_screen->root_visual, XCB_CW_OVERRIDE_REDIRECT | XCB_CW_EVENT_MASK, values);
    uint32_t version = 5;
    xcb_change_property(x, XCB_PROP_MODE_REPLACE, g_own, g_atoms[A_XdndAware], XCB_ATOM_ATOM, 32, 1, &version);
    xcb_change_property(x, XCB_PROP_MODE_REPLACE, g_own, g_atoms[A_XdndProxy], XCB_ATOM_WINDOW, 32, 1, &g_own);
    xcb_flush(x);
    return !xcb_connection_has_error(x);
}

static uint64_t number_of(xcb_window_t win) {
    for (uint64_t i = 0; i < COWORK_WINDOWS; i++) if (win && g_windows[i] == win) return i;
    return COWORK_WINDOWS;
}

static xcb_window_t window_at(uint64_t window) {
    return window < COWORK_WINDOWS && connected() ? g_windows[window] : XCB_NONE;
}

// The whole of a property, at most `MAX_BYTES`. `bytes` is one byte longer than `len`.
static Bytes property(xcb_window_t win, xcb_atom_t name, bool take, xcb_atom_t *type) {
    Bytes all = { NULL, 0 };
    if (type) *type = XCB_ATOM_NONE;
    for (;;) {
        xcb_get_property_reply_t *r = xcb_get_property_reply(
            g_x, xcb_get_property(g_x, take, win, name, XCB_GET_PROPERTY_TYPE_ANY, (uint32_t)(all.len / 4), 1u << 18), NULL);
        if (!r) break;
        size_t got = (size_t)xcb_get_property_value_length(r);
        if (type) *type = r->type;
        uint8_t *more = all.len + got <= MAX_BYTES ? realloc(all.bytes, all.len + got + 1) : NULL;
        if (!more) { free(r); free(all.bytes); return (Bytes){ NULL, 0 }; }
        all.bytes = more;
        if (got) memcpy(all.bytes + all.len, xcb_get_property_value(r), got);
        all.len += got;
        all.bytes[all.len] = 0;
        bool done = r->bytes_after == 0 || got == 0;
        free(r);
        if (done) break;
    }
    return all;
}

static bool numbers(xcb_window_t win, xcb_atom_t name, uint32_t *out, size_t count) {
    Bytes b = property(win, name, false, NULL);
    bool ok = b.bytes && b.len >= count * 4;
    if (ok) memcpy(out, b.bytes, count * 4);
    free(b.bytes);
    return ok;
}

static void send(xcb_window_t to, xcb_window_t window, int type, uint32_t mask, const uint32_t data[5]) {
    xcb_client_message_event_t ev = { .response_type = XCB_CLIENT_MESSAGE, .format = 32, .window = window, .type = g_atoms[type] };
    memcpy(ev.data.data32, data, sizeof ev.data.data32);
    xcb_send_event(g_x, 0, to, mask, (const char *)&ev);
}

static void tell_manager(xcb_window_t win, int type, const uint32_t data[5]) {
    send(g_screen->root, win, type, XCB_EVENT_MASK_SUBSTRUCTURE_NOTIFY | XCB_EVENT_MASK_SUBSTRUCTURE_REDIRECT, data);
    xcb_flush(g_x);
}

// Reading a selection. The owner answers with an event, and sends a long answer in pieces.

static xcb_generic_event_t *event_before(int64_t end) {
    for (;;) {
        xcb_generic_event_t *ev = xcb_poll_for_event(g_x);
        if (ev || xcb_connection_has_error(g_x)) return ev;
        struct timespec now;
        clock_gettime(CLOCK_MONOTONIC, &now);
        int64_t left = end - ((int64_t)now.tv_sec * 1000 + now.tv_nsec / 1000000);
        if (left <= 0) return NULL;
        struct pollfd fd = { xcb_get_file_descriptor(g_x), POLLIN, 0 };
        if (poll(&fd, 1, (int)left) < 0 && errno != EINTR) return NULL;
    }
}

static int64_t soon(int64_t ms) {
    struct timespec now;
    clock_gettime(CLOCK_MONOTONIC, &now);
    return (int64_t)now.tv_sec * 1000 + now.tv_nsec / 1000000 + ms;
}

static bool selection(int name, xcb_atom_t type, xcb_timestamp_t time, Bytes *out) {
    *out = (Bytes){ NULL, 0 };
    xcb_atom_t place = g_atoms[A_COWORK_DATA];
    xcb_delete_property(g_x, g_own, place);
    xcb_convert_selection(g_x, g_own, g_atoms[name], type, place, time);
    xcb_flush(g_x);
    // An app that hangs may not take this one with it.
    int64_t end = soon(800);
    for (;;) {
        xcb_generic_event_t *ev = event_before(end);
        if (!ev) return false;
        const xcb_selection_notify_event_t *note = (const xcb_selection_notify_event_t *)ev;
        bool ours = (ev->response_type & 0x7f) == XCB_SELECTION_NOTIFY && note->selection == g_atoms[name] && note->target == type;
        bool refused = ours && note->property == XCB_ATOM_NONE;
        free(ev);
        if (refused) return false;
        if (ours) break;
    }
    xcb_atom_t kind;
    Bytes first = property(g_own, place, true, &kind);
    if (kind != g_atoms[A_INCR]) { *out = first; return first.bytes != NULL; }
    free(first.bytes);
    Bytes all = { NULL, 0 };
    for (;;) {
        xcb_flush(g_x);
        xcb_generic_event_t *ev = event_before(soon(800));
        if (!ev) { free(all.bytes); return false; }
        const xcb_property_notify_event_t *note = (const xcb_property_notify_event_t *)ev;
        bool ready = (ev->response_type & 0x7f) == XCB_PROPERTY_NOTIFY && note->window == g_own && note->atom == place && note->state == XCB_PROPERTY_NEW_VALUE;
        free(ev);
        if (!ready) continue;
        Bytes part = property(g_own, place, true, NULL);
        if (!part.bytes) { free(all.bytes); return false; }
        if (!part.len) { free(part.bytes); *out = all; return all.bytes != NULL; }
        uint8_t *more = all.len + part.len <= MAX_BYTES ? realloc(all.bytes, all.len + part.len + 1) : NULL;
        if (!more) { free(part.bytes); free(all.bytes); return false; }
        memcpy(more + all.len, part.bytes, part.len);
        all.bytes = more;
        all.len += part.len;
        free(part.bytes);
    }
}

static int hex(uint8_t c) { return c >= '0' && c <= '9' ? c - '0' : (c | 32) >= 'a' && (c | 32) <= 'f' ? (c | 32) - 'a' + 10 : -1; }

// Turns a list of file URLs into paths in place, with NUL bytes between them. Files of another machine are left out.
static void paths_in(Bytes *b) {
    char host[256] = "";
    gethostname(host, sizeof host - 1);
    size_t at = 0, end = 0;
    while (at < b->len) {
        size_t stop = at;
        while (stop < b->len && b->bytes[stop] != '\n' && b->bytes[stop] != '\r' && b->bytes[stop] != 0) stop++;
        const uint8_t *line = b->bytes + at;
        size_t len = stop - at;
        at = stop + 1;
        if (len < 6 || memcmp(line, "file:", 5) != 0) continue;
        line += 5; len -= 5;
        if (len > 2 && line[0] == '/' && line[1] == '/') {
            line += 2; len -= 2;
            size_t named = 0;
            while (named < len && line[named] != '/') named++;
            bool here = named == 0 || (named == 9 && !memcmp(line, "localhost", 9)) || (named == strlen(host) && !memcmp(line, host, named));
            if (!here) continue;
            line += named; len -= named;
        }
        if (!len || line[0] != '/') continue;
        if (end) b->bytes[end++] = 0;
        for (size_t i = 0; i < len; i++) {
            int hi = line[i] == '%' && i + 2 < len ? hex(line[i + 1]) : -1;
            int lo = hi >= 0 ? hex(line[i + 2]) : -1;
            if (lo >= 0 && hi * 16 + lo) { b->bytes[end++] = (uint8_t)(hi * 16 + lo); i += 2; } else b->bytes[end++] = line[i];
        }
    }
    b->len = end;
}

static void drag_over(void) {
    if (g_drag.shown) cowork_push(&cowork_queue, "hover", number_of(g_drag.target), "0", 1);
    memset(&g_drag, 0, sizeof g_drag);
}

// The place of the drag is one on the screen.
static void drag_at(xcb_window_t win, int16_t x, int16_t y, int again) {
    xcb_get_geometry_cookie_t asked = xcb_get_geometry(g_x, win);
    xcb_translate_coordinates_cookie_t where = xcb_translate_coordinates(g_x, g_screen->root, win, x, y);
    xcb_get_geometry_reply_t *size = xcb_get_geometry_reply(g_x, asked, NULL);
    xcb_translate_coordinates_reply_t *at = xcb_translate_coordinates_reply(g_x, where, NULL);
    if (size && at) cowork_push_at(&cowork_queue, number_of(win), at->dst_x, at->dst_y, size->width, size->height, again);
    free(size);
    free(at);
}

static xcb_atom_t wanted(const xcb_atom_t *types, size_t count) {
    xcb_atom_t best = XCB_ATOM_NONE;
    for (size_t i = 0; i < count; i++) {
        if (types[i] == g_atoms[A_uri_list]) return types[i];
        if (types[i] == g_atoms[A_png]) best = types[i];
    }
    return best;
}

static void drag_message(const xcb_client_message_event_t *m) {
    const uint32_t *d = m->data.data32;
    if (m->type == g_atoms[A_XdndEnter]) {
        drag_over();
        g_drag.source = d[0];
        g_drag.target = m->window;
        if (d[1] & 1) {
            Bytes types = property(d[0], g_atoms[A_XdndTypeList], false, NULL);
            g_drag.type = types.bytes ? wanted((const xcb_atom_t *)(const void *)types.bytes, types.len / 4) : XCB_ATOM_NONE;
            free(types.bytes);
        } else g_drag.type = wanted(d + 2, 3);
        return;
    }
    if (!g_drag.source || d[0] != g_drag.source) return;
    bool takes = g_drag.type != XCB_ATOM_NONE && number_of(g_drag.target) < COWORK_WINDOWS;
    if (m->type == g_atoms[A_XdndPosition]) {
        uint32_t answer[5] = { g_drag.target, takes ? 3 : 2, 0, 0, takes ? g_atoms[A_XdndActionCopy] : XCB_ATOM_NONE };
        send(g_drag.source, g_drag.source, A_XdndStatus, 0, answer);
        g_drag.x = (int16_t)(d[2] >> 16);
        g_drag.y = (int16_t)(d[2] & 0xffff);
        if (takes) {
            bool first = !g_drag.shown;
            if (first) {
                g_drag.shown = true;
                cowork_push(&cowork_queue, "hover", number_of(g_drag.target), "1", 1);
            }
            drag_at(g_drag.target, g_drag.x, g_drag.y, first);
        }
    } else if (m->type == g_atoms[A_XdndLeave]) {
        drag_over();
    } else if (m->type == g_atoms[A_XdndDrop]) {
        xcb_window_t source = g_drag.source, target = g_drag.target;
        xcb_atom_t type = g_drag.type;
        uint64_t window = number_of(target);
        int16_t x = g_drag.x, y = g_drag.y;
        bool shown = g_drag.shown;
        drag_over();
        Bytes got = { NULL, 0 };
        bool ok = takes && selection(A_XdndSelection, type, d[2], &got);
        bool files = type == g_atoms[A_uri_list];
        if (ok && files) paths_in(&got);
        ok = ok && got.len > 0;
        if (ok && shown) drag_at(target, x, y, 1);
        if (ok) cowork_push(&cowork_queue, files ? "drop" : "image", window, got.bytes, got.len);
        free(got.bytes);
        uint32_t answer[5] = { target, ok, ok ? g_atoms[A_XdndActionCopy] : XCB_ATOM_NONE, 0, 0 };
        send(source, source, A_XdndFinished, 0, answer);
    }
}

uint64_t cowork_shell_next(uint8_t *out, size_t cap) {
    cowork_tray_pump();
    if (g_x && !xcb_connection_has_error(g_x)) {
        xcb_generic_event_t *ev;
        while ((ev = xcb_poll_for_event(g_x))) {
            if ((ev->response_type & 0x7f) == XCB_CLIENT_MESSAGE) drag_message((const xcb_client_message_event_t *)ev);
            free(ev);
        }
        xcb_flush(g_x);
    }
    return cowork_take(&cowork_queue, out, cap);
}

static bool is_ours(xcb_window_t win, const uint8_t *title, size_t len) {
    uint32_t pid;
    if (number_of(win) < COWORK_WINDOWS || !numbers(win, g_atoms[A__NET_WM_PID], &pid, 1) || pid != (uint32_t)getpid()) return false;
    Bytes name = property(win, g_atoms[A__NET_WM_NAME], false, NULL);
    // `ui` cuts a long title.
    bool same = name.bytes && name.len <= len && (name.len == len || name.len > 60) && !memcmp(name.bytes, title, name.len);
    free(name.bytes);
    return same;
}

// A window manager puts the window in a frame of its own, so this looks a few levels down.
static xcb_window_t find(xcb_window_t under, int depth, const uint8_t *title, size_t len) {
    xcb_query_tree_reply_t *tree = xcb_query_tree_reply(g_x, xcb_query_tree(g_x, under), NULL);
    if (!tree) return XCB_NONE;
    xcb_window_t found = XCB_NONE;
    const xcb_window_t *inside = xcb_query_tree_children(tree);
    for (int i = xcb_query_tree_children_length(tree) - 1; i >= 0 && !found; i--) {
        if (is_ours(inside[i], title, len)) found = inside[i];
        else if (depth > 0) found = find(inside[i], depth - 1, title, len);
    }
    free(tree);
    return found;
}

uint64_t cowork_shell_adopt(uint64_t host, uint64_t window, const uint8_t *title, size_t title_len) {
    (void)host;
    const char *wayland = getenv("WAYLAND_DISPLAY");
    if (window >= COWORK_WINDOWS || (wayland && *wayland) || !connected()) return 0;
    g_windows[window] = XCB_NONE;
    xcb_window_t win = find(g_screen->root, 2, title, title_len);
    if (!win) return 0;
    g_windows[window] = win;
    uint32_t version = 5;
    xcb_change_property(g_x, XCB_PROP_MODE_REPLACE, win, g_atoms[A_XdndProxy], XCB_ATOM_WINDOW, 32, 1, &g_own);
    xcb_change_property(g_x, XCB_PROP_MODE_REPLACE, win, g_atoms[A_XdndAware], XCB_ATOM_ATOM, 32, 1, &version);
    xcb_flush(g_x);
    return 1;
}

void cowork_shell_forget(uint64_t window) { if (window < COWORK_WINDOWS) g_windows[window] = XCB_NONE; }

static bool is_mapped(xcb_window_t win) {
    xcb_get_window_attributes_reply_t *a = xcb_get_window_attributes_reply(g_x, xcb_get_window_attributes(g_x, win), NULL);
    bool mapped = a && a->map_state == XCB_MAP_STATE_VIEWABLE;
    free(a);
    return mapped;
}

static int64_t state_of(xcb_window_t win) {
    if (!is_mapped(win)) return COWORK_AWAY;
    Bytes b = property(win, g_atoms[A__NET_WM_STATE], false, NULL);
    const xcb_atom_t *atoms = (const xcb_atom_t *)(const void *)b.bytes;
    int64_t state = COWORK_NORMAL;
    for (size_t i = 0; i < b.len / 4; i++) {
        if (atoms[i] == g_atoms[A__NET_WM_STATE_HIDDEN]) state = COWORK_AWAY;
        else if (atoms[i] == g_atoms[A__NET_WM_STATE_FULLSCREEN] && state != COWORK_AWAY) state = COWORK_FULL;
        else if ((atoms[i] == g_atoms[A__NET_WM_STATE_MAXIMIZED_VERT] || atoms[i] == g_atoms[A__NET_WM_STATE_MAXIMIZED_HORZ]) && state == COWORK_NORMAL)
            state = COWORK_MAXIMIZED;
    }
    free(b.bytes);
    return state;
}

// The place is that of the frame and the size that of the window in it, which is what a window manager gets asked for.
uint64_t cowork_shell_frame(uint64_t window, int64_t *out, size_t cap) {
    xcb_window_t win = window_at(window);
    if (!win || cap < 5) return 0;
    xcb_get_geometry_cookie_t asked = xcb_get_geometry(g_x, win);
    xcb_translate_coordinates_cookie_t where = xcb_translate_coordinates(g_x, win, g_screen->root, 0, 0);
    xcb_get_geometry_reply_t *size = xcb_get_geometry_reply(g_x, asked, NULL);
    xcb_translate_coordinates_reply_t *at = xcb_translate_coordinates_reply(g_x, where, NULL);
    bool ok = size && at;
    if (ok) {
        uint32_t edges[4] = { 0, 0, 0, 0 };
        numbers(win, g_atoms[A__NET_FRAME_EXTENTS], edges, 4);
        out[0] = (int64_t)at->dst_x - (int64_t)edges[0];
        out[1] = (int64_t)at->dst_y - (int64_t)edges[2];
        out[2] = size->width;
        out[3] = size->height;
        out[4] = state_of(win);
    }
    free(size);
    free(at);
    return ok;
}

uint64_t cowork_shell_place(uint64_t window, int64_t x, int64_t y, int64_t w, int64_t h, uint64_t maximized) {
    xcb_window_t win = window_at(window);
    if (!win || w < 1 || h < 1 || w > 32767 || h > 32767) return 0;
    // Without this a window manager puts a new window where it likes.
    uint32_t hints[18] = { 0 };
    Bytes old = property(win, XCB_ATOM_WM_NORMAL_HINTS, false, NULL);
    if (old.bytes) memcpy(hints, old.bytes, old.len < sizeof hints ? old.len : sizeof hints);
    free(old.bytes);
    hints[0] |= 1u | 2u;
    hints[1] = (uint32_t)(int32_t)x; hints[2] = (uint32_t)(int32_t)y; hints[3] = (uint32_t)w; hints[4] = (uint32_t)h;
    xcb_change_property(g_x, XCB_PROP_MODE_REPLACE, win, XCB_ATOM_WM_NORMAL_HINTS, XCB_ATOM_WM_SIZE_HINTS, 32, 18, hints);
    uint32_t box[4] = { (uint32_t)(int32_t)x, (uint32_t)(int32_t)y, (uint32_t)w, (uint32_t)h };
    xcb_configure_window(g_x, win, XCB_CONFIG_WINDOW_X | XCB_CONFIG_WINDOW_Y | XCB_CONFIG_WINDOW_WIDTH | XCB_CONFIG_WINDOW_HEIGHT, box);
    if (maximized) {
        uint32_t both[2] = { g_atoms[A__NET_WM_STATE_MAXIMIZED_VERT], g_atoms[A__NET_WM_STATE_MAXIMIZED_HORZ] };
        if (is_mapped(win)) tell_manager(win, A__NET_WM_STATE, (uint32_t[5]){ 1, both[0], both[1], 1, 0 });
        else xcb_change_property(g_x, XCB_PROP_MODE_APPEND, win, g_atoms[A__NET_WM_STATE], XCB_ATOM_ATOM, 32, 2, both);
    }
    xcb_flush(g_x);
    return 1;
}

uint64_t cowork_shell_areas(int64_t *out, size_t cap) {
    if (!connected() || cap < 4) return 0;
    uint32_t area[4];
    if (!numbers(g_screen->root, g_atoms[A__NET_WORKAREA], area, 4) || !area[2] || !area[3]) {
        area[0] = area[1] = 0;
        area[2] = g_screen->width_in_pixels;
        area[3] = g_screen->height_in_pixels;
    }
    for (int i = 0; i < 4; i++) out[i] = (int32_t)area[i];
    return 4;
}

uint64_t cowork_shell_order(uint64_t window, uint64_t what) {
    xcb_window_t win = window_at(window);
    if (!win) return 0;
    switch (what) {
        case COWORK_FRONT:
            xcb_map_window(g_x, win);
            // 2 says that the user asked for it, so the window comes up instead of only blinking.
            tell_manager(win, A__NET_ACTIVE_WINDOW, (uint32_t[5]){ 2, XCB_CURRENT_TIME, 0, 0, 0 });
            break;
        case COWORK_MINIMIZE: tell_manager(win, A_WM_CHANGE_STATE, (uint32_t[5]){ 3, 0, 0, 0, 0 }); break;
        case COWORK_ZOOM:
            tell_manager(win, A__NET_WM_STATE, (uint32_t[5]){ 2, g_atoms[A__NET_WM_STATE_MAXIMIZED_VERT], g_atoms[A__NET_WM_STATE_MAXIMIZED_HORZ], 1, 0 });
            break;
        case COWORK_FULL_SCREEN: tell_manager(win, A__NET_WM_STATE, (uint32_t[5]){ 2, g_atoms[A__NET_WM_STATE_FULLSCREEN], 0, 1, 0 }); break;
        default: return 0;
    }
    return 1;
}

// `wl-paste` reads the clipboard where the X server doesn't have it.
// Without a type it lists the types.
static bool from_wayland(char *type, Bytes *out) {
    *out = (Bytes){ NULL, 0 };
    int ends[2];
    if (pipe2(ends, O_CLOEXEC) != 0) return false;
    posix_spawn_file_actions_t acts;
    posix_spawn_file_actions_init(&acts);
    posix_spawn_file_actions_adddup2(&acts, ends[1], 1);
    posix_spawn_file_actions_addopen(&acts, 2, "/dev/null", O_WRONLY, 0);
    char *args[] = { "wl-paste", type ? "--no-newline" : "--list-types", type ? "--type" : NULL, type, NULL };
    pid_t pid = 0;
    int failed = posix_spawnp(&pid, "wl-paste", &acts, NULL, args, environ);
    posix_spawn_file_actions_destroy(&acts);
    close(ends[1]);
    if (failed) { close(ends[0]); return false; }
    size_t room = 0;
    bool ok = false;
    int64_t end = soon(1000);
    for (;;) {
        if (out->len + 65536 > room) {
            room = room ? room * 2 : 1 << 18;
            uint8_t *more = room <= 2 * MAX_BYTES ? realloc(out->bytes, room) : NULL;
            if (!more) break;
            out->bytes = more;
        }
        struct pollfd fd = { ends[0], POLLIN, 0 };
        int64_t left = end - soon(0);
        if (left <= 0) break;
        int ready = poll(&fd, 1, (int)left);
        if (ready < 0 && errno == EINTR) continue;
        if (ready <= 0) break;
        ssize_t got = read(ends[0], out->bytes + out->len, room - out->len);
        if (got < 0 && errno == EINTR) continue;
        if (got <= 0) { ok = got == 0; break; }
        out->len += (size_t)got;
    }
    close(ends[0]);
    if (!ok) kill(pid, SIGKILL);
    int status = 0;
    while (waitpid(pid, &status, 0) < 0 && errno == EINTR) {}
    ok = ok && WIFEXITED(status) && WEXITSTATUS(status) == 0 && out->len > 0;
    if (!ok) { free(out->bytes); *out = (Bytes){ NULL, 0 }; }
    return ok;
}

// Text and HTML that this app put on the clipboard. `ui` waits for an answer on the thread that would have to give it,
// so a thread of its own answers here, over a connection of its own.

static xcb_connection_t *g_serve;
static xcb_window_t g_holder;
static pthread_mutex_t g_held_lock = PTHREAD_MUTEX_INITIALIZER;
static Bytes g_held_text, g_held_html;

static xcb_window_t holder_on(xcb_connection_t *x) {
    xcb_get_selection_owner_reply_t *owner = xcb_get_selection_owner_reply(x, xcb_get_selection_owner(x, g_atoms[A_CLIPBOARD]), NULL);
    xcb_window_t holder = owner ? owner->owner : XCB_NONE;
    free(owner);
    return holder;
}

static Bytes copied(const uint8_t *bytes, size_t len) {
    uint8_t *own = malloc(len + 1);
    if (!own) return (Bytes){ NULL, 0 };
    if (len) memcpy(own, bytes, len);
    own[len] = 0;
    return (Bytes){ own, len };
}

static void hold(Bytes text, Bytes html) {
    free(g_held_text.bytes);
    free(g_held_html.bytes);
    g_held_text = text;
    g_held_html = html;
}

static void answer(const xcb_selection_request_event_t *ask) {
    xcb_selection_notify_event_t note = { .response_type = XCB_SELECTION_NOTIFY, .time = ask->time, .requestor = ask->requestor,
                                          .selection = ask->selection, .target = ask->target, .property = XCB_ATOM_NONE };
    xcb_atom_t place = ask->property ? ask->property : ask->target, type = ask->target;
    pthread_mutex_lock(&g_held_lock);
    if (ask->selection == g_atoms[A_CLIPBOARD] && g_held_html.bytes) {
        if (type == g_atoms[A_TARGETS]) {
            xcb_atom_t all[] = { g_atoms[A_TARGETS], g_atoms[A_html], g_atoms[A_UTF8_STRING], g_atoms[A_plain_utf8], g_atoms[A_plain], XCB_ATOM_STRING };
            xcb_change_property(g_serve, XCB_PROP_MODE_REPLACE, ask->requestor, place, XCB_ATOM_ATOM, 32, sizeof all / sizeof all[0], all);
            note.property = place;
        } else {
            const Bytes *b = NULL;
            if (type == g_atoms[A_html] || type == g_atoms[A_html_utf8]) b = &g_held_html;
            else if (type == g_atoms[A_UTF8_STRING] || type == g_atoms[A_plain] || type == g_atoms[A_plain_utf8] || type == XCB_ATOM_STRING) b = &g_held_text;
            if (b) {
                xcb_change_property(g_serve, XCB_PROP_MODE_REPLACE, ask->requestor, place, type, 8, (uint32_t)b->len, b->bytes);
                note.property = place;
            }
        }
    }
    pthread_mutex_unlock(&g_held_lock);
    xcb_send_event(g_serve, 0, ask->requestor, XCB_EVENT_MASK_NO_EVENT, (const char *)&note);
    xcb_flush(g_serve);
}

static void *serve(void *unused) {
    (void)unused;
    xcb_generic_event_t *ev;
    while ((ev = xcb_wait_for_event(g_serve))) {
        int type = ev->response_type & 0x7f;
        if (type == XCB_SELECTION_REQUEST) answer((const xcb_selection_request_event_t *)ev);
        else if (type == XCB_SELECTION_CLEAR) {
            pthread_mutex_lock(&g_held_lock);
            // It may be ours again by now.
            if (holder_on(g_serve) != g_holder) hold((Bytes){ NULL, 0 }, (Bytes){ NULL, 0 });
            pthread_mutex_unlock(&g_held_lock);
        }
        free(ev);
    }
    return NULL;
}

static bool serving(void) {
    static bool tried;
    if (tried) return g_serve && !xcb_connection_has_error(g_serve);
    tried = true;
    int at = 0;
    xcb_connection_t *x = xcb_connect(NULL, &at);
    if (!x || xcb_connection_has_error(x)) { if (x) xcb_disconnect(x); return false; }
    fcntl(xcb_get_file_descriptor(x), F_SETFD, FD_CLOEXEC);
    xcb_screen_iterator_t it = xcb_setup_roots_iterator(xcb_get_setup(x));
    while (at-- > 0 && it.rem > 1) xcb_screen_next(&it);
    if (!it.data) { xcb_disconnect(x); return false; }
    g_holder = xcb_generate_id(x);
    xcb_create_window(x, XCB_COPY_FROM_PARENT, g_holder, it.data->root, -10, -10, 1, 1, 0, XCB_WINDOW_CLASS_INPUT_ONLY,
                      it.data->root_visual, 0, NULL);
    xcb_flush(x);
    g_serve = x;
    pthread_t thread;
    if (pthread_create(&thread, NULL, serve, NULL) != 0) {
        xcb_disconnect(x);
        g_serve = NULL;
        g_holder = XCB_NONE;
        return false;
    }
    pthread_detach(thread);
    return true;
}

uint64_t cowork_shell_copy_html(const uint8_t *text, size_t text_len, const uint8_t *html, size_t html_len) {
    const char *wayland = getenv("WAYLAND_DISPLAY");
    if ((wayland && *wayland) || !text_len || !html_len || html_len > COWORK_MAX_HTML || !connected() || !serving()) return 0;
    // Each goes in one piece.
    size_t most = (size_t)xcb_get_maximum_request_length(g_serve) * 4;
    if (most < 4096 || text_len > most - 1024 || html_len > most - 1024) return 0;
    Bytes t = copied(text, text_len), h = copied(html, html_len);
    if (!t.bytes || !h.bytes) { free(t.bytes); free(h.bytes); return 0; }
    pthread_mutex_lock(&g_held_lock);
    hold(t, h);
    xcb_set_selection_owner(g_serve, g_holder, g_atoms[A_CLIPBOARD], XCB_CURRENT_TIME);
    bool ok = holder_on(g_serve) == g_holder;
    if (!ok) hold((Bytes){ NULL, 0 }, (Bytes){ NULL, 0 });
    pthread_mutex_unlock(&g_held_lock);
    return ok;
}

uint64_t cowork_shell_clipboard(uint64_t kind, uint8_t *out, size_t cap) {
    // The second call, with enough room, gets what the first one read.
    static Bytes kept;
    static uint64_t kept_kind;
    if (kept.bytes && kept_kind == kind && cap >= kept.len) {
        size_t len = kept.len;
        memcpy(out, kept.bytes, len);
        free(kept.bytes);
        kept = (Bytes){ NULL, 0 };
        return len;
    }
    free(kept.bytes);
    kept = (Bytes){ NULL, 0 };
    int type = kind == COWORK_CLIP_FILES ? A_uri_list : kind == COWORK_CLIP_HTML ? A_html : A_png;
    bool ok = false, asked = false;
    if (connected()) {
        xcb_window_t holder = holder_on(g_x);
        uint32_t pid;
        if (holder && holder == g_holder) {
            if (type != A_html) return 0;
            pthread_mutex_lock(&g_held_lock);
            if (g_held_html.bytes) kept = copied(g_held_html.bytes, g_held_html.len);
            pthread_mutex_unlock(&g_held_lock);
            ok = asked = kept.bytes != NULL;
            holder = XCB_NONE;
        }
        // `ui` puts only text there, and couldn't answer while this waits.
        if (holder && numbers(holder, g_atoms[A__NET_WM_PID], &pid, 1) && pid == (uint32_t)getpid()) return 0;
        Bytes offered;
        if (holder && selection(A_CLIPBOARD, g_atoms[A_TARGETS], XCB_CURRENT_TIME, &offered)) {
            asked = true;
            const xcb_atom_t *atoms = (const xcb_atom_t *)(const void *)offered.bytes;
            bool has = false, text = false, utf8 = false;
            for (size_t i = 0; i < offered.len / 4; i++) {
                has |= atoms[i] == g_atoms[type];
                utf8 |= atoms[i] == g_atoms[A_html_utf8];
                text |= atoms[i] == g_atoms[A_UTF8_STRING] || atoms[i] == XCB_ATOM_STRING;
            }
            if (!has && utf8 && type == A_html) { type = A_html_utf8; has = true; }
            // Cells of a sheet also come as a picture, but their text is worth more.
            if (has && !(text && type == A_png)) ok = selection(A_CLIPBOARD, g_atoms[type], XCB_CURRENT_TIME, &kept);
            free(offered.bytes);
        }
    }
    const char *wayland = getenv("WAYLAND_DISPLAY");
    if (!asked && wayland && *wayland) {
        Bytes types;
        if (from_wayland(NULL, &types)) {
            char *wanted = kind == COWORK_CLIP_FILES ? "text/uri-list" : kind == COWORK_CLIP_HTML ? "text/html" : "image/png";
            bool text = memmem(types.bytes, types.len, "text/plain", 10) != NULL;
            if (memmem(types.bytes, types.len, wanted, strlen(wanted)) && !(text && type == A_png)) ok = from_wayland(wanted, &kept);
            free(types.bytes);
        }
    }
    if (ok && kind == COWORK_CLIP_FILES) paths_in(&kept);
    if (!ok || !kept.len || (kind == COWORK_CLIP_HTML && kept.len > COWORK_MAX_HTML)) { free(kept.bytes); kept = (Bytes){ NULL, 0 }; return 0; }
    kept_kind = kind;
    if (kept.len > cap) return kept.len;
    return cowork_shell_clipboard(kind, out, cap);
}

#else

uint64_t cowork_shell_next(uint8_t *out, size_t cap) { cowork_tray_pump(); return cowork_take(&cowork_queue, out, cap); }
uint64_t cowork_shell_adopt(uint64_t host, uint64_t window, const uint8_t *title, size_t len) { (void)host; (void)window; (void)title; (void)len; return 0; }
void cowork_shell_forget(uint64_t window) { (void)window; }
uint64_t cowork_shell_frame(uint64_t window, int64_t *out, size_t cap) { (void)window; (void)out; (void)cap; return 0; }
uint64_t cowork_shell_place(uint64_t window, int64_t x, int64_t y, int64_t w, int64_t h, uint64_t m) { (void)window; (void)x; (void)y; (void)w; (void)h; (void)m; return 0; }
uint64_t cowork_shell_areas(int64_t *out, size_t cap) { (void)out; (void)cap; return 0; }
uint64_t cowork_shell_order(uint64_t window, uint64_t what) { (void)window; (void)what; return 0; }
uint64_t cowork_shell_clipboard(uint64_t kind, uint8_t *out, size_t cap) { (void)kind; (void)out; (void)cap; return 0; }
uint64_t cowork_shell_copy_html(const uint8_t *text, size_t text_len, const uint8_t *html, size_t html_len) { (void)text; (void)text_len; (void)html; (void)html_len; return 0; }

#endif

// The app draws its own menu here.
uint64_t cowork_shell_menus(const uint8_t *spec, size_t len) { (void)spec; (void)len; return 0; }
void cowork_shell_yield(void) {}
void cowork_shell_list_version(const uint8_t *version, size_t len) { (void)version; (void)len; }

uint64_t cowork_shell_photo(const uint8_t *bytes, size_t len, uint8_t *out, size_t cap) { (void)bytes; (void)len; (void)out; (void)cap; return 0; }

void cowork_shell_clickable(uint64_t window, double wide, const double *at, size_t len) { (void)window; (void)wide; (void)at; (void)len; }

void cowork_shell_buttons(uint64_t window, double scale) { (void)window; (void)scale; }
void cowork_shell_ground(uint64_t window, uint64_t rgb) { (void)window; (void)rgb; }
void cowork_shell_resized(void) {}
