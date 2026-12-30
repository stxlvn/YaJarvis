/*
 * Minimal local DNS forwarder (127.0.0.1:53 -> upstream:53)
 * for musl static binaries on Android when /etc/resolv.conf is absent.
 *
 * Usage: dns-stub [-f file] <upstream_ip> [fallback_ip]
 *
 * The core writes the servers chosen in the panel (or given by the network) to the file,
 * <directory of dns-stub>/data/dns/upstream by default. It is checked every second, so a change
 * needs no restart. The command line servers are used while the file is missing or has no address.
 */
#define _GNU_SOURCE
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <netinet/in.h>
#include <poll.h>
#include <pthread.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/time.h>
#include <time.h>
#include <unistd.h>

#define MAX_SLOTS 64
#define TIMEOUT_MS 3000
#define STEP_MS 1500
#define FILE_CHECK_MS 1000
#define MAX_UP 4
#define DNS_MAX_UDP 4096

typedef struct {
    struct sockaddr_storage addr;
    socklen_t len;
} up_t;

typedef struct {
    up_t v[MAX_UP];
    int n;
} ups_t;

typedef struct {
    int fd;
    int family;
    int next; /* index of the upstream to ask after this one */
    struct sockaddr_in client;
    socklen_t client_len;
    int64_t deadline_ms;
    uint16_t id;
    uint8_t query[DNS_MAX_UDP];
    size_t query_len;
} slot_t;

typedef struct {
    int cfd;
    ups_t ups;
} tcp_arg_t;

static volatile sig_atomic_t g_stop = 0;
static slot_t g_slots[MAX_SLOTS];
static ups_t g_ups;

static void on_sig(int s) { (void)s; g_stop = 1; }

static int64_t now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (int64_t)ts.tv_sec * 1000 + ts.tv_nsec / 1000000;
}

static void close_slot(int i) {
    if (g_slots[i].fd >= 0) {
        close(g_slots[i].fd);
        g_slots[i].fd = -1;
    }
}

/* Loopback is refused: a query sent to ourselves would circle forever. */
static int parse_ip(const char *text, up_t *u) {
    memset(u, 0, sizeof *u);
    struct sockaddr_in *v4 = (struct sockaddr_in *)&u->addr;
    if (inet_pton(AF_INET, text, &v4->sin_addr) == 1) {
        uint32_t ip = ntohl(v4->sin_addr.s_addr);
        if (ip == 0 || ip >> 24 == 127) return 0;
        v4->sin_family = AF_INET;
        v4->sin_port = htons(53);
        u->len = sizeof *v4;
        return 1;
    }
    struct sockaddr_in6 *v6 = (struct sockaddr_in6 *)&u->addr;
    if (inet_pton(AF_INET6, text, &v6->sin6_addr) == 1) {
        if (IN6_IS_ADDR_LOOPBACK(&v6->sin6_addr) || IN6_IS_ADDR_UNSPECIFIED(&v6->sin6_addr) ||
            IN6_IS_ADDR_V4MAPPED(&v6->sin6_addr)) return 0;
        v6->sin6_family = AF_INET6;
        v6->sin6_port = htons(53);
        u->len = sizeof *v6;
        return 1;
    }
    return 0;
}

static int add_up(ups_t *list, const char *text) {
    up_t u;
    if (list->n >= MAX_UP || !parse_ip(text, &u)) return 0;
    for (int i = 0; i < list->n; i++)
        if (memcmp(&list->v[i].addr, &u.addr, sizeof u.addr) == 0) return 1;
    list->v[list->n++] = u;
    return 1;
}

static void read_ups(const char *path, ups_t *list) {
    char line[256];
    FILE *f = fopen(path, "re");
    if (!f) return;
    while (fgets(line, sizeof line, f)) {
        if (line[0] == '#') continue;
        char *save = NULL;
        for (char *t = strtok_r(line, " ,\t\r\n", &save); t; t = strtok_r(NULL, " ,\t\r\n", &save))
            add_up(list, t);
    }
    fclose(f);
}

