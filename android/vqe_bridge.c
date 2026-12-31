/*
 * vqe-bridge: Forward 16 kHz s16le mono VQE microphone PCM from Yandex Quasar
 * (yio_audio:9850 on 1.149+ or audiod:9876 on 20201111) to YaJarvis UnixDatagram socket.
 */

#define _POSIX_C_SOURCE 200809L

#include <arpa/inet.h>
#include <errno.h>
#include <netinet/in.h>
#include <signal.h>
#include <stdatomic.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>

#define DEFAULT_MIC_SOCK     "/data/local/tmp/jarvisd/mic.sock"
#define DEFAULT_YIO_PORT     9850
#define DEFAULT_AUDIOD_PORT  9876
#define CHUNK_BYTES          320 /* 10 ms at 16 kHz s16le mono */
#define MAX_PKT_BYTES        (128 * 1024)

static atomic_int g_stop = 0;
static volatile sig_atomic_t g_timeout = 0;

static void on_sig(int sig) {
    if (sig == SIGALRM) g_timeout = 1;
    atomic_store(&g_stop, 1);
}

static int pb_read_varint(const uint8_t *buf, size_t len, size_t *pos, uint64_t *out) {
    uint64_t val = 0;
    int shift = 0;
    while (*pos < len && shift <= 63) {
        uint8_t b = buf[(*pos)++];
        val |= (uint64_t)(b & 0x7f) << shift;
        if ((b & 0x80) == 0) {
            *out = val;
            return 0;
        }
        shift += 7;
    }
    return -1;
}

static int pb_skip_field(const uint8_t *buf, size_t len, size_t *pos, int wt) {
    uint64_t v = 0;
    switch (wt) {
        case 0: return pb_read_varint(buf, len, pos, &v);
        case 1: if (*pos + 8 > len) return -1; *pos += 8; return 0;
        case 2:
            if (pb_read_varint(buf, len, pos, &v) != 0 || v > len - *pos) return -1;
            *pos += (size_t)v;
            return 0;
        case 5: if (*pos + 4 > len) return -1; *pos += 4; return 0;
        default: return -1;
    }
}

static int is_vqe_name(const uint8_t *name, size_t nlen) {
    if (!name) return 0;
    return (nlen == 3 && memcmp(name, "vqe", 3) == 0) ||
           (nlen == 5 && memcmp(name, "vqe_0", 5) == 0);
}

static int name_eq(const uint8_t *name, size_t nlen, const char *lit) {
    size_t l = strlen(lit);
    return name && nlen == l && memcmp(name, lit, l) == 0;
}

#define NUM_BF_BEAMS 6

typedef struct {
    const uint8_t *vqe;
    size_t vqe_len;
    const uint8_t *raw;
    size_t raw_len;
    const uint8_t *bnr;
    size_t bnr_len;
    const uint8_t *sync_raw;
    size_t sync_len;
    const uint8_t *bf[NUM_BF_BEAMS];
    size_t bf_len[NUM_BF_BEAMS];
} yio_channels_t;

typedef struct {
    int active;
    float env[NUM_BF_BEAMS];
    uint8_t blend[8192];
} beam_tracker_t;

static float speech_band_energy(const uint8_t *pcm, size_t byte_len) {
    size_t n = byte_len / 2;
    if (n < 2) return 0.0f;
    int64_t acc = 0;
    int16_t prev = (int16_t)((uint16_t)pcm[0] | ((uint16_t)pcm[1] << 8));
    for (size_t i = 1; i < n; i++) {
        int16_t cur = (int16_t)((uint16_t)pcm[i * 2] | ((uint16_t)pcm[i * 2 + 1] << 8));
        int32_t d = (int32_t)cur - (int32_t)prev;
        acc += (d < 0) ? -d : d;
        prev = cur;
    }
    return (float)acc / (float)(n - 1);
}

