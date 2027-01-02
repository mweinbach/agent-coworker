// See shell.h. `ui` owns the windows and reads the messages of the thread, also those of the hidden window here.
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <ole2.h>
#include <shellapi.h>
#include <shlobj.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "mark.h"
#include "shell.h"

#define TRAY_MESSAGE (WM_APP + 77)
#define MAX_ROWS 16

typedef struct {
    IDropTarget base;
    LONG refs;
    uint64_t window;
    bool takes;
} DropTarget;

static CoworkQueue g_queue;
static HWND g_windows[COWORK_WINDOWS];
static DropTarget g_targets[COWORK_WINDOWS];
static UINT g_png;

#define MAX_SPOTS 256
// Where the top edge of a window takes clicks, in points of a picture that is `wide` points wide, and what answered the
// messages of the window before.
typedef struct { double wide; size_t count; double at[MAX_SPOTS][4]; WNDPROC before; } Edge;
static Edge g_edges[COWORK_WINDOWS];

uint64_t cowork_shell_next(uint8_t *out, size_t cap) { return cowork_take(&g_queue, out, cap); }

static HWND window_at(uint64_t window) {
    HWND win = window < COWORK_WINDOWS ? g_windows[window] : NULL;
    return win && IsWindow(win) ? win : NULL;
}

static bool offers(IDataObject *data, UINT format) {
    FORMATETC want = { (CLIPFORMAT)format, NULL, DVASPECT_CONTENT, -1, TYMED_HGLOBAL };
    return IDataObject_QueryGetData(data, &want) == S_OK;
}

static HRESULT STDMETHODCALLTYPE target_query(IDropTarget *self, REFIID id, void **out) {
    if (!out) return E_POINTER;
    if (IsEqualIID(id, &IID_IUnknown) || IsEqualIID(id, &IID_IDropTarget)) {
        *out = self;
        IDropTarget_AddRef(self);
        return S_OK;
    }
    *out = NULL;
    return E_NOINTERFACE;
}

// The targets live as long as the app.
static ULONG STDMETHODCALLTYPE target_add(IDropTarget *self) { return (ULONG)InterlockedIncrement(&((DropTarget *)self)->refs); }
static ULONG STDMETHODCALLTYPE target_release(IDropTarget *self) { return (ULONG)InterlockedDecrement(&((DropTarget *)self)->refs); }

static DWORD effect_of(const DropTarget *t, DWORD allowed) { return t->takes && (allowed & DROPEFFECT_COPY) ? DROPEFFECT_COPY : DROPEFFECT_NONE; }

// `ui` draws in the whole client area.
static void drag_at(uint64_t window, POINTL at, int again) {
    HWND win = window_at(window);
    POINT p = { at.x, at.y };
    RECT r;
    if (!win || !ScreenToClient(win, &p) || !GetClientRect(win, &r)) return;
    cowork_push_at(&g_queue, window, p.x, p.y, r.right, r.bottom, again);
}

static HRESULT STDMETHODCALLTYPE target_enter(IDropTarget *self, IDataObject *data, DWORD keys, POINTL at, DWORD *effect) {
    (void)keys;
    DropTarget *t = (DropTarget *)self;
    t->takes = offers(data, CF_HDROP) || offers(data, g_png);
    *effect = effect_of(t, *effect);
    if (t->takes) { cowork_push(&g_queue, "hover", t->window, "1", 1); drag_at(t->window, at, 1); }
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE target_over(IDropTarget *self, DWORD keys, POINTL at, DWORD *effect) {
    (void)keys;
    DropTarget *t = (DropTarget *)self;
    *effect = effect_of(t, *effect);
    if (t->takes) drag_at(t->window, at, 0);
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE target_leave(IDropTarget *self) {
    DropTarget *t = (DropTarget *)self;
    if (t->takes) cowork_push(&g_queue, "hover", t->window, "0", 1);
    t->takes = false;
    return S_OK;
}

static void push_files(uint64_t window, HDROP drop) {
    UINT count = DragQueryFileW(drop, 0xFFFFFFFFu, NULL, 0);
    char *all = NULL;
    size_t len = 0;
    for (UINT i = 0; i < count; i++) {
        UINT wide = DragQueryFileW(drop, i, NULL, 0);
        wchar_t *path = malloc((wide + 1) * sizeof *path);
        if (!path || !DragQueryFileW(drop, i, path, wide + 1)) { free(path); continue; }
        int need = WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, path, (int)wide, NULL, 0, NULL, NULL);
        char *more = need > 0 ? realloc(all, len + (size_t)need + 1) : NULL;
        if (more) {
            all = more;
            if (len) all[len++] = 0;
            len += (size_t)WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, path, (int)wide, all + len, need, NULL, NULL);
        }
        free(path);
    }
    if (len) cowork_push(&g_queue, "drop", window, all, len);
    free(all);
}