static void say_ups(const char *what) {
    char ip[INET6_ADDRSTRLEN];
    fprintf(stderr, "dns-stub: %s", what);
    for (int i = 0; i < g_ups.n; i++) {
        const struct sockaddr *a = (const struct sockaddr *)&g_ups.v[i].addr;
        const void *raw = a->sa_family == AF_INET ? (const void *)&((const struct sockaddr_in *)a)->sin_addr
                                                  : (const void *)&((const struct sockaddr_in6 *)a)->sin6_addr;
        fprintf(stderr, "%s%s", i ? " / " : " ", inet_ntop(a->sa_family, raw, ip, sizeof ip) ? ip : "?");
    }
    fputc('\n', stderr);
    fflush(stderr);
}

/* Takes the servers from the file when it has changed. Returns 1 if the list is different now. */
static int refresh_ups(const char *path, const ups_t *given) {
    static struct stat seen;
    static int known = -1;
    struct stat st;
    int have = stat(path, &st) == 0;
    if (have == known && (!have || (st.st_ino == seen.st_ino && st.st_size == seen.st_size &&
                                    st.st_mtim.tv_sec == seen.st_mtim.tv_sec &&
                                    st.st_mtim.tv_nsec == seen.st_mtim.tv_nsec))) return 0;
    known = have;
    if (have) seen = st;
    ups_t next;
    memset(&next, 0, sizeof next);
    if (have) read_ups(path, &next);
    if (next.n == 0) next = *given;
    if (memcmp(&next, &g_ups, sizeof next) == 0) return 0;
    g_ups = next;
    return 1;
}

/* Sends the query to the next upstream that accepts it. Returns 0 when none is left. */
static int ask_next(slot_t *s, int64_t now) {
    while (s->next < g_ups.n) {
        const up_t *u = &g_ups.v[s->next++];
        if (s->fd < 0 || s->family != u->addr.ss_family) {
            int fd = socket(u->addr.ss_family, SOCK_DGRAM | SOCK_NONBLOCK | SOCK_CLOEXEC, 0);
            if (fd < 0) continue;
            if (s->fd >= 0) close(s->fd);
            s->fd = fd;
            s->family = u->addr.ss_family;
        }
        /* Only accept datagrams from the selected resolver. */
        if (connect(s->fd, (const struct sockaddr *)&u->addr, u->len) == 0 &&
            send(s->fd, s->query, s->query_len, MSG_DONTWAIT) == (ssize_t)s->query_len) {
            s->deadline_ms = now + (s->next < g_ups.n ? STEP_MS : TIMEOUT_MS);
            return 1;
        }
    }
    return 0;
}

static ssize_t read_exact(int fd, uint8_t *buf, size_t n) {
    size_t off = 0;
    while (off < n) {
        ssize_t r = recv(fd, buf + off, n - off, 0);
        if (r > 0) off += (size_t)r;
        else if (r == 0) return 0;
        else if (errno != EINTR) return -1;
    }
    return (ssize_t)off;
}

static int write_exact(int fd, const uint8_t *buf, size_t n) {
    size_t off = 0;
    while (off < n) {
        ssize_t w = send(fd, buf + off, n - off, MSG_NOSIGNAL);
        if (w > 0) off += (size_t)w;
        else if (w < 0 && errno == EINTR) continue;
        else return -1;
    }
    return 0;
}

