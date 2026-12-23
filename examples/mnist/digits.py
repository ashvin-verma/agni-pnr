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

def firmware():
    a=Asm()
    a.li(1,MMIO)
    a.li(20,MMIO+4096)
    a.li(22,MMIO+8192)
    # Last 16 ROM words hold a single 8x8 image.
    for i in range(16):
        a.lw(5,0,960+4*i)
        a.sw(5,20,4*i)
    a.li(7,1)
    a.sw(7,1,80)
    def dispatch(src,dst,tile,acc):
        a.li(6,(dst<<24)+256+src)
        a.sw(6,1,64)
        a.li(6,(acc<<16)+(tile<<8)+1)
        a.sw(6,1,68)
    def wait(count):
        name=f"wait{count}"
        a.li(9,count)
        a.label(name)
        a.lw(8,1,72)
        a.andi(8,8,255)
        a.bne(8,9,name)
    for k in range(8):
        dispatch(k,0,k,k!=0)
    wait(8)
    a.li(13,127)
    for bank in range(2):
        a.li(12,0)
        for j in range(4):
            col=4*bank+j
            a.lw(10,22,128*col)
            a.addi(10,10,int(b[col]))
            a.br(4,10,0,f"skip{col}")
            a.br(5,13,10,f"pack{col}")
            a.li(10,127)
            a.label(f"pack{col}")
            if j:
                a.slli(10,10,j*8)
            a.add(12,12,10)
            a.label(f"skip{col}")
        a.sw(12,20,bank*4)
    dispatch(0,0,8,False)
    dispatch(0,1,9,False)
    wait(10)
    # Signed argmax over the ten real classes. Earlier class wins ties.
    a.li(14,-2048)
    for i in range(10):
        a.lw(10,22,128*(i%8)+4*(i//8))
        a.addi(10,10,int(c[i]))
        a.sw(10,1,0)
        a.br(5,14,10,f"next{i}")
        a.addi(14,10,0)
        a.li(15,i)
        a.label(f"next{i}")
    a.sw(15,1,0)
    a.li(18,123456789)
    a.sw(18,1,0)
    a.label("spin")
    a.jal(0,"spin")
    a.link()
    assert len(a.code)<=240
    return a.code

weights()
code=firmware()
print("code words",len(code))
def run(index):
    image=code+[0]*(240-len(code))+pack_words(images[index].tolist())
    hex_file("pico_tdma8.hex",image)
    expected=[*scores[index],pred[index],123456789]
    hex_file("pico_tdma8n.exp",expected)
    trace=subprocess.check_output(["vvp","digits.vvp"],text=True)
    Path("trace.log").write_text(trace)
    assert "TB PASS" in trace and "10 vectors issued" in trace,trace
    actual=re.findall(r"store +\d+ 1000100[04] ([0-9a-f]+)",trace)
    assert [int(x,16) for x in actual[-2:]]==pack_words(hidden[index].tolist())
    cycles=int(re.search(r"checked, (\d+) cycles",trace)[1])
    print(index,labels[index],pred[index],cycles,flush=True)

for arg in sys.argv[1:] or ["0"]:
    run(int(arg))
