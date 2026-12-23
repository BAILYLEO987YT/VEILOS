#!/usr/bin/env python3
"""run.py [quick|fuzz] -- check the kernel's audio decoders on the host.

Makes sounds, has ffmpeg code them in every way the player reads, and
compares what src/userland/audio makes of them with what ffmpeg does:

  WAV, FLAC   every sample the same
  MP3, Vorbis no sample further from ffmpeg's (floating point) than PEAK, and
              no more than RMS on the whole; the same number of samples
  the rates   what the player gives the mixer (48 kHz, 16 bits) against
              ffmpeg's soxr or swr converter, over the band a CD has

Then seeking (the same samples as from the start), and damaged files. Needs
ffmpeg with libmp3lame and libvorbis, oggdec (vorbis-tools), numpy, and the nightly in AGENTS.md.
"""
import concurrent.futures as cf
import os
import subprocess
import sys
import tempfile
import wave

import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
TOOLCHAIN = os.environ.get("RUSTUP_TOOLCHAIN", "nightly-2026-05-11")
# Decibels under full scale. (A 16-bit sample's last bit is -90.)
PEAK, RMS = -100.0, -110.0

work = os.environ.get("AUDIOTEST_DIR") or tempfile.mkdtemp(prefix="audiotest")
os.makedirs(work, exist_ok=True)
at = lambda name: os.path.join(work, name)
db = lambda v: -999.0 if v <= 0 else 20 * np.log10(v)


def sh(*args):
    r = subprocess.run([str(a) for a in args], capture_output=True, text=True, cwd=work)
    if r.returncode:
        raise RuntimeError(f"{' '.join(map(str, args))}\n{r.stdout[-500:]}{r.stderr[-1500:]}")
    return r.stdout


def ffmpeg(*args):
    return sh("ffmpeg", "-hide_banner", "-loglevel", "error", "-nostdin", "-y", *args)


