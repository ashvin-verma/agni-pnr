// The language-model coprocessor of the LM chip (docs/llm_chip.md): a character-level
// network with ternary weights that writes text one symbol at a time.
//
//   context (the last K symbols) --NF hashed n-gram lookups--> H hidden sums --ReLU-->
//   ternary output layer (one symbol score per clock, all H inputs at once) --> arg max, or
//   a seeded LFSR sampler (Gumbel noise on every score) --> next symbol --> context
//
// Per symbol: NF clocks of table lookups (one first-layer ROM row of H ternary weights is
// added to H small counters per clock), 32 clocks of output scores (one output-layer ROM
// row per clock through an H-input adder tree) and 3 clocks of pipeline: NF + 35.
//
// The display is a line of NCH characters of 5 x 7 pixel flops: every new symbol's glyph
// (one 32 x 35 font ROM) shifts in at the east end.
//
// Weights: 2 bits each, bit 0 = nonzero, bit 1 = negative (2'b10 is never written), as
// examples/rom/tsa.v. ROM rows are split into 64-bit ROMs (H / 32 per layer).
// Written by lm_export.py with the ROM contents: `lm_gen.vh` (the parameters) and `lm_fn.vh`
// (the lookup address function: which context symbols address which ROM row at each step;
// and the sampler's noise table).
`include "lm_gen.vh"

// Synchronous ROM (posedge read, no enable): becomes a ROM macro.
module lm_rom #(parameter AW = 5, parameter W = 35, parameter FILE = "lm_font.hex")
  (input clk, input [AW-1:0] a, output reg [W-1:0] q);
  reg [W-1:0] m [0:(1 << AW) - 1];
  initial $readmemh(FILE, m);
  always @(posedge clk) q <= m[a];
endmodule

// s + clast = sum_j w_j * x_j: H ternary weights times H unsigned XW-bit activations in
// one adder tree. A negative term enters as ~x (with its sign); its +1 is the carry-in of
// one adder of the tree (H - 1 adders, H carries: the last one is `clast`, for the adder
// that follows the tree).
module lm_tree #(parameter H = 64, parameter XW = 4)
  (input [2*H-1:0] w, input [XW*H-1:0] x, output [XW+$clog2(H):0] s, output clast);
  localparam L = $clog2(H);
  // level l: H >> l nodes of XW + 1 + l bits, packed one level after the other
  function integer off(input integer l);
    integer m;
    begin
      off = 0;
      for (m = 0; m < l; m = m + 1) off = off + (H >> m) * (XW + 1 + m);
    end
  endfunction
  wire [off(L + 1) - 1:0] n;
  genvar l, i;
  generate
    for (i = 0; i < H; i = i + 1) begin : term
      assign n[(XW + 1) * i +: XW + 1] = {w[2 * i + 1], (x[XW * i +: XW] ^ {XW{w[2 * i + 1]}}) & {XW{w[2 * i]}}};
    end
    for (l = 1; l <= L; l = l + 1) begin : lv
      localparam WI = XW + l;                      // width of this level's inputs
      for (i = 0; i < (H >> l); i = i + 1) begin : a
        wire [WI-1:0] p = n[off(l - 1) + WI * (2 * i) +: WI];
        wire [WI-1:0] q = n[off(l - 1) + WI * (2 * i + 1) +: WI];
        wire c = w[2 * (i * (1 << l) + (1 << (l - 1)) - 1) + 1];   // a negative term's +1
        wire [WI+1:0] r = {p[WI-1], p, 1'b1} + {q[WI-1], q, c};     // p + q + c in one adder
        assign n[off(l) + (WI + 1) * i +: WI + 1] = r[WI+1:1];
      end
    end
  endgenerate
  assign s = n[off(L) +: XW + 1 + L];
  assign clast = w[2 * (H - 1) + 1];
endmodule

// The lamp line: NCH characters of 5 x 7 pixel flops and one font ROM. `ld` with symbol `t`:
// the ROM reads t's glyph, and on the next clock the line shifts one character west and the
// glyph enters in the east: it is on the lamps two edges after `ld`. Reset shifts blanks in
// (NCH clocks of reset clear the line); the flops sit next to their lamps, the ROM anywhere.
//   px   bit 35 * ch + 5 * row + col, ch 0 = west (oldest), row 0 = top (north), col 0 = west
module lm_disp #(parameter NCH = 8, parameter PFX = "lm")
  (input clk, input resetn, input ld, input [4:0] t, output reg [35*NCH-1:0] px);
  wire [34:0] glyph;
  lm_rom #(.AW(5), .W(35), .FILE({PFX, "_font.hex"})) font (.clk(clk), .a(t), .q(glyph));
  reg e;
  always @(posedge clk) begin
    e <= resetn && ld;
    if (e || !resetn) px <= {resetn ? glyph : 35'd0, px[35*NCH-1:35]};
  end
endmodule

// The engine.
//   push, push_tok   append a symbol to the context (prompt); idle only
//   gen, gen_n       write gen_n more symbols (gen_sample: 1 = sampler, 0 = arg max)
//   seed_we, seed    set the sampler's 31-bit LFSR
//   tok, ntok        the last symbol and the number of symbols so far (mod 256)
//   px               the lamp line (lm_disp): the last NCH symbols
module lm_core #(parameter NCH = `LM_NCH, parameter PFX = "lm")
  (input clk, input resetn,
   input push, input [4:0] push_tok,
   input gen, input [7:0] gen_n, input gen_sample,
   input seed_we, input [30:0] seed,
   output busy, output [4:0] tok, output reg [7:0] ntok,
   output [35*NCH-1:0] px);
  localparam K = `LM_K;            // context symbols
  localparam H = `LM_H;            // hidden units = inputs of the tree
  localparam NF = `LM_NF;          // lookups per symbol (at most 15: the counters are 5 bits)
  localparam RA = `LM_RA;          // address bits of the first-layer ROMs
  localparam NR = H / 32;          // 64-bit ROMs per layer
  localparam PW = 4 + 1 + $clog2(H);   // tree output bits (11 for H = 64)
  localparam [6:0] CNT0 = 7'd32 - NF;  // a symbol runs cnt = 32 - NF .. 66
