// Self-running picorv32 with a four-digit decimal display: the unmodified
// core (default parameters, as examples/picorv32) + a 64 x 32 program ROM
// ($readmemh -> $mem_v2 -> ROM macro) + a display register. Inputs: clk and
// resetn only; nothing else drives the chip.
//
//   reset    resetn goes through a two-flop synchronizer. In vanilla the
//            lever flips at any moment relative to the clock, so the core
//            and the display only ever see the registered copy (one pad sink,
//            and a register path for sign-off).
//   memory   picorv32's look-ahead interface: the ROM reads mem_la_addr at
//            the edge that raises mem_valid, so every transfer is answered in
//            its first cycle (mem_ready = 1, no wait state): 3 cycles per ALU
//            instruction, 5 per store.
//   display  any store: mem_wdata[15:0] is four BCD digits (digit 0, the
//            ones, in bits 3:0). Each digit is decoded to seven segments and
//            held in one flop per segment, so the pads never see decoder
//            glitches; 10..15 are blank. In reset the display shows "----".
//   seg      28 segments x 3 pads: seg[3 * (7 * d + s) + k] with d = digit
//            0..3 (ones .. thousands), s = 0..6 for the segments a..g and
//            k = 0..2 the pad copy (the same signal three times: a segment is
//            three lamps long).
module pico_disp(input clk, input resetn, output [83:0] seg, output trap);
  // {g, f, e, d, c, b, a} of the digits 0..9; 10..15 are blank. Written as
  // AND/OR of digit compares: Yosys turns a constant case (proc_rom) or a
  // constant indexed by the digit (memory_bmux2rom) into a $mem_v2, which
  // would become a ROM macro per digit.
  localparam [69:0] SEG7 = {
    7'b1101111, 7'b1111111, 7'b0000111, 7'b1111101, 7'b1101101,
    7'b1100110, 7'b1001111, 7'b1011011, 7'b0000110, 7'b0111111};
  function [6:0] seg7(input [3:0] v);
    integer k;
    begin
      seg7 = 7'b0;
      for (k = 0; k < 10; k = k + 1)
        seg7 = seg7 | ({7{v == k}} & SEG7[7 * k +: 7]);
    end
  endfunction

  reg rst_m, rst_n;
  always @(posedge clk) begin
    rst_m <= resetn;
    rst_n <= rst_m;
  end

  wire mem_valid;
  wire [31:0] mem_wdata, mem_la_addr;
  wire [3:0] mem_wstrb;
  reg [31:0] rom_q;

  picorv32 cpu (.clk(clk), .resetn(rst_n), .trap(trap),
    .mem_valid(mem_valid), .mem_ready(1'b1), .mem_wdata(mem_wdata), .mem_wstrb(mem_wstrb),
    .mem_la_addr(mem_la_addr), .mem_rdata(rom_q),
    .pcpi_wr(1'b0), .pcpi_rd(32'b0), .pcpi_wait(1'b0), .pcpi_ready(1'b0), .irq(32'b0));

  reg [31:0] rom [0:63];
  initial $readmemh("pico_disp.hex", rom);
  always @(posedge clk) rom_q <= rom[mem_la_addr[7:2]];

  reg [27:0] segr;
  always @(posedge clk)
    if (!rst_n)
      segr <= {4{7'b1000000}};
    else if (mem_valid && mem_wstrb != 4'd0)
      segr <= {seg7(mem_wdata[15:12]), seg7(mem_wdata[11:8]), seg7(mem_wdata[7:4]), seg7(mem_wdata[3:0])};

  genvar i;
  generate
    for (i = 0; i < 28; i = i + 1) begin : pad
      assign seg[3 * i +: 3] = {3{segr[i]}};
    end
  endgenerate
endmodule
