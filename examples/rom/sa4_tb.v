// Unit testbench of sa4 (pico_sa's array) cycle by cycle: drives
// sa4_unit.stim and compares acc0..3 after every edge with sa4_unit.exp
// (pico_prog.py, from the matrix arithmetic and the documented latency).
// Catches a row skewed by the wrong number of cycles, which pico_sa's
// whole-job sums cannot see.
`timescale 1ns/1ns
module sa4_tb;
  reg clk = 0, resetn = 0;
  reg wsel_we = 0, act_we = 0, clr = 0;
  reg [3:0] wsel = 0;
  reg [31:0] act = 0;
  wire [23:0] acc0, acc1, acc2, acc3;
  sa4 dut (.clk(clk), .resetn(resetn), .wsel_we(wsel_we), .wsel(wsel), .act_we(act_we),
           .act(act), .clr(clr), .acc0(acc0), .acc1(acc1), .acc2(acc2), .acc3(acc3));
  integer fs, fe, r, n = 0, errors = 0;
  reg [31:0] a, b, c, d, e;
  reg [23:0] w0, w1, w2, w3;
  initial begin
    fs = $fopen("sa4_unit.stim", "r");
    fe = $fopen("sa4_unit.exp", "r");
    repeat (2) begin #5 clk = 1; #5 clk = 0; end
    resetn = 1;
    while ($fscanf(fs, "%h %h %h %h %h", a, b, c, d, e) == 5) begin
      wsel_we = a; wsel = b; act_we = c; act = d; clr = e;
      #5 clk = 1; #1;
      r = $fscanf(fe, "%h %h %h %h", w0, w1, w2, w3);
      if ({acc0, acc1, acc2, acc3} !== {w0, w1, w2, w3}) begin
        errors = errors + 1;
        if (errors <= 5) $display("FAIL cycle %0d: acc %h %h %h %h want %h %h %h %h",
                                  n, acc0, acc1, acc2, acc3, w0, w1, w2, w3);
      end
      n = n + 1;
      #4 clk = 0;
    end
    $display("sa4 unit: %0d cycles, %0d wrong", n, errors);
    if (errors == 0) $display("SA4 UNIT PASS"); else $display("SA4 UNIT FAIL");
    $finish;
  end
endmodule
