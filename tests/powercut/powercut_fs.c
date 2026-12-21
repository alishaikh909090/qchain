// powercut_fs: a FUSE pass-through filesystem that can simulate a power cut.
//
// Every operation goes straight to a backing directory, but the filesystem remembers how to undo
// everything that has not been made durable:
//   - file data: each write or truncate saves the bytes it replaces; fsync/fdatasync of that file
//     makes them durable (the undo log of that file is dropped);
//   - names: create, mkdir, unlink, rmdir and rename are durable only once every directory they
//     touched has been fsynced (POSIX-strict: a file fsync does not make its directory entry durable).
//     Unlinked or replaced files are moved to a hidden stash so they can come back.
// Writing "cut" to /.powercut-ctl (inside the mount) applies the undo logs: names first, newest
// first, then data, so the backing directory holds only what was made durable. After a cut every
// operation fails with EIO; unmount with fusermount3 -u.
// "cut-random" keeps a random half of the non-durable data writes instead of none (torn writes:
// some later writes reached the disk while earlier ones did not). Names are undone either way.
// "cut-data" undoes only data and treats names as durable (closer to ext4's usual behaviour for a
// rename of an fsynced file); "cut" is the POSIX-strict model. Reading /.powercut-ctl reports how
// much is pending.
//
// Single-threaded (-s): no locking needed. Not supported (returns ENOSYS): links, symlinks, xattrs.
// Build: gcc -O2 -Wall -o powercut_fs powercut_fs.c $(pkg-config --cflags --libs fuse3)
// Run:   powercut_fs <backing-dir> <mountpoint> -s -f
#define FUSE_USE_VERSION 31
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <fuse.h>
#include <limits.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/statvfs.h>
#include <sys/time.h>
#include <time.h>
#include <unistd.h>

static char ROOT[PATH_MAX];  // backing directory
static int dead = 0;         // after a cut
static unsigned long stash_seq = 0;
static const char *STASH = ".powercut-stash";
static const char *CTL = "/.powercut-ctl";

static void full(char *out, const char *path) { snprintf(out, PATH_MAX, "%s%s", ROOT, path); }

// ---------- data undo, per backing inode ----------
struct rec { off_t off; size_t len; char *old; };
struct dirty {
    ino_t ino; int fd; off_t orig_size;
    struct rec *recs; size_t n, cap;
    struct dirty *next;
};
static struct dirty *dirties = NULL;
static size_t pending_bytes = 0, pending_writes = 0;

static struct dirty *dirty_for(int fd) {
    struct stat st;
    if (fstat(fd, &st) != 0) return NULL;
    for (struct dirty *d = dirties; d; d = d->next) if (d->ino == st.st_ino) return d;
    struct dirty *d = calloc(1, sizeof *d);
    d->ino = st.st_ino; d->orig_size = st.st_size;
    char p[64]; snprintf(p, sizeof p, "/proc/self/fd/%d", fd);
    d->fd = open(p, O_RDWR);  // our own handle: survives renames and the caller's close
    if (d->fd < 0) { free(d); return NULL; }
    d->next = dirties; dirties = d;
    return d;
}

static void save_old(struct dirty *d, off_t off, size_t len) {
    struct stat st; fstat(d->fd, &st);
    if (off >= st.st_size || len == 0) { // nothing old there: undo is the final truncate
        if (d->n == d->cap) { d->cap = d->cap ? d->cap * 2 : 16; d->recs = realloc(d->recs, d->cap * sizeof *d->recs); }
        d->recs[d->n++] = (struct rec){off, 0, NULL};
        pending_writes++;
        return;
    }
    size_t have = (size_t)((off + (off_t)len <= st.st_size) ? (off_t)len : st.st_size - off);
    char *old = malloc(have);
    ssize_t r = pread(d->fd, old, have, off);
    if (r < 0) r = 0;
    if (d->n == d->cap) { d->cap = d->cap ? d->cap * 2 : 16; d->recs = realloc(d->recs, d->cap * sizeof *d->recs); }
    d->recs[d->n++] = (struct rec){off, (size_t)r, old};
    pending_bytes += (size_t)r; pending_writes++;
}

