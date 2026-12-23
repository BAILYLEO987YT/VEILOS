#!/usr/bin/env python3
"""make_pdfs.py OUTDIR -- the PDFs run.py tests with.

Most are written here by hand, a feature at a time, so that each part of the
reader has something that uses it. Where they're installed, reportlab,
Ghostscript, qpdf, LibreOffice and Chromium add files as real programs write
them: embedded subsets, object streams, encryption.
"""
import glob
import io
import os
import random
import re
import shutil
import subprocess
import sys
import zlib

out = sys.argv[1]
os.makedirs(out, exist_ok=True)
HERE = os.path.dirname(os.path.abspath(__file__))
FONTS = os.path.join(HERE, "../../storage/FONTS")
random.seed(1)


def b(s):
    return s if isinstance(s, bytes) else s.encode("latin-1")


def stream(d, data):
    data = b(data)
    return b(f"<<{d}/Length {len(data)}>>stream\n") + data + b"\nendstream"


class Pdf:
    def __init__(self):
        self.objs = [None, None]
        self.pages = []

    def add(self, o):
        self.objs.append(b(o))
        return len(self.objs)

    def page(self, content, resources="", box="0 0 400 400", extra=""):
        c = self.add(content if b(content).startswith(b"<<") else stream("", content))
        self.pages.append(self.add(f"<</Type/Page/Parent 2 0 R/MediaBox[{box}]/Resources<<{resources}>>/Contents {c} 0 R{extra}>>"))

    def bytes(self, root=""):
        self.objs[0] = b(f"<</Type/Catalog/Pages 2 0 R{root}>>")
        self.objs[1] = b(f"<</Type/Pages/Count {len(self.pages)}/Kids[{' '.join(f'{p} 0 R' for p in self.pages)}]>>")
        o, off = b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n", []
        for i, x in enumerate(self.objs):
            off.append(len(o))
            o += b(f"{i + 1} 0 obj\n") + x + b"\nendobj\n"
        xref = len(o)
        o += b(f"xref\n0 {len(off) + 1}\n0000000000 65535 f \n") + b"".join(b(f"{x:010} 00000 n \n") for x in off)
        return o + b(f"trailer\n<</Size {len(off) + 1}/Root 1 0 R>>\nstartxref\n{xref}\n%%EOF\n")

    def save(self, name, root=""):
        write(name, self.bytes(root))


def write(name, data):
    with open(os.path.join(out, name), "wb") as f:
        f.write(data)


def base_fonts():
    p = Pdf()
    names = ["Helvetica", "Helvetica-Bold", "Helvetica-Oblique", "Helvetica-BoldOblique", "Times-Roman", "Times-Bold", "Times-Italic",
             "Times-BoldItalic", "Courier", "Courier-Bold", "Courier-Oblique", "Courier-BoldOblique"]
    res = "/Font<<" + "".join(f"/F{i}<</Type/Font/Subtype/Type1/BaseFont/{n}/Encoding/WinAnsiEncoding>>" for i, n in enumerate(names))
    res += "/S<</Type/Font/Subtype/Type1/BaseFont/Symbol>>/Z<</Type/Font/Subtype/Type1/BaseFont/ZapfDingbats>>"
    res += "/D<</Type/Font/Subtype/Type1/BaseFont/Helvetica/Encoding<</Differences[65/Aacute/ccedilla 67/Euro/germandbls]>>>>>>"
    c = "BT 14 TL 1 0 0 1 20 370 Tm\n" + "".join(f"/F{i} 12 Tf (The quick brown fox, {n} \\(0123\\) \\251 \\344) Tj T*\n" for i, n in enumerate(names))
    c += "/S 14 Tf 18 TL (abcdefg ABCDEFG \\245 \\345 \\336) Tj T* /Z 14 Tf (abcdefg 12345 !\"#$) Tj T* /D 14 Tf (ABCD) Tj T*\n"
    c += "/F0 10 Tf 3 Tc (Character spacing) Tj T* 0 Tc 10 Tw (Word spacing is here) Tj T* 0 Tw 150 Tz (Stretched) Tj 100 Tz ( and ) Tj 5 Ts (raised) Tj 0 Ts T*\n"
    c += "[(K)120(erned)-500(and gapped)] TJ ET\n"
    c += "BT /F1 40 Tf 1 Tr 1 0 0 RG 20 60 Td (Outline) Tj ET BT /F1 40 Tf 2 Tr 0 0 1 rg 200 60 Td (Both) Tj ET\n"
    c += "q BT /F1 40 Tf 7 Tr 20 15 Td (Clipped) Tj ET 0 1 0 rg 0 0 100 50 re f 1 0 1 rg 100 0 100 50 re f Q\n"
    c += "BT 0 Tr 0 g /F4 14 Tf .866 .5 -.5 .866 250 10 Tm (Turned thirty degrees) Tj ET\n"
    p.page(c, res)
    p.save("base-fonts.pdf")