`include "lm_fn.vh"                    // lm_addr, lm_noise

  // ---------------- control
  reg run, sample;
  reg [6:0] cnt;
  reg [7:0] rem;
  wire commit = run && cnt == 7'd66;
  wire go = !run && gen && gen_n != 8'd0;
  wire first = go || (commit && rem != 8'd1);        // a symbol starts
  wire take = !run && push;
  assign busy = run;

  // ---------------- context: ctx[4:0] = the newest symbol
  reg [5*K-1:0] ctx;
  reg [PW:0] best;
  reg [4:0] best_i;
  wire emit = commit || take;
  wire [4:0] new_tok = commit ? best_i : push_tok;
  assign tok = ctx[4:0];
  always @(posedge clk)
    if (!resetn) begin
      run <= 1'b0; sample <= 1'b0; cnt <= CNT0; rem <= 8'd0; ntok <= 8'd0;
      ctx <= {K{5'd`LM_PAD}};
    end else begin
      if (go) begin run <= 1'b1; sample <= gen_sample; rem <= gen_n; end
      if (commit) begin
        rem <= rem - 8'd1;
        if (rem == 8'd1) run <= 1'b0;
      end
      cnt <= (first || !run) ? CNT0 : cnt + 7'd1;
      if (emit) begin
        ctx <= {ctx[5*K-6:0], new_tok};
        ntok <= ntok + 8'd1;
      end
    end

  // ---------------- layer 1: NF lookups, one ROM row of H ternary weights per clock
  // address in cycle cnt = 32 - NF .. 31, the row is added one cycle later. Outside those
  // cycles the address is the last ROM row, which is all zeros: the counters hold.
  wire ph1 = run && cnt[6:5] == 2'b00;
  wire [RA-1:0] a1 = lm_addr(cnt[4:0], ctx) | {RA{!ph1}};
  wire [2*H-1:0] d1, d2;
  reg [5*H-1:0] acc;
  wire [4*H-1:0] hid;
  genvar r, j;
  generate
    for (r = 0; r < NR; r = r + 1) begin : rom
      localparam [7:0] C0 = 8'd48 + r;
      lm_rom #(.AW(RA), .W(64), .FILE({PFX, "_l1_", C0, ".hex"})) l1 (.clk(clk), .a(a1), .q(d1[64 * r +: 64]));
      lm_rom #(.AW(5), .W(64), .FILE({PFX, "_l2_", C0, ".hex"})) l2 (.clk(clk), .a(cnt[4:0]), .q(d2[64 * r +: 64]));
    end
    for (j = 0; j < H; j = j + 1) begin : hu
      // up / down counter: +1, -1 or 0. Bit i toggles when every lower bit is 1 (up) or 0 (down)
      wire nz = d1[2 * j], ng = d1[2 * j + 1];
      wire [4:0] a = acc[5 * j +: 5];
      wire [3:0] b = a[3:0] ^ {4{ng}};
      wire c1 = nz & b[0], c2 = c1 & b[1], c3 = c2 & b[2], c4 = c3 & b[3];
      always @(posedge clk)
        acc[5 * j +: 5] <= first ? 5'd0 : a ^ {c4, c3, c2, c1, nz};
      assign hid[4 * j +: 4] = a[4] ? 4'd0 : a[3:0];       // ReLU; the sum is at most NF <= 15
    end
  endgenerate

  // ---------------- layer 2: one output score per clock
  // address v = cnt[4:0] in cycle 32 + v, row in 33 + v, score registered, compared in 34 + v
  wire [PW-1:0] ts;
  wire tc;
  lm_tree #(.H(H), .XW(4)) tree (.w(d2), .x(hid), .s(ts), .clast(tc));
  reg dv2, sv, sc;
  reg [4:0] v1, v2;
  reg [PW-1:0] sr;
  reg [30:0] lfsr;
  // the sampler: 5 fresh LFSR bits (x^31 + x^28 + 1) pick the noise added to this score
  wire [30:0] s1 = {lfsr[29:0], lfsr[30] ^ lfsr[27]};
  wire [30:0] s2 = {s1[29:0], s1[30] ^ s1[27]};
  wire [30:0] s3 = {s2[29:0], s2[30] ^ s2[27]};
  wire [30:0] s4 = {s3[29:0], s3[30] ^ s3[27]};
  wire [30:0] s5 = {s4[29:0], s4[30] ^ s4[27]};
  wire [4:0] noise = sample ? lm_noise(s5[4:0]) : 5'd0;
  // score + noise + the tree's last carry, in one adder
  wire [PW+1:0] cs = {sr[PW-1], sr, 1'b1} + {{(PW - 5){1'b0}}, noise, sc};
  wire signed [PW:0] cand = cs[PW+1:1];
  always @(posedge clk)
    if (!resetn) begin
      dv2 <= 1'b0; sv <= 1'b0; lfsr <= 31'd`LM_SEED;
    end else begin
      dv2 <= run && cnt[6:5] == 2'b01;
      sv <= dv2;
      if (seed_we) lfsr <= seed;
      else if (sv) lfsr <= s5;
    end
  always @(posedge clk) begin
    v1 <= cnt[4:0];
    v2 <= v1;
    sr <= ts;
    sc <= tc;
    if (first) begin
      best <= {1'b1, {PW{1'b0}}};
      best_i <= 5'd0;
    end else if (sv && cand > $signed(best)) begin
      best <= cand;
      best_i <= v2;
    end
  end

  // ---------------- display: every symbol that enters the context
  lm_disp #(.NCH(NCH), .PFX(PFX)) disp (.clk(clk), .resetn(resetn), .ld(emit), .t(new_tok), .px(px));
