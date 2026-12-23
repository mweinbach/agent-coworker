/* See apple_tls.h. All callbacks of a connection run on its own serial queue. `lock` guards what they share
 * with the callers. */
/* For memset_s. */
#define __STDC_WANT_LIB_EXT1__ 1

#include "apple_tls.h"

#include <Network/Network.h>
#include <Security/Security.h>
#include <dns_sd.h>
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

/* We stop reading from the network while this much waits for the caller, and stop taking more from the caller
 * while this much waits for the network. */
#define MOST_WAITING (256 * 1024)
#define MOST_AT_ONCE (64 * 1024)

typedef struct {
    pthread_mutex_t lock;
    /* Whoever needs the link keeps its queue. The link goes away with it. */
    dispatch_queue_t queue;
    /* It keeps the queue too, so it has to go first. That happens once it is cancelled. */
    nw_connection_t connection;
    int signal_read, signal_write;
    int state;
    int domain, code;
    bool ended, receiving;
    /* Received and not yet read. */
    dispatch_data_t got;
    size_t unsent;
} Link;

static void keep(Link *l) { dispatch_retain(l->queue); }

static void drop(Link *l) { dispatch_release(l->queue); }

/* What the queue does last. */
static void free_link(void *context) {
    Link *l = context;
    /* Everyone else is done. This only says so to the CPU and to ThreadSanitizer. */
    pthread_mutex_lock(&l->lock);
    pthread_mutex_unlock(&l->lock);
    dispatch_release(l->got);
    if (l->signal_read >= 0) close(l->signal_read);
    if (l->signal_write >= 0) close(l->signal_write);
    pthread_mutex_destroy(&l->lock);
    free(l);
}

/* A full pipe can be read already, so it doesn't matter if this fails. */
static void tell(Link *l) {
    ssize_t ignored = write(l->signal_write, "x", 1);
    (void)ignored;
}

/* With the lock held. The first error counts, and what the certificate check found counts most. */
static void fail_with(Link *l, nw_error_t error) {
    if (l->state == COWORK_TLS_FAILED) return;
    l->state = COWORK_TLS_FAILED;
    if (l->domain != 0) return;
    l->domain = COWORK_TLS_OTHER;
    if (error == NULL) return;
    l->code = nw_error_get_error_code(error);
    switch (nw_error_get_error_domain(error)) {
        case nw_error_domain_posix: l->domain = COWORK_TLS_POSIX; break;
        case nw_error_domain_dns: l->domain = COWORK_TLS_DNS; break;
        case nw_error_domain_tls: l->domain = COWORK_TLS_SECURITY; break;
        default: break;
    }
}

/* With the lock held. Asks for more if there is room for it. */
static void receive(Link *l) {
    if (l->receiving || l->ended || l->state != COWORK_TLS_OPEN || dispatch_data_get_size(l->got) >= MOST_WAITING) return;
    l->receiving = true;
    keep(l);
    nw_connection_receive(l->connection, 1, MOST_AT_ONCE, ^(dispatch_data_t content, nw_content_context_t context, bool complete, nw_error_t error) {
        pthread_mutex_lock(&l->lock);
        l->receiving = false;
        if (content != NULL) {
            dispatch_data_t all = dispatch_data_create_concat(l->got, content);
            dispatch_release(l->got);
            l->got = all;
        }
        if (error != NULL) fail_with(l, error);
        else if (complete && (context == NULL || nw_content_context_get_is_final(context))) l->ended = true;
        else receive(l);
        tell(l);
        pthread_mutex_unlock(&l->lock);
        drop(l);
    });
}

static char *text_of(const uint8_t *s, size_t len) {
    char *out = malloc(len + 1);
    if (out == NULL) return NULL;
    memcpy(out, s, len);
    out[len] = 0;
    return out;
}