static void *tcp_worker(void *p) {
    tcp_arg_t *arg = (tcp_arg_t *)p;
    int cfd = arg->cfd;
    ups_t ups = arg->ups;
    free(arg);

    struct timeval tv = { .tv_sec = 4, .tv_usec = 0 };
    setsockopt(cfd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv);
    setsockopt(cfd, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof tv);

    uint8_t lenbuf[2];
    if (read_exact(cfd, lenbuf, 2) != 2) { close(cfd); return NULL; }
    size_t qlen = ((size_t)lenbuf[0] << 8) | lenbuf[1];
    if (qlen == 0 || qlen > 65535) { close(cfd); return NULL; }
    uint8_t *buf = malloc(qlen + 2);
    if (!buf) { close(cfd); return NULL; }
    buf[0] = lenbuf[0];
    buf[1] = lenbuf[1];
    if (read_exact(cfd, buf + 2, qlen) != (ssize_t)qlen) {
        free(buf); close(cfd); return NULL;
    }

    for (int u = 0; u < ups.n; u++) {
        int ufd = socket(ups.v[u].addr.ss_family, SOCK_STREAM | SOCK_CLOEXEC, 0);
        if (ufd < 0) continue;
        setsockopt(ufd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv);
        setsockopt(ufd, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof tv);
        if (connect(ufd, (struct sockaddr *)&ups.v[u].addr, ups.v[u].len) == 0 &&
            write_exact(ufd, buf, qlen + 2) == 0 &&
            read_exact(ufd, lenbuf, 2) == 2) {
            size_t rlen = ((size_t)lenbuf[0] << 8) | lenbuf[1];
            uint8_t *rbuf = rlen > 0 ? malloc(rlen + 2) : NULL;
            if (rbuf) {
                rbuf[0] = lenbuf[0];
                rbuf[1] = lenbuf[1];
                if (read_exact(ufd, rbuf + 2, rlen) == (ssize_t)rlen) {
                    write_exact(cfd, rbuf, rlen + 2);
                    free(rbuf);
                    close(ufd);
                    break;
                }
                free(rbuf);
            }
        }
        close(ufd);
    }

    free(buf);
    close(cfd);
    return NULL;
}

