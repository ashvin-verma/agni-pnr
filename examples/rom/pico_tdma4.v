// pico_dma with a 4x4 TERNARY array (ts_array, tsa.v); program pico_tdma4.hex, weights tdma4_wNN.hex
// from pico_prog.py tdma 4
module pico_tdma4(input clk, input resetn, output [31:0] out, output [7:0] nstores, output trap);
  pico_dma #(.N(4), .TERNARY(1), .PROG("pico_tdma4.hex"), .WPFX("tdma4")) top (.clk(clk), .resetn(resetn),
    .out(out), .nstores(nstores), .trap(trap));
endmodule
