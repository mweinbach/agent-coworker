// The tray icon on Linux: a StatusNotifierItem with a com.canonical.dbusmenu on the session bus, as KDE, and GNOME with
// its extension, show them. The messages are answered between turns of the app, so nothing here needs a thread.
#include "linux.h"

#if __has_include(<dbus/dbus.h>) && __has_include(<dbus/dbus-arch-deps.h>)
#include "mark.h"
#include <dbus/dbus.h>
#include <stdbool.h>
#include <stdio.h>
#include <unistd.h>
#pragma comment(lib, "dbus-1")

#define WATCHER "org.kde.StatusNotifierWatcher"
#define ITEM "org.kde.StatusNotifierItem"
#define MENU "com.canonical.dbusmenu"
#define PROPERTIES "org.freedesktop.DBus.Properties"
#define MAX_ROWS 16

typedef struct { long tag; char label[96]; bool rule; } Row;

static DBusConnection *g_bus;
static char g_name[64];
static bool g_on, g_placed;
static Row g_rows[MAX_ROWS];
static int g_count;
static dbus_uint32_t g_revision = 1;

static void add_text(DBusMessageIter *to, const char *text) { dbus_message_iter_append_basic(to, DBUS_TYPE_STRING, &text); }

static void variant(DBusMessageIter *to, int type, const void *value) {
    char signature[2] = { (char)type, 0 };
    DBusMessageIter in;
    dbus_message_iter_open_container(to, DBUS_TYPE_VARIANT, signature, &in);
    dbus_message_iter_append_basic(&in, type, value);
    dbus_message_iter_close_container(to, &in);
}

static void variant_text(DBusMessageIter *to, const char *text) { variant(to, DBUS_TYPE_STRING, &text); }

// Sizes for a normal and a sharp panel, in the caramel of the app's icon, which shows on light and dark panels.
static void variant_picture(DBusMessageIter *to) {
    static const int sides[] = { 22, 44 };
    DBusMessageIter in, list;
    dbus_message_iter_open_container(to, DBUS_TYPE_VARIANT, "a(iiay)", &in);
    dbus_message_iter_open_container(&in, DBUS_TYPE_ARRAY, "(iiay)", &list);
    for (int s = 0; s < 2; s++) {
        dbus_int32_t side = sides[s];
        static unsigned char argb[44 * 44 * 4];
        for (int i = 0; i < side * side; i++) {
            unsigned char *px = argb + i * 4;
            px[0] = cowork_mark((size_t)side, (size_t)(i % side), (size_t)(i / side));
            px[1] = 0xD3; px[2] = 0x92; px[3] = 0x61;
        }
        const unsigned char *bytes = argb;
        DBusMessageIter one, data;
        dbus_message_iter_open_container(&list, DBUS_TYPE_STRUCT, NULL, &one);
        dbus_message_iter_append_basic(&one, DBUS_TYPE_INT32, &side);
        dbus_message_iter_append_basic(&one, DBUS_TYPE_INT32, &side);
        dbus_message_iter_open_container(&one, DBUS_TYPE_ARRAY, "y", &data);
        dbus_message_iter_append_fixed_array(&data, DBUS_TYPE_BYTE, &bytes, side * side * 4);
        dbus_message_iter_close_container(&one, &data);
        dbus_message_iter_close_container(&list, &one);
    }
    dbus_message_iter_close_container(&in, &list);
    dbus_message_iter_close_container(to, &in);
}

static void variant_tip(DBusMessageIter *to) {
    DBusMessageIter in, tip, none;
    dbus_message_iter_open_container(to, DBUS_TYPE_VARIANT, "(sa(iiay)ss)", &in);
    dbus_message_iter_open_container(&in, DBUS_TYPE_STRUCT, NULL, &tip);
    add_text(&tip, "");
    dbus_message_iter_open_container(&tip, DBUS_TYPE_ARRAY, "(iiay)", &none);
    dbus_message_iter_close_container(&tip, &none);
    add_text(&tip, "Cowork");
    add_text(&tip, "");
    dbus_message_iter_close_container(&in, &tip);
    dbus_message_iter_close_container(to, &in);
}

static void variant_paths(DBusMessageIter *to) {
    DBusMessageIter in, none;
    dbus_message_iter_open_container(to, DBUS_TYPE_VARIANT, "as", &in);
    dbus_message_iter_open_container(&in, DBUS_TYPE_ARRAY, "s", &none);
    dbus_message_iter_close_container(&in, &none);
    dbus_message_iter_close_container(to, &in);
}

