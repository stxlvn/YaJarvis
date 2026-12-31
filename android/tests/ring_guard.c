/* Host-only test. No physical I2C bus, no access to /dev. Run in an empty temporary directory. */
#define RING_BUS "mock-bus"
#define RING_OWNER "ring-owner"
#include "../../station/ring_guard.c"
#include <assert.h>
#include <stdio.h>
#include <sys/wait.h>

int main(void) {
    int bus = open(RING_BUS, O_RDWR | O_CREAT | O_EXCL, 0600);
    int owner = open(RING_OWNER, O_RDWR | O_CREAT | O_EXCL, 0600);
    assert(bus >= 0 && owner >= 0);
    unsigned char reg[] = {0x25, 1};
    struct i2c_msg frames[] = {{.addr=0x3c, .len=2, .buf=reg}, {.addr=0x3f, .len=2, .buf=reg}};
    struct i2c_rdwr_ioctl_data tx = {.msgs=frames, .nmsgs=2};
    assert(ioctl(bus, I2C_RDWR, &tx) < 0);
    assert(flock(owner, LOCK_EX) == 0);
    assert(ioctl(bus, I2C_RDWR, &tx) == 2);
    assert(ioctl(owner, I2C_RDWR, &tx) < 0);
    frames[1].addr = 0x45;
    assert(ioctl(bus, I2C_RDWR, &tx) < 0);
    frames[1].addr = 0x3f;
    frames[1].flags = I2C_M_RD;
    assert(ioctl(bus, I2C_RDWR, &tx) < 0);
    frames[1].flags = 0;
    assert(write(bus, reg, sizeof reg) == 2);
    assert(lseek(bus, 0, SEEK_CUR) == 2);
    selected[bus] = 1;
    assert(write(bus, reg, sizeof reg) == 2);
    assert(lseek(bus, 0, SEEK_CUR) == 2);
    assert(close(owner) == 0);
    assert(ioctl(bus, I2C_RDWR, &tx) < 0);
    assert(write(bus, reg, sizeof reg) == 2);
    assert(lseek(bus, 0, SEEK_CUR) == 4);
    int pid = fork();
    assert(pid >= 0);
    if (!pid) {
        int f = open(RING_OWNER, O_RDWR);
        assert(flock(f, LOCK_EX) == 0);
        assert(jarvis_owns());
        _exit(0);
    }
    int status;
    assert(waitpid(pid, &status, 0) == pid && status == 0);
    assert(!jarvis_owns());
    assert(close(bus) == 0 && !selected[bus]);
    unlink(RING_BUS);
    unlink(RING_OWNER);
    puts("ring_guard: ring writes, other addresses, unrelated fds, read, handoff and crash recovery OK");
    return 0;
}
