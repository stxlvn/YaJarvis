/*
 * aaudio_sink — минимальный вывод PCM (s16le) из stdin в Android AAudio (libaaudio.so).
 *
 * Используется в связке с mini1-pcm для озвучки YaJarvis на Android 9 без ALSA aplay.
 * Поток AAudio открывается только после чтения первых звуковых сэмплов и закрывается
 * на EOF, чтобы не удерживать аудиовыход в простое.
 */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#include <aaudio/AAudio.h>

static volatile sig_atomic_t g_stop = 0;
static void on_sig(int s) { (void)s; g_stop = 1; }

static aaudio_result_t (*p_create)(AAudioStreamBuilder **);
static aaudio_result_t (*p_bdel)(AAudioStreamBuilder *);
static void (*p_setdir)(AAudioStreamBuilder *, int32_t);
static void (*p_setdev)(AAudioStreamBuilder *, int32_t);
static void (*p_setfmt)(AAudioStreamBuilder *, int32_t);
static void (*p_setch)(AAudioStreamBuilder *, int32_t);
static void (*p_setrate)(AAudioStreamBuilder *, int32_t);
static void (*p_setusage)(AAudioStreamBuilder *, int32_t);
static void (*p_setcontent)(AAudioStreamBuilder *, int32_t);
static void (*p_setperf)(AAudioStreamBuilder *, int32_t);
static void (*p_setcap)(AAudioStreamBuilder *, int32_t);
static aaudio_result_t (*p_open)(AAudioStreamBuilder *, AAudioStream **);
static aaudio_result_t (*p_start)(AAudioStream *);
static aaudio_result_t (*p_write)(AAudioStream *, const void *, int32_t, int64_t);
static aaudio_result_t (*p_stop)(AAudioStream *);
static aaudio_result_t (*p_wait)(AAudioStream *, aaudio_stream_state_t, aaudio_stream_state_t *, int64_t);
static aaudio_result_t (*p_close)(AAudioStream *);
static const char *(*p_text)(aaudio_result_t);
static int32_t (*p_getburst)(AAudioStream *);
static int32_t (*p_getcap)(AAudioStream *);
static aaudio_result_t (*p_setbuf)(AAudioStream *, int32_t);
static int32_t (*p_getbuf)(AAudioStream *);
static int32_t (*p_getrate)(AAudioStream *);
static int32_t (*p_getch)(AAudioStream *);
static int32_t (*p_getperf)(AAudioStream *);

static int load_aaudio(void **out_lib) {
    void *h = dlopen("libaaudio.so", RTLD_NOW | RTLD_LOCAL);
    if (!h) {
        fprintf(stderr, "aaudio-sink: dlopen libaaudio.so: %s\n", dlerror());
        return -1;
    }
    *(void **)&p_create = dlsym(h, "AAudio_createStreamBuilder");
    *(void **)&p_bdel = dlsym(h, "AAudioStreamBuilder_delete");
    *(void **)&p_setdir = dlsym(h, "AAudioStreamBuilder_setDirection");
    *(void **)&p_setdev = dlsym(h, "AAudioStreamBuilder_setDeviceId");
    *(void **)&p_setfmt = dlsym(h, "AAudioStreamBuilder_setFormat");
    *(void **)&p_setch = dlsym(h, "AAudioStreamBuilder_setChannelCount");
    *(void **)&p_setrate = dlsym(h, "AAudioStreamBuilder_setSampleRate");
    *(void **)&p_setusage = dlsym(h, "AAudioStreamBuilder_setUsage");
    *(void **)&p_setcontent = dlsym(h, "AAudioStreamBuilder_setContentType");
    *(void **)&p_setperf = dlsym(h, "AAudioStreamBuilder_setPerformanceMode");
    *(void **)&p_setcap = dlsym(h, "AAudioStreamBuilder_setBufferCapacityInFrames");
    *(void **)&p_open = dlsym(h, "AAudioStreamBuilder_openStream");
    *(void **)&p_start = dlsym(h, "AAudioStream_requestStart");
    *(void **)&p_write = dlsym(h, "AAudioStream_write");
    *(void **)&p_stop = dlsym(h, "AAudioStream_requestStop");
    *(void **)&p_wait = dlsym(h, "AAudioStream_waitForStateChange");
    *(void **)&p_close = dlsym(h, "AAudioStream_close");
    *(void **)&p_text = dlsym(h, "AAudio_convertResultToText");
    *(void **)&p_getburst = dlsym(h, "AAudioStream_getFramesPerBurst");
    *(void **)&p_getcap = dlsym(h, "AAudioStream_getBufferCapacityInFrames");
    *(void **)&p_setbuf = dlsym(h, "AAudioStream_setBufferSizeInFrames");
    *(void **)&p_getbuf = dlsym(h, "AAudioStream_getBufferSizeInFrames");
    *(void **)&p_getrate = dlsym(h, "AAudioStream_getSampleRate");
    *(void **)&p_getch = dlsym(h, "AAudioStream_getChannelCount");
    *(void **)&p_getperf = dlsym(h, "AAudioStream_getPerformanceMode");
    if (!p_create || !p_bdel || !p_setfmt || !p_setch || !p_setrate ||
        !p_open || !p_start || !p_write || !p_stop || !p_wait || !p_close) {
        fprintf(stderr, "aaudio-sink: missing required AAudio symbols\n");
        dlclose(h);
        return -1;
    }
    *out_lib = h;
    return 0;
}

