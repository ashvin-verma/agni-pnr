// picorv32 + instruction ROM + the DMA-fed N x N systolic array (sa_dma.v).
// Inputs: clk, resetn. Bus as pico_sa.v (one wait state).
//   0x0000_0000..0x0000_03FF  ROM (fetch and loads)
//   0x1000_0000  OUT   store: out <= wdata, nstores <= nstores + 1
//   0x1000_0040 .. 0x1000_2FFF  DMA coprocessor (sa_dma.v sd_dma), offset = addr[13:0]
// Top-level wrappers pico_dma4 / pico_dma8 (int8) and pico_tdma4 / pico_tdma8 (ternary,
// needs tsa.v) fix N, TERNARY and the file names.
module pico_dma #(parameter N = 4, parameter DW = 8, parameter AW = 5, parameter QD = 2, parameter TERNARY = 0,
                  parameter PE_RST = 1,
                  parameter PROG = "pico_dma4.hex", parameter WPFX = "dma4")
  (input clk, input resetn,
   output reg [31:0] out, output reg [7:0] nstores, output trap);
  wire mem_valid, mem_instr;
  wire [31:0] mem_addr, mem_wdata;
  wire [3:0] mem_wstrb;
  reg ready;
  reg [31:0] rom_q;
  reg io_rd;
  wire [31:0] dma_q;

  picorv32 cpu (.clk(clk), .resetn(resetn), .trap(trap),
    .mem_valid(mem_valid), .mem_instr(mem_instr), .mem_ready(ready),
    .mem_addr(mem_addr), .mem_wdata(mem_wdata), .mem_wstrb(mem_wstrb),
    .mem_rdata(io_rd ? dma_q : rom_q), .pcpi_wr(1'b0), .pcpi_rd(32'b0), .pcpi_wait(1'b0),
    .pcpi_ready(1'b0), .irq(32'b0));

  reg [31:0] rom [0:255];
  initial $readmemh(PROG, rom);
  always @(posedge clk) rom_q <= rom[mem_addr[9:2]];

  wire io = mem_addr[28];
  wire req = mem_valid && !ready && io;
  sd_dma #(.N(N), .DW(DW), .AW(AW), .QD(QD), .TERNARY(TERNARY), .PE_RST(PE_RST), .WPFX(WPFX)) dma (.clk(clk), .resetn(resetn),
    .sel(req), .we(mem_wstrb != 4'd0), .addr(mem_addr[13:0]), .wdata(mem_wdata), .rdata(dma_q));

  always @(posedge clk)
    if (!resetn) begin
      ready <= 1'b0;
      out <= 32'd0;
      nstores <= 8'd0;
      io_rd <= 1'b0;
    end else begin
      ready <= mem_valid && !ready;
      io_rd <= io;
      if (req && mem_wstrb != 4'd0 && mem_addr[13:2] == 12'd0) begin
        out <= mem_wdata;
        nstores <= nstores + 8'd1;
      end
    end
endmodule
