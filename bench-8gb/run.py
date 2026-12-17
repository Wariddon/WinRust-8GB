"""Windows x64. Run with Python 3, Git and Cargo. Place generated files outside the source tree."""
import csv, os, re, statistics, subprocess, sys, tempfile
from pathlib import Path
here=Path(__file__).resolve().parent
repo=here.parent
baseline='544e8c9194aee47f280dd52441d1fbc4d0aa9f1e'
out=Path(sys.argv[1]).resolve()
out.mkdir(parents=True,exist_ok=True)
build=out/'bench-build'
(build/'src').mkdir(parents=True,exist_ok=True)
def orig(path):
    return subprocess.check_output(['git','show',baseline+':'+path],cwd=repo).decode('utf8').replace('\r\n','\n')
def part(s,a,b):
    i=s.index(a)
    return s[i:s.index(b,i)]
def read(p): return (repo/p).read_text(encoding='utf8')
rs='plugins/rust-search/src/'
code='#![allow(dead_code)]\n'
for version,src in [('old',orig(rs+'main.rs')),('new',read(rs+'main.rs'))]:
    code+='mod '+version+' {\nuse std::{mem::size_of,io::{self,Write}};\n'
    # Extract unmodified search and index algorithms. Add visibility for the comparison driver.
    body=part(src,'/// Compact file index.', 'fn open_volume(')+part(src,'fn full_path(', 'fn render(')
    for sym in ('struct Index {','fn new()','fn insert(','fn query(','fn query_with_limit('):
        body=body.replace(sym,'pub(super) '+sym)
    code+=body
    if version=='new':
        code+=part(read('common/src/search.rs'),'pub struct Exclude {','pub fn parse_excludes(')
        budget=read(rs+'budget.rs')
        code+='mod candidates {\n'+read(rs+'candidates.rs')+'\n}\n'
        code+='mod budget { use std::thread;\n'+part(budget,'fn pressure(', 'pub fn start(')+part(budget,'pub fn capacity()', 'pub fn workers(')+part(budget,'fn limit(', '/// Only for background')
        code+='pub fn workers(n:usize)->usize {limit(capacity(),n,0)}\n'
        code+='pub fn simulated(c:u32,r:u32)->usize {limit(capacity(),super::super::N as usize+1,pressure(c,r))} }\n'
        code+='pub fn policy(c:u32,r:u32)->usize {budget::simulated(c,r)}\n'
    code+='}\n'
code+=(here/'measure.rs').read_text(encoding='utf8')
(build/'src/main.rs').write_text(code,encoding='utf8')
(build/'Cargo.toml').write_text('[package]\nname="compare8"\nversion="0.1.0"\nedition="2024"\n[dependencies]\nrayon="=1.12.0"\n[features]\nheap=[]\n[workspace]\n',encoding='utf8')
os.environ.pop('CARGO_TARGET_DIR',None)
cargo=['cargo']+(['+'+os.environ['BENCH_TOOLCHAIN']] if 'BENCH_TOOLCHAIN' in os.environ else [])
for key,args in [('timing',[]),('heap',['--features','heap'])]:
    subprocess.run(cargo+['build','--release','-j','1']+args,cwd=build,check=True)
    if '--build-only' in sys.argv: continue
    data=subprocess.check_output([build/'target/release/compare8.exe'],cwd=build).decode('utf8')
    (out/(key+'.csv')).write_text(data,encoding='utf8')
if '--build-only' in sys.argv: sys.exit()
def rows(key):
    return list(csv.DictReader((out/(key+'.csv')).read_text().splitlines()))
timing,heap=rows('timing'),rows('heap')
with (out/'summary.csv').open('w',newline='',encoding='utf8') as f:
    w=csv.writer(f)
    w.writerow(['case','policy','workers','hits','median_ms','avg_cpu_ms','median_peak_bytes'])
    for case,mode in dict.fromkeys((r['case'],r['policy']) for r in timing):
        t,h=([r for r in table if r['case']==case and r['policy']==mode] for table in (timing,heap))
        elapsed=statistics.median(float(r['wall_ms_total'])/int(r['iterations']) for r in t)
        cpu=sum(float(r['cpu_ms_total']) for r in t)/sum(int(r['iterations']) for r in t)
        peak=statistics.median(int(r['peak_bytes']) for r in h)
        w.writerow([case,mode,t[0]['workers'],t[0]['hits'],round(elapsed,3),round(cpu,3),peak])
print((out/'summary.csv').read_text())
# Deterministic replay of key intervals, no UI automation. Start skips one-letter terms.
old_alt=int(re.search(r'SetTimer\(h, T_DEBOUNCE, (\d+)',orig(rs+'bin/rs-launcher.rs')).group(1))
old_start=int(re.search(r'wait_timeout_while\(lock.lock.*?from_millis\((\d+)',orig('plugins/topbar/src/fly.rs')).group(1))
new=int(re.search(r'DEBOUNCE_MS: u32 = (\d+)',read('common/src/search.rs')).group(1))
with (out/'typing.csv').open('w',newline='',encoding='utf8') as f:
    w=csv.writer(f)
    w.writerow(['ui','key_gap_ms','before_ms','after_ms','before_requests','after_requests'])
    for name,old,minimum in [('Alt+Space',old_alt,1),('Start',old_start,2)]:
        for gap in [50,120,170,250]:
            def requests(delay): return 1+sum(gap>=delay for i in range(minimum,len('rustcode')))
            w.writerow([name,gap,old,new,requests(old),requests(new)])
print((out/'typing.csv').read_text())