int main(int argc, char **argv) {
    char file[512] = "";
    int first = 1;
    if (argc > 2 && strcmp(argv[1], "-f") == 0) {
        snprintf(file, sizeof file, "%s", argv[2]);
        first = 3;
    } else {
        ssize_t n = readlink("/proc/self/exe", file, sizeof file - 1);
        file[n > 0 ? n : 0] = 0;
        char *slash = strrchr(file, '/');
        size_t dir = slash ? (size_t)(slash - file) : 0;
        snprintf(file + dir, sizeof file - dir, "/data/dns/upstream");
    }
    if (argc - first < 1 || argc - first > 2) {
        fprintf(stderr, "usage: %s [-f file] <upstream_ip> [fallback_ip]\n", argv[0]);
        return 2;
    }

    ups_t given;
    memset(&given, 0, sizeof given);
    if (!add_up(&given, argv[first])) {
        fprintf(stderr, "dns-stub: invalid upstream address: %s\n", argv[first]);
        return 2;
    }
    add_up(&given, argc - first == 2 ? argv[first + 1] : "1.1.1.1");
    refresh_ups(file, &given);

    signal(SIGINT, on_sig);
    signal(SIGTERM, on_sig);
    signal(SIGPIPE, SIG_IGN);

    for (int i = 0; i < MAX_SLOTS; i++) g_slots[i].fd = -1;

    struct sockaddr_in bind_addr;
    memset(&bind_addr, 0, sizeof bind_addr);
    bind_addr.sin_family = AF_INET;
    bind_addr.sin_port = htons(53);
    bind_addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);

    int udp_fd = socket(AF_INET, SOCK_DGRAM | SOCK_NONBLOCK | SOCK_CLOEXEC, 0);
    int tcp_fd = socket(AF_INET, SOCK_STREAM | SOCK_NONBLOCK | SOCK_CLOEXEC, 0);
    int one = 1;
    if (udp_fd < 0 || tcp_fd < 0) {
        perror("socket");
        return 1;
    }
    setsockopt(udp_fd, SOL_SOCKET, SO_REUSEADDR, &one, sizeof one);
    setsockopt(tcp_fd, SOL_SOCKET, SO_REUSEADDR, &one, sizeof one);
    if (bind(udp_fd, (struct sockaddr *)&bind_addr, sizeof bind_addr) < 0) {
        perror("bind udp 127.0.0.1:53");
        return 1;
    }
    if (bind(tcp_fd, (struct sockaddr *)&bind_addr, sizeof bind_addr) < 0 || listen(tcp_fd, 16) < 0) {
        perror("bind/listen tcp 127.0.0.1:53");
        return 1;
    }

    say_ups("listening 127.0.0.1:53 ->");

    uint8_t pkt[DNS_MAX_UDP];
    struct pollfd pfds[2 + MAX_SLOTS];
    int slot_idx[MAX_SLOTS];
    int64_t checked = now_ms();

    while (!g_stop) {
        int64_t now = now_ms();
        if (now - checked >= FILE_CHECK_MS) {
            checked = now;
            if (refresh_ups(file, &given)) say_ups("upstream changed ->");
        }
        int nfds = 0;
        pfds[nfds++] = (struct pollfd){ .fd = udp_fd, .events = POLLIN, .revents = 0 };
        pfds[nfds++] = (struct pollfd){ .fd = tcp_fd, .events = POLLIN, .revents = 0 };

        int ns = 0;
        for (int i = 0; i < MAX_SLOTS; i++) {
            if (g_slots[i].fd < 0) continue;
            if (now >= g_slots[i].deadline_ms && !ask_next(&g_slots[i], now)) {
                close_slot(i);
                continue;
            }
            slot_idx[ns++] = i;
            pfds[nfds++] = (struct pollfd){ .fd = g_slots[i].fd, .events = POLLIN, .revents = 0 };
        }

        int rc = poll(pfds, (nfds_t)nfds, 250);
        if (rc < 0) {
            if (errno == EINTR) continue;
            break;
        }
        now = now_ms();

        if (pfds[0].revents & POLLIN) {
            for (;;) {
                struct sockaddr_in cli;
                socklen_t clen = sizeof cli;
                ssize_t n = recvfrom(udp_fd, pkt, sizeof pkt, MSG_DONTWAIT, (struct sockaddr *)&cli, &clen);
                if (n <= 0) break;
                if (n < 12) continue;

                int chosen = -1, oldest = 0;
                for (int i = 0; i < MAX_SLOTS; i++) {
                    if (g_slots[i].fd < 0) { chosen = i; break; }
                    if (g_slots[i].deadline_ms < g_slots[oldest].deadline_ms) oldest = i;
                }
                if (chosen < 0) { close_slot(oldest); chosen = oldest; }

                slot_t *s = &g_slots[chosen];
                s->client = cli;
                s->client_len = clen;
                s->id = (uint16_t)(((uint16_t)pkt[0] << 8) | pkt[1]);
                s->next = 0;
                memcpy(s->query, pkt, (size_t)n);
                s->query_len = (size_t)n;
                if (!ask_next(s, now)) close_slot(chosen);
            }
        }

        if (pfds[1].revents & POLLIN) {
            for (;;) {
                int cfd = accept4(tcp_fd, NULL, NULL, SOCK_CLOEXEC);
                if (cfd < 0) break;
                tcp_arg_t *arg = malloc(sizeof *arg);
                if (!arg) { close(cfd); continue; }
                arg->cfd = cfd;
                arg->ups = g_ups;
                pthread_t th;
                pthread_attr_t attr;
                pthread_attr_init(&attr);
                pthread_attr_setdetachstate(&attr, PTHREAD_CREATE_DETACHED);
                pthread_attr_setstacksize(&attr, 128 * 1024);
                if (pthread_create(&th, &attr, tcp_worker, arg) != 0) {
                    free(arg);
                    close(cfd);
                }
                pthread_attr_destroy(&attr);
            }
        }

        for (int k = 0; k < ns; k++) {
            const struct pollfd *ready = &pfds[2 + k];
            int i = slot_idx[k];
            if (ready->fd != g_slots[i].fd) continue;
            if (ready->revents & (POLLERR | POLLHUP | POLLNVAL)) {
                close_slot(i);
                if (!ask_next(&g_slots[i], now)) close_slot(i);
                continue;
            }
            if (!(ready->revents & POLLIN)) continue;
            ssize_t n = recv(g_slots[i].fd, pkt, sizeof pkt, MSG_DONTWAIT);
            if (n >= 12 && (pkt[2] & 0x80)) {
                uint16_t rid = (uint16_t)(((uint16_t)pkt[0] << 8) | pkt[1]);
                if (rid == g_slots[i].id) {
                    (void)sendto(udp_fd, pkt, (size_t)n, MSG_DONTWAIT,
                                 (struct sockaddr *)&g_slots[i].client, g_slots[i].client_len);
                    close_slot(i);
                }
            }
        }
    }

    for (int i = 0; i < MAX_SLOTS; i++) close_slot(i);
    close(udp_fd);
    close(tcp_fd);
    return 0;
}
