// pico_tsa with a 4x4 ternary array (program pico_tsa4.hex, weights tsa4_wNN.hex from tsa_prog.py 4)
module pico_tsa4(input clk, input resetn, output [31:0] out, output [7:0] nstores, output trap);
  pico_tsa #(.N(4), .PROG("pico_tsa4.hex"), .WPFX("tsa4")) top (.clk(clk), .resetn(resetn),
    .out(out), .nstores(nstores), .trap(trap));
endmodule
