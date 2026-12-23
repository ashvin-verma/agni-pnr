// A TPU-like accelerator (roadmap stage 3, docs/tpu.md), in the spirit of TPU v1: an
// instruction-driven controller owns an N x N weight-stationary ternary systolic array; no CPU.
//
//   instruction ROM --> dispatcher (statically scheduled: every instruction carries its delay)
//   host ROM (the batch of input images) --+
//   unified buffer (N*DW/32 banks, 2^RB rows) -+-> array: one N-vector per cycle, ternary weights
//        ^                                        (weight ROMs, loaded by a token that runs
//        |                                         through the array just ahead of a tile's data)
//   activation: ReLU, >> s, clamp to DW bits        |
//        ^                                          v  column sums, N + 2 + j cycles after the issue
//   accumulators (N*AW/32 RAMs, 2^RB rows): row = bias + sum over the layer's tiles (AW bits, wraps)
//        |
//        +--> argmax over the first NCLS columns --> out_valid, out_idx, out_class, out_score
//
// Memories: ROMs (tp_rom: $readmemh, synchronous read) become ROM macros; the unified buffer and
// the accumulators (tp_rf: 2^RB x 32, write-first) become register-file macros at 32 rows
// (RB = 5, synthesis.memories.regfile: macro) and RAM macros above (synthesis.memories.ram: macro,
// docs/ram_macro.md: one 1R1W macro per read port). Every macro pin is driven by a flop and every macro output
// ends in a flop or one mux; the dispatch strobes and the units' busy flags are flops: no
// controller path is longer than a counter or an AW-bit adder.
//
// Instructions (ILW = 40 bits, tpu_prog.py assembles and schedules them):
//   [7:0]  delay  the instruction is dispatched delay + 1 cycles after the one before it (>= 1)
//   [9:8]  op     0 NOP, 1 MM, 2 ACT, 3 HALT
//   MM  (matrix multiply one tile): [10] sel (0 host ROM, 1 unified buffer), [17:11] src (first
//       source row), [23:18] len (1..32 vectors), [28:24] dst (first accumulator row), [29] first
//       (row = bias + sum; else row += sum), [31:30] bsel (bias set, with first), [32] ldw (load
//       weight tile wset ahead of the first vector), [35:33] wset (8 tiles)
//   ACT (activate / write out): [14:10] row (first accumulator row), [23:18] len, [28:24] dst
//       (first unified-buffer row), [29] wr (write clamp(acc >> sh, 0, 2^DW - 1) to the unified
//       buffer), [30] out (argmax of the row to the host port), [32:31] sh
//   HALT: done = 1.
//   (bit positions for RB = 5, 32 rows. In general src is RB + 2 bits from bit 11, len RB + 1 bits
//   after it, dst RB bits, then first / wr and the rest; ACT's row is RB bits from bit 10. RB = 6:
//   src [18:11], len [25:19], dst [31:26], first [32], bsel [34:33], ldw [35], wset [38:36];
//   ACT row [15:10], wr [32], out [33], sh [35:34].)
// One vector (row) per cycle in every unit; MM and ACT run side by side. Timing, with d the
// dispatch cycle: an MM presents source row k in cycle d + 1 + k and its sums are in the
// accumulators (readable) from cycle d + 1 + k + 2N + 2; an ACT presents accumulator row k in
// cycle d + 1 + k, its unified-buffer row is readable from d + 1 + k + 3 and its result is on the
// host port in cycle d + 1 + k + 2 + clog2(NCLS). Weight loads, and tiles that start from the bias,
// need 2N - 1 cycles between them.
module tpu #(parameter N = 16,          // array side: inputs per tile (rows), outputs per tile (columns); 8, 16 or 32
             parameter DW = 4,          // activation bits, unsigned (N * DW a multiple of 32)
             parameter XW = 3,          // host pixel bits, unsigned (<= DW)
             parameter AW = 8,          // accumulator and partial-sum bits (sums wrap); 32 / AW columns per RAM
             parameter NCLS = 10,       // classes: argmax over accumulator columns 0 .. NCLS - 1 (<= 16)
             parameter RB = 5,          // log2 rows of the unified buffer and the accumulators = images per batch (5..6)
             parameter PFX = "tpu16")   // ROM files PFX_i.hex, PFX_h.hex, PFX_wRR.hex, PFX_bRR.hex
  (input clk, input resetn,
   output reg out_valid, output reg [RB-1:0] out_idx, output reg [3:0] out_class, output reg [AW-1:0] out_score,
   output done);
  localparam ILW = 40;
  localparam IAB = 4;                    // 16 instructions
  localparam HAB = RB + 2;               // host ROM: 4 tiles x 2^RB images
  localparam LEN_LO = 11 + HAB;          // instruction fields: len (RB + 1 bits),
  localparam DST_LO = LEN_LO + RB + 1;   // dst (RB bits),
  localparam F_LO = DST_LO + RB;         // first / wr and what follows
  localparam G = 32 / AW;                // columns per accumulator RAM
  localparam NG = N / G;                 // accumulator RAMs
  localparam NUB = N * DW / 32;          // unified-buffer banks
  localparam RPR = 32 / N;               // array rows per weight ROM (64-bit words)
  localparam NWR = N / RPR;              // weight ROMs
  localparam NBR = N / 8;                // bias ROMs (8 biases of 8 bits per word)
  localparam DLN = 2 * N + 2;            // delay-line stages
  localparam LV = $clog2(NCLS);          // argmax levels
  genvar i, j, g, k, l;

  reg rst;                               // the only load on the reset pad
  always @(posedge clk) rst <= !resetn;

  // ---------------- dispatcher: ir = the instruction to dispatch next, iq = the one after it
  reg [IAB-1:0] pc;
  wire [ILW-1:0] iq;
  tp_rom #(.AB(IAB), .W(ILW), .FILE({PFX, "_i.hex"})) irom (.clk(clk), .a(pc), .q(iq));
  reg [ILW-1:0] ir;
  reg [7:0] cnt;
  reg halted;
  // the dispatch strobes are registered (decoded the cycle before): each is one flop's fan-out
  reg go, go_mm, go_act;
  wire pre = !rst && !go && !halted && cnt == 8'd1;
  always @(posedge clk) begin
    go <= pre; go_mm <= pre && ir[9:8] == 2'd1; go_act <= pre && ir[9:8] == 2'd2;
  end
  always @(posedge clk)
    if (rst) begin
      pc <= {IAB{1'b0}}; cnt <= 8'd1; ir[9:8] <= 2'd0; halted <= 1'b0;   // boots with a NOP
    end else begin
      if (go) begin
        ir <= iq; cnt <= iq[7:0]; pc <= pc + 1'b1;
        if (ir[9:8] == 2'd3) halted <= 1'b1;
      end else if (!halted) cnt <= cnt - 8'd1;
    end
  assign done = halted;

  // ---------------- MM unit: one source row per cycle
  reg [HAB-1:0] mm_src;
  reg [RB-1:0] mm_dst;
  reg [RB:0] mm_rem;
  reg mm_sel, mm_first, mm_tok, mm_ftok;
  reg [2:0] ksel;                        // weight tile (weight ROM address): 8 tiles
  reg [1:0] bsel;                        // bias set (bias ROM address)
  reg issue;                             // = (mm_rem != 0), kept as a flop
  always @(posedge clk)
    if (rst) begin
      mm_rem <= {(RB + 1){1'b0}}; issue <= 1'b0; mm_tok <= 1'b0; mm_ftok <= 1'b0;
    end else if (go_mm) begin
      mm_sel <= ir[10]; mm_src <= ir[11 +: HAB]; mm_rem <= ir[LEN_LO +: RB + 1]; mm_dst <= ir[DST_LO +: RB]; mm_first <= ir[F_LO];
      issue <= |ir[LEN_LO +: RB + 1];
      mm_tok <= ir[F_LO + 3]; mm_ftok <= ir[F_LO];
      if (ir[F_LO]) bsel <= ir[F_LO + 1 +: 2];
      if (ir[F_LO + 3]) ksel <= ir[F_LO + 4 +: 3];
    end else if (issue) begin
      mm_src <= mm_src + 1'b1; mm_dst <= mm_dst + 1'b1; mm_rem <= mm_rem - 1'b1; mm_tok <= 1'b0; mm_ftok <= 1'b0;
      issue <= mm_rem != 1;
    end

  // the cycle after the issue: the source row is on the memory outputs
  reg sel1, tok1;
  always @(posedge clk) begin
    sel1 <= mm_sel;
    tok1 <= !rst && issue && mm_tok;
  end

  // delay line beside the array: stage s = s cycles after the issue. dv valid, df the row
  // starts from the bias, dt the first row of a tile that starts from the bias, dr the row.
  (* mem2reg *) reg dv [1:DLN];
  (* mem2reg *) reg df [1:DLN];
  (* mem2reg *) reg dt [1:DLN];
  (* mem2reg *) reg [RB-1:0] dr [1:DLN];
  always @(posedge clk) begin : dline
    integer q;
    dv[1] <= !rst && issue; df[1] <= mm_first; dt[1] <= !rst && issue && mm_ftok; dr[1] <= mm_dst;
    // only stage 1 is reset: the line flushes in DLN cycles, before the first row reaches a RAM
    for (q = 2; q <= DLN; q = q + 1) begin
      dv[q] <= dv[q - 1]; df[q] <= df[q - 1]; dt[q] <= dt[q - 1]; dr[q] <= dr[q - 1];
    end
  end

  // ---------------- sources: host ROM and unified buffer
  wire [N*XW-1:0] hq;
  tp_rom #(.AB(HAB), .W(N * XW), .FILE({PFX, "_h.hex"})) hrom (.clk(clk), .a(mm_src), .q(hq));
  wire [N*DW-1:0] ubq;
  wire [N*DW-1:0] xin;
  generate
    for (i = 0; i < N; i = i + 1) begin : xmux
      assign xin[DW * i +: DW] = sel1 ? ubq[DW * i +: DW] : {{(DW - XW){1'b0}}, hq[XW * i +: XW]};
    end
  endgenerate

  // ---------------- weights and biases
  wire [2*N*N-1:0] wq;
  wire [8*N-1:0] bq;
  generate
    for (i = 0; i < NWR; i = i + 1) begin : wrom
      localparam [7:0] C1 = 8'd48 + i / 10;
      localparam [7:0] C0 = 8'd48 + i % 10;
      tp_rom #(.AB(3), .W(64), .FILE({PFX, "_w", C1, C0, ".hex"})) rom (.clk(clk), .a(ksel), .q(wq[64 * i +: 64]));
    end
    for (i = 0; i < NBR; i = i + 1) begin : brom
      localparam [7:0] C1 = 8'd48 + i / 10;
      localparam [7:0] C0 = 8'd48 + i % 10;
      tp_rom #(.AB(2), .W(64), .FILE({PFX, "_b", C1, C0, ".hex"})) rom (.clk(clk), .a(bsel), .q(bq[64 * i +: 64]));
    end
  endgenerate

  // ---------------- array
  wire [N*AW-1:0] y;
  tp_array #(.N(N), .DW(DW), .PW(AW)) arr (.clk(clk), .tok(tok1), .x(xin), .wd(wq), .y(y));

  // ---------------- accumulators: G columns per RAM. Column j's sum is on y in cycle issue +
  // N + 2 + j; a group waits for its last column (JL), adds the old row (or the bias) and writes.
  // A group latches its biases when the first row of a tile that starts from the bias reaches
  // it (dt), so the bias ROM only has to hold as long as the weight ROMs do.
  reg [RB-1:0] a_row;                    // ACT unit's row (read port 1 of every accumulator RAM)
  wire [N*AW-1:0] accq;
  generate
    for (g = 0; g < NG; g = g + 1) begin : accg
      localparam JL = G * g + G - 1;
      wire [G*AW-1:0] ya;
      for (k = 0; k < G; k = k + 1) begin : col
        if (k == G - 1) begin : last
          assign ya[AW * k +: AW] = y[AW * (G * g + k) +: AW];
        end else begin : dly
          (* mem2reg *) reg [AW-1:0] sh [0:G-2-k];
          always @(posedge clk) begin : shift
            integer s;
            sh[0] <= y[AW * (G * g + k) +: AW];
            for (s = 1; s <= G - 2 - k; s = s + 1) sh[s] <= sh[s - 1];
          end
          assign ya[AW * k +: AW] = sh[G - 2 - k];
        end
      end
      wire [31:0] old;
      reg [31:0] bias_r, old_r, sum_r;
      always @(posedge clk) begin : add
        integer c;
        if (dt[N + JL]) bias_r <= bq[AW * G * g +: 32];
        old_r <= df[N + JL + 1] ? bias_r : old;
        for (c = 0; c < G; c = c + 1) sum_r[AW * c +: AW] <= old_r[AW * c +: AW] + ya[AW * c +: AW];
      end
      tp_rf #(.AB(RB)) rf (.clk(clk), .we(dv[N + JL + 3]), .wa(dr[N + JL + 3]), .wd(sum_r),
        .ra1(a_row), .rd1(accq[32 * g +: 32]), .ra2(dr[N + JL]), .rd2(old));
    end
  endgenerate

  // ---------------- ACT unit: one accumulator row per cycle
  reg [RB-1:0] a_dst;
  reg [RB:0] a_rem;
  reg a_wr, a_out;
  reg [1:0] a_sh;
  reg a_issue;                           // = (a_rem != 0), kept as a flop
  always @(posedge clk)
    if (rst) begin
      a_rem <= {(RB + 1){1'b0}}; a_issue <= 1'b0;
    end else if (go_act) begin
      a_row <= ir[10 +: RB]; a_rem <= ir[LEN_LO +: RB + 1]; a_dst <= ir[DST_LO +: RB]; a_wr <= ir[F_LO]; a_out <= ir[F_LO + 1];
      a_sh <= ir[F_LO + 2 +: 2];
      a_issue <= |ir[LEN_LO +: RB + 1];
    end else if (a_issue) begin
      a_row <= a_row + 1'b1; a_dst <= a_dst + 1'b1; a_rem <= a_rem - 1'b1;
      a_issue <= a_rem != 1;
    end
  // stage s = s cycles after the row was presented; the row is in r1 at stage 2
  localparam PS = 2 + LV;                // the result reaches the host port at this stage
  (* mem2reg *) reg pw [1:3];
  (* mem2reg *) reg po [1:PS-1];
  (* mem2reg *) reg [RB-1:0] pd [1:3];
  (* mem2reg *) reg [RB-1:0] pr [1:PS-1];
  (* mem2reg *) reg [1:0] psh [1:2];
  reg [N*AW-1:0] r1;
  always @(posedge clk) begin : apipe
    integer q;
    pw[1] <= !rst && a_issue && a_wr; po[1] <= !rst && a_issue && a_out;
    pd[1] <= a_dst; pr[1] <= a_row; psh[1] <= a_sh; psh[2] <= psh[1];
    for (q = 2; q <= 3; q = q + 1) begin pw[q] <= !rst && pw[q - 1]; pd[q] <= pd[q - 1]; end
    for (q = 2; q <= PS - 1; q = q + 1) begin po[q] <= !rst && po[q - 1]; pr[q] <= pr[q - 1]; end
    r1 <= accq;
  end

  // activation: clamp(v >> sh, 0, 2^DW - 1), registered, then written to the unified buffer
  reg [N*DW-1:0] a2;
  generate
    for (j = 0; j < N; j = j + 1) begin : act
      wire [AW-2:0] ms = r1[AW * j +: AW - 1] >> psh[2];
      wire neg = r1[AW * j + AW - 1];
      wire ovf = |ms[AW-2:DW];
      always @(posedge clk) a2[DW * j +: DW] <= neg ? {DW{1'b0}} : ovf ? {DW{1'b1}} : ms[DW-1:0];
    end
    for (i = 0; i < NUB; i = i + 1) begin : ub
      // read port 2 is not used. The register-file macro (RB = 5) is 2R1W: there the port reads
      // the row being written; a RAM macro (RB > 5) is built without it.
      (* keep *) wire [31:0] spare;
      tp_rf #(.AB(RB), .R2(RB == 5)) rf (.clk(clk), .we(pw[3]), .wa(pd[3]), .wd(a2[32 * i +: 32]),
        .ra1(mm_src[RB-1:0]), .rd1(ubq[32 * i +: 32]), .ra2(pd[3]), .rd2(spare));
    end
  endgenerate

  // argmax over columns 0 .. NCLS - 1: a tournament, one level per cycle; the lower index wins a tie
  function integer lsz(input integer lev);
    integer t;
    begin
      lsz = NCLS;
      for (t = 0; t < lev; t = t + 1) lsz = (lsz + 1) / 2;
    end
  endfunction
  wire [16*AW-1:0] tv [0:LV];
  wire [16*4-1:0] ti [0:LV];
  generate
    for (k = 0; k < NCLS; k = k + 1) begin : leaf
      assign tv[0][AW * k +: AW] = r1[AW * k +: AW];
      assign ti[0][4 * k +: 4] = k;
    end
    for (l = 1; l <= LV; l = l + 1) begin : lvl
      for (k = 0; k < lsz(l); k = k + 1) begin : e
        wire signed [AW-1:0] va = tv[l - 1][AW * 2 * k +: AW];
        wire [3:0] ia = ti[l - 1][4 * 2 * k +: 4];
        wire [AW-1:0] wv;
        wire [3:0] wi;
        if (2 * k + 1 < lsz(l - 1)) begin : cmp
          wire signed [AW-1:0] vb = tv[l - 1][AW * (2 * k + 1) +: AW];
          wire ge = va >= vb;
          assign wv = ge ? va : vb;
          assign wi = ge ? ia : ti[l - 1][4 * (2 * k + 1) +: 4];
        end else begin : pass
          assign wv = va;
          assign wi = ia;
        end
        if (l < LV) begin : r
          reg [AW-1:0] rv;
          reg [3:0] ri;
          always @(posedge clk) begin rv <= wv; ri <= wi; end
          assign tv[l][AW * k +: AW] = rv;
          assign ti[l][4 * k +: 4] = ri;
        end else begin : f
          assign tv[l][AW * k +: AW] = wv;
          assign ti[l][4 * k +: 4] = wi;
        end
      end
    end
  endgenerate
  always @(posedge clk)
    if (rst) begin
      out_valid <= 1'b0; out_idx <= {RB{1'b0}}; out_class <= 4'd0; out_score <= {AW{1'b0}};
    end else begin
      out_valid <= po[PS - 1];
      if (po[PS - 1]) begin
        out_idx <= pr[PS - 1]; out_class <= ti[LV][3:0]; out_score <= tv[LV][AW-1:0];
      end
    end
endmodule

// N x N weight-stationary ternary array. Row i's activation is skewed by i + 1 registers and moves
// one PE east per cycle; partial sums move one PE south per cycle. For a vector on x in cycle t,
// column j's sum is on y in cycle t + N + 1 + j. Weights: wd row i = {W[i][N-1], ..., W[i][0]},
// 2 bits each; a token (tok, in the cycle of a tile's first vector) runs through the array one
// cycle ahead of that vector and loads each PE as it passes, so a new tile follows the last
// vector of the tile before it without a gap. wd must hold from the token's cycle for 2N - 1 cycles.
// No register here has a reset: the token and the data flush from the inputs.
module tp_array #(parameter N = 16, parameter DW = 4, parameter PW = 8)
  (input clk, input tok, input [N*DW-1:0] x, input [2*N*N-1:0] wd, output [N*PW-1:0] y);
  wire [DW-1:0] xs [0:N-1][0:N];
  wire [PW-1:0] ps [0:N][0:N-1];
  wire ls [0:N-1][0:N];
  genvar i, j, d;
  generate
    for (i = 0; i < N; i = i + 1) begin : row
      (* mem2reg *) reg [DW-1:0] sk [0:i];
      always @(posedge clk) sk[0] <= x[DW * i +: DW];
      for (d = 1; d <= i; d = d + 1) begin : skd
        always @(posedge clk) sk[d] <= sk[d - 1];
      end
      assign xs[i][0] = sk[i];
      if (i == 0) begin : t0
        assign ls[0][0] = tok;
      end else begin : tk
        reg t;
        always @(posedge clk) t <= ls[i - 1][0];
        assign ls[i][0] = t;
      end
      for (j = 0; j < N; j = j + 1) begin : col
        tp_pe #(.DW(DW), .PW(PW)) pe (.clk(clk), .ldi(ls[i][j]), .wd(wd[2 * N * i + 2 * j +: 2]),
          .xi(xs[i][j]), .pi(ps[i][j]), .ldo(ls[i][j + 1]), .xo(xs[i][j + 1]), .po(ps[i + 1][j]));
      end
    end
    for (j = 0; j < N; j = j + 1) begin : edge_
      assign ps[0][j] = {PW{1'b0}};
      assign y[PW * j +: PW] = ps[N][j];
    end
  endgenerate
endmodule

// One ternary PE. Weight w: bit 0 nonzero, bit 1 negative (00 = 0, 01 = +1, 11 = -1). x is
// unsigned; the partial sum is kept mod 2^PW: po = pi + x, pi - x (= pi + ~x + 1) or pi.
module tp_pe #(parameter DW = 4, parameter PW = 8)
  (input clk, input ldi, input [1:0] wd, input [DW-1:0] xi, input [PW-1:0] pi,
   output reg ldo, output reg [DW-1:0] xo, output reg [PW-1:0] po);
  reg [1:0] w;
  wire neg = w[0] & w[1];
  wire [DW-1:0] xm = w[0] ? (w[1] ? ~xi : xi) : {DW{1'b0}};
  always @(posedge clk) begin
    if (ldi) w <= wd;
    ldo <= ldi;
    xo <= xi;
    po <= pi + {{(PW - DW){neg}}, xm} + {{(PW - 1){1'b0}}, neg};
  end
endmodule

// ROM, synchronous read (a ROM macro).
module tp_rom #(parameter AB = 4, parameter W = 40, parameter FILE = "tpu16_i.hex")
  (input clk, input [AB-1:0] a, output reg [W-1:0] q);
  reg [W-1:0] m [0:(1 << AB) - 1];
  initial $readmemh(FILE, m);
  always @(posedge clk) q <= m[a];
endmodule

// 2^AB x 32 synchronous RAM with one write port and two read ports (R2 = 0: one), write-first.
// 32 rows with both ports: the register-file macro; other shapes: RAM macros, one per read port.
module tp_rf #(parameter AB = 5, parameter R2 = 1)
  (input clk, input we, input [AB-1:0] wa, input [31:0] wd,
   input [AB-1:0] ra1, output reg [31:0] rd1, input [AB-1:0] ra2, output [31:0] rd2);
  reg [31:0] m [0:(1 << AB) - 1];
  always @(posedge clk) begin
    if (we) m[wa] <= wd;
    rd1 <= (we && wa == ra1) ? wd : m[ra1];
  end
  generate
    if (R2) begin : p2
      reg [31:0] q;
      always @(posedge clk) q <= (we && wa == ra2) ? wd : m[ra2];
      assign rd2 = q;
    end else begin : p1
      assign rd2 = 32'd0;
    end
  endgenerate
endmodule