def sound(rate, channels, seconds=6.0, level=0.6):
    """Tones, a sweep, noise in bursts, clicks and silence; each channel its
    own mix of them, so that no two can be swapped unseen."""
    rng = np.random.default_rng(rate * 10 + channels)
    n = int(rate * seconds)
    t = np.arange(n) / rate
    top = min(rate * 0.42, 16000)
    parts = [
        0.4 * np.sin(2 * np.pi * 220 * t) + 0.2 * np.sin(2 * np.pi * 997 * t),
        0.4 * np.sin(2 * np.pi * (60 * t + (top - 60) / (2 * seconds) * t * t)),
        0.35 * rng.standard_normal(n) * (np.sin(2 * np.pi * 1.5 * t) > 0.6),
    ]
    clicks = np.zeros(n)
    clicks[rate // 3 :: rate // 2] = 1.0
    clicks = np.convolve(clicks, np.exp(-np.arange(200) / 25.0) * np.cos(np.arange(200) * 0.9))[:n]
    parts.append(clicks * 0.9)
    quiet = np.ones(n)
    quiet[int(0.45 * n) : int(0.52 * n)] = 0
    out = np.stack([sum(p * (0.3 + 0.7 * ((c + k) % 3 == 0)) for k, p in enumerate(parts)) for c in range(channels)], 1)
    out = out * quiet[:, None]
    return out / np.abs(out).max() * level


def source(rate, channels, **kw):
    """That sound as a 32-bit WAV, made once."""
    name = at(f"src_{rate}_{channels}.wav")
    pcm = (sound(rate, channels, **kw) * 2**31).astype("<i4")
    with wave.open(name, "wb") as w:
        w.setnchannels(channels), w.setsampwidth(4), w.setframerate(rate)
        w.writeframes(pcm.tobytes())
    return name


def ours(tool, path):
    sh(tool, "decode", path, path + ".ours")
    return np.fromfile(path + ".ours", "<i4").astype(np.float64) / 2**23


def exact(tool, name, src, *codec):
    path = at(name)
    ffmpeg("-i", src, *codec, path)
    a = ours(tool, path)
    ffmpeg("-i", path, "-f", "s32le", "-c:a", "pcm_s32le", path + ".ref")
    b = np.fromfile(path + ".ref", "<i4").astype(np.int64)
    b = (b >> 8) / 2**23  # what a 24-bit sample hasn't room for is dropped
    if len(a) != len(b):
        return False, f"{len(a)} samples, ffmpeg {len(b)}"
    d = np.abs(a - b).max()
    return d == 0, "the same" if d == 0 else f"differs by up to {db(d):.1f} dB, first at {np.argmax(a != b)}"


# Vorbis's order of channels to WAV's, which ffmpeg gives.
VORBIS = {3: [0, 2, 1], 6: [0, 2, 1, 5, 3, 4], 8: [0, 2, 1, 7, 5, 6, 3, 4]}


def compare(tool, path, channels=2, skip=0):
    a = ours(tool, path)[skip:]
    if path.endswith(".ogg") and channels in VORBIS:
        a = a.reshape(-1, channels)[:, VORBIS[channels]].reshape(-1)
    ffmpeg("-i", path, "-f", "f32le", "-c:a", "pcm_f32le", path + ".ref")
    b = np.clip(np.fromfile(path + ".ref", "<f4").astype(np.float64), -1, 1 - 2**-23)
    if len(a) != len(b):
        return False, f"{len(a)} samples, ffmpeg {len(b)}"
    n = min(len(a), len(b))
    if n == 0:
        return False, "no samples"
    d = a[:n] - b[:n]
    peak, rms = db(np.abs(d).max()), db(np.sqrt(np.mean(d * d)))
    level = db(np.sqrt(np.mean(b * b)))
    return peak < PEAK and rms < RMS and level > -60, f"peak {peak:.1f} dB, rms {rms:.1f} dB"


def close(tool, name, src, *codec, skip=0):
    path = at(name)
    ffmpeg("-i", src, *codec, path)
    with wave.open(src) as w:
        return compare(tool, path, channels=w.getnchannels(), skip=skip)


def seeks(tool, name):
    return True, sh(tool, "seek", at(name)).strip()


def frames(b):
    """The Layer III frames in `b`: where each is, its version, its size."""
    kbps = {3: [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320], 2: [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160]}
    i, head = 0, None
    while i + 4 < len(b):
        if b[i] == 0xFF and b[i + 1] & 0xE6 == 0xE2 and (head is None or b[i + 1] == head):
            head = b[i + 1]
            v = head >> 3 & 3
            hz = [44100, 48000, 32000][b[i + 2] >> 2 & 3] >> (0 if v == 3 else 1 if v == 2 else 2)
            size = (144 if v == 3 else 72) * kbps[3 if v == 3 else 2][b[i + 2] >> 4] * 1000 // hz + (b[i + 2] >> 1 & 1)
            yield i, v, size
            i += size
        else:
            i += 1


def intensity(tool, name, src, ext):
    """An MP3 with its joint stereo bits changed in every frame: other
    encoders' intensity stereo, which LAME never writes. ffmpeg must make the
    same of it.

    MPEG-2's right channel then has its own kind of scale factors, the
    positions: there it is given some, and no sound. Not the ones the
    standard calls illegal, or 7, or past 15: ffmpeg, mpg123 and minimp3 each
    take those their own way (this decoder does what minimp3 does)."""
    path = at(name)
    b = bytearray(open(src, "rb").read())
    rng = np.random.default_rng(ext)
    get = lambda p, k: int.from_bytes(b[p // 8 : p // 8 + 4], "big") >> 32 - p % 8 - k & (1 << k) - 1

    def put(p, k, val):
        shift = 32 - p % 8 - k
        w = int.from_bytes(b[p // 8 : p // 8 + 4], "big") & ~(((1 << k) - 1) << shift) | val << shift
        b[p // 8 : p // 8 + 4] = w.to_bytes(4, "big")

    n = 0
    data = []  # where in the file each byte of the frames' data is
    for i, v, size in frames(b):
        n += 1
        if v != 3 and n == 1:
            continue  # the Info frame
        b[i + 3] = b[i + 3] & 0x0F | 0x40 | ext << 4
        if v == 3:
            continue
        side = (i + 4) * 8
        start = (len(data) - get(side, 8)) * 8 + get(side + 10, 12)
        data += range(i + 4 + 17, i + size)
        right = side + 73
        kind = 0 if not get(right + 38, 1) or get(right + 39, 2) != 2 else 1 if get(right + 41, 1) else 2
        which = n % 3
        c, bits = [(4 * 36 + 3 * 6 + 3, (4, 3, 2, 0)), (180 + 2 * 16 + 3 * 4 + 1, (2, 3, 1, 0)), (244 + 3 * 3 + 2, (3, 2, 0, 0))][which]
        counts = [[(7, 7, 7, 0), (6, 6, 6, 3), (8, 8, 5, 0)], [(6, 15, 12, 0), (6, 12, 9, 6), (6, 18, 9, 0)], [(12, 12, 12, 0), (12, 9, 9, 6), (15, 12, 9, 0)]][kind][which]
        need = sum(x * y for x, y in zip(bits, counts))
        # Only over the channel's own bits: the next may be another frame's.
        if start < 0 or get(right, 12) < need:
            c = need = 0
        else:
            p = start
            for size_, count in zip(bits, counts):
                legal = [x for x in range((1 << size_) - 1) if x != 7]
                for _ in range(count if size_ else 0):
                    val = int(rng.choice(legal))
                    for k in range(size_):
                        byte, bit = data[p // 8], 7 - p % 8
                        b[byte] = b[byte] & ~(1 << bit) | (val >> size_ - 1 - k & 1) << bit
                        p += 1
        put(right, 12, need), put(right + 12, 9, 0), put(right + 29, 9, c * 2 + (n // 3 & 1))
    open(path, "wb").write(b)
    ok, what = compare(tool, path)
    return ok and n > 50, f"{what} ({n} frames)"


def libvorbis(tool, name, src, *codec):
    """Against Vorbis's own decoder, to its 16 bits: what ffmpeg's decoder
    makes of ffmpeg's encoder's files isn't what libvorbis does."""
    path = at(name)
    ffmpeg("-i", src, *codec, path)
    a = ours(tool, path)
    sh("oggdec", "-Q", "-b", "16", "-R", "-o", path + ".ref", path)
    b = np.fromfile(path + ".ref", "<i2") / 2**15
    if len(a) != len(b):
        return False, f"{len(a)} samples, libvorbis {len(b)}"
    peak = db(np.abs(np.clip(a, -1, 1 - 2**-15) - b).max())
    return peak < -90, f"peak {peak:.1f} dB (16 bits' rounding)"


def spectrum_error(a, b, rate, top):
    """How far apart two sounds are below `top` Hz."""
    n = min(len(a), len(b))
    w = np.hanning(n)
    f = np.fft.rfft((a[:n] - b[:n]) * w)
    f = f[: int(top / rate * n)]
    return db(np.sqrt(2 * np.sum(np.abs(f) ** 2)) / n)


def render(tool, name, src, rate, channels):
    """To 48 kHz, stereo, 16 bits, as the mixer gets it."""
    sh(tool, "render", src, at(name))
    a = np.fromfile(at(name), "<i2").reshape(-1, 2) / 2**15
    a3, s = 0.41421356, 0.29289322  # 1 and 0.7071, over their sum
    mix = {1: "c0=c0|c1=c0", 2: "c0=c0|c1=c1", 3: "c0=0.58578644*c0+0.41421356*c2|c1=0.58578644*c1+0.41421356*c2",
           6: f"c0={a3}*c0+{s}*c2+{s}*c4|c1={a3}*c1+{s}*c2+{s}*c5",
           8: "|".join(f"c{i}={1 / 3.1213203}*c{i}+{0.70710678 / 3.1213203}*c2+{0.70710678 / 3.1213203}*c{4 + i}+{0.70710678 / 3.1213203}*c{6 + i}" for i in (0, 1))}[channels]
    ffmpeg("-i", src, "-af", f"pan=stereo|{mix},aresample=48000:filter_size=256:phase_shift=12:cutoff=0.97:linear_interp=1:internal_sample_fmt=dblp", "-f", "f32le", at(name + ".ref"))
    b = np.fromfile(at(name + ".ref"), "<f4").reshape(-1, 2).astype(np.float64)
    if abs(len(a) - len(b)) > 64:
        return False, f"{len(a)} frames, ffmpeg {len(b)}"
    if rate == 48000 and channels <= 2:
        n = min(len(a), len(b))
        d = db(np.abs(a[:n] - b[:n]).max())
        return d < -90, f"peak {d:.1f} dB (16 bits' rounding)"
    e = max(spectrum_error(a[:, c], b[:, c], 48000, min(18000, rate * 0.4)) for c in range(2))
    return e < -84, f"{e:.1f} dB below {min(18000, rate * 0.4) / 1000:.1f} kHz"


def fuzz(tool, seed, count, files):
    out = subprocess.run([tool, "fuzz", str(seed), str(count), *files], capture_output=True, text=True, timeout=900, cwd=work,
                         env={**os.environ, "TMPDIR": work})
    return out.returncode == 0, (out.stdout + out.stderr[-600:]).strip()


def main():
    what = sys.argv[1] if len(sys.argv) > 1 else "all"
    target = at("target")
    subprocess.run(["cargo", f"+{TOOLCHAIN}", "build", "--quiet", "--manifest-path", os.path.join(HERE, "Cargo.toml"), "--target-dir", target], check=True, cwd=work)
    tool = os.path.join(target, "debug", "audiotest")
    pool = cf.ThreadPoolExecutor(os.cpu_count())
    rates = [8000, 11025, 12000, 16000, 22050, 24000, 32000, 44100, 48000]
    layouts = [(r, c) for r in rates + [96000, 192000] for c in (1, 2)] + [(44100, 6), (48000, 3), (48000, 8)]
    src = dict(zip(layouts, pool.map(lambda rc: source(*rc), layouts)))

    cover = at("cover.jpg")
    ffmpeg("-f", "lavfi", "-i", "testsrc2=size=300x300:rate=1", "-frames:v", 1, cover)
    ffmpeg("-i", cover, at("cover.png"))
    meta = ["-metadata", "title=Prüfton Nr. 1", "-metadata", "artist=The Testers", "-metadata", "album=Swarm"]

    jobs = []  # (name, future)
    add = lambda name, f, *a, **kw: jobs.append((name, pool.submit(f, tool, *a, **kw)))
    for coding, ext in [("u8", ""), ("s16le", ""), ("s24le", ""), ("s32le", ""), ("f32le", ""), ("f64le", ""), ("alaw", ""), ("mulaw", "")]:
        for rc in [(8000, 1), (44100, 2)]:
            # (Floating point is rounded, and ffmpeg's halves go another way.)
            add(f"wav {coding} {rc}", close if coding[0] == "f" else exact, f"{coding}_{rc[0]}.wav", src[rc], "-c:a", "pcm_" + coding)
    add("wav 5.1", exact, "six.wav", src[44100, 6], "-c:a", "pcm_s16le")
    for fmt, bits in [("s16", 16), ("s32", 24)]:
        for rc in [(8000, 1), (11025, 2), (22050, 1), (44100, 1), (44100, 2), (48000, 2), (96000, 2), (192000, 2), (44100, 6), (48000, 3), (48000, 8)]:
            add(f"flac {bits}-bit {rc}", exact, f"f{bits}_{rc[0]}_{rc[1]}.flac", src[rc], "-c:a", "flac", "-sample_fmt", fmt, "-compression_level", 5 if bits == 16 else 12)
    for size in (256, 1000, 16384):
        add(f"flac blocks of {size}", exact, f"fb{size}.flac", src[44100, 2], "-c:a", "flac", "-sample_fmt", "s16", "-frame_size", size, "-lpc_type", "cholesky")
    add("flac fixed predictors", exact, "ffixed.flac", src[44100, 2], "-c:a", "flac", "-sample_fmt", "s16", "-lpc_type", "fixed")
    for r in rates:
        for c in (1, 2):
            add(f"mp3 vbr ({r}, {c})", close, f"v_{r}_{c}.mp3", src[r, c], "-c:a", "libmp3lame", "-q:a", 2)
            low, high = (32, 320) if r >= 32000 else (16, 160) if r >= 16000 else (16, 64)
            add(f"mp3 {low}k ({r}, {c})", close, f"l_{r}_{c}.mp3", src[r, c], "-c:a", "libmp3lame", "-b:a", f"{low * c if low * c != 32 or r >= 16000 else 32}k")
            add(f"mp3 {high}k ({r}, {c})", close, f"h_{r}_{c}.mp3", src[r, c], "-c:a", "libmp3lame", "-b:a", f"{high}k", "-joint_stereo", 0)
            add(f"vorbis q4 ({r}, {c})", close, f"o_{r}_{c}.ogg", src[r, c], "-c:a", "libvorbis", "-q:a", 4)
    add("mp3 no Xing header", close, "noxing.mp3", src[44100, 2], "-c:a", "libmp3lame", "-b:a", "128k", "-write_xing", 0)
    # (It says its delay is 0: ffmpeg still drops a decoder's.)
    add("mp3 libshine", close, "shine.mp3", src[44100, 2], "-c:a", "libshine", "-b:a", "128k", skip=2 * 529)
    for q in (-1, 0, 7, 10):
        add(f"vorbis q{q}", close, f"oq{q}.ogg", src[44100, 2], "-c:a", "libvorbis", "-q:a", q)
    for rc in [(44100, 6), (48000, 3), (48000, 8), (96000, 2), (192000, 2)]:
        add(f"vorbis {rc}", close, f"o_{rc[0]}_{rc[1]}.ogg", src[rc], "-c:a", "libvorbis", "-q:a", 5)
    add("vorbis, ffmpeg's encoder", libvorbis, "offm.ogg", src[44100, 2], "-c:a", "vorbis", "-strict", "-2", "-q:a", 5)
    for name, args in [("t.mp3", ["-c:a", "libmp3lame", "-id3v2_version", 3, "-map", 0, "-map", 1, "-c:v", "copy"]),
                       ("t.flac", ["-c:a", "flac", "-sample_fmt", "s16", "-map", 0, "-map", 1, "-c:v", "copy", "-disposition:v", "attached_pic"])]:
        add(f"tags {name}", tagged, name, src[44100, 2], cover, meta + args)
    add("tags t.ogg", tagged, "t.ogg", src[44100, 2], None, meta + ["-c:a", "libvorbis"])
    add("tags t.wav", tagged, "t.wav", src[44100, 2], None, meta + ["-c:a", "pcm_s16le"])
    report(jobs)

    jobs2 = []
    add = lambda name, f, *a: jobs2.append((name, pool.submit(f, tool, *a)))
    for r in (44100, 48000, 22050, 24000):
        for ext in (1, 3):
            add(f"mp3 intensity{' and ms' if ext & 2 else ''} ({r})", intensity, f"i{ext}_{r}.mp3", at(f"l_{r}_2.mp3"), ext)
    for name in ["s16le_44100.wav", "f16_44100_2.flac", "fb256.flac", "f24_96000_2.flac", "ffixed.flac", "v_44100_2.mp3", "l_44100_1.mp3", "l_8000_1.mp3",
                 "l_22050_2.mp3", "noxing.mp3", "o_44100_2.ogg", "o_8000_1.ogg", "oq-1.ogg", "oq10.ogg", "o_44100_6.ogg", "offm.ogg"]:
        add(f"seek {name}", seeks, name)
    for rc in layouts:
        add(f"48 kHz from {rc}", render, f"r_{rc[0]}_{rc[1]}.s16", src[rc], *rc)
    report(jobs2)

    jobs3 = []
    add = lambda name, f, *a: jobs3.append((name, pool.submit(f, tool, *a)))
    if what != "quick":
        # Short ones, so that the headers get their share of the damage.
        cut = at("cut_44100_2.wav")
        ffmpeg("-i", src[44100, 2], "-t", 1, "-c:a", "pcm_s16le", cut)
        small = {
            "z.mp3": ["-i", cover, "-map", 0, "-map", 1, "-c:v", "copy", "-c:a", "libmp3lame", "-q:a", 4, *meta], "zl.mp3": ["-ar", 22050, "-c:a", "libmp3lame", "-b:a", "32k"],
            "z.flac": ["-i", at("cover.png"), "-map", 0, "-map", 1, "-c:v", "copy", "-disposition:v", "attached_pic", "-c:a", "flac", *meta], "z.ogg": ["-c:a", "libvorbis", "-q:a", 3, *meta],
            "zf.ogg": ["-c:a", "vorbis", "-strict", "-2"], "z.wav": ["-c:a", "pcm_s24le", *meta], "zi.flac": ["-ac", 1, "-c:a", "flac"],
        }
        for name, args in small.items():
            ffmpeg("-i", cut, *args, at(name))
        intensity(tool, "zi.mp3", at("zl.mp3"), 3)
        ffmpeg("-i", cover, "-vf", "scale=90:90", at("zc.png"))
        ffmpeg("-i", cover, "-vf", "scale=90:90", "-pix_fmt", "yuvj420p", at("zc.jpg"))
        ffmpeg("-i", cover, "-vf", "scale=64:64", "-pix_fmt", "yuvj444p", at("zd.jpg"))
        files = [at(n) for n in [*small, "zi.mp3", "zc.png", "zc.jpg", "zd.jpg"]]
        rounds = 40 if what == "fuzz" else 8
        for seed in range(rounds):
            add(f"damaged files, seed {seed}", fuzz, seed + 1, 150, files)
    report(jobs3)
    print(f"{passed} passed, {failed} failed ({work})")
    sys.exit(failed != 0)


def tagged(tool, name, src, cover, args):
    path = at(name)
    ffmpeg("-i", src, *(["-i", cover] if cover else []), *args, path)
    out = sh(tool, "info", path)
    ok = 'title="Prüfton Nr. 1" artist="The Testers" album="Swarm"' in out
    size = os.path.getsize(cover) if cover else 0
    return ok and out.strip().endswith(f"cover={size}"), out.strip().split("\n")[-1]


passed = failed = 0


def report(jobs):
    global passed, failed
    for name, f in jobs:
        try:
            ok, text = f.result()
        except Exception as e:
            ok, text = False, str(e)
        passed, failed = passed + ok, failed + (not ok)
        print(f"{'ok  ' if ok else 'FAIL'} {name}: {text}", flush=True)


main()
