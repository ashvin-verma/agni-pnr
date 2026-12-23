"""Export the trained model to the existing pico_tdma8n instruction and weight ROMs."""
from pathlib import Path
import re
import subprocess
import sys
import numpy as np
from pico_prog import Asm, MMIO, pack_words

model=np.load("refined.npz")
w,b,v,c=[model[k] for k in ("0.weight","0.bias","2.weight","2.bias")]
test=np.load("test.npz")
images,labels=test["x"],test["y"]
hidden=np.clip(images@w.T+b,0,127)
scores=hidden@v.T+c
pred=scores.argmax(1)
print("test correct",sum(pred==labels),"of",len(labels))

def hex_file(name, values, digits=8):
    mask=(1<<(4*digits))-1
    Path(name).write_text("".join(f"{int(n)&mask:0{digits}x}\n" for n in values),encoding="ascii")

def weights():
    tiles=list(np.split(w.T,8))+list(np.split(np.pad(v.T,((0,0),(0,6))),2,axis=1))
    for row in range(8):
        words=[sum((int(value)&3)<<(2*j) for j,value in enumerate(tile[row])) for tile in tiles]
        hex_file(f"tdma8_w{row:02}.hex",words+[0]*6,4)

def firmware(batch=False):
    a=Asm()
    a.li(1,MMIO)
    a.li(20,MMIO+4096)
    a.li(22,MMIO+8192)
    if batch:
        a.li(16,256)
        a.li(17,1024)
        a.label("image")
    def copy_words(first, stop):
        for i in range(first, stop):
            if batch:
                a.lw(5,16,4*i)
            else:
                a.lw(5,0,960+4*i)
            a.sw(5,20,4*i)
    copy_words(0,8)
    # One doorbell starts both layers. Poll busy, independent of prior completions.
    assert np.all((-8 <= b) & (b <= 7))
    a.li(12, sum((int(n) & 15) << (4*i) for i,n in enumerate(b)))
    a.sw(12,1,0x58)
    copy_words(8,16)
    a.label("poll")
    a.lw(8,1,0x48)
    a.srli(8,8,16)
    a.bne(8,0,"poll")
    assert sum((int(n)&15)<<(4*i) for i,n in enumerate(c)) == 0x5bea0c2246
    a.lw(15,1,0x5c)
    a.sw(15,1,0)
    if batch:
        a.addi(16,16,64)
        a.bne(16,17,"image")
    a.li(18,123456789)
    a.sw(18,1,0)
    a.label("spin")
    a.jal(0,"spin")
    a.link()
    assert len(a.code)<=240
    return a.code


def simulate(indices, batch):
    code = firmware(batch)
    data = [word for i in indices for word in pack_words(images[i].tolist())]
    assert len(code) + len(data) <= 256
    hex_file("pico_tdma8.hex", code + [0]*(256-len(code)-len(data)) + data)
    hex_file("pico_tdma8n.exp", [*pred[indices], 123456789])
    trace = subprocess.check_output(["vvp", "digits.vvp"], text=True)
    Path("trace.log").write_text(trace)
    assert "TB PASS" in trace
    assert int(re.search(r"DMA: (\d+) vectors", trace)[1]) == 10*len(indices)
    # Require both 32-bit writes to precede the corresponding row issue.
    loads = [int(c) for c in re.findall(r"load (\d+)", trace)]
    issues = [int(c) for c in re.findall(r"issue (\d+)", trace)]
    assert len(loads) == 16*len(indices) and len(issues) == 10*len(indices)
    margins = [issues[j*10+k]-loads[j*16+2*k+1] for j in range(len(indices)) for k in range(8)]
    assert min(margins) > 0, margins
    if batch:
        print("minimum write lead", min(margins))
    observed = [(int(i), int(n)) for i,n in re.findall(r"score (\d+) (-?\d+)", trace)]
    assert observed == [pair for i in indices for pair in enumerate(scores[i])]
    stores = re.findall(r"store +\d+ 1000100[04] ([0-9a-f]+)", trace)
    assert len(stores) == 4*len(indices)
    for j,i in enumerate(indices):
        actual = [int(x,16) for x in stores[4*j+2:4*j+4]]
        assert actual == pack_words(hidden[i].tolist())
    return int(re.search(r"checked, (\d+) cycles",trace)[1])

weights()
if sys.argv[1:] == ["--batch"]:
    indices = [int(np.flatnonzero(labels == i)[0]) for i in range(10)] + [16,62]
    print("code words",len(firmware(True)))
    print("indices",indices,"predictions",pred[indices])
    print("batch cycles",simulate(indices,True))
else:
    print("code words",len(firmware()))
    for arg in sys.argv[1:] or ["0"]:
        i=int(arg)
        print(i,labels[i],pred[i],simulate([i],False),flush=True)
