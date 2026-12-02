"""The benchmark ledger: every measured install, so each new version can be compared with the
original installers and with earlier versions on the same repacks.

  python bench/ledger.py add <result.json>...   add runs measured by bench/compare.ps1
  python bench/ledger.py table [--names]        latest results, and arc-unpack's history per version
  python bench/ledger.py table --doc            the table for docs/BENCHMARKS.md (one row per game,
                                                with the version it was last measured with)
  python bench/ledger.py id "<repack folder>"   the IDs a repack is recorded under

Repacks are recorded by their torrent's info hash (found in qBittorrent's saved torrents) and by
the MD5 of the repack's own MD5 list (computable from any copy), never by name. Names stay in
bench/names.local.json on your PC (git ignores it); `table --names` uses them.
"""
import argparse
import glob
import hashlib
import json
import math
import os
import pathlib
import re
import statistics
import sys

HERE = pathlib.Path(__file__).resolve().parent
LEDGER = HERE / "ledger.jsonl"
NAMES = HERE / "names.local.json"


# ------------------------------------------------------------------------------- repack IDs

def bdecode(data, i=0):
    """Decodes one bencoded value at i; returns (value, end). A dict's b"info" value also gets
    its byte span recorded under b"__info_span__" (the info hash is the SHA-1 of those bytes)."""
    c = data[i:i + 1]
    if c == b"i":
        j = data.index(b"e", i)
        return int(data[i + 1:j]), j + 1
    if c == b"l":
        i += 1
        out = []
        while data[i:i + 1] != b"e":
            v, i = bdecode(data, i)
            out.append(v)
        return out, i + 1
    if c == b"d":
        i += 1
        out = {}
        while data[i:i + 1] != b"e":
            k, i = bdecode(data, i)
            start = i
            v, i = bdecode(data, i)
            out[k] = v
            if k == b"info":
                out[b"__info_span__"] = (start, i)
        return out, i + 1
    colon = data.index(b":", i)
    n = int(data[i:colon])
    return data[colon + 1:colon + 1 + n], colon + 1 + n


def torrent_index():
    """Torrent name (lower case) -> v1 info hash, from qBittorrent's saved torrents."""
    index = {}
    base = os.environ.get("LOCALAPPDATA")
    folder = pathlib.Path(base, "qBittorrent", "BT_backup") if base else None
    if not folder or not folder.is_dir():
        return index
    for f in folder.glob("*.torrent"):
        try:
            data = f.read_bytes()
            meta, _ = bdecode(data)
            span = meta.get(b"__info_span__")
            name = meta[b"info"][b"name"].decode("utf-8", "replace")
        except Exception:
            continue
        if span:
            index[name.lower()] = hashlib.sha1(data[span[0]:span[1]]).hexdigest()
    return index


def repack_ids(folder, index=None):
    folder = pathlib.Path(folder)
    md5_list = folder / "MD5" / "fitgirl-bins.md5"
    ids = {
        "infohash": (index if index is not None else torrent_index()).get(folder.name.lower()),
        "md5_list": hashlib.md5(md5_list.read_bytes()).hexdigest() if md5_list.is_file() else None,
    }
    ids["repack"] = ids["infohash"] or (ids["md5_list"] and "md5list:" + ids["md5_list"])
    return ids


# ------------------------------------------------------------------------------- the ledger

def load():
    if not LEDGER.is_file():
        return []
    return [json.loads(line) for line in LEDGER.read_text(encoding="utf-8").splitlines() if line.strip()]


def load_names():
    return json.loads(NAMES.read_text(encoding="utf-8")) if NAMES.is_file() else {}


def scrub(text, name):
    """Keeps notes free of paths and the game's name."""
    text = re.sub(r"[A-Za-z]:\\[^;|()]*", "<path>", text or "")
    if name:
        text = re.sub(re.escape(name), "<game>", text, flags=re.IGNORECASE)
    return text.strip()


