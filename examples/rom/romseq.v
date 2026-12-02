// ROM sequencer: the smallest design with a ROM macro. A 32 x 16 table
// ($readmemh -> $mem_v2 with INIT, synchronous read) is walked by a program
// counter whose stride comes from an input; an accumulator mixes the words.
module romseq(input clk, input rst, input [1:0] step,
              output reg [7:0] acc, output reg [4:0] pc, output [15:0] d);
  reg [15:0] rom [0:31];
  initial $readmemh("romseq.hex", rom);
  reg [15:0] q;
  always @(posedge clk) q <= rom[pc];
  assign d = q;
  always @(posedge clk)
    if (rst) begin
      pc <= 5'd0;
      acc <= 8'd0;
    end else begin
      pc <= pc + {3'b0, step} + 5'd1;
      acc <= (acc ^ q[7:0]) + q[15:8];
    end
endmodule
