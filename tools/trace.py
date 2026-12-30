import sys, re, struct, collections
import os; sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from wasmdis import Wasm, uleb, sleb
w = Wasm(sys.argv[1])
b = w.b
tab = {}
j, _ = w.secs[9][0]; n, j = uleb(b, j)
for _ in range(n):
    flag, j = uleb(b, j)
    if flag == 2: _, j = uleb(b, j)
    off, j = sleb(b, j+1); j += 1
    if flag == 2: j += 1
    cnt, j = uleb(b, j)
    for i in range(cnt): fi, j = uleb(b, j); tab[off + i] = fi
mem = {a: d for a, d in w.data if a is not None}
def rd32(a):
    for base, d in mem.items():
        if base <= a and a + 4 <= base + len(d): return struct.unpack_from("<I", d, a - base)[0]
OPS = {f: list(w.decode(f)) for f in w.funcs()}
ops = OPS[1241]
const_pos = collections.defaultdict(list)
for k, (_, o, i) in enumerate(ops):
    if o == 0x41: const_pos[i].append(k)
def find_addr(nm):
    full = ("sayo_device_" + nm).encode(); res = []
    for addr, d in w.data:
        if addr is None: continue
        for m in re.finditer(re.escape(full), d): res.append(addr + m.start())
    return res
def roots(nm):
    cands = set(); L = len("sayo_device_" + nm)
    for a in find_addr(nm):
        for k in const_pos.get(a, []):
            near = [i for _, o, i in ops[max(0,k-4):k+4] if o == 0x41]
            if L not in near: continue
            for _, o, i in ops[k:k+250]:
                if o == 0x41 and isinstance(i, int) and 0x100000 <= i < 0x120000:
                    for off in range(0, 24, 4):
                        t = rd32(i + off)
                        if t in tab: cands.add(tab[t])
    return cands
def tree(f, depth):
    seen, fr = {f}, [f]
    for _ in range(depth):
        nx = []
        for g in fr:
            for _, o, c in OPS.get(g, []):
                if o == 0x10 and c >= w.n_imports and c not in seen: seen.add(c); nx.append(c)
        fr = nx
    return seen
