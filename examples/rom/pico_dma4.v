// pico_dma with a 4x4 array (program pico_dma4.hex, weights dma4_wNN.hex from pico_prog.py dma 4)
module pico_dma4(input clk, input resetn, output [31:0] out, output [7:0] nstores, output trap);
  pico_dma #(.N(4), .PROG("pico_dma4.hex"), .WPFX("dma4")) top (.clk(clk), .resetn(resetn),
    .out(out), .nstores(nstores), .trap(trap));
endmodule
