// Станция 1. Пока Джарвис рисует кольцо, отбрасываем только запись
// в два драйвера IS31FL3236A. Остальные устройства на шине и чтение
// регистров должны продолжать работать.
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/i2c.h>
#include <linux/i2c-dev.h>
#include <stdarg.h>
#include <stdbool.h>
#include <stdint.h>
#include <sys/file.h>
#include <sys/ioctl.h>
#include <sys/stat.h>
#include <unistd.h>

#ifndef RING_OWNER
#define RING_OWNER "/dev/jarvisd/ring-owner.jv"
#define RING_BUS "/dev/i2c-0"
#endif

static bool ring_address(unsigned int addr) { return addr == 0x3f || addr == 0x3c; }

static bool ring_bus(int fd) {
    struct stat dev, bus;
    return fstat(fd, &dev) == 0 && stat(RING_BUS, &bus) == 0
        && dev.st_dev == bus.st_dev && dev.st_ino == bus.st_ino;
}

// Не полагаемся на наличие файла. При аварийном выходе ядро ОС
// освобождает блокировку, и Алиса сразу может рисовать снова.
static bool jarvis_owns(void) {
    int fd = open(RING_OWNER, O_RDONLY | O_CLOEXEC | O_NOFOLLOW);
    if (fd < 0) return false;
    bool held = flock(fd, LOCK_SH | LOCK_NB) < 0 && errno == EWOULDBLOCK;
    close(fd);
    return held;
}

static bool ring_writes(const struct i2c_rdwr_ioctl_data *tx) {
    if (!tx || !tx->msgs || !tx->nmsgs || tx->nmsgs > 42) return false;
    for (uint32_t i = 0; i < tx->nmsgs; ++i) {
        const struct i2c_msg *msg = &tx->msgs[i];
        if ((msg->flags & (I2C_M_RD | I2C_M_TEN)) || !ring_address(msg->addr)) return false;
    }
    return true;
}

// Вариант write после I2C_SLAVE. На незнакомом дескрипторе ничего не меняем.
static unsigned char selected[1024];
static bool tracked(int fd) { return (unsigned)fd < sizeof(selected); }

#ifdef __ANDROID__
typedef int request_t;
#else
typedef unsigned long request_t;
#endif
int ioctl(int fd, request_t req, ...) {
    va_list ap;
    va_start(ap, req);
    unsigned long arg = va_arg(ap, unsigned long);
    va_end(ap);
    int (*real)(int, request_t, ...) = (void *)dlsym(RTLD_NEXT, "ioctl");
    if (req == I2C_RDWR && ring_bus(fd) && jarvis_owns()) {
        const struct i2c_rdwr_ioctl_data *tx = (void *)arg;
        if (ring_writes(tx)) return (int)tx->nmsgs;
    }
    int result = real(fd, req, arg);
    if ((req == I2C_SLAVE || req == I2C_SLAVE_FORCE) && result == 0 && tracked(fd)) {
        __atomic_store_n(&selected[fd], ring_address(arg) && ring_bus(fd), __ATOMIC_RELAXED);
    }
    return result;
}

ssize_t write(int fd, const void *buf, size_t n) {
    if (tracked(fd) && __atomic_load_n(&selected[fd], __ATOMIC_RELAXED)
            && ring_bus(fd) && jarvis_owns()) return (ssize_t)n;
    ssize_t (*real)(int, const void *, size_t) = (void *)dlsym(RTLD_NEXT, "write");
    return real(fd, buf, n);
}

int close(int fd) {
    if (tracked(fd)) __atomic_store_n(&selected[fd], 0, __ATOMIC_RELAXED);
    int (*real)(int) = (void *)dlsym(RTLD_NEXT, "close");
    return real(fd);
}
