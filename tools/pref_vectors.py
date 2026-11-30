"""Test streams for pref (FitGirl's precomp 0.4.8-dev with PR #140, `precomp.exe -ostdout -r stdin`)
and a check that they restore the same in parts as whole.

Makes inputs with every stream kind precomp 0.4.8 restores (all content generated here), has the
repack's own precomp.exe precompress them (`-cn`: no on-the-fly compression, as in the repacks),
walks each PCF as precomp-cpp's decompress_file (PR #140, commit 2112c153) reads it, and restores
it record group by record group, each group with the header in front, through precomp.exe run as
the repacks run it, comparing the joined output with the original.

usage: python -I tools/pref_vectors.py <precomp.exe> <workdir> [<testdata dir to write vectors to>]
"""
import base64
import bz2
import gzip
import hashlib
import io
import os
import random
import shutil
import struct
import subprocess
import sys
import zipfile
import zlib


# --- the walk -----------------------------------------------------------------------------------

class Refuse(Exception):
    pass


class R:
    def __init__(self, b, pos=0):
        self.b, self.p = b, pos

    def byte(self):
        if self.p >= len(self.b):
            raise Refuse("cut short")
        v = self.b[self.p]
        self.p += 1
        return v

    def take(self, n):
        if n < 0 or self.p + n > len(self.b):
            raise Refuse("cut short")
        v = self.b[self.p:self.p + n]
        self.p += n
        return v

    def vlint(self):
        v = o = s = 0
        while True:
            c = self.byte()
            if c < 128:
                return v + o + (c << s)
            v += (c & 127) << s
            s += 7
            o = (o + 1) << 7


def header(b):
    if b[:3] != b"PCF" or b[3:6] != bytes([0, 4, 8]):
        raise Refuse("not a PCF 0.4.8 stream")
    end = b.index(0, 7)
    return end + 1, b[6], b[7:end]


def record(r):
    """One depth-0 record's leading fields: (kind, data bytes after them, output bytes, work bytes)."""
    h1 = r.byte()
    if h1 == 0:
        n = r.vlint()
        if n == 0:
            raise Refuse("end marker")
        return ("raw", n, n, 0)
    t = r.byte()

    def deflate_hdr():
        if h1 & 2 == 0:
            r.byte()  # zlib parameters
        hl = r.vlint()
        r.take(hl)
        return hl

    def recon():
        if h1 & 2:
            r.take(r.vlint())
        return r.vlint(), r.vlint()  # compressed, uncompressed

    def deflate_rec(prefix, name):
        hl = deflate_hdr()
        comp, unc = recon()
        if h1 & 128:
            n = r.vlint()
            return (name, n, prefix + hl + comp, n + unc)
        return (name, unc, prefix + hl + comp, 0)

    if t == 0:  # PDF, maybe an image with a BMP header
        bmp = h1 >> 6
        if bmp == 3:
            raise Refuse("PDF image mode 3")
        hl = deflate_hdr()
        comp, unc = recon()
        width = 0
        if bmp:
            bh = r.take(54 + 1024 if bmp == 1 else 54)
            width = int.from_bytes(bh[18:22], "little") * (3 if bmp == 2 else 1)
        data = unc if bmp == 0 or width % 4 == 0 else unc + (unc // width) * ((-width) & 3)
        return ("pdf", data, 12 + hl + comp, 0)
    if t == 1:
        return deflate_rec(4, "zip")
    if t == 2:
        return deflate_rec(2, "gzip")
    if t == 3:
        hl = deflate_hdr()
        comp, unc = recon()
        return ("png", unc, 4 + hl + comp, 0)
    if t == 4:
        hl = deflate_hdr()
        cnt = r.vlint() + 1
        lens = [r.vlint() - 2]
        for _ in range(1, cnt):
            r.take(4)
            lens.append(r.vlint())
        comp, unc = recon()
        left, i, extra = comp, 0, 0
        while left > lens[i]:
            left -= lens[i]
            i += 1
            if i >= cnt:
                raise Refuse("a multi-PNG record past its chunks")
            extra += 12
        return ("multipng", unc, 4 + hl + comp + extra, 0)
    if t == 5:
        if h1 & 2:
            raise Refuse("GIF penalty bytes")
        r.take(r.vlint())
        rec, dec = r.vlint(), r.vlint()
        return ("gif", dec, rec, dec + rec)
    if t == 6:
        rec, dec = r.vlint(), r.vlint()
        return ("jpg", dec, rec, dec + rec)
    if t == 7:
        return deflate_rec(3, "swf")
    if t == 8:
        hl = r.vlint()
        r.take(hl)
        lines = r.vlint()
        case = (h1 >> 2) & 3
        r.take(lines if case == 2 else (2 if case == 1 else 1))
        stored, encoded = r.vlint(), r.vlint()
        if h1 & 128:
            n = r.vlint()
            return ("base64", n, hl + encoded, n + stored)
        return ("base64", stored, hl + encoded, 0)
    if t == 9:
        r.byte()
        if h1 & 2:
            raise Refuse("bzip2 penalty bytes")
        rec, dec = r.vlint(), r.vlint()
        if h1 & 128:
            n = r.vlint()
            return ("bzip2", n, rec, n + dec)
        return ("bzip2", dec, rec, 0)
    if t == 10:
        rec, dec = r.vlint(), r.vlint()
        return ("mp3", dec, rec, dec + rec)
    if t == 254:
        return deflate_rec(0, "brute")
    if t == 255:
        return deflate_rec(0, "raw zlib")
    raise Refuse(f"type {t}")


def walk(b):
    pos, otf, _ = header(b)
    if otf != 0:
        raise Refuse(f"on-the-fly compression {otf}")
    recs = []
    while pos < len(b):
        r = R(b, pos)
        kind, data, out, work = record(r)
        start = pos
        pos = r.p + data
        if pos > len(b):
            raise Refuse("data past the end")
        recs.append((kind, start, pos, out, work))
    return recs


# --- inputs (all generated) -----------------------------------------------------------------------

def text(n, seed):
    r = random.Random(seed)
    words = "precomp record stream part restore deflate zlib chunk header image audio game file data".split()
    return " ".join(r.choice(words) for _ in range(n)).encode()


def filler(n, seed):
    r = random.Random(seed)
    return bytes(r.randrange(256) for _ in range(n))


def png_chunk(t, d):
    return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xFFFFFFFF)