static const char *const ITEM_NAMES[] = { "Category", "Id", "Title", "Status", "IconName", "IconPixmap", "ToolTip", "ItemIsMenu", "Menu", "WindowId", NULL };
static const char *const MENU_NAMES[] = { "Version", "Status", "TextDirection", "IconThemePath", NULL };

static bool add_property(DBusMessageIter *to, bool menu, const char *name) {
    if (menu) {
        dbus_uint32_t version = 3;
        if (!strcmp(name, "Version")) variant(to, DBUS_TYPE_UINT32, &version);
        else if (!strcmp(name, "Status")) variant_text(to, "normal");
        else if (!strcmp(name, "TextDirection")) variant_text(to, "ltr");
        else if (!strcmp(name, "IconThemePath")) variant_paths(to);
        else return false;
        return true;
    }
    if (!strcmp(name, "Category")) variant_text(to, "ApplicationStatus");
    else if (!strcmp(name, "Id")) variant_text(to, "cowork");
    else if (!strcmp(name, "Title")) variant_text(to, "Cowork");
    else if (!strcmp(name, "Status")) variant_text(to, "Active");
    else if (!strcmp(name, "IconName")) variant_text(to, "");
    else if (!strcmp(name, "IconPixmap")) variant_picture(to);
    else if (!strcmp(name, "ToolTip")) variant_tip(to);
    else if (!strcmp(name, "ItemIsMenu")) { dbus_bool_t no = FALSE; variant(to, DBUS_TYPE_BOOLEAN, &no); }
    else if (!strcmp(name, "Menu")) { const char *path = "/MenuBar"; variant(to, DBUS_TYPE_OBJECT_PATH, &path); }
    else if (!strcmp(name, "WindowId")) { dbus_int32_t none = 0; variant(to, DBUS_TYPE_INT32, &none); }
    else return false;
    return true;
}

static void entry_text(DBusMessageIter *dict, const char *key, const char *text) {
    DBusMessageIter pair;
    dbus_message_iter_open_container(dict, DBUS_TYPE_DICT_ENTRY, NULL, &pair);
    add_text(&pair, key);
    variant_text(&pair, text);
    dbus_message_iter_close_container(dict, &pair);
}

// Row 0 is the menu itself.
static void add_row_properties(DBusMessageIter *to, int row) {
    DBusMessageIter dict;
    dbus_message_iter_open_container(to, DBUS_TYPE_ARRAY, "{sv}", &dict);
    if (row == 0) entry_text(&dict, "children-display", "submenu");
    else if (g_rows[row - 1].rule) entry_text(&dict, "type", "separator");
    else entry_text(&dict, "label", g_rows[row - 1].label);
    dbus_message_iter_close_container(to, &dict);
}

static void add_layout(DBusMessageIter *to, int row, bool deep) {
    DBusMessageIter one, inside;
    dbus_int32_t id = row;
    dbus_message_iter_open_container(to, DBUS_TYPE_STRUCT, NULL, &one);
    dbus_message_iter_append_basic(&one, DBUS_TYPE_INT32, &id);
    add_row_properties(&one, row);
    dbus_message_iter_open_container(&one, DBUS_TYPE_ARRAY, "v", &inside);
    for (int i = 1; row == 0 && deep && i <= g_count; i++) {
        DBusMessageIter boxed;
        dbus_message_iter_open_container(&inside, DBUS_TYPE_VARIANT, "(ia{sv}av)", &boxed);
        add_layout(&boxed, i, false);
        dbus_message_iter_close_container(&inside, &boxed);
    }
    dbus_message_iter_close_container(&one, &inside);
    dbus_message_iter_close_container(to, &one);
}

static void picked(dbus_int32_t id, const char *event) {
    if (id < 1 || id > g_count || strcmp(event, "clicked") != 0 || g_rows[id - 1].rule) return;
    char digits[24];
    int n = snprintf(digits, sizeof digits, "%ld", g_rows[id - 1].tag);
    cowork_push(&cowork_queue, "tray", 0, digits, (size_t)n);
}

