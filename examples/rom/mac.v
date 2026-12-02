// Tiny MAC array with a weight ROM: 4 lanes of signed int8 x int8 -> 16-bit
// accumulators. Weight word k (64 x 32 ROM, $readmemh) holds the 4 lane
// weights of step k; an activation x streams in, one per cycle, and is
// delayed one cycle to meet its weights (the ROM read is synchronous).
module mac(input clk, input rst, input [7:0] x,
           output reg [15:0] acc0, output reg [15:0] acc1,
           output reg [15:0] acc2, output reg [15:0] acc3);
  reg [31:0] w [0:63];
  initial $readmemh("mac.hex", w);
  reg [5:0] k;
  reg [31:0] q;
  reg [7:0] xd;
  always @(posedge clk) q <= w[k];
  wire signed [15:0] p0 = $signed(q[7:0]) * $signed(xd);
  wire signed [15:0] p1 = $signed(q[15:8]) * $signed(xd);
  wire signed [15:0] p2 = $signed(q[23:16]) * $signed(xd);
  wire signed [15:0] p3 = $signed(q[31:24]) * $signed(xd);
  always @(posedge clk)
    if (rst) begin
      k <= 6'd0;
      xd <= 8'd0;
      acc0 <= 16'd0; acc1 <= 16'd0; acc2 <= 16'd0; acc3 <= 16'd0;
    end else begin
      k <= k + 6'd1;
      xd <= x;
      acc0 <= acc0 + p0; acc1 <= acc1 + p1; acc2 <= acc2 + p2; acc3 <= acc3 + p3;
    end
endmodule