def png(w, h, split=None, seed=1):
    r = random.Random(seed)
    raw = b"".join(b"\x00" + bytes((x * 7 + y * 3 + r.randrange(4)) & 255 for x in range(w * 3)) for y in range(h))
    z = zlib.compress(raw, 6)
    chunks = [z] if not split else [z[i:i + split] for i in range(0, len(z), split)]
    ihdr = struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + png_chunk(b"IHDR", ihdr) + b"".join(png_chunk(b"IDAT", c) for c in chunks) + png_chunk(b"IEND", b"")


def zip_bytes(seed):
    bio = io.BytesIO()
    with zipfile.ZipFile(bio, "w", zipfile.ZIP_DEFLATED) as z:
        for i in range(3):
            z.writestr(zipfile.ZipInfo(f"f{i}.txt", (2020, 1, 1, 0, 0, 0)), text(500 + 200 * i, seed + i), zipfile.ZIP_DEFLATED)
        z.writestr(zipfile.ZipInfo("img.png", (2020, 1, 1, 0, 0, 0)), png(40, 20, seed=seed), zipfile.ZIP_DEFLATED)
    return bio.getvalue()


def pdf(image_w=None):
    z = zlib.compress(text(500, 7), 6)
    parts = [b"%PDF-1.4\n", b"1 0 obj\n<< /Length %d /Filter /FlateDecode >>\nstream\n" % len(z) + z + b"\nendstream\nendobj\n"]
    if image_w:
        h = 9
        zi = zlib.compress(bytes((x * 13 + y * 5) & 255 for y in range(h) for x in range(image_w * 3)), 6)
        parts.append(b"2 0 obj\n<< /Type /XObject /Subtype /Image /Width %d /Height %d /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length %d /Filter /FlateDecode >>\nstream\n" % (image_w, h, len(zi)) + zi + b"\nendstream\nendobj\n")
    parts.append(b"trailer\n<< >>\n%%EOF\n")
    return b"".join(parts)


def swf():
    body = text(400, 11)
    return b"CWS" + bytes([10]) + struct.pack("<I", len(body) + 8) + zlib.compress(body, 6)


def mime_b64(payload):
    return b"Content-Type: application/zip\r\nContent-Transfer-Encoding: base64\r\n\r\n" + base64.encodebytes(payload).replace(b"\n", b"\r\n") + b"\r\n"


def jpg(seed, q=85):
    from PIL import Image
    r = random.Random(seed)
    im = Image.new("RGB", (64, 48))
    im.putdata([((x * 4 + r.randrange(8)) & 255, (y * 5) & 255, (x * y) & 255) for y in range(48) for x in range(64)])
    b = io.BytesIO()
    im.save(b, "JPEG", quality=q)
    return b.getvalue()