static const char XML_ITEM[] =
    "<node><interface name=\"" ITEM "\"><method name=\"Activate\"><arg type=\"i\" direction=\"in\"/><arg type=\"i\" direction=\"in\"/></method>"
    "<method name=\"SecondaryActivate\"><arg type=\"i\" direction=\"in\"/><arg type=\"i\" direction=\"in\"/></method>"
    "<property name=\"Category\" type=\"s\" access=\"read\"/><property name=\"Id\" type=\"s\" access=\"read\"/>"
    "<property name=\"Title\" type=\"s\" access=\"read\"/><property name=\"Status\" type=\"s\" access=\"read\"/>"
    "<property name=\"IconName\" type=\"s\" access=\"read\"/><property name=\"IconPixmap\" type=\"a(iiay)\" access=\"read\"/>"
    "<property name=\"ToolTip\" type=\"(sa(iiay)ss)\" access=\"read\"/><property name=\"ItemIsMenu\" type=\"b\" access=\"read\"/>"
    "<property name=\"Menu\" type=\"o\" access=\"read\"/><property name=\"WindowId\" type=\"i\" access=\"read\"/></interface></node>";
static const char XML_MENU[] =
    "<node><interface name=\"" MENU "\"><method name=\"GetLayout\"><arg type=\"i\" direction=\"in\"/><arg type=\"i\" direction=\"in\"/>"
    "<arg type=\"as\" direction=\"in\"/><arg type=\"u\" direction=\"out\"/><arg type=\"(ia{sv}av)\" direction=\"out\"/></method>"
    "<method name=\"GetGroupProperties\"><arg type=\"ai\" direction=\"in\"/><arg type=\"as\" direction=\"in\"/><arg type=\"a(ia{sv})\" direction=\"out\"/></method>"
    "<method name=\"Event\"><arg type=\"i\" direction=\"in\"/><arg type=\"s\" direction=\"in\"/><arg type=\"v\" direction=\"in\"/><arg type=\"u\" direction=\"in\"/></method>"
    "<method name=\"AboutToShow\"><arg type=\"i\" direction=\"in\"/><arg type=\"b\" direction=\"out\"/></method>"
    "<property name=\"Version\" type=\"u\" access=\"read\"/><property name=\"Status\" type=\"s\" access=\"read\"/>"
    "<property name=\"TextDirection\" type=\"s\" access=\"read\"/><property name=\"IconThemePath\" type=\"as\" access=\"read\"/></interface></node>";

