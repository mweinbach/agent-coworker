/* TLS connections through macOS's Network framework, for `apple_tls.blood`. */
#ifndef COWORK_APPLE_TLS_H
#define COWORK_APPLE_TLS_H

#include <stddef.h>
#include <stdint.h>

/* What cowork_tls_state returns. */
enum { COWORK_TLS_OPENING = 0, COWORK_TLS_OPEN = 1, COWORK_TLS_FAILED = 2 };
/* What cowork_tls_read and cowork_tls_write return instead of a count. */
enum { COWORK_TLS_WAIT = -1, COWORK_TLS_BROKEN = -2 };
/* Where the code of an error comes from. With COWORK_TLS_CERTIFICATE the system doesn't trust the server. */
enum { COWORK_TLS_POSIX = 1, COWORK_TLS_DNS = 2, COWORK_TLS_SECURITY = 3, COWORK_TLS_CERTIFICATE = 4, COWORK_TLS_OTHER = 5 };

/* Starts to connect. The texts are UTF-8 without a NUL inside. An empty `proxy` means none. `login` is
 * "user:password", and neither part may be empty. `root` is for tests: a certificate in DER that is trusted in place of the
 * system's, at `root_time` in seconds since 1970. Returns 0 if there is no memory or no file descriptor. */
uint64_t cowork_tls_open(const uint8_t *host, size_t host_len, uint16_t port, const uint8_t *proxy, size_t proxy_len,
                         uint16_t proxy_port, const uint8_t *login, size_t login_len, const uint8_t *root, size_t root_len,
                         int64_t root_time);

/* A descriptor that can be read once there may be news. It belongs to the connection. */
int32_t cowork_tls_signal(uint64_t handle);

int32_t cowork_tls_state(uint64_t handle);

/* Up to `cap` bytes. 0 at the end, if the server announced it. */
int64_t cowork_tls_read(uint64_t handle, uint8_t *into, size_t cap);

/* How many bytes were taken. They may still be on their way. */
int64_t cowork_tls_write(uint64_t handle, const uint8_t *data, size_t len);

/* Why it failed. Puts up to `cap` bytes of text into `into` and returns how many. */
size_t cowork_tls_error(uint64_t handle, int32_t *domain, int32_t *code, uint8_t *into, size_t cap);

/* Ends the connection and frees the handle. */
void cowork_tls_close(uint64_t handle);

#endif