static nw_endpoint_t endpoint_of(const uint8_t *host, size_t host_len, uint16_t port) {
    char *name = text_of(host, host_len);
    if (name == NULL) return NULL;
    char digits[8];
    snprintf(digits, sizeof digits, "%u", port);
    nw_endpoint_t e = nw_endpoint_create_host(name, digits);
    free(name);
    return e;
}

/* Checks the server's certificate as the system would by itself, with the policy for its name that the trust
 * object already has. The system's own check only says that something was wrong. `root` is for tests, see
 * cowork_tls_open. */
static void check_server(Link *l, sec_protocol_options_t options, const uint8_t *root, size_t root_len, int64_t root_time) {
    CFArrayRef anchors = NULL;
    if (root_len > 0) {
        CFDataRef der = CFDataCreate(NULL, root, (CFIndex)root_len);
        SecCertificateRef cert = SecCertificateCreateWithData(NULL, der);
        CFRelease(der);
        const void *certs[1] = {cert};
        /* Nothing frees it, because only tests come here. */
        anchors = CFArrayCreate(NULL, certs, cert ? 1 : 0, &kCFTypeArrayCallBacks);
        if (cert) CFRelease(cert);
    }
    /* The options keep the queue, and so the link, as long as they keep the block. */
    sec_protocol_options_set_verify_block(options, ^(sec_protocol_metadata_t metadata, sec_trust_t trust_ref, sec_protocol_verify_complete_t done) {
        (void)metadata;
        SecTrustRef trust = sec_trust_copy_ref(trust_ref);
        if (anchors != NULL) {
            CFDateRef date = CFDateCreate(NULL, (CFAbsoluteTime)root_time - kCFAbsoluteTimeIntervalSince1970);
            SecTrustSetAnchorCertificates(trust, anchors);
            SecTrustSetAnchorCertificatesOnly(trust, true);
            SecTrustSetVerifyDate(trust, date);
            CFRelease(date);
        }
        CFErrorRef why = NULL;
        bool ok = trust != NULL && SecTrustEvaluateWithError(trust, &why);
        if (!ok) {
            pthread_mutex_lock(&l->lock);
            l->domain = COWORK_TLS_CERTIFICATE;
            l->code = why ? (int)CFErrorGetCode(why) : 0;
            pthread_mutex_unlock(&l->lock);
        }
        if (why) CFRelease(why);
        if (trust) CFRelease(trust);
        done(ok);
    }, l->queue);
}

static nw_parameters_t parameters_of(Link *l, const uint8_t *root, size_t root_len, int64_t root_time) {
    return nw_parameters_create_secure_tcp(
        ^(nw_protocol_options_t tls) {
            sec_protocol_options_t options = nw_tls_copy_sec_protocol_options(tls);
            sec_protocol_options_set_min_tls_protocol_version(options, tls_protocol_version_TLSv12);
            sec_protocol_options_add_tls_application_protocol(options, "http/1.1");
            check_server(l, options, root, root_len, root_time);
            sec_release(options);
        },
        ^(nw_protocol_options_t tcp) {
            /* The same times as in dial.blood. */
            nw_tcp_options_set_no_delay(tcp, true);
            nw_tcp_options_set_enable_keepalive(tcp, true);
            nw_tcp_options_set_keepalive_idle_time(tcp, 30);
            nw_tcp_options_set_keepalive_interval(tcp, 15);
            nw_tcp_options_set_keepalive_count(tcp, 3);
        });
}

