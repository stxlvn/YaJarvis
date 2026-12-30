/* Run against local sockets only. No root and no network DNS server needed. */
#undef NDEBUG
#define main dns_stub_main
#include "../dns_stub.c"
#undef main
#include <assert.h>

static void replace_file(const char *text) {
    FILE *f = fopen("next", "w");
    assert(f && fputs(text, f) >= 0);
    assert(fclose(f) == 0 && rename("next", "upstream") == 0);
}

static int udp_server(up_t *up) {
    int fd = socket(AF_INET, SOCK_DGRAM, 0);
    assert(fd >= 0);
    struct sockaddr_in local = { .sin_family = AF_INET, .sin_addr.s_addr = htonl(INADDR_LOOPBACK) };
    assert(!bind(fd, (struct sockaddr *)&local, sizeof local));
    up->len = sizeof local;
    assert(!getsockname(fd, (struct sockaddr *)&up->addr, &up->len));
    return fd;
}

int main(void) {
    char dir[] = "/tmp/yj-dns-XXXXXX";
    assert(mkdtemp(dir) && !chdir(dir));
    ups_t fallback = {0}, expected = {0};
    assert(add_up(&fallback, "192.0.2.1"));
    assert(refresh_ups("upstream", &fallback) && g_ups.n == 1);
    assert(!refresh_ups("upstream", &fallback));
    replace_file("# custom\n127.0.0.1\n::1\n::ffff:127.0.0.1\n0.0.0.0\n::\n2001:db8::1\n192.0.2.2\n192.0.2.2\n");
    assert(refresh_ups("upstream", &fallback));
    assert(add_up(&expected, "2001:db8::1") && add_up(&expected, "192.0.2.2"));
    assert(!memcmp(&expected, &g_ups, sizeof expected));
    replace_file("# network\n192.0.2.3\n");
    assert(refresh_ups("upstream", &fallback) && g_ups.n == 1);
    replace_file("# network\n192.0.2.4\n");
    assert(refresh_ups("upstream", &fallback) && g_ups.n == 1);
    assert(!unlink("upstream"));
    assert(refresh_ups("upstream", &fallback) && !memcmp(&fallback, &g_ups, sizeof fallback));

    /* Exercise the actual retry path with two local datagram sockets. */
    g_ups.n = 2;
    int servers[] = {udp_server(&g_ups.v[0]), udp_server(&g_ups.v[1])};
    slot_t *s = &g_slots[0];
    s->fd = -1;
    s->query[0] = 0x59;
    s->query_len = 12;
    for (int i = 0; i < 2; i++) {
        assert(ask_next(s, 1000));
        assert(s->deadline_ms == 1000 + (i == 0 ? STEP_MS : TIMEOUT_MS));
        struct pollfd fd = { .fd = servers[i], .events = POLLIN };
        assert(poll(&fd, 1, 1000) == 1);
        uint8_t msg[12];
        assert(recv(fd.fd, msg, sizeof msg, 0) == 12 && !memcmp(msg, s->query, 12));
        close(fd.fd);
    }
    assert(!ask_next(s, 1000));
    close_slot(0);
    assert(chdir("/") == 0 && rmdir(dir) == 0);
    puts("dns-stub: live reload, IPv6, loop prevention, fallback and UDP retries passed");
    return 0;
}
