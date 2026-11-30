"""Test streams for pZLib v3 (Need for Speed: Most Wanted's `pZLib d -t100p - -o -`) and a check
that they restore the same record by record as whole.

Makes inputs of zlib, raw-deflate and gzip streams (levels 1/6/9, windows of 512 B to 32 KB) between
random gaps (all content generated here), has the repack's own pzlib.exe precompress them, walks
each PZR3 stream record by record (as src/xtsplit.rs reads it: Layout::PzlibV3), restores each
record alone (the PZR3 magic, the record, the end marker -1) through pzlib.exe run as the repack
runs it, from stdin to stdout, and compares the joined output with the original input.

usage: python -I tools/pzlib_vectors.py <pzlib.exe> <workdir> [<testdata dir to write vectors to>]
"""
import hashlib
import os
import random
import shutil
import struct
import subprocess
import sys
import zlib


def make_input(seed, streams, top):
    random.seed(seed)
    words = [bytes(random.choice(b"abcdefghijklmnopqrstuvwxyz ") for _ in range(random.randint(2, 9))) for _ in range(800)]

    def text(n):
        out = bytearray()
        while len(out) < n:
            out += random.choice(words) + b" "
        return bytes(out[:n])

    out = bytearray()
    for _ in range(streams):
        out += bytes(random.getrandbits(8) for _ in range(random.randint(0, 2000)))
        c = zlib.compressobj(random.choice([1, 6, 9]), zlib.DEFLATED, random.choice([-15, 31, 15, -9]), random.choice([8, 9]))
        out += c.compress(text(random.randint(min(1000, top), top))) + c.flush()
    return bytes(out)


def records(b):
    """Offsets of each record (count, ...) after the magic, and the end marker's offset."""
    assert b[:4] == b"PZR3", "not a PZR3 stream"
    p, out = 4, []
    while True:
        (count,) = struct.unpack_from("<i", b, p)
        if count < 0:
            return out, p
        out.append(p)
        if count == 0:
            (gap,) = struct.unpack_from("<I", b, p + 4)
            p += 8 + gap
            continue
        (block,) = struct.unpack_from("<q", b, p + 4)
        ents = [struct.unpack_from("<iii", b, p + 12 + 12 * i) for i in range(count)]
        at = 0
        for pos, flag, size in ents:
            assert pos == at and flag == 0 and size >= 1, (pos, at, flag, size)
            at += size
        assert at == block, (at, block)
        gaps = struct.unpack_from(f"<{count + 1}I", b, p + 12 + 12 * count)
        p += 12 + 12 * count + 4 * (count + 1) + block + sum(gaps)


def restore(exe, data, work):
    return subprocess.run([exe, "d", "-t2", "-", "-o", "-"], input=data, capture_output=True, check=True, cwd=work).stdout


def main():
    exe, work = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
    vectors = sys.argv[3] if len(sys.argv) > 3 else None
    os.makedirs(work, exist_ok=True)
    rows = []
    for name, seed, streams, top, method, chunk in [("mixed", 11, 40, 9000, "-m2", "-c32k"), ("zlib", 12, 30, 6000, "-m1", "-c16k")]:
        original = make_input(seed, streams, top)
        src, pz = os.path.join(work, name + ".bin"), os.path.join(work, name + ".pz")
        open(src, "wb").write(original)
        subprocess.run([exe, "e", method, chunk, src, "-o", pz], check=True, cwd=work)
        b = open(pz, "rb").read()
        offs, end = records(b)
        assert end + 4 == len(b), (end, len(b))
        assert restore(exe, b, work) == original, f"{name}: the whole stream doesn't restore"
        outs = []
        for i, o in enumerate(offs):
            nxt = offs[i + 1] if i + 1 < len(offs) else end
            outs.append(restore(exe, b"PZR3" + b[o:nxt] + struct.pack("<i", -1), work))
        assert b"".join(outs) == original, f"{name}: the records don't restore to the original"
        print(f"{name}: {len(b)} bytes, {len(offs)} records, each alone restores to the same {len(original)} bytes")
        rows.append((name + ".pz", len(original), hashlib.sha256(original).hexdigest(), ",".join(map(str, offs)), ",".join(str(len(x)) for x in outs)))
        if vectors:
            os.makedirs(vectors, exist_ok=True)
            shutil.copy(pz, os.path.join(vectors, name + ".pz"))
    if vectors:
        with open(os.path.join(vectors, "expected.tsv"), "w", newline="\n") as f:
            f.write("# file\toriginal bytes\toriginal sha256\trecord offsets\teach record's output bytes\n")
            for r in rows:
                f.write("\t".join(map(str, r)) + "\n")


main()
