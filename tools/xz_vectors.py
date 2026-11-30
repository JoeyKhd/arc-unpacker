"""Writes the xz test streams of src/xz.rs (testdata/xz/*.xz) and their expected results.

Each stream is made with Python's lzma module (liblzma) or put together here around raw LZMA2
from it, to reach the cases liblzma's encoder doesn't write (dictionary resets inside a block,
size fields, several blocks and streams, padding, broken checks and headers). testdata/xz/
expected.tsv says what liblzma makes of each and what FitGirl's own decoder does: the 7-Zip 15.14
console that repacks ship as lzma2.dll (with its 7z.dll), run as their arc.ini runs it,
`lzma2.dll x -txz -an -y -si -so`. Its exit code and the SHA-256 of what it wrote are what
src/xz.rs is tested against.

usage: python -I tools/xz_vectors.py <folder with FitGirl's lzma2.dll and 7z.dll> [out_dir]
"""
import hashlib, lzma, os, random, struct, subprocess, sys, tempfile, zlib


def check_size(t):
    return 0 if t == 0 else 4 << ((t - 1) // 3)


def crc64(data):
    # CRC-64/XZ (ECMA-182, reflected), as xz writes it.
    if crc64.table is None:
        crc64.table = []
        for i in range(256):
            c = i
            for _ in range(8):
                c = (c >> 1) ^ 0xC96C5795D7870F42 if c & 1 else c >> 1
            crc64.table.append(c)
    c = 0xFFFFFFFFFFFFFFFF
    for b in data:
        c = crc64.table[(c ^ b) & 0xFF] ^ (c >> 8)
    return c ^ 0xFFFFFFFFFFFFFFFF


crc64.table = None


def check_bytes(t, data):
    if t == 1:
        return struct.pack("<I", zlib.crc32(data))
    if t == 4:
        return struct.pack("<Q", crc64(data))
    if t == 10:
        return hashlib.sha256(data).digest()
    return bytes(check_size(t))


def varint(v):
    out = bytearray()
    while True:
        b = v & 0x7F
        v >>= 7
        if v:
            out.append(b | 0x80)
        else:
            out.append(b)
            return bytes(out)


def dict_prop(d):
    for p in range(40):
        if (2 | (p & 1)) << (p // 2 + 11) >= d:
            return p
    return 40


def raw_lzma2(data, dict_size):
    return lzma.compress(data, format=lzma.FORMAT_RAW, filters=[{"id": lzma.FILTER_LZMA2, "dict_size": dict_size}])


def stream_header(check, flags=None):
    f = bytes([0, check]) if flags is None else flags
    return b"\xfd7zXZ\x00" + f + struct.pack("<I", zlib.crc32(f))


def filters_count(f):
    """The number of filters in a filter list (id, size, props for each; one-byte ids here)."""
    n, i = 0, 0
    while i < len(f):
        i += 2 + f[i + 1]
        n += 1
    return n


def block(data, lz, check, prop, sizes=False, pad=0, flags_extra=0, sizes_override=None, filters=None, pad_byte=0, bad_check=False):
    """One block: header, LZMA2 data, padding, check. Returns (bytes, unpadded size, data size)."""
    filt = filters if filters is not None else b"\x21\x01" + bytes([prop])
    flags = (filters_count(filt) - 1) | flags_extra
    fields = b""
    if sizes:
        flags |= 0xC0
        csize, usize = sizes_override or (len(lz), len(data))
        fields = varint(csize) + varint(usize)
    body = bytes([0, flags]) + fields + filt
    body += bytes((-len(body)) % 4 + pad)
    body = bytes([len(body) // 4]) + body[1:]
    head = body + struct.pack("<I", zlib.crc32(body))
    chk = check_bytes(check, data)
    if bad_check:
        chk = bytes([chk[0] ^ 0x55]) + chk[1:]
    padding = bytes([pad_byte]) * ((-len(lz)) % 4)
    return head + lz + padding + chk, len(head) + len(lz) + len(chk), len(data)


def index(records, count=None):
    body = b"\x00" + varint(len(records) if count is None else count)
    for unpadded, usize in records:
        body += varint(unpadded) + varint(usize)
    body += bytes((-len(body)) % 4)
    return body + struct.pack("<I", zlib.crc32(body))


def footer(idx, check):
    f = bytes([0, check])
    back = struct.pack("<I", len(idx) // 4 - 1)
    return struct.pack("<I", zlib.crc32(back + f)) + back + f + b"YZ"


def stream(blocks, check, count=None):
    """A whole stream from (data, raw LZMA2, block options) tuples; "dict" sets the filter's
    dictionary (64 KB if not given)."""
    out = stream_header(check)
    recs = []
    for data, lz, opts in blocks:
        opts = dict(opts)
        b, unpadded, usize = block(data, lz, check, dict_prop(opts.pop("dict", 1 << 16)), **opts)
        out += b
        recs.append((unpadded, usize))
    idx = index(recs, count)
    return out + idx + footer(idx, check)


def text(n, seed):
    """Words from a small vocabulary, with numbers: compresses about fivefold."""
    r = random.Random(seed)
    words = [bytes(r.choice(b"abcdefghijklmnopqrstuvwxyz") for _ in range(r.randint(2, 8))) for _ in range(60)]
    out = bytearray()
    while len(out) < n:
        out += r.choice(words) + (b" %d " % r.randint(0, 999) if r.random() < 0.1 else b" ")
    return bytes(out[:n])


def noise(n, seed):
    return random.Random(seed).randbytes(n)


def vectors():
    v = {}

    def lzma2(dsz):
        return [{"id": lzma.FILTER_LZMA2, "dict_size": dsz}]

    def xz(data, check, filters):
        return lzma.compress(data, format=lzma.FORMAT_XZ, check=check, filters=filters)

    small = text(8000, 1)

    def one(check, **opts):
        return stream([(small, raw_lzma2(small, 1 << 16), opts)], check)

    # FitGirl's shape (FS17 setup-fitgirl-02, -04 and -05 start with this stream header and
    # block header): no check, one block, no size fields, a 512 MB dictionary (prop 34). The data
    # is packed with a 64 KB one, which a dictionary at least that big decodes.
    big = text(100_000, 2)
    v["fitgirl-shape"] = stream([(big, raw_lzma2(big, 1 << 16), {"dict": 512 << 20})], 0)
    # liblzma's own xz: one block, no size fields. The window wraps every 4 KB.
    v["dict-4k-crc32"] = xz(text(100_000, 3), lzma.CHECK_CRC32, lzma2(4096))
    v["dict-1536k-crc64"] = xz(small, lzma.CHECK_CRC64, lzma2(3 << 19))
    v["dict-64k-sha256"] = xz(small, lzma.CHECK_SHA256, lzma2(1 << 16))
    # A stored chunk (01, for the noise), then LZMA chunks with new properties (C0) and without
    # (80). (src/xz.rs's own tests have stored chunks in the middle, with lzma-rust2's encoder.)
    v["chunk-kinds"] = xz(noise(66_000, 4) + text(60_000, 5) + text(60_000, 6), lzma.CHECK_CRC64, lzma2(1 << 16))
    # 1.5 MB through a 64 KB window, in LZMA chunks of up to 2 MB.
    v["window-wraps"] = xz(text(50_000, 8) * 30, lzma.CHECK_CRC32, lzma2(1 << 16))
    v["empty-stream"] = xz(b"", lzma.CHECK_CRC32, lzma2(1 << 16))
    # Dictionary resets inside one block, as 7-Zip's multithreaded LZMA2 encoder writes them:
    # raw LZMA2 streams one after the other, every end marker but the last dropped (the third
    # starts with a stored chunk, 01).
    parts = [text(12_000, 10), text(12_000, 11), noise(2_000, 12), text(12_000, 13)]
    lz = b"".join(raw_lzma2(p, 1 << 15)[:-1] for p in parts) + b"\x00"
    v["dict-resets-in-block"] = stream([(b"".join(parts), lz, {"dict": 1 << 15})], 0)
    # Several blocks with both size fields, CRC-64.
    v["three-blocks-sizes-crc64"] = stream([(p, raw_lzma2(p, 1 << 14), {"dict": 1 << 14, "sizes": True}) for p in parts[:3]], 4)
    # A block header longer than it needs (zeros after the filters).
    v["block-header-padding"] = one(1, pad=8)
    # Two streams with stream padding between and after them.
    good = one(1)
    v["two-streams-padding"] = good + bytes(8) + stream([(parts[0], raw_lzma2(parts[0], 1 << 16), {})], 10) + bytes(4)
    v["zeros-after-4"] = good + bytes(4)
    # A block that decodes to nothing (its LZMA2 data is the end marker alone).
    v["empty-block"] = stream([(b"", b"\x00", {})], 1)

    # What liblzma refuses but 7-Zip 15.14 may not.
    # Size fields that are wrong (the header's CRC is right): 15.14 doesn't compare them.
    v["wrong-size-fields"] = one(1, sizes=True, sizes_override=(1000, 2000))
    # Check types xz reserves: 15.14 reads past them without checking.
    for t in (2, 15):
        v[f"check-type-{t}"] = one(t)
    # Reserved bits in the block flags.
    v["reserved-block-flags"] = one(1, flags_extra=0x20)
    # Filters in front of LZMA2 (only the old path decodes these).
    v["bcj-x86"] = xz(small, lzma.CHECK_CRC32, [{"id": lzma.FILTER_X86}] + lzma2(1 << 16))
    v["delta"] = xz(small, lzma.CHECK_CRC32, [{"id": lzma.FILTER_DELTA, "dist": 4}] + lzma2(1 << 16))

    # Broken streams.
    v["empty-input"] = b""
    for at in (3, 12, 40, len(good) // 2, len(good) - 12, len(good) - 1):
        v[f"cut-at-{at}"] = good[:at]
    v["garbage-after"] = good + b"junk"
    v["zeros-after-3"] = good + bytes(3)
    v["zeros-then-garbage"] = good + bytes(4) + b"\x01\x02\x03\x04"
    v["second-stream-bad-header"] = good + bytes(4) + good[:8] + bytes(4) + good[12:]
    for t in (1, 4, 10):
        v[f"bad-check-{t}"] = one(t, bad_check=True)
    v["bad-stream-flags"] = stream_header(1, flags=b"\x01\x01") + good[12:]
    v["bad-stream-header-crc"] = good[:8] + bytes([good[8] ^ 1]) + good[9:]
    v["bad-block-header-crc"] = good[:16] + bytes([good[16] ^ 1]) + good[17:]
    odd = next(d for d in (small[:n] for n in range(8000, 7900, -1)) if len(raw_lzma2(d, 1 << 16)) % 4)
    v["nonzero-block-padding"] = stream([(odd, raw_lzma2(odd, 1 << 16), {"pad_byte": 1})], 1)
    v["index-count-wrong"] = stream([(small, raw_lzma2(small, 1 << 16), {})], 1, count=2)
    bad = bytearray(good)
    bad[-13] ^= 1  # the index CRC's last byte
    v["bad-index-crc"] = bytes(bad)
    bad = bytearray(good)
    bad[-1] ^= 0x20
    v["bad-footer-magic"] = bytes(bad)
    v["lzma2-prop-41"] = one(1, filters=b"\x21\x01\x29")
    v["lzma2-starts-without-reset"] = stream([(small, b"\x02" + raw_lzma2(small, 1 << 16)[1:], {})], 1)
    v["props-size-2"] = one(1, filters=b"\x21\x02\x10\x00")
    v["data-after-lzma2-end"] = stream([(small, raw_lzma2(small, 1 << 16) + bytes(4), {})], 1)
    return v


def liblzma(data):
    """liblzma's reading, strict about what follows a stream (lzma.decompress ignores anything
    after the first stream it can't read): stream padding in fours of zeros, then another
    stream or the end, as the xz format and `xz -d` have it."""
    out = []
    try:
        while True:
            d = lzma.LZMADecompressor(format=lzma.FORMAT_XZ)
            out.append(d.decompress(data))
            if not d.eof:
                return "error", "the input ends inside a stream"
            data = d.unused_data
            zeros = len(data) - len(data.lstrip(b"\x00"))
            if zeros % 4:
                return "error", "stream padding that isn't a multiple of 4"
            data = data[zeros:]
            if not data:
                return "ok", b"".join(out)
    except lzma.LZMAError as e:
        return "error", str(e)


def seven_zip(exe, data):
    with tempfile.TemporaryDirectory() as work:
        r = subprocess.run([exe, "x", "-txz", "-an", "-y", "-si", "-so"], input=data, capture_output=True, cwd=work, timeout=60)
    return r.returncode, r.stdout


def main():
    codecs = sys.argv[1]
    out_dir = sys.argv[2] if len(sys.argv) > 2 else os.path.join(os.path.dirname(__file__), "..", "testdata", "xz")
    exe = os.path.join(codecs, "lzma2.dll")
    want = {"lzma2.dll": "9f0a1984aaf5a7e150d0201545f7a1125abee2f8a49b4a2526cd0e326880b702",
            "7z.dll": "6e7a2eca0582cb40f204b7be38e3bc3405571fbce322af2eeb902ff488e1ae5b"}
    for name, h in want.items():
        got = hashlib.sha256(open(os.path.join(codecs, name), "rb").read()).hexdigest()
        assert got == h, f"{name} is not FitGirl's 7-Zip 15.14 ({got})"
    os.makedirs(out_dir, exist_ok=True)
    rows = ["# name\tliblzma\t7-Zip 15.14 exit code\tbytes 7-Zip wrote\tSHA-256 of them"]
    for name, data in vectors().items():
        with open(os.path.join(out_dir, name + ".xz"), "wb") as f:
            f.write(data)
        lib, ref = liblzma(data)
        code, out = seven_zip(exe, data)
        if lib == "ok" and code == 0:
            assert out == ref, f"{name}: 7-Zip and liblzma disagree"
        rows.append(f"{name}\t{lib}\t{code}\t{len(out)}\t{hashlib.sha256(out).hexdigest()}")
        print(rows[-1], "" if lib == "ok" else ref)
    with open(os.path.join(out_dir, "expected.tsv"), "w", newline="\n") as f:
        f.write("\n".join(rows) + "\n")


if __name__ == "__main__":
    main()