static bool answer(DBusMessage *m, bool menu, DBusMessage *reply) {
    const char *name = dbus_message_get_member(m), *of = dbus_message_get_interface(m);
    DBusMessageIter in, out;
    bool has = dbus_message_iter_init(m, &in);
    dbus_message_iter_init_append(reply, &out);
    if (!strcmp(name, "Introspect")) { add_text(&out, menu ? XML_MENU : XML_ITEM); return true; }
    if (of && !strcmp(of, PROPERTIES)) {
        const char *wanted = NULL;
        if (!strcmp(name, "GetAll")) {
            DBusMessageIter dict;
            dbus_message_iter_open_container(&out, DBUS_TYPE_ARRAY, "{sv}", &dict);
            for (const char *const *each = menu ? MENU_NAMES : ITEM_NAMES; *each; each++) {
                DBusMessageIter pair;
                dbus_message_iter_open_container(&dict, DBUS_TYPE_DICT_ENTRY, NULL, &pair);
                add_text(&pair, *each);
                add_property(&pair, menu, *each);
                dbus_message_iter_close_container(&dict, &pair);
            }
            dbus_message_iter_close_container(&out, &dict);
            return true;
        }
        if (strcmp(name, "Get") != 0 || !has || !dbus_message_iter_next(&in) || dbus_message_iter_get_arg_type(&in) != DBUS_TYPE_STRING) return false;
        dbus_message_iter_get_basic(&in, &wanted);
        return add_property(&out, menu, wanted);
    }
    if (!menu) {
        if (!strcmp(name, "Activate") || !strcmp(name, "SecondaryActivate")) { cowork_push(&cowork_queue, "tray", 0, "open", 4); return true; }
        return !strcmp(name, "ContextMenu") || !strcmp(name, "Scroll") || !strcmp(name, "ProvideXdgActivationToken");
    }
    dbus_int32_t id = 0;
    bool numbered = has && dbus_message_iter_get_arg_type(&in) == DBUS_TYPE_INT32;
    if (numbered) dbus_message_iter_get_basic(&in, &id);
    if (!strcmp(name, "GetLayout") && numbered && id >= 0 && id <= g_count) {
        dbus_int32_t depth = -1;
        if (dbus_message_iter_next(&in) && dbus_message_iter_get_arg_type(&in) == DBUS_TYPE_INT32) dbus_message_iter_get_basic(&in, &depth);
        dbus_message_iter_append_basic(&out, DBUS_TYPE_UINT32, &g_revision);
        add_layout(&out, id, depth != 0);
        return true;
    }
    if (!strcmp(name, "GetGroupProperties") && has && dbus_message_iter_get_arg_type(&in) == DBUS_TYPE_ARRAY) {
        DBusMessageIter ids, list;
        dbus_message_iter_recurse(&in, &ids);
        dbus_message_iter_open_container(&out, DBUS_TYPE_ARRAY, "(ia{sv})", &list);
        // No ids at all means every row.
        bool every = dbus_message_iter_get_arg_type(&ids) != DBUS_TYPE_INT32;
        for (dbus_int32_t i = 0; every ? i <= g_count : dbus_message_iter_get_arg_type(&ids) == DBUS_TYPE_INT32; i++) {
            dbus_int32_t row = i;
            if (!every) { dbus_message_iter_get_basic(&ids, &row); dbus_message_iter_next(&ids); }
            if (row < 0 || row > g_count) continue;
            DBusMessageIter one;
            dbus_message_iter_open_container(&list, DBUS_TYPE_STRUCT, NULL, &one);
            dbus_message_iter_append_basic(&one, DBUS_TYPE_INT32, &row);
            add_row_properties(&one, row);
            dbus_message_iter_close_container(&list, &one);
        }
        dbus_message_iter_close_container(&out, &list);
        return true;
    }
    if (!strcmp(name, "Event") && numbered) {
        const char *event = "";
        if (dbus_message_iter_next(&in) && dbus_message_iter_get_arg_type(&in) == DBUS_TYPE_STRING) dbus_message_iter_get_basic(&in, &event);
        picked(id, event);
        return true;
    }
    if (!strcmp(name, "EventGroup") && has && dbus_message_iter_get_arg_type(&in) == DBUS_TYPE_ARRAY) {
        DBusMessageIter events, none;
        for (dbus_message_iter_recurse(&in, &events); dbus_message_iter_get_arg_type(&events) == DBUS_TYPE_STRUCT; dbus_message_iter_next(&events)) {
            DBusMessageIter one;
            dbus_int32_t row = 0;
            const char *event = "";
            dbus_message_iter_recurse(&events, &one);
            if (dbus_message_iter_get_arg_type(&one) != DBUS_TYPE_INT32) continue;
            dbus_message_iter_get_basic(&one, &row);
            if (dbus_message_iter_next(&one) && dbus_message_iter_get_arg_type(&one) == DBUS_TYPE_STRING) dbus_message_iter_get_basic(&one, &event);
            picked(row, event);
        }
        dbus_message_iter_open_container(&out, DBUS_TYPE_ARRAY, "i", &none);
        dbus_message_iter_close_container(&out, &none);
        return true;
    }
    if (!strcmp(name, "AboutToShow")) { dbus_bool_t no = FALSE; dbus_message_iter_append_basic(&out, DBUS_TYPE_BOOLEAN, &no); return true; }
    if (!strcmp(name, "AboutToShowGroup")) {
        for (int i = 0; i < 2; i++) {
            DBusMessageIter none;
            dbus_message_iter_open_container(&out, DBUS_TYPE_ARRAY, "i", &none);
            dbus_message_iter_close_container(&out, &none);
        }
        return true;
    }
    return false;
}

static DBusHandlerResult on_call(DBusConnection *bus, DBusMessage *m, void *menu) {
    if (dbus_message_get_type(m) != DBUS_MESSAGE_TYPE_METHOD_CALL || !dbus_message_get_member(m)) return DBUS_HANDLER_RESULT_NOT_YET_HANDLED;
    DBusMessage *reply = dbus_message_new_method_return(m);
    if (!reply) return DBUS_HANDLER_RESULT_NEED_MEMORY;
    bool known = answer(m, menu != NULL, reply);
    if (known && !dbus_message_get_no_reply(m)) dbus_connection_send(bus, reply, NULL);
    dbus_message_unref(reply);
    return known ? DBUS_HANDLER_RESULT_HANDLED : DBUS_HANDLER_RESULT_NOT_YET_HANDLED;
}

