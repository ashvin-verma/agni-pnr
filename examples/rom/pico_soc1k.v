// Self-contained picorv32 SoC: the unmodified core (default parameters, as
// examples/picorv32) + a 1024 x 32 instruction/data ROM ($readmemh ->
// $mem_v2 -> ROM macro) + one MMIO output register. Inputs: clk, resetn.
//   0x0000_0000..0x0000_0FFF  ROM (fetch and loads), one wait state
//   any store                 out <= wdata, nstores <= nstores + 1
module pico_soc1k(input clk, input resetn,
                output reg [31:0] out, output reg [7:0] nstores, output trap);
  wire mem_valid, mem_instr;
  wire [31:0] mem_addr, mem_wdata;
  wire [3:0] mem_wstrb;
  reg ready;
  reg [31:0] rom_q;

  picorv32 cpu (.clk(clk), .resetn(resetn), .trap(trap),
    .mem_valid(mem_valid), .mem_instr(mem_instr), .mem_ready(ready),
    .mem_addr(mem_addr), .mem_wdata(mem_wdata), .mem_wstrb(mem_wstrb),
    .mem_rdata(rom_q), .pcpi_wr(1'b0), .pcpi_rd(32'b0), .pcpi_wait(1'b0),
    .pcpi_ready(1'b0), .irq(32'b0));

  reg [31:0] rom [0:1023];
  initial $readmemh("pico_soc1k.hex", rom);
  always @(posedge clk) rom_q <= rom[mem_addr[11:2]];

  always @(posedge clk)
    if (!resetn) begin
      ready <= 1'b0;
      out <= 32'd0;
      nstores <= 8'd0;
    end else begin
      ready <= mem_valid && !ready;
      if (mem_valid && !ready && mem_wstrb != 4'd0) begin
        out <= mem_wdata;
        nstores <= nstores + 8'd1;
      end
    end
endmodule