def machine_label(m):
    cpu = re.sub(r"\((R|TM)\)|\s*\d+-Core Processor", "", m.get("cpu", ""))
    cpu = re.sub(r"\d+th Gen |Intel |AMD |Core |Processor", "", cpu).strip()
    disk = re.sub(r"^Samsung SSD ", "Samsung ", m.get("disk") or "")
    return ", ".join(x for x in (cpu, f"{m.get('ram_gb')} GB RAM", disk) if x)


def original_ok(o):
    """Whether an original installer's run is usable. (Setup's log says "succeeded" once its own
    files are in, also when its decoder hung afterwards and compare.ps1 had to stop it.)"""
    return bool(o.get("log_succeeded")) and not (o.get("note") or "").startswith(("hung", "stalled", "timed out", "failed"))


def records_from_result(res, ids):
    name = res.get("name", "")
    base = {
        "date": res["date"],
        "repack": ids["repack"],
        "infohash": ids["infohash"],
        "md5_list": ids["md5_list"],
        "archives": res["repack"]["archives"],
        "packed_bytes": res["repack"]["packed_bytes"],
        "parts": res["components"],
        "machine": machine_label(res["machine"]),
        "conditions": "; ".join(x for x in (
            "file cache flushed",
            "torrent client running" if res["conditions"].get("qbittorrent_running") else "",
            "1 ms system timer" if res["machine"].get("timer_tweak") else "",
        ) if x),
    }
    cmp = res.get("compare") or {}
    o = res.get("original")
    identical = None
    # (Not against an original install that failed: DRIVECLUB's died at 93% with the disk full in
    # batch 84, and arc-unpack's complete install was counted as differing from it.)
    if cmp and not (o and o.get("total_s") and not original_ok(o)):
        identical = cmp.get("differ") == 0 and cmp.get("only_original") == 0 and cmp.get("only_arc_unpack") == 0 and cmp.get("identical", 0) > 0
    out = []
    if o and o.get("total_s"):
        out.append(dict(base, tool="original", version="setup.exe", settings="default",
                        seconds=o["total_s"], install_s=o["install_s"], verify_s=o.get("verify_s"),
                        files=o.get("files"), bytes=o.get("bytes"),
                        avg_cpu_pct=o.get("avg_cpu_pct"), ram_rise_gb=o.get("ram_rise_gb"),
                        ok=original_ok(o),
                        note=scrub(o.get("note"), name)))
    a = res.get("arc_unpack")
    if a and a.get("total_s"):
        summary = a.get("summary") or ""
        out.append(dict(base, tool="arc-unpack", version=res["arc_unpack_version"], commit=res.get("arc_unpack_commit"), settings="default",
                        seconds=a["total_s"], files=a.get("files"), bytes=a.get("bytes"),
                        avg_cpu_pct=a.get("avg_cpu_pct"), ram_rise_gb=a.get("ram_rise_gb"),
                        ok=a.get("exit") == 0 and not (a.get("note") or "").startswith("hung"), identical_to_original=identical,
                        md5_checked=re.search(r"(\d[\d,]*) files match the repack's own MD5 list", summary) is not None,
                        note=scrub(a.get("note") or ("" if a.get("exit") == 0 else f"exit {a.get('exit')}"), name)))
    return out


