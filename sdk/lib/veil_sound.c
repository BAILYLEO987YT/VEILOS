/* veil_app.h's sound: whole sounds in memory, played by veil.dll's voices
 * (veil_voice_play). `veilpack build` compiles this into every C and C++ app;
 * the linker leaves out what the app doesn't use. */
#include "veil_app.h"
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

struct VaSound {
    VeilSoundClip clip; /* its samples follow this structure */
};

static VaSound *new_sound(uint32_t rate, uint16_t channels, uint16_t bits, size_t bytes) {
    VaSound *s = malloc(sizeof *s + bytes);
    if (s) s->clip = (VeilSoundClip){ sizeof s->clip, rate, channels, bits, 0, s + 1, bytes };
    return s;
}

static uint32_t le(const unsigned char *p, int bytes) {
    uint32_t v = 0;
    while (bytes--) v = v << 8 | p[bytes];
    return v;
}

/* One sample of `bytes` bytes as 16 bits. */
static int16_t to_16(const unsigned char *p, int bytes, int is_float) {
    if (is_float) {
        uint32_t bits = le(p, 4);
        float f;
        memcpy(&f, &bits, 4);
        if (!(f > -1)) f = -1; /* and what isn't a number */
        if (f > 1) f = 1;
        return (int16_t)(f * 32767);
    }
    return (int16_t)le(p + bytes - 2, 2);
}

VaSound *va_sound_from_wav(const void *data, size_t size) {
    const unsigned char *p = data, *end = p + size;
    int format = 0, channels = 0, bytes = 0;
    uint32_t rate = 0;
    if (size < 12 || memcmp(p, "RIFF", 4) || memcmp(p + 8, "WAVE", 4)) {
        printf("That sound isn't a WAV file.\n");
        return 0;
    }
    for (p += 12; end - p >= 8;) {
        const unsigned char *chunk = p + 8;
        size_t n = le(p + 4, 4), left = (size_t)(end - chunk);
        int last = n > left; /* cut short, or written without its length */
        if (last) n = left;
        if (!memcmp(p, "fmt ", 4) && n >= 16) {
            format = (int)le(chunk, 2);
            channels = (int)le(chunk + 2, 2);
            rate = le(chunk + 4, 4);
            bytes = (int)le(chunk + 14, 2) / 8;
            if (format == 0xfffe && n >= 26) format = (int)le(chunk + 24, 2);
        } else if (!memcmp(p, "data", 4)) {
            int is_float = format == 3 && bytes == 4;
            if (!(is_float || (format == 1 && bytes >= 1 && bytes <= 4)) || channels < 1 || channels > 2 || rate < 1000 || rate > 192000) {
                printf("That WAV file's kind isn't one VEILOS plays (sdk/docs/games.md says which).\n");
                return 0;
            }
            size_t frames = n / (size_t)(bytes * channels), samples = frames * (size_t)channels;
            if (!frames) break;
            VaSound *s = new_sound(rate, (uint16_t)channels, bytes == 1 ? 8 : 16, samples * (bytes == 1 ? 1 : 2));
            if (!s) return 0;
            if (bytes <= 2) memcpy(s + 1, chunk, samples * (size_t)bytes);
            else
                for (size_t i = 0; i < samples; i++) ((int16_t *)(s + 1))[i] = to_16(chunk + i * (size_t)bytes, bytes, is_float);
            return s;
        }
        if (last) break;
        /* A chunk of odd length has a byte after it. */
        p = chunk + n + ((n & 1) && n < left);
    }
    printf("That WAV file has no sound in it.\n");
    return 0;
}

VaSound *va_load_sound(const char *path) {
    size_t size;
    char *data = va_read_file(path, &size);
    if (!data) {
        printf("%s wasn't read: %s\n", path, va_error(veil_last_error()));
        return 0;
    }
    VaSound *s = va_sound_from_wav(data, size);
    if (!s) printf("(%s)\n", path);
    free(data);
    return s;
}

VaSound *va_sound_from_samples(const int16_t *samples, size_t frames, int channels, int rate) {
    if (!frames || channels < 1 || channels > 2 || rate < 1000 || rate > 192000) return 0;
    size_t bytes = frames * (size_t)channels * 2;
    VaSound *s = new_sound((uint32_t)rate, (uint16_t)channels, 16, bytes);
    if (s) memcpy(s + 1, samples, bytes);
    return s;
}

VaSound *va_tone(double from_hz, double to_hz, int ms) {
    enum { RATE = 48000 };
    if (ms < 1) return 0;
    size_t frames = (size_t)ms * (RATE / 1000);
    VaSound *s = new_sound(RATE, 1, 16, frames * 2);
    if (!s) return 0;
    double turn = 0; /* 0 to 1: how far through a wave */
    for (size_t i = 0; i < frames; i++) {
        double at = (double)i / (double)frames, left = 1 - at;
        /* Up in 2 ms, so it doesn't click, then fading out. */
        double loud = (i < RATE / 500 ? (double)i / (RATE / 500) : 1) * left * left;
        ((int16_t *)(s + 1))[i] = (int16_t)(sin(turn * 2 * M_PI) * loud * 20000);
        turn += (from_hz + (to_hz - from_hz) * at) / RATE;
        turn -= floor(turn);
    }
    return s;
}

static uint32_t gain(int percent) {
    if (percent < 0) percent = 0;
    if (percent > 100) percent = 100;
    /* What is heard as half as loud is about a quarter of the height. */
    return (uint32_t)(VEIL_SOUND_FULL * (uint64_t)percent * (uint64_t)percent / 10000);
}

static uint64_t play(const VaSound *s, int volume, uint32_t flags) {
    static int told;
    if (!s) return 0;
    VeilStatus v = veil_voice_play(&s->clip, gain(volume), gain(volume), flags);
    if (v > 0) return (uint64_t)v;
    if (!told && v != VEIL_BUSY) {
        told = 1; /* once: a game asks again and again */
        printf("No sound: %s%s\n", va_error(v), v == VEIL_DENIED ? " (is sound.play in veil.toml's abilities?)" : v == VEIL_NOT_FOUND ? " (nothing to play it on)" : "");
    }
    return 0;
}

uint64_t va_play(const VaSound *s, int volume) { return play(s, volume, 0); }
uint64_t va_play_loop(const VaSound *s, int volume) { return play(s, volume, VEIL_VOICE_LOOP); }

void va_stop(uint64_t voice) {
    if (voice) veil_voice_stop(voice);
}
void va_stop_all(void) { veil_voice_stop(0); }
void va_set_volume(uint64_t voice, int volume) { veil_voice_volume(voice, gain(volume), gain(volume)); }
int va_playing(uint64_t voice) { return (int)veil_voice_playing(voice); }

void va_free_sound(VaSound *s) {
    if (!s) return;
    veil_voice_forget(s + 1);
    free(s);
}
