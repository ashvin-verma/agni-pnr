"""Corpus and vocabulary of the LM chip (docs/llm_chip.md).

Text: Lewis Carroll, "Alice's Adventures in Wonderland" (1865) and "Through the
Looking-Glass" (1871), both in the public domain. The files come from Project
Gutenberg (ebooks 11 and 12); their header and licence footer are cut off here,
and the text is not kept in git: `load()` downloads it once into CACHE.

Normalisation: lower case, 32 symbols = a-z, space and , . ' ! ?  (5 bits).
Quotes and other marks are dropped, dashes become spaces, ; and : become commas,
white space runs become one space.
"""
import os
import re
import urllib.request

VOCAB = "abcdefghijklmnopqrstuvwxyz ,.'!?"
assert len(VOCAB) == 32
STOI = {c: i for i, c in enumerate(VOCAB)}
SPACE = STOI[" "]
URLS = [("alice.txt", "https://www.gutenberg.org/cache/epub/11/pg11.txt"),
        ("glass.txt", "https://www.gutenberg.org/cache/epub/12/pg12.txt")]
CACHE = os.environ.get("LLM_CORPUS", os.path.join(os.path.dirname(os.path.abspath(__file__)), "corpus_cache"))


def strip_gutenberg(t):
    a = t.index("*** START OF THE PROJECT GUTENBERG EBOOK")
    a = t.index("\n", a) + 1
    b = t.index("*** END OF THE PROJECT GUTENBERG EBOOK")
    return t[a:b]


def normalise(t):
    t = re.sub(r"\[[^\]]*\]", " ", t).lower()      # [Illustration] and the like
    for a, b in (("\u2019", "'"), ("\u2018", "'"), ("\u2014", " "), ("-", " "), (";", ","), (":", ",")):
        t = t.replace(a, b)
    t = "".join(c if c in STOI or c.isspace() else "" for c in t)
    t = re.sub(r"\s+", " ", t)
    t = re.sub(r" ([,.!?])", r"\1", t)       # no space before a mark
    return t.strip()


def load():
    """The two books, normalised. Returns (train text, validation text): the last tenth of
    each book is validation."""
    os.makedirs(CACHE, exist_ok=True)
    tr, va = [], []
    for name, url in URLS:
        p = os.path.join(CACHE, name)
        if not os.path.exists(p):
            req = urllib.request.Request(url, headers={"User-Agent": "python-urllib"})
            with urllib.request.urlopen(req, timeout=60) as r, open(p, "wb") as f:
                f.write(r.read())
        t = normalise(strip_gutenberg(open(p, encoding="utf-8").read()))
        cut = len(t) * 9 // 10
        cut = t.index(" ", cut) + 1
        tr.append(t[:cut])
        va.append(t[cut:])
    return " ".join(tr), " ".join(va)


def encode(s):
    return [STOI[c] for c in s]


def decode(ids):
    return "".join(VOCAB[i] for i in ids)


if __name__ == "__main__":
    tr, va = load()
    print(len(tr), len(va))
    print(tr[:300])
