# MNIST digit classifier on the pico_tdma8n SoC

A 64-8-10 ternary-weight network that classifies handwritten digits on picorv32 with the
DMA-fed 8x8 ternary systolic array (`examples/rom/pico_tdma8n.v`, docs/sa_dma.md). Model, firmware
and the fast-demo hardware were made by Codex (gpt-5.5); routing and sign-off are agni-pnr's.

- **Input:** the central 24x24 crop of an MNIST image, average-pooled to 8x8, pixel values 0..7.
- **Model:** ternary weights, hidden layer clamped to 0..127, signed argmax over 10 scores.
  Integer accuracy 8501 / 10000 on the MNIST test set. `refined.npz` is the trained model.
- **ROMs:** `pico_tdma8.hex` (firmware + one image, 256x32) and `tdma8_w00..07.hex` (weights).
  `python digits.py [index]` regenerates them; it needs `test.npz` (the processed MNIST test set,
  not in git) and `examples/rom/pico_prog.py` on the Python path.
- **Image 0** (a 7): the program stores the 10 scores, the class (7) and 123456789 (`.exp`).

| variant | hardware | clocks per image | cells | flops | macros |
|---|---|---|---|---|---|
| baseline (`run.sh`) | `examples/rom/sa_dma.v`, the CPU schedules every DMA descriptor | 1127 | 16,169 | 2,488 | 20 |
| fast (`run.sh fast`) | `fast/sa_dma.v`: an on-chip layer sequencer (offset 0x58), loads overlapped with the first layer; stores only the class and 123456789 | 380 | 18,950 | 2,552 | 20 |

`run.sh [fast]` runs the RTL testbench (`examples/rom/pico_dma_tb.v`), synthesises with the
register files as macros, and checks that the gate netlist reproduces the RTL vectors. It needs
`PICORV32_V` (the unmodified `examples/picorv32/sweep/picorv32.v`) and oss-cad-suite on PATH.
Route and sign off with `agni-pnr flow --config farm/designs/mnist_tdma8n_rf.yaml` (or
`mnist_fast_rf.yaml`).

## Results (master 2efbd19 binary, gpl seed 1)

| variant | die | period | raw STA | reg2reg / high | blocks | route state | verdict |
|---|---|---|---|---|---|---|---|
| baseline | 2384x2368 | 480 rt | 436 | 350 / 86 | 7.99M (2.67M wire, 172k repeaters) | 057815a672e750b1 | 0 failed, 0 HARD, 0 router / hold, at-speed state 0 wrong, every-pin lockstep 0 / 1128 cycles (754 rt), 0 burnouts (max 4), LVS PASS, CHECK PASS |