static const uint8_t *select_directional_beam(beam_tracker_t *tr, const yio_channels_t *chs, size_t target_len) {
    int avail_mask = 0;
    int first_avail = -1;
    int best = -1;
    float best_env = -1.0f;

    for (int b = 0; b < NUM_BF_BEAMS; b++) {
        if (chs->bf[b] && chs->bf_len[b] == target_len) {
            avail_mask |= (1 << b);
            if (first_avail < 0) first_avail = b;
            float e = speech_band_energy(chs->bf[b], target_len);
            tr->env[b] = (tr->active < 0) ? e : (0.65f * tr->env[b] + 0.35f * e);
            if (tr->env[b] > best_env) {
                best_env = tr->env[b];
                best = b;
            }
        }
    }
    if (first_avail < 0) return NULL;

    int prev = tr->active;
    if (prev < 0 || !(avail_mask & (1 << prev))) {
        tr->active = (best >= 0) ? best : first_avail;
        return chs->bf[tr->active];
    }
    if (best >= 0 && best != prev && best_env > tr->env[prev] * 1.30f + 1.5f) {
        tr->active = best;
        if (target_len <= sizeof(tr->blend)) {
            const uint8_t *src_old = chs->bf[prev];
            const uint8_t *src_new = chs->bf[best];
            size_t samples = target_len / 2;
            size_t fade = (samples < 16) ? samples : 16;
            memcpy(tr->blend, src_new, target_len);
            for (size_t i = 0; i < fade; i++) {
                int16_t s0 = (int16_t)((uint16_t)src_old[i * 2] | ((uint16_t)src_old[i * 2 + 1] << 8));
                int16_t s1 = (int16_t)((uint16_t)src_new[i * 2] | ((uint16_t)src_new[i * 2 + 1] << 8));
                int32_t mixed = ((int32_t)s0 * (int32_t)(fade - i) + (int32_t)s1 * (int32_t)i) / (int32_t)fade;
                uint16_t u = (uint16_t)(int16_t)mixed;
                tr->blend[i * 2] = (uint8_t)(u & 0xff);
                tr->blend[i * 2 + 1] = (uint8_t)(u >> 8);
            }
            return tr->blend;
        }
    }
    return chs->bf[tr->active];
}

static void parse_io_audio_channels_all(const uint8_t *buf, size_t len, yio_channels_t *out) {
    memset(out, 0, sizeof(*out));
    size_t pos = 0;
    while (pos < len) {
        uint64_t tag = 0;
        if (pb_read_varint(buf, len, &pos, &tag) != 0) return;
        int fn = (int)(tag >> 3), wt = (int)(tag & 7);
        if (fn == 1 && wt == 2) {
            uint64_t clen = 0;
            if (pb_read_varint(buf, len, &pos, &clen) != 0 || clen > len - pos) return;
            const uint8_t *cb = buf + pos;
            size_t cp = 0, cend = (size_t)clen;
            uint64_t ch_type = 0, rate = 0;
            const uint8_t *ch_name = NULL;
            size_t ch_nlen = 0;
            const uint8_t *ch_data = NULL;
            size_t ch_dlen = 0;
            while (cp < cend) {
                uint64_t ctag = 0;
                if (pb_read_varint(cb, cend, &cp, &ctag) != 0) return;
                int cfn = (int)(ctag >> 3), cwt = (int)(ctag & 7);
                if (cfn == 1 && cwt == 0) {
                    if (pb_read_varint(cb, cend, &cp, &ch_type) != 0) return;
                } else if (cfn == 2 && cwt == 2) {
                    uint64_t l = 0;
                    if (pb_read_varint(cb, cend, &cp, &l) != 0 || l > cend - cp) return;
                    ch_name = cb + cp;
                    ch_nlen = (size_t)l;
                    cp += (size_t)l;
                } else if (cfn == 3 && cwt == 2) {
                    uint64_t l = 0;
                    if (pb_read_varint(cb, cend, &cp, &l) != 0 || l > cend - cp) return;
                    ch_data = cb + cp;
                    ch_dlen = (size_t)l;
                    cp += (size_t)l;
                } else if (cfn == 7 && cwt == 0) {
                    if (pb_read_varint(cb, cend, &cp, &rate) != 0) return;
                } else {
                    if (pb_skip_field(cb, cend, &cp, cwt) != 0) return;
                }
            }
            if ((!rate || rate == 16000) && ch_data && ch_dlen >= 2 && !(ch_dlen & 1)) {
                if ((ch_nlen ? is_vqe_name(ch_name, ch_nlen) : (ch_type == 6 || ch_type == 1)) && !out->vqe) {
                    out->vqe = ch_data;
                    out->vqe_len = ch_dlen;
                } else if (name_eq(ch_name, ch_nlen, "raw_mic_0")) {
                    out->raw = ch_data;
                    out->raw_len = ch_dlen;
                } else if (name_eq(ch_name, ch_nlen, "vqe_bnr") || (!ch_nlen && ch_type == 8)) {
                    out->bnr = ch_data;
                    out->bnr_len = ch_dlen;
                } else if (name_eq(ch_name, ch_nlen, "raw_sync_mic_main") || (!ch_nlen && ch_type == 2)) {
                    out->sync_raw = ch_data;
                    out->sync_len = ch_dlen;
                } else if (ch_nlen == 8 && memcmp(ch_name, "vqe_bf_", 7) == 0 &&
                           ch_name[7] >= '0' && ch_name[7] < '0' + NUM_BF_BEAMS) {
                    int b = ch_name[7] - '0';
                    out->bf[b] = ch_data;
                    out->bf_len[b] = ch_dlen;
                }
            }
            pos += (size_t)clen;
        } else {
            if (pb_skip_field(buf, len, &pos, wt) != 0) return;
        }
    }
    if (!out->raw && out->sync_raw) {
        out->raw = out->sync_raw;
        out->raw_len = out->sync_len;
    }
}

