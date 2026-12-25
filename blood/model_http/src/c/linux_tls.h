/* OpenSSL on the non-blocking socket owned by linux_tls.blood. */
#ifndef COWORK_LINUX_TLS_H
#define COWORK_LINUX_TLS_H

#include <stddef.h>
#include <stdint.h>

/* connect returns 1 on success, read and write return a count. Only a read that received close_notify
 * returns 0. When OpenSSL wants I/O, wait for that direction and retry the same operation. */
enum { NEED_READ = -1, NEED_WRITE = -2, CUT_OFF = -3, INVALID_CERT = -4, TLS_FAILURE = -5 };

/* An empty root selects the system's trust store and clock. Tests pass a single DER root and a time. */
uint64_t cowork_tls_linux_open(int32_t fd, const uint8_t *host, size_t host_len,
                               const uint8_t *root, size_t root_len, int64_t at);
int64_t cowork_tls_linux_connect(uint64_t handle);
int64_t cowork_tls_linux_read(uint64_t handle, uint8_t *into, size_t cap);
int64_t cowork_tls_linux_write(uint64_t handle, const uint8_t *data, size_t len);
size_t cowork_tls_linux_error(uint64_t handle, uint8_t *into, size_t cap);
void cowork_tls_linux_close(uint64_t handle);

#endif