def paths():
    p = Pdf()
    c = ""
    for i in range(3):
        c += f"q {i} J {i} j 12 w 20 {330 - i * 50} m 60 {370 - i * 50} l 100 {330 - i * 50} l S 0 g 4 w [10 6] 0 d 120 {340 - i * 50} m 200 {340 - i * 50} l S [0 8] 0 d 120 {360 - i * 50} m 200 {360 - i * 50} l S Q\n"
    c += "q 1 0 0 rg 0 0 1 RG 3 w 230 320 m 260 390 290 250 320 330 c 340 380 l h B Q\n"
    c += "q 0 .6 0 rg 360 380 m 340 320 l 390 360 l 330 360 l 380 320 l h f Q q 0 .6 0 rg 360 310 m 340 250 l 390 290 l 330 290 l 380 250 l h f* Q\n"
    c += "q 220 200 m 320 200 l 270 290 l h W n 1 .8 0 rg 200 180 200 60 re f 0 .5 .5 rg 200 240 200 60 re f Q\n"
    c += "q 20 140 100 40 re 40 150 60 20 re W* n .5 .2 .7 rg 0 100 400 100 re f Q\n"
    c += "".join(f"q {w} w 20 {120 - i * 9} m 150 {120 - i * 9} l S {160 + i * 12} 60 m {160 + i * 12} 130 l S Q\n" for i, w in enumerate([0, .1, .25, .5, 1, 1.5, 2, 3]))
    c += "q .3 w " + "".join(f"{20 + i * 5} 10 m {60 + i * 5} 50 l S\n" for i in range(20)) + "Q\n"
    c += "q 3 0 0 .5 0 0 cm 4 w 70 50 30 60 re S Q q 1 w 260 60 m 380 170 l S 1 j 8 w 300 30 m 310 60 l 320 30 l S 2 M 0 j 340 30 m 345 60 l 350 30 l S 20 M 0 j 370 30 m 375 60 l 380 30 l S Q\n"
    p.page(c)
    # Rotation, crop, user units.
    for r in (90, 180, 270):
        p.page("1 0 0 rg 60 60 80 20 re f 0 0 1 RG 2 w 60 60 200 100 re S BT /F 20 Tf 70 100 Td (Rotate) Tj ET", "/Font<</F<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>>>", "0 0 300 200", f"/Rotate {r}/CropBox[40 40 280 180]")
    p.page("0 .5 0 rg 10 10 50 30 re f", "", "0 0 100 70", "/UserUnit 3")
    p.save("paths.pdf")


def fn2(a, z, n=1):
    return f"<</FunctionType 2/Domain[0 1]/C0[{a}]/C1[{z}]/N {n}>>"


def colors():
    p = Pdf()
    ps = p.add(stream("/FunctionType 4/Domain[0 1]/Range[0 1 0 1 0 1 0 1]", "{dup 0.5 gt {1 exch sub} if 2 mul dup 0.3 mul exch 0 exch 0.1}"))
    ps2 = p.add(stream("/FunctionType 4/Domain[0 1 0 1]/Range[0 1 0 1 0 1]", "{2 copy mul 3 1 roll 360 mul sin abs exch}"))
    sampled = p.add(stream("/FunctionType 0/Domain[0 1]/Range[0 1 0 1 0 1]/Size[4]/BitsPerSample 8", bytes([255, 0, 0, 255, 255, 0, 0, 255, 0, 0, 0, 255])))
    icc = p.add(stream("/N 3/Alternate/DeviceRGB", "x"))
    stitch = f"<</FunctionType 3/Domain[0 1]/Bounds[.3 .6]/Encode[0 1 1 0 0 1]/Functions[{fn2('1 0 0', '1 1 0')}{fn2('0 0 1', '1 1 0')}{fn2('0 0 1', '1 1 1', 2)}]>>"
    res = "/ColorSpace<<"
    res += f"/Sep[/Separation/Spot/DeviceCMYK {ps} 0 R]/Lab[/Lab<</WhitePoint[.9505 1 1.089]/Range[-100 100 -100 100]>>]/Icc[/ICCBased {icc} 0 R]"
    res += f"/Ix[/Indexed/DeviceRGB 3<ff000000ff000000ffffff00>]/DN[/DeviceN[/A/B]/DeviceRGB {ps2} 0 R]/Cal[/CalRGB<</WhitePoint[.95 1 1.09]>>]>>"
    ax = f"/ShadingType 2/ColorSpace/DeviceRGB/Function {stitch}"
    res += f"/Shading<</A<<{ax}/Coords[20 0 180 0]>>/B<<{ax}/Coords[60 0 140 40]/Extend[true true]>>"
    res += f"/R<</ShadingType 3/ColorSpace/DeviceRGB/Coords[80 80 5 80 80 40]/Function {sampled} 0 R>>/C<</ShadingType 3/ColorSpace/DeviceRGB/Coords[40 50 10 140 50 30]/Extend[true true]/Function {fn2('1 .5 0', '0 .2 .6')}>>"
    res += f"/F<</ShadingType 1/ColorSpace/DeviceRGB/Domain[0 1 0 1]/Matrix[80 0 20 60 0 0]/Function {ps2} 0 R>>>>"
    res += f"/Pattern<</P<</PatternType 2/Shading<<{ax}/Coords[0 0 400 0]>>>>>>"
    c = ""
    for i in range(8):
        v = i / 7
        x = 10 + i * 24
        c += f"{v} g {x} 370 20 20 re f {v} 0 {1 - v} rg {x} 345 20 20 re f {v} 0 0 0 k {x} 320 20 20 re f 0 {v} 0 0 k {x} 295 20 20 re f 0 0 {v} 0 k {x} 270 20 20 re f 0 0 0 {v} k {x} 245 20 20 re f "
        c += f"{v} {v} 0 0 k {x + 200} 370 20 20 re f {v / 2} {1 - v} {v} .1 k {x + 200} 345 20 20 re f /Sep cs {v} scn {x + 200} 320 20 20 re f /Lab cs {v * 100} {60 - v * 120} {v * 80 - 40} scn {x + 200} 295 20 20 re f "
        c += f"/Ix cs {i % 4} sc {x + 200} 270 20 20 re f /DN cs {v} {1 - v} scn {x + 200} 245 20 20 re f /Icc cs {v} .5 0 sc {x} 220 20 20 re f /Cal cs {v} .5 0 sc {x + 200} 220 20 20 re f\n"
    c += "q 0 180 200 30 re W n 1 0 0 1 0 0 cm /A sh Q q 1 0 0 1 200 170 cm 0 0 190 45 re W n /B sh Q q /R sh Q q 1 0 0 1 180 40 cm 0 0 200 110 re W n /C sh Q q 1 0 0 1 10 5 cm /F sh Q\n"
    c += "/Pattern cs /P scn 150 5 m 180 45 l 390 5 l h f BT /F 30 Tf ET"
    p.page(c, res)
    p.save("colors.pdf")