static void drop_dirty(ino_t ino) {
    for (struct dirty **pp = &dirties; *pp; pp = &(*pp)->next) {
        if ((*pp)->ino == ino) {
            struct dirty *d = *pp; *pp = d->next;
            for (size_t i = 0; i < d->n; i++) { pending_bytes -= d->recs[i].len; free(d->recs[i].old); }
            pending_writes -= d->n;
            close(d->fd); free(d->recs); free(d);
            return;
        }
    }
}

// ---------- name undo ----------
enum kind { K_CREATE, K_MKDIR, K_UNLINK, K_RMDIR, K_RENAME };
struct nop {
    enum kind k; char a[PATH_MAX], b[PATH_MAX], stash[PATH_MAX];  // backing paths; stash empty if none
    char pa[PATH_MAX], pb[PATH_MAX];  // parent directories that must be fsynced ("" when done)
    struct nop *prev;                 // newest first
};
static struct nop *nops = NULL;
static size_t pending_names = 0;

static void parent_of(const char *p, char *out) {
    snprintf(out, PATH_MAX, "%s", p);
    char *s = strrchr(out, '/'); if (s && s != out) *s = 0; else snprintf(out, PATH_MAX, "/");
}
static void add_nop(enum kind k, const char *a, const char *b, const char *stash) {
    struct nop *n = calloc(1, sizeof *n);
    n->k = k; snprintf(n->a, PATH_MAX, "%s", a);
    if (b) snprintf(n->b, PATH_MAX, "%s", b);
    if (stash) snprintf(n->stash, PATH_MAX, "%s", stash);
    parent_of(a, n->pa);
    if (b) parent_of(b, n->pb);
    if (b && strcmp(n->pa, n->pb) == 0) n->pb[0] = 0;
    n->prev = nops; nops = n; pending_names++;
}
static int stash_path(char *out) {
    char dir[PATH_MAX]; snprintf(dir, PATH_MAX, "%s/%s", ROOT, STASH);
    mkdir(dir, 0700);
    snprintf(out, PATH_MAX, "%s/%lu", dir, ++stash_seq);
    return 0;
}

// ---------- the cut ----------
static unsigned long long rng = 88172645463325252ull;
static int coin(void) { rng ^= rng << 13; rng ^= rng >> 7; rng ^= rng << 17; return rng & 1; }

static void cut(int random, int keep_names) {
    size_t names = 0, writes = 0, kept = 0;
    for (struct nop *n = nops; n && !keep_names; n = n->prev) {  // newest first
        if (!n->pa[0] && !n->pb[0]) continue;      // durable
        names++;
        switch (n->k) {
        case K_CREATE: unlink(n->a); break;
        case K_MKDIR: rmdir(n->a); break;
        case K_UNLINK: case K_RMDIR: rename(n->stash, n->a); break;
        case K_RENAME: rename(n->b, n->a); if (n->stash[0]) rename(n->stash, n->b); break;
        }
    }
    for (struct dirty *d = dirties; d; d = d->next) {
        if (random) {
            // keep a random subset of writes: undo the others, newest first; size stays as now
            for (size_t i = d->n; i-- > 0;) {
                if (coin()) { kept++; continue; }
                if (d->recs[i].len && pwrite(d->fd, d->recs[i].old, d->recs[i].len, d->recs[i].off) < 0) perror("powercut: undo");
                writes++;
            }
            // a record that only grew the file and was "lost" leaves zeros: like a torn append
        } else {
            for (size_t i = d->n; i-- > 0;) {
                if (d->recs[i].len && pwrite(d->fd, d->recs[i].old, d->recs[i].len, d->recs[i].off) < 0) perror("powercut: undo");
                writes++;
            }
            if (ftruncate(d->fd, d->orig_size) != 0) perror("powercut: ftruncate");
        }
        fsync(d->fd);
    }
    fprintf(stderr, "powercut: CUT (%s%s): undid %zu name operations and %zu writes; kept %zu writes\n",
            random ? "random writes" : "all writes", keep_names ? ", names kept" : ", names undone", names, writes, kept);
    dead = 1;
}

