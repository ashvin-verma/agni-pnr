// Weight tape: a read-only store that is read in address order.
// Behavioural model of the tape macro of docs/dense_rom.md (same pins, same
// latency). It is also plain synthesisable RTL: a counter and a synchronous
// ROM read with an enable.
//
//   rewind   sampled at the rising edge of clk: the next word read is word 0.
//            It wins over advance in the same clock (nothing is read).
//   advance  sampled at the rising edge of clk: read the next word. While it
//            is low nothing moves: the pointer and q hold.
//   q        LANES words of WIDTH bits, lane l in q[l*WIDTH +: WIDTH]. The
//            outputs are registered: q changes only after an edge that
//            sampled advance, and then holds.
//
// Latency: the word read by the edge that sampled advance can be registered
// from q at edge LATENCY after it (LATENCY = 1: at the next edge), the same
// for every lane. With LATENCY = 1:
//
//   edge      0        1        2        3        4        5
//   rewind    1        0        0        0        0        0
//   advance   x        1        1        0        1        0
//   q         .        .        w0       w1       w1       w2
//                               ^ w0 is on q before edge 2 and is registered there
//
// Reading past word DEPTH-1 is an error of the user (the model reports it):
// issue rewind first. The pointer starts at 0, so a rewind after power-up is
// not needed.
//
// Image: $readmemh, one line per word (step), LANES*WIDTH bits each, lane 0
// in the least significant WIDTH bits.
module agni_tape #(
    parameter LANES = 16,
    parameter WIDTH = 32,
    parameter DEPTH = 3906,
    parameter LATENCY = 1,
    parameter IMAGE = "tape.hex"
) (
    input  wire                   clk,
    input  wire                   rewind,
    input  wire                   advance,
    output wire [LANES*WIDTH-1:0] q
);
  localparam W = LANES * WIDTH;
  localparam AW = (DEPTH <= 2) ? 1 : $clog2(DEPTH);

  reg [W-1:0] mem[0:DEPTH-1];
  initial $readmemh(IMAGE, mem);

  reg [AW-1:0] ptr = {AW{1'b0}};
  reg [W-1:0] word = {W{1'b0}};
  wire read = advance & ~rewind;

  always @(posedge clk) begin
    if (rewind) ptr <= {AW{1'b0}};
    else if (advance) ptr <= ptr + 1'b1;
    if (read) word <= mem[ptr];
  end

  // LATENCY - 1 more clocks, for a store whose access is longer than a clock
  genvar i;
  generate
    if (LATENCY <= 1) begin : g_direct
      assign q = word;
    end else begin : g_pipe
      reg [W-1:0] pipe[0:LATENCY-2];
      integer k;
      initial for (k = 0; k < LATENCY - 1; k = k + 1) pipe[k] = {W{1'b0}};
      always @(posedge clk) begin
        pipe[0] <= word;
        for (k = 1; k < LATENCY - 1; k = k + 1) pipe[k] <= pipe[k-1];
      end
      assign q = pipe[LATENCY-2];
    end
  endgenerate

`ifndef SYNTHESIS
  reg past_end = 1'b0;
  always @(posedge clk) begin
    if (rewind) past_end <= 1'b0;
    else if (advance) begin
      if (past_end) $display("agni_tape %m: advance past word %0d (rewind first)", DEPTH - 1);
      if (ptr == DEPTH - 1) past_end <= 1'b1;
    end
  end
`endif
endmodule