/* Sends everything through this proxy and no other. */
static bool use_proxy(nw_parameters_t parameters, const uint8_t *host, size_t host_len, uint16_t port, const uint8_t *login, size_t login_len) {
    nw_endpoint_t at = endpoint_of(host, host_len, port);
    if (at == NULL) return false;
    nw_proxy_config_t proxy = nw_proxy_config_create_http_connect(at, NULL);
    nw_release(at);
    if (proxy == NULL) return false;
    nw_proxy_config_set_failover_allowed(proxy, false);
    char *user = text_of(login, login_len);
    if (user == NULL) {
        nw_release(proxy);
        return false;
    }
    char *colon = strchr(user, ':');
    if (colon != NULL) *colon = 0;
    nw_proxy_config_set_username_and_password(proxy, user, colon ? colon + 1 : "");
    memset_s(user, login_len + 1, 0, login_len + 1);
    free(user);
    nw_privacy_context_t context = nw_privacy_context_create("cowork proxy");
    nw_privacy_context_add_proxy(context, proxy);
    nw_parameters_set_privacy_context(parameters, context);
    nw_release(context);
    nw_release(proxy);
    return true;
}

static bool open_signal(Link *l) {
    int ends[2];
    if (pipe(ends) != 0) return false;
    l->signal_read = ends[0];
    l->signal_write = ends[1];
    for (int i = 0; i < 2; i++) {
        if (fcntl(ends[i], F_SETFD, FD_CLOEXEC) != 0 || fcntl(ends[i], F_SETFL, O_NONBLOCK) != 0) return false;
    }
    return true;
}

uint64_t cowork_tls_open(const uint8_t *host, size_t host_len, uint16_t port, const uint8_t *proxy, size_t proxy_len,
                         uint16_t proxy_port, const uint8_t *login, size_t login_len, const uint8_t *root, size_t root_len,
                         int64_t root_time) {
    Link *l = calloc(1, sizeof *l);
    if (l == NULL) return 0;
    pthread_mutex_init(&l->lock, NULL);
    l->signal_read = l->signal_write = -1;
    l->got = dispatch_data_empty;
    dispatch_retain(l->got);
    l->queue = dispatch_queue_create("cowork.tls", DISPATCH_QUEUE_SERIAL);
    dispatch_set_context(l->queue, l);
    dispatch_set_finalizer_f(l->queue, free_link);
    nw_endpoint_t to = endpoint_of(host, host_len, port);
    nw_parameters_t parameters = parameters_of(l, root, root_len, root_time);
    if (to != NULL && open_signal(l) && (proxy_len == 0 || use_proxy(parameters, proxy, proxy_len, proxy_port, login, login_len))) {
        l->connection = nw_connection_create(to, parameters);
    }
    if (to) nw_release(to);
    nw_release(parameters);
    if (l->connection == NULL) {
        drop(l);
        return 0;
    }
    nw_connection_set_queue(l->connection, l->queue);
    /* The handler keeps the link until its last call, which is the one for `cancelled`. */
    keep(l);
    nw_connection_set_state_changed_handler(l->connection, ^(nw_connection_state_t state, nw_error_t error) {
        pthread_mutex_lock(&l->lock);
        if (state == nw_connection_state_ready && l->state == COWORK_TLS_OPENING) {
            l->state = COWORK_TLS_OPEN;
            receive(l);
        } else if (state == nw_connection_state_failed || (state == nw_connection_state_waiting && error != NULL)) {
            /* `waiting` means it would try again when the network changes. Our own retries do that. */
            fail_with(l, error);
        }
        tell(l);
        if (state == nw_connection_state_cancelled) {
            /* Nobody has the handle any more. */
            l->state = COWORK_TLS_FAILED;
            nw_release(l->connection);
            l->connection = NULL;
        }
        pthread_mutex_unlock(&l->lock);
        if (state == nw_connection_state_cancelled) drop(l);
    });
    nw_connection_start(l->connection);
    return (uint64_t)(uintptr_t)l;
}

static Link *link_of(uint64_t handle) { return (Link *)(uintptr_t)handle; }

int32_t cowork_tls_signal(uint64_t handle) { return link_of(handle)->signal_read; }

/* With the lock held, before looking for news. Whatever comes later signals again. */
static void hush(Link *l) {
    char bytes[64];
    while (read(l->signal_read, bytes, sizeof bytes) == (ssize_t)sizeof bytes) {}
}