def cmd_add(args):
    index = torrent_index()
    ledger = load()
    seen = {(r["repack"], r["tool"], r["version"], r["date"]) for r in ledger}
    names = load_names()
    added = 0
    # Windows shells don't expand wildcards: do it here.
    paths = [p for arg in args.results for p in (sorted(glob.glob(arg)) if any(c in arg for c in "*?[") else [arg])]
    for path in paths:
        res = json.loads(pathlib.Path(path).read_text(encoding="utf-8-sig"))
        if args.disk and not res["machine"].get("disk"):
            res["machine"]["disk"] = args.disk
        if res.get("error"):
            print(f"skipped {path}: {res['error']}")
            continue
        folder = res.get("repack_path") or str(pathlib.Path(args.repack_root, f"{res['name']} [FitGirl Repack]"))
        ids = repack_ids(folder, index)
        if not ids["repack"]:
            print(f"skipped {path}: no torrent or MD5 list found for {folder}")
            continue
        names[ids["repack"]] = res.get("name", "")
        for rec in records_from_result(res, ids):
            key = (rec["repack"], rec["tool"], rec["version"], rec["date"])
            if key in seen:
                continue
            ledger.append(rec)
            seen.add(key)
            added += 1
    with LEDGER.open("w", encoding="utf-8", newline="\n") as f:
        for r in sorted(ledger, key=lambda r: (r["date"], r["repack"], r["tool"])):
            f.write(json.dumps(r, ensure_ascii=False) + "\n")
    NAMES.write_text(json.dumps(names, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"added {added} runs; the ledger has {len(ledger)}")


# ------------------------------------------------------------------------------- tables

def version_key(v):
    # "0.1.0-beta.8-dev" (a development build) sorts before the release "0.1.0-beta.8".
    dev = v.endswith("-dev")
    parts = re.split(r"[.\-]", v.removesuffix("-dev").replace("beta", "b."))
    return [int(p) if p.isdigit() else p for p in parts if p] + [-1 if dev else 0]


def fmt_time(s):
    s = round(s)
    return f"{s // 60} min {s % 60:02d} s" if s >= 60 else f"{s} s"


def doc_rows(rows, names):
    """One row per repack, fastest gain first: (speed-up, name, packed bytes, original seconds,
    arc-unpack seconds, arc-unpack version, identical to the original), from the newest
    arc-unpack version each repack was measured with (only re-measured repacks change)."""
    out = []
    for rid in {r["repack"] for r in rows}:
        mine = [r for r in rows if r["repack"] == rid]
        orig = [r["seconds"] for r in mine if r["tool"] == "original" and r.get("ok")]
        vs = [r["version"] for r in mine if r["tool"] == "arc-unpack" and r.get("ok")]
        if not orig or not vs:
            continue
        v = max(vs, key=version_key)
        runs = [r for r in mine if r["tool"] == "arc-unpack" and r["version"] == v and r.get("ok")]
        o, a = statistics.median(orig), statistics.median([r["seconds"] for r in runs])
        # (Runs without a verdict, compared with nothing usable, say nothing either way.)
        verdicts = [r.get("identical_to_original") for r in runs if r.get("identical_to_original") is not None]
        same = bool(verdicts) and all(verdicts)
        out.append((o / a, display(names.get(rid) or rid[:12]), mine[0]["packed_bytes"], o, a, v, same))
    out.sort(key=lambda x: (-round(x[0], 1), x[1].lower()))
    return out


def unpaired(rows, names, measured_ids):
    """Repacks arc-unpack installed but whose own installer has no usable timing (it failed, or
    its run was set aside to be timed again): (name, packed bytes, arc-unpack seconds, version).
    Without these such a repack would vanish from the table."""
    out = []
    for rid in sorted({r["repack"] for r in rows} - measured_ids, key=lambda i: (names.get(i) or i).lower()):
        mine = [r for r in rows if r["repack"] == rid]
        vs = [r["version"] for r in mine if r["tool"] == "arc-unpack" and r.get("ok")]
        if not vs or any(r["tool"] == "original" and r.get("ok") for r in mine):
            continue
        v = max(vs, key=version_key)
        a = statistics.median([r["seconds"] for r in mine if r["tool"] == "arc-unpack" and r["version"] == v and r.get("ok")])
        out.append((display(names.get(rid) or rid[:12]), mine[0]["packed_bytes"], a, v))
    return out


def unpaired_rows(rows, names, measured_ids):
    """unpaired() as table lines: arc-unpack's time, a dash for the rest."""
    return [f"| {n} | {b / 1e9:.1f} GB | – | {fmt_time(a)} | – | {v} |" for n, b, a, v in unpaired(rows, names, measured_ids)]


def display(name):
    """A repack's name without FitGirl's plain tag ("[FitGirl Repack]", "[FitGirl Monkey Repack]");
    others ("[FitGirl HV Repack]") say something and stay."""
    return re.sub(r"\s*\[FitGirl (Monkey )?Repack\]", "", name).strip() or name


POPULAR = HERE / "popular.json"


def pending_rows(rows, measured_names):
    """Rows for FitGirl's most popular repacks (bench/popular.json, in FitGirl's order; adult, Switch and
    hypervisor ones left out) that aren't in the table yet: a dash until measured, "failed" if
    arc-unpack couldn't install it."""
    if not POPULAR.exists():
        return []
    by_hash = {}
    for r in rows:
        by_hash.setdefault((r.get("infohash") or r["repack"]).lower(), []).append(r)
    lines = []
    for e in json.loads(POPULAR.read_text(encoding="utf-8"))["repacks"]:
        if e["status"] not in ("to do", "benchmarked"):
            continue
        mine = by_hash.get((e.get("info_hash") or "").lower(), [])
        if any(r["tool"] == "arc-unpack" and r.get("ok") for r in mine) or e["name"].lower() in measured_names:
            continue  # measured: it has its row
        size = f"{e['download_gb']:.1f} GB" if e.get("download_gb") else "–"
        orig = [r["seconds"] for r in mine if r["tool"] == "original" and r.get("ok")]
        arc = [r for r in mine if r["tool"] == "arc-unpack"]
        if arc:
            v = max((r["version"] for r in arc), key=version_key)
            o = fmt_time(statistics.median(orig)) if orig else "–"
            lines.append(f"| {e['name']} | {size} | {o} | failed | – | {v} |")
        else:
            lines.append(f"| {e['name']} | {size} | – | – | – | |")
    return lines


def doc_table(out, pending=()):
    """The table in docs/BENCHMARKS.md: measured repacks, then the popular ones still to come."""
    lines = ["| Game | Download | Original installer | arc-unpack | Faster | Version |", "|---|---:|---:|---:|---:|---|"]
    for speed, name, packed, o, a, v, _ in out:
        lines.append(f"| {name} | {packed / 1e9:.1f} GB | {fmt_time(o)} | {fmt_time(a)} | **{speed:.1f}×** | {v} |")
    lines.extend(pending)
    so, sa = sum(x[3] for x in out), sum(x[4] for x in out)
    lines.append(f"| **All {len(out)} measured** | | **{fmt_time(so)}** | **{fmt_time(sa)}** | **{so / sa:.1f}×** | |")
    return "\n".join(lines)


SITE_URL = "https://joeykhd.github.io/arc-unpacker/"
REPO_URL = "https://github.com/JoeyKhd/arc-unpacker"


def fmt_long(s):
    s = round(s)
    return f"{s // 3600} h {s % 3600 // 60:02d} min" if s >= 3600 else fmt_time(s)


# Games the page's benchmark card offers beside the total (skipped when not in the results).
FEATURED = ["Pro Evolution Soccer 2017", "God of War", "Batman - Arkham City"]


def axis(top_s):
    """Ticks for a time axis from 0 that covers `top_s` seconds in at most 5 steps: (end, [(s, label)])."""
    for step in [10, 15, 30, 60, 120, 300, 600, 900, 1800, 3600, 7200, 3 * 3600, 5 * 3600, 10 * 3600]:
        k = max(1, math.ceil(top_s / step))
        if k <= 5:
            break
    unit = (3600, "h") if step >= 3600 else (60, "min") if step >= 60 else (1, "s")
    return k * step, [(i * step, f"{i * step // unit[0]} {unit[1]}") for i in range(k + 1)]


def bench_card(out, so, sa, n, e):
    """The page's benchmark card: one tab per comparison (all repacks, then FEATURED), each a
    panel with arc-unpacker's and the own installer's time as bars on one zero-based axis."""
    by_name = {x[1]: x for x in out}
    cases = [(f"All {n} repacks", f"Installing all {n} repacks", "total time · lower is better", sa, so, fmt_long)]
    cases += [(g, f"Installing {g}", "install time · lower is better", by_name[g][4], by_name[g][3], fmt_time) for g in FEATURED if g in by_name]
    tabs, panels = [], []
    for i, (tab, title, sub, arc, own, fmt) in enumerate(cases):
        end, ticks = axis(own)
        on = i == 0
        tabs.append(f'          <button type="button" role="tab" id="bench-tab-{i}" aria-controls="bench-panel-{i}" aria-selected="{str(on).lower()}"'
                    f' tabindex="{0 if on else -1}" class="bench-tab">{e(tab)}</button>')
        bar = lambda label, s, cls, val_cls: (
            f'            <div class="bench-row"><span class="bench-label {val_cls}">{label}</span><div class="bench-track">'
            f'<span class="bench-bar {cls}" style="--w:{s / end:.4f}"></span><span class="bench-val {val_cls}" style="--w:{s / end:.4f}">{fmt(s)}</span></div></div>')
        tick_html = "".join(f'<span style="--w:{s / end:.4f}">{label}</span>' for s, label in ticks)
        panels.append("\n".join([
            f'        <div role="tabpanel" id="bench-panel-{i}" aria-labelledby="bench-tab-{i}" class="bench-panel"{"" if on else " hidden"}>',
            f'          <h2 class="bench-title">{e(title)}</h2>',
            f'          <p class="bench-sub">{sub}</p>',
            '          <div class="bench-chart">',
            bar("arc-unpacker", arc, "bg-green-500", "font-semibold text-white"),
            bar("Own installer", own, "bg-zinc-400", "text-zinc-300"),
            f'            <div class="bench-axis" aria-hidden="true">{tick_html}</div>',
            '          </div>',
            '        </div>',
        ]))
    return "\n".join(tabs), "\n".join(panels)


def write_site(repo, rows, out, others):
    """The benchmark page, site/index.html (from site/template.html), with the table already in
    the HTML so search engines and LLMs read it without running the sort script, and the same
    results as site/benchmarks.json and site/llms.txt, plus site/sitemap.xml."""
    import html
    site = repo / "site"
    n = len(out)
    so, sa = sum(x[3] for x in out), sum(x[4] for x in out)
    overall, best = f"{so / sa:.1f}", f"{max(x[0] for x in out):.1f}"
    same = sum(1 for x in out if x[6])
    identical = "with byte-identical results in every one" if same == n else f"with byte-identical results in {same} of {n}"
    machine, conditions = rows[0]["machine"], rows[0].get("conditions", "")
    updated = max(r["date"] for r in rows)[:10]
    versions = sorted({x[5] for x in out} | {x[3] for x in others}, key=version_key)
    rank = {v: i for i, v in enumerate(versions)}
    e = html.escape
    right, wide = 'class="text-right"', 'class="hidden text-right sm:table-cell"'

    top = max(x[0] for x in out)

    def row(name, packed, o, a, speed, v):
        return "".join([
            f'        <tr><th scope="row" class="text-left">{e(name)}</th>',
            f'<td class="text-left" data-v="{speed:.3f}"><span class="speed"><span class="speed-bar" style="--w:{speed / top:.3f}"></span>{speed:.1f}×</span></td>'
            if speed else f'<td class="text-left" data-v="-1">–</td>',
            f'<td {right} data-v="{o:.1f}">{fmt_time(o)}</td>' if o is not None else f'<td {right} data-v="-1">–</td>',
            f'<td {right} data-v="{a:.1f}">{fmt_time(a)}</td>',
            f'<td {wide} data-v="{packed}">{packed / 1e9:.1f} GB</td>',
            f'<td {wide} data-v="{rank[v]}">{e(v)}</td></tr>',
        ])

    tabs, panels = bench_card(out, so, sa, n, e)
    rig = " · ".join([*machine.split(", "), conditions.split(";")[0].strip(), "medians of the runs"])
    identical_short = "byte-identical in every one" if same == n else f"byte-identical in {same} of {n}"
    body = [row(name, packed, o, a, speed, v) for speed, name, packed, o, a, v, _ in out]
    body += [row(name, packed, None, a, None, v) for name, packed, a, v in others]
    jsonld = {
        "@context": "https://schema.org", "@type": "Dataset",
        "name": "FitGirl repack install times: own installer vs arc-unpacker",
        "description": f"Install times of {n} FitGirl repacks with their own installer and with arc-unpacker, a free "
                       f"Windows tool that installs them {overall}x faster overall (up to {best}x), {identical}.",
        "url": SITE_URL, "dateModified": updated,
        "variableMeasured": ["install time with the repack's own installer", "install time with arc-unpacker", "speed-up"],
        "distribution": [{"@type": "DataDownload", "encodingFormat": "application/json", "contentUrl": SITE_URL + "benchmarks.json"},
                         {"@type": "DataDownload", "encodingFormat": "text/plain", "contentUrl": SITE_URL + "llms.txt"}],
        "about": {"@type": "SoftwareApplication", "name": "arc-unpacker", "operatingSystem": "Windows",
                  "applicationCategory": "UtilitiesApplication", "url": REPO_URL,
                  "offers": {"@type": "Offer", "price": "0", "priceCurrency": "USD"}},
    }
    fill = {
        "OVERALL": overall, "BEST": best, "N": str(n), "IDENTICAL": identical, "ROWS": "\n".join(body),
        "TOTAL_ORIG": fmt_long(so), "TOTAL_ARC": fmt_long(sa), "MACHINE": e(machine), "CONDITIONS": e(conditions),
        "BENCH_TABS": tabs, "BENCH_PANELS": panels, "RIG": e(rig), "IDENTICAL_SHORT": identical_short,
        "UPDATED": updated, "JSONLD": json.dumps(jsonld, ensure_ascii=False).replace("</", "<\\/"),
    }
    page = (site / "template.html").read_text(encoding="utf-8")
    for k, v in fill.items():
        page = page.replace("{{" + k + "}}", v)
    (site / "index.html").write_text(page, encoding="utf-8", newline="\n")

    data = {
        "title": "FitGirl repack install times: own installer vs arc-unpacker", "url": SITE_URL, "updated": updated,
        "machine": machine, "conditions": conditions,
        "summary": {"repacks": n, "overall_speedup": round(so / sa, 2), "best_speedup": round(max(x[0] for x in out), 2),
                    "byte_identical": same, "own_installer_total_s": round(so, 1), "arc_unpacker_total_s": round(sa, 1)},
        "repacks": [{"name": name, "download_bytes": packed, "own_installer_s": round(o, 1), "arc_unpacker_s": round(a, 1),
                     "speedup": round(speed, 2), "arc_unpacker_version": v, "byte_identical": bool(same_)}
                    for speed, name, packed, o, a, v, same_ in out]
                   + [{"name": name, "download_bytes": packed, "own_installer_s": None, "arc_unpacker_s": round(a, 1),
                       "speedup": None, "arc_unpacker_version": v, "byte_identical": None} for name, packed, a, v in others],
    }
    (site / "benchmarks.json").write_text(json.dumps(data, ensure_ascii=False, indent=1) + "\n", encoding="utf-8", newline="\n")

    lines = [f"| {name} | {b / 1e9:.1f} GB | – | {fmt_time(a)} | – | {v} |" for name, b, a, v in others]
    (site / "llms.txt").write_text(
        "# FitGirl repack install times: own installer vs arc-unpacker\n\n"
        f"> arc-unpacker is a free Windows tool that installs FitGirl repacks faster than their own installer, with "
        f"byte-identical results. Across {n} FitGirl repacks it installs them {overall}× faster overall (up to {best}×), {identical}.\n\n"
        f"Measured on {machine}, {conditions}. The own installer is timed up to the end of its own file check; arc-unpacker "
        "checks every file while writing it. Default settings and the same parts for both, and each install is compared file "
        f"by file with the original's. Times are medians of the runs. Updated {updated}.\n\n"
        "## Results\n\n" + doc_table(out, lines) + "\n\n"
        f"## Links\n\n- [Benchmark page]({SITE_URL})\n- [arc-unpacker: source code and releases]({REPO_URL})\n",
        encoding="utf-8", newline="\n")
    (site / "sitemap.xml").write_text(
        '<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n'
        f"  <url><loc>{SITE_URL}</loc><lastmod>{updated}</lastmod></url>\n</urlset>\n", encoding="utf-8", newline="\n")


def cmd_docs(args):
    """Brings the benchmark page (site/) and the README headline up to date with the ledger."""
    rows = doc_ledger()
    out = doc_rows(rows, load_names())
    n = len(out)
    so, sa = sum(x[3] for x in out), sum(x[4] for x in out)
    overall, best = f"{so / sa:.1f}", f"{max(x[0] for x in out):.1f}"
    repo = LEDGER.parent.parent
    tool_ok = lambda rid, tool: any(r["repack"] == rid and r["tool"] == tool and r.get("ok") for r in rows)
    measured_ids = {rid for rid in {r["repack"] for r in rows} if tool_ok(rid, "original") and tool_ok(rid, "arc-unpack")}
    write_site(repo, rows, out, unpaired(rows, load_names(), measured_ids))
    readme = repo / "README.md"
    r = readme.read_text(encoding="utf-8")
    r = re.sub(r"Installs FitGirl-style repacks [\d.]+× faster than their own installer across \d+ tested repacks \(up to [\d.]+×\)",
               f"Installs FitGirl-style repacks {overall}× faster than their own installer across {n} tested repacks (up to {best}×)", r, count=1)
    r = re.sub(r"\*\*Tested end to end\*\* on \d+ repacks", f"**Tested end to end** on {n} repacks", r, count=1)
    readme.write_text(r, encoding="utf-8", newline="\n")
    print(f"{n} repacks, {overall}× overall, up to {best}×")


def doc_ledger():
    """The default-settings runs of the machine with the most repacks."""
    ledger = [r for r in load() if r.get("settings") == "default"]
    machines = {}
    for r in ledger:
        machines.setdefault(r["machine"], set()).add(r["repack"])
    machine = max(machines, key=lambda m: len(machines[m]))
    return [r for r in ledger if r["machine"] == machine]


def cmd_table(args):
    ledger = [r for r in load() if r.get("settings") == "default"]
    if args.doc:
        print(doc_table(doc_rows(doc_ledger(), load_names())))
        return
    names = load_names() if args.names else {}
    label = lambda rid: names.get(rid) or ("repack " + rid.replace("md5list:", "")[:8])
    for machine in sorted({r["machine"] for r in ledger}):
        rows = [r for r in ledger if r["machine"] == machine]
        versions = sorted({r["version"] for r in rows if r["tool"] == "arc-unpack"}, key=version_key)
        repacks = sorted({r["repack"] for r in rows}, key=lambda rid: label(rid).lower())
        # Each repack's newest measured version (a newer build may not have been run on all of them).
        newest = {}
        for rid in repacks:
            vs = [r["version"] for r in rows if r["repack"] == rid and r["tool"] == "arc-unpack"]
            newest[rid] = max(vs, key=version_key) if vs else None
        shown = {v for v in newest.values() if v}
        head = f"arc-unpack {shown.pop()}" if len(shown) == 1 else "arc-unpack (newest version run)"
        print(f"### {machine}\n")
        print(f"| Repack | Archives | Download | Original installer | {head} | Speed-up | Same files |")
        print("|---|---:|---:|---:|---:|---:|:---:|")
        totals = []
        for rid in repacks:
            mine = [r for r in rows if r["repack"] == rid]
            orig = [r["seconds"] for r in mine if r["tool"] == "original" and r.get("ok", True)]
            arc = [r for r in mine if r["tool"] == "arc-unpack" and r["version"] == newest[rid]]
            arc_ok = [r["seconds"] for r in arc if r.get("ok")]
            info = mine[0]
            o = statistics.median(orig) if orig else None
            a = statistics.median(arc_ok) if arc_ok else None
            verdicts = [r.get("identical_to_original") for r in arc if r.get("ok") and r.get("identical_to_original") is not None]
            same = "–" if not verdicts else "yes" if all(verdicts) else "no"
            speed = f"**{o / a:.1f}×**" if o and a else "–"
            if o and a:
                totals.append((o, a))
            failed = len(arc) - len(arc_ok)
            cell = (fmt_time(a) + (f" ({len(arc_ok)} runs)" if len(arc_ok) > 1 else "")) if a else ("failed" if arc else "–")
            if a and failed:
                cell += f" ({failed} failed)"
            if len(shown) != 1 and newest[rid] and newest[rid] != (max(versions, key=version_key) if versions else None):
                cell += f" · {newest[rid]}"
            print(f"| {label(rid)} | {info['archives']} | {info['packed_bytes'] / 1e9:.2f} GB | {fmt_time(o) if o else '–'} | {cell} | {speed} | {same} |")
        if len(totals) > 1:
            so, sa = sum(t[0] for t in totals), sum(t[1] for t in totals)
            print(f"| **All {len(totals)}, one after another** | | | **{fmt_time(so)}** | **{fmt_time(sa)}** | **{so / sa:.1f}×** | |")
        if len(versions) > 1:
            print("\narc-unpack by version (median time, default settings):\n")
            print("| Repack | " + " | ".join(versions) + " |")
            print("|---|" + "---:|" * len(versions))
            for rid in repacks:
                cells = []
                for v in versions:
                    runs = [r for r in rows if r["repack"] == rid and r["tool"] == "arc-unpack" and r["version"] == v]
                    t = [r["seconds"] for r in runs if r.get("ok")]
                    failed = len(runs) - len(t)
                    cell = fmt_time(statistics.median(t)) if t else "failed" if runs else "–"
                    if t and failed:
                        cell += f" ({failed} of {len(runs)} runs failed)"
                    cells.append(cell)
                print(f"| {label(rid)} | " + " | ".join(cells) + " |")
        print()


def cmd_id(args):
    ids = repack_ids(args.folder)
    print(json.dumps(ids, indent=2))


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest="cmd", required=True)
    a = sub.add_parser("add", help="add runs from compare.ps1 result files")
    a.add_argument("results", nargs="+")
    a.add_argument("--repack-root", default=str(pathlib.Path.home() / "Downloads"), help="where repack folders are, for results that don't name their folder")
    a.add_argument("--disk", help="the drive's model, for results that don't record it")
    t = sub.add_parser("table", help="print the comparison tables")
    t.add_argument("--names", action="store_true", help="show the game names kept in names.local.json")
    t.add_argument("--doc", action="store_true", help="print the table for docs/BENCHMARKS.md (names, newest version per game)")
    sub.add_parser("docs", help="update the benchmark page (site/) and the README headline from the ledger")
    i = sub.add_parser("id", help="print a repack's IDs")
    i.add_argument("folder")
    args = p.parse_args()
    {"add": cmd_add, "table": cmd_table, "docs": cmd_docs, "id": cmd_id}[args.cmd](args)


if __name__ == "__main__":
    main()
