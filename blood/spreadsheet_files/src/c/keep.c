// What Blood can't do by itself: see the owner, the names and the access list of a file, and give them to another one.
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <sys/xattr.h>
#include <unistd.h>

#ifdef __APPLE__
#include <sys/acl.h>
#include <sys/attr.h>
#endif

// More than any system stores of its own. A file with more is written in place.
#define MOST_NAMES (1024 * 1024)
#define MOST_VALUE (64 * 1024 * 1024)

static ssize_t list_names(int fd, char *out, size_t len) {
#ifdef __APPLE__
    return flistxattr(fd, out, len, 0);
#else
    return flistxattr(fd, out, len);
#endif
}

static ssize_t get_value(int fd, const char *name, void *out, size_t len) {
#ifdef __APPLE__
    return fgetxattr(fd, name, out, len, 0, 0);
#else
    return fgetxattr(fd, name, out, len);
#endif
}

static int set_value(int fd, const char *name, const void *value, size_t len) {
#ifdef __APPLE__
    return fsetxattr(fd, name, value, len, 0, 0);
#else
    return fsetxattr(fd, name, value, len, 0);
#endif
}

// Access lists are among these on Linux. Nobody but the system may set some of the others.
static int is_for_system(const char *name, int error) {
    if (strcmp(name, "system.posix_acl_access") == 0) return 0;
    return error == EPERM || error == EACCES || error == ENOTSUP || error == EINVAL;
}

static int keep_value(int from, int to, const char *name) {
    ssize_t len = get_value(from, name, NULL, 0);
    if (len < 0) return is_for_system(name, errno);
    if (len > MOST_VALUE) return 0;
    // One byte more shows whether it grew.
    char *value = malloc((size_t)len + 1);
    if (!value) return 0;
    ssize_t got = get_value(from, name, value, (size_t)len + 1);
    int done = got == len;
    if (done && set_value(to, name, value, (size_t)len) != 0) done = is_for_system(name, errno);
    free(value);
    return done;
}

static int keep_values(int from, int to) {
    ssize_t len = list_names(from, NULL, 0);
    if (len < 0) return errno == ENOTSUP;
    if (len == 0) return 1;
    if (len > MOST_NAMES) return 0;
    char *names = malloc((size_t)len);
    if (!names) return 0;
    ssize_t got = list_names(from, names, (size_t)len);
    int done = got == len && names[len - 1] == 0;
    for (ssize_t at = 0; done && at < len; at += (ssize_t)strlen(names + at) + 1) done = keep_value(from, to, names + at);
    free(names);
    return done;
}

#ifdef __APPLE__
// Nothing can take the place of a file that nobody may delete, and the new one could not be removed either.
static int denies_delete(acl_t list) {
    acl_entry_t entry;
    for (int which = ACL_FIRST_ENTRY; acl_get_entry(list, which, &entry) == 0; which = ACL_NEXT_ENTRY) {
        acl_tag_t tag;
        acl_permset_t rights;
        if (acl_get_tag_type(entry, &tag) != 0 || acl_get_permset(entry, &rights) != 0) return 1;
        if (tag == ACL_EXTENDED_DENY && acl_get_perm_np(rights, ACL_DELETE) != 0) return 1;
    }
    return 0;
}

static int keep_access(int from, int to) {
    acl_t list = acl_get_fd_np(from, ACL_TYPE_EXTENDED);
    if (!list) {
        if (errno != ENOENT) return errno == ENOTSUP;
        // The new file can have a list that it got from its folder.
        acl_t other = acl_get_fd_np(to, ACL_TYPE_EXTENDED);
        if (!other) return 1;
        acl_free(other);
        list = acl_init(1);
        if (!list) return 0;
    }
    int done = !denies_delete(list) && acl_set_fd_np(to, list, ACL_TYPE_EXTENDED) == 0;
    acl_free(list);
    return done;
}

// When the file was made, and whether the Finder hides it. A disk that can't store it is no reason to write in place.
static void keep_looks(const struct stat *from, int to) {
    struct attrlist wanted = {.bitmapcount = ATTR_BIT_MAP_COUNT, .commonattr = ATTR_CMN_CRTIME};
    struct timespec made = from->st_birthtimespec;
    (void)fsetattrlist(to, &wanted, &made, sizeof made, 0);
    if (from->st_flags & UF_HIDDEN) (void)fchflags(to, UF_HIDDEN);
}
#else
static int keep_access(int from, int to) {
    if (fgetxattr(from, "system.posix_acl_access", NULL, 0) >= 0) return 1;
    // The new file can have a list that it got from its folder.
    if (fgetxattr(to, "system.posix_acl_access", NULL, 0) < 0) return 1;
    return fremovexattr(to, "system.posix_acl_access") == 0;
}

static void keep_looks(const struct stat *from, int to) { (void)from; (void)to; }
#endif

// Links are not followed, and a pipe doesn't block.
static int open_path(const char *path, size_t len, int how) {
    char name[PATH_MAX];
    if (len >= sizeof name) return -1;
    memcpy(name, path, len);
    name[len] = 0;
    return open(name, how | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC);
}

// Gives the new file `to` what belongs to `from` besides its contents. Returns 1 when `to` can take its place, and 0 when that
// would lose another name, the owner or an access list, so that writing into `from` is better.
static int keep(int from, int to) {
    struct stat old, new;
    if (fstat(from, &old) != 0 || fstat(to, &new) != 0) return 0;
    if (old.st_nlink > 1) return 0;
    if (old.st_uid != new.st_uid || old.st_gid != new.st_gid) {
        uid_t owner = old.st_uid == new.st_uid ? (uid_t)-1 : old.st_uid;
        if (fchown(to, owner, old.st_gid) != 0) return 0;
    }
    if (!keep_values(from, to) || !keep_access(from, to)) return 0;
    // A new group and an access list both change what the group may do.
    if (fchmod(to, old.st_mode & 0777) != 0) return 0;
    keep_looks(&old, to);
    return 1;
}

int32_t cowork_sheet_keep(const char *from, size_t from_len, const char *to, size_t to_len) {
    int old = open_path(from, from_len, O_RDONLY);
    int new = open_path(to, to_len, O_RDWR);
    int done = old >= 0 && new >= 0 && keep(old, new);
    if (old >= 0) close(old);
    if (new >= 0) close(new);
    return done;
}
