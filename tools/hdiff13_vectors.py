"""Makes uncompressed HDIFF13 diffs (HDiffPatch 2.5.3's compressed-diff format, with no
compressor: what FitGirl's x5 steps get) from an old file, a new file and its covers, and checks
that FitGirl's own x5.exe (hpatchz 2.5.3) turns each into the new file.
usage: python -I tools/hdiff13_vectors.py <x5.exe> <work dir>
The format, as hpatchz 2.5.3 reads it (libHDiffPatch/HPatch/patch.c, read_diffz_head and
_patch_decompress_step): "HDIFF13&", the compressor's name and a 0 byte, then packed numbers
(newDataSize, oldDataSize, coverCount, then each part's size and its compressed size, 0 here:
covers, RLE control, RLE codes, new data), then those parts. A cover is the old position as a
step from the last cover's end (with a sign bit), the new bytes before it, and its length. The RLE
stream says what to add to each new byte (skipped outside covers); new data fills the gaps."""
import os
import random
import subprocess
import sys


def pack_tag(v, tag, tagbits):
    """hpatch_packUIntWithTag: the most significant group first, each with a continuation bit."""
    groups = []
    maxv = (1 << (7 - tagbits)) - 1
    while v > maxv:
        groups.append(v & 0x7F)
        v >>= 7
    out = [v | (tag << (8 - tagbits)) | ((1 if groups else 0) << (7 - tagbits))]
    while groups:
        g = groups.pop()
        out.append(g | ((1 if groups else 0) << 7))
    return bytes(out)


def pack(v):
    return pack_tag(v, 0, 0)


def diff(old, new, covers, rle_mode):
    """covers: [(old_pos, new_pos, length)] in new order, not overlapping."""
    cover_buf = bytearray()
    old_back, new_back = 0, 0
    for (op, np_, ln) in covers:
        cover_buf += pack_tag(op - old_back, 0, 1) if op >= old_back else pack_tag(old_back - op, 1, 1)
        cover_buf += pack(np_ - new_back)
        cover_buf += pack(ln)
        old_back, new_back = op + ln, np_ + ln
    add = bytearray(len(new))
    gaps = bytearray()
    pos = 0
    for (op, np_, ln) in covers:
        gaps += new[pos:np_]
        for i in range(ln):
            add[np_ + i] = (new[np_ + i] - old[op + i]) & 0xFF
        pos = np_ + ln
    gaps += new[pos:]
    ctrl, code = bytearray(), bytearray()
    if len(new) and rle_mode == "zero" and not any(add):
        ctrl += pack_tag(len(new) - 1, 0, 2)
    elif len(new):
        i = 0
        while i < len(add):
            j = i
            while j < len(add) and add[j] == add[i]:
                j += 1
            if j - i >= 3 or add[i] in (0, 255):
                t = 0 if add[i] == 0 else 1 if add[i] == 255 else 2
                ctrl += pack_tag(j - i - 1, t, 2)
                if t == 2:
                    code.append(add[i])
                i = j
            else:
                k = i + 1
                while k < len(add) and add[k] not in (0, 255) and not (k + 2 < len(add) and add[k] == add[k + 1] == add[k + 2]):
                    k += 1
                ctrl += pack_tag(k - i - 1, 3, 2)
                code += add[i:k]
                i = k
    head = b"HDIFF13&\0" + pack(len(new)) + pack(len(old)) + pack(len(covers))
    head += pack(len(cover_buf)) + pack(0) + pack(len(ctrl)) + pack(0) + pack(len(code)) + pack(0) + pack(len(gaps)) + pack(0)
    return head + bytes(cover_buf) + bytes(ctrl) + bytes(code) + bytes(gaps)


def case(rng, n_old, n_new, n_covers, mutate):
    old = bytes(rng.randrange(256) for _ in range(n_old))
    new = bytearray(rng.randrange(256) for _ in range(n_new))
    covers = []
    pos = 0
    for _ in range(n_covers):
        if pos >= n_new or n_old == 0:
            break
        np_ = min(pos + rng.randrange(0, 50), n_new)
        ln = min(rng.randrange(1, 4000), n_new - np_, n_old)
        if ln <= 0:
            break
        op = rng.randrange(0, n_old - ln + 1)
        new[np_:np_ + ln] = old[op:op + ln]
        if mutate:
            for _ in range(rng.randrange(0, 20)):
                k = np_ + rng.randrange(ln)
                new[k] = (new[k] + rng.choice([1, 255, 7, 0x80])) & 0xFF
        covers.append((op, np_, ln))
        pos = np_ + ln
    return old, bytes(new), covers


def main():
    exe, work = sys.argv[1], sys.argv[2]
    os.makedirs(work, exist_ok=True)
    rng = random.Random(1)
    shapes = [(0, 0, 0, False), (10, 0, 0, False), (0, 100, 0, False), (5000, 5000, 3, False),
              (100000, 120000, 40, True), (300000, 250000, 120, True), (70000, 1, 1, False)]
    ok = total = 0
    for n, (no, nn, nc, mut) in enumerate(shapes):
        old, new, covers = case(rng, no, nn, nc, mut)
        for mode in ("zero", "runs"):
            o, d, out = (os.path.join(work, f"c{n}{mode}.{x}") for x in ("old", "diff", "new"))
            open(o, "wb").write(old)
            open(d, "wb").write(diff(old, new, covers, mode))
            if os.path.exists(out):
                os.remove(out)
            r = subprocess.run([exe, "-s-2g", o, d, out], capture_output=True, text=True)
            got = open(out, "rb").read() if os.path.exists(out) else None
            total += 1
            ok += got == new
            print(f"case {n} {mode}: exit {r.returncode}, {'same' if got == new else 'DIFFERENT'} ({len(new)} bytes, {len(covers)} covers)")
            if got != new:
                print(r.stdout[-600:], r.stderr[-300:])
    print(f"{ok} of {total} same")
    sys.exit(0 if ok == total else 1)


if __name__ == "__main__":
    main()
