// 4 x 4 int8 weight-stationary systolic MAC array with one weight ROM per
// row (roadmap stage 2). PE (i, j) holds weight W[i][j]; activation x[i]
// enters row i through i + 1 registers (row i is i cycles behind row 0), moves
// one PE east per cycle; partial sums move one PE south per cycle, so PE
// (i, j) adds x[i] * W[i][j] at edge s + 1 + i + j for a vector injected at
// edge s, and column j's sum
//   y[j] = sum_i x[i] * W[i][j]
// enters its accumulator at edge s + 5 + j (sa4_tb.v checks this). Idle
// cycles carry x = 0, so the column accumulators add the bottom row every
// cycle without a valid bit.
//
// Row ROM i (16 x 32, $readmemh sa_w<i>.hex) word k = {W_k[i][3], W_k[i][2],
// W_k[i][1], W_k[i][0]}: weight set k. Interface (one clock, sync reset):
//   wsel_we, wsel: select weight set k; the PEs load it 2 cycles later
//   act_we, act:   inject activation vector {x3, x2, x1, x0} (signed int8)
//   clr:           clear the 4 accumulators
//   acc0..3:       24-bit signed column accumulators
module sa4(input clk, input resetn,
           input wsel_we, input [3:0] wsel,
           input act_we, input [31:0] act, input clr,
           output reg [23:0] acc0, output reg [23:0] acc1,
           output reg [23:0] acc2, output reg [23:0] acc3);
  reg [31:0] wr0 [0:15];
  reg [31:0] wr1 [0:15];
  reg [31:0] wr2 [0:15];
  reg [31:0] wr3 [0:15];
  initial $readmemh("sa_w0.hex", wr0);
  initial $readmemh("sa_w1.hex", wr1);
  initial $readmemh("sa_w2.hex", wr2);
  initial $readmemh("sa_w3.hex", wr3);
  reg [3:0] ksel;
  reg [31:0] q0, q1, q2, q3;
  always @(posedge clk) q0 <= wr0[ksel];
  always @(posedge clk) q1 <= wr1[ksel];
  always @(posedge clk) q2 <= wr2[ksel];
  always @(posedge clk) q3 <= wr3[ksel];
  // weight load: ksel at the write edge, ROM data one edge later, PEs one after
  reg ld1, ld2;
  always @(posedge clk)
    if (!resetn) begin
      ksel <= 4'd0; ld1 <= 1'b0; ld2 <= 1'b0;
    end else begin
      if (wsel_we) ksel <= wsel;
      ld1 <= wsel_we;
      ld2 <= ld1;
    end
  wire [127:0] wq = {q3, q2, q1, q0};

  // input skew: i + 1 registers in front of row i, so row i is i cycles behind
  // row 0 (rows 0 and 1 used to have one register each: row 1's product
  // then joined the partial sum one cycle early). A vector is injected for one cycle
  wire [7:0] xin0 = act_we ? act[7:0] : 8'd0;
  wire [7:0] xin1 = act_we ? act[15:8] : 8'd0;
  wire [7:0] xin2 = act_we ? act[23:16] : 8'd0;
  wire [7:0] xin3 = act_we ? act[31:24] : 8'd0;
  reg [7:0] s1a, s1b, s2a, s2b, s2c, s3a, s3b, s3c, s3d;
  always @(posedge clk)
    if (!resetn) begin
      s1a <= 0; s1b <= 0; s2a <= 0; s2b <= 0; s2c <= 0; s3a <= 0; s3b <= 0; s3c <= 0; s3d <= 0;
    end else begin
      s1a <= xin1; s1b <= s1a;
      s2a <= xin2; s2b <= s2a; s2c <= s2b;
      s3a <= xin3; s3b <= s3a; s3c <= s3b; s3d <= s3c;
    end
  reg [7:0] x0r;
  always @(posedge clk) x0r <= resetn ? xin0 : 8'd0;
  wire [7:0] row_x [0:3];
  assign row_x[0] = x0r;
  assign row_x[1] = s1b;
  assign row_x[2] = s2c;
  assign row_x[3] = s3d;

  // PE grid: xs[i][j] = x leaving PE (i, j) east, ps[i][j] = sum leaving south
  wire [7:0] xs [0:3][0:3];
  wire [17:0] ps [0:3][0:3];
  genvar i, j;
  generate
    for (i = 0; i < 4; i = i + 1) begin : row
      for (j = 0; j < 4; j = j + 1) begin : col
        wire [7:0] xi;
        wire [17:0] pi;
        if (j == 0) begin : xw
          assign xi = row_x[i];
        end else begin : xe
          assign xi = xs[i][j - 1];
        end
        if (i == 0) begin : pn
          assign pi = 18'd0;
        end else begin : ps_
          assign pi = ps[i - 1][j];
        end
        sa_pe pe (.clk(clk), .resetn(resetn), .ld(ld2), .wd(wq[32 * i + 8 * j +: 8]),
                  .xi(xi), .pi(pi), .xo(xs[i][j]), .po(ps[i][j]));
      end
    end
  endgenerate

  wire [23:0] y0 = {{6{ps[3][0][17]}}, ps[3][0]};
  wire [23:0] y1 = {{6{ps[3][1][17]}}, ps[3][1]};
  wire [23:0] y2 = {{6{ps[3][2][17]}}, ps[3][2]};
  wire [23:0] y3 = {{6{ps[3][3][17]}}, ps[3][3]};
  always @(posedge clk)
    if (!resetn || clr) begin
      acc0 <= 0; acc1 <= 0; acc2 <= 0; acc3 <= 0;
    end else begin
      acc0 <= acc0 + y0; acc1 <= acc1 + y1; acc2 <= acc2 + y2; acc3 <= acc3 + y3;
    end
endmodule

// One processing element: stationary weight w, x passes east, the partial
// sum passes south with x * w added (signed int8 x int8 -> 18-bit sum).
module sa_pe(input clk, input resetn, input ld, input [7:0] wd,
             input [7:0] xi, input [17:0] pi,
             output reg [7:0] xo, output reg [17:0] po);
  reg [7:0] w;
  wire signed [15:0] p = $signed(xi) * $signed(w);
  always @(posedge clk)
    if (!resetn) begin
      w <= 8'd0; xo <= 8'd0; po <= 18'd0;
    end else begin
      if (ld) w <= wd;
      xo <= xi;
      po <= pi + {{2{p[15]}}, p};
    end
endmodule
