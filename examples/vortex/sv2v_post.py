#!/usr/bin/env python3
"""Make sv2v's Vortex output elaborate in iverilog.

Usage: sv2v_post.py vortex_sv2v.v      (rewrites the file in place)

Two things iverilog cannot do with it, neither of them logic:

1. sv2v turns each elaboration-time check (`STATIC_ASSERT`) into

       if (<condition>) begin : g_static_assert_at_line_N
           initial $display("Error [elaboration] ...");
       end

   and some conditions call a package function from a scope where iverilog
   does not find it. The blocks are removed.

2. sv2v copies a package's constant functions (widths: `arb_sel_bits`,
   `cache_bypass_tag_width`, ...) into the generate scope of whichever inlined
   interface or module used them first, and refers to them from elsewhere by a
   hierarchical name (`Vortex.g_clusters[i].cluster.VX_gpu_pkg_f(...)`).
   iverilog does not resolve a hierarchical function in a constant expression.
   Every copy of such a function has the same body and depends only on its
   arguments (checked here), so each is also declared once at the top of every
   module that calls it, and the hierarchical prefix is dropped.
"""
import re
import sys

KEYWORDS = {"function", "automatic", "endfunction", "input", "integer", "reg", "signed", "begin", "end",
            "if", "else", "for", "case", "endcase", "default", "while", "localparam", "parameter"}


def main():
    p = sys.argv[1]
    lines = open(p, encoding="ascii").read().split("\n")

    # ---- 1. static asserts
    out, n_assert, k = [], 0, 0
    while k < len(lines):
        s = lines[k].lstrip()
        if s.startswith("if (") and re.search(r"\bbegin : g_static_assert_at_line_\d+\s*$", s):
            assert lines[k + 1].lstrip().startswith('initial $display("Error [elaboration]'), k + 2
            assert lines[k + 2].strip() == "end", k + 3
            k += 3
            n_assert += 1
            continue
        out.append(lines[k])
        k += 1
    lines = out

    # ---- 2. constant functions: every definition, by name
    head = re.compile(r"^(\t*)function\s+(?:automatic\s+)?(?:[\w\[\]:\- ]*\s)?(\w+);\s*$")
    defs = {}          # name -> set of bodies (indentation stripped)
    top_defs = []      # per module: names declared at module level
    module_of = []     # line index -> module number (or -1)
    mod, k = -1, 0
    spans = []         # (module, first line, last line, name, indent)
    while k < len(lines):
        if lines[k].startswith("module "):
            mod += 1
            top_defs.append(set())
        m = head.match(lines[k])
        if m:
            e = k
            while lines[e].strip() != "endfunction":
                e += 1
            body = "\n".join(x.strip() for x in lines[k:e + 1])
            defs.setdefault(m.group(2), set()).add(body)
            if len(m.group(1)) == 1:
                top_defs[mod].add(m.group(2))
            k = e
        k += 1

    def pure(name):
        bodies = defs[name]
        if len(bodies) != 1:
            return False
        body = next(iter(bodies))
        args = set(re.findall(r"^input\s+(?:[\w\[\]:\- ]*\s)?(\w+);$", body, re.M))
        local = set(re.findall(r"^(?:integer|reg)\s+(?:[\w\[\]:\- ]*\s)?(\w+);$", body, re.M))
        ids = set(re.findall(r"(?<![\w$'])[A-Za-z_]\w*", body))
        return ids <= args | local | KEYWORDS | {name} | set(defs)

    text = "\n".join(lines)
    hier = re.compile(r"\b(?:\w+(?:\[\w+\])?\.)+(\w+)\(")

    def close(names):
        """names plus the functions they call; None if one is not a single-bodied function of its arguments"""
        todo, seen = list(names), set()
        while todo:
            f = todo.pop()
            if f in seen:
                continue
            if not pure(f):
                return None
            seen.add(f)
            todo += [g for g in defs if g != f and re.search(r"\b%s\(" % g, next(iter(defs[f])))]
        return seen

    # functions referred to by a hierarchical name. One whose body also reads package constants
    # is left alone: iverilog resolves those references where they occur.
    hoist = set()
    for name in sorted({m.group(1) for m in hier.finditer(text) if m.group(1) in defs}):
        hoist |= close({name}) or set()
    text = hier.sub(lambda m: m.group(1) + "(" if m.group(1) in hoist else m.group(0), text)

    # declare them at the top of every module that calls one and does not have it there
    parts = re.split(r"(?m)^(?=module )", text)
    n_decl = 0
    for i, part in enumerate(parts):
        if not part.startswith("module "):
            continue
        mod_no = sum(1 for q in parts[:i] if q.startswith("module "))
        called = close({f for f in hoist if re.search(r"\b%s\(" % f, part)})
        missing = sorted(called - top_defs[mod_no])
        if not missing:
            continue
        first = part.index("\n") + 1            # `module X (` ... `);`, or `module X;`
        end = first if part[:first].rstrip().endswith(";") else part.index("\n);\n") + 4
        decl = "".join("\t" + next(iter(defs[f])).replace("\n", "\n\t") + "\n" for f in missing)
        parts[i] = part[:end] + decl + part[end:]
        n_decl += len(missing)
    open(p, "w", encoding="ascii", newline="\n").write("".join(parts))
    print("%d static-assert blocks removed; %d constant functions (%s) declared at module level in %d places"
          % (n_assert, len(hoist), ", ".join(sorted(hoist)), n_decl))


if __name__ == "__main__":
    main()
