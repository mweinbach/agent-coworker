// What Blood can't do by itself: guard our own process, and find the processes of a command on macOS.
#include <fcntl.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <unistd.h>

#ifdef __APPLE__
#include <crt_externs.h>
#include <libproc.h>
#include <signal.h>
#include <stdlib.h>
#else
extern char **environ;
#endif

// `keep` holds names, each with a newline after it.
static bool is_kept(const char *name, size_t len, const char *keep, size_t keep_len) {
    size_t from = 0;
    for (size_t i = 0; i < keep_len; i++) {
        if (keep[i] != '\n') continue;
        if (i - from == len && memcmp(keep + from, name, len) == 0) return true;
        from = i + 1;
    }
    return false;
}

// macOS shows every program of the user the memory that our environment came in.
void cowork_sandbox_blank_env(const char *keep, size_t keep_len) {
#ifdef __APPLE__
    char **all = *_NSGetEnviron();
#else
    char **all = environ;
#endif
    for (; all && *all; all++) {
        char *is = strchr(*all, '=');
        if (!is || is_kept(*all, (size_t)(is - *all), keep, keep_len)) continue;
        volatile char *at = is + 1;
        while (*at) *at++ = 0;
    }
}

// Files that whoever started us left open. Programs that we start must not get them.
void cowork_sandbox_close_on_exec(void) {
    long most = sysconf(_SC_OPEN_MAX);
    if (most < 0 || most > 65536) most = 65536;
    for (int fd = 3; fd < most; fd++) {
        int now = fcntl(fd, F_GETFD);
        if (now >= 0 && !(now & FD_CLOEXEC)) fcntl(fd, F_SETFD, now | FD_CLOEXEC);
    }
}

#ifdef __APPLE__
// Not in a public header. Chromium and WebKit use it, too.
extern int sandbox_check(pid_t pid, const char *operation, int type, ...);
enum { GLOBAL_NAME = 2, NO_REPORT = 0x40000000 };
enum { MOST_ROUNDS = 100, MOST_NAME = 200 };

// Our profile lets a command look up `mark`, but not `other`. A program without a sandbox may look up both.
static bool is_marked(pid_t pid, const char *mark, const char *other) {
    return sandbox_check(pid, "mach-lookup", GLOBAL_NAME | NO_REPORT, mark) == 0 &&
           sandbox_check(pid, "mach-lookup", GLOBAL_NAME | NO_REPORT, other) == 1;
}

// Ends all processes whose sandbox has `mark`. Goes on until there are none, since they can start others meanwhile.
// Returns how many signals it sent, or -1 if some are left.
int64_t cowork_sandbox_end(const char *mark, size_t len) {
    char name[MOST_NAME + 1], other[MOST_NAME + 8];
    if (len == 0 || len > MOST_NAME || memchr(mark, 0, len)) return -1;
    memcpy(name, mark, len);
    name[len] = 0;
    memcpy(other, name, len);
    memcpy(other + len, ".other", 7);
    int64_t sent = 0;
    for (int round = 0; round < MOST_ROUNDS; round++) {
        int room = proc_listallpids(NULL, 0) + 256;
        pid_t *pids = room > 256 ? calloc((size_t)room, sizeof *pids) : NULL;
        if (!pids) return -1;
        int count = proc_listallpids(pids, room * (int)sizeof *pids);
        if (count < 0) { free(pids); return -1; }
        bool found = false;
        for (int i = 0; i < count; i++) {
            if (pids[i] <= 1 || pids[i] == getpid() || !is_marked(pids[i], name, other)) continue;
            found = true;
            if (kill(pids[i], SIGKILL) == 0) sent++;
        }
        free(pids);
        if (!found) return sent;
        usleep(1000);
    }
    return -1;
}
#endif
