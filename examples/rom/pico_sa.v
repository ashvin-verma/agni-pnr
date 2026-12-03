// picorv32 + instruction ROM + a 4 x 4 int8 systolic MAC array (sa4.v) as a
// memory-mapped coprocessor. Inputs: clk, resetn. Bus as pico_soc.v
// (one wait state); the array's per-row weight ROMs are separate macros.
//   0x0000_0000..0x0000_03FF  ROM (fetch and loads)
//   0x1000_0000  OUT   store: out <= wdata, nstores <= nstores + 1
//   0x1000_0010  WSEL  store: select weight set wdata[3:0] (loaded 2 cycles later)
//   0x1000_0014  ACT   store: inject activations {x3, x2, x1, x0} (int8)
//   0x1000_0018  CLR   store: clear the column accumulators
//   0x1000_0020 + 4j  ACCj  load: column accumulator j (24-bit, sign-extended)
module pico_sa(input clk, input resetn,
               output reg [31:0] out, output reg [7:0] nstores, output trap);
  wire mem_valid, mem_instr;
  wire [31:0] mem_addr, mem_wdata;
  wire [3:0] mem_wstrb;
  reg ready;
  reg [31:0] rom_q, io_q;
  reg io_rd;

  picorv32 cpu (.clk(clk), .resetn(resetn), .trap(trap),
    .mem_valid(mem_valid), .mem_instr(mem_instr), .mem_ready(ready),
    .mem_addr(mem_addr), .mem_wdata(mem_wdata), .mem_wstrb(mem_wstrb),
    .mem_rdata(io_rd ? io_q : rom_q), .pcpi_wr(1'b0), .pcpi_rd(32'b0), .pcpi_wait(1'b0),
    .pcpi_ready(1'b0), .irq(32'b0));

  reg [31:0] rom [0:255];
  initial $readmemh("pico_sa.hex", rom);
  always @(posedge clk) rom_q <= rom[mem_addr[9:2]];

  wire io = mem_addr[28];
  wire st = mem_valid && !ready && mem_wstrb != 4'd0;
  wire [23:0] acc0, acc1, acc2, acc3;
  sa4 sa (.clk(clk), .resetn(resetn),
    .wsel_we(st && io && mem_addr[5:2] == 4'd4), .wsel(mem_wdata[3:0]),
    .act_we(st && io && mem_addr[5:2] == 4'd5), .act(mem_wdata),
    .clr(st && io && mem_addr[5:2] == 4'd6),
    .acc0(acc0), .acc1(acc1), .acc2(acc2), .acc3(acc3));
  reg [23:0] acc_sel;
  always @(*)
    case (mem_addr[3:2])
      2'd0: acc_sel = acc0;
      2'd1: acc_sel = acc1;
      2'd2: acc_sel = acc2;
      default: acc_sel = acc3;
    endcase

  always @(posedge clk)
    if (!resetn) begin
      ready <= 1'b0;
      out <= 32'd0;
      nstores <= 8'd0;
      io_rd <= 1'b0;
      io_q <= 32'd0;
    end else begin
      ready <= mem_valid && !ready;
      io_rd <= io;
      io_q <= {{8{acc_sel[23]}}, acc_sel};
      if (st && io && mem_addr[5:2] == 4'd0) begin
        out <= mem_wdata;
        nstores <= nstores + 8'd1;
      end
    end
endmodule