static AAudioStream *open_stream(int rate, int channels, int usage, int content, int perf, int buffer_bursts, int verbose, int device_id) {
    AAudioStreamBuilder *b = NULL;
    aaudio_result_t r = p_create(&b);
    if (r != AAUDIO_OK || !b) {
        fprintf(stderr, "aaudio-sink: createStreamBuilder rc=%d\n", r);
        return NULL;
    }
    if (p_setdir) p_setdir(b, AAUDIO_DIRECTION_OUTPUT);
    if (device_id > 0 && p_setdev) p_setdev(b, device_id);
    /* Leave AAudio in its default shared mode alongside Alice. */
    p_setfmt(b, AAUDIO_FORMAT_PCM_I16);
    p_setch(b, channels);
    p_setrate(b, rate);
    if (usage >= 0 && p_setusage) p_setusage(b, usage);
    if (content >= 0 && p_setcontent) p_setcontent(b, content);
    if (perf >= 0 && p_setperf) p_setperf(b, perf);
    if (buffer_bursts > 2 && p_setcap) {
        int32_t cap_frames = buffer_bursts * 1024;
        if (rate > 48000) cap_frames *= 2;
        p_setcap(b, cap_frames);
    }

    AAudioStream *stream = NULL;
    r = p_open(b, &stream);
    p_bdel(b);
    if (r != AAUDIO_OK || !stream) {
        fprintf(stderr, "aaudio-sink: openStream rc=%d %s\n", r, p_text ? p_text(r) : "");
        return NULL;
    }
    if (buffer_bursts > 0 && p_setbuf && p_getburst) {
        int32_t burst = p_getburst(stream);
        int32_t cap = p_getcap ? p_getcap(stream) : 0;
        if (burst > 0) {
            int32_t target = burst * buffer_bursts;
            if (target < burst) target = burst;
            if (cap > 0 && target > cap) target = cap;
            (void)p_setbuf(stream, target);
        }
    }
    if (verbose) {
        fprintf(stderr, "aaudio-sink: rate=%d ch=%d burst=%d bufsize=%d cap=%d perf=%d usage=%d content=%d\n",
                p_getrate ? p_getrate(stream) : rate,
                p_getch ? p_getch(stream) : channels,
                p_getburst ? p_getburst(stream) : -1,
                p_getbuf ? p_getbuf(stream) : -1,
                p_getcap ? p_getcap(stream) : -1,
                p_getperf ? p_getperf(stream) : -1,
                usage, content);
    }
    r = p_start(stream);
    if (r != AAUDIO_OK) {
        fprintf(stderr, "aaudio-sink: requestStart rc=%d %s\n", r, p_text ? p_text(r) : "");
        p_close(stream);
        return NULL;
    }
    return stream;
}

static size_t read_full(int fd, uint8_t *buf, size_t max_bytes) {
    size_t got = 0;
    while (got < max_bytes && !g_stop) {
        ssize_t n = read(fd, buf + got, max_bytes - got);
        if (n > 0) {
            got += (size_t)n;
        } else if (n == 0) {
            break;
        } else if (errno == EINTR) {
            continue;
        } else {
            break;
        }
    }
    return got;
}

