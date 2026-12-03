// pico_tdma8 with PEs without reset on x / partial sum (PE_RST 0); same program and weights
module pico_tdma8n(input clk, input resetn, output [31:0] out, output [7:0] nstores, output trap);
  pico_dma #(.N(8), .TERNARY(1), .PE_RST(0), .PROG("pico_tdma8.hex"), .WPFX("tdma8")) top (.clk(clk), .resetn(resetn),
    .out(out), .nstores(nstores), .trap(trap));
endmodule
