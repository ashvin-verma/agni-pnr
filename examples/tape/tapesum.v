// Tape checksum: the smallest design that reads a weight tape every clock.
// Two lanes of 4 bits, 96 words in banks of 64 (so each lane is a full bank
// and a last bank of 32, with the bank mux), the bank's output row
// (LATENCY 2). An 8-bit rotate-and-add checksum runs over every word read;
// it depends on the order, so a word read twice or skipped by a hold or a
// rewind changes it.
module tapesum #(
    parameter DEPTH = 96,
    parameter BANK_DEPTH = 64,
    parameter LATENCY = 2
) (
    input            clk,
    input            rst,
    input            go,
    output reg [7:0] sum,
    output     [7:0] q
);
  agni_tape #(
      .LANES(2), .WIDTH(4), .DEPTH(DEPTH), .LATENCY(LATENCY), .IMAGE("tapesum.hex"), .BANK_DEPTH(BANK_DEPTH)
  ) tape (
      .clk(clk), .rewind(rst), .advance(go), .q(q)
  );
  // the word read by an edge is registered from q LATENCY edges later
  reg [LATENCY-1:0] valid;
  always @(posedge clk)
    if (rst) begin
      sum   <= 8'd0;
      valid <= {LATENCY{1'b0}};
    end else begin
      valid <= {valid, go};
      if (valid[LATENCY-1]) sum <= {sum[6:0], sum[7]} + q;
    end
endmodule