// ---------- FUSE operations ----------
#define DEAD() do { if (dead) return -EIO; } while (0)

static void *pc_init(struct fuse_conn_info *conn, struct fuse_config *cfg) {
    (void)conn; cfg->use_ino = 1; cfg->attr_timeout = 0; cfg->entry_timeout = 0; cfg->negative_timeout = 0;
    cfg->direct_io = 1;  // no page cache in the mount: every write reaches us, in order
    return NULL;
}
static int pc_getattr(const char *path, struct stat *st, struct fuse_file_info *fi) {
    (void)fi;
    if (strcmp(path, CTL) == 0) { memset(st, 0, sizeof *st); st->st_mode = S_IFREG | 0600; st->st_size = 4096; return 0; }
    DEAD();
    char p[PATH_MAX]; full(p, path);
    return lstat(p, st) == 0 ? 0 : -errno;
}
static int pc_readdir(const char *path, void *buf, fuse_fill_dir_t fill, off_t off, struct fuse_file_info *fi, enum fuse_readdir_flags fl) {
    (void)off; (void)fi; (void)fl; DEAD();
    char p[PATH_MAX]; full(p, path);
    DIR *d = opendir(p); if (!d) return -errno;
    struct dirent *e;
    while ((e = readdir(d))) {
        if (strcmp(path, "/") == 0 && strcmp(e->d_name, STASH) == 0) continue;
        fill(buf, e->d_name, NULL, 0, 0);
    }
    closedir(d); return 0;
}
static int pc_open(const char *path, struct fuse_file_info *fi) {
    if (strcmp(path, CTL) == 0) { fi->fh = (uint64_t)-1; fi->direct_io = 1; return 0; }
    DEAD();
    char p[PATH_MAX]; full(p, path);
    int fl = fi->flags & ~O_CREAT;
    if (fl & O_TRUNC) {  // truncation through open: save the old contents first
        int t = open(p, O_RDWR);
        if (t >= 0) {
            struct dirty *d = dirty_for(t);
            struct stat st;
            if (d && fstat(t, &st) == 0) save_old(d, 0, (size_t)st.st_size);
            close(t);
        }
    }
    int fd = open(p, fl);
    if (fd < 0) return -errno;
    fi->fh = (uint64_t)fd; return 0;
}
static int pc_create(const char *path, mode_t mode, struct fuse_file_info *fi) {
    if (strcmp(path, CTL) == 0) { fi->fh = (uint64_t)-1; fi->direct_io = 1; return 0; }
    DEAD();
    char p[PATH_MAX]; full(p, path);
    int existed = access(p, F_OK) == 0;
    int fd = open(p, fi->flags | O_CREAT, mode);
    if (fd < 0) return -errno;
    if (!existed) add_nop(K_CREATE, p, NULL, NULL);
    fi->fh = (uint64_t)fd; return 0;
}
static int pc_read(const char *path, char *buf, size_t n, off_t off, struct fuse_file_info *fi) {
    if (fi->fh == (uint64_t)-1) {
        char s[512];
        int len = snprintf(s, sizeof s, "pending: %zu name operations, %zu writes (%zu bytes) in %s\n",
                           pending_names, pending_writes, pending_bytes, dead ? "a cut filesystem" : "a live filesystem");
        (void)path; if (off >= len) return 0;
        size_t c = (size_t)(len - off) < n ? (size_t)(len - off) : n; memcpy(buf, s + off, c); return (int)c;
    }
    DEAD();
    ssize_t r = pread((int)fi->fh, buf, n, off); return r < 0 ? -errno : (int)r;
}
static int pc_write(const char *path, const char *buf, size_t n, off_t off, struct fuse_file_info *fi) {
    (void)path;
    if (fi->fh == (uint64_t)-1) {
        if (dead) return -EIO;
        if (n >= 10 && strncmp(buf, "cut-random", 10) == 0) cut(1, 0);
        else if (n >= 8 && strncmp(buf, "cut-data", 8) == 0) cut(0, 1);
        else if (n >= 3 && strncmp(buf, "cut", 3) == 0) cut(0, 0);
        else return -EINVAL;
        return (int)n;
    }
    DEAD();
    struct dirty *d = dirty_for((int)fi->fh); if (!d) return -EIO;
    save_old(d, off, n);
    ssize_t r = pwrite((int)fi->fh, buf, n, off); return r < 0 ? -errno : (int)r;
}
static int resize(int fd, off_t size) {
    struct dirty *d = dirty_for(fd); if (!d) return -EIO;
    struct stat st; fstat(fd, &st);
    if (size < st.st_size) save_old(d, size, (size_t)(st.st_size - size));
    else save_old(d, st.st_size, 0);
    return ftruncate(fd, size) == 0 ? 0 : -errno;
}
static int pc_truncate(const char *path, off_t size, struct fuse_file_info *fi) {
    if (strcmp(path, CTL) == 0) return 0;
    DEAD();
    if (fi && fi->fh != (uint64_t)-1) return resize((int)fi->fh, size);
    char p[PATH_MAX]; full(p, path);
    int fd = open(p, O_RDWR); if (fd < 0) return -errno;
    int r = resize(fd, size); close(fd); return r;
}
static int pc_fallocate(const char *path, int mode, off_t off, off_t len, struct fuse_file_info *fi) {
    (void)path; DEAD();
    if (mode != 0) return -EOPNOTSUPP;
    struct stat st; fstat((int)fi->fh, &st);
    if (off + len > st.st_size) { struct dirty *d = dirty_for((int)fi->fh); if (d) save_old(d, st.st_size, 0); }
    return posix_fallocate((int)fi->fh, off, len) == 0 ? 0 : -EIO;
}
static int pc_fsync(const char *path, int datasync, struct fuse_file_info *fi) {
    (void)path; (void)datasync; DEAD();
    if (fi->fh == (uint64_t)-1) return 0;
    if (fsync((int)fi->fh) != 0) return -errno;
    struct stat st; if (fstat((int)fi->fh, &st) == 0) drop_dirty(st.st_ino);
    return 0;
}
static int pc_release(const char *path, struct fuse_file_info *fi) {
    (void)path; if (fi->fh != (uint64_t)-1) close((int)fi->fh); return 0;
}
static int pc_flush(const char *path, struct fuse_file_info *fi) { (void)path; return (dead && fi->fh != (uint64_t)-1) ? -EIO : 0; }
static int pc_opendir(const char *path, struct fuse_file_info *fi) { (void)path; (void)fi; DEAD(); return 0; }
static int pc_fsyncdir(const char *path, int datasync, struct fuse_file_info *fi) {
    (void)datasync; (void)fi; DEAD();
    char p[PATH_MAX]; full(p, path);
    size_t len = strlen(p); if (len > 1 && p[len - 1] == '/') p[len - 1] = 0;
    for (struct nop *n = nops; n; n = n->prev) {
        int was = n->pa[0] || n->pb[0];
        if (strcmp(n->pa, p) == 0) n->pa[0] = 0;
        if (strcmp(n->pb, p) == 0) n->pb[0] = 0;
        if (was && !n->pa[0] && !n->pb[0]) pending_names--;
    }
    int fd = open(p, O_RDONLY | O_DIRECTORY); if (fd >= 0) { fsync(fd); close(fd); }
    return 0;
}
static int pc_mkdir(const char *path, mode_t mode) {
    DEAD(); char p[PATH_MAX]; full(p, path);
    if (mkdir(p, mode) != 0) return -errno;
    add_nop(K_MKDIR, p, NULL, NULL); return 0;
}
static int pc_unlink(const char *path) {
    DEAD(); char p[PATH_MAX], s[PATH_MAX]; full(p, path); stash_path(s);
    if (rename(p, s) != 0) return -errno;
    add_nop(K_UNLINK, p, NULL, s); return 0;
}
static int pc_rmdir(const char *path) {
    DEAD(); char p[PATH_MAX], s[PATH_MAX]; full(p, path);
    DIR *d = opendir(p); if (!d) return -errno;
    struct dirent *e; int n = 0; while ((e = readdir(d))) if (strcmp(e->d_name, ".") && strcmp(e->d_name, "..")) n++;
    closedir(d); if (n) return -ENOTEMPTY;
    stash_path(s); if (rename(p, s) != 0) return -errno;
    add_nop(K_RMDIR, p, NULL, s); return 0;
}
static int pc_rename(const char *from, const char *to, unsigned int flags) {
    DEAD(); if (flags) return -EINVAL;
    char a[PATH_MAX], b[PATH_MAX], s[PATH_MAX]; full(a, from); full(b, to);
    int replaced = access(b, F_OK) == 0;
    if (replaced) { stash_path(s); if (rename(b, s) != 0) return -errno; }
    if (rename(a, b) != 0) { int e = errno; if (replaced) rename(s, b); return -e; }
    add_nop(K_RENAME, a, b, replaced ? s : NULL); return 0;
}
static int pc_utimens(const char *path, const struct timespec tv[2], struct fuse_file_info *fi) {
    (void)fi; if (strcmp(path, CTL) == 0) return 0;
    DEAD(); char p[PATH_MAX]; full(p, path);
    return utimensat(AT_FDCWD, p, tv, AT_SYMLINK_NOFOLLOW) == 0 ? 0 : -errno;
}
static int pc_chmod(const char *path, mode_t m, struct fuse_file_info *fi) {
    (void)fi; DEAD(); char p[PATH_MAX]; full(p, path); return chmod(p, m) == 0 ? 0 : -errno;
}
static int pc_statfs(const char *path, struct statvfs *st) {
    (void)path; return statvfs(ROOT, st) == 0 ? 0 : -errno;
}
static int pc_access(const char *path, int mask) {
    if (strcmp(path, CTL) == 0) return 0;
    DEAD(); char p[PATH_MAX]; full(p, path); return access(p, mask) == 0 ? 0 : -errno;
}

static const struct fuse_operations ops = {
    .init = pc_init, .getattr = pc_getattr, .readdir = pc_readdir, .open = pc_open, .create = pc_create,
    .read = pc_read, .write = pc_write, .truncate = pc_truncate, .fallocate = pc_fallocate,
    .fsync = pc_fsync, .release = pc_release, .flush = pc_flush, .opendir = pc_opendir,
    .fsyncdir = pc_fsyncdir, .mkdir = pc_mkdir, .unlink = pc_unlink, .rmdir = pc_rmdir,
    .rename = pc_rename, .utimens = pc_utimens, .chmod = pc_chmod, .statfs = pc_statfs, .access = pc_access,
};

int main(int argc, char **argv) {
    if (argc < 3) { fprintf(stderr, "usage: %s <backing-dir> <mountpoint> [fuse options]\n", argv[0]); return 2; }
    if (!realpath(argv[1], ROOT)) { perror("backing dir"); return 2; }
    rng ^= (unsigned long long)time(NULL) * 2654435761u ^ (unsigned long long)getpid();
    char *fargv[argc]; fargv[0] = argv[0];
    for (int i = 2; i < argc; i++) fargv[i - 1] = argv[i];
    return fuse_main(argc - 1, fargv, &ops, NULL);
}
