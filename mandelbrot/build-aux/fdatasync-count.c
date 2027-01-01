/* LD_PRELOAD shim for media-sync-probe.sh: appends one byte to $FDATASYNC_LOG
 * for each fdatasync() or fsync() call. */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <fcntl.h>
#include <stdlib.h>
#include <unistd.h>

static void count(void) {
	const char *path = getenv("FDATASYNC_LOG");
	int log = path ? open(path, O_WRONLY | O_APPEND | O_CREAT | O_CLOEXEC, 0600) : -1;

	if (log >= 0) {
		if (write(log, ".", 1) != 1)
			abort();
		close(log);
	}
}

int fdatasync(int fd) {
	count();
	return ((int (*)(int))dlsym(RTLD_NEXT, "fdatasync"))(fd);
}

int fsync(int fd) {
	count();
	return ((int (*)(int))dlsym(RTLD_NEXT, "fsync"))(fd);
}
