// See shell.h. Pages show inside a window only on macOS.
#include "shell.h"

uint64_t cowork_shell_pages_live(void) { return 0; }
void cowork_shell_pages_hold(uint64_t on) { (void)on; }
uint64_t cowork_shell_page_open(uint64_t window, uint64_t slot, const uint8_t *url, size_t url_len, const uint8_t *theme, size_t theme_len, const uint8_t *background, size_t background_len) {
    (void)window; (void)slot; (void)url; (void)url_len; (void)theme; (void)theme_len; (void)background; (void)background_len;
    return 0;
}
void cowork_shell_page_theme(uint64_t window, uint64_t slot, const uint8_t *theme, size_t theme_len, const uint8_t *background, size_t background_len) {
    (void)window; (void)slot; (void)theme; (void)theme_len; (void)background; (void)background_len;
}
void cowork_shell_page_place(uint64_t window, uint64_t slot, const double *at, size_t len) { (void)window; (void)slot; (void)at; (void)len; }
void cowork_shell_page_close(uint64_t window, uint64_t slot) { (void)window; (void)slot; }
