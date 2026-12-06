/* glibc-only allocation interposer for the standalone callback test. */
#include <stdbool.h>
#include <dlfcn.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <unistd.h>

extern void *__libc_malloc(size_t);
extern void *__libc_calloc(size_t, size_t);
extern void *__libc_realloc(void *, size_t);
extern void *__libc_memalign(size_t, size_t);
extern void __libc_free(void *);

static _Thread_local bool auditing;

static void check(void)
{
    if (auditing) {
        static const char error[] = "heap operation during callback audit\n";
        syscall(SYS_write, STDERR_FILENO, error, sizeof(error) - 1);
        _exit(1);
    }
}

void *malloc(size_t size) { check(); return __libc_malloc(size); }
void *calloc(size_t count, size_t size) { check(); return __libc_calloc(count, size); }
void *realloc(void *ptr, size_t size) { check(); return __libc_realloc(ptr, size); }
void free(void *ptr) { check(); __libc_free(ptr); }
void *aligned_alloc(size_t alignment, size_t size) { check(); return __libc_memalign(alignment, size); }

int posix_memalign(void **ptr, size_t alignment, size_t size)
{
    int (*next)(void **, size_t, size_t);
    check();
    /* Resolve the real function to preserve POSIX error and alignment behavior. */
    next = dlsym(RTLD_NEXT, "posix_memalign");
    return next(ptr, alignment, size);
}

ssize_t write(int fd, const void *buf, size_t count)
{
    static const char begin[] = "aquatunnel: begin callback audit\n";
    static const char end[] = "aquatunnel: end callback audit\n";
    static const char passed[] = "callback allocation audit passed\n";

    if (fd == STDERR_FILENO && count == sizeof(begin) - 1 && memcmp(buf, begin, count) == 0)
        auditing = true;
    if (fd == STDERR_FILENO && count == sizeof(end) - 1 && memcmp(buf, end, count) == 0 && auditing) {
        auditing = false;
        syscall(SYS_write, fd, passed, sizeof(passed) - 1);
    }
    return syscall(SYS_write, fd, buf, count);
}
