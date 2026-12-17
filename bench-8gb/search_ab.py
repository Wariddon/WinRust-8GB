"""Run two rs Release test binaries with index_ab::mapped_queries against one synthetic snapshot."""
import argparse
import csv
import os
from pathlib import Path
import re
import statistics
import subprocess
import tempfile


def run(exe, path, mode, workers):
    text = subprocess.check_output(
        [str(exe.resolve()), "--exact", "index_ab::mapped_queries", "--ignored", "--nocapture", "--test-threads=1"],
        env=dict(os.environ, AB_INDEX=str(path), AB_MODE=mode, AB_WORKERS=str(workers)),
        text=True, timeout=120,
    )
    if "1 passed" not in text:
        raise RuntimeError(text)
    return text


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("before", "after", "out"):
        parser.add_argument(key, type=Path)
    parser.add_argument("--pairs", type=int, default=6)
    parser.add_argument("--workers", type=int, default=2)
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    labels = ["ไทย", "notepad.exe", "report", "main.rs", "เอกสาร", "ไทย json", "übe", "ไม่พบ"]
    expected = {}
    versions = [("before", args.before), ("after", args.after)]
    with tempfile.TemporaryDirectory(dir=args.out) as tmp, \
            (args.out / "queries.csv").open("w", newline="", encoding="utf-8-sig") as qf, \
            (args.out / "memory.csv").open("w", newline="", encoding="utf8") as mf:
        path = Path(tmp).resolve() / "index.bin"
        run(args.before, path, "prepare", args.workers)
        qw, mw = csv.writer(qf), csv.writer(mf)
        qw.writerow("pair version round query us hits digest ws_bytes".split())
        mw.writerow("pair version load_us load_private load_ws final_private final_ws peak_ws".split())
        for pair in range(args.pairs):
            for version, exe in (versions if pair % 2 == 0 else versions[::-1]):
                text = run(exe, path, version, args.workers)
                queries = re.findall(r"AB_Q (\d+) (\d+) (\d+) (\d+) (\d+) (\d+)", text)
                memory = re.search(r"AB_M (\d+) (\d+) (\d+) (\d+) (\d+) (\d+)", text)
                if not memory or len(queries) != 6 * len(labels):
                    raise ValueError(text)
                thai_us = []
                for r, k, us, hits, digest, ws in queries:
                    if expected.setdefault(k, (hits, digest)) != (hits, digest):
                        raise ValueError(f"Results differ for query {k}")
                    if r != "0" and k == "0":
                        thai_us.append(int(us))
                    qw.writerow([pair, version, r, labels[int(k)], us, hits, digest, ws])
                mw.writerow([pair, version, *memory.groups()])
                qf.flush()
                mf.flush()
                print(pair, version, "ws MiB", round(int(memory[5]) / 2**20, 2),
                      "thai ms", statistics.median(thai_us) / 1000, flush=True)


if __name__ == "__main__":
    main()
