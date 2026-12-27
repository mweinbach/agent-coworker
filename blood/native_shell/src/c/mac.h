// What `mac.m` and `pages_mac.m` need of each other.
#pragma once
#import <AppKit/AppKit.h>
#include <stddef.h>
#include <stdint.h>

NSWindow *cowork_window_at(uint64_t window);
// Puts an event on the queue that `cowork_shell_next` reads.
void cowork_shell_tell(const char *kind, uint64_t window, const void *rest, size_t len);
// Whether a page in this window has the keyboard.
BOOL cowork_page_has_keys(NSWindow *win);
void cowork_pages_forget(uint64_t window);