// Tells the panel about the icon. A panel that starts again forgets it.
static bool register_icon(void) {
    DBusMessage *m = dbus_message_new_method_call(WATCHER, "/StatusNotifierWatcher", WATCHER, "RegisterStatusNotifierItem");
    if (!m) return false;
    const char *name = g_name;
    dbus_message_append_args(m, DBUS_TYPE_STRING, &name, DBUS_TYPE_INVALID);
    dbus_message_set_auto_start(m, FALSE);
    DBusMessage *reply = dbus_connection_send_with_reply_and_block(g_bus, m, 500, NULL);
    dbus_message_unref(m);
    if (!reply) return false;
    dbus_message_unref(reply);
    return true;
}

static DBusHandlerResult on_signal(DBusConnection *bus, DBusMessage *m, void *unused) {
    (void)bus; (void)unused;
    const char *name, *before, *after;
    if (dbus_message_is_signal(m, DBUS_INTERFACE_DBUS, "NameOwnerChanged") &&
        dbus_message_get_args(m, NULL, DBUS_TYPE_STRING, &name, DBUS_TYPE_STRING, &before, DBUS_TYPE_STRING, &after, DBUS_TYPE_INVALID) &&
        !strcmp(name, WATCHER)) g_placed = false;
    return DBUS_HANDLER_RESULT_NOT_YET_HANDLED;
}

static void disconnect(void) {
    if (!g_bus) return;
    dbus_connection_close(g_bus);
    dbus_connection_unref(g_bus);
    g_bus = NULL;
    g_placed = false;
}

static bool connect_bus(void) {
    // Without a session bus the library would try to start one.
    const char *address = getenv("DBUS_SESSION_BUS_ADDRESS"), *run = getenv("XDG_RUNTIME_DIR");
    char path[512];
    if (!address || !*address) {
        if (!run || snprintf(path, sizeof path, "%s/bus", run) >= (int)sizeof path || access(path, R_OK) != 0) return false;
    }
    dbus_threads_init_default();
    g_bus = dbus_bus_get_private(DBUS_BUS_SESSION, NULL);
    if (!g_bus) return false;
    dbus_connection_set_exit_on_disconnect(g_bus, FALSE);
    static const DBusObjectPathVTable calls = { .message_function = on_call };
    static int made;
    snprintf(g_name, sizeof g_name, ITEM "-%ld-%d", (long)getpid(), ++made);
    if (!dbus_connection_register_object_path(g_bus, "/StatusNotifierItem", &calls, NULL) ||
        !dbus_connection_register_object_path(g_bus, "/MenuBar", &calls, &g_rows) ||
        !dbus_connection_add_filter(g_bus, on_signal, NULL, NULL) ||
        dbus_bus_request_name(g_bus, g_name, DBUS_NAME_FLAG_DO_NOT_QUEUE, NULL) < 0) { disconnect(); return false; }
    dbus_bus_add_match(g_bus, "type='signal',sender='org.freedesktop.DBus',member='NameOwnerChanged',arg0='" WATCHER "'", NULL);
    return true;
}

void cowork_tray_pump(void) {
    if (!g_bus) return;
    if (!dbus_connection_read_write(g_bus, 0)) { disconnect(); return; }
    while (dbus_connection_dispatch(g_bus) == DBUS_DISPATCH_DATA_REMAINS) {}
}

uint64_t cowork_shell_tray(uint64_t on, const uint8_t *rows, size_t len) {
    g_on = on != 0;
    if (!g_on) { disconnect(); return 1; }
    g_count = 0;
    size_t at = 0;
    while (at < len && g_count < MAX_ROWS) {
        size_t end = at;
        while (end < len && rows[end] != '\n') end++;
        Row *row = &g_rows[g_count++];
        *row = (Row){ 0 };
        size_t tab = at;
        while (tab < end && rows[tab] != '\t') row->tag = row->tag * 10 + (rows[tab++] - '0');
        row->rule = tab == end;
        for (size_t i = tab + 1, n = 0; i < end && n + 1 < sizeof row->label; i++) row->label[n++] = (char)rows[i];
        at = end + 1;
    }
    if (!g_bus && !connect_bus()) return 0;
    if (!g_placed) g_placed = dbus_bus_name_has_owner(g_bus, WATCHER, NULL) && register_icon();
    return g_placed;
}

#else

void cowork_tray_pump(void) {}
uint64_t cowork_shell_tray(uint64_t on, const uint8_t *rows, size_t len) { (void)rows; (void)len; return on == 0; }

#endif