static void parse_audio_input(const uint8_t *buf, size_t len,
                              const uint8_t **pcm_ptr, size_t *pcm_len, int *is_vqe) {
    *pcm_ptr = NULL;
    *pcm_len = 0;
    *is_vqe = 0;
    size_t pos = 0;
    while (pos < len) {
        uint64_t tag = 0;
        if (pb_read_varint(buf, len, &pos, &tag) != 0) return;
        int fn = (int)(tag >> 3), wt = (int)(tag & 7);
        if (fn == 1 && wt == 2) {
            uint64_t blen = 0;
            if (pb_read_varint(buf, len, &pos, &blen) != 0 || blen > len - pos) return;
            *pcm_ptr = buf + pos;
            *pcm_len = (size_t)blen;
            pos += (size_t)blen;
        } else if (fn == 3 && wt == 2) {
            uint64_t clen = 0;
            if (pb_read_varint(buf, len, &pos, &clen) != 0 || clen > len - pos) return;
            if (is_vqe_name(buf + pos, (size_t)clen)) *is_vqe = 1;
            pos += (size_t)clen;
        } else {
            if (pb_skip_field(buf, len, &pos, wt) != 0) return;
        }
    }
}

static void parse_io_audio_channels_vqe(const uint8_t *buf, size_t len,
                                        const uint8_t **pcm_ptr, size_t *pcm_len, int *is_vqe) {
    *pcm_ptr = NULL;
    *pcm_len = 0;
    *is_vqe = 0;
    size_t pos = 0;
    while (pos < len) {
        uint64_t tag = 0;
        if (pb_read_varint(buf, len, &pos, &tag) != 0) return;
        int fn = (int)(tag >> 3), wt = (int)(tag & 7);
        if (fn == 1 && wt == 2) {
            uint64_t clen = 0;
            if (pb_read_varint(buf, len, &pos, &clen) != 0 || clen > len - pos) return;
            const uint8_t *cb = buf + pos;
            size_t cp = 0, cend = (size_t)clen;
            uint64_t ch_type = 0, rate = 0;
            const uint8_t *ch_name = NULL;
            size_t ch_nlen = 0;
            const uint8_t *ch_data = NULL;
            size_t ch_dlen = 0;
            while (cp < cend) {
                uint64_t ctag = 0;
                if (pb_read_varint(cb, cend, &cp, &ctag) != 0) return;
                int cfn = (int)(ctag >> 3), cwt = (int)(ctag & 7);
                if (cfn == 1 && cwt == 0) {
                    if (pb_read_varint(cb, cend, &cp, &ch_type) != 0) return;
                } else if (cfn == 2 && cwt == 2) {
                    uint64_t l = 0;
                    if (pb_read_varint(cb, cend, &cp, &l) != 0 || l > cend - cp) return;
                    ch_name = cb + cp;
                    ch_nlen = (size_t)l;
                    cp += (size_t)l;
                } else if (cfn == 3 && cwt == 2) {
                    uint64_t l = 0;
                    if (pb_read_varint(cb, cend, &cp, &l) != 0 || l > cend - cp) return;
                    ch_data = cb + cp;
                    ch_dlen = (size_t)l;
                    cp += (size_t)l;
                } else if (cfn == 7 && cwt == 0) {
                    if (pb_read_varint(cb, cend, &cp, &rate) != 0) return;
                } else {
                    if (pb_skip_field(cb, cend, &cp, cwt) != 0) return;
                }
            }
            /* A channel name takes priority over numeric types from other firmware.
             * Older stations may omit both the name and the sample rate. */
            int matches = ch_nlen ? is_vqe_name(ch_name, ch_nlen) : (ch_type == 6 || ch_type == 1);
            if (matches && (!rate || rate == 16000) && ch_data && ch_dlen >= 2 && !(ch_dlen & 1)) {
                *pcm_ptr = ch_data;
                *pcm_len = ch_dlen;
                *is_vqe = 1;
                return;
            }
            pos += (size_t)clen;
        } else {
            if (pb_skip_field(buf, len, &pos, wt) != 0) return;
        }
    }
}

