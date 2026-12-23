"""Make a flat creative world (commands on, agni pack enabled) from an existing world's files.
usage: make_world.py TEMPLATE_WORLD NEW_NAME [floor_block]"""
import os, shutil, sys, random, gzip
sys.path.insert(0, os.path.dirname(__file__))
import nbtedit as n

saves = os.path.expandvars(r"%APPDATA%\.minecraft\saves")
src, name = os.path.join(saves, sys.argv[1]), sys.argv[2]
floor = sys.argv[3] if len(sys.argv) > 3 else "minecraft:white_concrete"
dst = os.path.join(saves, name)
assert not os.path.exists(dst), f"{dst} exists"
os.makedirs(os.path.join(dst, "data", "minecraft"))
# level.dat: name, creative, commands, the agni pack, spawn on the floor
_, lvl = n.load(os.path.join(src, "level.dat"))
d = lvl["Data"][1]
d["LevelName"] = (n.STRING, name)
d["GameType"] = (n.INT, 1)
d["allowCommands"] = (n.BYTE, 1)
en = d["DataPacks"][1]["Enabled"][1][1]
if "file/agni" not in en:
    en.append("file/agni")
sp = d["spawn"][1]
t, v = sp["pos"]
sp["pos"] = (t, [0, -59, 0]) if t == n.INTS else (t, (v[0], [0, -59, 0]))
n.save(os.path.join(dst, "level.dat"), "", lvl)
# data/minecraft: copy everything; world gen = flat, no structures
sd = os.path.join(src, "data", "minecraft")
for f in os.listdir(sd):
    if f.endswith(".dat") and f != "world_gen_settings.dat":
        shutil.copy2(os.path.join(sd, f), os.path.join(dst, "data", "minecraft", f))
wn, wg = n.load(os.path.join(sd, "world_gen_settings.dat"))
w = wg["data"][1] if "data" in wg else wg["Data"][1]
w["seed"] = (n.LONG, random.getrandbits(63))
w["generate_structures"] = (n.BYTE, 0)
w["bonus_chest"] = (n.BYTE, 0)
ow = w["dimensions"][1]["minecraft:overworld"][1]
layers = [("minecraft:bedrock", 1), ("minecraft:stone", 3), (floor, 1)]
ow["generator"] = (n.COMPOUND, {
    "type": (n.STRING, "minecraft:flat"),
    "settings": (n.COMPOUND, {
        "biome": (n.STRING, "minecraft:plains"),
        "features": (n.BYTE, 0),
        "lakes": (n.BYTE, 0),
        "layers": (n.LIST, (n.COMPOUND, [{"block": (n.STRING, b), "height": (n.INT, h)} for b, h in layers])),
        "structure_overrides": (n.LIST, (n.STRING, [])),
    }),
})
n.save(os.path.join(dst, "data", "minecraft", "world_gen_settings.dat"), wn, wg)
os.makedirs(os.path.join(dst, "datapacks"))
print("made", dst)
