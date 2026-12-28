/* Schannel's native descriptors for windows_tls.blood. No sockets or retained buffer pointers. */
#define WIN32_LEAN_AND_MEAN
#define SECURITY_WIN32
/* Without this, schannel.h leaves SCH_CREDENTIALS out. That needs UNICODE_STRING of subauth.h. */
#define SCHANNEL_USE_BLACKLISTS
#include <windows.h>
#include <subauth.h>
#include <security.h>
#include <schannel.h>
#include <stdint.h>
#include <string.h>

/* @repr(C) in windows_tls.blood. Blood owns these, including the space for the two SSPI handles. */
typedef struct { CredHandle credentials; CtxtHandle context; } WindowsHandles;
typedef struct { uint32_t extra, offset, count, attributes; } WindowsBuffers;
typedef struct { uint32_t header, trailer, maximum, protocol; } WindowsSizes;

_Static_assert(sizeof(WindowsHandles) == 4 * sizeof(uint64_t), "Schannel needs 64-bit Windows");

uint32_t cowork_tls_windows_acquire(WindowsHandles *h, uint32_t flags, uint32_t disabled) {
    TLS_PARAMETERS tls = {0};
    tls.grbitDisabledProtocols = disabled;
    SCH_CREDENTIALS cred = {0};
    cred.dwVersion = SCH_CREDENTIALS_VERSION;
    cred.dwFlags = flags;
    cred.cTlsParameters = 1;
    cred.pTlsParameters = &tls;
    SecInvalidateHandle(&h->context);
    return AcquireCredentialsHandleW(NULL, UNISP_NAME_W, SECPKG_CRED_OUTBOUND, NULL, &cred, NULL, NULL,
                                     &h->credentials, NULL);
}

uint32_t cowork_tls_windows_step(WindowsHandles *h, const uint16_t *target, size_t units, uint32_t flags,
                                 uint8_t *input, size_t n, uint8_t *output, size_t cap, WindowsBuffers *r) {
    if (!units || target[units - 1] || n > UINT32_MAX) return SEC_E_INVALID_TOKEN;
    SecBuffer in[] = {{(ULONG)n, SECBUFFER_TOKEN, input}, {0, SECBUFFER_EMPTY, NULL}};
    SecBufferDesc src = {SECBUFFER_VERSION, 2, in};
    SecBuffer out[] = {{0, SECBUFFER_TOKEN, NULL}, {0, SECBUFFER_ALERT, NULL}};
    SecBufferDesc dst = {SECBUFFER_VERSION, 2, out};
    CtxtHandle *old = SecIsValidHandle(&h->context) ? &h->context : NULL;
    ULONG attributes = 0;
    SECURITY_STATUS status = InitializeSecurityContextW(&h->credentials, old, (WCHAR *)target,
        flags | ISC_REQ_ALLOCATE_MEMORY, 0, SECURITY_NATIVE_DREP, n ? &src : NULL, 0, &h->context, &dst,
        &attributes, NULL);
    r->attributes = attributes;
    if (in[1].BufferType == SECBUFFER_EXTRA) r->extra = in[1].cbBuffer;
    r->count = out[0].cbBuffer;
    if (r->count > cap || (r->count && !out[0].pvBuffer)) status = SEC_E_BUFFER_TOO_SMALL;
    else if (r->count) memcpy(output, out[0].pvBuffer, r->count);
    for (size_t i = 0; i < 2; ++i) {
        if (out[i].pvBuffer) FreeContextBuffer(out[i].pvBuffer);
    }
    return status;
}

uint32_t cowork_tls_windows_sizes(WindowsHandles *h, WindowsSizes *s) {
    SecPkgContext_StreamSizes sizes;
    SecPkgContext_ConnectionInfo info;
    SECURITY_STATUS status = QueryContextAttributesW(&h->context, SECPKG_ATTR_STREAM_SIZES, &sizes);
    if (status != SEC_E_OK) return status;
    status = QueryContextAttributesW(&h->context, SECPKG_ATTR_CONNECTION_INFO, &info);
    if (status != SEC_E_OK) return status;
    s->header = sizes.cbHeader;
    s->trailer = sizes.cbTrailer;
    s->maximum = sizes.cbMaximumMessage;
    s->protocol = info.dwProtocol;
    return SEC_E_OK;
}

uint32_t cowork_tls_windows_decrypt(WindowsHandles *h, uint8_t *input, size_t n, WindowsBuffers *r) {
    if (n > UINT32_MAX) return SEC_E_INVALID_TOKEN;
    SecBuffer parts[4] = {{(ULONG)n, SECBUFFER_DATA, input}};
    SecBufferDesc msg = {SECBUFFER_VERSION, 4, parts};
    SECURITY_STATUS status = DecryptMessage(&h->context, &msg, 0, NULL);
    if (status != SEC_E_OK && status != SEC_I_RENEGOTIATE && status != SEC_I_CONTEXT_EXPIRED) return status;
    for (size_t i = 0; i < 4; ++i) {
        if (parts[i].BufferType == SECBUFFER_EXTRA) r->extra = parts[i].cbBuffer;
        if (status == SEC_E_OK && parts[i].BufferType == SECBUFFER_DATA && parts[i].cbBuffer) {
            /* Report a checked offset, never a pointer into Blood's slice. */
            uintptr_t off = (uintptr_t)parts[i].pvBuffer - (uintptr_t)input;
            if (off > n || parts[i].cbBuffer > n - off) return SEC_E_INVALID_TOKEN;
            r->offset = (uint32_t)off;
            r->count = parts[i].cbBuffer;
        }
    }
    return status;
}

uint32_t cowork_tls_windows_encrypt(WindowsHandles *h, uint8_t *record, size_t n,
                                    uint32_t header, uint32_t plain, uint32_t *sent) {
    if (n > UINT32_MAX || header > n || plain > n - header) return SEC_E_INVALID_TOKEN;
    SecBuffer parts[] = {
        {header, SECBUFFER_STREAM_HEADER, record},
        {plain, SECBUFFER_DATA, record + header},
        {(ULONG)n - header - plain, SECBUFFER_STREAM_TRAILER, record + header + plain},
        {0, SECBUFFER_EMPTY, NULL},
    };
    SecBufferDesc msg = {SECBUFFER_VERSION, 4, parts};
    SECURITY_STATUS status = EncryptMessage(&h->context, 0, &msg, 0);
    if (status != SEC_E_OK) return status;
    /* A trailer is sometimes shorter than its reservation. The three slices must still be contiguous. */
    size_t len = 0;
    for (size_t i = 0; i < 3; ++i) {
        if (!parts[i].cbBuffer) continue;
        if (parts[i].pvBuffer != record + len || parts[i].cbBuffer > n - len) return SEC_E_INVALID_TOKEN;
        len += parts[i].cbBuffer;
    }
    *sent = (uint32_t)len;
    return SEC_E_OK;
}

uint32_t cowork_tls_windows_shutdown(WindowsHandles *h) {
    DWORD shutdown = SCHANNEL_SHUTDOWN;
    SecBuffer token = {sizeof(shutdown), SECBUFFER_TOKEN, &shutdown};
    SecBufferDesc input = {SECBUFFER_VERSION, 1, &token};
    return ApplyControlToken(&h->context, &input);
}

void cowork_tls_windows_release(WindowsHandles *h) {
    if (SecIsValidHandle(&h->context)) DeleteSecurityContext(&h->context);
    FreeCredentialsHandle(&h->credentials);
}
