// Testbench of agni_tape.v: read in order, hold in the middle, rewind and
// read the same words again, for LATENCY 1 and 2.
//   iverilog -g2012 -o tape_tb.vvp tape_tb.v agni_tape.v && vvp tape_tb.vvp
`timescale 1ns / 1ps
module tape_tb;
  localparam LANES = 4, WIDTH = 8, DEPTH = 16, W = LANES * WIDTH;
  reg clk = 0, rewind = 0, advance = 0;
  wire [W-1:0] q1, q2;
  agni_tape #(.LANES(LANES), .WIDTH(WIDTH), .DEPTH(DEPTH), .LATENCY(1), .IMAGE("tape_demo.hex")) t1 (clk, rewind, advance, q1);
  agni_tape #(.LANES(LANES), .WIDTH(WIDTH), .DEPTH(DEPTH), .LATENCY(2), .IMAGE("tape_demo.hex")) t2 (clk, rewind, advance, q2);
  always #5 clk = ~clk;

  function [W-1:0] word(input integer k);
    integer l;
    begin
      word = 0;
      for (l = 0; l < LANES; l = l + 1) word[l*WIDTH+:WIDTH] = k * 16 + l * 37 + 5;
    end
  endfunction

  // the model of the consumer: which word must be on q before each edge
  integer ptr = 0, errors = 0, checks = 0, cyc = 0;
  reg [W-1:0] want1 = 0, want2 = 0, want2_next = 0;
  task step(input r, input a);
    begin
      rewind = r;
      advance = a;
      @(posedge clk);
      #1;
      // after this edge: LATENCY 1 shows the word just read, LATENCY 2 the one before
      want2 = want2_next;
      want2_next = want1;
      if (r) ptr = 0;
      else if (a) begin
        want1 = word(ptr);
        ptr = ptr + 1;
      end
      // q1 after the edge = want1; q2 lags one clock
      if (q1 !== want1) begin
        errors = errors + 1;
        $display("cycle %0d: q1 = %h, want %h", cyc, q1, want1);
      end
      if (q2 !== want2_next) begin
        errors = errors + 1;
        $display("cycle %0d: q2 = %h, want %h", cyc, q2, want2_next);
      end
      checks = checks + 2;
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
    if (errors == 0) $display("PASS: %0d checks, hold and rewind included", checks);
    else $display("FAIL: %0d errors in %0d checks", errors, checks);
    $finish;
  end
endmodule
