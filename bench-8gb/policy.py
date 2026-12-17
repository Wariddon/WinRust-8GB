"""Run isolated Release test binaries. Pass --before for the exact Eco test binary."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import statistics as stats

parser = argparse.ArgumentParser()
parser.add_argument('output', type=Path)
parser.add_argument('--before', type=Path)
parser.add_argument('--search', type=Path)
parser.add_argument('--launcher', type=Path)
parser.add_argument('--count', type=int, default=7_480_000)
parser.add_argument('--pairs', type=int, default=6)
args = parser.parse_args()
args.output.mkdir(exist_ok=True, parents=True)

def run(binary, name, **opts):
    text = subprocess.check_output([str(binary.resolve()), '--exact', name, '--ignored',
                                    '--nocapture', '--test-threads=1'],
                                   env=dict(os.environ, **opts), text=True, timeout=100)
    if '1 passed' not in text:
        raise RuntimeError(text)
    return text

def save(name, rows):
    (args.output / (name + '.json')).write_text(json.dumps(rows, indent=2) + '\n', encoding='utf8')

def search():
    rows = []
    with tempfile.TemporaryDirectory(dir=args.output) as folder:
        env = dict(AB_INDEX=str(Path(folder).resolve() / 'fixture.bin'), AB_COUNT=str(args.count))
        run(args.search, 'index_ab::compare', AB_MODE='prepare', **env)
        for i in range(args.pairs):
            for mode in (['before', 'after'] if i % 2 == 0 else ['after', 'before']):
                binary = (args.before or args.search) if mode == 'before' else args.search
                output = run(binary, 'index_ab::compare', AB_MODE=mode, **env)
                result = re.search(r'AB_INDEX (\d+) (\d+) (\d+) (\d+) (\d+) (\d+) (\[.*?\]) (\[.*?\])', output)
                if not result:
                    raise ValueError(output)
                load, private, ws, peak, final_ws, digest, hits, queries = result.groups()
                row = dict(pair=i, mode=mode, count=args.count, load_us=int(load), private_delta=int(private),
                           working_set=int(ws), peak_ws=int(peak), final_ws=int(final_ws), digest=digest,
                           hits=json.loads(hits), query_us=json.loads(queries))
                rows.append(row)
                if digest != rows[0]['digest'] or row['hits'] != rows[0]['hits']:
                    raise ValueError('Results differ')
                save('index', rows)
                print(i, mode, round(int(load)/1000), round(int(private)/2**20, 2),
                      round(stats.median(row['query_us'])/1000, 2), flush=True)

if args.search:
    search()

if args.launcher:
    output = run(args.launcher, 'monitor::growth::tests::compare')
    m = re.search(r'AB_GROWTH (\d+) (\d+) (\d+) (\d+) (\[.*?\]) (\[.*?\])', output)
    spike, tp, fp, first, before, after = m.groups()
    save('growth', dict(traces=240, positives=80, baseline_spikes=int(spike), before_specific=0,
                        true_positives=int(tp), false_positives=int(fp), first_min=int(first),
                        before_ns=json.loads(before), after_ns=json.loads(after)))
    print('growth', tp, fp, stats.median(json.loads(after)), flush=True)
    for key, fields, pairs in [('sleep', ['cpu_ticks', 'elapsed_us', 'wake_us'], 6),
                               ('focus', ['fg_ticks', 'bg_ticks', 'elapsed_us', 'bg_tail_ticks'], 6)]:
        out = run(args.launcher, 'app_policy::tests::' + key + '_ab')
        rows = []
        for pair, mode, values in re.findall('AB_' + key.upper() + r' (\d+) (\w+) ([0-9 ]+)', out):
            row = dict(zip(fields, map(int, values.split()), strict=True))
            rows.append(dict(pair=int(pair), mode='after' if mode == 'true' else 'before', **row))
        assert len(rows) == pairs * 2
        save(key, rows)
        print(key, len(rows), flush=True)