static HRESULT STDMETHODCALLTYPE target_drop(IDropTarget *self, IDataObject *data, DWORD keys, POINTL at, DWORD *effect) {
    (void)keys;
    DropTarget *t = (DropTarget *)self;
    *effect = effect_of(t, *effect);
    target_leave(self);
    if (*effect == DROPEFFECT_NONE) return S_OK;
    drag_at(t->window, at, 1);
    bool files = offers(data, CF_HDROP);
    FORMATETC want = { (CLIPFORMAT)(files ? CF_HDROP : g_png), NULL, DVASPECT_CONTENT, -1, TYMED_HGLOBAL };
    STGMEDIUM got = { 0 };
    if (IDataObject_GetData(data, &want, &got) != S_OK) { *effect = DROPEFFECT_NONE; return S_OK; }
    if (files) push_files(t->window, (HDROP)got.hGlobal);
    else {
        void *bytes = GlobalLock(got.hGlobal);
        if (bytes) cowork_push(&g_queue, "image", t->window, bytes, GlobalSize(got.hGlobal));
        GlobalUnlock(got.hGlobal);
    }
    ReleaseStgMedium(&got);
    if (window_at(t->window)) SetForegroundWindow(g_windows[t->window]);
    return S_OK;
}

static IDropTargetVtbl g_target_calls = { target_query, target_add, target_release, target_enter, target_over, target_leave, target_drop };

// One pixel as 0xAARRGGBB in a picture of `side` by `side`.
typedef uint32_t (*Paint)(int side, int x, int y);

static HICON drawn_icon(int side, Paint paint) {
    BITMAPINFO info = { .bmiHeader = { .biSize = sizeof(BITMAPINFOHEADER), .biWidth = side, .biHeight = -side, .biPlanes = 1, .biBitCount = 32, .biCompression = BI_RGB } };
    uint32_t *px = NULL;
    HBITMAP color = CreateDIBSection(NULL, &info, DIB_RGB_COLORS, (void **)&px, NULL, 0);
    HBITMAP mask = CreateBitmap(side, side, 1, 1, NULL);
    HICON icon = NULL;
    if (color && mask && px) {
        for (int i = 0; i < side * side; i++) px[i] = paint(side, i % side, i / side);
        ICONINFO made = { .fIcon = TRUE, .hbmMask = mask, .hbmColor = color };
        icon = CreateIconIndirect(&made);
    }
    if (color) DeleteObject(color);
    if (mask) DeleteObject(mask);
    return icon;
}

// One color, as this small three blur. Caramel shows on a light and on a dark taskbar.
static uint32_t tray_pixel(int side, int x, int y) {
    return (uint32_t)cowork_mark((size_t)side, (size_t)x, (size_t)y) << 24 | 0xD39261;
}

static uint32_t app_pixel(int side, int x, int y) { return cowork_app_icon((size_t)side, (size_t)x, (size_t)y); }

// The taskbar and Alt+Tab show the icon of the window.
static void give_icon(HWND win) {
    static HICON large, small_one;
    if (!large) large = drawn_icon(GetSystemMetrics(SM_CXICON) * 2, app_pixel);
    if (!small_one) small_one = drawn_icon(GetSystemMetrics(SM_CXSMICON), app_pixel);
    SendMessageW(win, WM_SETICON, ICON_BIG, (LPARAM)large);
    SendMessageW(win, WM_SETICON, ICON_SMALL, (LPARAM)small_one);
}

typedef struct { const wchar_t *title; HWND found; } Search;