int32_t cowork_tls_state(uint64_t handle) {
    Link *l = link_of(handle);
    pthread_mutex_lock(&l->lock);
    hush(l);
    int state = l->state;
    pthread_mutex_unlock(&l->lock);
    return state;
}

int64_t cowork_tls_read(uint64_t handle, uint8_t *into, size_t cap) {
    Link *l = link_of(handle);
    pthread_mutex_lock(&l->lock);
    hush(l);
    size_t have = dispatch_data_get_size(l->got);
    int64_t n = l->ended ? 0 : l->state == COWORK_TLS_FAILED ? COWORK_TLS_BROKEN : COWORK_TLS_WAIT;
    if (have > 0) {
        size_t take = have < cap ? have : cap;
        dispatch_data_t part = dispatch_data_create_subrange(l->got, 0, take);
        dispatch_data_apply(part, ^bool(dispatch_data_t region, size_t offset, const void *bytes, size_t size) {
            (void)region;
            memcpy(into + offset, bytes, size);
            return true;
        });
        dispatch_release(part);
        dispatch_data_t rest = dispatch_data_create_subrange(l->got, take, have - take);
        dispatch_release(l->got);
        l->got = rest;
        n = (int64_t)take;
    }
    receive(l);
    pthread_mutex_unlock(&l->lock);
    return n;
}

int64_t cowork_tls_write(uint64_t handle, const uint8_t *data, size_t len) {
    Link *l = link_of(handle);
    pthread_mutex_lock(&l->lock);
    hush(l);
    int64_t n = COWORK_TLS_BROKEN;
    if (l->state == COWORK_TLS_OPEN) {
        size_t room = l->unsent < MOST_WAITING ? MOST_WAITING - l->unsent : 0;
        size_t take = len < room ? len : room;
        n = take > 0 ? (int64_t)take : COWORK_TLS_WAIT;
        if (take > 0) {
            l->unsent += take;
            keep(l);
            /* This copies the bytes. */
            dispatch_data_t part = dispatch_data_create(data, take, NULL, DISPATCH_DATA_DESTRUCTOR_DEFAULT);
            nw_connection_send(l->connection, part, NW_CONNECTION_DEFAULT_MESSAGE_CONTEXT, false, ^(nw_error_t error) {
                pthread_mutex_lock(&l->lock);
                l->unsent -= take;
                if (error != NULL) fail_with(l, error);
                tell(l);
                pthread_mutex_unlock(&l->lock);
                drop(l);
            });
            dispatch_release(part);
        }
    }
    pthread_mutex_unlock(&l->lock);
    return n;
}

size_t cowork_tls_error(uint64_t handle, int32_t *domain, int32_t *code, uint8_t *into, size_t cap) {
    Link *l = link_of(handle);
    pthread_mutex_lock(&l->lock);
    *domain = l->domain;
    *code = l->code;
    pthread_mutex_unlock(&l->lock);
    char text[256] = "";
    if (*domain == COWORK_TLS_POSIX) {
        strerror_r(*code, text, sizeof text);
    } else if (*domain == COWORK_TLS_DNS) {
        snprintf(text, sizeof text, "DNS error %d", *code);
    } else if (*domain == COWORK_TLS_SECURITY || *domain == COWORK_TLS_CERTIFICATE) {
        CFStringRef message = SecCopyErrorMessageString(*code, NULL);
        if (message == NULL || !CFStringGetCString(message, text, sizeof text, kCFStringEncodingUTF8)) snprintf(text, sizeof text, "error %d", *code);
        if (message) CFRelease(message);
    }
    size_t len = strlen(text);
    if (len > cap) len = cap;
    memcpy(into, text, len);
    return len;
}

void cowork_tls_close(uint64_t handle) {
    Link *l = link_of(handle);
    pthread_mutex_lock(&l->lock);
    /* A clean end if everything was sent and the server is still there. */
    nw_connection_cancel(l->connection);
    pthread_mutex_unlock(&l->lock);
    drop(l);
}