def gif(seed):
    from PIL import Image
    r = random.Random(seed)
    im = Image.new("P", (60, 40))
    im.putpalette([v for i in range(256) for v in (i, (i * 3) & 255, (i * 7) & 255)])
    im.putdata([(x // 6 + y // 4 + r.randrange(2)) & 255 for y in range(40) for x in range(60)])
    b = io.BytesIO()
    im.save(b, "GIF")
    return b.getvalue()


def inputs():
    mixed = b"".join([
        filler(3000, 1), zip_bytes(10), filler(500, 2), gzip.compress(text(1200, 20), 6, mtime=0),
        png(64, 32, seed=2), filler(700, 3), png(80, 60, split=300, seed=3), pdf(), pdf(image_w=3), swf(),
        mime_b64(zip_bytes(30)), bz2.compress(text(1200, 40), 9), filler(200, 4),
        b"RAWZ" + zlib.compress(text(1000, 50), 9), jpg(1), filler(300, 5), jpg(2, 70), gif(1), filler(1000, 6),
    ])
    co = zlib.compressobj(6, zlib.DEFLATED, -15)
    rawdef = co.compress(text(1000, 60)) + co.flush()
    brute = filler(400, 7) + rawdef + filler(400, 8) + zlib.compress(text(800, 61), 1)
    out = {"mixed": (mixed, ["-intense"]), "brute": (brute, ["-brute"]),
           "pdfbmp": (pdf(image_w=3) + filler(100, 9) + pdf(image_w=5) + pdf(image_w=4), ["-pdfbmp+"]),
           "gif": (gif(1) + filler(100, 10) + gif(2), [])}
    # Files of the user's to try too (not written as vectors): PREF_EXTRA=<path>;<path>
    for i, path in enumerate(filter(None, os.environ.get("PREF_EXTRA", "").split(";"))):
        out[f"extra{i}"] = (open(path, "rb").read(), ["-intense"])
    return out


# --- run ------------------------------------------------------------------------------------------

def restore(exe, pcf_bytes, d):
    """precomp.exe as the repacks run it: -ostdout -r stdin, the stream on stdin, the output on stdout."""
    os.makedirs(d)
    with open(os.path.join(d, "part.pcf"), "wb") as f:
        f.write(pcf_bytes)
    with open(os.path.join(d, "part.pcf"), "rb") as fi, open(os.path.join(d, "result.bin"), "wb") as fo:
        st = subprocess.run([exe, "-ostdout", "-r", "stdin"], stdin=fi, stdout=fo, stderr=subprocess.DEVNULL, cwd=d, timeout=600)
    return st.returncode, open(os.path.join(d, "result.bin"), "rb").read()


def check(name, exe, orig, pcf, work):
    hlen = header(pcf)[0]
    recs = walk(pcf)
    total = sum(r[3] for r in recs)
    kinds = {}
    for r in recs:
        kinds[r[0]] = kinds.get(r[0], 0) + 1
    print(f"{name}: {len(pcf)} PCF bytes, {len(recs)} records {kinds}; walked output {total}, original {len(orig)}")
    ok = total == len(orig)
    code, whole = restore(exe, pcf, os.path.join(work, name, "whole"))
    ok &= whole == orig
    print(f"  whole stream: exit {code}, {'identical' if whole == orig else 'DIFFERENT'}")
    for per in (1, 3):
        out = bytearray()
        for k in range(0, len(recs), per):
            g = recs[k:k + per]
            code, got = restore(exe, pcf[:hlen] + pcf[g[0][1]:g[-1][2]], os.path.join(work, name, f"p{per}-{k}"))
            want = sum(r[3] for r in g)
            if len(got) != want or code:
                print(f"    part {k} {[r[0] for r in g]}: exit {code}, {len(got)} bytes, walked {want}")
                ok = False
            out += got
        same = bytes(out) == orig
        ok &= same
        print(f"  {per} record(s) per part: {'identical' if same else 'DIFFERENT'}")
    return ok, recs


def main():
    exe, work = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
    vectors = sys.argv[3] if len(sys.argv) > 3 else None
    shutil.rmtree(work, ignore_errors=True)
    os.makedirs(work)
    all_ok = True
    lines = []
    for name, (data, flags) in inputs().items():
        d = os.path.join(work, name)
        os.makedirs(d)
        src = os.path.join(d, "input.bin")
        with open(src, "wb") as f:
            f.write(data)
        pcf_path = os.path.join(d, "stream.pcf")
        st = subprocess.run([exe, "-cn", *flags, f"-o{pcf_path}", src], cwd=d, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=600)
        if st.returncode or not os.path.isfile(pcf_path):
            print(f"{name}: precomp found nothing to precompress (exit {st.returncode}); skipped")
            continue
        pcf = open(pcf_path, "rb").read()
        ok, recs = check(name, exe, data, pcf, work)
        all_ok &= ok
        if vectors and not name.startswith("extra"):
            os.makedirs(vectors, exist_ok=True)
            with open(os.path.join(vectors, f"{name}.pcf"), "wb") as f:
                f.write(pcf)
            outs = ",".join(str(r[3]) for r in recs)
            lines.append(f"{name}.pcf\t{len(data)}\t{hashlib.sha256(data).hexdigest()}\t{outs}")
    if vectors:
        with open(os.path.join(vectors, "expected.tsv"), "w", newline="\n") as f:
            f.write("# file\toriginal bytes\toriginal sha256\teach record's output bytes\n" + "\n".join(lines) + "\n")
    print("ALL IDENTICAL" if all_ok else "SOMETHING DIFFERED")
    sys.exit(0 if all_ok else 1)


if __name__ == "__main__":
    main()