static BOOL CALLBACK look(HWND win, LPARAM param) {
    Search *s = (Search *)param;
    wchar_t text[256];
    if (!GetClassNameW(win, text, 256) || wcscmp(text, L"BloodUiWindowClass") != 0) return TRUE;
    for (int i = 0; i < COWORK_WINDOWS; i++) if (g_windows[i] == win) return TRUE;
    int n = GetWindowTextW(win, text, 256);
    // `ui` cuts a long title.
    if (n <= 0 || wcsncmp(text, s->title, (size_t)n) != 0 || (s->title[n] && n < 60)) return TRUE;
    s->found = win;
    return FALSE;
}

// `ui` drags the window with all of its top edge, so the buttons that the app draws there would never hear a click.
static LRESULT CALLBACK edge_messages(HWND win, UINT msg, WPARAM wp, LPARAM lp) {
    Edge *e = NULL;
    for (int i = 0; i < COWORK_WINDOWS; i++) if (g_windows[i] == win) e = &g_edges[i];
    if (!e || !e->before) return DefWindowProcW(win, msg, wp, lp);
    LRESULT hit = CallWindowProcW(e->before, win, msg, wp, lp);
    if (msg != WM_NCHITTEST || hit != HTCAPTION || e->wide <= 0) return hit;
    POINT p = { (short)LOWORD(lp), (short)HIWORD(lp) };
    RECT r;
    if (!ScreenToClient(win, &p) || !GetClientRect(win, &r) || r.right <= 0) return hit;
    double x = p.x * e->wide / r.right, y = p.y * e->wide / r.right;
    for (size_t i = 0; i < e->count; i++) {
        const double *at = e->at[i];
        if (x >= at[0] && x < at[0] + at[2] && y >= at[1] && y < at[1] + at[3]) return HTCLIENT;
    }
    return hit;
}

void cowork_shell_buttons(uint64_t window, double scale) { (void)window; (void)scale; }
void cowork_shell_ground(uint64_t window, uint64_t rgb) { (void)window; (void)rgb; }
void cowork_shell_resized(void) {}

void cowork_shell_clickable(uint64_t window, double wide, const double *at, size_t len) {
    if (!window_at(window)) return;
    Edge *e = &g_edges[window];
    e->wide = wide;
    e->count = len / 4 < MAX_SPOTS ? len / 4 : MAX_SPOTS;
    if (e->count) memcpy(e->at, at, e->count * sizeof e->at[0]);
}

uint64_t cowork_shell_adopt(uint64_t host, uint64_t window, const uint8_t *title, size_t title_len) {
    (void)host;
    if (window >= COWORK_WINDOWS) return 0;
    wchar_t wide[1024];
    int n = title_len ? MultiByteToWideChar(CP_UTF8, 0, (const char *)title, (int)(title_len < 1000 ? title_len : 1000), wide, 1023) : 0;
    wide[n] = 0;
    cowork_shell_forget(window);
    Search s = { wide, NULL };
    EnumThreadWindows(GetCurrentThreadId(), look, (LPARAM)&s);
    if (!s.found) return 0;
    g_edges[window].count = 0;
    g_edges[window].before = (WNDPROC)GetWindowLongPtrW(s.found, GWLP_WNDPROC);
    g_windows[window] = s.found;
    SetWindowLongPtrW(s.found, GWLP_WNDPROC, (LONG_PTR)edge_messages);
    give_icon(s.found);
    static bool ole;
    if (!ole) { ole = SUCCEEDED(OleInitialize(NULL)); g_png = RegisterClipboardFormatW(L"PNG"); }
    DropTarget *t = &g_targets[window];
    t->base.lpVtbl = &g_target_calls;
    t->window = window;
    t->takes = false;
    if (ole) RegisterDragDrop(s.found, &t->base);
    return 1;
}

void cowork_shell_forget(uint64_t window) {
    if (window >= COWORK_WINDOWS || !g_windows[window]) return;
    HWND win = g_windows[window];
    if (IsWindow(win)) {
        RevokeDragDrop(win);
        if ((WNDPROC)GetWindowLongPtrW(win, GWLP_WNDPROC) == edge_messages) SetWindowLongPtrW(win, GWLP_WNDPROC, (LONG_PTR)g_edges[window].before);
    }
    g_windows[window] = NULL;
}

