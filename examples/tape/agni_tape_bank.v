// Tape bank: the macro of the weight tape (docs/dense_rom.md, section 7;
// generator src/celllib/bank.rs). This file is the behavioural model of
// exactly that macro. Under synthesis (Yosys defines SYNTHESIS) the module
// is a black box: agni-pnr builds the macro from WIDTH, DEPTH, LATENCY and
// the image file, which it reads itself.
//
//   first row    word <= en ? image[addr] : word    at every rising edge of clk
//   output row   q    <= word                       at every rising edge (LATENCY 2)
//   LATENCY 1:   q = word
//
// Both rows power up at 0. An address at or past DEPTH reads 0, and so does
// a line past the image (a last bank declared deeper than what is left).
// DEPTH is 17 or more for the macro (the model takes any).
//
// Image: a $readmemh file of LINES lines of LINE_BITS bits. The bank holds
// bits [LSB +: WIDTH] of lines OFFSET .. OFFSET+DEPTH-1 (line OFFSET is
// address 0). A path that is not absolute is taken from the directory of
// the synthesized netlist (the simulator takes it from its working
// directory: run both in the directory of the design).
`ifdef SYNTHESIS
(* blackbox *)
module agni_tape_bank #(
    parameter WIDTH = 32,
    parameter DEPTH = 3584,
    parameter LATENCY = 2,
    parameter IMAGE = "tape.hex",
    parameter OFFSET = 0,
    parameter LSB = 0,
    parameter LINE_BITS = WIDTH,
    parameter LINES = OFFSET + DEPTH
) (
    input  wire                                           clk,
    input  wire                                           en,
    input  wire [((DEPTH <= 2) ? 1 : $clog2(DEPTH))-1:0] addr,
    output wire [WIDTH-1:0]                               q
);
endmodule
`else
module agni_tape_bank #(
    parameter WIDTH = 32,
    parameter DEPTH = 3584,
    parameter LATENCY = 2,
    parameter IMAGE = "tape.hex",
    parameter OFFSET = 0,
    parameter LSB = 0,
    parameter LINE_BITS = WIDTH,
    parameter LINES = OFFSET + DEPTH
) (
    input  wire                                           clk,
    input  wire                                           en,
    input  wire [((DEPTH <= 2) ? 1 : $clog2(DEPTH))-1:0] addr,
    output wire [WIDTH-1:0]                               q
);
  reg [LINE_BITS-1:0] mem[0:LINES-1];
  initial $readmemh(IMAGE, mem);

  reg [WIDTH-1:0] word = {WIDTH{1'b0}};
  reg [WIDTH-1:0] out = {WIDTH{1'b0}};
  wire [LINE_BITS-1:0] line = mem[OFFSET+addr];
  always @(posedge clk) begin
    if (en) word <= (addr < DEPTH && OFFSET + addr < LINES) ? line[LSB+:WIDTH] : {WIDTH{1'b0}};
    out <= word;
  end
  assign q = (LATENCY <= 1) ? word : out;
endmodule
`endif