static int connect_local(int port) {
    int fd = socket(AF_INET, SOCK_STREAM, 0);
    if (fd < 0) return -1;
    struct sockaddr_in sa;
    memset(&sa, 0, sizeof(sa));
    sa.sin_family = AF_INET;
    sa.sin_port = htons((uint16_t)port);
    sa.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    if (connect(fd, (struct sockaddr *)&sa, sizeof(sa)) != 0) {
        close(fd);
        return -1;
    }
    return fd;
}

static int write_all(int fd, const uint8_t *buf, size_t len) {
    size_t sent = 0;
    while (sent < len) {
        ssize_t n = write(fd, buf + sent, len - sent);
        if (n <= 0) {
            if (n < 0 && errno == EINTR) continue;
            return -1;
        }
        sent += (size_t)n;
    }
    return 0;
}

static int read_all(int fd, uint8_t *buf, size_t len) {
    size_t got = 0;
    while (got < len && !atomic_load(&g_stop)) {
        ssize_t n = read(fd, buf + got, len - got);
        if (n <= 0) {
            if (n < 0 && errno == EINTR) continue;
            return -1;
        }
        got += (size_t)n;
    }
    return (got == len) ? 0 : -1;
}

static int send_quasar_packet(int fd, const uint8_t *payload, size_t len) {
    uint8_t hdr[4];
    hdr[0] = (uint8_t)(len & 0xff);
    hdr[1] = (uint8_t)((len >> 8) & 0xff);
    hdr[2] = (uint8_t)((len >> 16) & 0xff);
    hdr[3] = (uint8_t)((len >> 24) & 0xff);
    if (write_all(fd, hdr, 4) != 0) return -1;
    return write_all(fd, payload, len);
}

static void dgram_send_pcm(int ufd, const struct sockaddr_un *dst, socklen_t dst_len,
                           const uint8_t *pcm, size_t len, uint8_t *carry, size_t *carry_len,
                           int *first_logged) {
    uint8_t combined[CHUNK_BYTES];
    size_t pos = 0;

    if (*carry_len > 0) {
        size_t need = CHUNK_BYTES - *carry_len;
        if (len < need) {
            memcpy(carry + *carry_len, pcm, len);
            *carry_len += len;
            return;
        }
        memcpy(combined, carry, *carry_len);
        memcpy(combined + *carry_len, pcm, need);
        *carry_len = 0;
        pos = need;
        ssize_t rc = sendto(ufd, combined, CHUNK_BYTES, MSG_DONTWAIT,
                            (const struct sockaddr *)dst, dst_len);
        if (rc > 0 && !*first_logged) {
            *first_logged = 1;
            fprintf(stderr, "vqe-bridge: first VQE frame forwarded (%zd bytes)\n", rc);
            fflush(stderr);
        }
    }

    while (pos + CHUNK_BYTES <= len) {
        ssize_t rc = sendto(ufd, pcm + pos, CHUNK_BYTES, MSG_DONTWAIT,
                            (const struct sockaddr *)dst, dst_len);
        if (rc > 0 && !*first_logged) {
            *first_logged = 1;
            fprintf(stderr, "vqe-bridge: first VQE frame forwarded (%zd bytes)\n", rc);
            fflush(stderr);
        }
        pos += CHUNK_BYTES;
    }

    if (pos < len) {
        *carry_len = len - pos;
        memcpy(carry, pcm + pos, *carry_len);
    }
}