uint64_t cowork_shell_frame(uint64_t window, int64_t *out, size_t cap) {
    HWND win = window_at(window);
    RECT r;
    if (!win || cap < 5 || !GetWindowRect(win, &r)) return 0;
    out[0] = r.left;
    out[1] = r.top;
    out[2] = r.right - r.left;
    out[3] = r.bottom - r.top;
    bool framed = (GetWindowLongPtrW(win, GWL_STYLE) & WS_CAPTION) == WS_CAPTION;
    out[4] = !IsWindowVisible(win) || IsIconic(win) ? COWORK_AWAY : !framed ? COWORK_FULL : IsZoomed(win) ? COWORK_MAXIMIZED : COWORK_NORMAL;
    return 1;
}

uint64_t cowork_shell_place(uint64_t window, int64_t x, int64_t y, int64_t w, int64_t h, uint64_t maximized) {
    HWND win = window_at(window);
    if (!win) return 0;
    // The first call may bring it to a screen with another scale, where Windows changes the size.
    for (int i = 0; i < 2; i++) SetWindowPos(win, NULL, (int)x, (int)y, (int)w, (int)h, SWP_NOZORDER | SWP_NOACTIVATE);
    if (maximized) ShowWindow(win, SW_MAXIMIZE);
    return 1;
}

typedef struct { int64_t *out; size_t cap, count; bool main; } Areas;

static BOOL CALLBACK add_area(HMONITOR monitor, HDC dc, LPRECT rect, LPARAM param) {
    (void)dc; (void)rect;
    Areas *a = (Areas *)param;
    MONITORINFO info = { .cbSize = sizeof info };
    if (!GetMonitorInfoW(monitor, &info) || a->main != ((info.dwFlags & MONITORINFOF_PRIMARY) != 0) || a->count + 4 > a->cap) return TRUE;
    a->out[a->count++] = info.rcWork.left;
    a->out[a->count++] = info.rcWork.top;
    a->out[a->count++] = info.rcWork.right - info.rcWork.left;
    a->out[a->count++] = info.rcWork.bottom - info.rcWork.top;
    return TRUE;
}

uint64_t cowork_shell_areas(int64_t *out, size_t cap) {
    Areas a = { out, cap, 0, true };
    EnumDisplayMonitors(NULL, NULL, add_area, (LPARAM)&a);
    a.main = false;
    EnumDisplayMonitors(NULL, NULL, add_area, (LPARAM)&a);
    return a.count;
}

uint64_t cowork_shell_order(uint64_t window, uint64_t what) {
    HWND win = window_at(window);
    if (!win) return 0;
    switch (what) {
        case COWORK_FRONT:
            ShowWindow(win, IsIconic(win) ? SW_RESTORE : SW_SHOW);
            SetForegroundWindow(win);
            break;
        case COWORK_MINIMIZE: ShowWindow(win, SW_MINIMIZE); break;
        case COWORK_ZOOM: ShowWindow(win, IsZoomed(win) ? SW_RESTORE : SW_MAXIMIZE); break;
        default: return 0;
    }
    return 1;
}

// The app draws its own menu here.
uint64_t cowork_shell_menus(const uint8_t *spec, size_t len) { (void)spec; (void)len; return 0; }

// The tray icon belongs to a window that is never shown.

static HWND g_tray;
static HICON g_icon;
static UINT g_restarted;
static struct { long tag; wchar_t label[96]; } g_rows[MAX_ROWS];
static int g_count;

static HICON tray_icon(void) {
    int side = GetSystemMetrics(SM_CXSMICON);
    return drawn_icon(side < 16 || side > 128 ? 16 : side, tray_pixel);
}

static NOTIFYICONDATAW tray_data(void) {
    NOTIFYICONDATAW d = { .cbSize = sizeof d, .hWnd = g_tray, .uID = 1, .uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
                          .uCallbackMessage = TRAY_MESSAGE, .hIcon = g_icon };
    wcscpy(d.szTip, L"Cowork");
    d.uVersion = NOTIFYICON_VERSION_4;
    return d;
}

static bool tray_add(void) {
    NOTIFYICONDATAW d = tray_data();
    if (!Shell_NotifyIconW(NIM_ADD, &d)) return false;
    Shell_NotifyIconW(NIM_SETVERSION, &d);
    return true;
}

