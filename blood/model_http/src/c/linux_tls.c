/* Only the OpenSSL calls for linux_tls.blood. Blood dials, polls, tracks deadlines and owns the socket. */
#include "linux_tls.h"

#include <arpa/inet.h>
#include <errno.h>
#include <openssl/err.h>
#include <openssl/ssl.h>
#include <openssl/x509v3.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <time.h>

typedef struct {
    SSL *ssl;
    BIO_METHOD *writer;
    int fd;
    const char *error;
} Link;

/* OpenSSL's socket BIO can raise SIGPIPE on a broken connection. Suppress it on this send only, without
 * changing signal handling for the program or its children. The ordinary socket BIO still reads. */
static int send_record(BIO *bio, const char *data, int len) {
    Link *link = BIO_get_data(bio);
    BIO_clear_retry_flags(bio);
    int n = (int)send(link->fd, data, (size_t)len, MSG_NOSIGNAL);
    if (n < 0 && (errno == EAGAIN || errno == EWOULDBLOCK || errno == EINTR)) BIO_set_retry_write(bio);
    return n;
}

static long unbuffered(BIO *bio, int command, long arg, void *ptr) {
    (void)bio;
    (void)arg;
    (void)ptr;
    return command == BIO_CTRL_FLUSH;
}

static int borrow_socket(Link *link, int fd) {
    link->fd = fd;
    link->writer = BIO_meth_new(BIO_TYPE_SOURCE_SINK, "send without SIGPIPE");
    if (!link->writer || !BIO_meth_set_write(link->writer, send_record) ||
        !BIO_meth_set_ctrl(link->writer, unbuffered) || SSL_set_rfd(link->ssl, fd) != 1) return 0;
    BIO *out = BIO_new(link->writer);
    if (!out) return 0;
    BIO_set_data(out, link);
    BIO_set_init(out, 1);
    SSL_set0_wbio(link->ssl, out);
    return 1;
}

static int trust(SSL_CTX *ctx, const uint8_t *root, size_t len, int64_t at) {
    SSL_CTX_set_verify(ctx, SSL_VERIFY_PEER, NULL);
    if (!len) return SSL_CTX_set_default_verify_paths(ctx);
    X509 *cert = d2i_X509(NULL, &root, (long)len);
    if (!cert) return 0;
    int ok = X509_STORE_add_cert(SSL_CTX_get_cert_store(ctx), cert);
    X509_free(cert);
    X509_VERIFY_PARAM_set_time(SSL_CTX_get0_param(ctx), (time_t)at);
    return ok;
}

/* DNS names get SNI and a DNS name check. An IP address needs an iPAddress SAN, and no SNI. */
static int peer(SSL *ssl, const uint8_t *host, size_t len) {
    char name[256];
    /* An empty name turns verification off. A leading dot would match a whole domain. */
    if (!len || len >= sizeof(name) || host[0] == '.' || memchr(host, 0, len)) return 0;
    memcpy(name, host, len);
    name[len] = 0;
    uint8_t ip[16];
    if (inet_pton(AF_INET, name, ip) == 1 || inet_pton(AF_INET6, name, ip) == 1)
        return X509_VERIFY_PARAM_set1_ip_asc(SSL_get0_param(ssl), name);
    SSL_set_hostflags(ssl, X509_CHECK_FLAG_NO_PARTIAL_WILDCARDS | X509_CHECK_FLAG_NEVER_CHECK_SUBJECT);
    return SSL_set1_host(ssl, name) == 1 && SSL_set_tlsext_host_name(ssl, name) == 1;
}

uint64_t cowork_tls_linux_open(int32_t fd, const uint8_t *host, size_t host_len,
                               const uint8_t *root, size_t root_len, int64_t at) {
    ERR_clear_error();
    SSL_CTX *ctx = SSL_CTX_new(TLS_client_method());
    if (!ctx) return 0;
    Link *link = calloc(1, sizeof(*link));
    /* A stricter minimum in the system's openssl.cnf still applies. */
    if (link && trust(ctx, root, root_len, at) &&
        (SSL_CTX_get_min_proto_version(ctx) >= TLS1_2_VERSION || SSL_CTX_set_min_proto_version(ctx, TLS1_2_VERSION)))
        link->ssl = SSL_new(ctx);
    SSL_CTX_free(ctx);
    if (!link) return 0;
    static const unsigned char http[] = "\x08http/1.1";
    if (!link->ssl || !peer(link->ssl, host, host_len) ||
        SSL_set_alpn_protos(link->ssl, http, sizeof(http) - 1) != 0 || !borrow_socket(link, fd)) {
        cowork_tls_linux_close((uintptr_t)link);
        return 0;
    }
    SSL_set_mode(link->ssl, SSL_MODE_ENABLE_PARTIAL_WRITE | SSL_MODE_ACCEPT_MOVING_WRITE_BUFFER);
    SSL_set_options(link->ssl, SSL_OP_NO_RENEGOTIATION);
    return (uintptr_t)link;
}

