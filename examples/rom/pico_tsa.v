// picorv32 + instruction ROM + an N x N ternary systolic array (tsa.v) as a
// memory-mapped coprocessor, the pico_sa interface (pico_sa.v) generalised
// to N. Inputs: clk, resetn. Bus as pico_soc.v (one wait state); the
// array's per-row weight ROMs (16 x 2N) are separate macros.
//   0x0000_0000..0x0000_03FF  ROM (fetch and loads)
//   0x1000_0000  OUT   store: out <= wdata, nstores <= nstores + 1
//   0x1000_0010  WSEL  store: select weight set wdata[3:0] (loaded 2 cycles later)
//   0x1000_0014  ACT   store: inject activations {staged words, wdata = {x3, x2, x1, x0}} (int8)
//   0x1000_0018  CLR   store: clear the column accumulators
//   0x1000_0020 + 4j  ACCj  load: column accumulator j (24-bit, sign-extended)
//   0x1000_0080 + 4b  ACTb  store (N > 4): stage activation word b = {x[4b+3] .. x[4b]},
//                           b = 1 .. N/4 - 1; must precede the ACT store
// Top-level wrappers pico_tsa4 / pico_tsa8 fix N and the file names.
module pico_tsa #(parameter N = 4, parameter PROG = "pico_tsa4.hex", parameter WPFX = "tsa4")
  (input clk, input resetn,
   output reg [31:0] out, output reg [7:0] nstores, output trap);
  localparam NB = N / 4;          // 32-bit activation words per vector
  localparam LN = $clog2(N);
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
  initial $readmemh(PROG, rom);
  always @(posedge clk) rom_q <= rom[mem_addr[9:2]];

  wire io = mem_addr[28];
  wire st = mem_valid && !ready && mem_wstrb != 4'd0;
  wire [5:0] reg_a = mem_addr[7:2];

  // staged activation words 1 .. NB-1 (none for N = 4)
  wire [N*8-1:0] act;
  assign act[31:0] = mem_wdata;
  genvar b;
  generate
    for (b = 1; b < NB; b = b + 1) begin : stage
      reg [31:0] w;
      always @(posedge clk)
        if (!resetn) w <= 32'd0;
        else if (st && io && reg_a == 6'h20 + b) w <= mem_wdata;
      assign act[32 * b +: 32] = w;
    end
  endgenerate

  wire [24*N-1:0] acc;
  tsa #(.N(N), .WPFX(WPFX)) sa (.clk(clk), .resetn(resetn),
    .wsel_we(st && io && reg_a == 6'd4), .wsel(mem_wdata[3:0]),
    .act_we(st && io && reg_a == 6'd5), .act(act),
    .clr(st && io && reg_a == 6'd6), .acc(acc));
  wire [23:0] acc_sel = acc[24 * mem_addr[2 +: LN] +: 24];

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
      if (st && io && reg_a == 6'd0) begin
        out <= mem_wdata;
        nstores <= nstores + 8'd1;
      end
    end
endmodule