endmodule

// picorv32 + program ROM + the LM coprocessor. Inputs: clk, resetn. Native bus, one wait
// state, as examples/rom/pico_dma.v.
//   0x0000_0000 .. 0x0000_03FF  program ROM (256 x 32)
//   0x1000_0000  W  OUT   out <= wdata, nstores <= nstores + 1 (the testbench's check points)
//   0x1000_0004  W  TOK   append symbol wdata[4:0] (prompt)
//   0x1000_0008  W  GEN   write wdata[7:0] symbols; wdata[8]: 1 = sampler, 0 = arg max
//   0x1000_000C  W  SEED  sampler LFSR <= wdata[30:0]
//   0x1000_0010  R  STAT  {busy[31], tok[12:8], ntok[7:0]}
module pico_lm #(parameter NCH = `LM_NCH, parameter PROG = "pico_lm.hex", parameter PFX = "lm")
  (input clk, input resetn,
   output reg [31:0] out, output reg [7:0] nstores, output trap,
   output [4:0] tok, output [7:0] ntok, output [35*NCH-1:0] px);
  wire mem_valid, mem_instr;
  wire [31:0] mem_addr, mem_wdata;
  wire [3:0] mem_wstrb;
  reg ready;
  reg [31:0] rom_q;
  reg io_rd;
  reg [31:0] lm_q;
  wire busy;

  picorv32 cpu (.clk(clk), .resetn(resetn), .trap(trap),
    .mem_valid(mem_valid), .mem_instr(mem_instr), .mem_ready(ready),
    .mem_addr(mem_addr), .mem_wdata(mem_wdata), .mem_wstrb(mem_wstrb),
    .mem_rdata(io_rd ? lm_q : rom_q), .pcpi_wr(1'b0), .pcpi_rd(32'b0), .pcpi_wait(1'b0),
    .pcpi_ready(1'b0), .irq(32'b0));

  reg [31:0] rom [0:255];
  initial $readmemh(PROG, rom);
  always @(posedge clk) rom_q <= rom[mem_addr[9:2]];

  wire io = mem_addr[28];
  wire st = mem_valid && !ready && io && mem_wstrb != 4'd0;
  wire [2:0] reg_a = mem_addr[4:2];
  lm_core #(.NCH(NCH), .PFX(PFX)) lm (.clk(clk), .resetn(resetn),
    .push(st && reg_a == 3'd1), .push_tok(mem_wdata[4:0]),
    .gen(st && reg_a == 3'd2), .gen_n(mem_wdata[7:0]), .gen_sample(mem_wdata[8]),
    .seed_we(st && reg_a == 3'd3), .seed(mem_wdata[30:0]),
    .busy(busy), .tok(tok), .ntok(ntok), .px(px));

  always @(posedge clk)
    if (!resetn) begin
      ready <= 1'b0;
      out <= 32'd0;
      nstores <= 8'd0;
      io_rd <= 1'b0;
    end else begin
      ready <= mem_valid && !ready;
      io_rd <= io;
      if (st && reg_a == 3'd0) begin
        out <= mem_wdata;
        nstores <= nstores + 8'd1;
      end
    end
  always @(posedge clk) lm_q <= {busy, 18'd0, tok, ntok};
endmodule