static void tray_menu(int x, int y) {
    HMENU menu = CreatePopupMenu();
    if (!menu) return;
    for (int i = 0; i < g_count; i++) {
        if (g_rows[i].label[0]) AppendMenuW(menu, MF_STRING, (UINT_PTR)i + 1, g_rows[i].label);
        else AppendMenuW(menu, MF_SEPARATOR, 0, NULL);
    }
    // Without this the menu stays when the user clicks elsewhere.
    SetForegroundWindow(g_tray);
    int row = (int)TrackPopupMenuEx(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, x, y, g_tray, NULL);
    PostMessageW(g_tray, WM_NULL, 0, 0);
    DestroyMenu(menu);
    if (row < 1 || row > g_count) return;
    char digits[24];
    int n = snprintf(digits, sizeof digits, "%ld", g_rows[row - 1].tag);
    cowork_push(&g_queue, "tray", 0, digits, (size_t)n);
}

static LRESULT CALLBACK tray_proc(HWND win, UINT message, WPARAM w, LPARAM l) {
    if (message == TRAY_MESSAGE) {
        if (LOWORD(l) == NIN_SELECT || LOWORD(l) == NIN_KEYSELECT) cowork_push(&g_queue, "tray", 0, "open", 4);
        else if (LOWORD(l) == WM_CONTEXTMENU) tray_menu((short)LOWORD(w), (short)HIWORD(w));
        return 0;
    }
    // The taskbar started again and has lost its icons.
    if (message == g_restarted && g_restarted) { tray_add(); return 0; }
    return DefWindowProcW(win, message, w, l);
}

uint64_t cowork_shell_tray(uint64_t on, const uint8_t *rows, size_t len) {
    if (!on) {
        if (g_tray) {
            NOTIFYICONDATAW d = tray_data();
            Shell_NotifyIconW(NIM_DELETE, &d);
            DestroyWindow(g_tray);
            if (g_icon) DestroyIcon(g_icon);
        }
        g_tray = NULL;
        g_icon = NULL;
        return 1;
    }
    g_count = 0;
    size_t at = 0;
    while (at < len && g_count < MAX_ROWS) {
        size_t end = at, tab;
        while (end < len && rows[end] != '\n') end++;
        long tag = 0;
        for (tab = at; tab < end && rows[tab] != '\t'; tab++) tag = tag * 10 + (rows[tab] - '0');
        g_rows[g_count].tag = tag;
        int n = tab + 1 < end ? MultiByteToWideChar(CP_UTF8, 0, (const char *)rows + tab + 1, (int)(end - tab - 1), g_rows[g_count].label, 95) : 0;
        g_rows[g_count++].label[n] = 0;
        at = end + 1;
    }
    if (g_tray) return 1;
    WNDCLASSW kind = { .lpfnWndProc = tray_proc, .hInstance = GetModuleHandleW(NULL), .lpszClassName = L"CoworkTray" };
    RegisterClassW(&kind);
    g_restarted = RegisterWindowMessageW(L"TaskbarCreated");
    g_tray = CreateWindowExW(WS_EX_TOOLWINDOW, L"CoworkTray", L"Cowork", WS_POPUP, 0, 0, 0, 0, NULL, NULL, kind.hInstance, NULL);
    if (!g_tray) return 0;
    g_icon = tray_icon();
    if (tray_add()) return 1;
    DestroyWindow(g_tray);
    g_tray = NULL;
    if (g_icon) DestroyIcon(g_icon);
    g_icon = NULL;
    return 0;
}

// `ui.desktop` reads files and pictures off the clipboard here. This reads HTML, in the form that Windows gives it.

static HWND g_clip_owner;
static UINT g_html;

static UINT html_format(void) {
    if (!g_html) g_html = RegisterClipboardFormatW(L"HTML Format");
    return g_html;
}

// Another program may have it open for a moment.
static bool open_clipboard(HWND owner) {
    for (int i = 0; i < 10; i++) {
        if (OpenClipboard(owner)) return true;
        Sleep(5);
    }
    return false;
}

