// pico_dma with a 8x8 TERNARY array (ts_array, tsa.v); program pico_tdma8.hex, weights tdma8_wNN.hex
// from pico_prog.py tdma 8
module pico_tdma8(input clk, input resetn, output [31:0] out, output [7:0] nstores, output trap);
  pico_dma #(.N(8), .TERNARY(1), .PROG("pico_tdma8.hex"), .WPFX("tdma8")) top (.clk(clk), .resetn(resetn),
    .out(out), .nstores(nstores), .trap(trap));
endmodule
