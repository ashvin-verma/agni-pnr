// pico_tsa with a 8x8 ternary array (program pico_tsa8.hex, weights tsa8_wNN.hex from tsa_prog.py 8)
module pico_tsa8(input clk, input resetn, output [31:0] out, output [7:0] nstores, output trap);
  pico_tsa #(.N(8), .PROG("pico_tsa8.hex"), .WPFX("tsa8")) top (.clk(clk), .resetn(resetn),
    .out(out), .nstores(nstores), .trap(trap));
endmodule
