// N x N weight-stationary systolic array of TERNARY processing elements
// (BitNet b1.58-style: weights in {-1, 0, +1}, 2 bits each; int8
// activations), the ternary successor of sa4.v. docs/ternary_sa.md.
//
// Weight encoding (2 bits, as examples/weights tnr): bit 0 = nonzero,
// bit 1 = negative: 2'b00 = 0, 2'b01 = +1, 2'b11 = -1 (2'b10 also reads 0).
// A PE is an adder, not a multiplier: po = pi + (w == +1 ? x : w == -1 ? -x : 0),
// with -x as ~x + 1 (the +1 is the adder's carry-in).
//
// ts_array has the ports and timing of sa_dma.v's sd_array (branch sa-dma)
// except that wd carries 2 bits per weight, so it can sit behind that DMA
// engine with a 16 x 2N weight ROM per row.
//
// tsa: the pico_sa-style MMIO coprocessor around ts_array (one weight ROM
// per row, ts_wrom, 16 sets of 2N bits; column accumulators of AW bits).

// N x N ternary array. Row i's activation enters PE (i, 0) i cycles after
// row 0's (input skew), moves one PE east per cycle; partial sums move one
// PE south per cycle. Vector injected (xv) in cycle s: column j's sum
// y_j = sum_i x[i] * W[i][j] is on y in cycle s + N + 1 + j. Idle cycles
// carry x = 0. wd row i = {W[i][N-1], ..., W[i][0]} (2 bits each); ld loads
// every PE. PW >= DW + clog2(N) + 1 holds every sum (|y| <= N * 2^(DW-1)).
// PE_RST 0: the PEs' x and partial-sum registers have no reset (only the
// weight does): fewer cells; they flush within N cycles of idle (x = 0) input.
module ts_array #(parameter N = 4, parameter DW = 8, parameter PW = 11, parameter PE_RST = 1)
  (input clk, input resetn, input ld, input [2*N*N-1:0] wd,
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
        ts_pe #(.DW(DW), .PW(PW), .RST(PE_RST)) pe (.clk(clk), .resetn(resetn), .ld(ld),
          .wd(wd[2 * N * i + 2 * j +: 2]), .xi(xs[i][j]), .pi(ps[i][j]),
          .xo(xs[i][j + 1]), .po(ps[i + 1][j]));
      end
    end
    for (j = 0; j < N; j = j + 1) begin : edge_
      assign ps[0][j] = {PW{1'b0}};
      assign y[PW * j +: PW] = ps[N][j];
    end
  endgenerate
endmodule

// One ternary PE: stationary 2-bit weight w; x passes east; the partial sum
// passes south with +x, -x or 0 added.
module ts_pe #(parameter DW = 8, parameter PW = 11, parameter RST = 1)
  (input clk, input resetn, input ld, input [1:0] wd,
   input [DW-1:0] xi, input [PW-1:0] pi,
   output reg [DW-1:0] xo, output reg [PW-1:0] po);
  reg [1:0] w;
  wire [DW-1:0] xm = w[0] ? (w[1] ? ~xi : xi) : {DW{1'b0}};
  wire cin = w[0] & w[1];
  wire [PW-1:0] sum = pi + {{(PW - DW){xm[DW - 1]}}, xm} + {{(PW - 1){1'b0}}, cin};
  always @(posedge clk)
    if (!resetn) w <= 2'd0;
    else if (ld) w <= wd;
  generate
    if (RST) begin : r
      always @(posedge clk)
        if (!resetn) begin
          xo <= {DW{1'b0}}; po <= {PW{1'b0}};
        end else begin
          xo <= xi; po <= sum;
        end
    end else begin : nr
      always @(posedge clk) begin
        xo <= xi; po <= sum;
      end
    end
  endgenerate
endmodule

// Weight ROM: 16 sets, synchronous read (one per array row).
module ts_wrom #(parameter W = 8, parameter FILE = "tsa4_w00.hex")
  (input clk, input [3:0] a, output reg [W-1:0] q);
  reg [W-1:0] m [0:15];
  initial $readmemh(FILE, m);
  always @(posedge clk) q <= m[a];
endmodule

// pico_sa-style coprocessor (one clock, sync reset):
//   wsel_we, wsel: select weight set k; the PEs load it 2 cycles later
//   act_we, act:   inject activation vector {x[N-1], ..., x0} (signed int8)
//   clr:           clear the N column accumulators
//   acc:           N column accumulators, AW-bit signed, column j at [AW*j +: AW]
// Row ROM i (WPFX_w<ii>.hex) word k = {W_k[i][N-1], ..., W_k[i][0]}, 2 bits each.
module tsa #(parameter N = 4, parameter DW = 8, parameter AW = 24, parameter WPFX = "tsa4")
  (input clk, input resetn,
   input wsel_we, input [3:0] wsel,
   input act_we, input [N*DW-1:0] act, input clr,
   output reg [N*AW-1:0] acc);
  localparam PW = DW + $clog2(N) + 1;
  reg [3:0] ksel;
  reg ld1, ld2;
  always @(posedge clk)
    if (!resetn) begin
      ksel <= 4'd0; ld1 <= 1'b0; ld2 <= 1'b0;
    end else begin
      if (wsel_we) ksel <= wsel;
      ld1 <= wsel_we;
      ld2 <= ld1;
    end
  wire [2*N*N-1:0] wq;
  genvar i, j;
  generate
    for (i = 0; i < N; i = i + 1) begin : wrow
      localparam [7:0] C1 = 8'd48 + i / 10;
      localparam [7:0] C0 = 8'd48 + i % 10;
      ts_wrom #(.W(2 * N), .FILE({WPFX, "_w", C1, C0, ".hex"})) rom (.clk(clk), .a(ksel),
        .q(wq[2 * N * i +: 2 * N]));
    end
  endgenerate
  wire [N*PW-1:0] y;
  ts_array #(.N(N), .DW(DW), .PW(PW)) arr (.clk(clk), .resetn(resetn), .ld(ld2), .wd(wq),
    .xv(act_we), .x(act), .y(y));
  generate
    for (j = 0; j < N; j = j + 1) begin : cacc
      always @(posedge clk)
        if (!resetn || clr) acc[AW * j +: AW] <= {AW{1'b0}};
        else acc[AW * j +: AW] <= acc[AW * j +: AW] + {{(AW - PW){y[PW * j + PW - 1]}}, y[PW * j +: PW]};
    end
  endgenerate
endmodule
