// Testbench of agni_tape.v (pointer + tape banks + bank mux): read in order,
// hold in the middle, rewind and read the same words again. Every variant
// (LATENCY 1, 2, 3; one bank per lane and several) is compared at every
// clock with the plain model the interface was agreed on (tape_ref below:
// a counter and one synchronous ROM read, agni_tape.v as of d68ff69), and
// LATENCY 1 and 2 also with the words the consumer expects.
//   iverilog -g2012 -o tape_tb.vvp tape_tb.v agni_tape.v agni_tape_bank.v && vvp tape_tb.vvp
`timescale 1ns / 1ps
module tape_ref #(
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
      if (past_end) $display("tape_ref %m: advance past word %0d (rewind first)", DEPTH - 1);
      if (ptr == DEPTH - 1) past_end <= 1'b1;
    end
  end
`endif
endmodule

module tape_tb;
  localparam LANES = 4, WIDTH = 8, DEPTH = 16, W = LANES * WIDTH;
  localparam NV = 8;
  reg clk = 0, rewind = 0, advance = 0;
  wire [W-1:0] q[0:NV-1], r[0:NV-1];
  // variant: latency, bank depth (16 = one bank; 7 = banks of 7, 7 and 2 words; 8 = two banks;
  // 32 and more = one bank declared 32 words deep, the rest past the image)
  `define VARIANT(i, lat, bd) \
    agni_tape #(.LANES(LANES), .WIDTH(WIDTH), .DEPTH(DEPTH), .LATENCY(lat), .IMAGE("tape_demo.hex"), .BANK_DEPTH(bd)) t``i (clk, rewind, advance, q[i]); \
    tape_ref  #(.LANES(LANES), .WIDTH(WIDTH), .DEPTH(DEPTH), .LATENCY(lat), .IMAGE("tape_demo.hex")) r``i (clk, rewind, advance, r[i]);
  `VARIANT(0, 1, 16)
  `VARIANT(1, 2, 16)
  `VARIANT(2, 1, 7)
  `VARIANT(3, 2, 7)
  `VARIANT(4, 3, 8)
  `VARIANT(5, 2, 1)
  `VARIANT(6, 2, 32)
  `VARIANT(7, 1, 3584)
  always #5 clk = ~clk;

  function [W-1:0] word(input integer k);
    integer l;
    begin
      word = 0;
      for (l = 0; l < LANES; l = l + 1) word[l*WIDTH+:WIDTH] = k * 16 + l * 37 + 5;
    end
  endfunction

  // the model of the consumer: which word must be on q before each edge
  integer ptr = 0, errors = 0, checks = 0, cyc = 0, v;
  reg [W-1:0] want1 = 0, want2 = 0;
  task step(input r_, input a_);
    begin
      rewind = r_;
      advance = a_;
      @(posedge clk);
      #1;
      // after this edge: LATENCY 1 shows the word just read, LATENCY 2 the one before
      want2 = want1;
      if (r_) ptr = 0;
      else if (a_) begin
        want1 = word(ptr);
        ptr = ptr + 1;
      end
      for (v = 0; v < NV; v = v + 1) begin
        if (q[v] !== r[v]) begin
          errors = errors + 1;
          $display("cycle %0d variant %0d: q = %h, the reference has %h", cyc, v, q[v], r[v]);
        end
        checks = checks + 1;
      end
      if (q[0] !== want1 || q[2] !== want1) begin
        errors = errors + 1;
        $display("cycle %0d: LATENCY 1 q = %h %h, want %h", cyc, q[0], q[2], want1);
      end
      if (q[1] !== want2 || q[3] !== want2 || q[5] !== want2) begin
        errors = errors + 1;
        $display("cycle %0d: LATENCY 2 q = %h %h %h, want %h", cyc, q[1], q[3], q[5], want2);
      end
      checks = checks + 5;
      cyc = cyc + 1;
    end
  endtask

  integer i;
  initial begin
    step(1, 0);
    for (i = 0; i < 5; i = i + 1) step(0, 1);   // words 0..4
    for (i = 0; i < 7; i = i + 1) step(0, 0);   // hold
    for (i = 0; i < 11; i = i + 1) step(0, 1);  // words 5..15
    step(1, 1);                                 // rewind wins over advance
    for (i = 0; i < 3; i = i + 1) step(0, 0);
    for (i = 0; i < 16; i = i + 1) begin        // the same words again, with gaps
      step(0, 1);
      if (i % 3 == 0) step(0, 0);
    end
    step(1, 0);
    step(0, 1);
    for (i = 0; i < 3; i = i + 1) step(0, 0);
    if (errors == 0) $display("PASS: %0d checks, hold and rewind included", checks);
    else $display("FAIL: %0d errors in %0d checks", errors, checks);
    $finish;
  end
endmodule
