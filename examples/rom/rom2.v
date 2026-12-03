// Two ROMs in one small design (multi-macro test): a 32 x 16 table walked
// by a stride counter, and a 16 x 8 table whose address is fed back from
// the first table's data, so each ROM's output feeds the other's address
// path. An accumulator mixes both.
module rom2(input clk, input rst, input [1:0] step,
            output reg [7:0] acc, output reg [4:0] pa, output reg [3:0] pb,
            output [15:0] da, output [7:0] db);
  reg [15:0] ra [0:31];
  reg [7:0] rb [0:15];
  initial $readmemh("rom2a.hex", ra);
  initial $readmemh("rom2b.hex", rb);
  reg [15:0] qa;
  reg [7:0] qb;
  always @(posedge clk) qa <= ra[pa];
  always @(posedge clk) qb <= rb[pb];
  assign da = qa;
  assign db = qb;
  always @(posedge clk)
    if (rst) begin
      pa <= 5'd0;
      pb <= 4'd0;
      acc <= 8'd0;
    end else begin
      pa <= pa + {3'b0, step} + 5'd1;
      pb <= pb ^ qa[3:0] ^ qb[7:4];
      acc <= (acc ^ qa[15:8]) + qb;
    end
endmodule
