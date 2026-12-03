// pico_dma with a 8x8 array (program pico_dma8.hex, weights dma8_wNN.hex from pico_prog.py dma 8)
module pico_dma8(input clk, input resetn, output [31:0] out, output [7:0] nstores, output trap);
  pico_dma #(.N(8), .PROG("pico_dma8.hex"), .WPFX("dma8")) top (.clk(clk), .resetn(resetn),
    .out(out), .nstores(nstores), .trap(trap));
endmodule