/* Call SSL_get_error on the same thread as the operation, before any other OpenSSL call. */
static int64_t result(Link *link, int n) {
    if (n > 0) return n;
    int saved = errno;
    int error = SSL_get_error(link->ssl, n);
    if (error == SSL_ERROR_WANT_READ) return NEED_READ;
    if (error == SSL_ERROR_WANT_WRITE) return NEED_WRITE;
    if (error == SSL_ERROR_ZERO_RETURN) return 0;
    long check = SSL_get_verify_result(link->ssl);
    if (check != X509_V_OK) {
        switch (check) {
            case X509_V_ERR_HOSTNAME_MISMATCH:
            case X509_V_ERR_IP_ADDRESS_MISMATCH: link->error = "it is for another name"; break;
            case X509_V_ERR_CERT_HAS_EXPIRED: link->error = "it has expired"; break;
            case X509_V_ERR_CERT_NOT_YET_VALID: link->error = "it isn't valid yet"; break;
            case X509_V_ERR_UNABLE_TO_GET_ISSUER_CERT_LOCALLY:
            case X509_V_ERR_DEPTH_ZERO_SELF_SIGNED_CERT:
            case X509_V_ERR_SELF_SIGNED_CERT_IN_CHAIN: link->error = "this computer doesn't trust its issuer"; break;
            default: link->error = X509_verify_cert_error_string(check); break;
        }
        return INVALID_CERT;
    }
    unsigned long code = ERR_peek_last_error();
    link->error = ERR_reason_error_string(code);
    if (!link->error) link->error = "OpenSSL could not complete the operation";
    /* OpenSSL 3 may put the socket error on the queue; older releases only set errno. */
    if (ERR_GET_LIB(code) == ERR_LIB_SYS) saved = ERR_GET_REASON(code);
    if ((error == SSL_ERROR_SYSCALL || ERR_GET_LIB(code) == ERR_LIB_SYS) &&
        (!saved || saved == ECONNRESET || saved == EPIPE || saved == ENOTCONN)) return CUT_OFF;
#ifdef SSL_R_UNEXPECTED_EOF_WHILE_READING
    if (ERR_GET_LIB(code) == ERR_LIB_SSL && ERR_GET_REASON(code) == SSL_R_UNEXPECTED_EOF_WHILE_READING) return CUT_OFF;
#endif
    return TLS_FAILURE;
}

int64_t cowork_tls_linux_connect(uint64_t handle) {
    Link *link = (Link *)(uintptr_t)handle;
    ERR_clear_error();
    errno = 0;
    int n = SSL_connect(link->ssl);
    if (n <= 0) return result(link, n);
    /* Even a system policy allowing anonymous suites mustn't give us a connection without a certificate. */
    if (sk_X509_num(SSL_get0_verified_chain(link->ssl)) <= 0) {
        link->error = "the server sent no certificate";
        return INVALID_CERT;
    }
    return 1;
}

int64_t cowork_tls_linux_read(uint64_t handle, uint8_t *into, size_t cap) {
    Link *link = (Link *)(uintptr_t)handle;
    ERR_clear_error();
    errno = 0;
    size_t got;
    int ok = SSL_read_ex(link->ssl, into, cap, &got);
    return ok ? (int64_t)got : result(link, ok);
}

int64_t cowork_tls_linux_write(uint64_t handle, const uint8_t *data, size_t len) {
    Link *link = (Link *)(uintptr_t)handle;
    ERR_clear_error();
    errno = 0;
    size_t sent;
    int ok = SSL_write_ex(link->ssl, data, len, &sent);
    return ok ? (int64_t)sent : result(link, ok);
}

size_t cowork_tls_linux_error(uint64_t handle, uint8_t *into, size_t cap) {
    Link *link = (Link *)(uintptr_t)handle;
    size_t n = strlen(link->error);
    if (n > cap) n = cap;
    memcpy(into, link->error, n);
    return n;
}

void cowork_tls_linux_close(uint64_t handle) {
    Link *link = (Link *)(uintptr_t)handle;
    /* Best-effort close_notify on the nonblocking socket, without waiting for a reply. */
    if (link->ssl && SSL_is_init_finished(link->ssl) && !link->error) SSL_shutdown(link->ssl);
    SSL_free(link->ssl);
    BIO_meth_free(link->writer);
    free(link);
}