static void dgram_send_pcm_scaled(int ufd, const struct sockaddr_un *dst, socklen_t dst_len,
                                  const uint8_t *pcm, size_t len, int gain,
                                  uint8_t *carry, size_t *carry_len, int *first_logged) {
    if (gain <= 1) {
        dgram_send_pcm(ufd, dst, dst_len, pcm, len, carry, carry_len, first_logged);
        return;
    }
    uint8_t scaled[4096];
    size_t off = 0;
    while (off + 1 < len) {
        size_t chunk = len - off;
        if (chunk > sizeof(scaled)) chunk = sizeof(scaled);
        chunk &= ~(size_t)1;
        for (size_t i = 0; i < chunk; i += 2) {
            int16_t s = (int16_t)((uint16_t)pcm[off + i] | ((uint16_t)pcm[off + i + 1] << 8));
            int32_t v = (int32_t)s * gain;
            if (v > 32767) v = 32767;
            else if (v < -32768) v = -32768;
            uint16_t u = (uint16_t)(int16_t)v;
            scaled[i] = (uint8_t)(u & 0xff);
            scaled[i + 1] = (uint8_t)(u >> 8);
        }
        dgram_send_pcm(ufd, dst, dst_len, scaled, chunk, carry, carry_len, first_logged);
        off += chunk;
    }
}

#define MULTI_SAMPLES        160
#define MULTI_CHUNK_BYTES    (MULTI_SAMPLES * 6) /* 10 ms of [vqe, bnr, sync_raw] s16le */

static void dgram_send_multi(int ufd, const struct sockaddr_un *dst, socklen_t dst_len,
                             const uint8_t *c0, const uint8_t *c1, const uint8_t *c2,
                             size_t byte_len, uint8_t *carry, size_t *carry_samples) {
    size_t samples = byte_len / 2;
    size_t pos = 0;
    uint8_t pkt[MULTI_CHUNK_BYTES];

    while (pos < samples) {
        size_t need = MULTI_SAMPLES - *carry_samples;
        size_t take = (samples - pos < need) ? (samples - pos) : need;
        for (size_t i = 0; i < take; i++) {
            size_t s_off = (pos + i) * 2;
            size_t d_off = (*carry_samples + i) * 6;
            carry[d_off + 0] = c0[s_off + 0];
            carry[d_off + 1] = c0[s_off + 1];
            carry[d_off + 2] = c1[s_off + 0];
            carry[d_off + 3] = c1[s_off + 1];
            carry[d_off + 4] = c2[s_off + 0];
            carry[d_off + 5] = c2[s_off + 1];
        }
        *carry_samples += take;
        pos += take;
        if (*carry_samples == MULTI_SAMPLES) {
            memcpy(pkt, carry, MULTI_CHUNK_BYTES);
            *carry_samples = 0;
            (void)sendto(ufd, pkt, MULTI_CHUNK_BYTES, MSG_DONTWAIT,
                         (const struct sockaddr *)dst, dst_len);
        }
    }
}

static int fill_unix_addr(const char *sock_path, struct sockaddr_un *dst, socklen_t *dst_len) {
    memset(dst, 0, sizeof(*dst));
    dst->sun_family = AF_UNIX;
    if (sock_path[0] == '@') {
        size_t nlen = strlen(sock_path + 1);
        if (nlen == 0 || nlen + 1 >= sizeof(dst->sun_path)) {
            fprintf(stderr, "vqe-bridge: abstract sock name invalid or too long: %s\n", sock_path);
            return -1;
        }
        memcpy(dst->sun_path + 1, sock_path + 1, nlen);
        *dst_len = (socklen_t)(offsetof(struct sockaddr_un, sun_path) + 1 + nlen);
    } else {
        if (strlen(sock_path) >= sizeof(dst->sun_path)) {
            fprintf(stderr, "vqe-bridge: sock path too long: %s\n", sock_path);
            return -1;
        }
        strcpy(dst->sun_path, sock_path);
        *dst_len = (socklen_t)(offsetof(struct sockaddr_un, sun_path) + strlen(dst->sun_path) + 1);
    }
    return 0;
}

