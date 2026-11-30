"""Writes the bcm test streams of src/bcm.rs (testdata/bcm/*.bcm) and what they decode to.

Each input is made here (deterministic) and packed by FitGirl's own bcm.exe, BCM 1.25 (the one
repacks ship, run with -b<block> as `bcm -b<block> in out`); the stream is then unpacked by the
same bcm.exe (`bcm -d in out`, as arc.ini runs it) and must give the input back. testdata/bcm/
expected.tsv has, for each stream, the block option, the length and the SHA-256 of what bcm.exe
decodes it to (or "error" and its exit code): src/bcm.rs is tested against that.

usage: python -I tools/bcm_vectors.py <FitGirl's bcm.exe> [out_dir]
"""
import hashlib, os, random, subprocess, sys, tempfile


def text(rng, size):
    """Low-entropy text: words of a small vocabulary, numbers and line breaks."""
    words = ["the", "arc", "block", "of", "data", "packed", "with", "bcm", "and", "a", "file",
             "game", "level", "texture", "sound", "0", "1", "2", "map", "unit", "\n"]
    out = []
    n = 0
    while n < size:
        w = rng.choice(words) if rng.random() < 0.9 else str(rng.randrange(1000))
        out.append(w)
        n += len(w) + 1
    return " ".join(out).encode()[:size]


def records(rng, size):
    """Binary records: little-endian counters, flags and runs of zeros."""
    out = bytearray()
    i = 0
    while len(out) < size:
        out += i.to_bytes(4, "little") + bytes([rng.randrange(4)]) * 3 + b"\0" * rng.randrange(16)
        i += rng.randrange(3)
    return bytes(out[:size])


def vectors():
    rng = random.Random(1250)
    return [
        ("empty", "32", b""),
        ("one", "32", b"A"),
        ("zeros-1000", "32", b"\0" * 1000),
        ("zeros-then-text", "32", b"\0" * 300 + text(rng, 3000)),
        ("runs", "32", b"a" * 50000 + b"b" * 50000 + b"ab" * 1000),
        ("random-64k", "64k", rng.randbytes(65536)),
        ("text-100k-b16k", "16k", text(rng, 100_000)),
        ("records-300k-b100k", "100k", records(rng, 300_000)),
        ("text-1m-b1", "1", text(rng, 1 << 20)),
    ]


def main():
    exe = sys.argv[1]
    out_dir = sys.argv[2] if len(sys.argv) > 2 else os.path.join(os.path.dirname(__file__), "..", "testdata", "bcm")
    os.makedirs(out_dir, exist_ok=True)
    rows = []
    with tempfile.TemporaryDirectory() as tmp:
        for name, block, data in vectors():
            src, packed, back = (os.path.join(tmp, f"{name}.{ext}") for ext in ("in", "bcm", "out"))
            with open(src, "wb") as f:
                f.write(data)
            subprocess.run([exe, f"-b{block}", "-f", src, packed], check=True, capture_output=True)
            code = subprocess.run([exe, "-d", "-f", packed, back], capture_output=True).returncode
            with open(packed, "rb") as f:
                stream = f.read()
            with open(os.path.join(out_dir, f"{name}.bcm"), "wb") as f:
                f.write(stream)
            if code:
                # An empty stream: bcm.exe 1.25 frees a buffer it never allocated and crashes.
                assert not data, (name, code)
                rows.append(f"{name}\t{block}\terror\texit code {code:#x}\n")
            else:
                with open(back, "rb") as f:
                    got = f.read()
                assert got == data, name
                rows.append(f"{name}\t{block}\t{len(got)}\t{hashlib.sha256(got).hexdigest()}\n")
            print(f"{name}: {len(data)} -> {len(stream)} bytes, exit code {code:#x}")
    with open(os.path.join(out_dir, "expected.tsv"), "w", newline="\n") as f:
        f.write("# name\tblock (-b)\tdecoded length\tSHA-256 of what FitGirl's bcm.exe 1.25 decodes it to\n")
        f.writelines(rows)


if __name__ == "__main__":
    main()
