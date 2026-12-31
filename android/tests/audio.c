/* Host-only libaaudio stub. No sound device is opened. */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef struct AAudioStreamBuilder { int share, channels, rate, format, device; } Builder;
typedef struct AAudioStream { int frames; } Stream;
static Builder builder;
static Stream stream;

int32_t AAudio_createStreamBuilder(Builder **b) {
    *b = &builder;
    memset(&builder, 0, sizeof(builder));
    memset(&stream, 0, sizeof(stream));
    builder.share = 1; /* AAudio defaults to SHARED; zero means EXCLUSIVE. */
    return 0;
}
int32_t AAudioStreamBuilder_delete(Builder *b) { (void)b; return 0; }
void AAudioStreamBuilder_setDirection(Builder *b, int v) { (void)b; (void)v; }
void AAudioStreamBuilder_setDeviceId(Builder *b, int v) { b->device = v; }
void AAudioStreamBuilder_setSharingMode(Builder *b, int v) { b->share = v; }
void AAudioStreamBuilder_setChannelCount(Builder *b, int v) { b->channels = v; }
void AAudioStreamBuilder_setSampleRate(Builder *b, int v) { b->rate = v; }
void AAudioStreamBuilder_setFormat(Builder *b, int v) { b->format = v; }
int32_t AAudioStreamBuilder_openStream(Builder *b, Stream **s) {
    if (b->device && getenv("DEVICE_GONE")) return -1;
    if (b->device) printf("open %d %d %d %d dev=%d\n", b->share, b->channels, b->rate, b->format, b->device);
    else printf("open %d %d %d %d\n", b->share, b->channels, b->rate, b->format);
    *s = &stream;
    return 0;
}
int32_t AAudioStream_requestStart(Stream *s) { (void)s; return 0; }
int32_t AAudioStream_write(Stream *s, const void *buf, int n, int64_t timeout) {
    (void)buf; (void)timeout;
    if (getenv("FAIL_WRITE")) return -1;
    if (n > 17) n = 17;
    s->frames += n;
    return n;
}
int32_t AAudioStream_requestStop(Stream *s) { printf("stop %d\n", s->frames); return 0; }
int32_t AAudioStream_waitForStateChange(Stream *s, int state, int *next, int64_t timeout) {
    (void)s;
    if (state != 9 || timeout <= 0 || timeout > 1000000000) return -1;
    if (getenv("FAIL_WAIT")) return -1;
    *next = 10;
    puts("drained");
    return 0;
}
int32_t AAudioStream_close(Stream *s) { printf("closed %d\n", s->frames); return 0; }