int main(int argc, char **argv) {
    const char *sock_path = DEFAULT_MIC_SOCK;
    const char *raw_sock_path = NULL;
    const char *multi_sock_path = NULL;
    int port = DEFAULT_YIO_PORT;
    int fallback_port = DEFAULT_AUDIOD_PORT;
    int raw_gain = 1;
    unsigned int startup_timeout = 0;

    for (int i = 1; i < argc; i++) {
        if (strcmp(argv[i], "--sock") == 0 && i + 1 < argc) {
            sock_path = argv[++i];
        } else if (strcmp(argv[i], "--raw-sock") == 0 && i + 1 < argc) {
            raw_sock_path = argv[++i];
        } else if (strcmp(argv[i], "--raw-gain") == 0 && i + 1 < argc) {
            char *end = NULL;
            long g = strtol(argv[++i], &end, 10);
            if (*end || g < 1 || g > 32) return 2;
            raw_gain = (int)g;
        } else if (strcmp(argv[i], "--multi-sock") == 0 && i + 1 < argc) {
            multi_sock_path = argv[++i];
        } else if (strcmp(argv[i], "--port") == 0 && i + 1 < argc) {
            port = atoi(argv[++i]);
        } else if (strcmp(argv[i], "--fallback-port") == 0 && i + 1 < argc) {
            fallback_port = atoi(argv[++i]);
        } else if (strcmp(argv[i], "--first-frame-timeout") == 0 && i + 1 < argc) {
            char *end = NULL;
            long seconds = strtol(argv[++i], &end, 10);
            if (*end || seconds < 1 || seconds > 300) return 2;
            startup_timeout = (unsigned int)seconds;
        } else {
            int help = !strcmp(argv[i], "--help") || !strcmp(argv[i], "-h");
            fprintf(help ? stdout : stderr, "Usage: %s [--sock PATH] [--raw-sock PATH] [--raw-gain N] [--multi-sock PATH] [--port PORT] [--fallback-port PORT] [--first-frame-timeout SEC]\n", argv[0]);
            return help ? 0 : 2;
        }
    }

    signal(SIGPIPE, SIG_IGN);
    struct sigaction action = { .sa_handler = on_sig };
    sigemptyset(&action.sa_mask);
    sigaction(SIGTERM, &action, NULL);
    sigaction(SIGINT, &action, NULL);

    int ufd = socket(AF_UNIX, SOCK_DGRAM, 0);
    if (ufd < 0) {
        perror("vqe-bridge: AF_UNIX socket");
        return 1;
    }

    struct sockaddr_un dst, raw_dst, multi_dst;
    socklen_t dst_len = 0, raw_dst_len = 0, multi_dst_len = 0;
    int has_raw = (raw_sock_path && *raw_sock_path);
    int has_multi = (multi_sock_path && *multi_sock_path);
    int want_all_channels = has_raw || has_multi;
    if (fill_unix_addr(sock_path, &dst, &dst_len) != 0 ||
        (has_raw && fill_unix_addr(raw_sock_path, &raw_dst, &raw_dst_len) != 0) ||
        (has_multi && fill_unix_addr(multi_sock_path, &multi_dst, &multi_dst_len) != 0)) {
        close(ufd);
        return 1;
    }

    uint8_t *pkt = (uint8_t *)malloc(MAX_PKT_BYTES);
    if (!pkt) {
        close(ufd);
        return 1;
    }

    fprintf(stderr, "vqe-bridge: started (sock=%s port=%d fallback=%d)\n", sock_path, port, fallback_port);
    fflush(stderr);

    if (startup_timeout) {
        sigaction(SIGALRM, &action, NULL);
        alarm(startup_timeout);
    }
    int first_logged = 0;
    while (!atomic_load(&g_stop)) {
        int use_yio = 1;
        int afd = connect_local(port);
        if (afd < 0 && fallback_port > 0) {
            use_yio = 0;
            afd = connect_local(fallback_port);
        }
        if (afd < 0) {
            sleep(2);
            continue;
        }

        if (use_yio) {
            /* field 2 (0x12) subscribes to all channels (vqe + raw_mic + bnr + sync);
             * field 3 (0x1a) subscribes only to vqe. */
            const uint8_t sub_vqe[] = { 0xfa, 0x09, 0x02, 0x1a, 0x00 };
            const uint8_t sub_all[] = { 0xfa, 0x09, 0x02, 0x12, 0x00 };
            const uint8_t *sub = want_all_channels ? sub_all : sub_vqe;
            if (send_quasar_packet(afd, sub, 5) != 0) {
                close(afd);
                sleep(2);
                continue;
            }
            fprintf(stderr, "vqe-bridge: connected to yio_audio 127.0.0.1:%d\n", port);
        } else {
            /* QuasarMessage { 109: "vqe" } */
            const uint8_t sub_aud[] = { 0xea, 0x06, 0x03, 'v', 'q', 'e' };
            if (send_quasar_packet(afd, sub_aud, sizeof(sub_aud)) != 0) {
                close(afd);
                sleep(2);
                continue;
            }
            fprintf(stderr, "vqe-bridge: connected to audiod 127.0.0.1:%d\n", fallback_port);
        }
        fflush(stderr);

        uint8_t carry[CHUNK_BYTES];
        size_t carry_len = 0;
        uint8_t raw_carry[CHUNK_BYTES];
        size_t raw_carry_len = 0;
        uint8_t multi_carry[MULTI_CHUNK_BYTES];
        size_t multi_carry_samples = 0;
        beam_tracker_t beam_tr;
        memset(&beam_tr, 0, sizeof(beam_tr));
        beam_tr.active = -1;
        int raw_logged = 1; /* suppress duplicate log for secondary socket */

        while (!atomic_load(&g_stop)) {
            uint8_t hdr[4];
            if (read_all(afd, hdr, 4) != 0) break;
            uint32_t plen = (uint32_t)hdr[0] | ((uint32_t)hdr[1] << 8) |
                            ((uint32_t)hdr[2] << 16) | ((uint32_t)hdr[3] << 24);
            if (plen == 0 || plen > MAX_PKT_BYTES) break;
            if (read_all(afd, pkt, plen) != 0) break;

            size_t pos = 0;
            while (pos < plen) {
                uint64_t tag = 0;
                if (pb_read_varint(pkt, plen, &pos, &tag) != 0) break;
                int fn = (int)(tag >> 3), wt = (int)(tag & 7);
                if ((fn == 108 || fn == 158) && wt == 2) {
                    uint64_t slen = 0;
                    if (pb_read_varint(pkt, plen, &pos, &slen) != 0 || slen > plen - pos) break;
                    if (fn == 158 && want_all_channels) {
                        yio_channels_t chs;
                        parse_io_audio_channels_all(pkt + pos, (size_t)slen, &chs);
                        pos += (size_t)slen;
                        if (chs.vqe && chs.vqe_len >= 2) {
                            dgram_send_pcm(ufd, &dst, dst_len, chs.vqe, chs.vqe_len, carry, &carry_len, &first_logged);
                            if (first_logged && startup_timeout) {
                                alarm(0);
                                startup_timeout = 0;
                            }
                        }
                        if (has_raw && chs.raw && chs.raw_len >= 2) {
                            dgram_send_pcm_scaled(ufd, &raw_dst, raw_dst_len, chs.raw, chs.raw_len,
                                                  raw_gain, raw_carry, &raw_carry_len, &raw_logged);
                        }
                        if (has_multi && chs.vqe && chs.vqe_len >= 2) {
                            const uint8_t *bf = select_directional_beam(&beam_tr, &chs, chs.vqe_len);
                            const uint8_t *bnr = bf ? bf :
                                                 ((chs.bnr && chs.bnr_len == chs.vqe_len) ? chs.bnr : chs.vqe);
                            const uint8_t *syn = (chs.sync_raw && chs.sync_len == chs.vqe_len) ? chs.sync_raw :
                                                 ((chs.raw && chs.raw_len == chs.vqe_len) ? chs.raw : chs.vqe);
                            dgram_send_multi(ufd, &multi_dst, multi_dst_len, chs.vqe, bnr, syn, chs.vqe_len,
                                             multi_carry, &multi_carry_samples);
                        }
                    } else {
                        const uint8_t *pcm = NULL;
                        size_t nbytes = 0;
                        int is_vqe = 0;
                        if (fn == 158) {
                            parse_io_audio_channels_vqe(pkt + pos, (size_t)slen, &pcm, &nbytes, &is_vqe);
                        } else {
                            parse_audio_input(pkt + pos, (size_t)slen, &pcm, &nbytes, &is_vqe);
                        }
                        pos += (size_t)slen;
                        if (is_vqe && pcm && nbytes >= 2) {
                            dgram_send_pcm(ufd, &dst, dst_len, pcm, nbytes, carry, &carry_len, &first_logged);
                            if (first_logged && startup_timeout) {
                                alarm(0);
                                startup_timeout = 0;
                            }
                        }
                    }
                } else {
                    if (pb_skip_field(pkt, plen, &pos, wt) != 0) break;
                }
            }
        }
        close(afd);
        if (!atomic_load(&g_stop)) sleep(1);
    }

    free(pkt);
    close(ufd);
    if (g_timeout) {
        fprintf(stderr, "vqe-bridge: no VQE frame delivered within %u seconds\n", startup_timeout);
        return 3;
    }
    return 0;
}
