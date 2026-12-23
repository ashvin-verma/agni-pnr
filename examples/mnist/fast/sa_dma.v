// DMA-fed N x N weight-stationary systolic MAC array (roadmap stage 2 -> 3).
// Parameterised: N (array side, a multiple of 32 / DW), DW (signed data
// width), AW (buffer depth 2^AW words), QD (descriptor queue depth),
// TERNARY (0: int8 x int8 PEs, sd_array; 1: ternary weights in {-1, 0, +1},
// 2 bits each, adder PEs, ts_array from tsa.v).
//
//   CPU --MMIO--> activation buffer (N*DW/32 banks of a 2^AW x 32 2R1W RAM)
//   DMA: buffer --1 vector/cycle--> array --> N result RAMs (one per column,
//        2^AW x 32, word = sign-extended y_j, or y_j + old word in acc mode)
//   CPU <--MMIO-- result RAMs, status
//
// The RAMs are written as plain 2R1W synchronous memories (sd_rf) so the
// flow maps them onto the register-file macro (32 x 32 is the proven
// shape, AGNI_MEM_MACRO=1); the weight ROMs (one 16 x N*DW per row) become
// ROM macros. Everything else is standard cells.
//
// MMIO (byte offsets from the coprocessor base; the top decodes the base):
//   0x0040 W  DESC0  {dst[7:0], sstride[7:0], len[7:0], src[7:0]} (staged)
//   0x0044 W  DESC1  {acc[16], wsel[11:8], dstride[7:0]}: pushes {DESC1, DESC0}
//                    onto the descriptor queue (dropped if the queue is full)
//   0x0048 R  STATUS {busy[16], queued[15:8], done[7:0]} done = descriptors
//                    finished (all results written), mod 256
//   0x004C R  CAPS   {N[31:24], TERNARY[23], DW[22:16], AW[15:8], QD[7:0]}
//   0x0050 W  CTRL   {run[0]}: the engine takes descriptors only while run = 1
//                    (0 after reset: queue descriptors, then start them together)
//   0x1000 + 4 * (row * NB + bank)  RW  activation buffer word (NB = N*DW/32)
//   0x2000 + 4 * (col * 2^AW + row) R   result of column col at row
// Addresses and strides are taken mod 2^AW (rings). len >= 1. A descriptor
// streams len vectors src, src + sstride, ... and writes column j's result of
// vector v to row dst + v * dstride of result RAM j; with acc the result is
// added to that row's old value (K tiling; dstride 0 + acc = reduction).
// Descriptors with the weight set already loaded follow back to back
// (one vector per cycle across descriptors); a weight change drains the
// array first (2N bubbles).
module sd_dma #(parameter N = 4, parameter DW = 8, parameter AW = 5, parameter QD = 2,
                parameter TERNARY = 0, parameter PE_RST = 1, parameter WPFX = "dma4")
  (input clk, input resetn,
   input sel, input we, input [13:0] addr, input [31:0] wdata,
   output [31:0] rdata);
  localparam NB = N * DW / 32;                 // activation banks (32-bit words per vector)
  localparam LNB = NB > 1 ? $clog2(NB) : 0;
  localparam LN = $clog2(N);
  localparam WB = TERNARY ? 2 : DW;            // bits per weight
  localparam PW = TERNARY ? DW + LN + 1 : 2 * DW + LN;   // partial sum width
  localparam DEPTH = 1 << AW;
  localparam DRAIN_C = 2 * N - 1;              // cycles from the last issue to a weight select

  // ---------------- MMIO decode
  wire [1:0] region = addr[13:12];
  wire st = sel && we;
  wire [AW-1:0] cpu_row_a = addr[2 + LNB +: AW];   // activation row
  wire [AW-1:0] cpu_row_r = addr[2 +: AW];         // result row
  wire st_d0 = st && region == 2'd0 && addr[11:2] == 10'h10;
  wire st_d1 = st && region == 2'd0 && addr[11:2] == 10'h11;
  wire st_ctl = st && region == 2'd0 && addr[11:2] == 10'h14;

  // ---------------- descriptor queue (shift FIFO)
  reg [31:0] d0s;
  (* mem2reg *) reg [48:0] q [0:QD-1];   // flops, not a RAM
  reg [7:0] qcnt;
  wire head_v = qcnt != 0;
  reg run;
  wire head_go = head_v && run;
  wire [48:0] head = q[0];
  wire [7:0] h_src = head[7:0], h_len = head[15:8], h_sstr = head[23:16], h_dst = head[31:24];
  wire [7:0] h_dstr = head[39:32];
  wire [3:0] h_wsel = head[43:40];
  wire h_acc = head[48];

  // ---------------- engine
  localparam S_IDLE = 2'd0, S_DRAIN = 2'd1, S_LOAD = 2'd2, S_RUN = 2'd3;
  reg [1:0] state;
  reg [AW-1:0] c_src, c_sstr, c_dst, c_dstr;
  reg [7:0] c_rem;
  reg c_acc;
  reg [3:0] wcur;
  reg wvalid;
  reg [7:0] since;                 // cycles since the last issue (saturating)
  reg [7:0] done;
  wire same_w = wvalid && h_wsel == wcur;
  wire issue = state == S_RUN;
  wire fin = issue && c_rem == 8'd1;
  wire wsel_we = state == S_DRAIN && since >= DRAIN_C;
  wire take = ((state == S_IDLE || fin) && head_go && same_w) || state == S_LOAD;
  // MNIST microsequence. Accept a bias word at 0x58 while idle.
  // Tiles 0..7 accumulate into result row zero. Tile 8 must wait for
  // all columns and the registered ReLU writeback. Tiles 8/9 use row 0.
  localparam SEQ_IDLE = 4'd15, SEQ_BARRIER = 4'd10;
  reg [3:0] step;
  wire active = step != SEQ_IDLE;
  wire fifo_ready = qcnt != QD || take;
  wire auto_push = step < 10 && fifo_ready;
  wire push = active ? auto_push : st_d1 && fifo_ready;
  wire [7:0] source_row = step < 8 ? {4'd0, step} : 8'd0;
  wire [7:0] destination_row = step == 9 ? 8'd1 : 8'd0;
  wire accumulate = step > 0 && step < 8;
  wire [48:0] descriptor = {accumulate, 4'd0, step, 8'd1,
                            destination_row, 8'd0, 8'd1, source_row};

  // delay line: stage k = the cycle k after the vector entered the array
  // (column j's sum is on y at stage N + 1 + j)
  localparam DL = 2 * N + 1;
  reg dv [0:DL-1];
  reg da [0:DL-1];
  reg dl [0:DL-1];
  reg [AW-1:0] dd [0:DL-1];
  reg busy_dl;
  integer k, kb;
  always @(*) begin
    busy_dl = 1'b0;
    for (kb = 0; kb < DL; kb = kb + 1) busy_dl = busy_dl | dv[kb];
  end
  wire in_flight = state != S_IDLE || head_v || busy_dl;
  wire busy = in_flight || active;
  wire start_sequence = N == 8 && TERNARY && st && region == 0 &&
                        addr[11:2] == 10'h16 && !busy;
  wire begin_feedback = step == SEQ_BARRIER && !in_flight;
  always @(posedge clk) begin
    if (!resetn) step <= SEQ_IDLE;
    else if (start_sequence) step <= 0;
    else if (begin_feedback) step <= 8;
    else if (auto_push) begin
      case (step)
        7: step <= SEQ_BARRIER;
        9: step <= SEQ_IDLE;
        default: step <= step + 1'b1;
      endcase
    end
  end

  always @(posedge clk)
    if (!resetn) begin
      state <= S_IDLE; qcnt <= 8'd0; wvalid <= 1'b0; wcur <= 4'd0; since <= 8'hff; done <= 8'd0; run <= 1'b0;
      c_src <= 0; c_sstr <= 0; c_dst <= 0; c_dstr <= 0; c_rem <= 8'd0; c_acc <= 1'b0; d0s <= 32'd0;
      for (k = 0; k < DL; k = k + 1) begin dv[k] <= 1'b0; da[k] <= 1'b0; dl[k] <= 1'b0; dd[k] <= 0; end
    end else begin
      if (st_d0) d0s <= wdata;
      if (start_sequence) run <= 1;
      else if (st_ctl && !active) run <= wdata[0];
      // queue: pop on take, push at the tail
      if (take) begin
        for (k = 0; k < QD - 1; k = k + 1) q[k] <= q[k + 1];
      end
      if (push) q[take ? qcnt - 8'd1 : qcnt] <= active ? descriptor : {wdata[16:0], d0s};
      qcnt <= qcnt + (push ? 8'd1 : 8'd0) - (take ? 8'd1 : 8'd0);
      // current descriptor
      if (take) begin
        c_src <= h_src[AW-1:0]; c_sstr <= h_sstr[AW-1:0]; c_dst <= h_dst[AW-1:0];
        c_dstr <= h_dstr[AW-1:0]; c_rem <= h_len; c_acc <= h_acc;
      end else if (issue) begin
        c_src <= c_src + c_sstr; c_dst <= c_dst + c_dstr; c_rem <= c_rem - 8'd1;
      end
      if (wsel_we) begin wcur <= h_wsel; wvalid <= 1'b1; end
      since <= issue ? 8'd1 : (since == 8'hff ? since : since + 8'd1);
      case (state)
        S_IDLE: if (head_go) state <= same_w ? S_RUN : S_DRAIN;
        S_RUN: if (fin) state <= head_go ? (same_w ? S_RUN : S_DRAIN) : S_IDLE;
        S_DRAIN: if (wsel_we) state <= S_LOAD;
        default: state <= S_RUN;   // S_LOAD: one cycle, takes the head
      endcase
      dv[0] <= issue; da[0] <= c_acc; dl[0] <= fin; dd[0] <= c_dst;
      for (k = 1; k < DL; k = k + 1) begin
        dv[k] <= dv[k - 1]; da[k] <= da[k - 1]; dl[k] <= dl[k - 1]; dd[k] <= dd[k - 1];
      end
      if (dv[DL - 1] && dl[DL - 1]) done <= done + 8'd1;
    end

  // ---------------- activation buffer: NB banks, port 1 = DMA, port 2 = CPU
  wire [N*DW-1:0] act;
  // Prototype for 8 lanes. Software waits for idle before issuing 0x54.
  // A command reads result row 0 then writes activation row 0 on the next edge.
  wire [32*N-1:0] res_cpu;
  wire manual_feedback = N == 8 && st && region == 0 && addr[11:2] == 10'h15 && !busy;
  wire request_feedback = manual_feedback || begin_feedback;
  reg feedback;
  reg [31:0] biases;
  always @(posedge clk) begin
    feedback <= resetn && request_feedback;
    if (start_sequence || manual_feedback) biases <= wdata;
  end
  wire [32*NB-1:0] packed_result;
  genvar lane;
  generate
    for (lane=0; lane<N; lane=lane+1) begin : relu
      wire signed [32:0] value = $signed(res_cpu[32*lane+:32]) + $signed(biases[4*lane+:4]);
      assign packed_result[8*lane+:8] = value < 0 ? 8'd0 : value > 127 ? 8'd127 : value[7:0];
    end
  endgenerate
  wire [32*NB-1:0] act_cpu;
  genvar i, j;
  generate
    for (i = 0; i < NB; i = i + 1) begin : abank
      wire bsel;
      if (NB > 1) begin : m
        assign bsel = addr[2 +: LNB] == i;
      end else begin : s
        assign bsel = 1'b1;
      end
      sd_rf #(.AW(AW), .W(32)) rf (.clk(clk),
        .we(feedback || (st && region == 2'd1 && bsel)),
        .wa(feedback ? {AW{1'b0}} : cpu_row_a),
        .wd(feedback ? packed_result[32*i+:32] : wdata),
        .ra1(c_src), .rd1(act[32 * i +: 32]),
        .ra2(cpu_row_a), .rd2(act_cpu[32 * i +: 32]));
    end
  endgenerate

  // ---------------- weights: one ROM per row, word k = row i of weight set k
  reg [3:0] ksel;
  reg ld1, ld2;
  always @(posedge clk)
    if (!resetn) begin
      ksel <= 4'd0; ld1 <= 1'b0; ld2 <= 1'b0;
    end else begin
      if (wsel_we) ksel <= h_wsel;
      ld1 <= wsel_we;
      ld2 <= ld1;
    end
  wire [N*N*WB-1:0] wq;
  generate
    for (i = 0; i < N; i = i + 1) begin : wrow
      localparam [7:0] C1 = 8'd48 + i / 10;
      localparam [7:0] C0 = 8'd48 + i % 10;
      sd_wrom #(.W(N * WB), .FILE({WPFX, "_w", C1, C0, ".hex"})) rom (.clk(clk), .a(ksel),
        .q(wq[N * WB * i +: N * WB]));
    end
  endgenerate

  // ---------------- array
  wire [N*PW-1:0] y;
  generate
    if (TERNARY) begin : tern
      ts_array #(.N(N), .DW(DW), .PW(PW), .PE_RST(PE_RST)) arr (.clk(clk), .resetn(resetn), .ld(ld2), .wd(wq),
        .xv(dv[0]), .x(act), .y(y));
    end else begin : int8
      sd_array #(.N(N), .DW(DW), .PW(PW)) arr (.clk(clk), .resetn(resetn), .ld(ld2), .wd(wq),
        .xv(dv[0]), .x(act), .y(y));
    end
  endgenerate

  // ---------------- result RAMs: port 1 = CPU, port 2 = accumulate read

  generate
    for (j = 0; j < N; j = j + 1) begin : rcol
      wire [31:0] old;
      wire [31:0] yj = {{(32 - PW){y[PW * j + PW - 1]}}, y[PW * j +: PW]};
      sd_rf #(.AW(AW), .W(32)) rf (.clk(clk),
        .we(dv[N + 1 + j]), .wa(dd[N + 1 + j]), .wd(yj + (da[N + 1 + j] ? old : 32'd0)),
        .ra1(request_feedback ? {AW{1'b0}} : cpu_row_r), .rd1(res_cpu[32 * j +: 32]),
        .ra2(dd[N + j]), .rd2(old));
    end
  endgenerate

  // Once the hidden layer is committed, the next two output vectors
  // arrive in column order on consecutive ticks within each vector.
  // The second vector contributes only its first two columns.
  localparam [39:0] OUTPUT_BIAS = 40'h5bea0c2246;
  reg scoring;
  reg [3:0] class_id, winner;
  reg signed [12:0] best_score;
  wire [LN-1:0] lane_id = class_id[LN-1:0];
  wire score_valid = scoring && dv[N + 1 + lane_id] &&
                     dd[N + 1 + lane_id] == (class_id >= 8);
  wire signed [PW-1:0] partial = y[PW*lane_id+:PW];
  wire signed [3:0] class_bias = OUTPUT_BIAS[4*class_id+:4];
  wire signed [12:0] score = partial + class_bias;
  always @(posedge clk) begin
    if (!resetn || start_sequence) begin
      scoring <= 0;
      class_id <= 0;
      winner <= 0;
      best_score <= 0;
    end else if (begin_feedback) begin
      scoring <= 1;
    end else if (score_valid) begin
      if (class_id == 0 || score > best_score) begin
        best_score <= score;
        winner <= class_id;
      end
      if (class_id == 9) scoring <= 0;
      else class_id <= class_id + 1'b1;
    end
  end

  // ---------------- read data (valid the cycle after the request)
  reg [1:0] r_region;
  reg [LN-1:0] r_col;
  reg [LNB > 0 ? LNB - 1 : 0:0] r_bank;
  reg [31:0] r_reg;
  always @(posedge clk) begin
    r_region <= region;
    r_col <= addr[2 + AW +: LN];
    r_bank <= NB > 1 ? addr[2 +: (LNB > 0 ? LNB : 1)] : 0;
    r_reg <= addr[11:2] == 10'h17 ? {28'd0, winner} : addr[2] ? {N[7:0], TERNARY[0], DW[6:0], AW[7:0], QD[7:0]} : {15'd0, busy, qcnt, done};
  end
  assign rdata = r_region == 2'd1 ? act_cpu[32 * r_bank +: 32] :
                 r_region == 2'd2 ? res_cpu[32 * r_col +: 32] : r_reg;
endmodule

// N x N weight-stationary array. Row i's activation enters PE (i, 0) i
// cycles after row 0's (input skew), moves one PE east per cycle; partial
// sums move one PE south per cycle. Vector injected (xv) in cycle s:
// PE (i, j) adds x[i] * W[i][j] at edge s + 1 + i + j, so column j's sum
// y_j = sum_i x[i] * W[i][j] is on y in cycle s + N + 1 + j. Idle cycles
// carry x = 0. wd row i = {W[i][N-1], ..., W[i][0]}; ld loads every PE.
module sd_array #(parameter N = 4, parameter DW = 8, parameter PW = 18)
  (input clk, input resetn, input ld, input [N*N*DW-1:0] wd,
   input xv, input [N*DW-1:0] x, output [N*PW-1:0] y);
  wire [DW-1:0] xs [0:N-1][0:N];
  wire [PW-1:0] ps [0:N][0:N-1];
  genvar i, j, d;
  generate
    for (i = 0; i < N; i = i + 1) begin : row
      // skew: i + 1 registers in front of row i
      reg [DW-1:0] sk [0:i];
      always @(posedge clk)
        sk[0] <= (resetn && xv) ? x[DW * i +: DW] : {DW{1'b0}};
      for (d = 1; d <= i; d = d + 1) begin : skd
        always @(posedge clk) sk[d] <= resetn ? sk[d - 1] : {DW{1'b0}};
      end
      assign xs[i][0] = sk[i];
      for (j = 0; j < N; j = j + 1) begin : col
        sd_pe #(.DW(DW), .PW(PW)) pe (.clk(clk), .resetn(resetn), .ld(ld),
          .wd(wd[N * DW * i + DW * j +: DW]), .xi(xs[i][j]), .pi(ps[i][j]),
          .xo(xs[i][j + 1]), .po(ps[i + 1][j]));
      end
    end
    for (j = 0; j < N; j = j + 1) begin : edge_
      assign ps[0][j] = {PW{1'b0}};
      assign y[PW * j +: PW] = ps[N][j];
    end
  endgenerate
endmodule

// One PE: stationary weight w; x passes east; the partial sum passes south
// with x * w added (signed DW x DW).
module sd_pe #(parameter DW = 8, parameter PW = 18)
  (input clk, input resetn, input ld, input [DW-1:0] wd,
   input [DW-1:0] xi, input [PW-1:0] pi,
   output reg [DW-1:0] xo, output reg [PW-1:0] po);
  reg [DW-1:0] w;
  wire signed [2*DW-1:0] p = $signed(xi) * $signed(w);
  always @(posedge clk)
    if (!resetn) begin
      w <= {DW{1'b0}}; xo <= {DW{1'b0}}; po <= {PW{1'b0}};
    end else begin
      if (ld) w <= wd;
      xo <= xi;
      po <= pi + {{(PW - 2 * DW){p[2 * DW - 1]}}, p};
    end
endmodule

// 2R1W synchronous RAM, write-first on both read ports (the register-file
// macro's behaviour). No reset, no initial contents.
module sd_rf #(parameter AW = 5, parameter W = 32)
  (input clk, input we, input [AW-1:0] wa, input [W-1:0] wd,
   input [AW-1:0] ra1, output reg [W-1:0] rd1,
   input [AW-1:0] ra2, output reg [W-1:0] rd2);
  reg [W-1:0] m [0:(1 << AW) - 1];
  always @(posedge clk) begin
    if (we) m[wa] <= wd;
    rd1 <= (we && wa == ra1) ? wd : m[ra1];
    rd2 <= (we && wa == ra2) ? wd : m[ra2];
  end
endmodule

// Weight ROM: 16 sets, synchronous read.
module sd_wrom #(parameter W = 32, parameter FILE = "dma4_w00.hex")  // default: an existing file (yosys reads the unparameterised module too)
  (input clk, input [3:0] a, output reg [W-1:0] q);
  reg [W-1:0] m [0:15];
  initial $readmemh(FILE, m);
  always @(posedge clk) q <= m[a];
endmodule