uint64_t cowork_shell_clipboard(uint64_t kind, uint8_t *out, size_t cap) {
    if (kind != COWORK_CLIP_HTML) return 0;
    // The second call, with enough room, gets what the first one read.
    static uint8_t *kept;
    static size_t kept_len;
    if (!kept || cap < kept_len) {
        free(kept);
        kept = NULL;
        kept_len = 0;
        UINT format = html_format();
        if (!format || !IsClipboardFormatAvailable(format) || !open_clipboard(NULL)) return 0;
        HANDLE data = GetClipboardData(format);
        size_t size = data ? GlobalSize(data) : 0;
        const char *bytes = size && size <= COWORK_MAX_HTML ? GlobalLock(data) : NULL;
        if (bytes) {
            size_t len = strnlen(bytes, size);
            kept = len ? malloc(len) : NULL;
            if (kept) { memcpy(kept, bytes, len); kept_len = len; }
            GlobalUnlock(data);
        }
        CloseClipboard();
        if (!kept) return 0;
        if (kept_len > cap) return kept_len;
    }
    size_t len = kept_len;
    memcpy(out, kept, len);
    free(kept);
    kept = NULL;
    kept_len = 0;
    return len;
}

static bool give(UINT format, HGLOBAL data) {
    if (SetClipboardData(format, data)) return true;
    GlobalFree(data);
    return false;
}

uint64_t cowork_shell_copy_html(const uint8_t *text, size_t text_len, const uint8_t *html, size_t html_len) {
    UINT format = html_format();
    if (!format || !text_len || !html_len || text_len > COWORK_MAX_HTML || html_len > COWORK_MAX_HTML) return 0;
    // The clipboard needs a window as its owner.
    if (!g_clip_owner) g_clip_owner = CreateWindowExW(0, L"STATIC", L"", 0, 0, 0, 0, 0, HWND_MESSAGE, NULL, GetModuleHandleW(NULL), NULL);
    if (!g_clip_owner) return 0;
    int wide = MultiByteToWideChar(CP_UTF8, 0, (const char *)text, (int)text_len, NULL, 0);
    if (wide <= 0) return 0;
    HGLOBAL words = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, ((size_t)wide + 1) * sizeof(wchar_t));
    HGLOBAL page = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, html_len + 1);
    wchar_t *w = words ? GlobalLock(words) : NULL;
    void *p = page ? GlobalLock(page) : NULL;
    bool ok = w && p && MultiByteToWideChar(CP_UTF8, 0, (const char *)text, (int)text_len, w, wide) > 0;
    if (ok) memcpy(p, html, html_len);
    if (w) GlobalUnlock(words);
    if (p) GlobalUnlock(page);
    if (!ok || !open_clipboard(g_clip_owner)) {
        if (words) GlobalFree(words);
        if (page) GlobalFree(page);
        return 0;
    }
    EmptyClipboard();
    ok = give(CF_UNICODETEXT, words);
    if (ok) ok = give(format, page);
    else GlobalFree(page);
    CloseClipboard();
    return ok;
}

void cowork_shell_yield(void) { AllowSetForegroundWindow(ASFW_ANY); }

// Written by blood/delivery/installer.nsi.
#define INSTALLED_APP L"Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\CoworkBlood"

void cowork_shell_list_version(const uint8_t *version, size_t len) {
    WCHAR program[MAX_PATH], folder[MAX_PATH], listed[64], now[64];
    DWORD at = GetModuleFileNameW(NULL, program, MAX_PATH);
    if (at == 0 || at >= MAX_PATH) return;
    WCHAR *name = wcsrchr(program, L'\\');
    if (!name) return;
    *name = 0;
    DWORD size = sizeof folder;
    if (RegGetValueW(HKEY_CURRENT_USER, INSTALLED_APP, L"InstallLocation", RRF_RT_REG_SZ, NULL, folder, &size) != ERROR_SUCCESS) return;
    if (CompareStringOrdinal(program, -1, folder, -1, TRUE) != CSTR_EQUAL) return;
    int n = len < 64 ? MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, (const char *)version, (int)len, now, 63) : 0;
    if (n <= 0) return;
    now[n] = 0;
    size = sizeof listed;
    if (RegGetValueW(HKEY_CURRENT_USER, INSTALLED_APP, L"DisplayVersion", RRF_RT_REG_SZ, NULL, listed, &size) == ERROR_SUCCESS && wcscmp(listed, now) == 0) return;
    RegSetKeyValueW(HKEY_CURRENT_USER, INSTALLED_APP, L"DisplayVersion", REG_SZ, now, (DWORD)((size_t)(n + 1) * sizeof(WCHAR)));
}

uint64_t cowork_shell_photo(const uint8_t *bytes, size_t len, uint8_t *out, size_t cap) { (void)bytes; (void)len; (void)out; (void)cap; return 0; }
