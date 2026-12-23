// Testbench of lmdisp: applies the inputs of lmdisp.tv (written by lm_export.py from the
// font table, not from the RTL) and compares the lamps after every edge. No file, no vector
// line, or a line without 7 inputs and all the lamps is a failure, not an empty pass.
`timescale 1ns/1ns
`include "lm_gen.vh"
module lmdisp_tb;
  localparam NO = 35 * `LM_NCH;
  reg clk = 0, resetn = 0, ld = 0;
  reg [4:0] t = 0;
  wire [NO-1:0] px;
  lmdisp dut (.clk(clk), .resetn(resetn), .ld(ld), .t(t), .px(px));
  integer f, r, k = 0, errors = 0, b, nf;
  reg [8*4096-1:0] line;
  reg [6:0] in;
  reg [NO-1:0] want, care;
  reg [7:0] ch;
  initial begin
    f = $fopen("lmdisp.tv", "r");
    if (f == 0) begin
      $display("FAIL: lmdisp.tv not found");
      $display("TB FAIL (1)");
      $finish;
    end
    // three header lines + comment
    while (!$feof(f)) begin
      r = $fgets(line, f);
      if (r > 0 && (line[8*r-1 -: 8] == "0" || line[8*r-1 -: 8] == "1")) begin
        // parse: 7 input bits, '|', NO output bits (separated by spaces)
        b = 0;
        in = 0; want = 0; care = 0;
        begin : parse
          integer i, n;
          n = 0;
          for (i = r - 1; i >= 0; i = i - 1) begin
            ch = line[8*i +: 8];
            if (ch == "0" || ch == "1" || ch == "x") begin
              if (n < 7) in = {in[5:0], ch == "1"};
              else begin
                want = {want[NO-2:0], ch == "1"};
                care = {care[NO-2:0], ch != "x"};
              end
              n = n + 1;
            end
          end
          nf = n;
        end
        if (nf != 7 + NO) begin
          errors = errors + 1;
          if (errors < 5) $display("FAIL cycle %0d: %0d fields in the vector line, want %0d", k, nf, 7 + NO);
        end
        {resetn, ld, t} = in;
        #5 clk = 1;
        #4;
        if (((px ^ want) & care) !== {NO{1'b0}}) begin
          errors = errors + 1;
          if (errors < 5) $display("FAIL cycle %0d: px %h want %h", k, px, want);
        end
        k = k + 1;
        #1 clk = 0;
      end
    end
    $display("%0d cycles checked", k);
    if (k == 0) begin errors = errors + 1; $display("FAIL: no vectors in lmdisp.tv"); end
    if (errors == 0) $display("TB PASS"); else $display("TB FAIL (%0d)", errors);
    $finish;
  end
endmodule