def png_rows(rows, bpp, kinds):
    """PNG-filtered rows (bytes), each with the next of `kinds`."""
    o, prev = b"", bytes(len(rows[0]))
    for i, r in enumerate(rows):
        k = kinds[i % len(kinds)]
        line = bytearray()
        for j, v in enumerate(r):
            a = r[j - bpp] if j >= bpp else 0
            u = prev[j]
            c = prev[j - bpp] if j >= bpp else 0
            pa = min((abs(u - c), 0, a), (abs(a - c), 1, u), (abs(a + u - 2 * c), 2, c))[2]
            line.append((v - [0, a, u, (a + u) // 2, pa][k]) & 255)
        o += bytes([k]) + bytes(line)
        prev = r
    return o


def lzw(data):
    """LZW as PDF has it (early change)."""
    table, code, bits, n, hold, o = {bytes([i]): i for i in range(256)}, 258, 9, 0, 0, bytearray()

    def put(v):
        nonlocal hold, n
        hold = hold << bits | v
        n += bits
        while n >= 8:
            o.append(hold >> (n - 8) & 255)
            n -= 8
        hold &= (1 << n) - 1
    put(256)
    w = b""
    for x in data:
        x = bytes([x])
        if w + x in table:
            w += x
            continue
        put(table[w])
        table[w + x] = code
        code += 1
        if code >= 1 << bits and bits < 12:
            bits += 1
        if code >= 4094:
            put(256)
            table, code, bits = {bytes([i]): i for i in range(256)}, 258, 9
        w = x
    put(table[w])
    put(257)
    if n:
        o.append(hold << (8 - n) & 255)
    return bytes(o)


def photo(w, h):
    return [bytes(v for x in range(w) for v in ((x * 255 // w), (y * 255 // h), (x * y) % 256)) for y in range(h)]


def images():
    import base64
    p = Pdf()
    w, h = 61, 47
    rgb = photo(w, h)
    raw = b"".join(rgb)
    gray = [bytes((x * 4 + y * 2) % 256 for x in range(w)) for y in range(h)]
    bw = [bytes(int("".join("1" if (x // 5 + y // 5) % 2 else "0" for x in range(i, i + 8)), 2) for i in range(0, 64, 8)) for y in range(h)]
    d = f"/Type/XObject/Subtype/Image/Width {w}/Height {h}"
    im = {}
    im["Flate"] = stream(d + "/ColorSpace/DeviceRGB/BitsPerComponent 8/Filter/FlateDecode", zlib.compress(raw))
    im["Png"] = stream(d + f"/ColorSpace/DeviceRGB/BitsPerComponent 8/Filter/FlateDecode/DecodeParms<</Predictor 15/Colors 3/Columns {w}>>", zlib.compress(png_rows(rgb, 3, [0, 1, 2, 3, 4])))
    tiff = b"".join(bytes((r[i] - (r[i - 3] if i >= 3 else 0)) & 255 for i in range(len(r))) for r in rgb)
    im["Lzw"] = stream(d + f"/ColorSpace/DeviceRGB/BitsPerComponent 8/Filter[/ASCII85Decode/LZWDecode]/DecodeParms[null<</Predictor 2/Colors 3/Columns {w}>>]", base64.a85encode(lzw(tiff)) + b"~>")
    im["Hex"] = stream(d + "/ColorSpace/DeviceGray/BitsPerComponent 8/Filter/AHx", b"".join(gray).hex().encode() + b">")
    rl = b"".join(bytes([len(r) - 1]) + r for r in gray) + b"\x80"
    im["Run"] = stream(d + "/ColorSpace/DeviceGray/BitsPerComponent 8/Filter/RunLengthDecode/Decode[1 0]", rl)
    im["Bw"] = stream(d + "/ColorSpace/DeviceGray/BitsPerComponent 1", b"".join(bw))
    im["Ix"] = stream(d + "/ColorSpace[/Indexed/DeviceRGB 3<ff000000ff000000ffffff00>]/BitsPerComponent 2", b"".join(bytes(random.randrange(256) for _ in range((w * 2 + 7) // 8)) for _ in range(h)))
    im["Cmyk"] = stream(d + "/ColorSpace/DeviceCMYK/BitsPerComponent 8/Filter/FlateDecode", zlib.compress(b"".join(bytes([x * 4 % 256, y * 5 % 256, 0, (x + y) % 128]) for y in range(h) for x in range(w))))
    im["Sixteen"] = stream(d + "/ColorSpace/DeviceGray/BitsPerComponent 16/Filter/FlateDecode", zlib.compress(b"".join((x * 1000 + y * 100).to_bytes(2, "big") for y in range(h) for x in range(w))))
    im["Key"] = stream(d + "/ColorSpace/DeviceGray/BitsPerComponent 8/Mask[100 180]", b"".join(gray))
    im["Stencil"] = stream(d + "/ImageMask true/BitsPerComponent 1", b"".join(bw))
    soft = p.add(stream("/Type/XObject/Subtype/Image/Width 30/Height 30/ColorSpace/DeviceGray/BitsPerComponent 8", bytes(min(255, x * 9) for y in range(30) for x in range(30))))
    im["Soft"] = stream(d + f"/ColorSpace/DeviceRGB/BitsPerComponent 8/SMask {soft} 0 R", raw)
    hard = p.add(im["Stencil"])
    im["Hard"] = stream(d + f"/ColorSpace/DeviceRGB/BitsPerComponent 8/Mask {hard} 0 R", raw)
    im["Big"] = stream("/Type/XObject/Subtype/Image/Width 400/Height 400/ColorSpace/DeviceGray/BitsPerComponent 1/Filter/FlateDecode",
                       zlib.compress(b"".join(bytes(255 if ((x * 8 - 200) ** 2 + (y - 200) ** 2) // 900 % 2 else 0 for x in range(50)) for y in range(400))))
    try:
        from PIL import Image
        pic = Image.frombytes("RGB", (w, h), raw).resize((200, 150))
        for name, mode, kw in (("Jpeg", "RGB", {}), ("Prog", "RGB", {"progressive": True}), ("JGray", "L", {}), ("JCmyk", "CMYK", {})):
            f = io.BytesIO()
            pic.convert(mode).save(f, "JPEG", quality=90, **kw)
            cs = {"RGB": "/DeviceRGB", "L": "/DeviceGray", "CMYK": "/DeviceCMYK/Decode[1 0 1 0 1 0 1 0]"}[mode]
            im[name] = stream(f"/Type/XObject/Subtype/Image/Width 200/Height 150/ColorSpace{cs}/BitsPerComponent 8/Filter/DCTDecode", f.getvalue())
        # Fax pictures, out of TIFF files.
        fax = Image.frombytes("1", (64, h), b"".join(bw)).resize((200, 150))
        for name, how, k in (("G4", "group4", -1), ("G3", "group3", 0)):
            f = io.BytesIO()
            fax.save(f, "TIFF", compression=how)
            tags = Image.open(io.BytesIO(f.getvalue())).tag_v2
            data = b"".join(f.getvalue()[a:a + n] for a, n in zip(tags[273], tags[279]))
            if tags.get(266, 1) == 2:
                data = bytes(int(f"{v:08b}"[::-1], 2) for v in data)
            # A strip each for some rows: one strip is a picture.
            im[name] = stream(f"/Type/XObject/Subtype/Image/Width 200/Height 150/ColorSpace/DeviceGray/BitsPerComponent 1/Filter/CCITTFaxDecode/DecodeParms<</K {k}/Columns 200/Rows 150/BlackIs1 {'true' if tags[262] == 1 else 'false'}>>", data)
            assert len(tags[273]) == 1
    except ImportError:
        print("no Pillow: no JPEGs")
    refs = {k: p.add(v) for k, v in im.items()}
    c = ".8 1 .9 rg 0 0 400 400 re f .2 .2 .8 rg\n"
    for i, k in enumerate(im):
        c += f"q 84 0 0 64 {12 + i % 4 * 96} {325 - i // 4 * 75} cm /{k} Do Q\n"
    c += "q 40 20 -20 40 350 20 cm /Flate Do Q q 30 0 0 -30 60 40 cm /Jpeg Do Q\n" if "Jpeg" in im else ""
    c += "q 25 0 0 25 5 5 cm BI /W 4 /H 4 /BPC 8 /CS /G ID " + "".join(chr(33 + i * 5) for i in range(16)) + "\nEI Q\n"
    p.page(c, "/XObject<<" + "".join(f"/{k} {v} 0 R" for k, v in refs.items()) + ">>")
    p.save("images.pdf")


def transparency():
    p = Pdf()
    modes = "Normal Multiply Screen Overlay Darken Lighten ColorDodge ColorBurn HardLight SoftLight Difference Exclusion Hue Saturation Color Luminosity".split()
    states = "".join(f"/{m}<</BM/{m}>>" for m in modes) + "/Half<</ca .5/CA .5>>/Full<</ca 1/CA 1/BM/Normal/SMask/None>>"
    group = p.add(stream("/Type/XObject/Subtype/Form/BBox[0 0 100 100]/Group<</S/Transparency/I true>>/Resources<<>>", "1 0 0 rg 0 0 60 60 re f 0 0 1 rg 30 30 60 60 re f"))
    grad = f"<</ShadingType 2/ColorSpace/DeviceGray/Coords[0 0 100 0]/Function {fn2('0', '1')}/Extend[true true]>>"
    lum = p.add(stream(f"/Type/XObject/Subtype/Form/BBox[0 0 400 400]/Group<</S/Transparency/CS/DeviceGray>>/Resources<</Shading<</S {grad}>>>>", "/S sh"))
    alpha = p.add(stream("/Type/XObject/Subtype/Form/BBox[0 0 400 400]/Group<</S/Transparency>>/Resources<</ExtGState<</H<</ca .5>>>>>>", "20 20 40 40 re f /H gs 40 40 50 50 re f"))
    states += f"/Lum<</SMask<</S/Luminosity/G {lum} 0 R>>>>/Alp<</SMask<</S/Alpha/G {alpha} 0 R>>>>"
    c = ""
    for i, m in enumerate(modes):
        x, y = 10 + i % 4 * 97, 330 - i // 4 * 65
        c += f"q /Full gs .9 .6 .2 rg {x} {y} 60 40 re f .2 .7 .5 rg {x + 20} {y + 20} 20 40 re f /{m} gs .3 .4 .8 rg {x + 30} {y + 10} 55 30 re f .7 g {x + 45} {y + 25} 20 30 re f Q\n"
    c += "0 0 0 RG 5 w 0 60 m 400 60 l S q /Half gs 1 0 0 1 10 10 cm /G Do Q q 1 0 0 1 100 10 cm /G Do Q\n"
    c += "q 1 0 0 1 200 5 cm /Lum gs 0 .4 .8 rg 0 0 95 100 re f Q q 1 0 0 1 300 5 cm /Alp gs .8 0 .4 rg 0 0 100 100 re f Q q /Half gs 1 0 0 rg 0 0 1 RG 10 w 150 20 60 60 re B Q\n"
    p.page(c, f"/ExtGState<<{states}>>/XObject<</G {group} 0 R>>")
    p.save("transparency.pdf")


def patterns():
    p = Pdf()
    t = "/Type/Pattern/PatternType 1/TilingType 1"
    a = p.add(stream(t + "/PaintType 1/BBox[0 0 20 20]/XStep 20/YStep 20/Resources<<>>", "1 0 0 rg 0 0 10 10 re f 0 0 1 rg 10 10 10 10 re f"))
    u = p.add(stream(t + "/PaintType 2/BBox[0 0 12 12]/XStep 12/YStep 12/Resources<<>>/Matrix[.7 .7 -.7 .7 0 0]", "6 0 m 12 6 l 6 12 l 0 6 l h f"))
    o = p.add(stream(t + "/PaintType 1/BBox[-5 -5 25 25]/XStep 20/YStep 20/Resources<<>>", "0 .5 0 RG 2 w 10 10 m 22 22 l S 10 10 m -2 -2 l S"))
    big = p.add(stream(t + "/PaintType 1/BBox[0 0 150 150]/XStep 150/YStep 150/Resources<<>>", ".9 .9 .5 rg 0 0 150 150 re f 0 0 0 RG 75 75 m 140 75 l S"))
    # A Type 3 font, one glyph coloured and one not.
    g1 = p.add(stream("", "1000 0 0 0 750 750 d1 0 0 750 750 re f"))
    g2 = p.add(stream("", "1000 0 d0 1 0 0 rg 0 0 m 375 750 l 750 0 l h f"))
    f3 = f"<</Type/Font/Subtype/Type3/FontBBox[0 0 750 750]/FontMatrix[.001 0 0 .001 0 0]/CharProcs<</sq {g1} 0 R/tr {g2} 0 R>>/Encoding<</Differences[97/sq/tr]>>/FirstChar 97/LastChar 98/Widths[1000 1000]/Resources<<>>>>"
    form = p.add(stream("/Type/XObject/Subtype/Form/BBox[0 0 50 50]/Matrix[1 .3 0 1 0 0]/Resources<<>>", "0 .3 .3 rg 0 0 80 30 re f 1 1 1 RG 5 5 m 45 25 l S"))
    c = f"/Pattern cs /A scn 10 210 180 180 re f /UC cs 0 .6 .6 /U scn 210 210 180 180 re f /Pattern cs /O scn 10 110 180 90 re f /B scn 200 100 190 100 re f\n"
    c += "0 0 .8 rg BT /T 30 Tf 20 60 Td (abab) Tj ET q 1 0 0 1 200 30 cm /X Do 1.5 0 0 1.5 80 0 cm /X Do Q\n"
    c += "/Pattern CS /A SCN 12 w 20 20 m 180 40 l S BT /H 60 Tf /Pattern cs /A scn 250 20 Td (Pat) Tj ET"
    p.page(c, f"/ColorSpace<</UC[/Pattern/DeviceRGB]>>/Pattern<</A {a} 0 R/U {u} 0 R/O {o} 0 R/B {big} 0 R>>/Font<</T {f3}/H<</Type/Font/Subtype/Type1/BaseFont/Helvetica-Bold>>>>/XObject<</X {form} 0 R>>")
    p.save("patterns.pdf")


def annotations():
    p = Pdf()
    ap = p.add(stream("/Type/XObject/Subtype/Form/BBox[0 0 100 20]/Resources<</Font<</F<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>>>>>", ".9 .9 1 rg 0 0 100 20 re f 0 g BT /F 12 Tf 4 5 Td (Field value) Tj ET"))
    on = p.add(stream("/Type/XObject/Subtype/Form/BBox[0 0 10 10]/Resources<<>>", "0 0 10 10 re S 0 0 m 10 10 l 0 10 m 10 0 l S"))
    off = p.add(stream("/Type/XObject/Subtype/Form/BBox[0 0 10 10]/Resources<<>>", "0 0 10 10 re S"))
    js = "/A<</S/JavaScript/JS(app.alert\\('no'\\))>>"
    a = f"/Annots[<</Type/Annot/Subtype/Widget/FT/Tx/Rect[50 300 250 340]/F 4/AP<</N {ap} 0 R>>{js}>>"
    a += f"<</Type/Annot/Subtype/Widget/FT/Btn/Rect[50 250 80 280]/F 4/AS/Yes/AP<</N<</Yes {on} 0 R/Off {off} 0 R>>>>>><</Type/Annot/Subtype/Widget/FT/Btn/Rect[100 250 130 280]/F 4/AS/Off/AP<</N<</Yes {on} 0 R/Off {off} 0 R>>>>>>"
    a += f"<</Type/Annot/Subtype/Widget/Rect[200 100 250 150]/F 2/AP<</N {on} 0 R>>>>]"
    g1, g2 = p.add("<</Type/OCG/Name(Shown)>>"), p.add("<</Type/OCG/Name(Hidden)>>")
    p.page("/OC /A BDC 0 .6 0 rg 50 50 50 50 re f EMC /OC /B BDC 1 0 0 rg 120 50 50 50 re f EMC 0 g 200 50 20 20 re f", f"/Properties<</A {g1} 0 R/B {g2} 0 R>>", extra=a)
    p.save("annotations.pdf", f"/OCProperties<</OCGs[{g1} 0 R {g2} 0 R]/D<</OFF[{g2} 0 R]>>>>/OpenAction<</S/Launch/F(calc.exe)>>")


def cjk():
    p = Pdf()

    def font(enc, order, base):
        kid = f"<</Type/Font/Subtype/CIDFontType0/BaseFont/{base}/CIDSystemInfo<</Registry(Adobe)/Ordering({order})/Supplement 2>>/DW 1000/FontDescriptor<</Type/FontDescriptor/FontName/{base}/Flags 4/Ascent 880/Descent -120>>>>"
        return f"<</Type/Font/Subtype/Type0/BaseFont/{base}/Encoding/{enc}/DescendantFonts[{kid}]>>"
    h = lambda s: s.encode("utf-16-be").hex()
    c = f"BT /G 24 Tf 20 350 Td <{h('中文文字 測試')}> Tj /K 24 Tf 0 -50 Td <{h('한국어 문장')}> Tj /J 24 Tf 0 -50 Td <{h('日本語のテキスト')}> Tj ET BT /V 24 Tf 350 380 Td <{h('縦書き文字')}> Tj ET"
    p.page(c, f"/Font<</G {font('UniGB-UCS2-H', 'GB1', 'STSong-Light')}/K {font('UniKS-UTF16-H', 'Korea1', 'HYSMyeongJo-Medium')}/J {font('UniJIS-UCS2-H', 'Japan1', 'HeiseiMin-W3')}/V {font('UniJIS-UCS2-V', 'Japan1', 'HeiseiMin-W3')}>>")
    p.save("cjk.pdf")


def damaged():
    good = open(os.path.join(out, "base-fonts.pdf"), "rb").read()
    write("bad-no-xref.pdf", good[:good.rindex(b"xref\n0")])
    write("bad-offsets.pdf", good.replace(b"%\xe2\xe3\xcf\xd3\n", b"%\xe2\xe3\xcf\xd3 a few more bytes\n"))
    write("bad-length.pdf", re.sub(rb"/Length (\d+)", b"/Length 7", good))
    write("bad-junk-before.pdf", b"HTTP/1.1 200 OK\r\n\r\n" + good)
    z = zlib.compress(b"0 0 1 rg 50 50 300 300 re f\n" + b"% padding %d\n" * 50 + bytes(random.randrange(32, 126) for _ in range(3000)).replace(b"(", b" ").replace(b"<", b" "))
    p = Pdf()
    p.page(stream("/Filter/FlateDecode", z[:len(z) // 2]))
    p.save("bad-flate.pdf")


def hostile():
    """What would take the machine's memory, stack or time if it were let."""
    p = Pdf()
    # A picture of 10000 x 10000 out of a few hundred kilobytes.
    big = p.add(stream("/Type/XObject/Subtype/Image/Width 10000/Height 10000/ColorSpace/DeviceRGB/BitsPerComponent 8/Filter/FlateDecode", zlib.compress(bytes(10000) * 30000, 9)))
    # Deflated three times over.
    bomb = p.add(stream("/Filter[/FlateDecode/FlateDecode/FlateDecode]", zlib.compress(zlib.compress(zlib.compress(b"0 0 9 9 re f " * 20_000_000, 9), 9), 9)))
    p.page("0 .5 0 rg 20 20 100 100 re f q 200 0 0 200 150 150 cm /I Do Q", f"/XObject<</I {big} 0 R>>")
    p.pages.append(p.add(f"<</Type/Page/Parent 2 0 R/MediaBox[0 0 400 400]/Resources<<>>/Contents {bomb} 0 R>>"))
    # A form that draws itself; ones that each draw the next ten times.
    me = len(p.objs) + 1
    p.add(stream(f"/Type/XObject/Subtype/Form/BBox[0 0 400 400]/Group<</S/Transparency>>/Resources<</XObject<</X {me} 0 R>>/ExtGState<</H<</ca .5>>>>>>", "0 0 1 rg 10 10 50 50 re f /H gs /X Do /X Do"))
    p.page("/X Do", f"/XObject<</X {me} 0 R>>")
    last = p.add(stream("/Type/XObject/Subtype/Form/BBox[0 0 400 400]/Resources<<>>", "1 0 0 rg 100 100 200 200 re f"))
    for _ in range(12):
        last = p.add(stream(f"/Type/XObject/Subtype/Form/BBox[0 0 400 400]/Resources<</XObject<</X {last} 0 R>>>>", "/X Do " * 10))
    p.page("/X Do", f"/XObject<</X {last} 0 R>>")
    # Clips, layers and states without end, and a pattern in a pattern.
    p.page("q 200 200 m 390 200 l 200 390 l h W n " * 100_000)
    g = p.add(stream("/Type/XObject/Subtype/Form/BBox[0 0 400 400]/Group<</S/Transparency/I true>>/Resources<<>>", "0 0 400 400 re f"))
    p.page("/H gs " + "/X Do " * 100_000, f"/ExtGState<</H<</ca .01>>>>/XObject<</X {g} 0 R>>")
    me = len(p.objs) + 1
    p.add(stream(f"/Type/Pattern/PatternType 1/PaintType 1/TilingType 1/BBox[0 0 4 4]/XStep 3/YStep 3/Resources<</Pattern<</P {me} 0 R>>>>", "/Pattern cs /P scn 0 0 4 4 re f"))
    p.page("/Pattern cs /P scn 0 0 400 400 re f", f"/Pattern<</P {me} 0 R>>")
    p.page("[" * 100_000 + "<<" * 100_000 + " 0 0 1 rg 50 50 50 50 re f")
    p.page("[.001 .001] 0 d 0 0 m 400 400 l S 1e30 w 0 0 m 1e30 1e30 l S 1 w 1e-30 0 0 1e30 0 0 cm 0 0 m 5 5 9 9 1 1 c S")
    p.save("hostile.pdf")


def from_reportlab():
    try:
        from reportlab.pdfbase import pdfmetrics
        from reportlab.pdfbase.ttfonts import TTFont
        from reportlab.pdfgen import canvas
    except ImportError:
        return print("no reportlab: skipped")
    c = canvas.Canvas(os.path.join(out, "embedded-fonts.pdf"), pagesize=(500, 500), invariant=1)
    y = 460
    for i, f in enumerate(["PDF/LiberationSerif-Italic.ttf", "Poppins-Medium.ttf", "CascadiaMono.ttf", "PDF/LiberationSans-Bold.ttf"]):
        pdfmetrics.registerFont(TTFont(f"T{i}", os.path.join(FONTS, f)))
        for size in (8, 11, 24):
            c.setFont(f"T{i}", size)
            c.drawString(20, y, "Sphinx of black quartz, judge my vow — ÄÖÜ ßéñ Ωλ" if f[0] == "P" and "Lib" in f else "Sphinx of black quartz, judge my vow ÄÖÜé")
            y -= size + 6
    pfbs = []
    for afm in sorted(glob.glob("/usr/share/fonts/type1/urw-base35/*.afm"))[:60:9]:
        t1 = afm[:-3] + "t1"
        if not os.path.exists(t1):
            continue
        pfb = os.path.join(out, os.path.basename(afm)[:-4] + ".pfb")
        pfbs.append(pfb)
        data = open(t1, "rb").read()
        if data[:1] != b"\x80":
            # The segments a .pfb has.
            i = data.index(b"eexec") + 6
            j = data.rindex(b"cleartomark")
            j = data.rindex(b"\n", 0, data.rindex(b"0" * 64, 0, j) - 1) + 1 if b"0" * 64 in data else len(data)
            seg = lambda k, d: bytes([128, k]) + len(d).to_bytes(4, "little") + d
            data = seg(1, data[:i]) + seg(2, data[i:j]) + seg(1, data[j:]) + b"\x80\x03"
        open(pfb, "wb").write(data)
        try:
            face = pdfmetrics.EmbeddedType1Face(afm, pfb)
            pdfmetrics.registerTypeFace(face)
            pdfmetrics.registerFont(pdfmetrics.Font(face.name, face.name, "WinAnsiEncoding"))
            c.setFont(face.name, 14)
            c.drawString(20, y, "Type 1: fjords vex quick waltz \xc5\xe9\xf1 " + face.name)
            y -= 19
        except Exception as e:
            print("Type 1", afm, repr(e))
    c.showPage()
    c.save()
    for f in pfbs:
        os.remove(f)


def convert(name, *cmd):
    if not shutil.which(cmd[0]) and not os.path.exists(cmd[0]):
        return print(f"no {cmd[0]}: {name} skipped")
    r = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=120)
    if not os.path.exists(os.path.join(out, name)):
        print(name, "failed:", r.stdout.decode(errors="replace")[-500:])


HTML = """<html><head><meta charset=utf-8><style>body{font:14px Georgia,serif;columns:2}h1{font:bold 28px Arial;color:#246;column-span:all}
table{border-collapse:collapse}td{border:1px solid #888;padding:3px 8px}.b{background:linear-gradient(90deg,#f80,#08f);color:#fff;padding:8px;border-radius:12px;
box-shadow:2px 3px 6px #0006}pre{font:12px monospace;background:#eee}</style></head><body><h1>Quarterly report: office &amp; affiliates</h1>
%s<div class=b>Rounded, shaded, with a shadow</div><table>%s</table><pre>fn main() {\n    println!("hi");\n}</pre><p style="opacity:.5">Half there. <i>Italic</i>, <b>bold</b>.</p>
<svg width=200 height=100><circle cx=50 cy=50 r=40 fill=none stroke=red stroke-width=6 stroke-dasharray="10 5"/><path d="M100 80C130 0 160 100 190 20" stroke=blue fill=none /></svg></body></html>"""


def from_programs():
    j = lambda n: os.path.join(out, n)
    gs = ("gs", "-q", "-dNOPAUSE", "-dBATCH", "-sDEVICE=pdfwrite", "-dEmbedAllFonts=true", "-dSubsetFonts=true")
    # Ghostscript turns the standard fonts into embedded Type 1C.
    convert("gs-cff.pdf", *gs, "-dPDFSETTINGS=/prepress", "-sOutputFile=" + j("gs-cff.pdf"), j("base-fonts.pdf"))
    convert("gs-old.pdf", *gs, "-dCompatibilityLevel=1.2", "-sOutputFile=" + j("gs-old.pdf"), j("embedded-fonts.pdf"))
    text = "".join(f"<p>{' '.join(random.choice('the of river market official finding number quietly between fjord affluent window seven letter shuffle'.split()) for _ in range(60)).capitalize()}.</p>" for _ in range(14))
    rows = "".join(f"<tr><td>Item {i}</td><td>{i * 37 % 100}.00</td></tr>" for i in range(12))
    open(j("doc.html"), "w").write(HTML % (text, rows))
    chrome = next(iter(glob.glob("/opt/pw-browsers/chromium-*/chrome-linux*/chrome")), "chromium")
    convert("chromium.pdf", chrome, "--headless", "--no-sandbox", "--disable-gpu", "--no-pdf-header-footer", "--print-to-pdf=" + j("chromium.pdf"), "file://" + os.path.abspath(j("doc.html")))
    convert("doc.pdf", "soffice", "--headless", "--convert-to", "pdf:writer_web_pdf_Export", "--outdir", out, j("doc.html"))
    if os.path.exists(j("doc.pdf")):
        os.replace(j("doc.pdf"), j("libreoffice.pdf"))
    q = lambda n, src, *a: convert(n, "qpdf", "--deterministic-id" if "encrypt" not in n else "--static-id", *a, j(src), j(n))
    big = "chromium.pdf" if os.path.exists(j("chromium.pdf")) else "base-fonts.pdf"
    q("qpdf-objstm.pdf", big, "--object-streams=generate", "--compress-streams=y")
    q("qpdf-linear.pdf", big, "--linearize")
    q("encrypted-rc4-40.pdf", "base-fonts.pdf", "--allow-weak-crypto", "--encrypt", "", "owner", "40", "--")
    q("encrypted-rc4-128.pdf", "base-fonts.pdf", "--allow-weak-crypto", "--encrypt", "", "owner", "128", "--use-aes=n", "--")
    q("encrypted-aes-128.pdf", "base-fonts.pdf", "--allow-weak-crypto", "--encrypt", "", "owner", "128", "--use-aes=y", "--")
    q("encrypted-aes-256.pdf", "base-fonts.pdf", "--encrypt", "", "owner", "256", "--")
    q("encrypted-password.pdf", "base-fonts.pdf", "--object-streams=generate", "--encrypt", "user", "owner", "256", "--")


for f in (base_fonts, paths, colors, images, transparency, patterns, annotations, cjk, damaged, hostile, from_reportlab, from_programs):
    f()
print(len(glob.glob(os.path.join(out, "*.pdf"))), "PDFs in", out)
