"""Small C preprocessor, enough for the riscv-tests assembler sources:
#include "", #define (object, function, named variadic `code...`), ##,
#if(n)def/#else/#endif/#undef, comments."""
import os
import re

TOK = re.compile(r'"(?:\\.|[^"\\])*"|\'(?:\\.|[^\'\\])*\'|[A-Za-z_]\w*|\d\w*|##|\s+|.', re.S)


def toks(s):
    return TOK.findall(s)


class Unterminated(Exception):
    pass


class Cpp:
    def __init__(self, dirs):
        self.dirs = dirs
        self.m = {}
        self.out = []

    def run(self, path):
        self.file(path)
        return "\n".join(self.out) + "\n"

    def file(self, path):
        text = open(path, encoding="utf8").read().replace("\r\n", "\n")
        text = re.sub(r"/\*.*?\*/", " ", text, flags=re.S)
        text = re.sub(r"\\[ \t]*\n", " ", text)
        live = [True]
        held = ""
        for line in text.split("\n"):
            line = re.sub(r"//.*", "", line)
            d = re.match(r"\s*#\s*(include|define|undef|ifndef|ifdef|else|endif)\b\s*(.*)", line)
            if d:
                k, rest = d.groups()
                if k in ("ifdef", "ifndef"):
                    live.append(live[-1] and ((rest.split()[0] in self.m) == (k == "ifdef")))
                elif k == "else":
                    v = live.pop()
                    live.append(live[-1] and not v)
                elif k == "endif":
                    live.pop()
                elif not live[-1]:
                    pass
                elif k == "include":
                    n = re.match(r'"(.*)"', rest).group(1)
                    for c in [os.path.join(x, n) for x in self.dirs + [os.path.dirname(path)]]:
                        if os.path.exists(c):
                            self.file(c)
                            break
                    else:
                        raise SystemExit("no include " + n)
                elif k == "undef":
                    self.m.pop(rest.strip(), None)
                else:
                    g = re.match(r"(\w+)(\(([^)]*)\))?\s*(.*)", rest)
                    args = None if g.group(2) is None else [a.strip() for a in g.group(3).split(",")]
                    if args == [""]:
                        args = []
                    self.m[g.group(1)] = (args, g.group(4).strip())
                continue
            if not live[-1] or re.match(r"\s*#", line):
                continue
            held += line
            try:
                self.out.append("".join(self.expand(toks(held), frozenset())))
                held = ""
            except Unterminated:  # call continues on the next line
                held += " "
        if held.strip():
            raise SystemExit("unterminated call in " + path)
        if len(live) != 1:
            raise SystemExit("unbalanced #if in " + path)

    def expand(self, t, hide):
        out, i = [], 0
        while i < len(t):
            x = t[i]
            if x not in self.m or x in hide:
                out.append(x)
                i += 1
                continue
            args, body = self.m[x]
            if args is None:
                out += self.expand(toks(body), hide | {x})
                i += 1
                continue
            j = i + 1
            while j < len(t) and t[j].isspace():
                j += 1
            if j >= len(t) or t[j] != "(":
                out.append(x)
                i += 1
                continue
            depth, vals, cur = 0, [], []
            variadic = bool(args) and args[-1].endswith("...")
            while True:
                if j >= len(t):
                    raise Unterminated(x)
                c = t[j]
                depth += (c == "(") - (c == ")")
                if depth == 0:
                    break
                if c == "(" and depth == 1:
                    pass
                elif c == "," and depth == 1 and not (variadic and len(vals) == len(args) - 1):
                    vals.append(cur)
                    cur = []
                else:
                    cur.append(c)
                j += 1
            vals.append(cur)
            names = [a.rstrip(".") for a in args]
            if len(vals) < len(names):
                vals += [[] for _ in range(len(names) - len(vals))]
            if len(vals) != len(names) and names:
                raise SystemExit("%s: %d args for %d" % (x, len(vals), len(names)))
            raw = {n: toks("".join(v).strip()) for n, v in zip(names, vals)}
            pre = {n: self.expand(v, hide) for n, v in raw.items()}
            b = [y for y in toks(re.sub(r"\s*##\s*", "##", body))]
            r, k = [], 0
            while k < len(b):
                paste = (k + 1 < len(b) and b[k + 1] == "##") or (k > 0 and b[k - 1] == "##")
                if b[k] == "##":
                    pass
                elif b[k] in raw:
                    r += raw[b[k]] if paste else pre[b[k]]
                else:
                    r.append(b[k])
                if not (paste or b[k] == "##"):
                    r.append("\0")  # token boundary
                elif k + 1 < len(b) and b[k + 1] != "##" and b[k] != "##":
                    r.append("\0")
                k += 1
            glued = "".join(r).split("\0")
            flat = [z for part in glued for z in toks(part)]
            out += self.expand(flat, hide | {x})
            i = j + 1
        return out
