// What the X11 and the tray halves share.
#pragma once
#include "shell.h"

// Each half links its library with `#pragma comment(lib, …)`, and only where the headers were found, so that a
// machine without them still builds the package.

extern CoworkQueue cowork_queue;
// Answers the messages that wait on the session bus.
void cowork_tray_pump(void);
