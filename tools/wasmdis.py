"""Minimal wasm decoder: sections, data segments, function bodies -> instruction lists."""
import struct, sys

def uleb(b, i):
    r = s = 0
    while True:
        x = b[i]; i += 1; r |= (x & 0x7f) << s; s += 7
        if x < 0x80: return r, i

def sleb(b, i):
    r = s = 0
    while True:
        x = b[i]; i += 1; r |= (x & 0x7f) << s; s += 7
        if x < 0x80:
            if x & 0x40: r -= 1 << s
            return r, i

class Wasm:
    def __init__(self, path):
        self.b = b = open(path, "rb").read()
        self.secs = {}
        i = 8
        while i < len(b):
            sid = b[i]; size, j = uleb(b, i + 1)
            self.secs.setdefault(sid, []).append((j, size)); i = j + size
        self.n_imports = self._count_func_imports()
        self.bodies = self._bodies()
        self.data = self._data()

    def _count_func_imports(self):
        if 2 not in self.secs: return 0
        b = self.b; j, _ = self.secs[2][0]; n, j = uleb(b, j); cnt = 0
        for _ in range(n):
            for _ in range(2):
                l, j = uleb(b, j); j += l
            kind = b[j]; j += 1
            if kind == 0: _, j = uleb(b, j); cnt += 1
            elif kind == 1: j += 1; f = b[j]; j += 1; _, j = uleb(b, j); j = uleb(b, j)[1] if f & 1 else j
            elif kind == 2:
                f = b[j]; j += 1; _, j = uleb(b, j)
                if f & 1: _, j = uleb(b, j)
            elif kind == 3: j += 2
        return cnt

    def _bodies(self):
        b = self.b; j, _ = self.secs[10][0]; n, j = uleb(b, j); out = []
        for _ in range(n):
            size, j = uleb(b, j); end = j + size; k = j
            nl, k = uleb(b, k)
            for _ in range(nl): _, k = uleb(b, k); k += 1
            out.append((k, end)); j = end
        return out

    def _data(self):
        b = self.b; j, _ = self.secs[11][0]; n, j = uleb(b, j); segs = []
        for _ in range(n):
            flag, j = uleb(b, j)
            addr = None
            if flag in (0, 2):
                if flag == 2: _, j = uleb(b, j)
                op = b[j]; j += 1; addr, j = sleb(b, j); assert b[j] == 0x0b; j += 1
            size, j = uleb(b, j); segs.append((addr, b[j:j + size])); j += size
        return segs

    def find_str(self, s):
        for addr, d in self.data:
            k = d.find(s)
            if k >= 0 and addr is not None: return addr + k
        return None

    def decode(self, fidx):
        """yield (offset, opcode, imm) for function index fidx (absolute index)."""
        b = self.b; i, end = self.bodies[fidx - self.n_imports]
        while i < end:
            off = i; op = b[i]; i += 1; imm = None
            if op in (0x02, 0x03, 0x04):
                if b[i] == 0x40 or b[i] >= 0x6f: i += 1
                else: _, i = sleb(b, i)
            elif op in (0x0c, 0x0d, 0x10, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0xd2):
                imm, i = uleb(b, i)
            elif op == 0x0e:
                n, i = uleb(b, i); tg = []
                for _ in range(n + 1): t, i = uleb(b, i); tg.append(t)
                imm = tg
            elif op == 0x11: _, i = uleb(b, i); _, i = uleb(b, i)
            elif op == 0x1c: n, i = uleb(b, i); i += n
            elif 0x28 <= op <= 0x3e: _, i = uleb(b, i); imm, i = uleb(b, i)
            elif op in (0x3f, 0x40): i += 1
            elif op == 0x41: imm, i = sleb(b, i)
            elif op == 0x42: imm, i = sleb(b, i)
            elif op == 0x43: i += 4
            elif op == 0x44: i += 8
            elif op == 0xd0: i += 1
            elif op == 0xfc:
                sub, i = uleb(b, i); op = 0xfc00 | sub
                if sub in (8,): _, i = uleb(b, i); i += 1
                elif sub in (9, 13): _, i = uleb(b, i)
                elif sub == 10: i += 2
                elif sub == 11: i += 1
                elif sub in (12, 14): _, i = uleb(b, i); _, i = uleb(b, i)
                elif sub in (15, 16, 17): _, i = uleb(b, i)
            elif op == 0xfe:
                sub, i = uleb(b, i); op = 0xfe00 | sub
                if sub == 3: i += 1
                else: _, i = uleb(b, i); _, i = uleb(b, i)
            elif op == 0xfd:
                raise ValueError("simd not supported")
            yield off, op, imm

    def funcs(self):
        return range(self.n_imports, self.n_imports + len(self.bodies))