int main(int argc, char **argv) {
    int rate = 48000;
    int channels = 1;
    int chunk_frames = 1024;
    int usage = -1;
    int content = -1;
    int perf = -1;
    int buffer_bursts = 2;
    int mono_to_stereo = 0;
    int verbose = 0;
    const char *device = getenv("AAUDIO_DEVICE_ID");

    for (int i = 1; i < argc; i++) {
        if (strcmp(argv[i], "--rate") == 0 && i + 1 < argc) rate = atoi(argv[++i]);
        else if (strcmp(argv[i], "--channels") == 0 && i + 1 < argc) channels = atoi(argv[++i]);
        else if (strcmp(argv[i], "--chunk") == 0 && i + 1 < argc) chunk_frames = atoi(argv[++i]);
        else if (strcmp(argv[i], "--device") == 0) {
            if (++i == argc) return 2;
            device = argv[i];
        }
        else if (strcmp(argv[i], "--usage") == 0 && i + 1 < argc) usage = atoi(argv[++i]);
        else if (strcmp(argv[i], "--content") == 0 && i + 1 < argc) content = atoi(argv[++i]);
        else if (strcmp(argv[i], "--perf") == 0 && i + 1 < argc) perf = atoi(argv[++i]);
        else if (strcmp(argv[i], "--buffer-bursts") == 0 && i + 1 < argc) buffer_bursts = atoi(argv[++i]);
        else if (strcmp(argv[i], "--mono-to-stereo") == 0) mono_to_stereo = 1;
        else if (strcmp(argv[i], "--verbose") == 0) verbose = 1;
        else if (strcmp(argv[i], "-h") == 0 || strcmp(argv[i], "--help") == 0) {
            printf("Usage: %s [--rate HZ] [--channels N] [--chunk FRAMES] [--device ID] [--usage ID] [--content ID] [--perf ID] [--buffer-bursts N] [--mono-to-stereo] [--verbose]\n", argv[0]);
            return 0;
        }
    }
    int device_id = 0;
    if (device && *device) {
        char *end;
        errno = 0;
        long id = strtol(device, &end, 10);
        if (errno || *end || id < 0 || id > INT32_MAX) return 2;
        device_id = (int)id;
    }
    int out_channels = mono_to_stereo ? 2 : channels;
    if (mono_to_stereo && channels != 1) {
        fprintf(stderr, "aaudio-sink: --mono-to-stereo requires --channels 1\n");
        return 2;
    }
    if (rate < 8000 || rate > 192000 || channels < 1 || channels > 8 || chunk_frames < 64) {
        fprintf(stderr, "aaudio-sink: invalid args (rate=%d ch=%d chunk=%d)\n", rate, channels, chunk_frames);
        return 2;
    }

    /* A blocked pipe read must return promptly when the user interrupts speech. */
    struct sigaction action = { .sa_handler = on_sig };
    sigemptyset(&action.sa_mask);
    sigaction(SIGINT, &action, NULL);
    sigaction(SIGTERM, &action, NULL);
    signal(SIGPIPE, SIG_IGN);

    void *lib = NULL;
    if (load_aaudio(&lib) != 0) return 1;

    size_t frame_bytes = (size_t)channels * sizeof(int16_t);
    size_t out_frame_bytes = (size_t)out_channels * sizeof(int16_t);
    size_t buf_bytes = (size_t)chunk_frames * frame_bytes;
    uint8_t *buf = malloc(buf_bytes);
    int16_t *stereo_buf = mono_to_stereo ? malloc((size_t)chunk_frames * out_frame_bytes) : NULL;
    if (!buf || (mono_to_stereo && !stereo_buf)) {
        free(buf);
        free(stereo_buf);
        dlclose(lib);
        return 3;
    }

    AAudioStream *stream = NULL;
    size_t carry = 0;
    int rc = 0;
    while (!g_stop) {
        size_t n = read_full(STDIN_FILENO, buf + carry, buf_bytes - carry);
        size_t total = carry + n;
        size_t frames = total / frame_bytes;
        if (frames == 0) break;

        if (!stream) {
            stream = open_stream(rate, out_channels, usage, content, perf, buffer_bursts, verbose, device_id);
            // The chosen output (for example AUX) may have been disconnected.
            if (!stream && device_id && p_setdev && !g_stop)
                stream = open_stream(rate, out_channels, usage, content, perf, buffer_bursts, verbose, 0);
            if (!stream) {
                rc = 1;
                break;
            }
        }
        const void *write_ptr = buf;
        if (mono_to_stereo) {
            const int16_t *in_s = (const int16_t *)buf;
            for (size_t f = 0; f < frames; f++) {
                stereo_buf[f * 2] = in_s[f];
                stereo_buf[f * 2 + 1] = in_s[f];
            }
            write_ptr = stereo_buf;
        }
        size_t off_frames = 0;
        while (off_frames < frames && !g_stop) {
            aaudio_result_t w = p_write(
                stream,
                (const uint8_t *)write_ptr + off_frames * out_frame_bytes,
                (int32_t)(frames - off_frames),
                1000000000LL
            );
            if (w > 0) {
                off_frames += (size_t)w;
            } else {
                fprintf(stderr, "aaudio-sink: write rc=%d %s\n", w, p_text ? p_text(w) : "");
                rc = 1;
                break;
            }
        }
        if (rc != 0) break;

        size_t consumed = frames * frame_bytes;
        carry = total - consumed;
        if (carry > 0) memmove(buf, buf + consumed, carry);
        if (n == 0) break;
    }

    if (stream && !g_stop && rc == 0) {
        /* requestStop drains queued frames asynchronously. Never wait on cancellation. */
        aaudio_stream_state_t state = AAUDIO_STREAM_STATE_STOPPING;
        aaudio_result_t r = p_stop(stream);
        if (r == AAUDIO_OK && !g_stop) {
            r = p_wait(stream, AAUDIO_STREAM_STATE_STOPPING, &state, 500000000LL);
        }
        if (!g_stop && (r != AAUDIO_OK || state != AAUDIO_STREAM_STATE_STOPPED)) {
            fprintf(stderr, "aaudio-sink: drain failed rc=%d state=%d\n", r, state);
            rc = 1;
        }
    }
    if (stream) p_close(stream);
    free(stereo_buf);
    free(buf);
    dlclose(lib);
    return rc;
}
